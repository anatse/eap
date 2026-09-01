//! The SSH git transport (P3-6, `P3-T6`) — a real `russh` server serving
//! `git-upload-pack`/`git-receive-pack` over SSH public-key auth, the
//! second real transport alongside `git_http.rs`'s Smart HTTP route. Owns
//! exactly what `crates/git::ssh_transport` deliberately does not (that
//! crate must never depend on `auth` or an SSH server implementation,
//! §4.1's forbidden edge): authentication (matching the offered public
//! key against `auth::ssh_key`), authorization (the same
//! `state.authorizer.enforce` every other route calls), the write lease
//! (PFIX-7, the same `lease` module `git_http.rs` uses), and the hook
//! callback URLs (the same `HookCallbacks` shape, pointed at the same
//! internal mTLS listener) — then hands off to
//! `git::ssh_transport::spawn_git_over_ssh` for the actual subprocess.
//!
//! **The SSH username is ignored, same convention as PAT-over-HTTPS's
//! Basic-auth username** (`auth::PlatformIdentityProvider::authenticate`'s
//! own doc: "the token itself carries and proves its own owner"). Here,
//! the *key* proves the owner — `russh` verifies the client actually
//! holds the private key before `auth_publickey` is ever called
//! (`ARCHITECTURE.md` §3.3: "SSH Key Validator ... matches SSH public
//! keys," matching, not re-verifying).
//!
//! **Host key persistence**: generated once and written to
//! `AppConfig::ssh_host_key_path`, loaded on every subsequent boot — a
//! fresh key every restart would make every real SSH client complain
//! about a changed host key on every redeploy, which no real deployment
//! wants (`ARCHITECTURE.md`'s own "never a real deployment's posture"
//! bar for dev-mode shortcuts — this one isn't even dev-mode-only, a
//! real deployment needs a stable host key too).

use crate::git_http::resolve_repository;
use crate::lease;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use git::ssh_transport::{spawn_git_over_ssh, SshGitService};
use russh::keys::ssh_key::LineEnding;
use russh::keys::{Algorithm, HashAlg, PrivateKey};
use russh::server::{self, Auth, Msg, Session};
use russh::{Channel, ChannelId};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::ChildStdin;

/// Loads the persisted host key, or generates and persists a new one —
/// see the module doc for why this must survive a restart.
#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn load_or_generate_host_key(path: &Path) -> PrivateKey {
    if let Ok(key) = PrivateKey::read_openssh_file(path) {
        return key;
    }
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).expect("failed to generate an SSH host key");
    if let Some(parent) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            tracing::warn!(error = %e, path = %parent.display(), "failed to create the SSH host key's parent directory");
        }
    }
    key.write_openssh_file(path, LineEnding::default())
        .unwrap_or_else(|e| panic!("failed to persist the generated SSH host key to {}: {e}", path.display()));
    key
}

#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
pub fn build_config(host_key: PrivateKey) -> Arc<server::Config> {
    Arc::new(server::Config { keys: vec![host_key], ..Default::default() })
}

#[derive(Clone)]
pub struct SshServer {
    state: AppState,
}

impl SshServer {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

impl server::Server for SshServer {
    type Handler = SshSession;

    fn new_client(&mut self, _peer_addr: Option<std::net::SocketAddr>) -> SshSession {
        SshSession { state: self.state.clone(), claims: None, channels: HashMap::new() }
    }

    fn handle_session_error(&mut self, error: russh::Error) {
        tracing::warn!(error = %error, "SSH session error");
    }
}

struct ChannelState {
    /// Taken (and dropped, closing the pipe) on `channel_eof` — the
    /// normal "client is done sending" signal a real git client always
    /// sends once its own side of the negotiation is complete.
    stdin: Option<ChildStdin>,
}

pub struct SshSession {
    state: AppState,
    /// Set once `auth_publickey` accepts — every `exec_request` after
    /// that point reuses this same identity, matching how one SSH
    /// connection is one authenticated session for its whole lifetime
    /// (unlike HTTP, where every request re-authenticates).
    claims: Option<auth::Claims>,
    channels: HashMap<ChannelId, ChannelState>,
}

impl server::Handler for SshSession {
    type Error = russh::Error;

    /// Accepts every *offered* key so the real check (below) gets a
    /// chance to run — `russh`'s own doc: rejecting here should not
    /// normally count toward an auth-attempt limit, since the client is
    /// just asking "would this key work," not yet proving it holds it.
    async fn auth_publickey_offered(&mut self, _user: &str, _public_key: &russh::keys::PublicKey) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    /// Called only *after* `russh` has already verified the client
    /// really holds the private key matching `public_key` — this is
    /// purely "is that key registered, and to whom" (see the module doc).
    async fn auth_publickey(&mut self, _user: &str, public_key: &russh::keys::PublicKey) -> Result<Auth, Self::Error> {
        let fingerprint = public_key.fingerprint(HashAlg::Sha256).to_string();
        match self.state.identity_provider.authenticate_ssh_key(&fingerprint).await {
            Ok(claims) => {
                tracing::info!(subject = %claims.subject, fingerprint = %fingerprint, "SSH public-key auth accepted");
                self.claims = Some(claims);
                Ok(Auth::Accept)
            }
            Err(e) => {
                tracing::info!(error = %e, fingerprint = %fingerprint, "SSH public-key auth rejected");
                Ok(Auth::reject())
            }
        }
    }

    async fn channel_open_session(&mut self, _channel: Channel<Msg>, reply: server::ChannelOpenHandle, _session: &mut Session) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    /// The client's `git-upload-pack '<path>'` / `git-receive-pack
    /// '<path>'` exec command — see the module doc for the full
    /// resolve/authorize/lease/spawn sequence. Rejects (via
    /// `channel_failure`, never a hard disconnect — a real git client
    /// reports this to the user as a clean "remote rejected" rather than
    /// a broken-pipe-looking failure) at the first check that doesn't
    /// pass, exactly mirroring `git_http::handler`'s own gate order:
    /// authenticated, then resolvable, then authorized, then (for a
    /// write) leased.
    #[allow(clippy::indexing_slicing)] // buf[..n]: n is Read::read's own return value into that exact buffer on both the stdout and stderr copy loops below, never a value from elsewhere.
    async fn exec_request(&mut self, channel: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).to_string();
        let Some((service, raw_path)) = SshGitService::parse_exec_command(&command) else {
            tracing::debug!(command = %command, "unrecognized SSH exec command");
            session.channel_failure(channel)?;
            return Ok(());
        };

        let Some(claims) = self.claims.clone() else {
            // Unreachable in practice -- `russh` only opens a channel
            // after a successful auth -- but never trust that from
            // inside the handler itself.
            session.channel_failure(channel)?;
            return Ok(());
        };

        let address = raw_path.trim_start_matches('/').trim_end_matches(".git");
        let Some(repo_id) = resolve_repository(&self.state, address).await else {
            tracing::debug!(address = %address, "SSH: repository not found");
            session.channel_failure(channel)?;
            return Ok(());
        };

        let action = match service {
            SshGitService::UploadPack => Action::Read,
            SshGitService::ReceivePack => Action::Write,
        };
        if let Err(e) = self.state.authorizer.enforce(&claims, Resource::Repository(repo_id), action).await {
            tracing::info!(error = %e, subject = %claims.subject, repo_id = %repo_id, "SSH: authorization denied");
            session.channel_failure(channel)?;
            return Ok(());
        }

        // PFIX-7: same narrow "only the write takes the lease" rule
        // `git_http::handler`'s own doc states -- upload-pack (clone/
        // fetch) never takes it, keeping every SSH read fully stateless
        // across nodes too.
        let lease_handle = if service == SshGitService::ReceivePack {
            match lease::acquire_waiting(&self.state.db_pool, repo_id.as_uuid(), lease::PUSH, &self.state.node_id).await {
                Ok(Some(handle)) => Some(handle),
                Ok(None) => {
                    tracing::warn!(repo_id = %repo_id, "SSH: timed out waiting for the repository write lease");
                    session.channel_failure(channel)?;
                    return Ok(());
                }
                Err(e) => {
                    tracing::error!(error = %e, repo_id = %repo_id, "SSH: failed to claim the repository write lease");
                    session.channel_failure(channel)?;
                    return Ok(());
                }
            }
        } else {
            None
        };

        let repo_dir = self.state.storage.repo_dir(repo_id);
        let post_receive_url = format!("{}/internal/hooks/post-receive", self.state.callback_base_url);
        let ref_txn_url = format!("{}/internal/hooks/reference-transaction", self.state.callback_base_url);
        let fence_url = format!("{}/internal/hooks/fence-check", self.state.callback_base_url);
        let branch_protection_url = format!("{}/internal/hooks/branch-protection-check", self.state.callback_base_url);
        let callbacks = git::smart_http::HookCallbacks {
            post_receive: &post_receive_url,
            reference_transaction: &ref_txn_url,
            fence_check: &fence_url,
            branch_protection_check: &branch_protection_url,
            pusher_subject: &claims.subject,
            client_cert_path: &self.state.hook_client_paths.cert.to_string_lossy(),
            client_key_path: &self.state.hook_client_paths.key.to_string_lossy(),
            ca_cert_path: &self.state.hook_client_paths.ca.to_string_lossy(),
        };

        let mut child = match spawn_git_over_ssh(&repo_dir, service, &callbacks) {
            Ok(child) => child,
            Err(e) => {
                tracing::error!(error = %e, repo_id = %repo_id, "SSH: failed to spawn git subprocess");
                if let Some(handle) = lease_handle {
                    let _ = lease::release(&self.state.db_pool, &handle).await;
                }
                session.channel_failure(channel)?;
                return Ok(());
            }
        };

        let stdin = child.stdin.take();
        let mut stdout = child.stdout.take();
        let mut stderr = child.stderr.take();
        self.channels.insert(channel, ChannelState { stdin });

        // The renew task (a heartbeat for the life of the push) and the
        // final release both live inside this one monitor task, the same
        // "one task owns the lease's whole lifecycle" shape
        // `git_http::handler` uses -- just moved into a spawned task here
        // since exec_request itself must return promptly (the real work
        // happens over the channel's remaining lifetime, not within this
        // one call).
        let handle = session.handle();
        let db_pool = self.state.db_pool.clone();
        let renew_lease_handle = lease_handle.clone();
        let renew_task = renew_lease_handle.map(|lh| {
            let db_pool = db_pool.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(lease::RENEW_INTERVAL).await;
                    match lease::renew(&db_pool, &lh).await {
                        Ok(true) => {}
                        Ok(false) => {
                            tracing::error!(repo_id = %lh.repo_id, "SSH: failed to renew the write lease -- another node may now hold it");
                            break;
                        }
                        Err(e) => tracing::error!(error = %e, repo_id = %lh.repo_id, "SSH: failed to renew the write lease, will retry"),
                    }
                }
            })
        });

        tokio::spawn(async move {
            if let Some(stdout) = stdout.as_mut() {
                let mut buf = [0u8; 32 * 1024];
                loop {
                    match stdout.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => {
                            if handle.data(channel, buf[..n].to_vec()).await.is_err() {
                                break;
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "SSH: error reading git subprocess stdout");
                            break;
                        }
                    }
                }
            }
            if let Some(stderr) = stderr.as_mut() {
                let mut buf = [0u8; 8 * 1024];
                while let Ok(n) = stderr.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    // SSH_EXTENDED_DATA_STDERR (RFC 4254 §5.2) -- the real
                    // convention for a channel's stderr stream.
                    let _ = handle.extended_data(channel, 1, buf[..n].to_vec()).await;
                }
            }

            let exit_code = match child.wait().await {
                Ok(status) => status.code().unwrap_or(1) as u32,
                Err(e) => {
                    tracing::warn!(error = %e, "SSH: error waiting for git subprocess to exit");
                    1
                }
            };

            if let Some(task) = renew_task {
                task.abort();
            }
            if let Some(lh) = lease_handle {
                if let Err(e) = lease::release(&db_pool, &lh).await {
                    tracing::error!(error = %e, repo_id = %lh.repo_id, "SSH: failed to release the repository write lease");
                }
            }

            let _ = handle.exit_status_request(channel, exit_code).await;
            let _ = handle.eof(channel).await;
            let _ = handle.close(channel).await;
        });

        session.channel_success(channel)?;
        Ok(())
    }

    /// Client data on the channel is the git protocol's own wants/haves/
    /// pack-data stream -- forwarded straight to the subprocess's stdin,
    /// no interpretation.
    async fn data(&mut self, channel: ChannelId, data: &[u8], _session: &mut Session) -> Result<(), Self::Error> {
        if let Some(state) = self.channels.get_mut(&channel) {
            if let Some(stdin) = state.stdin.as_mut() {
                if let Err(e) = stdin.write_all(data).await {
                    tracing::warn!(error = %e, "SSH: failed to write to git subprocess stdin");
                }
            }
        }
        Ok(())
    }

    /// The client has sent everything it's going to send -- closing
    /// stdin is the real EOF signal `upload-pack`/`receive-pack` needs to
    /// know the negotiation input is complete and it may finish up.
    async fn channel_eof(&mut self, channel: ChannelId, _session: &mut Session) -> Result<(), Self::Error> {
        if let Some(state) = self.channels.get_mut(&channel) {
            state.stdin = None; // dropping the ChildStdin closes the pipe
        }
        Ok(())
    }

    async fn channel_close(&mut self, channel: ChannelId, _session: &mut Session) -> Result<(), Self::Error> {
        self.channels.remove(&channel);
        Ok(())
    }
}
