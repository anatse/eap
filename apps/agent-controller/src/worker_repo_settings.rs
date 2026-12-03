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
    /// Deprecated (scenario-evidence-contract SEC-D2): test commands belong in `.platform/tasks.yaml`; still applied
    /// during the transition, with a warning (`deprecation_warnings`), and refused after it (task 4.2).
    pub evidence_test_command: Option<String>,
    /// REQ-MAR-015: the fixed compile check the coding model calls as `workspace__check_compilation`
    /// and the worker runs after the stage's `check_every_n_edits` edits without one. Optional like
    /// every setting here: a repository that names none keeps the controller's value.
    pub compile_check_command: Option<String>,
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

    /// What the file names that still works but is on its way out; each message says where the setting goes instead.
    pub fn deprecation_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.evidence_test_command.is_some() {
            warnings.push(format!(
                "{SETTINGS_PATH}: evidence_test_command is deprecated; declare the test command in {TASKS_PATH} \
                 (a test task with paths, filter and list). It is still applied during the transition and will be refused"
            ));
        }
        warnings
    }
}

/// The repository's one registry of test commands (REQ-SEC-002).
pub const TASKS_PATH: &str = ".platform/tasks.yaml";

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
            for warning in settings.deprecation_warnings() {
                // Into the Job log, like the worker's other diagnostics; the attempt goes on.
                eprintln!("{}", serde_json::json!({ "event": "repo_settings_deprecated", "path": SETTINGS_PATH, "warning": warning }));
            }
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
            if let Some(command) = settings.compile_check_command.as_deref().filter(|command| !command.trim().is_empty()) {
                self.config.compile_check_command = parse_command(command)?;
                applied.push("compile_check_command");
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The settings as the worker reads them: a real `.platform/agent.yaml` in a checkout directory, read from disk.
    fn parse_file(name: &str, text: &str) -> Result<RepoAgentSettings> {
        let checkout = std::env::temp_dir().join(format!("repo-settings-{name}-{}", std::process::id()));
        std::fs::create_dir_all(checkout.join(".platform"))?;
        std::fs::write(checkout.join(SETTINGS_PATH), text)?;
        let parsed = RepoAgentSettings::parse(&std::fs::read_to_string(checkout.join(SETTINGS_PATH))?);
        std::fs::remove_dir_all(&checkout)?;
        parsed
    }

    #[test]
    fn evidence_test_command_still_applies_and_warns_with_a_pointer_to_the_task_registry() {
        let settings = parse_file("deprecated", "check_command: cargo test\nevidence_test_command: cargo test -p {package} {name}\n").unwrap();
        assert_eq!(settings.evidence_test_command.as_deref(), Some("cargo test -p {package} {name}"), "not an error yet: refused only in 4.2");
        let warnings = settings.deprecation_warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("evidence_test_command") && warnings[0].contains(".platform/tasks.yaml"), "{warnings:?}");
    }

    #[test]
    fn a_file_without_evidence_test_command_has_no_warning() {
        let settings = parse_file("clean", "check_command: cargo test\nallowed_commands: [cargo, git]\n").unwrap();
        assert!(settings.deprecation_warnings().is_empty());
    }
}
