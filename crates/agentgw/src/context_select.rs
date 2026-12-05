//! context-fabric REQ-CFB-001: the deterministic layer of the context compiler.
//!
//! A pure function from what the platform already knows about a task (the task
//! itself, the files its requirements name, the tasks it waits for, the text of
//! its approved change) to the ordered list of items a pack starts from. It has
//! no retrieval input on purpose: an item here is chosen by a link, never by a
//! search hit, and the same input in any order gives the same items in the same
//! order. Reading the data, the token budget and the search lane belong to the
//! callers (`build_multi_context_pack`, tasks 2.2 and 2.3).

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::context_manifest::estimate_tokens;

/// The lane every item of this layer carries in the manifest.
pub const LANE: &str = "deterministic";

/// The most characters of one scope file a pack shows (1250 estimated tokens, CF-D8): what the worker's render has always cut a file at.
pub const SCOPE_FILE_CAP_CHARS: usize = 5_000;

#[derive(Debug, Clone)]
pub struct TaskInput {
    pub id: Uuid,
    pub repository_id: Uuid,
    pub source_sha: String,
    pub title: String,
    pub description: String,
    /// The task belongs to an adopted change; `false` for an ad-hoc task, which nobody approved.
    pub has_change: bool,
}

/// A file the task names, as `edit_scope` reports it. `content` is `None` when
/// the file is absent or outside the caller's path scope.
#[derive(Debug, Clone)]
pub struct ScopeFileInput {
    pub repository_id: Uuid,
    pub source_sha: String,
    pub path: String,
    /// Where the path came from: `source`, `symbol:<name>` or `search:<name>`.
    pub via: String,
    pub content: Option<String>,
    pub unavailable_reason: Option<String>,
}

/// A task this one waits for, with what it produced.
#[derive(Debug, Clone)]
pub struct DependencyInput {
    pub task_id: Uuid,
    pub repository_id: Uuid,
    pub title: String,
    pub status: String,
    pub merge_commit: Option<String>,
}

/// One file of the approved change (`proposal.md`, `design.md`, a spec delta).
#[derive(Debug, Clone)]
pub struct ChangeFileInput {
    pub repository_id: Uuid,
    pub source_sha: String,
    pub path: String,
    pub content: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SelectionInput {
    pub task: TaskInput,
    pub edit_scope: Vec<ScopeFileInput>,
    pub dependencies: Vec<DependencyInput>,
    pub change_files: Vec<ChangeFileInput>,
    /// Why the platform has no text of the change for the task (no approved proposal commit, no snapshot, no access); `None` when it has.
    pub change_unavailable: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ItemKind {
    Task,
    ScopeFile,
    Dependency,
    ChangeFile,
    /// The complete set of mandatory evidence for one pinned merge request.
    ReviewContext,
    /// The kinds below come from the search lane (`context_search_lane`), one per index.
    Commit,
    File,
    Code,
    MergeRequest,
    Specification,
    Architecture,
    Decision,
    /// The code map of the pack (`context_code_map`): files that define the task's identifiers and a test to copy.
    CodeMap,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::ScopeFile => "scope_file",
            Self::Dependency => "dependency",
            Self::ChangeFile => "change_file",
            Self::ReviewContext => "review_context",
            Self::Commit => "commit",
            Self::File => "file",
            Self::Code => "code",
            Self::MergeRequest => "merge_request",
            Self::Specification => "specification",
            Self::Architecture => "architecture",
            Self::Decision => "decision",
            Self::CodeMap => "code_map",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemSource {
    pub repository_id: Uuid,
    /// The commit the content was read at; `None` for a link without one.
    pub version: Option<String>,
    /// A path, or `task:<id>`.
    pub locator: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedItem {
    pub kind: ItemKind,
    /// Unique within a selection: `<kind>:<locator>`.
    pub key: String,
    /// The link that put the item in the pack.
    pub reason: String,
    pub source: ItemSource,
    /// SHA-256 of `content`, lowercase hex.
    pub digest: String,
    pub content: String,
    /// Estimated tokens of the whole file when `content` is only its first part (CF-D8); `None` when `content` is whole.
    pub full_tokens: Option<u64>,
}

/// A linked item the platform could not hand over. Named, never dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable {
    pub key: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    pub items: Vec<SelectedItem>,
    pub unavailable: Vec<Unavailable>,
}

pub(crate) fn digest(content: &str) -> String {
    Sha256::digest(content.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `source` before the symbols the task names, those before text search: the
/// order `edit_scope` itself collects them in.
fn via_rank(via: &str) -> u8 {
    if via == "source" || via == "named_path" {
        0
    } else if via.starts_with("symbol:") {
        1
    } else {
        2
    }
}

fn change_file_rank(path: &str) -> u8 {
    if path.ends_with("/proposal.md") {
        0
    } else if path.ends_with("/design.md") {
        1
    } else {
        2
    }
}

pub fn select(input: &SelectionInput) -> Selection {
    let mut items = Vec::new();
    let mut unavailable = Vec::new();

    let task = &input.task;
    let task_text = format!("{}\n{}", task.title, task.description);
    items.push(SelectedItem {
        kind: ItemKind::Task,
        key: format!("task:{}", task.id),
        reason: if task.has_change { "the task this run is for" } else { "the task this run is for, and it has no change behind it" }.to_owned(),
        source: ItemSource { repository_id: task.repository_id, version: Some(task.source_sha.clone()), locator: format!("task:{}", task.id) },
        digest: digest(&task_text),
        content: task_text,
        full_tokens: None,
    });

    let mut scope: Vec<&ScopeFileInput> = input.edit_scope.iter().collect();
    scope.sort_by(|a, b| (via_rank(&a.via), &a.path, &a.repository_id).cmp(&(via_rank(&b.via), &b.path, &b.repository_id)));
    for file in scope {
        // The path of a file the token may not see is itself out of reach (REQ-CFB-004): the entry says that something is hidden, one for all.
        let hidden = file.content.is_none() && file.unavailable_reason.as_deref() == Some("path_scope");
        // A name the text search found in many files leads to no file and is listed by the name the task gave it (CF-D9).
        let crowded = file.content.is_none() && file.unavailable_reason.as_deref() == Some("ambiguous_symbol");
        let key = if hidden {
            "scope_file:(outside the path scope of the token)".to_owned()
        } else if crowded {
            format!("symbol:{}", file.via.strip_prefix("search:").unwrap_or(&file.via))
        } else {
            format!("scope_file:{}", file.path)
        };
        if items.iter().any(|item| item.key == key) || unavailable.iter().any(|gone: &Unavailable| gone.key == key) {
            continue;
        }
        match &file.content {
            Some(content) => {
                // A big file shows its beginning only, so that it does not take the budget of the files after it (CF-D8).
                let (shown, full_tokens) = match content.char_indices().nth(SCOPE_FILE_CAP_CHARS) {
                    Some((end, _)) => (&content[..end], Some(estimate_tokens(content))),
                    None => (content.as_str(), None),
                };
                items.push(SelectedItem {
                    kind: ItemKind::ScopeFile,
                    key,
                    reason: format!("file named by the task ({})", file.via),
                    source: ItemSource { repository_id: file.repository_id, version: Some(file.source_sha.clone()), locator: file.path.clone() },
                    digest: digest(shown),
                    content: shown.to_owned(),
                    full_tokens,
                });
            }
            None => unavailable.push(Unavailable { key, reason: file.unavailable_reason.clone().unwrap_or_else(|| "not_found".to_owned()) }),
        }
    }

    let mut dependencies: Vec<&DependencyInput> = input.dependencies.iter().collect();
    dependencies.sort_by(|a, b| (&a.title, a.task_id).cmp(&(&b.title, b.task_id)));
    for dependency in dependencies {
        let key = format!("dependency:task:{}", dependency.task_id);
        if items.iter().any(|item| item.key == key) {
            continue;
        }
        let content = match &dependency.merge_commit {
            Some(commit) => format!("{} [{}], merged as {commit}", dependency.title, dependency.status),
            None => format!("{} [{}]", dependency.title, dependency.status),
        };
        items.push(SelectedItem {
            kind: ItemKind::Dependency,
            key,
            reason: format!("task this one waits for ({})", dependency.status),
            source: ItemSource { repository_id: dependency.repository_id, version: dependency.merge_commit.clone(), locator: format!("task:{}", dependency.task_id) },
            digest: digest(&content),
            content,
            full_tokens: None,
        });
    }

    let mut change_files: Vec<&ChangeFileInput> = input.change_files.iter().collect();
    change_files.sort_by(|a, b| (change_file_rank(&a.path), &a.path, &a.repository_id).cmp(&(change_file_rank(&b.path), &b.path, &b.repository_id)));
    for file in change_files {
        let key = format!("change_file:{}", file.path);
        if items.iter().any(|item| item.key == key) || unavailable.iter().any(|gone| gone.key == key) {
            continue;
        }
        match &file.content {
            Some(content) => items.push(SelectedItem {
                kind: ItemKind::ChangeFile,
                key,
                reason: "text of the change this task belongs to".to_owned(),
                source: ItemSource { repository_id: file.repository_id, version: Some(file.source_sha.clone()), locator: file.path.clone() },
                digest: digest(content),
                content: content.clone(),
                full_tokens: None,
            }),
            None => unavailable.push(Unavailable { key, reason: "not_found".to_owned() }),
        }
    }

    if let Some(reason) = &input.change_unavailable {
        unavailable.push(Unavailable { key: "change_files".to_owned(), reason: reason.clone() });
    }

    unavailable.sort_by(|a, b| a.key.cmp(&b.key));
    Selection { items, unavailable }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn scope(path: &str, via: &str, content: Option<&str>) -> ScopeFileInput {
        ScopeFileInput { repository_id: id(1), source_sha: "a".repeat(40), path: path.to_owned(), via: via.to_owned(), content: content.map(str::to_owned), unavailable_reason: None }
    }

    fn dependency(n: u128, title: &str, merge_commit: Option<&str>) -> DependencyInput {
        DependencyInput { task_id: id(n), repository_id: id(1), title: title.to_owned(), status: "done".to_owned(), merge_commit: merge_commit.map(str::to_owned) }
    }

    fn change_file(path: &str, content: Option<&str>) -> ChangeFileInput {
        ChangeFileInput { repository_id: id(1), source_sha: "b".repeat(40), path: path.to_owned(), content: content.map(str::to_owned) }
    }

    fn input() -> SelectionInput {
        SelectionInput {
            task: TaskInput { id: id(100), repository_id: id(1), source_sha: "a".repeat(40), title: "Compile".to_owned(), description: "the layer".to_owned(), has_change: true },
            edit_scope: vec![
                scope("crates/z.rs", "search:Z", Some("z")),
                scope("crates/b.rs", "symbol:B", Some("b")),
                scope("crates/a.rs", "source", Some("a")),
                scope("crates/c.rs", "source", Some("c")),
                scope("crates/gone.rs", "source", None),
            ],
            dependencies: vec![dependency(3, "Third", None), dependency(1, "First", Some("c0ffee")), dependency(2, "Second", Some("beef"))],
            change_files: vec![
                change_file("openspec/changes/x/specs/x/spec.md", Some("spec")),
                change_file("openspec/changes/x/design.md", Some("design")),
                change_file("openspec/changes/x/proposal.md", Some("proposal")),
            ],
            change_unavailable: None,
        }
    }

    fn keys(selection: &Selection) -> Vec<&str> {
        selection.items.iter().map(|item| item.key.as_str()).collect()
    }

    /// REQ-CFB-002: the reviewer reads in the manifest that nobody approved an ad-hoc task; the task of a change keeps its reason.
    #[test]
    fn the_reason_of_the_task_item_says_when_no_change_stands_behind_the_task() {
        let reason = |input: &SelectionInput| select(input).items.iter().find(|item| item.kind == ItemKind::Task).unwrap().reason.clone();
        assert_eq!(reason(&input()), "the task this run is for");
        let mut ad_hoc = input();
        ad_hoc.task.has_change = false;
        assert_eq!(reason(&ad_hoc), "the task this run is for, and it has no change behind it");
    }

    /// context-fabric 4.6: a path the task names is as strong an origin as a cited requirement, and comes before the files found by a symbol or by a search.
    #[test]
    fn a_path_named_by_the_task_comes_before_the_files_found_by_a_name() {
        let mut selection_input = input();
        selection_input.edit_scope = vec![
            scope("crates/a.rs", "search:alpha", Some("a")),
            scope("crates/b.rs", "symbol:beta", Some("b")),
            scope("crates/z.rs", "named_path", Some("z")),
            scope("crates/y.rs", "source", Some("y")),
        ];
        let selection = select(&selection_input);
        let order: Vec<&str> = keys(&selection).into_iter().filter(|key| key.starts_with("scope_file:")).collect();
        assert_eq!(order, ["scope_file:crates/y.rs", "scope_file:crates/z.rs", "scope_file:crates/b.rs", "scope_file:crates/a.rs"]);
    }

    #[test]
    fn items_come_in_layers_and_each_layer_in_its_own_order() {
        let selection = select(&input());
        assert_eq!(
            keys(&selection),
            [
                "task:00000000-0000-0000-0000-000000000064",
                "scope_file:crates/a.rs",
                "scope_file:crates/c.rs",
                "scope_file:crates/b.rs",
                "scope_file:crates/z.rs",
                "dependency:task:00000000-0000-0000-0000-000000000001",
                "dependency:task:00000000-0000-0000-0000-000000000002",
                "dependency:task:00000000-0000-0000-0000-000000000003",
                "change_file:openspec/changes/x/proposal.md",
                "change_file:openspec/changes/x/design.md",
                "change_file:openspec/changes/x/specs/x/spec.md",
            ]
        );
    }

    #[test]
    fn the_same_input_in_any_order_gives_the_same_selection() {
        let expected = select(&input());
        let mut reversed = input();
        reversed.edit_scope.reverse();
        reversed.dependencies.reverse();
        reversed.change_files.reverse();
        assert_eq!(select(&reversed), expected, "reversed input");
        let mut rotated = input();
        rotated.edit_scope.rotate_left(2);
        rotated.dependencies.rotate_left(1);
        rotated.change_files.rotate_left(1);
        assert_eq!(select(&rotated), expected, "rotated input");
    }

    #[test]
    fn every_item_carries_reason_source_lane_and_the_digest_of_its_content() {
        let selection = select(&input());
        for item in &selection.items {
            assert!(!item.reason.is_empty(), "{} has no reason", item.key);
            assert!(!item.source.locator.is_empty(), "{} has no source", item.key);
        }
        let a = selection.items.iter().find(|item| item.key == "scope_file:crates/a.rs").unwrap();
        assert_eq!(a.reason, "file named by the task (source)");
        assert_eq!(a.source.version.as_deref(), Some("a".repeat(40).as_str()));
        // sha256("a"), computed outside this module.
        assert_eq!(a.digest, "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb");
        assert_eq!(LANE, "deterministic");
    }

    /// The name of a file outside the path scope of the caller's token is a leak (decision of 2026-10-24, REQ-CFB-004): the entry
    /// stays, so that the caller sees that part of the task's links is hidden, and it carries no path.
    #[test]
    fn a_file_outside_the_path_scope_of_the_token_is_listed_without_its_path() {
        let hidden = |path: &str, via: &str| ScopeFileInput { unavailable_reason: Some("path_scope".to_owned()), ..scope(path, via, None) };
        let mut selection_input = input();
        selection_input.edit_scope.extend([hidden("secret/outside.rs", "source"), hidden("secret/also.rs", "symbol:S")]);
        let selection = select(&selection_input);
        let shown = format!("{selection:?}");
        assert!(!shown.contains("secret/"), "a path outside the scope is in the selection: {shown}");
        let hidden_entries: Vec<&Unavailable> = selection.unavailable.iter().filter(|gone| gone.reason == "path_scope").collect();
        assert_eq!(hidden_entries.len(), 1, "the hidden files are one entry, which says that something is hidden: {:?}", selection.unavailable);
        // A file that is only not found is still named: its path is the task's own and was never out of the caller's reach.
        assert!(selection.unavailable.iter().any(|gone| gone.key == "scope_file:crates/gone.rs" && gone.reason == "not_found"));
    }

    /// context-fabric CF-D8: a big file is cut to the same limit the render had, so it does not push the other files out of the budget.
    #[test]
    fn a_big_scope_file_is_cut_to_the_cap_and_says_how_big_it_was() {
        let big = "x".repeat(16_000);
        let mut selection_input = input();
        selection_input.edit_scope = vec![scope("crates/big.rs", "source", Some(&big)), scope("crates/exact.rs", "source", Some(&"y".repeat(SCOPE_FILE_CAP_CHARS))), scope("crates/small.rs", "source", Some("small"))];
        let selection = select(&selection_input);
        let item = |key: &str| selection.items.iter().find(|item| item.key == key).unwrap_or_else(|| panic!("no {key}"));

        let cut = item("scope_file:crates/big.rs");
        assert_eq!(cut.content.chars().count(), SCOPE_FILE_CAP_CHARS);
        assert!(big.starts_with(&cut.content), "the shown text is the beginning of the file");
        assert_eq!(cut.full_tokens, Some(4_000), "the full size is the estimate of the whole file");
        assert_eq!(cut.digest, digest(&cut.content), "the digest is of the text shown, not of the file");
        // A file exactly at the cap and a small one are whole and not marked.
        assert_eq!((item("scope_file:crates/exact.rs").full_tokens, item("scope_file:crates/exact.rs").content.chars().count()), (None, SCOPE_FILE_CAP_CHARS));
        assert_eq!((item("scope_file:crates/small.rs").full_tokens, item("scope_file:crates/small.rs").content.as_str()), (None, "small"));
    }

    #[test]
    fn the_cap_counts_characters_not_bytes() {
        let selection_input = SelectionInput { edit_scope: vec![scope("crates/ru.rs", "source", Some(&"ж".repeat(SCOPE_FILE_CAP_CHARS + 1)))], ..input() };
        let selection = select(&selection_input);
        let cut = selection.items.iter().find(|item| item.key == "scope_file:crates/ru.rs").unwrap();
        assert_eq!(cut.content.chars().count(), SCOPE_FILE_CAP_CHARS);
        assert_eq!(cut.full_tokens, Some(1_251));
    }

    /// A name the text search found in many files has no path: it is listed once, by the name the task gave it (CF-D9).
    #[test]
    fn a_crowded_name_is_listed_by_its_name_and_is_not_a_file() {
        let crowded = |name: &str| ScopeFileInput { unavailable_reason: Some("ambiguous_symbol".to_owned()), ..scope("", &format!("search:{name}"), None) };
        let mut selection_input = input();
        selection_input.edit_scope.extend([crowded("crowded_name"), crowded("crowded_name"), crowded("other_name")]);
        let selection = select(&selection_input);
        let listed: Vec<&Unavailable> = selection.unavailable.iter().filter(|gone| gone.reason == "ambiguous_symbol").collect();
        assert_eq!(listed.iter().map(|gone| gone.key.as_str()).collect::<Vec<_>>(), ["symbol:crowded_name", "symbol:other_name"], "{:?}", selection.unavailable);
        assert!(!selection.items.iter().any(|item| item.key == "scope_file:"), "a name was taken for a file");
    }

    /// A change the platform cannot read gives no change files; the pack says so instead of being silent about it.
    #[test]
    fn a_change_without_text_is_named_in_the_unavailable_not_left_out_silently() {
        let selection_input = SelectionInput { change_files: Vec::new(), change_unavailable: Some("the change has neither an approved proposal commit nor a snapshot".to_owned()), ..input() };
        let selection = select(&selection_input);
        assert!(selection.unavailable.iter().any(|gone| gone.key == "change_files" && gone.reason.contains("neither an approved proposal commit nor a snapshot")), "{:?}", selection.unavailable);
        assert!(!select(&input()).unavailable.iter().any(|gone| gone.key == "change_files"), "a change with text is not reported as missing");
    }

    #[test]
    fn a_named_file_that_cannot_be_read_is_listed_not_dropped_and_not_an_item() {
        let selection = select(&input());
        assert!(!keys(&selection).contains(&"scope_file:crates/gone.rs"));
        assert_eq!(selection.unavailable, [Unavailable { key: "scope_file:crates/gone.rs".to_owned(), reason: "not_found".to_owned() }]);
    }

    #[test]
    fn a_path_named_twice_is_one_item_and_the_stronger_origin_wins() {
        let mut twice = input();
        twice.edit_scope.push(scope("crates/z.rs", "source", Some("z")));
        let selection = select(&twice);
        let z: Vec<_> = selection.items.iter().filter(|item| item.key == "scope_file:crates/z.rs").collect();
        assert_eq!(z.len(), 1);
        assert_eq!(z[0].reason, "file named by the task (source)");
    }

    #[test]
    fn a_dependency_records_the_commit_that_carries_its_result() {
        let selection = select(&input());
        let first = selection.items.iter().find(|item| item.key.ends_with("0001")).unwrap();
        assert_eq!(first.source.version.as_deref(), Some("c0ffee"));
        assert_eq!(first.content, "First [done], merged as c0ffee");
    }
}
