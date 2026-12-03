//! Layered precedence with provenance (task 8e-4,
//! `tasks/architecture-model-8e-correction.md` §3.3). Given the ordered
//! list of decoded documents an environment's `sources[]` (`8e-2`)
//! produced — one `Vec<ConfigDocument>` per layer, lowest precedence
//! first, since a single source's own `path` can itself be a directory
//! covering several real files — computes the *effective* value per
//! config key, plus exactly which layer and file it came from.
//!
//! Named `layers.rs`, not `overlay.rs`: that name is already taken by
//! this crate's own [`crate::overlap`] module (element/path-glob
//! ownership — a different, unrelated "which one wins" question).
//!
//! **A config key is always the dotted leaf-path through a decoded
//! document's `structure`** — the same convention `dialect::decode`'s
//! own `properties` dot-expansion already establishes, generalized to
//! every dialect: an object is descended into and its children's paths
//! get `.`-joined; anything else (a scalar, or a JSON array — arrays are
//! never merged element-by-element, `migration-fp-conf.md` §2.2.1 rule
//! 2) is a leaf. This makes "map objects deep-merge" (§2.2.1 rule 1)
//! fall out for free: once both layers' maps are flattened to dotted
//! keys, a deep merge *is* just the union of two flat key sets — no
//! separate map-merging code path exists or is needed.
//!
//! **The two merge axes are a generic fold over *this* module's own
//! layer order, not a literal replay of the real product's migration
//! semantics.** `migration-fp-conf.md`'s own worked examples describe a
//! *migration* — an already-established repo file being updated from a
//! fresh distribution, where protecting the operator's prior edits is
//! the entire point (hence "old" wins for both scalars and lists there).
//! We never write a merged file back (§7 of the correction doc); what we
//! need is "which layer's declaration is actually in effect for this
//! stand," and in an ordered `sources[]` list (distribution defaults →
//! ... → sector overlay) that is naturally "the most specific, latest
//! layer wins" for an ordinary override — hence [`OverlayPolicy`]'s
//! actual default is `TAKE_NEW` for scalars. Lists keep the doc's own
//! `TAKE_OLD` default (the *first* layer to declare a list claims it)
//! because nothing in this design ever needs list values to compose
//! silently — a customer who wants otherwise asks for `Concatenate`
//! explicitly. Same vocabulary as the real product's
//! `arrayMergeStrategy`/`propertyMergeStrategy`, deliberately narrowed
//! to the two axes this design actually uses (§3.3: "we replicate the
//! *decision axes*, not the seven-valued enums").

use crate::dialect::ConfigDocument;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ListStrategy {
    /// The first layer (lowest precedence) to declare a list at a key
    /// keeps it; every later layer's list at the same key is ignored.
    /// Default — matches `migration-fp-conf.md` §2.2.1 rule 2's own
    /// "список объектов остались без изменений" for the accumulator
    /// side of an ordinary two-layer fold.
    #[default]
    TakeOld,
    /// Every layer's list at the same key is appended, in layer order.
    Concatenate,
}

/// Deliberately small (§3.3): two axes, not the real product's
/// seven-valued `propertyMergeStrategy`/`keysOrderStrategy` enums —
/// nothing in a read-only conformance check needs the rest (§7: "we
/// never produce a merged file").
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OverlayPolicy {
    pub list_strategy: ListStrategy,
    /// Dotted-key glob patterns (`*` matches exactly one segment, `**`
    /// matches zero or more) whose matching keys use `keep` (the first
    /// layer to declare wins) instead of the scalar default of
    /// higher-layer-wins. A separate, small matcher — not
    /// `git::glob::glob_covers_path` (`/`-separated real file paths;
    /// reusing it on `.`-separated config keys would ask a rules author
    /// to write patterns in the wrong alphabet for what they're
    /// matching).
    pub keep_scalar_globs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveValue {
    pub key: String,
    pub layer_index: usize,
    pub source_ref: String,
    pub value: serde_json::Value,
}

/// `layers[i]` is one environment source's own decoded files (`8e-2`'s
/// ordered `sources[]`, lowest precedence first — `layers[0]` is
/// applied first). Returns one [`EffectiveValue`] per distinct config
/// key across every layer, `key` sorted (a `BTreeMap` walk, not an
/// incidental artifact of input order).
pub fn overlay(layers: &[Vec<ConfigDocument>], policy: &OverlayPolicy) -> Vec<EffectiveValue> {
    let mut accumulator: BTreeMap<String, (usize, String, serde_json::Value)> = BTreeMap::new();

    for (layer_index, files) in layers.iter().enumerate() {
        let mut layer_flat: BTreeMap<String, (String, serde_json::Value)> = BTreeMap::new();
        for doc in files {
            flatten_into(&doc.structure, "", &doc.path, &mut layer_flat);
        }

        for (key, (source_ref, value)) in layer_flat {
            let existing = accumulator.get(&key).cloned();
            let Some((_, _, existing_value)) = existing else {
                accumulator.insert(key, (layer_index, source_ref, value));
                continue;
            };

            let is_list = matches!(existing_value, serde_json::Value::Array(_)) || matches!(value, serde_json::Value::Array(_));
            if is_list {
                match policy.list_strategy {
                    ListStrategy::TakeOld => { /* the accumulator already holds the first layer's list */ }
                    ListStrategy::Concatenate => {
                        let mut merged = match existing_value {
                            serde_json::Value::Array(a) => a,
                            other => vec![other],
                        };
                        match value {
                            serde_json::Value::Array(a) => merged.extend(a),
                            other => merged.push(other),
                        }
                        accumulator.insert(key, (layer_index, source_ref, serde_json::Value::Array(merged)));
                    }
                }
            } else if key_glob_matches_any(&policy.keep_scalar_globs, &key) {
                // keep: the accumulator already holds the first layer's value
            } else {
                accumulator.insert(key, (layer_index, source_ref, value));
            }
        }
    }

    accumulator
        .into_iter()
        .map(|(key, (layer_index, source_ref, value))| EffectiveValue { key, layer_index, source_ref, value })
        .collect()
}

/// A JSON object recurses (dot-joining its keys); anything else — a
/// scalar or an array — is a leaf, recorded once with the file it came
/// from. An empty object contributes no key of its own (nothing to
/// compare a leaf value against).
fn flatten_into(value: &serde_json::Value, prefix: &str, source_ref: &str, out: &mut BTreeMap<String, (String, serde_json::Value)>) {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                flatten_into(v, &key, source_ref, out);
            }
        }
        other => {
            out.insert(prefix.to_string(), (source_ref.to_string(), other.clone()));
        }
    }
}

fn key_glob_matches_any(globs: &[String], key: &str) -> bool {
    globs.iter().any(|pattern| key_glob_matches(pattern, key))
}

fn key_glob_matches(pattern: &str, key: &str) -> bool {
    let pattern_segments: Vec<&str> = pattern.split('.').collect();
    let key_segments: Vec<&str> = key.split('.').collect();
    matches_segments(&pattern_segments, &key_segments)
}

fn matches_segments(pattern: &[&str], key: &[&str]) -> bool {
    match pattern.split_first() {
        None => key.is_empty(),
        Some((&"**", rest)) => matches_segments(rest, key) || (!key.is_empty() && matches_segments(pattern, &key[1..])),
        Some((&seg, rest)) => match key.split_first() {
            Some((&head, key_rest)) if seg == "*" || seg == head => matches_segments(rest, key_rest),
            _ => false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialect::DocumentFormat;

    fn doc(path: &str, format: DocumentFormat, structure: serde_json::Value) -> ConfigDocument {
        ConfigDocument { path: path.to_string(), format, structure }
    }

    fn value_of<'a>(effective: &'a [EffectiveValue], key: &str) -> &'a serde_json::Value {
        &effective.iter().find(|e| e.key == key).unwrap_or_else(|| panic!("no effective value for key {key:?} in {effective:?}")).value
    }

    // ------------------------------------------------------------------
    // migration-fp-conf.md §2.2.1's own worked example, transcribed:
    // map deep-merge and list "first layer wins" both fall out of the
    // same flatten-then-fold algorithm with no special-casing.
    // ------------------------------------------------------------------

    #[test]
    fn maps_deep_merge_across_layers_by_construction() {
        let distribution = doc("dist.json", DocumentFormat::Json, serde_json::json!({"object": {"a": "1", "b": "2", "c": "3"}}));
        let stand = doc("stand.json", DocumentFormat::Json, serde_json::json!({"object": {"d": "4", "e": "5"}}));
        let effective = overlay(&[vec![distribution], vec![stand]], &OverlayPolicy::default());
        assert_eq!(value_of(&effective, "object.a"), "1");
        assert_eq!(value_of(&effective, "object.b"), "2");
        assert_eq!(value_of(&effective, "object.c"), "3");
        assert_eq!(value_of(&effective, "object.d"), "4");
        assert_eq!(value_of(&effective, "object.e"), "5");
    }

    #[test]
    fn a_list_key_is_kept_from_the_first_layer_to_declare_it_by_default() {
        let distribution = doc("dist.json", DocumentFormat::Json, serde_json::json!({"list": [1, 2, 3]}));
        let stand = doc("stand.json", DocumentFormat::Json, serde_json::json!({"list": [4, 5]}));
        let effective = overlay(&[vec![distribution], vec![stand]], &OverlayPolicy::default());
        assert_eq!(value_of(&effective, "list"), &serde_json::json!([1, 2, 3]), "the first (lowest-precedence) layer's list must win under the TakeOld default");
    }

    #[test]
    fn a_list_key_concatenates_across_layers_in_layer_order_when_asked() {
        let distribution = doc("dist.json", DocumentFormat::Json, serde_json::json!({"list": [1, 2]}));
        let stand = doc("stand.json", DocumentFormat::Json, serde_json::json!({"list": [3, 4]}));
        let policy = OverlayPolicy { list_strategy: ListStrategy::Concatenate, ..Default::default() };
        let effective = overlay(&[vec![distribution], vec![stand]], &policy);
        assert_eq!(value_of(&effective, "list"), &serde_json::json!([1, 2, 3, 4]));
    }

    // ------------------------------------------------------------------
    // Scalars: our own deliberate default (higher layer wins), plus the
    // `keep`-by-glob escape hatch.
    // ------------------------------------------------------------------

    #[test]
    fn a_scalar_key_declared_in_two_layers_takes_the_higher_precedence_layers_value_by_default() {
        let distribution = doc("dist.json", DocumentFormat::Json, serde_json::json!({"string": "fromDistribution", "number": 1}));
        let stand = doc("stand.json", DocumentFormat::Json, serde_json::json!({"string": "fromStand", "number": 2}));
        let effective = overlay(&[vec![distribution], vec![stand]], &OverlayPolicy::default());
        assert_eq!(value_of(&effective, "string"), "fromStand");
        assert_eq!(value_of(&effective, "number"), 2);
    }

    #[test]
    fn a_scalar_key_matching_a_keep_glob_is_protected_from_a_higher_layers_override() {
        let distribution = doc("dist.json", DocumentFormat::Json, serde_json::json!({"secrets": {"db_password": "distDefault"}, "plain": "distValue"}));
        let stand = doc("stand.json", DocumentFormat::Json, serde_json::json!({"secrets": {"db_password": "operatorSet"}, "plain": "standValue"}));
        let policy = OverlayPolicy { keep_scalar_globs: vec!["secrets.**".to_string()], ..Default::default() };
        let effective = overlay(&[vec![distribution], vec![stand]], &policy);
        assert_eq!(value_of(&effective, "secrets.db_password"), "distDefault", "a keep-glob match must protect the first layer's value");
        assert_eq!(value_of(&effective, "plain"), "standValue", "a non-matching key must still take the default higher-layer-wins behavior");
    }

    // ------------------------------------------------------------------
    // Provenance
    // ------------------------------------------------------------------

    #[test]
    fn every_effective_value_names_its_own_winning_layer_and_source_file() {
        let distribution = doc("dist/defaults.yaml", DocumentFormat::Yaml, serde_json::json!({"a": 1}));
        let stand = doc("stand/prod.conf", DocumentFormat::Properties, serde_json::json!({"b": 2}));
        let effective = overlay(&[vec![distribution], vec![stand]], &OverlayPolicy::default());

        let a = effective.iter().find(|e| e.key == "a").unwrap();
        assert_eq!(a.layer_index, 0);
        assert_eq!(a.source_ref, "dist/defaults.yaml");

        let b = effective.iter().find(|e| e.key == "b").unwrap();
        assert_eq!(b.layer_index, 1);
        assert_eq!(b.source_ref, "stand/prod.conf");
    }

    #[test]
    fn several_files_in_the_same_layer_all_contribute_keys() {
        let a = doc("a.json", DocumentFormat::Json, serde_json::json!({"from_a": 1}));
        let b = doc("b.json", DocumentFormat::Json, serde_json::json!({"from_b": 2}));
        let effective = overlay(&[vec![a, b]], &OverlayPolicy::default());
        assert_eq!(value_of(&effective, "from_a"), 1);
        assert_eq!(value_of(&effective, "from_b"), 2);
    }

    // ------------------------------------------------------------------
    // Key-glob matcher
    // ------------------------------------------------------------------

    #[test]
    fn a_single_star_matches_exactly_one_segment_not_zero_and_not_many() {
        assert!(key_glob_matches("a.*.c", "a.b.c"));
        assert!(!key_glob_matches("a.*.c", "a.c"));
        assert!(!key_glob_matches("a.*.c", "a.b.b2.c"));
    }

    #[test]
    fn a_double_star_matches_any_number_of_segments_including_zero() {
        assert!(key_glob_matches("secrets.**", "secrets.db.password"));
        assert!(key_glob_matches("secrets.**", "secrets"));
        assert!(!key_glob_matches("secrets.**", "public.db.password"));
    }

    #[test]
    fn an_empty_layers_list_produces_no_effective_values() {
        assert!(overlay(&[], &OverlayPolicy::default()).is_empty());
    }
}
