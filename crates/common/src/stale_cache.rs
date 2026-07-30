//! A cache that serves a stale value instead of an error when a refresh
//! fails (cross-architecture review Finding 3, `tasks/phase-1-architecture-
//! review-2026-07-28.md`, resolved 2026-07-29).
//!
//! **The gap this closes.** `ARCHITECTURE.md` §3.3/§4.3/§4.12 all state
//! that a Postgres outage rejects pushes while reads keep serving. Verified
//! false during the review: `git_http::resolve_repository` (path →
//! `RepoId`) and `CasbinAuthorizer::org_path_of` (`RepoId`/`OrgId` →
//! org path) both sit on *every* read, including a clone, with no cache at
//! all — so a Postgres outage made reads hang, not degrade.
//!
//! **Why "stale on error," not a plain TTL cache.** The facts these two
//! call sites need are structurally stable — a repository's `RepoId` for a
//! given path essentially never changes once created; an org's
//! materialized path changes only on a move/rename, an already-rare admin
//! operation with its own invalidation hook (`policy_relay::notify_policy_changed`).
//! A short TTL, memoized cache (the shape [`CasbinAuthorizer`](../../auth/authz/struct.CasbinAuthorizer.html)'s
//! own decision memo uses) optimizes for *freshness*; this optimizes for
//! *availability* — the two are genuinely different problems. A normal TTL
//! cache would still fail the request the moment the TTL expires and the
//! refresh can't reach Postgres, which is exactly the hang this exists to
//! prevent. So: refresh eagerly (never intentionally serve stale data when
//! a fresh answer is available), but if a refresh genuinely fails, fall
//! back to whatever was last known rather than propagate the error — and
//! only when nothing has ever been cached does the error surface, since
//! there is nothing to fall back to.

use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Entry<V> {
    value: V,
    cached_at: Instant,
}

pub struct StaleWhileErrorCache<K, V> {
    entries: Mutex<HashMap<K, Entry<V>>>,
    ttl: Duration,
}

impl<K: Eq + Hash + Clone, V: Clone> StaleWhileErrorCache<K, V> {
    /// `ttl` bounds how long a *successful* lookup goes unrefreshed before
    /// the next call tries Postgres again — not a staleness bound on the
    /// fallback value itself, which is served regardless of age once a
    /// refresh actually fails (an old answer is strictly better than none
    /// during an outage, and the outage's own duration is already the
    /// thing bounding how stale it can get).
    pub fn new(ttl: Duration) -> Self {
        Self { entries: Mutex::new(HashMap::new()), ttl }
    }

    /// Returns the cached value if refreshed within `ttl`; otherwise calls
    /// `refresh`. A successful refresh updates the cache and returns the
    /// fresh value. A failed refresh returns the last cached value instead
    /// of the error, if one exists — logged, so a real outage is still
    /// visible in logs even though it isn't visible to the caller.
    pub async fn get_or_refresh<E, Fut>(&self, key: K, refresh: impl FnOnce() -> Fut) -> Result<V, E>
    where
        Fut: Future<Output = Result<V, E>>,
    {
        if let Some(value) = self.fresh(&key) {
            return Ok(value);
        }

        match refresh().await {
            Ok(value) => {
                self.entries.lock().unwrap().insert(key, Entry { value: value.clone(), cached_at: Instant::now() });
                Ok(value)
            }
            Err(e) => {
                let mut entries = self.entries.lock().unwrap();
                match entries.get_mut(&key) {
                    Some(entry) => {
                        tracing::warn!("a refresh failed; serving the last known value instead of erroring");
                        // Reset the clock on the *fallback*, not just a
                        // successful refresh — otherwise every request for
                        // the rest of the outage repeats the same doomed
                        // refresh attempt (and pays its full timeout) one
                        // at a time, instead of backing off for `ttl` like
                        // a successful lookup would. Found for real: three
                        // sequential requests during a genuine Postgres
                        // outage each cost a full refresh attempt before
                        // this fix, compounding into tens of seconds
                        // instead of the near-instant cache hit intended.
                        entry.cached_at = Instant::now();
                        Ok(entry.value.clone())
                    }
                    None => Err(e),
                }
            }
        }
    }

    fn fresh(&self, key: &K) -> Option<V> {
        let entries = self.entries.lock().unwrap();
        let entry = entries.get(key)?;
        (entry.cached_at.elapsed() < self.ttl).then(|| entry.value.clone())
    }

    /// The last known value regardless of `ttl` — a raw peek, no
    /// side effects. For callers that need to decide *for themselves*
    /// whether a given failure warrants falling back (P1-10:
    /// `auth::PlatformIdentityProvider::authenticate` must fall back on
    /// "Postgres unreachable" but never on "Postgres definitively
    /// rejected this credential," a distinction `get_or_refresh`'s
    /// uniform any-error-falls-back behavior can't express — a stale
    /// success must never paper over a real, current rejection).
    pub fn get_stale(&self, key: &K) -> Option<V> {
        self.entries.lock().unwrap().get(key).map(|entry| entry.value.clone())
    }

    /// Like [`get_stale`](Self::get_stale), but `None` once the entry is
    /// older than `max_staleness` — the same ceiling
    /// `auth::KeycloakJwtVerifier::max_staleness` already applies to its own
    /// cached JWKS (Finding 3, 2026-07-30 review, applied to
    /// `auth::PlatformIdentityProvider::authenticate`'s PAT fallback for the
    /// same reason): an old answer is fine during a short outage, but past
    /// some bound, "we haven't verified this against the real backend in a
    /// long time" should fail closed rather than keep serving a success
    /// forever.
    pub fn get_stale_within(&self, key: &K, max_staleness: Duration) -> Option<V> {
        let entries = self.entries.lock().unwrap();
        let entry = entries.get(key)?;
        (entry.cached_at.elapsed() < max_staleness).then(|| entry.value.clone())
    }

    /// Records `value` as the current answer for `key`, resetting its
    /// freshness clock — the raw counterpart to [`get_stale`](Self::get_stale)
    /// for callers doing their own two-tier lookup instead of
    /// [`get_or_refresh`](Self::get_or_refresh).
    pub fn insert(&self, key: K, value: V) {
        self.entries.lock().unwrap().insert(key, Entry { value, cached_at: Instant::now() });
    }

    /// Drops every entry whose `(key, value)` fails `predicate` — scoped
    /// invalidation for callers that know a specific fact changed (e.g.
    /// "every cached org path at or below the org that just moved") rather
    /// than waiting out the TTL. Mirrors the shape a per-decision memo
    /// already uses elsewhere in this workspace for the same reason: an
    /// unbounded TTL-only wait is the wrong staleness bound for a fact tied
    /// to a specific, known write.
    pub fn retain(&self, mut predicate: impl FnMut(&K, &V) -> bool) {
        self.entries.lock().unwrap().retain(|k, entry| predicate(k, &entry.value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;

    #[tokio::test]
    async fn a_successful_refresh_is_returned_and_cached() {
        let cache: StaleWhileErrorCache<&str, i32> = StaleWhileErrorCache::new(Duration::from_secs(60));
        let value = cache.get_or_refresh("k", || async { Ok::<_, Error>(42) }).await.unwrap();
        assert_eq!(value, 42);
    }

    #[tokio::test]
    async fn a_fresh_cached_value_is_served_without_calling_refresh_again() {
        let cache: StaleWhileErrorCache<&str, i32> = StaleWhileErrorCache::new(Duration::from_secs(60));
        cache.get_or_refresh("k", || async { Ok::<_, Error>(1) }).await.unwrap();

        // If this second call actually invoked `refresh`, it would return
        // 2, not the cached 1 -- proving the cache, not the refresh
        // closure, answered.
        let value = cache.get_or_refresh("k", || async { Ok::<_, Error>(2) }).await.unwrap();
        assert_eq!(value, 1, "a fresh cache hit must not re-invoke refresh");
    }

    #[tokio::test]
    async fn a_failed_refresh_falls_back_to_the_last_known_value() {
        let cache: StaleWhileErrorCache<&str, i32> = StaleWhileErrorCache::new(Duration::from_millis(10));
        cache.get_or_refresh("k", || async { Ok::<_, Error>(7) }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await; // let the TTL expire

        let value = cache
            .get_or_refresh("k", || async { Err::<i32, _>(Error::Other("simulated outage".to_string())) })
            .await
            .unwrap();
        assert_eq!(value, 7, "a failed refresh should fall back to the stale value, not error");
    }

    /// Found for real while verifying Finding 3 against a genuinely
    /// stopped Postgres: without this, every request during a sustained
    /// outage re-attempts (and re-pays the full timeout for) the same
    /// doomed refresh, one at a time, instead of backing off. A fallback
    /// must reset the freshness clock exactly like a successful refresh
    /// does, or the cache provides no real protection once it's already
    /// serving stale data.
    #[tokio::test]
    async fn a_fallback_does_not_retry_the_refresh_again_within_the_ttl() {
        let cache: StaleWhileErrorCache<&str, i32> = StaleWhileErrorCache::new(Duration::from_secs(60));
        cache.get_or_refresh("k", || async { Ok::<_, Error>(1) }).await.unwrap();

        // Force this entry to look expired without waiting out a real TTL.
        cache.retain(|_, _| false);
        cache.entries.lock().unwrap().insert("k", Entry { value: 1, cached_at: Instant::now() - Duration::from_secs(120) });

        let calls = std::sync::atomic::AtomicUsize::new(0);
        let refresh = || {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async { Err::<i32, _>(Error::Other("simulated outage".to_string())) }
        };
        cache.get_or_refresh("k", refresh).await.unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1, "sanity: the first call should have refreshed");

        // A second call, immediately after, must NOT attempt another
        // refresh -- the fallback should have reset the clock.
        cache.get_or_refresh("k", refresh).await.unwrap();
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a fallback must debounce further refresh attempts, not retry on every single request"
        );
    }

    #[tokio::test]
    async fn a_failed_refresh_with_nothing_cached_propagates_the_error() {
        let cache: StaleWhileErrorCache<&str, i32> = StaleWhileErrorCache::new(Duration::from_secs(60));
        let err = cache
            .get_or_refresh("k", || async { Err::<i32, _>(Error::Other("simulated outage".to_string())) })
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Other(_)), "nothing to fall back to -- the error must surface");
    }

    #[tokio::test]
    async fn an_expired_entry_that_refreshes_successfully_returns_the_new_value_not_the_stale_one() {
        let cache: StaleWhileErrorCache<&str, i32> = StaleWhileErrorCache::new(Duration::from_millis(10));
        cache.get_or_refresh("k", || async { Ok::<_, Error>(1) }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;

        let value = cache.get_or_refresh("k", || async { Ok::<_, Error>(2) }).await.unwrap();
        assert_eq!(value, 2, "a successful refresh must win over the stale value, not be skipped");
    }

    #[tokio::test]
    async fn retain_drops_only_entries_that_fail_the_predicate() {
        let cache: StaleWhileErrorCache<&str, i32> = StaleWhileErrorCache::new(Duration::from_secs(60));
        cache.get_or_refresh("keep", || async { Ok::<_, Error>(1) }).await.unwrap();
        cache.get_or_refresh("drop", || async { Ok::<_, Error>(2) }).await.unwrap();

        cache.retain(|k, _| *k == "keep");

        // "keep" should still be a cache hit (a failing refresh would prove
        // it, since the closure below would return a different value if
        // actually invoked).
        let kept = cache.get_or_refresh("keep", || async { Ok::<_, Error>(999) }).await.unwrap();
        assert_eq!(kept, 1, "retain must not have dropped the entry the predicate approved");

        // "drop" should be gone -- its refresh closure runs for real now.
        let dropped = cache.get_or_refresh("drop", || async { Ok::<_, Error>(3) }).await.unwrap();
        assert_eq!(dropped, 3, "retain should have evicted the entry the predicate rejected");
    }
}
