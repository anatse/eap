//! Native TLS for the *main* listener (`AppConfig::bind_addr`), opt-in via
//! `AppConfig::tls_enabled` — a real HTTPS mode for environments that
//! never stood up the nginx-class gateway `ARCHITECTURE.md`'s own
//! deployment diagram assumes terminates TLS upstream of this process.
//!
//! **A self-signed cert, not a real CA-issued one** — the only honest
//! choice for a process that doesn't know its own real hostname/domain
//! ahead of time (this sandbox included). A real deployment with a real
//! domain should keep using the documented upstream-gateway path (or
//! point `tls_cert_path`/`tls_key_path` at a real cert/key pair — this
//! module only *generates* one when neither file exists yet, see
//! [`load_or_generate`]). Browsers will show a one-time trust warning for
//! a self-signed cert; that's expected, not a bug to route around here.
//!
//! **Persisted across restarts, same reasoning `ssh_server::load_or_generate_host_key`
//! already established for the SSH host key**: regenerating a fresh
//! self-signed cert on every boot would mean re-earning a browser's trust
//! (or re-clicking through its warning) every single restart, not just
//! once per machine.
//!
//! **No client-cert verification** — unlike `internal_tls.rs`'s mTLS
//! listener (which has exactly one legitimate client: a hook script this
//! same process just installed), this listener's whole point is to be
//! reachable by an arbitrary real browser. One-way TLS — the client
//! verifies the server's cert; the server doesn't ask the client for one
//! — is the correct, standard shape for that.

use rcgen::{CertificateParams, ExtendedKeyUsagePurpose, KeyPair};
use rustls_pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use std::path::Path;
use std::sync::Arc;

/// Loads a cert/key pair from `cert_path`/`key_path` if both already
/// exist, otherwise mints a fresh self-signed one (SANs `127.0.0.1` and
/// `localhost` — every hostname this codebase's own dev/demo tooling
/// already insists on, per `web/vite.config.ts`'s own "must match the
/// JWT `iss` claim exactly" note) and persists it there for next time.
#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn load_or_generate(cert_path: &Path, key_path: &Path) -> Arc<rustls::ServerConfig> {
    let (cert_der, key_der) = match (std::fs::read(cert_path), std::fs::read(key_path)) {
        (Ok(cert_pem), Ok(key_pem)) => match (
            rustls_pemfile::certs(&mut cert_pem.as_slice()).collect::<Result<Vec<_>, _>>(),
            rustls_pemfile::private_key(&mut key_pem.as_slice()),
        ) {
            (Ok(certs), Ok(Some(key))) if !certs.is_empty() => (certs, key),
            _ => generate_and_persist(cert_path, key_path),
        },
        _ => generate_and_persist(cert_path, key_path),
    };

    // Same "explicit provider, not the process-wide default" reasoning
    // `internal_tls.rs` already documents: this workspace enables both
    // rustls crypto backends transitively, so there's no unambiguous
    // default to fall back on.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap_or_else(|e| panic!("failed to select TLS protocol versions: {e}"))
        .with_no_client_auth()
        .with_single_cert(cert_der, key_der)
        .unwrap_or_else(|e| panic!("failed to build the main listener's TLS config: {e}"));
    Arc::new(server_config)
}

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
fn generate_and_persist(
    cert_path: &Path,
    key_path: &Path,
) -> (Vec<rustls_pki_types::CertificateDer<'static>>, PrivateKeyDer<'static>) {
    let key_pair = KeyPair::generate().unwrap_or_else(|e| panic!("failed to generate the main listener's TLS key: {e}"));
    let mut params = CertificateParams::new(vec!["127.0.0.1".to_string(), "localhost".to_string()])
        .unwrap_or_else(|e| panic!("failed to build the main listener's TLS cert params: {e}"));
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.distinguished_name.push(rcgen::DnType::CommonName, "Enterprise Git Platform (self-signed dev cert)");
    let cert = params.self_signed(&key_pair).unwrap_or_else(|e| panic!("failed to self-sign the main listener's TLS cert: {e}"));

    if let Some(parent) = cert_path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            tracing::warn!(error = %e, path = %parent.display(), "failed to create the TLS cert's parent directory");
        }
    }
    std::fs::write(cert_path, cert.pem())
        .unwrap_or_else(|e| panic!("failed to persist the generated TLS cert to {}: {e}", cert_path.display()));
    std::fs::write(key_path, key_pair.serialize_pem())
        .unwrap_or_else(|e| panic!("failed to persist the generated TLS key to {}: {e}", key_path.display()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(key_path, std::fs::Permissions::from_mode(0o600));
    }

    (vec![cert.der().clone()], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pair.serialize_der())))
}
