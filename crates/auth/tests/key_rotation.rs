//! P1-2's key-rotation DoD: "old key valid during grace window, new key
//! adopted within a defined window" — driven against a real, disposable
//! Keycloak, not the shared dev instance.
//!
//! **Why not the shared dev Keycloak** (`IMPLEMENTATION_PRINCIPLES.md` §1's
//! usual fixture, used by every other `auth`/`apps/server` test): rotating
//! the signing key is exactly the kind of destructive, stateful action that
//! would break every *other* test relying on a stable JWKS while this one
//! runs — and `cargo test` runs test binaries/functions concurrently by
//! default. A rotation test needs a Keycloak instance nothing else touches.
//! `testcontainers` gives us that: a fresh, disposable, single-use realm per
//! test run.
//!
//! **Environment requirement, local dev only:** this needs a real
//! container runtime reachable the way `testcontainers` (via `bollard`)
//! expects. On this project's Podman dev box that means
//! `DOCKER_HOST=unix:///run/user/<uid>/podman/podman.sock` in the
//! environment `cargo test` runs in — real CI (`.github/workflows/ci.yml`)
//! runs on GitHub-hosted runners with real Docker at the default socket, so
//! nothing extra is needed there. Verified directly (not assumed) that this
//! works: a real `quay.io/keycloak/keycloak:26.0` container with our realm
//! imported reaches a live token endpoint in ~11s.

use auth::{IdentityProvider, KeycloakJwtVerifier};
use std::time::Duration;
use testcontainers::core::{IntoContainerPort, Mount, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{GenericImage, ImageExt};

const ADMIN_USER: &str = "admin";
const ADMIN_PASSWORD: &str = "admin";
const REALM: &str = "platform";
const CLIENT_ID: &str = "platform-server";
const CLIENT_SECRET: &str = "platform-server-secret";
const EXPECTED_AUDIENCE: &str = "platform-api";

/// Starts a disposable Keycloak with this repo's real
/// `keycloak/realm-export.json` imported, and returns the base URL
/// (`http://127.0.0.1:<mapped-port>`).
///
/// **Real gotcha, worked around here, not just documented:** the checked-in
/// `keycloak/realm-export.json` is already SELinux-labelled for **exclusive**
/// use by the `podman compose`-launched Keycloak's own `:Z` bind mount — a
/// second container bind-mounting that same file path fails realm import
/// with a bare "Failed to run import" (no permission-denied message
/// surfaces; confirmed by correlating with `getenforce`/`ls -Z`). So this
/// copies the realm JSON into a fresh temp file and best-effort relabels it
/// (`chcon`, ignored if it fails — irrelevant/absent on non-SELinux hosts,
/// including real CI) before mounting *that* copy.
async fn start_keycloak() -> (testcontainers::ContainerAsync<GenericImage>, String) {
    let realm_json = concat!(env!("CARGO_MANIFEST_DIR"), "/../../keycloak/realm-export.json");
    let temp_dir = tempfile::tempdir().expect("failed to create temp dir for realm import");
    let realm_copy = temp_dir.path().join("realm-export.json");
    std::fs::copy(realm_json, &realm_copy).expect("failed to copy realm-export.json");
    // Best-effort: irrelevant (and expected to no-op or fail harmlessly) on
    // non-SELinux hosts, including real CI's Docker runners.
    let _ = std::process::Command::new("chcon").args(["-t", "container_file_t"]).arg(&realm_copy).status();

    let image = GenericImage::new("quay.io/keycloak/keycloak", "26.0")
        .with_wait_for(WaitFor::message_on_stdout("Running the server in development mode"))
        .with_env_var("KEYCLOAK_ADMIN", ADMIN_USER)
        .with_env_var("KEYCLOAK_ADMIN_PASSWORD", ADMIN_PASSWORD)
        .with_mount(Mount::bind_mount(
            realm_copy.to_str().expect("temp path should be valid UTF-8"),
            "/opt/keycloak/data/import/realm-export.json",
        ))
        .with_mapped_port(0, 8080.tcp())
        .with_cmd(vec!["start-dev", "--import-realm"]);

    let container = image.start().await.unwrap_or_else(|e| {
        panic!(
            "failed to start the Keycloak testcontainer: {e}\n\
             This test needs a reachable container runtime. On this project's Podman dev box, \
             set DOCKER_HOST=unix:///run/user/<uid>/podman/podman.sock before running `cargo test`. \
             Real CI runs on GitHub-hosted Docker runners and needs no extra setup — \
             see this file's module doc for the SELinux gotcha if this fails only locally."
        )
    });
    let port = container.get_host_port_ipv4(8080).await.expect("failed to get mapped port");
    let base_url = format!("http://127.0.0.1:{port}");

    // The container reaching WaitFor's log line doesn't guarantee the token
    // endpoint is already serving — poll it directly rather than assume.
    let client = reqwest::Client::new();
    let certs_url = format!("{base_url}/realms/{REALM}/protocol/openid-connect/certs");
    let mut ready = false;
    for _ in 0..60 {
        if let Ok(resp) = client.get(&certs_url).send().await {
            if resp.status().is_success() {
                ready = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(ready, "Keycloak's realm never became ready at {certs_url}");

    (container, base_url)
}

async fn fetch_client_token(base_url: &str) -> String {
    let resp: serde_json::Value = reqwest::Client::new()
        .post(format!("{base_url}/realms/{REALM}/protocol/openid-connect/token"))
        .form(&[
            ("grant_type", "client_credentials"),
            ("client_id", CLIENT_ID),
            ("client_secret", CLIENT_SECRET),
        ])
        .send()
        .await
        .expect("token request should complete")
        .json()
        .await
        .expect("token response should be JSON");
    resp["access_token"].as_str().expect("response should carry access_token").to_string()
}

/// Decodes a JWT's header (base64, no signature check — this is test setup,
/// not the code under test) to read `kid` for asserting *which* key signed
/// a given token.
fn token_kid(token: &str) -> String {
    let header_b64 = token.split('.').next().expect("token should have a header segment");
    use base64::Engine;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(header_b64)
        .expect("token header should be valid base64url");
    let header: serde_json::Value = serde_json::from_slice(&bytes).expect("token header should be JSON");
    header["kid"].as_str().expect("token header should carry kid").to_string()
}

async fn admin_token(base_url: &str) -> String {
    let resp: serde_json::Value = reqwest::Client::new()
        .post(format!("{base_url}/realms/master/protocol/openid-connect/token"))
        .form(&[
            ("grant_type", "password"),
            ("client_id", "admin-cli"),
            ("username", ADMIN_USER),
            ("password", ADMIN_PASSWORD),
        ])
        .send()
        .await
        .expect("admin token request should complete")
        .json()
        .await
        .expect("admin token response should be JSON");
    resp["access_token"].as_str().expect("admin response should carry access_token").to_string()
}

/// Rotates the realm's active signing key by adding a **second**
/// `rsa-generated` key provider at a higher priority than the existing one
/// — Keycloak picks the highest-priority *active* key for new signatures,
/// but keeps serving the old one from JWKS (the grace window this test
/// pins). Verified against a real Keycloak by hand before writing this
/// (not assumed from documentation): the existing key's `kid` stays in
/// JWKS, and freshly issued tokens immediately carry the new `kid`.
async fn rotate_signing_key(base_url: &str, admin_token: &str) {
    let client = reqwest::Client::new();

    let realm: serde_json::Value = client
        .get(format!("{base_url}/admin/realms/{REALM}"))
        .bearer_auth(admin_token)
        .send()
        .await
        .expect("realm lookup should complete")
        .json()
        .await
        .expect("realm response should be JSON");
    let realm_id = realm["id"].as_str().expect("realm response should carry id");

    let component = serde_json::json!({
        "name": "rsa-generated-rotated",
        "providerId": "rsa-generated",
        "providerType": "org.keycloak.keys.KeyProvider",
        "parentId": realm_id,
        "config": { "priority": ["200"], "enabled": ["true"], "active": ["true"] },
    });
    let resp = client
        .post(format!("{base_url}/admin/realms/{REALM}/components"))
        .bearer_auth(admin_token)
        .json(&component)
        .send()
        .await
        .expect("component creation request should complete");
    assert!(
        resp.status().is_success(),
        "creating the rotated key provider should succeed, got {}: {}",
        resp.status(),
        resp.text().await.unwrap_or_default()
    );
}

/// The actual DoD: old key valid during the grace window, new key adopted
/// within a defined window (here: immediately, via the reactive
/// unknown-`kid` refresh — no need to wait out the periodic-refresh
/// interval for this to work).
#[tokio::test]
async fn old_key_stays_valid_and_new_key_is_adopted_after_rotation() {
    let (_container, base_url) = start_keycloak().await;
    let certs_url = format!("{base_url}/realms/{REALM}/protocol/openid-connect/certs");

    // A verifier with a short cooldown, so the reactive refresh below isn't
    // throttled by the production 30s default — this test is about
    // correctness of adoption, not about re-proving the cooldown itself
    // (that's `auth`'s own unit-tested `maybe_refresh` logic).
    let verifier = KeycloakJwtVerifier::fetch_with_tuning(
        &certs_url,
        EXPECTED_AUDIENCE,
        Duration::from_millis(50),
        Duration::from_secs(24 * 60 * 60),
    )
    .await
    .unwrap_or_else(|e| panic!("failed to fetch initial JWKS: {e}"));

    // Before rotation: a real token verifies, signed by the one key that
    // exists so far.
    let old_token = fetch_client_token(&base_url).await;
    let old_kid = token_kid(&old_token);
    verifier.verify_token(&old_token).await.expect("pre-rotation token should verify");

    let admin_token = admin_token(&base_url).await;
    rotate_signing_key(&base_url, &admin_token).await;

    // Give Keycloak a moment to actually start using the new key for newly
    // issued tokens (component creation is synchronous, but poll briefly
    // rather than assume zero propagation delay).
    let mut new_token = fetch_client_token(&base_url).await;
    for _ in 0..20 {
        if token_kid(&new_token) != old_kid {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        new_token = fetch_client_token(&base_url).await;
    }
    let new_kid = token_kid(&new_token);
    assert_ne!(new_kid, old_kid, "a freshly issued token after rotation should carry a different kid");

    // New key adopted: our verifier has never seen `new_kid` before (it
    // only fetched JWKS once, before rotation) — this exercises the
    // reactive unknown-kid refresh path, not a lucky pre-existing cache hit.
    verifier
        .verify_token(&new_token)
        .await
        .expect("post-rotation token, signed by a kid this verifier has never seen, should still verify");

    // Old key still valid: grace window. The *same* old_token from before
    // rotation must still verify now that a second key exists.
    verifier.verify_token(&old_token).await.expect("pre-rotation token should remain valid during the grace window");
}
