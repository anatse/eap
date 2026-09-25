//! The `propose` worker: turns an approved conversation into an OpenSpec proposal
//! (`agent-authored-proposal`). The loop that reads the conversation and the repository and
//! submits through `submit_proposal` is the next slice; until it lands a propose task fails
//! loudly here rather than being run as a coding task by a worker that would not know what
//! to do with it.

use super::*;

impl Worker {
    pub(super) async fn run_propose(mut self) -> Result<()> {
        self.emit(HarnessEvent::Started { model: self.config.model_id.clone(), workspace: "(none: propose is read-only)".into() });
        bail!("the propose worker is not built into this image yet")
    }
}
