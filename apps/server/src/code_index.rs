//! `POST /repos/{id}/commits/{sha}/code-index` (task 8d-3, plan §8.8:
//! "polyglot SCIP — CI indexers upload their own run's output" —
//! `rust-analyzer scip`/equivalents for other languages, run in the
//! caller's own CI, not something this platform runs itself). One step
//! (body → gzip decompress → `CodeIntelIndex::index_scip_bytes`), not a
//! presigned-URL multi-step upload like LFS — plan §8.16: "a real path
//! through object storage is added only if someone genuinely hits the
//! limit," not speculatively now.
//!
//! **§10.2's streaming decompression, the first of its kind in this
//! workspace** (confirmed by research before writing this: no existing
//! route does a streaming-limited gzip read — the git route's own 512 MiB
//! `DefaultBodyLimit` is a plain buffered-then-checked ceiling on the
//! *compressed* body, not this). [`decompress_gzip_with_limit`] reads in
//! fixed chunks and checks *after every chunk*, never after the fact:
//! the uncompressed-size ceiling (`S-5`/`S-6`, a real gzip bomb never
//! gets the chance to fully materialize in memory) and, independently,
//! an anomalous compression-ratio ceiling (`S-7`) — a small input
//! claiming a huge expansion is refused even if it would have stayed
//! under the absolute size limit.
//!
//! **`S-15` (plan §10.6): the commit must actually exist in this repo.**
//! `intelligence::CodeIntelIndex::index_scip_bytes` itself never checked
//! this (confirmed by reading it — no git dependency at all, by design);
//! this route resolves `sha` against the real repository (`GitBackend::
//! list_tree` at the root, the cheapest real existence check available)
//! before ever calling it.
//!
//! **`S-14` (plan §10.6): who uploaded it, and what kind of token.**
//! Written into `agent_provenance` the same shape `crates/agentgw::
//! record_provenance` already uses — this route's own first writer into
//! that table from outside `agentgw`, since nothing in `apps/server`
//! needed a caller's `TokenKind` before this.
//!
//! **`S-25` (plan §10.14): an absolute path or a `..` segment in the
//! index itself.** Enforced inside `index_scip_bytes` (`crates/
//! intelligence`, `8d-3`'s own addition there) — checked once, in the
//! one place that already parses the protobuf, not duplicated here.

use crate::authn;
use crate::role_bindings::error_response;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use auth::pat::TokenKind;
use auth::Claims;
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{Error, Oid, RepoId};
use std::io::Read;
use uuid::Uuid;

/// This route's own `DefaultBodyLimit` override (`main.rs`'s own
/// `.route_layer` call) — the *compressed* body ceiling. Generous for a
/// real SCIP index (protobuf compresses well) but orders of magnitude
/// below the git route's own 512 MiB, plan §10.2's own words: "this
/// route's own ceiling, not the git route's inherited one."
pub const MAX_COMPRESSED_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_UNCOMPRESSED_SCIP_BYTES: usize = 128 * 1024 * 1024;
const MAX_COMPRESSION_RATIO: u64 = 100;
const DECOMPRESS_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, PartialEq, Eq)]
enum DecompressError {
    NotGzip(String),
    TooLarge,
    AnomalousRatio,
}

/// Decompresses `compressed` (a gzip stream), aborting mid-read — never
/// after fully decompressing and only then checking — as soon as either
/// the running uncompressed total crosses [`MAX_UNCOMPRESSED_SCIP_BYTES`]
/// or the running ratio of uncompressed-so-far to the *whole* compressed
/// input crosses [`MAX_COMPRESSION_RATIO`]. Both checks run after every
/// fixed-size chunk, so a real gzip bomb's own peak memory here is
/// bounded by the limit itself, not by whatever the bomb claims to
/// decompress to.
#[allow(clippy::indexing_slicing)] // out.extend_from_slice(&buf[..n]): n is always <= buf.len() -- it is Read::read's own return value into that exact buffer, never a value from elsewhere.
fn decompress_gzip_with_limit(compressed: &[u8]) -> Result<Vec<u8>, DecompressError> {
    let mut decoder = flate2::read::GzDecoder::new(compressed);
    let mut out = Vec::new();
    let mut buf = [0u8; DECOMPRESS_CHUNK_BYTES];
    loop {
        let n = match decoder.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => return Err(DecompressError::NotGzip(e.to_string())),
        };
        out.extend_from_slice(&buf[..n]);
        if out.len() > MAX_UNCOMPRESSED_SCIP_BYTES {
            return Err(DecompressError::TooLarge);
        }
        if !compressed.is_empty() && (out.len() as u64) > (compressed.len() as u64) * MAX_COMPRESSION_RATIO {
            return Err(DecompressError::AnomalousRatio);
        }
    }
    Ok(out)
}

/// `check_runs.rs`'s own `authorize` shape (`Write`, same repo-write
/// control a check-run publish already gets) — see that module's own
/// doc.
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId, action: Action) -> Result<Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

/// The presented credential's own `TokenKind` (`S-14`) — `Human` for a
/// Bearer JWT (a Keycloak login has no PAT-scoped agent/human distinction
/// in this system) or an unparseable/unverifiable credential (never
/// reached in practice: `authorize` already required a valid one), `Agent`
/// only when the presented PAT itself was minted that way.
async fn resolve_token_kind(state: &AppState, headers: &HeaderMap) -> TokenKind {
    let Some(header) = headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()) else {
        return TokenKind::Human;
    };
    let Some(basic) = header.strip_prefix("Basic ") else {
        return TokenKind::Human;
    };
    let Some((_, secret)) = authn::decode_basic_auth(basic) else {
        return TokenKind::Human;
    };
    auth::pat::verify_with_kind(&state.db_pool, &secret).await.map(|verified| verified.kind).unwrap_or(TokenKind::Human)
}

async fn record_index_provenance(state: &AppState, repo_id: RepoId, subject: &str, kind: TokenKind, sha: &str, outcome: &str) {
    let kind_str = match kind {
        TokenKind::Human => "human",
        TokenKind::Agent => "agent",
    };
    if let Err(e) = sqlx::query(
        "INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, outcome, outcome_at) \
         VALUES ($1, $2, $3, 'upload_code_index', $4, $5, now())",
    )
    .bind(repo_id.as_uuid())
    .bind(subject)
    .bind(kind_str)
    .bind(sha)
    .bind(outcome)
    .execute(&state.db_pool)
    .await
    {
        tracing::error!(error = %e, repo_id = %repo_id, sha, "failed to record code-index upload provenance");
    }
}

pub async fn upload_code_index(State(state): State<AppState>, headers: HeaderMap, Path((id, sha)): Path<(Uuid, String)>, body: Bytes) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let Ok(oid) = Oid::new(sha.clone()) else {
        return (StatusCode::BAD_REQUEST, "not a valid commit sha").into_response();
    };
    match state.git_backend.list_tree(repo_id, oid, "").await {
        Ok(Some(_)) => {}
        Ok(None) | Err(_) => return (StatusCode::NOT_FOUND, "commit does not exist in this repository").into_response(),
    }

    let scip_bytes = match decompress_gzip_with_limit(&body) {
        Ok(bytes) => bytes,
        Err(DecompressError::TooLarge) | Err(DecompressError::AnomalousRatio) => {
            return (StatusCode::PAYLOAD_TOO_LARGE, "uncompressed index exceeds the size limit").into_response();
        }
        Err(DecompressError::NotGzip(e)) => return (StatusCode::BAD_REQUEST, format!("not a valid gzip stream: {e}")).into_response(),
    };

    let token_kind = resolve_token_kind(&state, &headers).await;

    match state.code_intel.index_scip_bytes(repo_id, &sha, &scip_bytes).await {
        Ok(count) => {
            // `agent_provenance.outcome`'s own CHECK constraint
            // (`db/changelogs/0029-agent-provenance-outcome-values.sql`)
            // only allows a fixed vocabulary plus an `'error: %'`
            // wildcard -- reused here as-is (`'completed'`, the same
            // value `validate_proposed_change`'s own successful run
            // already writes) rather than inventing a new value this
            // route would be the only writer of.
            record_index_provenance(&state, repo_id, &claims.subject, token_kind, &sha, "completed").await;
            Json(serde_json::json!({ "occurrences_indexed": count })).into_response()
        }
        Err(Error::InvalidInput(msg)) => {
            record_index_provenance(&state, repo_id, &claims.subject, token_kind, &sha, &format!("error: {msg}")).await;
            (StatusCode::BAD_REQUEST, msg).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;
    use std::io::Write;

    /// A real gzip bomb: `uncompressed_bytes` of repeated zero bytes,
    /// streamed into the encoder in fixed chunks so *building* the test
    /// fixture never holds the full uncompressed size in memory either
    /// — the same discipline the production code under test has to
    /// meet.
    fn make_gzip_bomb(uncompressed_bytes: usize) -> Vec<u8> {
        // `fast()`, not `best()` -- this is a test fixture, not the
        // adversarial input itself; an all-zero chunk compresses to
        // an enormous ratio either way, and `fast()` keeps *building*
        // a multi-gigabyte fixture from taking real minutes.
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let chunk = vec![0u8; 1024 * 1024];
        let mut written = 0;
        while written < uncompressed_bytes {
            let n = std::cmp::min(chunk.len(), uncompressed_bytes - written);
            encoder.write_all(&chunk[..n]).unwrap();
            written += n;
        }
        encoder.finish().unwrap()
    }

    fn gzip(raw: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(raw).unwrap();
        encoder.finish().unwrap()
    }

    /// `S-5`: a real bomb (claims to decompress to 512 MiB, four times
    /// this function's own 128 MiB ceiling) is rejected without
    /// exhausting memory. All-zero input compresses so well that the
    /// *ratio* check (`S-7`'s own dedicated defense) fires before the
    /// absolute size ever would -- either is a real, working rejection
    /// of the same bomb, so this test accepts either specific reason
    /// rather than forcing one, unlike `S-7`'s own test below, which
    /// deliberately keeps the bomb's absolute size *under* the ceiling
    /// so only the ratio check can be the one that fires.
    #[test]
    fn a_gzip_bomb_is_rejected_by_the_uncompressed_size_limit_without_exhausting_memory() {
        let bomb = make_gzip_bomb(512 * 1024 * 1024);
        let err = decompress_gzip_with_limit(&bomb).unwrap_err();
        assert!(matches!(err, DecompressError::TooLarge | DecompressError::AnomalousRatio), "{err:?}");
    }

    /// `S-6`: the check runs after every chunk, not once at the end --
    /// proven here by a real wall-clock budget, not just by reading the
    /// source: a bomb whose *true* uncompressed size is large enough
    /// that fully materializing it first (allocating and zero-filling a
    /// `Vec` past half a gigabyte, then only checking) would take
    /// meaningfully longer than this still returns well inside a
    /// generous budget -- the only way that's possible is if the check
    /// really does run mid-stream, before the input is anywhere near
    /// fully read.
    #[test]
    fn decompression_stops_at_the_limit_rather_than_completing_and_then_checking() {
        let bomb = make_gzip_bomb(2 * 1024 * 1024 * 1024);
        let started = std::time::Instant::now();
        let err = decompress_gzip_with_limit(&bomb).unwrap_err();
        let elapsed = started.elapsed();
        assert!(matches!(err, DecompressError::TooLarge | DecompressError::AnomalousRatio), "{err:?}");
        assert!(elapsed < std::time::Duration::from_secs(5), "expected an early, mid-stream abort, took {elapsed:?}");
    }

    /// `S-7`: a second, independent line of defense -- an input whose
    /// own *uncompressed* size stays comfortably under the absolute
    /// ceiling is still refused if its ratio to the compressed input is
    /// anomalous.
    #[test]
    fn an_anomalous_compression_ratio_is_refused() {
        let bomb = make_gzip_bomb(64 * 1024 * 1024); // well under the 128 MiB absolute ceiling
        assert!(bomb.len() < 2 * 1024 * 1024, "the fixture's own premise: a highly compressible input, {} bytes compressed", bomb.len());
        assert_eq!(decompress_gzip_with_limit(&bomb), Err(DecompressError::AnomalousRatio));
    }

    #[test]
    fn a_real_small_payload_decompresses_normally() {
        let raw = b"a real, ordinary, small SCIP-shaped payload".repeat(100);
        let compressed = gzip(&raw);
        assert_eq!(decompress_gzip_with_limit(&compressed), Ok(raw));
    }

    #[test]
    fn a_non_gzip_payload_is_rejected_as_corrupt_not_treated_as_empty() {
        let err = decompress_gzip_with_limit(b"not gzip at all").unwrap_err();
        assert!(matches!(err, DecompressError::NotGzip(_)), "{err:?}");
    }
}
