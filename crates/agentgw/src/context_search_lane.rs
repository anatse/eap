//! context-fabric REQ-CFB-001 and REQ-CFB-004: the search lane of the context compiler.
//!
//! Turns what `KnowledgeStore` answered into candidates of the `retrieved` lane, and puts both lanes under one budget.
//! The store has already dropped every repository the caller cannot read, inside its query, so nothing here can name
//! one; this module only ever sees the answer. A hit is evidence, never a requirement: it is tried after every item
//! chosen by a link (`context_manifest::fit` orders the lanes) and an item the links already chose is not added twice.
//! A file or a commit hit carries no text; the caller passes what it has read, and a hit without text is named in
//! `unavailable` instead of being dropped.

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use crate::context_manifest::{fit, Candidate, Fitted, Lane};
use crate::context_select::{digest, ItemKind, ItemSource, Selection, SelectedItem, Unavailable};
use crate::knowledge_store::{KnowledgeAnswer, KnowledgeHit};

/// How much of the query is written into the reason of a hit.
const QUERY_LABEL_CHARS: usize = 80;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchLane {
    /// Nearest first; equal distances in the order of their keys.
    pub candidates: Vec<Candidate>,
    /// Hits that have no text to show, named so that the pack does not hide them.
    pub unavailable: Vec<Unavailable>,
}

/// `contents` holds the text of the hits that have none of their own, by the key `hit_key` gives them.
pub fn search_lane(answer: &KnowledgeAnswer, query: &str, contents: &HashMap<String, String>, linked: &Selection) -> SearchLane {
    let linked_places: HashSet<(Uuid, &str)> = linked.items.iter().map(|item| (item.source.repository_id, item.source.locator.as_str())).collect();
    let label: String = query.chars().take(QUERY_LABEL_CHARS).collect();
    let mut lane = SearchLane::default();
    let mut seen = HashSet::new();
    for hit in &answer.hits {
        let Some(shape) = shape(hit) else { continue };
        if !seen.insert(shape.key.clone()) || linked_places.contains(&(shape.repository_id, shape.locator.as_str())) {
            continue;
        }
        let Some(content) = shape.text.clone().or_else(|| contents.get(&shape.key).cloned()) else {
            lane.unavailable.push(Unavailable { key: shape.key, reason: "the hit has no text and none was read".to_owned() });
            continue;
        };
        lane.candidates.push(Candidate {
            lane: Lane::Retrieved,
            item: SelectedItem {
                kind: shape.kind,
                reason: format!("search hit for \"{label}\" ({}, distance {:.4})", shape.kind.as_str(), hit.distance()),
                source: ItemSource { repository_id: shape.repository_id, version: shape.version, locator: shape.locator },
                digest: digest(&content),
                content,
                full_tokens: None,
                key: shape.key,
            },
        });
    }
    // Stable: the nearest first, then by key. The distance of a candidate is in its reason, so sort on the hits' own.
    let distances: HashMap<String, f64> = answer.hits.iter().filter_map(|hit| shape(hit).map(|shape| (shape.key, hit.distance()))).collect();
    lane.candidates.sort_by(|a, b| distances[&a.item.key].total_cmp(&distances[&b.item.key]).then_with(|| a.item.key.cmp(&b.item.key)));
    lane.unavailable.sort_by(|a, b| a.key.cmp(&b.key));
    lane
}

/// The key under which a hit with no text of its own takes its content from `contents`.
pub fn hit_key(hit: &KnowledgeHit) -> String {
    shape(hit).map(|shape| shape.key).unwrap_or_default()
}

struct Shape {
    kind: ItemKind,
    key: String,
    repository_id: Uuid,
    version: Option<String>,
    locator: String,
    text: Option<String>,
}

fn shape(hit: &KnowledgeHit) -> Option<Shape> {
    let repository_id = hit.repo_id().as_uuid();
    Some(match hit {
        KnowledgeHit::Commit(hit) => Shape { kind: ItemKind::Commit, key: format!("commit:{repository_id}:{}", hit.sha), repository_id, version: Some(hit.sha.clone()), locator: format!("commit:{}", hit.sha), text: None },
        KnowledgeHit::File(hit) => Shape { kind: ItemKind::File, key: format!("file:{repository_id}:{}", hit.path), repository_id, version: Some(hit.blob_oid.clone()), locator: hit.path.clone(), text: None },
        KnowledgeHit::Code(hit) => Shape {
            kind: ItemKind::Code,
            key: format!("code:{repository_id}:{}:{}-{}", hit.path, hit.start_line, hit.end_line),
            repository_id,
            version: Some(hit.blob_oid.clone()),
            locator: format!("{}#L{}-L{}", hit.path, hit.start_line, hit.end_line),
            text: Some(hit.preview.clone()),
        },
        KnowledgeHit::MergeRequest(hit) => Shape {
            kind: ItemKind::MergeRequest,
            key: format!("merge_request:{}", hit.mr_id),
            repository_id,
            version: hit.source_sha.clone(),
            locator: format!("merge_request:{}", hit.mr_id),
            text: Some(format!("{}\n\n{}", hit.title, hit.description)),
        },
        KnowledgeHit::Specification(hit) => Shape {
            kind: ItemKind::Specification,
            key: format!("specification:{}", hit.requirement_id),
            repository_id,
            version: Some(hit.source_sha.clone()),
            locator: format!("{}/{}", hit.capability_key, hit.requirement_key),
            text: Some(format!("{}\n\n{}", hit.name, hit.text)),
        },
        KnowledgeHit::Architecture(hit) => Shape {
            kind: ItemKind::Architecture,
            key: format!("architecture:{}", hit.element_id),
            repository_id,
            version: Some(hit.source_sha.clone()),
            locator: hit.stable_id.clone().unwrap_or_else(|| hit.name.clone()),
            text: Some(format!("{} ({})", hit.name, hit.kind)),
        },
        KnowledgeHit::Decision(hit) => Shape {
            kind: ItemKind::Decision,
            key: format!("decision:{}", hit.decision_id),
            repository_id,
            version: hit.commit_sha.clone(),
            locator: format!("decision:{}", hit.decision_id),
            text: Some(format!("{}\n\n{}", hit.title, hit.body)),
        },
    })
}

/// Both lanes under one budget: the items the links chose first, then the hits. Returns what `context_manifest::apply`
/// takes, the unavailable items of both lanes together.
pub fn compile(linked: &Selection, lane: SearchLane, budget: u64) -> (Fitted, Vec<Unavailable>) {
    let mut candidates: Vec<Candidate> = linked.items.iter().cloned().map(|item| Candidate { lane: Lane::Deterministic, item }).collect();
    candidates.extend(lane.candidates);
    let mut unavailable = linked.unavailable.clone();
    unavailable.extend(lane.unavailable);
    (fit(candidates, budget), unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_select::{ItemKind, Selection};
    use common::RepoId;
    use intelligence::{SemanticCodeHit, SemanticDecisionRecordHit, SemanticFileHit, SemanticHit, SemanticMergeRequestHit};

    fn repo() -> RepoId {
        RepoId::new(Uuid::from_u128(7))
    }

    fn file_hit(path: &str, distance: f64) -> KnowledgeHit {
        KnowledgeHit::File(SemanticFileHit { repo_id: repo(), path: path.to_owned(), blob_oid: "b".repeat(40), distance })
    }

    fn code_hit(path: &str, from: i32, preview: &str, distance: f64) -> KnowledgeHit {
        KnowledgeHit::Code(SemanticCodeHit { repo_id: repo(), path: path.to_owned(), blob_oid: "c".repeat(40), start_line: from, end_line: from + 9, preview: preview.to_owned(), is_test: false, distance })
    }

    fn linked_item(path: &str, chars: usize) -> SelectedItem {
        let content = "y".repeat(chars);
        SelectedItem {
            kind: ItemKind::ScopeFile,
            key: format!("scope_file:{path}"),
            reason: "file named by the task (source)".to_owned(),
            source: ItemSource { repository_id: repo().as_uuid(), version: Some("a".repeat(40)), locator: path.to_owned() },
            digest: digest(&content),
            content,
            full_tokens: None,
        }
    }

    fn answer(hits: Vec<KnowledgeHit>) -> KnowledgeAnswer {
        KnowledgeAnswer { hits }
    }

    fn keys(candidates: &[Candidate]) -> Vec<&str> {
        candidates.iter().map(|candidate| candidate.item.key.as_str()).collect()
    }

    #[test]
    fn every_kind_of_hit_becomes_an_item_with_the_query_and_the_distance_as_its_reason() {
        let hits = vec![
            code_hit("src/a.rs", 1, "fn a() {}", 0.1),
            KnowledgeHit::MergeRequest(SemanticMergeRequestHit { repo_id: repo(), mr_id: Uuid::from_u128(1), title: "T".into(), description: "D".into(), source_sha: Some("d".repeat(40)), distance: 0.2 }),
            KnowledgeHit::Decision(SemanticDecisionRecordHit {
                repo_id: repo(),
                decision_id: Uuid::from_u128(2),
                title: "why".into(),
                body: "because".into(),
                commit_sha: None,
                mr_id: None,
                author_kind: "human".into(),
                created_at: chrono::Utc::now(),
                distance: 0.3,
            }),
        ];
        let lane = search_lane(&answer(hits), "how are budgets fitted", &HashMap::new(), &Selection::default());
        assert_eq!(lane.candidates.len(), 3);
        assert!(lane.unavailable.is_empty());
        for candidate in &lane.candidates {
            assert_eq!(candidate.lane, Lane::Retrieved);
            assert!(candidate.item.reason.contains("how are budgets fitted") && candidate.item.reason.contains("distance 0."), "{}", candidate.item.reason);
            assert_eq!(candidate.item.digest, digest(&candidate.item.content), "the digest is of the content");
        }
        assert_eq!(lane.candidates[0].item.kind, ItemKind::Code);
        assert_eq!(lane.candidates[0].item.source.locator, "src/a.rs#L1-L10");
        assert_eq!(lane.candidates[1].item.content, "T\n\nD");
    }

    #[test]
    fn hits_come_nearest_first_and_equal_distances_by_key() {
        let hits = vec![code_hit("src/z.rs", 1, "z", 0.5), code_hit("src/a.rs", 1, "a", 0.5), code_hit("src/m.rs", 1, "m", 0.1)];
        let lane = search_lane(&answer(hits.clone()), "q", &HashMap::new(), &Selection::default());
        let order = keys(&lane.candidates).iter().map(|key| key.to_string()).collect::<Vec<_>>();
        assert!(order[0].contains("src/m.rs") && order[1].contains("src/a.rs") && order[2].contains("src/z.rs"), "{order:?}");
        let mut reversed = hits;
        reversed.reverse();
        let again = search_lane(&answer(reversed), "q", &HashMap::new(), &Selection::default());
        assert_eq!(lane, again, "the order of the answer does not matter");
    }

    #[test]
    fn a_hit_without_text_takes_what_the_caller_read_or_is_named_unavailable() {
        let hits = vec![file_hit("src/read.rs", 0.1), file_hit("src/unread.rs", 0.2), KnowledgeHit::Commit(SemanticHit { repo_id: repo(), sha: "e".repeat(40), distance: 0.3 })];
        let read_key = hit_key(&hits[0]);
        let contents = HashMap::from([(read_key.clone(), "file text".to_owned())]);
        let lane = search_lane(&answer(hits), "q", &contents, &Selection::default());
        assert_eq!(keys(&lane.candidates), [read_key.as_str()]);
        assert_eq!(lane.candidates[0].item.content, "file text");
        assert_eq!(lane.unavailable.len(), 2, "the unread file and the commit are named, not dropped");
        assert!(lane.unavailable.iter().all(|gone| !gone.reason.is_empty()));
    }

    #[test]
    fn a_hit_on_a_file_the_links_already_chose_is_not_added_twice() {
        let linked = Selection { items: vec![linked_item("src/a.rs", 40)], unavailable: vec![] };
        let hits = vec![file_hit("src/a.rs", 0.0), code_hit("src/a.rs", 1, "window", 0.1), file_hit("src/b.rs", 0.2)];
        let contents = HashMap::from([(hit_key(&hits[0]), "x".to_owned()), (hit_key(&hits[2]), "y".to_owned())]);
        let lane = search_lane(&answer(hits), "q", &contents, &linked);
        assert_eq!(lane.candidates.len(), 2, "the file hit is the linked file; the code window of it is a different place and stays: {:?}", keys(&lane.candidates));
        assert!(!keys(&lane.candidates).contains(&"file:00000000-0000-0000-0000-000000000007:src/a.rs"));
    }

    #[test]
    fn a_hit_repeated_in_the_answer_is_one_item() {
        let lane = search_lane(&answer(vec![code_hit("src/a.rs", 1, "w", 0.1), code_hit("src/a.rs", 1, "w", 0.1)]), "q", &HashMap::new(), &Selection::default());
        assert_eq!(lane.candidates.len(), 1);
    }

    /// REQ-CFB-001: the search lane never takes the place of an item chosen by a link, and what it loses is named.
    #[test]
    fn when_the_budget_is_short_the_links_stay_and_the_hits_are_named_as_left_out() {
        // Two linked files of 100 tokens each and one hit of 10.
        let linked = Selection { items: vec![linked_item("src/one.rs", 400), linked_item("src/two.rs", 400)], unavailable: vec![Unavailable { key: "scope_file:gone.rs".into(), reason: "absent".into() }] };
        let run = |budget: u64| {
            let lane = search_lane(&answer(vec![code_hit("src/hit.rs", 1, &"h".repeat(40), 0.0), file_hit("src/nofile.rs", 0.1)]), "q", &HashMap::new(), &linked);
            compile(&linked, lane, budget)
        };
        let lanes = |placed: &[crate::context_manifest::Placed]| placed.iter().map(|placed| placed.lane).collect::<Vec<_>>();
        let (all, unavailable) = run(210);
        assert_eq!(lanes(&all.included), [Lane::Deterministic, Lane::Deterministic, Lane::Retrieved]);
        assert!(all.left_out.is_empty());
        assert_eq!(unavailable.len(), 2, "the linked item that is gone and the hit with no text are both listed");

        // 200 tokens: both links, then no room for the hit. The hit is the one named as left out.
        let (links_only, _) = run(200);
        assert_eq!(lanes(&links_only.included), [Lane::Deterministic, Lane::Deterministic]);
        assert_eq!(lanes(&links_only.left_out), [Lane::Retrieved]);
        assert_eq!(links_only.left_out[0].tokens, 10);

        // 150 tokens: the second link does not fit, and the hit that comes after the links may use what is left.
        let (short, _) = run(150);
        assert_eq!(short.included.iter().map(|placed| placed.item.key.as_str()).collect::<Vec<_>>(), ["scope_file:src/one.rs", "code:00000000-0000-0000-0000-000000000007:src/hit.rs:1-10"]);
        assert_eq!(short.left_out.iter().map(|placed| placed.item.key.as_str()).collect::<Vec<_>>(), ["scope_file:src/two.rs"]);
    }
}
