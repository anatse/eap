//! What a caller of [`crate::serve`] can ask of the boot and learn from it. Production
//! (`async_main`) asks for nothing; the boot regression test asks for the bound addresses.

use std::net::SocketAddr;

/// The addresses the server bound, sent once everything is up. Only the boot test reads them.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct BootInfo {
    pub(crate) http: SocketAddr,
    pub(crate) internal: SocketAddr,
    pub(crate) ssh: SocketAddr,
}

pub(crate) struct BootOptions {
    /// Fired once, after every listener is bound and every background task is spawned,
    /// right before the public listener starts to serve.
    pub(crate) ready: Option<tokio::sync::oneshot::Sender<BootInfo>>,
    /// A process installs its tracing subscriber once; a test process must be able to skip it.
    pub(crate) install_tracing: bool,
}

impl BootOptions {
    pub(crate) fn production() -> Self {
        Self { ready: None, install_tracing: true }
    }
}
