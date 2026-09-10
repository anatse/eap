//! `openspec/config.yaml` (`add-working-agreement-tool`, task 1.1). This is
//! the "declared in the repository" half of `get_working_agreement`'s two
//! declaration channels (REQ-AGENT-SDD-034) — a real file, versioned with the
//! code, that a repository's own team edits under the same review as
//! anything else.
//!
//! Only the two keys the platform actually consumes are modelled: `context`
//! (REQ-AGENT-SDD-028's "проектный контекст") and `rules` (REQ-AGENT-SDD-030's
//! per-artifact-type rules). Every other key `docs/customization.md`
//! documents upstream — `schema`, `operations.apply.guidance`,
//! `operations.archive.guidance`, `githubCopilot.cloudAgent` — is present in
//! a real `config.yaml` and deliberately ignored here rather than rejected:
//! `serde_yaml` drops unknown fields by default, so a file growing keys this
//! platform doesn't yet read keeps parsing instead of breaking on upgrade.
//!
//! I/O-free like [`crate::parser`]/[`crate::render`]: the caller fetches the
//! blob (`GitBackend::read_blob_at_path`, `openspec/config.yaml` at whatever
//! ref it resolved) and hands the raw bytes to [`parse_config`]. No blob at
//! all and a blob that parses to neither `context` nor `rules` are both
//! [`WorkingAgreementConfig::is_empty`] — the caller's job, not this
//! module's, to turn that into REQ-AGENT-SDD-031's explicit "nothing
//! declared here" rather than a silent default.

use serde::Deserialize;
use std::collections::BTreeMap;

/// Same order of magnitude as [`crate::parser::MAX_FILE_BYTES`] — this file
/// is short prose, not a spec; a multi-megabyte `config.yaml` is either a
/// mistake or an attempt to exhaust memory, not a real project context.
pub const MAX_CONFIG_BYTES: usize = 256 * 1024;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawConfig {
    context: Option<String>,
    rules: BTreeMap<String, String>,
}

/// The two keys of `openspec/config.yaml` this platform reads. `rules` is
/// keyed by artifact type (`"proposal"`, `"specs"`, `"tasks"`, ... — the
/// same strings `rules.specs` etc. use as YAML keys), matching
/// REQ-AGENT-SDD-030's "правила отдаются по типу создаваемого артефакта."
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkingAgreementConfig {
    /// `None` when the key is absent or blank — a `context: ""` in the
    /// file is the same as no `context` at all, not an empty-but-present
    /// context worth surfacing.
    pub context: Option<String>,
    pub rules: BTreeMap<String, String>,
}

impl WorkingAgreementConfig {
    /// REQ-AGENT-SDD-031's "ничего не объявлено ни на одном уровне" —
    /// neither a context paragraph nor a single artifact rule. The caller
    /// uses this to decide whether this level contributed anything at all,
    /// not whether the *whole* resolved agreement (other levels may still
    /// have content) is empty.
    pub fn is_empty(&self) -> bool {
        self.context.is_none() && self.rules.is_empty()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigParseError {
    #[error("openspec/config.yaml is {actual_bytes} bytes, over the {limit_bytes}-byte limit")]
    TooLarge { limit_bytes: usize, actual_bytes: usize },
    #[error("openspec/config.yaml is not valid YAML: {0}")]
    Invalid(#[from] serde_yaml::Error),
}

/// Parses a real `openspec/config.yaml`'s raw bytes into the two keys this
/// platform reads. An empty or whitespace-only file parses to
/// [`WorkingAgreementConfig::default`] (empty, not an error) — a repository
/// that has the file but never filled it in is exactly the "nothing
/// declared" case the caller must name explicitly, same as a missing file.
pub fn parse_config(content: &str) -> Result<WorkingAgreementConfig, ConfigParseError> {
    if content.len() > MAX_CONFIG_BYTES {
        return Err(ConfigParseError::TooLarge { limit_bytes: MAX_CONFIG_BYTES, actual_bytes: content.len() });
    }
    if content.trim().is_empty() {
        return Ok(WorkingAgreementConfig::default());
    }
    let raw: RawConfig = serde_yaml::from_str(content)?;
    let context = raw.context.filter(|c| !c.trim().is_empty());
    let rules = raw.rules.into_iter().filter(|(_, v)| !v.trim().is_empty()).collect();
    Ok(WorkingAgreementConfig { context, rules })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;

    #[test]
    fn a_real_config_parses_context_and_rules() {
        let content = "schema: spec-driven\ncontext: |\n  General context.\nrules:\n  proposal: |\n    Proposal rule.\n  tasks: |\n    Tasks rule.\n";
        let parsed = parse_config(content).unwrap();
        assert_eq!(parsed.context.as_deref(), Some("General context.\n"));
        assert_eq!(parsed.rules.get("proposal").map(String::as_str), Some("Proposal rule.\n"));
        assert_eq!(parsed.rules.get("tasks").map(String::as_str), Some("Tasks rule.\n"));
        assert_eq!(parsed.rules.len(), 2);
        assert!(!parsed.is_empty());
    }

    #[test]
    fn a_missing_context_and_rules_key_is_empty_not_an_error() {
        let parsed = parse_config("schema: spec-driven\n").unwrap();
        assert_eq!(parsed.context, None);
        assert!(parsed.rules.is_empty());
        assert!(parsed.is_empty());
    }

    #[test]
    fn an_empty_file_is_empty_not_an_error() {
        let parsed = parse_config("").unwrap();
        assert!(parsed.is_empty());

        let whitespace_only = parse_config("   \n\n  ").unwrap();
        assert!(whitespace_only.is_empty());
    }

    #[test]
    fn a_blank_context_is_treated_as_absent() {
        let parsed = parse_config("context: \"\"\n").unwrap();
        assert_eq!(parsed.context, None);
        assert!(parsed.is_empty());
    }

    #[test]
    fn a_blank_rule_value_is_dropped() {
        let parsed = parse_config("rules:\n  proposal: \"\"\n  tasks: \"real rule\"\n").unwrap();
        assert_eq!(parsed.rules.len(), 1);
        assert_eq!(parsed.rules.get("tasks").map(String::as_str), Some("real rule"));
        assert!(!parsed.is_empty());
    }

    #[test]
    fn unknown_upstream_keys_do_not_break_parsing() {
        // Real docs/customization.md keys this platform does not read yet.
        let content = "schema: spec-driven\ncontext: |\n  Ctx.\noperations:\n  apply:\n    guidance: \"be careful\"\ngithubCopilot:\n  cloudAgent: true\n";
        let parsed = parse_config(content).unwrap();
        assert_eq!(parsed.context.as_deref(), Some("Ctx.\n"));
    }

    #[test]
    fn malformed_yaml_is_a_real_error_not_silently_empty() {
        let err = parse_config("context: [unterminated\n").unwrap_err();
        assert!(matches!(err, ConfigParseError::Invalid(_)), "{err}");
    }

    #[test]
    fn oversized_file_is_rejected_before_parsing() {
        let huge = "context: |\n".to_string() + &"  a\n".repeat(MAX_CONFIG_BYTES);
        let err = parse_config(&huge).unwrap_err();
        assert!(matches!(err, ConfigParseError::TooLarge { .. }), "{err}");
    }
}
