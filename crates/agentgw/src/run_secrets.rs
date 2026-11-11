//! Masking of what a run left behind, as the gateway sees it when it hands it to another run.
//!
//! The values a run is known to hold (its grant, its model's key, its advisor's key, the credentials of its image registry) are known
//! to `apps/server`, which already masks the run's journal with them (REQ-ARJ-003). This port is how the gateway reaches that one
//! function, so the files and diff a retry is shown (`managed-retry-handoff` REQ-ACI-034) are masked by the same list as the journal
//! and not by a second copy of it. It has no default: a gateway is built with a masker or not at all, so no build can hand out
//! unmasked evidence by omission.

use common::Error;
use uuid::Uuid;

#[async_trait::async_trait]
pub trait RunSecretMasker: Send + Sync {
    /// Replaces in every string of `value` the secrets the run `run_id` holds, and the shapes of common tokens. It is the secrets of
    /// that run, not of the caller: the evidence is the run's own, whoever builds the pack that quotes it. An `Err` means the secrets
    /// could not be loaded, and the caller must not use `value`: masking that did not happen is not an empty mask.
    async fn mask_for_run(&self, run_id: Uuid, value: &mut serde_json::Value) -> Result<(), Error>;
}
