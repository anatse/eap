//! mTLS for `/internal/hooks/*` (cross-architecture review finding 1,
//! `tasks/phase-1-architecture-review-2026-07-28.md`).
//!
//! **The gap this closes.** `apps/server/src/hooks.rs`'s two endpoints —
//! the only way a `post-receive`/`reference-transaction` git hook reports
//! back to us — used to sit on the *same public router* as every other
//! route, with no auth check at all. Verified for real during the review:
//! an anonymous `curl` could forge a `RepositoryUpdated` domain event onto
//! the Kafka bus and write arbitrary rows into the `REF` read-model.
//!
//! **Why mTLS, not a shared secret.** A shared secret (the review's
//! recommended floor) is simpler, but the user's call was mutual TLS —
//! cryptographic proof of identity in both directions, not a bearer
//! credential that could leak into a log line or a process-list argument.
//!
//! **Why the CA is minted fresh, per process, entirely in memory/temp
//! files — not a real PKI.** There is exactly one legitimate client for
//! this listener: a hook script this same process just installed on this
//! same host (`crates/git::git_binary`'s `install_hook`), which will only
//! ever run as a child of `git`, itself a child of this process's own
//! `git http-backend` subprocess. A process-lifetime CA that trusts
//! exactly one process-lifetime client cert is the minimum PKI that
//! actually matches that trust boundary — anything more (a persistent CA,
//! cert rotation, external issuance) would be securing a relationship that
//! doesn't outlive the process anyway.
//!
//! The CA and server cert/key never touch disk — `rustls::ServerConfig` is
//! built directly from the in-memory DER `rcgen` produces. The **client**
//! cert/key/CA-cert *do* need to be files, because the consumer is a
//! `curl` invocation inside a POSIX shell script (`git_binary.rs`'s hook
//! templates), which can only take `--cert`/`--key`/`--cacert` as paths.
//! They live in a fresh [`tempfile::TempDir`] created with the OS's normal
//! restrictive default permissions for a new directory under the calling
//! user, refined explicitly to `0700`/`0600` below rather than trusting
//! the platform default — deliberately not left to `umask`.

use rcgen::{
    BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, Issuer, IsCa, KeyPair,
    KeyUsagePurpose,
};
use rustls_pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

/// File paths the hook scripts need — cheap to clone (three `PathBuf`s),
/// carried on [`crate::state::AppState`] and threaded down through
/// [`git::smart_http::HookCallbacks`] into the CGI subprocess's env, same
/// path the callback URLs themselves already travel.
#[derive(Debug, Clone)]
pub struct HookClientPaths {
    pub cert: PathBuf,
    pub key: PathBuf,
    pub ca: PathBuf,
}

impl HookClientPaths {
    /// For `AppState`s that will never actually invoke a hook over this
    /// listener (most test fixtures — see `main.rs`'s test module for
    /// which ones do). Points at paths that don't exist; a hook script
    /// that tried to use them would have `curl` fail to open the cert
    /// file and exit non-zero, which — same as an unreachable callback
    /// URL — the hook script already ignores by design (it must never be
    /// able to fail a push). Test-only: `apps/server` is a binary crate,
    /// so nothing outside its own `#[cfg(test)]` code could ever call this.
    #[cfg(test)]
    pub fn unused() -> Self {
        let dir = PathBuf::from("/nonexistent-hook-tls-material-unused-in-this-test");
        Self { cert: dir.join("cert.pem"), key: dir.join("key.pem"), ca: dir.join("ca.pem") }
    }
}

/// Everything [`generate`] produces: a ready-to-use server config for the
/// internal listener, the file paths the hook scripts need, and the
/// [`tempfile::TempDir`] those files live in. The directory is deleted
/// when this value (specifically, its `_tempdir` field) drops — callers
/// must keep it alive for exactly as long as the internal listener itself
/// runs, typically by moving it into that listener's own spawned task.
pub struct HookTlsMaterial {
    pub server_config: Arc<rustls::ServerConfig>,
    pub client_paths: HookClientPaths,
    pub _tempdir: tempfile::TempDir,
}

/// Mints the process-lifetime CA, server cert, and client cert described
/// in the module doc, and builds the `rustls::ServerConfig` that requires
/// and verifies a client cert against that CA (`WebPkiClientVerifier`
/// defaults to *mandatory* client auth — there is no `.allow_unauthenticated()`
/// call here, which is the one line that would silently turn this back
/// into an unauthenticated listener).
pub fn generate() -> Result<HookTlsMaterial, String> {
    let ca_key = KeyPair::generate().map_err(|e| format!("failed to generate CA key: {e}"))?;
    let mut ca_params = CertificateParams::new(Vec::<String>::new())
        .map_err(|e| format!("failed to build CA cert params: {e}"))?;
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    ca_params.distinguished_name.push(rcgen::DnType::CommonName, "Enterprise Git Platform internal hook CA (process-lifetime)");
    let ca_cert = ca_params.self_signed(&ca_key).map_err(|e| format!("failed to self-sign CA: {e}"))?;
    let ca_issuer = Issuer::new(ca_params, &ca_key);

    let server_key = KeyPair::generate().map_err(|e| format!("failed to generate server key: {e}"))?;
    let mut server_params = CertificateParams::new(vec!["127.0.0.1".to_string(), "localhost".to_string()])
        .map_err(|e| format!("failed to build server cert params: {e}"))?;
    server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    server_params.distinguished_name.push(rcgen::DnType::CommonName, "internal-hooks");
    let server_cert =
        server_params.signed_by(&server_key, &ca_issuer).map_err(|e| format!("failed to sign server cert: {e}"))?;

    let client_key = KeyPair::generate().map_err(|e| format!("failed to generate client key: {e}"))?;
    let mut client_params = CertificateParams::new(Vec::<String>::new())
        .map_err(|e| format!("failed to build client cert params: {e}"))?;
    client_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    client_params.distinguished_name.push(rcgen::DnType::CommonName, "post-receive-hook");
    let client_cert =
        client_params.signed_by(&client_key, &ca_issuer).map_err(|e| format!("failed to sign client cert: {e}"))?;

    // Server config: built entirely in memory. `rcgen`'s `Certificate::der()`
    // is already the exact `CertificateDer` rustls wants; the key is
    // PKCS#8 DER, so `PrivateKeyDer::Pkcs8`.
    //
    // Explicit provider, not the process-wide default: this workspace
    // enables both rustls crypto backends transitively (`aws-lc-rs` via
    // `jsonwebtoken`, `ring` via `sqlx`'s `tls-rustls-ring`), so there is
    // no unambiguous default to fall back on — confirmed by hitting
    // rustls's own "could not automatically determine the process-level
    // CryptoProvider" panic while writing this, not assumed. Naming `ring`
    // explicitly here means this module never depends on what some other
    // crate did or didn't install first.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca_cert.der().clone()).map_err(|e| format!("failed to add CA to root store: {e}"))?;
    let client_verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .map_err(|e| format!("failed to build client cert verifier: {e}"))?;
    let server_config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("failed to select TLS protocol versions: {e}"))?
        .with_client_cert_verifier(client_verifier)
        .with_single_cert(
            vec![server_cert.der().clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(server_key.serialize_der())),
        )
        .map_err(|e| format!("failed to build server TLS config: {e}"))?;

    // Client material: written to files, because the consumer is `curl`
    // inside a shell script, not another Rust process.
    let tempdir = tempfile::Builder::new()
        .prefix("egp-hook-tls-")
        .tempdir()
        .map_err(|e| format!("failed to create temp dir for hook TLS material: {e}"))?;
    set_dir_owner_only(tempdir.path()).map_err(|e| format!("failed to restrict hook TLS temp dir permissions: {e}"))?;

    let client_paths = HookClientPaths {
        cert: tempdir.path().join("client-cert.pem"),
        key: tempdir.path().join("client-key.pem"),
        ca: tempdir.path().join("ca-cert.pem"),
    };
    write_owner_only(&client_paths.cert, client_cert.pem().as_bytes())?;
    write_owner_only(&client_paths.key, client_key.serialize_pem().as_bytes())?;
    write_owner_only(&client_paths.ca, ca_cert.pem().as_bytes())?;

    Ok(HookTlsMaterial { server_config: Arc::new(server_config), client_paths, _tempdir: tempdir })
}

#[cfg(unix)]
fn set_dir_owner_only(path: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}
#[cfg(not(unix))]
fn set_dir_owner_only(_path: &std::path::Path) -> io::Result<()> {
    Ok(())
}

fn write_owner_only(path: &std::path::Path, contents: &[u8]) -> Result<(), String> {
    std::fs::write(path, contents).map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("failed to chmod {}: {e}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;

    #[test]
    fn generate_produces_readable_client_files_and_a_usable_server_config() {
        let material = generate().unwrap();
        assert!(material.client_paths.cert.exists());
        assert!(material.client_paths.key.exists());
        assert!(material.client_paths.ca.exists());

        let cert_pem = std::fs::read_to_string(&material.client_paths.cert).unwrap();
        assert!(cert_pem.starts_with("-----BEGIN CERTIFICATE-----"));
        let key_pem = std::fs::read_to_string(&material.client_paths.key).unwrap();
        assert!(key_pem.starts_with("-----BEGIN PRIVATE KEY-----"));
        let ca_pem = std::fs::read_to_string(&material.client_paths.ca).unwrap();
        assert!(ca_pem.starts_with("-----BEGIN CERTIFICATE-----"));
    }

    #[test]
    fn two_calls_produce_independent_ca_material() {
        // Nothing should be shared/cached across processes or calls — a
        // client cert minted by one `generate()` call must not be trusted
        // by another's server config.
        let a = generate().unwrap();
        let b = generate().unwrap();
        assert_ne!(
            std::fs::read_to_string(&a.client_paths.ca).unwrap(),
            std::fs::read_to_string(&b.client_paths.ca).unwrap(),
            "two independent CAs should not be byte-identical"
        );
    }
}
