//! Dialect decoding (task 8e-3, `tasks/architecture-model-8e-correction.md`
//! §3.2): pure `(path, dialect, bytes) -> ConfigDocument` functions, one
//! per real config file format a stand's `environments[].sources[]`
//! (`8e-2`) may declare. **Decoding only** — a dialect never mentions
//! `element`/`address`/`relation`/`version`; extracting those from a
//! decoded document is `rules.rs`'s own job (`8e-5`), not this module's.
//!
//! `ConfigDocument` deliberately has **no `raw` field** — the same
//! construction `inventory.rs`'s own [`crate::InventoryEntry`] already
//! uses for the identical reason (§10.1/`S-3`): a dialect *may* look at
//! raw bytes while decoding, but nothing downstream can ever recover
//! them, because the return type has no field to carry them in.
//!
//! A file that fails to decode is a [`DecodeNote`], never a panic and
//! never (from this module's own perspective) something that fails the
//! whole source — `jsoner.py`'s own posture ("в случае ошибок
//! преобразования узел не создается") and this phase's own §8.15
//! precedent for a broken per-environment inventory file. Turning a
//! `DecodeNote` into "skip this one file, keep going" is the caller's
//! job (`8e-8`'s import pipeline), same as `record_environment_import_error`
//! already is for the pre-8e single-file case.
//!
//! **The `builtin` dialect is not decoded here.** It names the pre-8e
//! `services: [...]` shape [`crate::parse_inventory`] already reads
//! directly — a different, special-purpose format tied to `deployment_unit`
//! import, not a generic canonical-document dialect. [`decode`] refuses
//! it explicitly rather than silently mishandling it.

use std::collections::HashMap;

// ---------------------------------------------------------------------
// Resource limits — same "tripwire, not a real ceiling" reasoning
// `parser.rs`'s own budget constants document, scoped to one config
// file rather than the whole `architecture.yaml`.
// ---------------------------------------------------------------------

const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_KEYS: usize = 5_000;
const MAX_KEY_LEN: usize = 512;
const MAX_VALUE_LEN: usize = 16 * 1024;
const MAX_DEPTH: usize = 16;

/// Which decoder produced a [`ConfigDocument`] — carried through so a
/// later rule/identity check can reason about dialect-specific quirks
/// (e.g. `ConfYml`'s deliberate non-nesting) without re-deriving it from
/// the source's own declared dialect string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentFormat {
    Properties,
    Yaml,
    Json,
    ConfYml,
    IniInventory,
}

/// The canonical shape every dialect decodes into — `jsoner.py`'s own
/// output shape, minus `raw` (see this module's doc for why).
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigDocument {
    /// Repo-relative, inside the owning source's own `path` (`8e-2`).
    pub path: String,
    pub format: DocumentFormat,
    pub structure: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeNote {
    #[error("{path:?} is {actual_bytes} bytes, over the {limit_bytes}-byte decode limit")]
    TooLarge { path: String, limit_bytes: usize, actual_bytes: usize },

    #[error("{path:?} is not valid UTF-8")]
    NotUtf8 { path: String },

    #[error("{path:?}: {message}")]
    Syntax { path: String, message: String },

    #[error("{path:?} declares {actual} keys, over the {limit} limit")]
    TooManyKeys { path: String, limit: usize, actual: usize },

    #[error("{path:?} exceeds a resource limit while decoding")]
    ResourceLimit { path: String },
}

/// Decodes `bytes` (read from `path`) per `dialect`. `dialect` is the
/// exact string a source declares (`8e-2`'s `RawSource.dialect`) —
/// `"properties" | "yaml" | "json" | "conf_yml" | "ini_inventory"`; any
/// other value, including `"builtin"`, is refused (see this module's own
/// doc comment on why `builtin` is out of scope here).
pub fn decode(path: &str, dialect: &str, bytes: &[u8]) -> Result<ConfigDocument, DecodeNote> {
    match dialect {
        "properties" => decode_properties(path, bytes),
        "yaml" => decode_yaml_like(path, bytes, DocumentFormat::Yaml),
        "json" => decode_json(path, bytes),
        "conf_yml" => decode_yaml_like(path, bytes, DocumentFormat::ConfYml),
        "ini_inventory" => decode_ini_inventory(path, bytes),
        other => Err(DecodeNote::Syntax {
            path: path.to_string(),
            message: format!(
                "unknown dialect {other:?} (the \"builtin\" inventory dialect is read by architecture::parse_inventory, not this module)"
            ),
        }),
    }
}

/// Task 8e-9, §10.12: validates an untrusted WASM dialect adapter's own
/// returned bytes before they are ever treated as a real
/// [`ConfigDocument`] — a *shape* check (bounded depth, node count,
/// string length, reusing this module's own resource-limit constants,
/// the same ones every built-in decoder already enforces on its own
/// input), never a semantic one. `path`/`format` are the caller's own
/// facts (which file, which declared dialect it invoked the adapter
/// for) — never something an adapter's own output can assert about
/// itself, matching this module's own doc on why `ConfigDocument` has
/// no `raw` field either. §4.1's own correction is what makes this
/// check sufficient on its own: an adapter emits only a plain JSON
/// tree, never an element name, so there is no *semantic* laundering
/// path left to defend against here, only a resource-exhaustion one.
pub fn decode_wasm_adapter_output(path: &str, format: DocumentFormat, raw_output: &[u8]) -> Result<ConfigDocument, DecodeNote> {
    check_size(path, raw_output)?;
    let value: serde_json::Value = serde_json::from_slice(raw_output).map_err(|e| DecodeNote::Syntax { path: path.to_string(), message: e.to_string() })?;
    validate_bounded_shape(path, &value, 0)?;
    if !value.is_object() {
        return Err(DecodeNote::Syntax { path: path.to_string(), message: "a config document's top level must be a mapping".to_string() });
    }
    Ok(ConfigDocument { path: path.to_string(), format, structure: value })
}

fn validate_bounded_shape(path: &str, value: &serde_json::Value, depth: usize) -> Result<(), DecodeNote> {
    if depth > MAX_DEPTH {
        return Err(DecodeNote::ResourceLimit { path: path.to_string() });
    }
    match value {
        serde_json::Value::Object(map) => {
            if map.len() > MAX_KEYS {
                return Err(DecodeNote::TooManyKeys { path: path.to_string(), limit: MAX_KEYS, actual: map.len() });
            }
            for (key, v) in map {
                if key.len() > MAX_KEY_LEN {
                    return Err(DecodeNote::Syntax { path: path.to_string(), message: format!("an adapter output key is over the {MAX_KEY_LEN}-character limit") });
                }
                validate_bounded_shape(path, v, depth + 1)?;
            }
        }
        serde_json::Value::Array(items) => {
            if items.len() > MAX_KEYS {
                return Err(DecodeNote::TooManyKeys { path: path.to_string(), limit: MAX_KEYS, actual: items.len() });
            }
            for v in items {
                validate_bounded_shape(path, v, depth + 1)?;
            }
        }
        serde_json::Value::String(s) if s.len() > MAX_VALUE_LEN => {
            return Err(DecodeNote::Syntax { path: path.to_string(), message: format!("an adapter output string value is over the {MAX_VALUE_LEN}-byte limit") });
        }
        _ => {}
    }
    Ok(())
}

fn check_size(path: &str, bytes: &[u8]) -> Result<(), DecodeNote> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(DecodeNote::TooLarge { path: path.to_string(), limit_bytes: MAX_FILE_BYTES, actual_bytes: bytes.len() });
    }
    Ok(())
}

fn to_utf8(path: &str, bytes: &[u8]) -> Result<String, DecodeNote> {
    String::from_utf8(bytes.to_vec()).map_err(|_| DecodeNote::NotUtf8 { path: path.to_string() })
}

// ---------------------------------------------------------------------
// `properties` (`.conf`): flat `key.sub.sub=value` lines, dot-expanded
// into a nested tree (Qvalidate §3.1: "CONF -- преобразование в
// древовидную структуру по точкам-разделителям").
// ---------------------------------------------------------------------

fn decode_properties(path: &str, bytes: &[u8]) -> Result<ConfigDocument, DecodeNote> {
    check_size(path, bytes)?;
    let content = to_utf8(path, bytes)?;

    let mut root = serde_json::Value::Object(serde_json::Map::new());
    let mut key_count = 0usize;
    for (i, raw_line) in content.lines().enumerate() {
        let line_no = i + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(DecodeNote::Syntax { path: path.to_string(), message: format!("line {line_no}: expected key=value") });
        };
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() {
            return Err(DecodeNote::Syntax { path: path.to_string(), message: format!("line {line_no}: empty key") });
        }
        if key.len() > MAX_KEY_LEN || value.len() > MAX_VALUE_LEN {
            return Err(DecodeNote::Syntax { path: path.to_string(), message: format!("line {line_no}: key or value out of bounds") });
        }

        key_count += 1;
        if key_count > MAX_KEYS {
            return Err(DecodeNote::TooManyKeys { path: path.to_string(), limit: MAX_KEYS, actual: key_count });
        }

        let segments: Vec<&str> = key.split('.').collect();
        if segments.len() > MAX_DEPTH || segments.iter().any(|s| s.is_empty()) {
            return Err(DecodeNote::Syntax { path: path.to_string(), message: format!("line {line_no}: {key:?} is not a valid dotted key") });
        }
        insert_dotted(&mut root, &segments, serde_json::Value::String(value.to_string()))
            .map_err(|message| DecodeNote::Syntax { path: path.to_string(), message: format!("line {line_no}: {message}") })?;
    }

    Ok(ConfigDocument { path: path.to_string(), format: DocumentFormat::Properties, structure: root })
}

/// Inserts `value` at the nested path named by `segments`, expanding a
/// dotted key into real object nesting. A conflict — a segment that's
/// already a leaf scalar, or a duplicate final key — is a real
/// authoring mistake (two properties claiming the same tree position),
/// refused rather than one silently overwriting the other.
fn insert_dotted(root: &mut serde_json::Value, segments: &[&str], value: serde_json::Value) -> Result<(), String> {
    let serde_json::Value::Object(map) = root else {
        return Err("internal: root is not an object".to_string());
    };
    let (head, rest) = segments.split_first().expect("segments is never empty (checked by callers)");
    if rest.is_empty() {
        if map.contains_key(*head) {
            return Err(format!("duplicate or conflicting key at {head:?}"));
        }
        map.insert(head.to_string(), value);
        return Ok(());
    }
    let child = map.entry(head.to_string()).or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if !child.is_object() {
        return Err(format!("key {head:?} conflicts with an existing scalar value"));
    }
    insert_dotted(child, rest, value)
}

// ---------------------------------------------------------------------
// `yaml` / `conf_yml`: both real YAML syntax, decoded by the identical
// parser — the difference is purely conventional (`conf_yml`'s own
// authoring convention keeps every key flat, dots-and-all, never
// dot-expanded the way `properties` deliberately is; see
// `migration-fp-conf.md` §2.2.3, "мигрируются... БЕЗ ВЛОЖЕННОСТИ").
// Decoding never applies `properties`' own dot-expansion to either, so
// the "no nesting" claim for `conf_yml` is really "no *extra* nesting
// beyond what the YAML itself already states" — proven by a test below
// against the same key `properties` *would* have expanded.
// ---------------------------------------------------------------------

fn decode_yaml_like(path: &str, bytes: &[u8], format: DocumentFormat) -> Result<ConfigDocument, DecodeNote> {
    check_size(path, bytes)?;
    let content = to_utf8(path, bytes)?;
    if content.trim().is_empty() {
        return Ok(ConfigDocument { path: path.to_string(), format, structure: serde_json::Value::Object(serde_json::Map::new()) });
    }

    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_depth: MAX_DEPTH,
            max_nodes: MAX_KEYS * 4,
            max_events: MAX_KEYS * 8,
            max_anchors: 64,
            max_aliases: 64,
        },
    };
    let value: serde_json::Value = serde_saphyr::from_str_with_options(&content, options).map_err(|e| map_yaml_error(path, e))?;
    if !value.is_object() {
        return Err(DecodeNote::Syntax { path: path.to_string(), message: "a config document's top level must be a mapping".to_string() });
    }
    Ok(ConfigDocument { path: path.to_string(), format, structure: value })
}

fn map_yaml_error(path: &str, err: serde_saphyr::Error) -> DecodeNote {
    match crate::yaml_errors::classify_yaml_error(err) {
        crate::yaml_errors::YamlErrorKind::Syntax { message, .. } => DecodeNote::Syntax { path: path.to_string(), message },
        crate::yaml_errors::YamlErrorKind::ResourceLimit { .. } => DecodeNote::ResourceLimit { path: path.to_string() },
    }
}

// ---------------------------------------------------------------------
// `json`
// ---------------------------------------------------------------------

fn decode_json(path: &str, bytes: &[u8]) -> Result<ConfigDocument, DecodeNote> {
    check_size(path, bytes)?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(ConfigDocument { path: path.to_string(), format: DocumentFormat::Json, structure: serde_json::Value::Object(serde_json::Map::new()) });
    }
    // Checked on raw bytes *before* `serde_json` ever recurses into the
    // input -- the same "before a single byte is handed to the parser"
    // posture `parser.rs`'s own size check documents. `serde_json`'s
    // `Value` deserialization is straightforward recursive descent with
    // no built-in depth budget, so a pathological `[[[[...` bomb well
    // within `MAX_FILE_BYTES` could otherwise overflow the stack before
    // any of this module's own checks ever ran.
    if bracket_depth_exceeds(bytes, MAX_DEPTH) {
        return Err(DecodeNote::ResourceLimit { path: path.to_string() });
    }
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| DecodeNote::Syntax { path: path.to_string(), message: e.to_string() })?;
    if !value.is_object() {
        return Err(DecodeNote::Syntax { path: path.to_string(), message: "a config document's top level must be a mapping".to_string() });
    }
    Ok(ConfigDocument { path: path.to_string(), format: DocumentFormat::Json, structure: value })
}

/// A single linear pass over the raw bytes counting `{`/`[` nesting,
/// string-aware so a bracket character inside a JSON string literal
/// never counts. Deliberately not a real JSON parser — just enough to
/// reject an over-deep document before one ever runs.
fn bracket_depth_exceeds(bytes: &[u8], limit: usize) -> bool {
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut escaped = false;
    for &b in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > limit {
                    return true;
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

// ---------------------------------------------------------------------
// `ini_inventory`: Ansible-style `[group]` sections of hosts (with
// optional inline `var=value` pairs) plus `[group:vars]` sections of
// group-wide vars, merged into every host in that group (a host's own
// inline var wins over its group's). `[group:children]` (nested group
// composition) is out of scope -- named explicitly rather than silently
// misread as a literally-named host group.
// ---------------------------------------------------------------------

/// (host name, its own inline vars), one per host in a group.
type HostEntry = (String, serde_json::Map<String, serde_json::Value>);

fn decode_ini_inventory(path: &str, bytes: &[u8]) -> Result<ConfigDocument, DecodeNote> {
    check_size(path, bytes)?;
    let content = to_utf8(path, bytes)?;

    let mut group_order: Vec<String> = Vec::new();
    let mut group_hosts: HashMap<String, Vec<HostEntry>> = HashMap::new();
    let mut group_vars: HashMap<String, serde_json::Map<String, serde_json::Value>> = HashMap::new();
    let mut current: Option<(String, bool)> = None; // (group, is_vars_section)
    let mut key_count = 0usize;

    for (i, raw_line) in content.lines().enumerate() {
        let line_no = i + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }

        if let Some(section) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if let Some(group) = section.strip_suffix(":vars") {
                current = Some((group.to_string(), true));
            } else if section.ends_with(":children") {
                return Err(DecodeNote::Syntax { path: path.to_string(), message: format!("line {line_no}: [{section}] group composition is not supported") });
            } else {
                if !group_hosts.contains_key(section) {
                    group_order.push(section.to_string());
                    group_hosts.insert(section.to_string(), Vec::new());
                }
                current = Some((section.to_string(), false));
            }
            continue;
        }

        let Some((group, is_vars)) = current.clone() else {
            return Err(DecodeNote::Syntax { path: path.to_string(), message: format!("line {line_no}: entry outside of any [group] section") });
        };

        if is_vars {
            let Some((k, v)) = line.split_once('=') else {
                return Err(DecodeNote::Syntax { path: path.to_string(), message: format!("line {line_no}: expected key=value in a :vars section") });
            };
            key_count += 1;
            group_vars.entry(group).or_default().insert(k.trim().to_string(), serde_json::Value::String(v.trim().to_string()));
        } else {
            let mut parts = line.split_whitespace();
            let host = parts.next().unwrap_or_default().to_string();
            let mut vars = serde_json::Map::new();
            for kv in parts {
                let Some((k, v)) = kv.split_once('=') else {
                    return Err(DecodeNote::Syntax { path: path.to_string(), message: format!("line {line_no}: expected key=value, got {kv:?}") });
                };
                vars.insert(k.to_string(), serde_json::Value::String(v.to_string()));
            }
            key_count += 1;
            group_hosts.entry(group).or_default().push((host, vars));
        }

        if key_count > MAX_KEYS {
            return Err(DecodeNote::TooManyKeys { path: path.to_string(), limit: MAX_KEYS, actual: key_count });
        }
    }

    let mut groups = serde_json::Map::new();
    for group in group_order {
        let extra_vars = group_vars.get(&group).cloned().unwrap_or_default();
        let hosts = group_hosts.remove(&group).unwrap_or_default();
        let entries: Vec<serde_json::Value> = hosts
            .into_iter()
            .map(|(host, mut vars)| {
                for (k, v) in &extra_vars {
                    vars.entry(k.clone()).or_insert_with(|| v.clone());
                }
                serde_json::json!({ "host": host, "vars": vars })
            })
            .collect();
        groups.insert(group, serde_json::Value::Array(entries));
    }

    Ok(ConfigDocument { path: path.to_string(), format: DocumentFormat::IniInventory, structure: serde_json::json!({ "groups": groups }) })
}

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------------------------
    // 8e-9, §10.12: the bounded-shape check on a WASM adapter's own
    // (untrusted) output. Real WASM-adapter parity lives in
    // `apps/server` (needs a real `plugin::WasmHost`); this module only
    // owns the shape check itself, hand-fed JSON bytes standing in for
    // whatever an adapter actually returned.
    // ------------------------------------------------------------------

    #[test]
    fn a_well_formed_adapter_output_decodes_into_a_real_config_document() {
        let doc = decode_wasm_adapter_output("app.conf", DocumentFormat::Properties, br#"{"a":{"b":"c"}}"#).unwrap();
        assert_eq!(doc.path, "app.conf");
        assert_eq!(doc.format, DocumentFormat::Properties);
        assert_eq!(doc.structure, serde_json::json!({"a": {"b": "c"}}));
    }

    #[test]
    fn an_adapter_output_nested_deeper_than_the_limit_is_refused() {
        let mut json = "1".to_string();
        for _ in 0..(MAX_DEPTH + 5) {
            json = format!("{{\"a\":{json}}}");
        }
        let err = decode_wasm_adapter_output("app.conf", DocumentFormat::Properties, json.as_bytes()).unwrap_err();
        assert!(matches!(err, DecodeNote::ResourceLimit { .. }), "{err:?}");
    }

    #[test]
    fn an_adapter_output_with_too_many_keys_is_refused() {
        let mut map = serde_json::Map::new();
        for i in 0..(MAX_KEYS + 5) {
            map.insert(format!("k{i}"), serde_json::Value::String("v".to_string()));
        }
        let json = serde_json::to_vec(&serde_json::Value::Object(map)).unwrap();
        let err = decode_wasm_adapter_output("app.conf", DocumentFormat::Properties, &json).unwrap_err();
        assert!(matches!(err, DecodeNote::TooManyKeys { .. }), "{err:?}");
    }

    #[test]
    fn an_adapter_output_with_an_oversized_string_value_is_refused() {
        let value = "x".repeat(MAX_VALUE_LEN + 1);
        let json = serde_json::to_vec(&serde_json::json!({"a": value})).unwrap();
        let err = decode_wasm_adapter_output("app.conf", DocumentFormat::Properties, &json).unwrap_err();
        assert!(matches!(err, DecodeNote::Syntax { .. }), "{err:?}");
    }

    #[test]
    fn a_non_object_adapter_output_is_refused() {
        let err = decode_wasm_adapter_output("app.conf", DocumentFormat::Properties, br#"["a","b"]"#).unwrap_err();
        assert!(matches!(err, DecodeNote::Syntax { .. }), "{err:?}");
    }

    #[test]
    fn malformed_json_from_an_adapter_is_refused_not_panicked_on() {
        let err = decode_wasm_adapter_output("app.conf", DocumentFormat::Properties, b"{not json").unwrap_err();
        assert!(matches!(err, DecodeNote::Syntax { .. }), "{err:?}");
    }

    // ------------------------------------------------------------------
    // properties (.conf): dot-expansion
    // ------------------------------------------------------------------

    #[test]
    fn a_dotted_properties_key_expands_into_a_nested_tree() {
        let doc = decode("app.conf", "properties", b"a.b.c=1\nplain=hello\n# a comment\n\n").unwrap();
        assert_eq!(doc.format, DocumentFormat::Properties);
        assert_eq!(doc.structure, serde_json::json!({"a": {"b": {"c": "1"}}, "plain": "hello"}));
    }

    #[test]
    fn a_properties_line_with_no_equals_sign_is_a_syntax_error() {
        let err = decode("app.conf", "properties", b"not-a-property-line\n").unwrap_err();
        assert!(matches!(err, DecodeNote::Syntax { .. }), "{err:?}");
    }

    #[test]
    fn a_properties_key_that_is_both_a_leaf_and_an_object_prefix_is_a_syntax_error() {
        let err = decode("app.conf", "properties", b"a.b=1\na.b.c=2\n").unwrap_err();
        assert!(matches!(err, DecodeNote::Syntax { .. }), "{err:?}");
    }

    // ------------------------------------------------------------------
    // yaml / conf_yml
    // ------------------------------------------------------------------

    #[test]
    fn a_yaml_document_decodes_into_its_natural_nested_tree() {
        let doc = decode("app.yaml", "yaml", b"kind: ConfigMap\ndata:\n  a: 1\n  b: two\n").unwrap();
        assert_eq!(doc.format, DocumentFormat::Yaml);
        assert_eq!(doc.structure, serde_json::json!({"kind": "ConfigMap", "data": {"a": 1, "b": "two"}}));
    }

    #[test]
    fn a_non_mapping_yaml_document_is_a_syntax_error() {
        let err = decode("app.yaml", "yaml", b"- one\n- two\n").unwrap_err();
        assert!(matches!(err, DecodeNote::Syntax { .. }), "{err:?}");
    }

    #[test]
    fn conf_yml_does_not_dot_expand_a_literal_dotted_key_unlike_properties() {
        let conf_yml = decode("app.conf.yml", "conf_yml", b"a.b.c: value\n").unwrap();
        assert_eq!(conf_yml.format, DocumentFormat::ConfYml);
        assert_eq!(
            conf_yml.structure,
            serde_json::json!({"a.b.c": "value"}),
            "conf_yml must migrate flat, without nesting (migration-fp-conf.md §2.2.3)"
        );

        let properties = decode("app.conf", "properties", b"a.b.c=value\n").unwrap();
        assert_eq!(
            properties.structure,
            serde_json::json!({"a": {"b": {"c": "value"}}}),
            "the identical logical key must actually dot-expand under properties, proving conf_yml's flatness is a real behavioral difference"
        );
    }

    // ------------------------------------------------------------------
    // json
    // ------------------------------------------------------------------

    #[test]
    fn a_json_document_decodes_into_its_natural_nested_tree() {
        let doc = decode("app.json", "json", br#"{"a": {"b": 1}, "c": [1, 2]}"#).unwrap();
        assert_eq!(doc.format, DocumentFormat::Json);
        assert_eq!(doc.structure, serde_json::json!({"a": {"b": 1}, "c": [1, 2]}));
    }

    #[test]
    fn malformed_json_is_a_syntax_error() {
        let err = decode("app.json", "json", b"{not valid json").unwrap_err();
        assert!(matches!(err, DecodeNote::Syntax { .. }), "{err:?}");
    }

    #[test]
    fn a_deeply_nested_json_bomb_is_refused_before_the_parser_ever_recurses_into_it() {
        let mut bomb = "[".repeat(MAX_DEPTH + 100);
        bomb.push_str(&"]".repeat(MAX_DEPTH + 100));
        let err = decode("app.json", "json", bomb.as_bytes()).unwrap_err();
        assert!(matches!(err, DecodeNote::ResourceLimit { .. }), "{err:?}");
    }

    // ------------------------------------------------------------------
    // ini_inventory
    // ------------------------------------------------------------------

    #[test]
    fn an_ansible_style_inventory_decodes_hosts_and_merges_group_vars_under_host_vars() {
        let ini = b"[web]\nhost1 shared=override extra=x\nhost2\n\n[web:vars]\nshared=default\n";
        let doc = decode("hosts.ini", "ini_inventory", ini).unwrap();
        assert_eq!(doc.format, DocumentFormat::IniInventory);
        assert_eq!(
            doc.structure,
            serde_json::json!({
                "groups": {
                    "web": [
                        {"host": "host1", "vars": {"shared": "override", "extra": "x"}},
                        {"host": "host2", "vars": {"shared": "default"}},
                    ]
                }
            }),
            "a host's own inline var must win over its group's :vars default"
        );
    }

    #[test]
    fn an_inventory_entry_outside_any_group_section_is_a_syntax_error() {
        let err = decode("hosts.ini", "ini_inventory", b"host1\n").unwrap_err();
        assert!(matches!(err, DecodeNote::Syntax { .. }), "{err:?}");
    }

    #[test]
    fn a_children_group_section_is_refused_rather_than_silently_misread() {
        let err = decode("hosts.ini", "ini_inventory", b"[web:children]\nweb_east\n").unwrap_err();
        assert!(matches!(err, DecodeNote::Syntax { .. }), "{err:?}");
    }

    // ------------------------------------------------------------------
    // Cross-dialect / dispatcher
    // ------------------------------------------------------------------

    #[test]
    fn the_builtin_dialect_is_refused_here_it_is_read_by_parse_inventory_instead() {
        let err = decode("services.yaml", "builtin", b"services: []\n").unwrap_err();
        assert!(matches!(err, DecodeNote::Syntax { .. }), "{err:?}");
    }

    #[test]
    fn an_unknown_dialect_name_is_refused_by_name() {
        let err = decode("app.toml", "toml", b"a = 1\n").unwrap_err();
        assert!(matches!(&err, DecodeNote::Syntax { message, .. } if message.contains("toml")), "{err:?}");
    }

    #[test]
    fn a_file_over_the_byte_limit_is_refused_before_any_dialect_specific_parsing() {
        let bytes = vec![b'a'; MAX_FILE_BYTES + 1];
        let err = decode("huge.conf", "properties", &bytes).unwrap_err();
        assert!(matches!(err, DecodeNote::TooLarge { .. }), "{err:?}");
    }

    #[test]
    fn non_utf8_bytes_are_refused_by_every_dialect() {
        let bytes = vec![0xFF, 0xFE, 0xFD];
        for dialect in ["properties", "yaml", "json", "conf_yml", "ini_inventory"] {
            let err = decode("app", dialect, &bytes).unwrap_err();
            assert!(matches!(err, DecodeNote::NotUtf8 { .. } | DecodeNote::Syntax { .. }), "{dialect}: {err:?}");
        }
    }
}
