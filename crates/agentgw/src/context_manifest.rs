//! context-fabric REQ-CFB-002 and REQ-CFB-003: the token budget and the version 3 manifest of a compiled pack.
//!
//! Pure functions. `fit` takes the candidates of both lanes and the budget and says what goes in and what does not;
//! `apply` writes the answer into a manifest body as schema version 3. Reading the data, the search lane and the call
//! from `build_multi_context_pack` belong to the tasks after this one. The manifest holds a digest and a source for each
//! item, never its content: the hash of a pack is a hash of its composition.

use serde_json::{json, Value};

use crate::context_select::SelectedItem;

pub const SCHEMA_VERSION: u64 = 3;

/// How `estimate_tokens` counts, written into every manifest so that nobody reads the number as a tokenizer's.
pub const ESTIMATE_METHOD: &str = "chars/4";

/// An estimate, not a tokenizer: one token per four characters, rounded up. Characters, not bytes, so that Cyrillic
/// text is not counted twice.
pub fn estimate_tokens(content: &str) -> u64 {
    (content.chars().count() as u64).div_ceil(4)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Deterministic,
    Retrieved,
}

impl Lane {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deterministic => "deterministic",
            Self::Retrieved => "retrieved",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub lane: Lane,
    pub item: SelectedItem,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub lane: Lane,
    pub item: SelectedItem,
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fitted {
    pub budget: u64,
    pub used: u64,
    pub included: Vec<Placed>,
    /// Candidates the budget did not take, in the order they were tried.
    pub left_out: Vec<Placed>,
}

/// Puts the candidates under the budget. The deterministic lane is tried first and the retrieved lane after it, each in
/// the order given, so a search hit can never take the place of an item chosen by a link. An item goes in whole or not
/// at all, and one that does not fit is named in `left_out`; the items after it are still tried.
pub fn fit(candidates: Vec<Candidate>, budget: u64) -> Fitted {
    let (deterministic, retrieved): (Vec<_>, Vec<_>) = candidates.into_iter().partition(|candidate| candidate.lane == Lane::Deterministic);
    let mut used = 0u64;
    let mut included = Vec::new();
    let mut left_out = Vec::new();
    for candidate in deterministic.into_iter().chain(retrieved) {
        let tokens = estimate_tokens(&candidate.item.content);
        let placed = Placed { lane: candidate.lane, item: candidate.item, tokens };
        if used.saturating_add(tokens) <= budget {
            used += tokens;
            included.push(placed);
        } else {
            left_out.push(placed);
        }
    }
    Fitted { budget, used, included, left_out }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotAnObject;

impl std::fmt::Display for NotAnObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a manifest body must be a JSON object")
    }
}

impl std::error::Error for NotAnObject {}

/// Writes the compiled part into a manifest body and marks it version 3. The rest of the body is not touched, so the
/// authoritative entries a reader validates stay as they were. `unavailable` are linked items the platform could not
/// hand over; they are listed, not dropped.
pub fn apply(mut body: Value, fitted: &Fitted, unavailable: &[crate::context_select::Unavailable], embedding_model: &str) -> Result<Value, NotAnObject> {
    let object = body.as_object_mut().ok_or(NotAnObject)?;
    object.insert("schema_version".to_owned(), json!(SCHEMA_VERSION));
    object.insert(
        "budget".to_owned(),
        json!({ "tokens": fitted.budget, "used": fitted.used, "estimate": { "is_estimate": true, "method": ESTIMATE_METHOD } }),
    );
    object.insert("items".to_owned(), Value::Array(fitted.included.iter().map(item_json).collect()));
    object.insert("left_out".to_owned(), Value::Array(fitted.left_out.iter().map(left_out_json).collect()));
    object.insert("unavailable".to_owned(), Value::Array(unavailable.iter().map(|gone| json!({ "key": gone.key, "reason": gone.reason })).collect()));
    object.insert("index".to_owned(), json!({ "embedding_model": embedding_model, "basis": "the version of each item's source" }));
    Ok(body)
}

fn item_json(placed: &Placed) -> Value {
    let item = &placed.item;
    let mut value = json!({
        "key": item.key,
        "kind": item.kind.as_str(),
        "lane": placed.lane.as_str(),
        "reason": item.reason,
        "source": { "repository_id": item.source.repository_id, "version": item.source.version, "locator": item.source.locator },
        "digest": item.digest,
        "tokens": placed.tokens,
    });
    // `digest` and `tokens` are of the text shown; a cut item also says how big the whole was.
    if let (Some(full_tokens), Some(object)) = (item.full_tokens, value.as_object_mut()) {
        object.insert("truncated".to_owned(), json!(true));
        object.insert("full_tokens".to_owned(), json!(full_tokens));
    }
    value
}

fn left_out_json(placed: &Placed) -> Value {
    json!({ "key": placed.item.key, "kind": placed.item.kind.as_str(), "lane": placed.lane.as_str(), "reason": placed.item.reason, "tokens": placed.tokens, "cause": "budget" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_select::{ItemKind, ItemSource, Unavailable};
    use crate::AgentGateway;
    use common::RepoId;
    use uuid::Uuid;

    fn candidate(lane: Lane, key: &str, chars: usize) -> Candidate {
        let content = "x".repeat(chars);
        Candidate {
            lane,
            item: SelectedItem {
                kind: ItemKind::ScopeFile,
                key: key.to_owned(),
                reason: format!("because of {key}"),
                source: ItemSource { repository_id: Uuid::nil(), version: Some("0123456789abcdef0123456789abcdef01234567".to_owned()), locator: key.to_owned() },
                digest: format!("digest-{key}"),
                content,
                full_tokens: None,
            },
        }
    }

    #[test]
    fn a_cut_item_is_marked_in_the_manifest_with_its_full_size_and_a_whole_one_is_not() {
        let mut cut = candidate(Lane::Deterministic, "scope_file:cut", 400);
        cut.item.full_tokens = Some(4_000);
        let whole = candidate(Lane::Deterministic, "scope_file:whole", 400);
        let fitted = fit(vec![cut, whole], 10_000);
        let manifest = apply(json!({}), &fitted, &[], "model").unwrap();
        let items = manifest["items"].as_array().unwrap();
        assert_eq!((items[0]["truncated"].clone(), items[0]["full_tokens"].clone(), items[0]["tokens"].clone()), (json!(true), json!(4_000), json!(100)), "{manifest}");
        assert!(items[1].get("truncated").is_none() && items[1].get("full_tokens").is_none(), "{manifest}");
    }

    fn keys(placed: &[Placed]) -> Vec<&str> {
        placed.iter().map(|placed| placed.item.key.as_str()).collect()
    }

    #[test]
    fn the_estimate_counts_characters_in_fours_and_rounds_up() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
        // Four Cyrillic letters are eight bytes and one token.
        assert_eq!(estimate_tokens("абвг"), 1);
    }

    #[test]
    fn the_sum_of_the_estimates_never_exceeds_the_budget_and_nothing_is_lost() {
        let make = || vec![candidate(Lane::Deterministic, "a", 40), candidate(Lane::Deterministic, "b", 400), candidate(Lane::Deterministic, "c", 120), candidate(Lane::Retrieved, "d", 80), candidate(Lane::Retrieved, "e", 4)];
        for budget in [0, 1, 9, 10, 40, 49, 50, 139, 1000] {
            let fitted = fit(make(), budget);
            let sum: u64 = fitted.included.iter().map(|placed| placed.tokens).sum();
            assert!(sum <= budget, "budget {budget}: {sum} tokens in the pack");
            assert_eq!(sum, fitted.used, "budget {budget}: `used` is the sum");
            let mut all: Vec<&str> = keys(&fitted.included).into_iter().chain(keys(&fitted.left_out)).collect();
            all.sort_unstable();
            assert_eq!(all, ["a", "b", "c", "d", "e"], "budget {budget}: every candidate is either in the pack or named as left out");
        }
    }

    #[test]
    fn an_item_that_does_not_fit_is_named_with_its_estimate_and_the_ones_after_it_are_still_tried() {
        // 10 tokens, 100 tokens, 5 tokens, budget 20: the big one is out, the small one after it is in.
        let fitted = fit(vec![candidate(Lane::Deterministic, "small", 40), candidate(Lane::Deterministic, "big", 400), candidate(Lane::Deterministic, "tail", 20)], 20);
        assert_eq!(keys(&fitted.included), ["small", "tail"]);
        assert_eq!(keys(&fitted.left_out), ["big"]);
        assert_eq!(fitted.left_out[0].tokens, 100);
    }

    #[test]
    fn a_pack_that_fills_the_budget_exactly_is_taken_whole() {
        let two = || vec![candidate(Lane::Deterministic, "a", 40), candidate(Lane::Deterministic, "b", 40)];
        let exact = fit(two(), 20);
        assert_eq!((keys(&exact.included), exact.used, exact.left_out.len()), (vec!["a", "b"], 20, 0));
        let short = fit(two(), 19);
        assert_eq!((keys(&short.included), keys(&short.left_out)), (vec!["a"], vec!["b"]));
    }

    #[test]
    fn a_search_hit_never_takes_the_place_of_a_linked_item() {
        // The hit comes first in the input and would fit alone; the linked item then would not.
        let fitted = fit(vec![candidate(Lane::Retrieved, "hit", 60), candidate(Lane::Deterministic, "linked", 60)], 20);
        assert_eq!(keys(&fitted.included), ["linked"]);
        assert_eq!(keys(&fitted.left_out), ["hit"]);
    }

    fn v2_body(repo_id: RepoId, sha: &str) -> Value {
        json!({
            "schema_version": 2,
            "repository": { "id": repo_id.as_uuid(), "source_sha": sha },
            "authoritative": { "repositories": [{
                "repository": { "id": repo_id.as_uuid(), "source_sha": sha, "source_ref": "refs/heads/main" },
                "specification": { "identity": format!("specification:{repo_id}:{sha}"), "source": { "repository_id": repo_id.as_uuid(), "source_sha": sha } }
            }] }
        })
    }

    #[test]
    fn a_version_3_manifest_names_reason_source_digest_estimate_and_lane_of_every_item() {
        let fitted = fit(vec![candidate(Lane::Deterministic, "a", 40), candidate(Lane::Retrieved, "b", 40), candidate(Lane::Deterministic, "c", 4000)], 25);
        let gone = [Unavailable { key: "scope_file:src/x.rs".to_owned(), reason: "absent".to_owned() }];
        let manifest = apply(json!({}), &fitted, &gone, "model-x").unwrap();
        assert_eq!(manifest["schema_version"], 3);
        assert_eq!(manifest["budget"], json!({ "tokens": 25, "used": 20, "estimate": { "is_estimate": true, "method": "chars/4" } }));
        assert_eq!(manifest["index"]["embedding_model"], "model-x");
        let items = manifest["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        for item in items {
            for field in ["key", "kind", "lane", "reason", "digest", "tokens"] {
                assert!(!item[field].is_null(), "{field} in {item}");
            }
            assert!(item["source"]["version"].is_string() && item["source"]["locator"].is_string() && item["source"]["repository_id"].is_string(), "source in {item}");
            assert!(item.get("content").is_none(), "the manifest holds no content: {item}");
        }
        assert_eq!(items[0]["lane"], "deterministic");
        assert_eq!(items[1]["lane"], "retrieved");
        let left_out = manifest["left_out"].as_array().unwrap();
        assert_eq!(left_out.len(), 1);
        assert_eq!((left_out[0]["key"].as_str(), left_out[0]["tokens"].as_u64(), left_out[0]["cause"].as_str()), (Some("c"), Some(1000), Some("budget")));
        assert_eq!(manifest["unavailable"][0]["key"], "scope_file:src/x.rs");
    }

    #[test]
    fn manifests_of_versions_1_2_and_3_all_pass_the_reader_check_and_a_version_3_keeps_the_authoritative_part() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let v1 = json!({
            "schema_version": 1,
            "repository": { "id": repo_id.as_uuid(), "source_sha": sha },
            "authoritative": { "specification": { "identity": "specification:x", "source": { "repository_id": repo_id.as_uuid(), "source_sha": sha } } }
        });
        let v2 = v2_body(repo_id, sha);
        let fitted = fit(vec![candidate(Lane::Deterministic, "a", 40)], 100);
        let v3 = apply(v2.clone(), &fitted, &[], "model-x").unwrap();
        for (name, manifest) in [("v1", &v1), ("v2", &v2), ("v3", &v3)] {
            assert!(AgentGateway::validate_authoritative_entries(manifest, repo_id, sha).is_ok(), "{name} is readable as it is");
        }
        assert_eq!(v3["authoritative"], v2["authoritative"], "the authoritative entries are not touched");
        assert_eq!(v3["repository"], v2["repository"]);
        // The compiled part is in the hash: a smaller budget is a different pack.
        let smaller = apply(v2.clone(), &fit(vec![candidate(Lane::Deterministic, "a", 40)], 5), &[], "model-x").unwrap();
        assert_ne!(AgentGateway::context_manifest_hash(&v3).unwrap(), AgentGateway::context_manifest_hash(&smaller).unwrap());
        assert_eq!(AgentGateway::context_manifest_hash(&v3).unwrap(), AgentGateway::context_manifest_hash(&apply(v2, &fit(vec![candidate(Lane::Deterministic, "a", 40)], 100), &[], "model-x").unwrap()).unwrap(), "the same input is the same hash");
    }

    #[test]
    fn a_body_that_is_not_an_object_is_refused() {
        assert_eq!(apply(json!([1]), &fit(vec![], 10), &[], "m"), Err(NotAnObject));
    }
}
