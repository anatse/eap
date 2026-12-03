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

/// Human-readable statement of REQ-AGENT-SDD-031's "ничего не объявлено ни
/// на одном уровне", shared verbatim by every surface that reports it so
/// the MCP tool, the REST route, and the UI cannot word it three ways.
pub const NO_AGREEMENT_DECLARED: &str =
    "no working agreement is declared for this repository (no openspec/config.yaml context or rules)";

/// Which of REQ-AGENT-SDD-033's three levels a resolved slot came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgreementLevel {
    Repository,
    Organization,
    Deployment,
}

impl AgreementLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            AgreementLevel::Repository => "repository",
            AgreementLevel::Organization => "organization",
            AgreementLevel::Deployment => "deployment",
        }
    }
}

/// Which of REQ-AGENT-SDD-034's two channels a resolved slot came from --
/// the repository's own `openspec/config.yaml`, or a platform-side setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgreementChannel {
    /// `openspec/config.yaml` in the repository itself.
    File,
    /// A platform-side declaration (the `working_agreement_declaration` table).
    Platform,
}

impl AgreementChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            AgreementChannel::File => "file",
            AgreementChannel::Platform => "platform",
        }
    }
}

/// Where one resolved slot (the general context, or one artifact rule)
/// actually came from -- REQ-AGENT-SDD-033's "по каждому правилу видно, на
/// каком уровне оно объявлено" and REQ-AGENT-SDD-034's "каким из двух
/// способов".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgreementProvenance {
    pub level: AgreementLevel,
    pub channel: AgreementChannel,
    /// The declaring organization's own `ltree` path (e.g. `acme.platform`)
    /// -- `Some` only when `level` is [`AgreementLevel::Organization`], so
    /// a viewer can tell *which* ancestor a rule was inherited from.
    pub org_path: Option<String>,
}

/// One layer of the ordered stack `resolve_agreement_layered` walks. The
/// caller builds this vector most-specific-first -- the file channel, then
/// the platform channel at repository / each organization ancestor /
/// deployment -- so the pure resolution here is just "first layer that has
/// a slot wins that slot".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgreementLayer {
    pub level: AgreementLevel,
    pub channel: AgreementChannel,
    pub org_path: Option<String>,
    pub config: WorkingAgreementConfig,
}

impl AgreementLayer {
    fn provenance(&self) -> AgreementProvenance {
        AgreementProvenance { level: self.level, channel: self.channel, org_path: self.org_path.clone() }
    }
}

/// One artifact type's rule, resolved out of the layer stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRule {
    pub artifact_type: String,
    pub text: String,
    pub provenance: AgreementProvenance,
}

/// One entry of the artifact-type menu -- a name plus where its rule
/// resolves from (REQ-AGENT-SDD-030's "перечень типов, для которых заданы
/// правила", now with provenance so the menu is not level-blind).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableArtifactType {
    pub artifact_type: String,
    pub provenance: AgreementProvenance,
}

/// The shape both `get_working_agreement` (MCP) and `GET
/// /repos/{id}/working-agreement` (REST) answer with -- assembled here, in
/// the one I/O-free place, so the tool and the route can never drift
/// (REQ-AGENT-SDD-032's "из того же источника ... а не отдельная копия").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAgreement {
    pub context: Option<String>,
    /// Where the effective `context` came from -- `Some` iff `context` is.
    pub context_provenance: Option<AgreementProvenance>,
    /// `Some` only when an `artifact_type` was asked for *and* declared at
    /// some layer.
    pub rule: Option<ResolvedRule>,
    /// Every artifact type with a rule at some layer -- populated only when
    /// no `artifact_type` was asked for.
    pub available_artifact_types: Vec<AvailableArtifactType>,
    /// `false` means nothing at all is declared for this repository at any
    /// level -- distinct from `true` with `rule: None`, which means
    /// something is declared, just not for the asked artifact type.
    pub has_agreement: bool,
    /// Set only when `has_agreement` is `false`: [`NO_AGREEMENT_DECLARED`].
    pub incomplete_reason: Option<String>,
}

/// Resolves the agreement across an ordered, most-specific-first stack of
/// layers, slot by slot (REQ-AGENT-SDD-033's "правило за правилом, а не
/// целиком"): the first layer declaring a slot wins it, and every other
/// slot keeps resolving independently down the stack. Pure -- the caller
/// has already done the git and Postgres I/O to build `layers`.
pub fn resolve_agreement_layered(layers: &[AgreementLayer], artifact_type: Option<&str>) -> ResolvedAgreement {
    let context = layers.iter().find_map(|layer| layer.config.context.clone().map(|text| (text, layer.provenance())));
    let (context, context_provenance) = match context {
        Some((text, prov)) => (Some(text), Some(prov)),
        None => (None, None),
    };

    let rule = artifact_type.and_then(|artifact_type| {
        layers.iter().find_map(|layer| {
            layer.config.rules.get(artifact_type).map(|text| ResolvedRule {
                artifact_type: artifact_type.to_string(),
                text: text.clone(),
                provenance: layer.provenance(),
            })
        })
    });

    let available_artifact_types = if artifact_type.is_none() {
        let mut seen = std::collections::BTreeMap::new();
        for layer in layers {
            for name in layer.config.rules.keys() {
                seen.entry(name.clone()).or_insert_with(|| layer.provenance());
            }
        }
        seen.into_iter().map(|(artifact_type, provenance)| AvailableArtifactType { artifact_type, provenance }).collect()
    } else {
        Vec::new()
    };

    let has_agreement = context.is_some() || layers.iter().any(|layer| !layer.config.rules.is_empty());
    ResolvedAgreement {
        context,
        context_provenance,
        rule,
        available_artifact_types,
        has_agreement,
        incomplete_reason: (!has_agreement).then(|| NO_AGREEMENT_DECLARED.to_string()),
    }
}

/// Single-layer convenience: the repository's own `openspec/config.yaml`
/// and nothing else. The multi-level callers use
/// [`resolve_agreement_layered`] directly; this stays for a test or a
/// caller that genuinely has only the file channel.
pub fn resolve_agreement(config: &WorkingAgreementConfig, artifact_type: Option<&str>) -> ResolvedAgreement {
    resolve_agreement_layered(
        &[AgreementLayer { level: AgreementLevel::Repository, channel: AgreementChannel::File, org_path: None, config: config.clone() }],
        artifact_type,
    )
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

    fn filled() -> WorkingAgreementConfig {
        parse_config("context: |\n  Ctx.\nrules:\n  proposal: |\n    P rule.\n  tasks: |\n    T rule.\n").unwrap()
    }

    fn names(r: &ResolvedAgreement) -> Vec<&str> {
        r.available_artifact_types.iter().map(|a| a.artifact_type.as_str()).collect()
    }

    #[test]
    fn resolve_without_a_type_lists_names_not_text() {
        let r = resolve_agreement(&filled(), None);
        assert!(r.has_agreement);
        assert_eq!(r.context.as_deref(), Some("Ctx.\n"));
        assert_eq!(r.context_provenance.as_ref().map(|p| (p.level, p.channel)), Some((AgreementLevel::Repository, AgreementChannel::File)));
        assert!(r.rule.is_none());
        assert_eq!(names(&r), vec!["proposal", "tasks"]);
    }

    #[test]
    fn resolve_with_a_type_returns_only_that_rule() {
        let r = resolve_agreement(&filled(), Some("proposal"));
        let rule = r.rule.unwrap();
        assert_eq!(rule.artifact_type, "proposal");
        assert_eq!(rule.text, "P rule.\n");
        assert_eq!(rule.provenance.channel, AgreementChannel::File);
        assert!(r.available_artifact_types.is_empty(), "a type was asked for, the full listing must not also appear");
    }

    #[test]
    fn resolve_with_an_undeclared_type_has_no_rule_but_still_has_an_agreement() {
        let r = resolve_agreement(&filled(), Some("design"));
        assert!(r.rule.is_none());
        assert!(r.has_agreement, "context/other rules exist, so the repository does have an agreement");
    }

    #[test]
    fn resolve_on_an_empty_config_names_the_absence() {
        let r = resolve_agreement(&WorkingAgreementConfig::default(), None);
        assert!(!r.has_agreement);
        assert_eq!(r.incomplete_reason.as_deref(), Some(NO_AGREEMENT_DECLARED));
        assert!(r.context.is_none());
        assert!(r.available_artifact_types.is_empty());
    }

    fn layer(level: AgreementLevel, channel: AgreementChannel, org_path: Option<&str>, yaml: &str) -> AgreementLayer {
        AgreementLayer { level, channel, org_path: org_path.map(String::from), config: parse_config(yaml).unwrap() }
    }

    #[test]
    fn a_more_specific_layer_wins_a_slot_but_others_keep_inheriting() {
        // Org declares context + a proposal rule; the repo file overrides
        // only the proposal rule. Context stays inherited from the org.
        let layers = vec![
            layer(AgreementLevel::Repository, AgreementChannel::File, None, "rules:
  proposal: |
    repo proposal rule
"),
            layer(AgreementLevel::Organization, AgreementChannel::Platform, Some("acme"), "context: |
  org context
rules:
  proposal: |
    org proposal rule
  tasks: |
    org tasks rule
"),
        ];
        let r = resolve_agreement_layered(&layers, None);
        assert_eq!(r.context.as_deref(), Some("org context
"));
        assert_eq!(r.context_provenance.as_ref().unwrap().level, AgreementLevel::Organization);
        assert_eq!(r.context_provenance.as_ref().unwrap().org_path.as_deref(), Some("acme"));

        let proposal = resolve_agreement_layered(&layers, Some("proposal")).rule.unwrap();
        assert_eq!(proposal.text, "repo proposal rule
");
        assert_eq!(proposal.provenance.level, AgreementLevel::Repository);
        assert_eq!(proposal.provenance.channel, AgreementChannel::File);

        let tasks = resolve_agreement_layered(&layers, Some("tasks")).rule.unwrap();
        assert_eq!(tasks.text, "org tasks rule
", "the untouched slot stays inherited, not dropped");
        assert_eq!(tasks.provenance.level, AgreementLevel::Organization);
    }

    #[test]
    fn the_file_channel_beats_the_platform_channel_at_the_same_level() {
        let layers = vec![
            layer(AgreementLevel::Repository, AgreementChannel::File, None, "context: |
  from the file
"),
            layer(AgreementLevel::Repository, AgreementChannel::Platform, None, "context: |
  from platform config
"),
        ];
        let r = resolve_agreement_layered(&layers, None);
        assert_eq!(r.context.as_deref(), Some("from the file
"));
        assert_eq!(r.context_provenance.unwrap().channel, AgreementChannel::File);
    }

    #[test]
    fn the_menu_unions_types_across_layers_each_pointing_at_where_it_resolves() {
        let layers = vec![
            layer(AgreementLevel::Repository, AgreementChannel::File, None, "rules:
  proposal: |
    r
"),
            layer(AgreementLevel::Deployment, AgreementChannel::Platform, None, "rules:
  proposal: |
    d
  design: |
    d
"),
        ];
        let r = resolve_agreement_layered(&layers, None);
        assert_eq!(names(&r), vec!["design", "proposal"]);
        let by_name: std::collections::BTreeMap<_, _> = r.available_artifact_types.iter().map(|a| (a.artifact_type.as_str(), a.provenance.level)).collect();
        assert_eq!(by_name["proposal"], AgreementLevel::Repository, "the nearest layer that has it wins the menu entry");
        assert_eq!(by_name["design"], AgreementLevel::Deployment);
    }

    #[test]
    fn no_layer_has_anything_names_the_absence() {
        let r = resolve_agreement_layered(&[], None);
        assert!(!r.has_agreement);
        assert_eq!(r.incomplete_reason.as_deref(), Some(NO_AGREEMENT_DECLARED));

        let all_empty = vec![layer(AgreementLevel::Repository, AgreementChannel::File, None, "")];
        assert!(!resolve_agreement_layered(&all_empty, None).has_agreement);
    }
}
