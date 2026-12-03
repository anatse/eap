//! Declarative extraction rules (task 8e-5,
//! `tasks/architecture-model-8e-correction.md` §3.4) — the piece the
//! pre-8e design was missing entirely, and the thing that actually makes
//! inventory ingestion *configurable* rather than hardcoded to one
//! service shape. A rule pairs a file glob and a regex over a config
//! key with a named `element` capture; applying a rules file's own
//! `extract:` list against a stand's [`crate::EffectiveValue`]s (`8e-4`)
//! turns "some file happens to declare `billing.endpoint.http`" into a
//! real, attributable fact — with no code, only data reviewed through
//! the same MR flow as `architecture.yaml` itself.
//!
//! **Pipeline order, and why this module stops short of
//! `crate::normalize_address`.** §3.4's own text says "the value side
//! always exits through `normalize_address`," which reads at first as
//! this module's own job. It isn't: §3.5 states resolution (`${a.b}`
//! substitution, `8e-6`) happens *between* extraction and normalization
//! — a raw extracted value can still be an unresolved template
//! reference, which is not yet a real address to normalize. This module
//! therefore returns the *raw* matched value; `8e-6` resolves it against
//! the same effective-value map, and the import pipeline (`8e-8`) is
//! where `normalize_address` actually runs, once, on the fully-resolved
//! result — the same "single point" `§10.1` already establishes for the
//! `8c`-era inventory parser, just later in this longer pipeline.
//!
//! **`element` (and, for an endpoint rule, `endpoint`) must be named
//! regex captures** — validated at parse time, not left to silently
//! extract nothing. Whether a captured `element` name actually exists in
//! the architecture model is *not* this module's concern: an unmatched
//! element is skipped downstream, the same tolerant posture
//! `deployment_store.rs`'s own inventory import already established for
//! the pre-8e format.

use crate::layers::EffectiveValue;

// ---------------------------------------------------------------------
// Resource limits -- same "tripwire, not a real ceiling" reasoning as
// `parser.rs`'s own budget constants.
// ---------------------------------------------------------------------

const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_RULES: usize = 200;
const MAX_PATTERN_LEN: usize = 512;

// ---------------------------------------------------------------------
// Wire shape
// ---------------------------------------------------------------------

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRulesFile {
    #[serde(default)]
    extract: Vec<RawRule>,
    #[serde(default)]
    resolve: RawResolveSettings,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
enum RawRule {
    Endpoint(RawEndpointRule),
    Reference(RawReferenceRule),
    Version(RawVersionRule),
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEndpointRule {
    files: String,
    key: String,
    #[serde(default)]
    at: Option<String>,
    value: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawReferenceRule {
    files: String,
    key: String,
    #[serde(default)]
    at: Option<String>,
    value: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawVersionRule {
    files: String,
    key: String,
    #[serde(default)]
    at: Option<String>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawResolveSettings {
    /// Which substitution syntaxes `8e-6`'s resolver should recognize
    /// (`"dollar_brace"`, `"jinja_lookup"`, `"jinja_path"` per §3.5) --
    /// carried through as opaque strings; interpreting them is that
    /// module's own job, not this parser's.
    #[serde(default)]
    syntaxes: Vec<String>,
    #[serde(default)]
    max_depth: Option<u32>,
}

// ---------------------------------------------------------------------
// Validated shape
// ---------------------------------------------------------------------

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ResolveSettings {
    pub syntaxes: Vec<String>,
    pub max_depth: Option<u32>,
}

#[derive(Debug, Default)]
pub struct RulesFile {
    pub extract: Vec<Rule>,
    pub resolve: ResolveSettings,
}

#[derive(Debug)]
pub enum Rule {
    Endpoint(EndpointRule),
    Reference(ReferenceRule),
    Version(VersionRule),
}

#[derive(Debug)]
pub struct EndpointRule {
    pub files: String,
    pub at: Option<String>,
    key_regex: regex::Regex,
}

#[derive(Debug)]
pub struct ReferenceRule {
    pub files: String,
    pub at: Option<String>,
    key_regex: regex::Regex,
}

#[derive(Debug)]
pub struct VersionRule {
    pub files: String,
    pub at: Option<String>,
    key_regex: regex::Regex,
}

#[derive(Debug, thiserror::Error)]
pub enum RulesError {
    #[error("rules file is {actual_bytes} bytes, over the {limit_bytes}-byte limit")]
    TooLarge { limit_bytes: usize, actual_bytes: usize },

    #[error("{message}")]
    Syntax { message: String, line: Option<u64> },

    #[error("a YAML resource limit was exceeded while parsing (line {line})")]
    ResourceLimit { line: u64 },

    #[error("rules file declares {actual} extraction rules, over the {limit} limit")]
    TooManyRules { limit: usize, actual: usize },

    #[error("rule {index}: files pattern is empty")]
    EmptyFilesPattern { index: usize },

    #[error("rule {index}: files or key pattern is over the {limit}-character limit")]
    PatternTooLong { index: usize, limit: usize },

    #[error("rule {index}: key pattern {pattern:?} is not a valid regex: {message}")]
    InvalidKeyRegex { index: usize, pattern: String, message: String },

    #[error("rule {index}: key regex {pattern:?} must declare a named capture group `element`")]
    MissingElementCapture { index: usize, pattern: String },

    #[error("rule {index}: an endpoint rule's key regex {pattern:?} must also declare a named capture group `endpoint`")]
    MissingEndpointCapture { index: usize, pattern: String },

    #[error("rule {index}: value must be \"address\", got {actual:?}")]
    UnsupportedValueKind { index: usize, actual: String },
}

/// Parses a `rules:`-referenced YAML file (`8e-2`'s `Environment.rules`)
/// into its validated [`RulesFile`]. Empty (or all-whitespace) content
/// is a valid "no rules declared" state — `RulesFile::default()`, never
/// an error — the same convention `architecture::parse`'s own empty-file
/// handling already establishes.
pub fn parse(content: &str) -> Result<RulesFile, RulesError> {
    if content.trim().is_empty() {
        return Ok(RulesFile::default());
    }
    if content.len() > MAX_FILE_BYTES {
        return Err(RulesError::TooLarge { limit_bytes: MAX_FILE_BYTES, actual_bytes: content.len() });
    }

    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_depth: 16,
            max_nodes: 20_000,
            max_events: 100_000,
            max_anchors: 256,
            max_aliases: 256,
        },
    };
    let raw: RawRulesFile = serde_saphyr::from_str_with_options(content, options).map_err(map_yaml_error)?;
    validate(raw)
}

fn map_yaml_error(err: serde_saphyr::Error) -> RulesError {
    match crate::yaml_errors::classify_yaml_error(err) {
        crate::yaml_errors::YamlErrorKind::Syntax { message, line } => RulesError::Syntax { message, line },
        crate::yaml_errors::YamlErrorKind::ResourceLimit { line } => RulesError::ResourceLimit { line },
    }
}

fn validate(raw: RawRulesFile) -> Result<RulesFile, RulesError> {
    if raw.extract.len() > MAX_RULES {
        return Err(RulesError::TooManyRules { limit: MAX_RULES, actual: raw.extract.len() });
    }

    let mut extract = Vec::with_capacity(raw.extract.len());
    for (index, raw_rule) in raw.extract.into_iter().enumerate() {
        extract.push(match raw_rule {
            RawRule::Endpoint(r) => {
                check_value_kind(index, &r.value)?;
                let key_regex = compile_key_regex(index, &r.files, &r.key, true)?;
                Rule::Endpoint(EndpointRule { files: r.files, at: r.at, key_regex })
            }
            RawRule::Reference(r) => {
                check_value_kind(index, &r.value)?;
                let key_regex = compile_key_regex(index, &r.files, &r.key, false)?;
                Rule::Reference(ReferenceRule { files: r.files, at: r.at, key_regex })
            }
            RawRule::Version(r) => {
                let key_regex = compile_key_regex(index, &r.files, &r.key, false)?;
                Rule::Version(VersionRule { files: r.files, at: r.at, key_regex })
            }
        });
    }

    Ok(RulesFile { extract, resolve: ResolveSettings { syntaxes: raw.resolve.syntaxes, max_depth: raw.resolve.max_depth } })
}

fn check_value_kind(index: usize, value: &str) -> Result<(), RulesError> {
    if value != "address" {
        return Err(RulesError::UnsupportedValueKind { index, actual: value.to_string() });
    }
    Ok(())
}

fn compile_key_regex(index: usize, files: &str, key: &str, requires_endpoint: bool) -> Result<regex::Regex, RulesError> {
    if files.trim().is_empty() {
        return Err(RulesError::EmptyFilesPattern { index });
    }
    if files.len() > MAX_PATTERN_LEN || key.len() > MAX_PATTERN_LEN {
        return Err(RulesError::PatternTooLong { index, limit: MAX_PATTERN_LEN });
    }
    let compiled = regex::Regex::new(key).map_err(|e| RulesError::InvalidKeyRegex { index, pattern: key.to_string(), message: e.to_string() })?;
    let has_capture = |name: &str| compiled.capture_names().any(|n| n == Some(name));
    if !has_capture("element") {
        return Err(RulesError::MissingElementCapture { index, pattern: key.to_string() });
    }
    if requires_endpoint && !has_capture("endpoint") {
        return Err(RulesError::MissingEndpointCapture { index, pattern: key.to_string() });
    }
    Ok(compiled)
}

// ---------------------------------------------------------------------
// Extraction
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedEndpoint {
    pub element: String,
    pub endpoint: String,
    /// Raw, unresolved, unnormalized -- see this module's own doc.
    pub address_raw: String,
    pub key: String,
    pub source_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedReference {
    pub element: String,
    pub address_raw: String,
    pub key: String,
    pub source_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedVersion {
    pub element: String,
    pub version: String,
    pub key: String,
    pub source_ref: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Extracted {
    pub endpoints: Vec<ExtractedEndpoint>,
    pub references: Vec<ExtractedReference>,
    pub versions: Vec<ExtractedVersion>,
}

/// Applies every rule in `rules` against every `values` entry
/// (`8e-4`'s own overlay output), in rule order then value order. A
/// value that doesn't match a rule's `files` glob, doesn't fall under
/// its `at` prefix, doesn't match its `key` regex, or isn't a JSON
/// string contributes nothing to that rule — never a hard error, the
/// same "skip, don't guess" posture `l2.rs` already documents for an
/// unmatched address.
pub fn extract(rules: &[Rule], values: &[EffectiveValue]) -> Extracted {
    let mut out = Extracted::default();
    for rule in rules {
        match rule {
            Rule::Endpoint(r) => {
                for v in values {
                    if !git::glob::glob_covers_path(&r.files, &v.source_ref) {
                        continue;
                    }
                    let Some(candidate) = strip_at(&r.at, &v.key) else { continue };
                    let Some(caps) = r.key_regex.captures(candidate) else { continue };
                    let (Some(element), Some(endpoint)) = (caps.name("element"), caps.name("endpoint")) else { continue };
                    let Some(address_raw) = as_str(&v.value) else { continue };
                    out.endpoints.push(ExtractedEndpoint {
                        element: element.as_str().to_string(),
                        endpoint: endpoint.as_str().to_string(),
                        address_raw: address_raw.to_string(),
                        key: v.key.clone(),
                        source_ref: v.source_ref.clone(),
                    });
                }
            }
            Rule::Reference(r) => {
                for v in values {
                    if !git::glob::glob_covers_path(&r.files, &v.source_ref) {
                        continue;
                    }
                    let Some(candidate) = strip_at(&r.at, &v.key) else { continue };
                    let Some(caps) = r.key_regex.captures(candidate) else { continue };
                    let Some(element) = caps.name("element") else { continue };
                    let Some(address_raw) = as_str(&v.value) else { continue };
                    out.references.push(ExtractedReference {
                        element: element.as_str().to_string(),
                        address_raw: address_raw.to_string(),
                        key: v.key.clone(),
                        source_ref: v.source_ref.clone(),
                    });
                }
            }
            Rule::Version(r) => {
                for v in values {
                    if !git::glob::glob_covers_path(&r.files, &v.source_ref) {
                        continue;
                    }
                    let Some(candidate) = strip_at(&r.at, &v.key) else { continue };
                    let Some(caps) = r.key_regex.captures(candidate) else { continue };
                    let Some(element) = caps.name("element") else { continue };
                    let Some(version) = as_str(&v.value) else { continue };
                    out.versions.push(ExtractedVersion {
                        element: element.as_str().to_string(),
                        version: version.to_string(),
                        key: v.key.clone(),
                        source_ref: v.source_ref.clone(),
                    });
                }
            }
        }
    }
    out
}

fn strip_at<'a>(at: &Option<String>, key: &'a str) -> Option<&'a str> {
    match at {
        None => Some(key),
        Some(prefix) => key.strip_prefix(prefix.as_str())?.strip_prefix('.'),
    }
}

fn as_str(value: &serde_json::Value) -> Option<&str> {
    value.as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(key: &str, source_ref: &str, value: serde_json::Value) -> EffectiveValue {
        EffectiveValue { key: key.to_string(), layer_index: 0, source_ref: source_ref.to_string(), value }
    }

    // ------------------------------------------------------------------
    // parse()
    // ------------------------------------------------------------------

    #[test]
    fn an_empty_rules_file_parses_to_an_empty_default() {
        let rules = parse("").unwrap();
        assert!(rules.extract.is_empty());
        assert!(rules.resolve.syntaxes.is_empty());
    }

    #[test]
    fn the_documents_own_worked_example_parses_into_four_rules_and_resolve_settings() {
        let yaml = "\
extract:
  - endpoint:
      files: \"**/parameters/_global.resources.conf\"
      key:   \"^(?P<element>[^.]+)\\\\.endpoint\\\\.(?P<endpoint>[^.]+)$\"
      value: address
  - endpoint:
      files: \"**/configmaps/*.conf.yaml\"
      at:    \"data\"
      key:   \"^(?P<element>[a-z-]+)\\\\.ose\\\\.istio\\\\.ingress\\\\.route\\\\.spec\\\\.host\\\\.(?P<endpoint>https?)\\\\.appFQDN$\"
      value: address
  - reference:
      files: \"**/conf/config/parameters/*.conf\"
      key:   \"^(?P<element>[^.]+)\\\\..*\\\\.(url|host|baseUrl|endpoint)$\"
      value: address
  - version:
      files: \"**/version.conf\"
      key:   \"^(?P<element>.+)\\\\.version$\"
resolve:
  syntaxes: [dollar_brace, jinja_lookup, jinja_path]
  max_depth: 8
";
        let rules = parse(yaml).unwrap();
        assert_eq!(rules.extract.len(), 4);
        assert_eq!(rules.resolve.syntaxes, vec!["dollar_brace", "jinja_lookup", "jinja_path"]);
        assert_eq!(rules.resolve.max_depth, Some(8));
    }

    #[test]
    fn a_key_regex_with_no_element_capture_is_rejected() {
        let yaml = "extract:\n  - version:\n      files: \"**/version.conf\"\n      key: \"^.+\\\\.version$\"\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(err, RulesError::MissingElementCapture { .. }), "{err:?}");
    }

    #[test]
    fn an_endpoint_rule_with_no_endpoint_capture_is_rejected() {
        let yaml = "extract:\n  - endpoint:\n      files: \"**/*.conf\"\n      key: \"^(?P<element>[^.]+)\\\\.endpoint$\"\n      value: address\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(err, RulesError::MissingEndpointCapture { .. }), "{err:?}");
    }

    #[test]
    fn an_invalid_regex_is_a_clear_error_not_a_panic() {
        let yaml = "extract:\n  - version:\n      files: \"**/version.conf\"\n      key: \"(unclosed\"\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(err, RulesError::InvalidKeyRegex { .. }), "{err:?}");
    }

    #[test]
    fn a_value_kind_other_than_address_is_rejected() {
        let yaml = "extract:\n  - endpoint:\n      files: \"**/*.conf\"\n      key: \"^(?P<element>[^.]+)\\\\.endpoint\\\\.(?P<endpoint>[^.]+)$\"\n      value: json_pointer\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(err, RulesError::UnsupportedValueKind { .. }), "{err:?}");
    }

    // ------------------------------------------------------------------
    // extract()
    // ------------------------------------------------------------------

    #[test]
    fn an_endpoint_rule_extracts_element_endpoint_and_the_raw_address() {
        let yaml = "extract:\n  - endpoint:\n      files: \"**/parameters/*.conf\"\n      key: \"^(?P<element>[^.]+)\\\\.endpoint\\\\.(?P<endpoint>[^.]+)$\"\n      value: address\n";
        let rules = parse(yaml).unwrap();
        let values = vec![value("billing.endpoint.http", "conf/config/parameters/global.conf", serde_json::json!("${host}.example.com"))];
        let extracted = extract(&rules.extract, &values);
        assert_eq!(
            extracted.endpoints,
            vec![ExtractedEndpoint {
                element: "billing".to_string(),
                endpoint: "http".to_string(),
                address_raw: "${host}.example.com".to_string(),
                key: "billing.endpoint.http".to_string(),
                source_ref: "conf/config/parameters/global.conf".to_string(),
            }]
        );
    }

    #[test]
    fn a_file_not_covered_by_the_glob_contributes_nothing() {
        let yaml = "extract:\n  - version:\n      files: \"**/version.conf\"\n      key: \"^(?P<element>.+)\\\\.version$\"\n";
        let rules = parse(yaml).unwrap();
        let values = vec![value("billing.version", "unrelated/other.conf", serde_json::json!("1.2.3"))];
        assert!(extract(&rules.extract, &values).versions.is_empty());
    }

    #[test]
    fn the_at_prefix_strips_a_configmap_style_data_wrapper_before_matching() {
        let yaml = "\
extract:
  - endpoint:
      files: \"**/configmaps/*.yaml\"
      at:    \"data\"
      key:   \"^(?P<element>[a-z-]+)\\\\.route\\\\.(?P<endpoint>https?)$\"
      value: address
";
        let rules = parse(yaml).unwrap();
        let values = vec![
            value("data.billing-svc.route.https", "app/configmaps/billing.yaml", serde_json::json!("billing.example.com")),
            // no `data.` prefix -- must not match even though the suffix would.
            value("billing-svc.route.https", "app/configmaps/billing.yaml", serde_json::json!("wrong.example.com")),
        ];
        let extracted = extract(&rules.extract, &values);
        assert_eq!(extracted.endpoints.len(), 1);
        assert_eq!(extracted.endpoints[0].element, "billing-svc");
        assert_eq!(extracted.endpoints[0].address_raw, "billing.example.com");
    }

    #[test]
    fn a_reference_rule_matches_any_of_the_alternated_key_suffixes() {
        let yaml = "extract:\n  - reference:\n      files: \"**/*.conf\"\n      key: \"^(?P<element>[^.]+)\\\\..*\\\\.(url|host|baseUrl|endpoint)$\"\n      value: address\n";
        let rules = parse(yaml).unwrap();
        let values = vec![
            value("billing.db.host", "app.conf", serde_json::json!("db.internal")),
            value("billing.unrelated.other", "app.conf", serde_json::json!("ignored")),
        ];
        let extracted = extract(&rules.extract, &values);
        assert_eq!(extracted.references.len(), 1);
        assert_eq!(extracted.references[0].element, "billing");
        assert_eq!(extracted.references[0].address_raw, "db.internal");
    }

    #[test]
    fn a_non_string_value_is_skipped_not_stringified() {
        let yaml = "extract:\n  - version:\n      files: \"**/version.conf\"\n      key: \"^(?P<element>.+)\\\\.version$\"\n";
        let rules = parse(yaml).unwrap();
        let values = vec![value("billing.version", "version.conf", serde_json::json!(123))];
        assert!(extract(&rules.extract, &values).versions.is_empty());
    }
}
