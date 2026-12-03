//! Key-set identity (task 8f-1, `tasks/architecture-model-8e-correction.md`
//! §5.3) — two real checks that fall out of the identical input, matching
//! the two real rules this design is grounded in:
//!
//! - **`checkIdentityParamsFail` analogue**: for each file that exists in
//!   more than one layer (matched by `path`), compare its own key *set*
//!   between adjacent layers — a key the earlier layer declares that a
//!   later one has silently dropped ([`IdentityFindingKind::MissingKey`]),
//!   or a key the later layer declares that the earlier one never had
//!   ([`IdentityFindingKind::ExtraKey`]). **Only key names travel into a
//!   finding, never values** — exactly what plan §10.1 permits and
//!   exactly what a key-set check needs.
//! - **`R1.7-yaml-migration.md` §"Ограничения" analogue**: the *same*
//!   key declared by two different files *within one layer*
//!   ([`IdentityFindingKind::DuplicateKeyAcrossFiles`]) — the real
//!   authoring hazard `layers.rs`'s own `flatten_into` silently resolves
//!   with an arbitrary last-file-wins tiebreak (see that module's own
//!   doc). A key re-declared *across* layers (a stand deliberately
//!   overriding a distribution default) is the ordinary, expected case
//!   overlay resolution exists for — this check does **not** flag that;
//!   only two files at the *same* layer_index sharing a key is flagged.
//!
//! **Pure, no I/O — same discipline as `l2.rs`/`l3.rs`.** The caller
//! (a future import-pipeline glue, not built yet — this row's own scope
//! stops at the pure function and its tests, matching how `l2.rs`/
//! `l3.rs` themselves existed before `8d-4c` wired them into
//! `run_and_publish`) supplies each file's own [`LayerKeys`], `path`
//! already relative to that file's *own source directory* (not the
//! full repo path — two sources living in different directories would
//! otherwise never look like "the same file," and the whole point of
//! this check is recognizing when they're meant to correspond).
//!
//! **Be honest about the limit** (§5.3's own words, carried here):
//! `checkIdentityParamsFail` compares a stand against the *built
//! distribution after first-stage templating*; this compares
//! *layer-vs-layer as committed to git*, which is genuinely narrower.
//! Saying so belongs in whatever later surfaces these findings, not
//! silence.

use std::collections::BTreeMap;
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerKeys {
    pub source_ref: String,
    pub layer_index: usize,
    /// Relative to this file's own source directory — see this
    /// module's own doc for why that convention, not a full repo path,
    /// is what makes two files across different sources "correspond."
    pub path: String,
    pub keys: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IdentityFindingKind {
    MissingKey { key: String, declared_in: String, absent_from: String, environment: String },
    ExtraKey { key: String, present_in: String, no_longer_declared_in: String, environment: String },
    DuplicateKeyAcrossFiles { key: String, files: Vec<String>, environment: String },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct IdentityFinding {
    #[serde(flatten)]
    pub kind: IdentityFindingKind,
}

/// Both checks this module's own doc describes, over every
/// [`LayerKeys`] entry for one environment.
pub fn compare_layers(environment: &str, files: &[LayerKeys]) -> Vec<IdentityFinding> {
    let mut findings = missing_and_extra_keys(environment, files);
    findings.extend(duplicate_keys_within_layers(environment, files));
    findings
}

/// Groups by `path` (the "same file" across layers), sorts each group
/// by `layer_index`, and diffs every *adjacent pair present* — not
/// literal `layer_index + 1`, so a file missing from one intermediate
/// layer doesn't break the comparison between the layers that actually
/// declare it.
fn missing_and_extra_keys(environment: &str, files: &[LayerKeys]) -> Vec<IdentityFinding> {
    let mut by_path: BTreeMap<&str, Vec<&LayerKeys>> = BTreeMap::new();
    for f in files {
        by_path.entry(f.path.as_str()).or_default().push(f);
    }

    let mut findings = Vec::new();
    for group in by_path.values_mut() {
        group.sort_by_key(|f| f.layer_index);
        for pair in group.windows(2) {
            let (lower, higher) = (pair[0], pair[1]);
            for key in lower.keys.difference(&higher.keys) {
                findings.push(IdentityFinding {
                    kind: IdentityFindingKind::MissingKey {
                        key: key.clone(),
                        declared_in: lower.source_ref.clone(),
                        absent_from: higher.source_ref.clone(),
                        environment: environment.to_string(),
                    },
                });
            }
            for key in higher.keys.difference(&lower.keys) {
                findings.push(IdentityFinding {
                    kind: IdentityFindingKind::ExtraKey {
                        key: key.clone(),
                        present_in: higher.source_ref.clone(),
                        no_longer_declared_in: lower.source_ref.clone(),
                        environment: environment.to_string(),
                    },
                });
            }
        }
    }
    findings
}

/// Groups by `layer_index`; within a layer with more than one file,
/// any key more than one of those files declares is a real ambiguity
/// `layers.rs`'s own overlay silently resolves (last file wins,
/// arbitrarily) — surfaced here instead of staying invisible.
fn duplicate_keys_within_layers(environment: &str, files: &[LayerKeys]) -> Vec<IdentityFinding> {
    let mut by_layer: BTreeMap<usize, Vec<&LayerKeys>> = BTreeMap::new();
    for f in files {
        by_layer.entry(f.layer_index).or_default().push(f);
    }

    let mut findings = Vec::new();
    for layer_files in by_layer.values() {
        if layer_files.len() < 2 {
            continue;
        }
        let mut owners: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for f in layer_files {
            for key in &f.keys {
                owners.entry(key.as_str()).or_default().insert(f.path.as_str());
            }
        }
        for (key, paths) in owners {
            if paths.len() > 1 {
                findings.push(IdentityFinding {
                    kind: IdentityFindingKind::DuplicateKeyAcrossFiles {
                        key: key.to_string(),
                        files: paths.into_iter().map(str::to_string).collect(),
                        environment: environment.to_string(),
                    },
                });
            }
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(source_ref: &str, layer_index: usize, path: &str, keys: &[&str]) -> LayerKeys {
        LayerKeys { source_ref: source_ref.to_string(), layer_index, path: path.to_string(), keys: keys.iter().map(|k| k.to_string()).collect() }
    }

    #[test]
    fn a_key_present_in_an_earlier_layer_but_dropped_from_a_later_one_is_a_missing_key() {
        let files = vec![layer("dist", 0, "billing.conf", &["a", "b"]), layer("stand", 1, "billing.conf", &["b"])];
        let findings = compare_layers("prod", &files);
        assert_eq!(
            findings,
            vec![IdentityFinding {
                kind: IdentityFindingKind::MissingKey { key: "a".to_string(), declared_in: "dist".to_string(), absent_from: "stand".to_string(), environment: "prod".to_string() }
            }]
        );
    }

    #[test]
    fn a_key_present_only_in_a_later_layer_is_an_extra_key() {
        let files = vec![layer("dist", 0, "billing.conf", &["a"]), layer("stand", 1, "billing.conf", &["a", "leftover"])];
        let findings = compare_layers("prod", &files);
        assert_eq!(
            findings,
            vec![IdentityFinding {
                kind: IdentityFindingKind::ExtraKey { key: "leftover".to_string(), present_in: "stand".to_string(), no_longer_declared_in: "dist".to_string(), environment: "prod".to_string() }
            }]
        );
    }

    #[test]
    fn a_key_present_in_both_layers_is_not_a_finding() {
        let files = vec![layer("dist", 0, "billing.conf", &["shared"]), layer("stand", 1, "billing.conf", &["shared"])];
        assert!(compare_layers("prod", &files).is_empty(), "an ordinary, deliberate override must never be flagged");
    }

    #[test]
    fn comparison_is_between_adjacent_layers_that_actually_declare_the_file_not_only_first_vs_last() {
        // layer 0 declares "a"; layer 1 (adjacent to 0) drops it; layer
        // 2 (adjacent to 1) brings it back -- both real facts must show:
        // missing between 0->1, extra between 1->2.
        let files = vec![layer("dist", 0, "billing.conf", &["a"]), layer("override", 1, "billing.conf", &[]), layer("sector", 2, "billing.conf", &["a"])];
        let findings = compare_layers("prod", &files);
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert!(findings.iter().any(|f| matches!(&f.kind, IdentityFindingKind::MissingKey { declared_in, absent_from, .. } if declared_in == "dist" && absent_from == "override")));
        assert!(findings.iter().any(|f| matches!(&f.kind, IdentityFindingKind::ExtraKey { present_in, no_longer_declared_in, .. } if present_in == "sector" && no_longer_declared_in == "override")));
    }

    #[test]
    fn a_file_present_in_only_one_layer_produces_no_finding() {
        let files = vec![layer("dist", 0, "only-in-dist.conf", &["a"]), layer("stand", 1, "billing.conf", &["b"])];
        assert!(compare_layers("prod", &files).is_empty());
    }

    #[test]
    fn two_files_in_the_same_layer_declaring_the_identical_key_is_a_duplicate() {
        let files = vec![layer("stand", 0, "billing.conf", &["shared", "conf-only"]), layer("stand", 0, "billing.yaml", &["shared", "yaml-only"])];
        let findings = compare_layers("prod", &files);
        assert_eq!(
            findings,
            vec![IdentityFinding {
                kind: IdentityFindingKind::DuplicateKeyAcrossFiles { key: "shared".to_string(), files: vec!["billing.conf".to_string(), "billing.yaml".to_string()], environment: "prod".to_string() }
            }],
            "matches R1.7-yaml-migration.md's own 'the same key must never be declared in two dialects' rule"
        );
    }

    #[test]
    fn the_same_key_re_declared_across_different_layers_is_not_a_duplicate_finding() {
        // The exact same key, same file name, in two DIFFERENT layers --
        // an ordinary override, must not be confused with the
        // within-layer duplicate case.
        let files = vec![layer("dist", 0, "billing.conf", &["a"]), layer("stand", 1, "billing.conf", &["a"])];
        let findings = compare_layers("prod", &files);
        assert!(findings.iter().all(|f| !matches!(f.kind, IdentityFindingKind::DuplicateKeyAcrossFiles { .. })), "{findings:?}");
    }
}
