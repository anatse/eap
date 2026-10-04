//! What a repository says about how its own code is checked (`.platform/agent.yaml`).
//!
//! The check command, the proof stages, the allowed commands, the evidence test command and the validation image
//! were the controller's, one set for every repository, so a repository on another stack could not be checked.
//! They live in a file of the repository now: the coding worker reads it after the clone, at the base commit and
//! before the model touches anything (and before a checkpoint of an earlier attempt is put back), and what the file
//! names replaces what the controller gave as the default. The model's own edits never change a setting: the file is
//! read once, from the commit the platform cloned.

use super::{parse_command, HarnessEvent, Worker};
use anyhow::{bail, Context, Result};
use serde::Deserialize;

/// Where a repository keeps its settings, relative to the checkout.
pub const SETTINGS_PATH: &str = ".platform/agent.yaml";

/// The settings a repository may name; every field is optional, and a field the file does not name stays as the
/// controller gave it. An unknown field is an error, so a misspelt setting does not silently do nothing.
#[derive(Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RepoAgentSettings {
    /// The command that decides the attempt, e.g. `cargo test --workspace` or `pytest -q`.
    pub check_command: Option<String>,
    /// Commands run in order before `check_command`, stopping at the first failure.
    pub proof_stages: Option<Vec<String>>,
    /// The programs the model may run (`workspace__run_command`).
    pub allowed_commands: Option<Vec<String>>,
    /// How the evidence test the attempt names is run; `{package}` and `{name}` are put in place.
    pub evidence_test_command: Option<String>,
    /// The image the platform runs the task's declared checks in.
    pub validation_image: Option<String>,
    /// REQ-ACI-025: the most hours the chain may wait on model limits; the platform takes the smaller of this and the
    /// profile's `max_model_limit_wait_seconds`. Carried with the provider failure, not applied to the worker's own run.
    pub max_model_limit_wait_hours: Option<u32>,
}

impl RepoAgentSettings {
    pub fn parse(text: &str) -> Result<Self> {
        // An empty file (or only comments) names nothing.
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        let settings: Self = serde_yaml::from_str(text).with_context(|| format!("{SETTINGS_PATH} is not a valid settings file"))?;
        if settings.allowed_commands.as_ref().is_some_and(|commands| commands.iter().all(|command| command.trim().is_empty())) {
            bail!("{SETTINGS_PATH}: allowed_commands names no command");
        }
        Ok(settings)
    }
}

impl Worker {
    /// Reads the repository's settings from the checkout and puts them over the controller's. Returns the names of the
    /// settings the file gave. A worker left with no check command, from either source, stops here, before the model
    /// is asked anything, and says where a check command can be named.
    pub(super) async fn apply_repo_settings(&mut self) -> Result<Vec<&'static str>> {
        let path = self.config.workspace.join(SETTINGS_PATH);
        let text = match tokio::fs::read_to_string(&path).await {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error).with_context(|| format!("read {SETTINGS_PATH}")),
        };
        let mut applied = Vec::new();
        if let Some(text) = text {
            let settings = RepoAgentSettings::parse(&text)?;
            if let Some(command) = settings.check_command.as_deref().filter(|command| !command.trim().is_empty()) {
                self.config.check_command = parse_command(command)?;
                applied.push("check_command");
            }
            if let Some(stages) = settings.proof_stages {
                self.config.proof_stages = stages.iter().filter(|stage| !stage.trim().is_empty()).map(|stage| parse_command(stage)).collect::<Result<Vec<_>>>()?;
                applied.push("proof_stages");
            }
            if let Some(commands) = settings.allowed_commands {
                self.config.allowed_commands = commands.into_iter().map(|command| command.trim().to_owned()).filter(|command| !command.is_empty()).collect();
                applied.push("allowed_commands");
            }
            if let Some(command) = settings.evidence_test_command.as_deref().filter(|command| !command.trim().is_empty()) {
                self.config.evidence_test_command = parse_command(command)?;
                applied.push("evidence_test_command");
            }
            if let Some(image) = settings.validation_image.filter(|image| !image.trim().is_empty()) {
                self.config.validation_image = Some(image.trim().to_owned());
                applied.push("validation_image");
            }
            if let Some(hours) = settings.max_model_limit_wait_hours {
                self.repo_wait_limit_seconds = Some(u64::from(hours) * 3600);
                applied.push("max_model_limit_wait_hours");
            }
        }
        if self.config.check_command.is_empty() {
            bail!("no check command: name one as `check_command` in {SETTINGS_PATH} of the repository, or as APP_WORKER_CHECK_COMMAND of the controller");
        }
        self.emit(HarnessEvent::RepoSettingsApplied { path: SETTINGS_PATH.to_owned(), fields: applied.iter().map(|field| (*field).to_owned()).collect() });
        Ok(applied)
    }
}
