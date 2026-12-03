//! Bounded reference substitution (task 8e-6,
//! `tasks/architecture-model-8e-correction.md` §3.5) — the step between
//! `rules.rs`'s raw extraction and the final `crate::normalize_address`
//! call (`8e-8`'s own job, see `rules.rs`'s doc for why it isn't here
//! either). A real extracted value is rarely a literal address; per the
//! correction doc's own §1 finding, it is far more often something like
//! `{{ lookup('custom_vars','ledger.host') }}:{{ lookup('custom_vars',
//! 'ledger.port') }}`, with the referenced values living in a
//! *different file*, already folded into the same stand's effective
//! config by `layers.rs`. This module resolves exactly that — nothing
//! more.
//!
//! **Deliberately not a template engine.** Three narrow, literal
//! syntaxes are recognized: `${a.b}`, `{{ lookup('custom_vars','a.b'[,
//! default=...]) }}`, and the bare `{{ a.b }}` path form. Anything that
//! looks like Jinja but isn't one of these three — `{% if %}` control
//! flow, a `| filter` pipe, `groups['web']`/`hostvars[...]` indexing —
//! is refused as [`Unresolved::UnsupportedConstruct`], never guessed at
//! or silently left looking "resolved." §3.5's own exclusion list is
//! the reason: those constructs reach into a *distribution artifact*
//! this design does not have and never will.
//!
//! **A syntax not listed in [`crate::ResolveSettings::syntaxes`] is
//! left as ordinary literal text, not an error** — an empty `syntaxes`
//! list (the zero-config default, e.g. an `Environment` with no
//! `rules:` file at all) enables all three; a customer who explicitly
//! lists a subset has deliberately opted the others out, and their
//! literal `${...}`-looking text in that case is just text, not a
//! failure to resolve. Only a genuinely unrecognized construct (not
//! merely a disabled one) is ever `UnsupportedConstruct`.
//!
//! **Resolution is recursive and bounded.** A looked-up value can
//! itself contain further placeholders (`local.parameter` resolving to
//! `global.parameter`'s own value, which could reference a third key) —
//! bounded by `max_depth` hops, with cycle detection over the chain of
//! keys visited so far. An unresolved value is never guessed at; it is
//! dropped by the caller (`8e-8`), with the [`Unresolved`] reason
//! becoming a real, low-severity finding rather than a silent zero —
//! the same "skip, don't guess" posture `l2.rs` already documents for
//! an address with no matching target.

use crate::layers::EffectiveValue;
use crate::rules::ResolveSettings;
use std::collections::HashMap;
use std::sync::LazyLock;

const DEFAULT_MAX_DEPTH: usize = 8;

static DOLLAR_BRACE_RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\$\{([A-Za-z0-9_.]+)\}").expect("static regex"));

static JINJA_LOOKUP_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"\{\{\s*lookup\(\s*'custom_vars'\s*,\s*'([A-Za-z0-9_.]+)'\s*(?:,\s*default\s*=\s*(?:'([^']*)'|lookup\(\s*'custom_vars'\s*,\s*'([A-Za-z0-9_.]+)'\s*\)))?\s*\)\s*\}\}",
    )
    .expect("static regex")
});

static JINJA_PATH_RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\{\{\s*([A-Za-z0-9_.]+)\s*\}\}").expect("static regex"));

static ANY_JINJA_EXPR_RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\{\{.*?\}\}").expect("static regex"));

static ANY_JINJA_STATEMENT_RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\{%.*?%\}").expect("static regex"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unresolved {
    /// A recognized, enabled placeholder's key has no effective value
    /// and no usable default.
    MissingKey { key: String },
    /// Resolving a chain of references exceeded `max_depth` hops.
    MaxDepthExceeded { key: String },
    /// A key's own value (transitively) referenced itself.
    Cycle { key: String },
    /// Something that looks like a Jinja expression or statement but
    /// isn't one of the three supported forms — a filter, control flow,
    /// indexing, anything §3.5 explicitly excludes.
    UnsupportedConstruct { snippet: String },
}

enum Kind {
    DollarBrace,
    JinjaLookup,
    JinjaPath,
}

struct Placeholder {
    start: usize,
    end: usize,
    kind: Kind,
    key: String,
    default_literal: Option<String>,
    default_key: Option<String>,
}

#[derive(Clone, Copy)]
struct EnabledSyntaxes {
    dollar_brace: bool,
    jinja_lookup: bool,
    jinja_path: bool,
}

fn enabled_syntaxes(settings: &ResolveSettings) -> EnabledSyntaxes {
    if settings.syntaxes.is_empty() {
        return EnabledSyntaxes { dollar_brace: true, jinja_lookup: true, jinja_path: true };
    }
    EnabledSyntaxes {
        dollar_brace: settings.syntaxes.iter().any(|s| s == "dollar_brace"),
        jinja_lookup: settings.syntaxes.iter().any(|s| s == "jinja_lookup"),
        jinja_path: settings.syntaxes.iter().any(|s| s == "jinja_path"),
    }
}

/// Resolves `raw` against the stand's own effective config
/// (`layers.rs`'s `overlay()` output). Returns the resolved value as-is
/// (any JSON type) when `raw` is exactly one whole-value placeholder, or
/// a spliced-together string when a placeholder is embedded in
/// surrounding literal text, or plain `raw` unchanged (as a string) when
/// it contains no recognized-and-enabled placeholder at all.
pub fn resolve(raw: &str, values: &[EffectiveValue], settings: &ResolveSettings) -> Result<serde_json::Value, Unresolved> {
    let lookup: HashMap<&str, &serde_json::Value> = values.iter().map(|v| (v.key.as_str(), &v.value)).collect();
    let enabled = enabled_syntaxes(settings);
    let max_depth = settings.max_depth.map(|d| d as usize).unwrap_or(DEFAULT_MAX_DEPTH);
    resolve_text(raw, &lookup, enabled, max_depth, &[], 0)
}

fn resolve_text(text: &str, lookup: &HashMap<&str, &serde_json::Value>, enabled: EnabledSyntaxes, max_depth: usize, chain: &[String], depth: usize) -> Result<serde_json::Value, Unresolved> {
    if ANY_JINJA_STATEMENT_RE.is_match(text) {
        let snippet = ANY_JINJA_STATEMENT_RE.find(text).map(|m| m.as_str().to_string()).unwrap_or_default();
        return Err(Unresolved::UnsupportedConstruct { snippet });
    }

    let mut placeholders = Vec::new();
    for m in DOLLAR_BRACE_RE.captures_iter(text) {
        let whole = m.get(0).expect("group 0 always present");
        placeholders.push(Placeholder { start: whole.start(), end: whole.end(), kind: Kind::DollarBrace, key: m[1].to_string(), default_literal: None, default_key: None });
    }
    for m in JINJA_LOOKUP_RE.captures_iter(text) {
        let whole = m.get(0).expect("group 0 always present");
        placeholders.push(Placeholder {
            start: whole.start(),
            end: whole.end(),
            kind: Kind::JinjaLookup,
            key: m[1].to_string(),
            default_literal: m.get(2).map(|g| g.as_str().to_string()),
            default_key: m.get(3).map(|g| g.as_str().to_string()),
        });
    }
    for m in JINJA_PATH_RE.captures_iter(text) {
        let whole = m.get(0).expect("group 0 always present");
        placeholders.push(Placeholder { start: whole.start(), end: whole.end(), kind: Kind::JinjaPath, key: m[1].to_string(), default_literal: None, default_key: None });
    }

    // Any `{{ ... }}` span not accounted for by a recognized syntax
    // above is a real, unsupported Jinja expression -- a filter, an
    // index, anything else -- not a plain literal.
    for m in ANY_JINJA_EXPR_RE.find_iter(text) {
        let covered = placeholders.iter().any(|p| p.start == m.start() && p.end == m.end());
        if !covered {
            return Err(Unresolved::UnsupportedConstruct { snippet: m.as_str().to_string() });
        }
    }

    let whole_value_placeholder = placeholders.iter().find(|p| p.start == 0 && p.end == text.len());

    if let Some(p) = whole_value_placeholder {
        if is_enabled(&p.kind, enabled) {
            return resolve_one(p, lookup, enabled, max_depth, chain, depth);
        }
        // Disabled syntax spanning the whole value: left as literal text.
        return Ok(serde_json::Value::String(text.to_string()));
    }

    if placeholders.is_empty() {
        return Ok(serde_json::Value::String(text.to_string()));
    }

    // Splice: walk left to right, replacing each enabled placeholder's
    // span with its resolved value's string form; a disabled syntax's
    // span (and everything between placeholders) passes through as-is.
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for p in &placeholders {
        if !is_enabled(&p.kind, enabled) {
            continue;
        }
        out.push_str(&text[cursor..p.start]);
        let resolved = resolve_one(p, lookup, enabled, max_depth, chain, depth)?;
        out.push_str(&value_to_interpolated_string(&resolved));
        cursor = p.end;
    }
    out.push_str(&text[cursor..]);
    Ok(serde_json::Value::String(out))
}

fn is_enabled(kind: &Kind, enabled: EnabledSyntaxes) -> bool {
    match kind {
        Kind::DollarBrace => enabled.dollar_brace,
        Kind::JinjaLookup => enabled.jinja_lookup,
        Kind::JinjaPath => enabled.jinja_path,
    }
}

fn resolve_one(
    placeholder: &Placeholder,
    lookup: &HashMap<&str, &serde_json::Value>,
    enabled: EnabledSyntaxes,
    max_depth: usize,
    chain: &[String],
    depth: usize,
) -> Result<serde_json::Value, Unresolved> {
    if let Some(found) = lookup.get(placeholder.key.as_str()) {
        return follow(&placeholder.key, found, lookup, enabled, max_depth, chain, depth);
    }
    if let Some(default_literal) = &placeholder.default_literal {
        return Ok(serde_json::Value::String(default_literal.clone()));
    }
    if let Some(default_key) = &placeholder.default_key {
        if let Some(found) = lookup.get(default_key.as_str()) {
            return follow(default_key, found, lookup, enabled, max_depth, chain, depth);
        }
        return Err(Unresolved::MissingKey { key: default_key.clone() });
    }
    Err(Unresolved::MissingKey { key: placeholder.key.clone() })
}

fn follow(
    key: &str,
    value: &serde_json::Value,
    lookup: &HashMap<&str, &serde_json::Value>,
    enabled: EnabledSyntaxes,
    max_depth: usize,
    chain: &[String],
    depth: usize,
) -> Result<serde_json::Value, Unresolved> {
    let serde_json::Value::String(s) = value else {
        // A non-string effective value can't itself contain a
        // placeholder -- it's already final.
        return Ok(value.clone());
    };
    if chain.iter().any(|k| k == key) {
        return Err(Unresolved::Cycle { key: key.to_string() });
    }
    if depth >= max_depth {
        return Err(Unresolved::MaxDepthExceeded { key: key.to_string() });
    }
    let mut next_chain = chain.to_vec();
    next_chain.push(key.to_string());
    resolve_text(s, lookup, enabled, max_depth, &next_chain, depth + 1)
}

fn value_to_interpolated_string(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialect::DocumentFormat;
    use crate::layers;

    fn ev(key: &str, value: serde_json::Value) -> EffectiveValue {
        EffectiveValue { key: key.to_string(), layer_index: 0, source_ref: "x".to_string(), value }
    }

    fn default_settings() -> ResolveSettings {
        ResolveSettings::default()
    }

    // ------------------------------------------------------------------
    // R1.7-yaml-migration.md §3.1's own worked example, transcribed.
    // ------------------------------------------------------------------

    #[test]
    fn the_documents_own_jinja_lookup_example_resolves_across_files() {
        let values = vec![ev("global.parameter", serde_json::json!("value"))];
        let resolved = resolve("{{lookup('custom_vars','global.parameter')}}", &values, &default_settings()).unwrap();
        assert_eq!(resolved, serde_json::json!("value"));
    }

    // ------------------------------------------------------------------
    // R1.7-yaml-migration.md §3.2: a whole-value lookup of a non-scalar
    // returns the real JSON type, not a stringified form.
    // ------------------------------------------------------------------

    #[test]
    fn a_whole_value_lookup_of_a_list_returns_the_real_list_not_a_string() {
        let values = vec![ev("exampleList", serde_json::json!([1, 2, 3]))];
        let resolved = resolve("{{lookup('custom_vars','exampleList')}}", &values, &default_settings()).unwrap();
        assert_eq!(resolved, serde_json::json!([1, 2, 3]));
    }

    // ------------------------------------------------------------------
    // dollar_brace and jinja_path
    // ------------------------------------------------------------------

    #[test]
    fn a_dollar_brace_placeholder_interpolates_into_surrounding_text() {
        let values = vec![ev("host", serde_json::json!("ledger"))];
        let resolved = resolve("${host}.example.com", &values, &default_settings()).unwrap();
        assert_eq!(resolved, serde_json::json!("ledger.example.com"));
    }

    #[test]
    fn a_bare_jinja_path_placeholder_resolves_the_whole_value() {
        let values = vec![ev("ledger.host", serde_json::json!("ledger-svc"))];
        let resolved = resolve("{{ ledger.host }}", &values, &default_settings()).unwrap();
        assert_eq!(resolved, serde_json::json!("ledger-svc"));
    }

    #[test]
    fn two_placeholders_interpolate_into_one_string() {
        let values = vec![ev("ledger.host", serde_json::json!("ledger")), ev("ledger.port", serde_json::json!(8443))];
        let resolved = resolve("{{ lookup('custom_vars','ledger.host') }}:{{ lookup('custom_vars','ledger.port') }}", &values, &default_settings()).unwrap();
        assert_eq!(resolved, serde_json::json!("ledger:8443"), "the fatal-to-L2 example from the correction doc's own §1");
    }

    // ------------------------------------------------------------------
    // Defaults
    // ------------------------------------------------------------------

    #[test]
    fn a_missing_key_with_a_literal_default_uses_the_default() {
        let values: Vec<EffectiveValue> = vec![];
        let resolved = resolve("{{ lookup('custom_vars','missing.key', default='fallback') }}", &values, &default_settings()).unwrap();
        assert_eq!(resolved, serde_json::json!("fallback"));
    }

    #[test]
    fn a_missing_key_with_a_nested_lookup_default_follows_the_second_key() {
        let values = vec![ev("another.param", serde_json::json!("fromAnother"))];
        let resolved = resolve("{{ lookup('custom_vars','missing.key', default=lookup('custom_vars','another.param')) }}", &values, &default_settings()).unwrap();
        assert_eq!(resolved, serde_json::json!("fromAnother"));
    }

    // ------------------------------------------------------------------
    // Recursion, depth, cycles
    // ------------------------------------------------------------------

    #[test]
    fn a_value_that_itself_references_another_key_resolves_transitively() {
        let values = vec![ev("local.parameter", serde_json::json!("{{lookup('custom_vars','global.parameter')}}")), ev("global.parameter", serde_json::json!("finalValue"))];
        let resolved = resolve("{{ lookup('custom_vars','local.parameter') }}", &values, &default_settings()).unwrap();
        assert_eq!(resolved, serde_json::json!("finalValue"));
    }

    #[test]
    fn a_direct_self_reference_is_a_cycle_not_infinite_recursion() {
        let values = vec![ev("a", serde_json::json!("{{ a }}"))];
        let err = resolve("{{ a }}", &values, &default_settings()).unwrap_err();
        assert!(matches!(err, Unresolved::Cycle { .. }), "{err:?}");
    }

    #[test]
    fn a_two_hop_cycle_is_detected() {
        let values = vec![ev("a", serde_json::json!("{{ b }}")), ev("b", serde_json::json!("{{ a }}"))];
        let err = resolve("{{ a }}", &values, &default_settings()).unwrap_err();
        assert!(matches!(err, Unresolved::Cycle { .. }), "{err:?}");
    }

    #[test]
    fn a_chain_longer_than_max_depth_is_refused_not_followed_forever() {
        let values: Vec<EffectiveValue> = (0..20).map(|i| ev(&format!("k{i}"), serde_json::json!(format!("{{{{ k{} }}}}", i + 1)))).collect();
        let settings = ResolveSettings { syntaxes: vec![], max_depth: Some(3) };
        let err = resolve("{{ k0 }}", &values, &settings).unwrap_err();
        assert!(matches!(err, Unresolved::MaxDepthExceeded { .. }), "{err:?}");
    }

    // ------------------------------------------------------------------
    // Missing keys, unsupported constructs
    // ------------------------------------------------------------------

    #[test]
    fn a_missing_key_with_no_default_is_unresolved() {
        let values: Vec<EffectiveValue> = vec![];
        let err = resolve("${nowhere.to.be.found}", &values, &default_settings()).unwrap_err();
        assert!(matches!(&err, Unresolved::MissingKey { key } if key == "nowhere.to.be.found"), "{err:?}");
    }

    #[test]
    fn a_jinja_if_statement_is_unsupported_not_silently_ignored() {
        let values: Vec<EffectiveValue> = vec![];
        let err = resolve("{% if enabled %}yes{% endif %}", &values, &default_settings()).unwrap_err();
        assert!(matches!(err, Unresolved::UnsupportedConstruct { .. }), "{err:?}");
    }

    #[test]
    fn a_filter_pipe_is_unsupported_not_evaluated() {
        let values = vec![ev("value", serde_json::json!("true"))];
        let err = resolve("{{ value | bool }}", &values, &default_settings()).unwrap_err();
        assert!(matches!(err, Unresolved::UnsupportedConstruct { .. }), "{err:?}");
    }

    #[test]
    fn ansible_groups_indexing_is_unsupported_not_guessed() {
        let values: Vec<EffectiveValue> = vec![];
        let err = resolve("{{ groups['web'][0] }}", &values, &default_settings()).unwrap_err();
        assert!(matches!(err, Unresolved::UnsupportedConstruct { .. }), "{err:?}");
    }

    // ------------------------------------------------------------------
    // No placeholders at all; disabled syntaxes
    // ------------------------------------------------------------------

    #[test]
    fn plain_text_with_no_placeholder_resolves_to_itself() {
        let values: Vec<EffectiveValue> = vec![];
        let resolved = resolve("just-a-literal-value", &values, &default_settings()).unwrap();
        assert_eq!(resolved, serde_json::json!("just-a-literal-value"));
    }

    #[test]
    fn a_syntax_excluded_from_settings_is_left_as_literal_text_not_an_error() {
        let values = vec![ev("host", serde_json::json!("should-not-be-used"))];
        let settings = ResolveSettings { syntaxes: vec!["jinja_lookup".to_string()], max_depth: None };
        let resolved = resolve("${host}", &values, &settings).unwrap();
        assert_eq!(resolved, serde_json::json!("${host}"), "dollar_brace was not opted in, so this must stay literal");
    }

    // ------------------------------------------------------------------
    // End-to-end with a real layers.rs overlay, not a hand-built lookup.
    // ------------------------------------------------------------------

    #[test]
    fn resolves_against_a_real_layers_overlay_output() {
        let dist = crate::dialect::ConfigDocument { path: "dist.json".to_string(), format: DocumentFormat::Json, structure: serde_json::json!({"ledger": {"host": "ledger-svc", "port": 8443}}) };
        let effective = layers::overlay(&[vec![dist]], &layers::OverlayPolicy::default());
        let resolved = resolve("{{ lookup('custom_vars','ledger.host') }}:{{ lookup('custom_vars','ledger.port') }}", &effective, &default_settings()).unwrap();
        assert_eq!(resolved, serde_json::json!("ledger-svc:8443"));
    }
}
