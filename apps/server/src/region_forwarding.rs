//! Region-aware write forwarding (Phase 5, P5-4; `ARCHITECTURE.md` §4.7's
//! own geo-replication diagram arrow: "writes forwarded to Region A").
//! A `RegionRole::ReadReplica` node serves reads from its own local
//! state (region-B Postgres subscriber + push-mirrored `RepositoryStorage`,
//! P5-1/P5-3) but must never *accept* a write — a write applied locally
//! on a read-replica's own storage would silently diverge from the real
//! write region with no reconciliation path. Instead of rejecting writes
//! outright, this transparently reverse-proxies them to `primary_base_url`
//! and streams the primary's own real response back, so a client talking
//! to a read-replica node gets the same outcome it would talking to the
//! primary directly — the concrete mechanism behind that diagram arrow.
//!
//! **On a `Primary` node this middleware is a complete no-op** — every
//! request just falls through to `next.run(req)` immediately, zero new
//! behavior for the overwhelming majority of deployments that never set
//! `APP_REGION_ROLE=read_replica` at all.
//!
//! **What counts as "a write," decided per-request, not just by HTTP
//! method.** Every non-`GET`/`HEAD` method is forwarded outright (every
//! mutating REST route in this codebase is `POST`/`PATCH`/`PUT`/`DELETE`).
//! Git's own smart-HTTP protocol needs one more case: a *push*'s ref
//! discovery preflight (`GET .../info/refs?service=git-receive-pack`) is
//! technically a `GET`, but it negotiates ref state the immediately-
//! following `POST .../git-receive-pack` depends on — serving that
//! preflight from the replica's own (potentially lagging) ref state
//! while the actual push lands on the primary would let a client see a
//! stale base and could confuse the negotiation. Both legs of a push are
//! therefore forwarded together; a plain fetch's own preflight
//! (`service=git-upload-pack`) is a genuine read and stays local.
//!
//! **Deliberately not implemented here, named rather than silently
//! assumed**: SSH git transport (`ssh_transport.rs`) has no equivalent
//! forwarding — a `ReadReplica` node's SSH listener would need its own,
//! separate write-detection-and-proxy path (SSH multiplexes a single
//! long-lived connection rather than discrete HTTP requests, a
//! genuinely different shape), real follow-up scope, not this task's own
//! DoD.
//!
//! **Buffers the whole request/response body rather than streaming.**
//! A real, scoped limitation: `axum::body::to_bytes` reads the entire
//! body into memory before forwarding starts, and the entire primary
//! response before returning it — correct, but not the most efficient
//! shape for a very large push. Bounded to the same 512 MiB ceiling the
//! git route's own `DefaultBodyLimit` already uses (P4-3), so this is a
//! known, deliberate ceiling, not an unbounded memory risk.

use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::state::RegionRole;

/// The same ceiling `build_app`'s own git route uses for `DefaultBodyLimit`
/// (P4-3's own real-push-size finding) — a forwarded push is subject to
/// the identical real-world size the primary itself already accepts.
const MAX_FORWARDED_BODY_BYTES: usize = 512 * 1024 * 1024;

pub async fn maybe_forward(region_role: RegionRole, primary_base_url: Option<String>, client: reqwest::Client, req: Request, next: Next) -> Response {
    if region_role != RegionRole::ReadReplica {
        return next.run(req).await;
    }
    let Some(primary_base_url) = primary_base_url else {
        // `main()` already refuses to boot a `ReadReplica` node with no
        // `primary_base_url` set -- reachable only if a future caller
        // constructs `AppState` by hand without going through that
        // guard (e.g. a test). Fail open to local handling rather than
        // panicking mid-request; a test that hits this and expects
        // forwarding will fail loudly on its own assertion instead.
        return next.run(req).await;
    };
    if !is_a_write(&req) {
        return next.run(req).await;
    }
    forward_to_primary(&primary_base_url, client, req).await
}

fn is_a_write(req: &Request) -> bool {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return true;
    }
    if req.uri().path().ends_with("/info/refs") {
        if let Some(query) = req.uri().query() {
            if query.split('&').any(|kv| kv == "service=git-receive-pack") {
                return true;
            }
        }
    }
    false
}

async fn forward_to_primary(primary_base_url: &str, client: reqwest::Client, req: Request) -> Response {
    let method = req.method().clone();
    let path_and_query = req.uri().path_and_query().map(|pq| pq.as_str().to_string()).unwrap_or_else(|| "/".to_string());
    let headers = req.headers().clone();
    let body = match axum::body::to_bytes(req.into_body(), MAX_FORWARDED_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("region-forwarding: failed to buffer the request body: {e}")).into_response(),
    };

    let url = format!("{}{path_and_query}", primary_base_url.trim_end_matches('/'));
    let reqwest_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("region-forwarding: invalid method {method}: {e}")).into_response(),
    };

    let mut builder = client.request(reqwest_method, &url).body(body);
    for (name, value) in headers.iter() {
        // `Host`/`Content-Length` are per-connection and would either be
        // wrong (this node's own bind address, not the primary's) or
        // recomputed by reqwest itself from the real body -- every other
        // header (Authorization included, so the primary applies the
        // exact same auth decision this node would have) is forwarded
        // verbatim.
        if name == axum::http::header::HOST || name == axum::http::header::CONTENT_LENGTH {
            continue;
        }
        builder = builder.header(name, value);
    }

    let upstream = match builder.send().await {
        Ok(resp) => resp,
        Err(e) => {
            tracing::error!(error = %e, url, "region-forwarding: failed to reach the primary region");
            return (StatusCode::BAD_GATEWAY, format!("region-forwarding: failed to reach the primary region: {e}")).into_response();
        }
    };

    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut response_headers = axum::http::HeaderMap::new();
    for (name, value) in upstream.headers().iter() {
        if let (Ok(name), Ok(value)) = (axum::http::HeaderName::from_bytes(name.as_str().as_bytes()), axum::http::HeaderValue::from_bytes(value.as_bytes())) {
            response_headers.append(name, value);
        }
    }
    let body = match upstream.bytes().await {
        Ok(b) => b,
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("region-forwarding: failed to read the primary's own response: {e}")).into_response(),
    };

    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    *response.headers_mut() = response_headers;
    response
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;

    fn get(path_and_query: &str) -> Request {
        Request::builder().method(Method::GET).uri(path_and_query).body(Body::empty()).unwrap()
    }

    #[test]
    fn a_plain_read_is_not_a_write() {
        assert!(!is_a_write(&get("/repos")));
        assert!(!is_a_write(&get("/repos/some-id/tree")));
    }

    #[test]
    fn a_fetch_preflight_is_not_a_write() {
        assert!(!is_a_write(&get("/some-repo.git/info/refs?service=git-upload-pack")));
    }

    #[test]
    fn a_push_preflight_is_a_write() {
        assert!(is_a_write(&get("/some-repo.git/info/refs?service=git-receive-pack")));
    }

    #[test]
    fn any_non_get_head_method_is_a_write() {
        for method in [Method::POST, Method::PATCH, Method::PUT, Method::DELETE] {
            let req = Request::builder().method(method.clone()).uri("/repos").body(Body::empty()).unwrap();
            assert!(is_a_write(&req), "{method} must be treated as a write");
        }
    }

    #[test]
    fn head_is_not_a_write() {
        let req = Request::builder().method(Method::HEAD).uri("/repos").body(Body::empty()).unwrap();
        assert!(!is_a_write(&req));
    }
}
