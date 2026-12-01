//! PostgreSQL-backed concurrency leases shared by every server node.
use common::{Error, Result, SecretId};
use reqwest::Url;
use sqlx::PgPool;
use std::{sync::{atomic::{AtomicUsize, Ordering}, Arc}, time::Duration};
use uuid::Uuid;

const SLOT_LEASE_TTL: Duration = Duration::from_secs(300);
const SLOT_RENEW_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
struct MirrorSyncLimits {
    global: AtomicUsize,
    host: AtomicUsize,
    credential: AtomicUsize,
}

#[derive(Clone)]
pub struct MirrorSyncLimiter {
    pool: PgPool,
    limits: Arc<MirrorSyncLimits>,
}

impl MirrorSyncLimiter {
    pub fn new(pool: PgPool, global_limit: usize, host_limit: usize, credential_limit: usize) -> Self {
        Self {
            pool,
            limits: Arc::new(MirrorSyncLimits {
                global: AtomicUsize::new(global_limit),
                host: AtomicUsize::new(host_limit),
                credential: AtomicUsize::new(credential_limit),
            }),
        }
    }

    pub fn configure(&self, global_limit: usize, host_limit: usize, credential_limit: usize) {
        self.limits.global.store(global_limit, Ordering::Relaxed);
        self.limits.host.store(host_limit, Ordering::Relaxed);
        self.limits.credential.store(credential_limit, Ordering::Relaxed);
    }

    pub async fn acquire(
        &self,
        mirror_id: Uuid,
        remote_url: &str,
        credential_id: Option<SecretId>,
    ) -> Result<Option<MirrorSyncLease>> {
        let mut scopes = vec![
            ("00:global".to_string(), self.limits.global.load(Ordering::Relaxed)),
            (format!("10:host:{}", host_key(remote_url)), self.limits.host.load(Ordering::Relaxed)),
        ];
        if let Some(credential_id) = credential_id {
            scopes.push((format!("20:credential:{credential_id}"), self.limits.credential.load(Ordering::Relaxed)));
        }
        scopes.sort_by(|left, right| left.0.cmp(&right.0));

        let lease_id = Uuid::new_v4();
        let now = chrono::Utc::now();
        let lease_until = now
            + chrono::Duration::from_std(SLOT_LEASE_TTL)
                .map_err(|error| Error::Other(format!("invalid mirror slot lease duration: {error}")))?;
        let mut transaction = self.pool.begin().await.map_err(|error| Error::Other(format!("failed to begin mirror slot lease: {error}")))?;
        sqlx::query(
            "DELETE FROM mirror_sync_slot_lease \
             WHERE lease_id IS NULL AND last_used_at < NOW() - INTERVAL '30 days'",
        )
        .execute(&mut *transaction)
        .await
        .map_err(|error| Error::Other(format!("failed to prune idle mirror concurrency slots: {error}")))?;
        let mut acquired = Vec::with_capacity(scopes.len());

        for (scope_key, limit) in &scopes {
            let limit = i32::try_from(*limit).map_err(|error| Error::Other(format!("mirror slot limit is out of range: {error}")))?;
            sqlx::query(
                "INSERT INTO mirror_sync_slot_lease (scope_key, slot_no) \
                 SELECT $1, slot_no FROM generate_series(1, $2) AS slots(slot_no) \
                 ON CONFLICT (scope_key, slot_no) DO NOTHING",
            )
            .bind(scope_key)
            .bind(limit)
            .execute(&mut *transaction)
            .await
            .map_err(|error| Error::Other(format!("failed to provision mirror concurrency slots: {error}")))?;

            let slot_no = sqlx::query_scalar::<_, i32>(
                "SELECT slot_no FROM mirror_sync_slot_lease \
                 WHERE scope_key = $1 AND slot_no <= $2 \
                   AND (lease_until IS NULL OR lease_until <= $3) \
                 ORDER BY slot_no FOR UPDATE SKIP LOCKED LIMIT 1",
            )
            .bind(scope_key)
            .bind(limit)
            .bind(now)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|error| Error::Other(format!("failed to claim mirror concurrency slot: {error}")))?;

            let Some(slot_no) = slot_no else {
                transaction.rollback().await.map_err(|error| Error::Other(format!("failed to roll back partial mirror slot lease: {error}")))?;
                return Ok(None);
            };

            sqlx::query(
                "UPDATE mirror_sync_slot_lease SET lease_id = $1, mirror_id = $2, lease_until = $3, last_used_at = NOW() \
                 WHERE scope_key = $4 AND slot_no = $5",
            )
            .bind(lease_id)
            .bind(mirror_id)
            .bind(lease_until)
            .bind(scope_key)
            .bind(slot_no)
            .execute(&mut *transaction)
            .await
            .map_err(|error| Error::Other(format!("failed to persist mirror concurrency slot: {error}")))?;
            acquired.push((scope_key.clone(), slot_no));
        }

        transaction.commit().await.map_err(|error| Error::Other(format!("failed to commit mirror slot lease: {error}")))?;
        Ok(Some(MirrorSyncLease { pool: self.pool.clone(), lease_id, slots: acquired }))
    }

    pub async fn acquire_wait(
        &self,
        mirror_id: Uuid,
        remote_url: &str,
        credential_id: Option<SecretId>,
    ) -> Result<MirrorSyncLease> {
        loop {
            if let Some(lease) = self.acquire(mirror_id, remote_url, credential_id).await? {
                return Ok(lease);
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}

pub struct MirrorSyncLease {
    pool: PgPool,
    lease_id: Uuid,
    slots: Vec<(String, i32)>,
}

impl MirrorSyncLease {
    pub async fn run<T, F>(&self, future: F) -> Result<T>
    where
        F: std::future::Future<Output = Result<T>>,
    {
        tokio::pin!(future);
        let mut heartbeat = tokio::time::interval(SLOT_RENEW_INTERVAL);
        heartbeat.tick().await;
        loop {
            tokio::select! {
                result = &mut future => return result,
                _ = heartbeat.tick() => {
                    self.renew().await?;
                }
            }
        }
    }

    async fn renew(&self) -> Result<()> {
        let lease_until = chrono::Utc::now()
            + chrono::Duration::from_std(SLOT_LEASE_TTL)
                .map_err(|error| Error::Other(format!("invalid mirror slot lease duration: {error}")))?;
        let result = sqlx::query("UPDATE mirror_sync_slot_lease SET lease_until = $1 WHERE lease_id = $2")
            .bind(lease_until)
            .bind(self.lease_id)
            .execute(&self.pool)
            .await
            .map_err(|error| Error::Other(format!("failed to renew mirror concurrency lease: {error}")))?;
        if result.rows_affected() != self.slots.len() as u64 {
            return Err(Error::Other(format!("mirror concurrency lease {} lost one or more slots", self.lease_id)));
        }
        Ok(())
    }

    pub async fn release(self) -> Result<()> {
        sqlx::query(
            "UPDATE mirror_sync_slot_lease \
             SET lease_id = NULL, mirror_id = NULL, lease_until = NULL \
             WHERE lease_id = $1",
        )
        .bind(self.lease_id)
        .execute(&self.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to release mirror concurrency lease: {error}")))?;
        Ok(())
    }
}

fn host_key(remote_url: &str) -> String {
    if let Ok(url) = Url::parse(remote_url) {
        if let Some(host) = url.host_str() {
            let port = url
                .port_or_known_default()
                .or_else(|| (url.scheme() == "ssh").then_some(22))
                .map(|port| format!(":{port}"))
                .unwrap_or_default();
            return format!("{}{}", host.to_ascii_lowercase(), port);
        }
    }

    let authority = remote_url.rsplit_once('@').map(|(_, value)| value).unwrap_or(remote_url);
    let authority = authority.split('/').next().unwrap_or_default();
    if let Some((host, _path)) = authority.split_once(':') {
        if !host.is_empty() {
            return format!("{}:22", host.to_ascii_lowercase());
        }
    }
    if !authority.is_empty() {
        return authority.to_ascii_lowercase();
    }
    "local".to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::{host_key, MirrorSyncLimiter};
    use common::SecretId;
    use sqlx::PgPool;
    use std::sync::Arc;
    use tokio::task::JoinSet;
    use uuid::Uuid;

    async fn concurrent_claims(
        pool: PgPool,
        global_limit: usize,
        host_limit: usize,
        remote_urls: Vec<String>,
        credential_ids: Vec<Option<Uuid>>,
    ) -> usize {
        let first = Arc::new(MirrorSyncLimiter::new(pool.clone(), global_limit, host_limit, 2));
        let second = Arc::new(MirrorSyncLimiter::new(pool, global_limit, host_limit, 2));
        let mut workers = JoinSet::new();
        for (index, (remote_url, credential_id)) in remote_urls.into_iter().zip(credential_ids).enumerate() {
            let limiter = if index % 2 == 0 { first.clone() } else { second.clone() };
            workers.spawn(async move {
                limiter.acquire(Uuid::new_v4(), &remote_url, credential_id.map(SecretId::new)).await
            });
        }
        let mut leases = Vec::new();
        while let Some(result) = workers.join_next().await {
            match result.expect("slot claimant task must not panic") {
                Ok(Some(lease)) => leases.push(lease),
                Ok(None) => {}
                Err(error) => panic!("claiming slots should succeed: {error}"),
            }
        }
        let count = leases.len();
        for lease in leases {
            lease.release().await.expect("slot lease should be released");
        }
        count
    }

    #[tokio::test]
    async fn host_slot_limit_is_shared_across_limiter_instances() {
        assert_eq!(
            host_key("ssh://git@github.com/org/repo.git"),
            host_key("git@github.com:org/repo.git"),
            "equivalent SSH remote forms must share one host slot pool"
        );
        let pool = test_support::ephemeral_db_pool().await;
        let credentials = (0..8).map(|_| Some(Uuid::new_v4())).collect();
        let remotes = vec!["git@github.com:org/repo.git".to_string(); 8];
        assert_eq!(concurrent_claims(pool, 32, 2, remotes, credentials).await, 2);
    }

    #[tokio::test]
    async fn global_slot_limit_is_shared_across_limiter_instances() {
        let pool = test_support::ephemeral_db_pool().await;
        let credentials = (0..8).map(|_| Some(Uuid::new_v4())).collect();
        let remotes = (0..8).map(|index| format!("https://host{index}.example/repo.git")).collect();
        assert_eq!(concurrent_claims(pool, 2, 32, remotes, credentials).await, 2);
    }

    #[tokio::test]
    async fn credential_slot_limit_is_shared_across_limiter_instances() {
        let pool = test_support::ephemeral_db_pool().await;
        let first = Arc::new(MirrorSyncLimiter::new(pool.clone(), 32, 32, 1));
        let second = Arc::new(MirrorSyncLimiter::new(pool, 32, 32, 1));
        let credential = SecretId::new(Uuid::new_v4());
        let mut workers = JoinSet::new();

        for index in 0..6 {
            let limiter = if index % 2 == 0 { first.clone() } else { second.clone() };
            let credential = credential;
            workers.spawn(async move {
                let remote = format!("https://host{index}.example/repo.git");
                limiter.acquire(Uuid::new_v4(), &remote, Some(credential)).await
            });
        }

        let mut leases = Vec::new();
        while let Some(result) = workers.join_next().await {
            match result.expect("credential slot claimant task must not panic") {
                Ok(Some(lease)) => leases.push(lease),
                Ok(None) => {}
                Err(error) => panic!("claiming credential slots should succeed: {error}"),
            }
        }
        assert_eq!(leases.len(), 1, "the credential cap must be shared across limiter instances");
        for lease in leases {
            lease.release().await.expect("slot lease should be released");
        }
    }
}
