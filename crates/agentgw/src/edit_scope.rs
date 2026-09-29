//! agent-coding-iteration REQ-ACI-009: the edit scope of a coding attempt,
//! collected by the platform before any model call.
//!
//! This module is the deterministic half: which repository paths the task's
//! own requirements name. Reading the files and putting fragments into the
//! Context Pack is the caller's job (`build_multi_context_pack`).

/// Most paths one attempt's scope carries; a requirement citing more is a
/// sign the task is too large (REQ-ACI-012), not a reason to flood the pack.
pub const MAX_SCOPE_PATHS: usize = 8;

/// Paths named by `Источник: … file:<path>` lines of the requirements a task
/// cites. `task_text` is the checklist line (it names `REQ-…` ids);
/// `spec_texts` are the change's spec deltas. Only requirement blocks whose
/// `<!-- id: REQ-… -->` the task cites contribute, so a task is not given the
/// files of an unrelated requirement of the same change.
pub fn source_file_paths(task_text: &str, spec_texts: &[&str]) -> Vec<String> {
    let cited = requirement_ids(task_text);
    let mut paths: Vec<String> = Vec::new();
    for spec in spec_texts {
        for block in spec.split("### Requirement:").skip(1) {
            let Some(id) = requirement_ids(block.split("-->").next().unwrap_or("")).into_iter().next() else { continue };
            if !cited.contains(&id) {
                continue;
            }
            for line in block.lines() {
                let Some(sources) = line.trim().strip_prefix("Источник:").or_else(|| line.trim().strip_prefix("Source:")) else { continue };
                for path in sources.split(',').filter_map(|token| token.trim().strip_prefix("file:")).map(str::trim) {
                    if repository_relative(path) && !paths.iter().any(|known| known == path) {
                        paths.push(path.to_owned());
                    }
                }
            }
        }
    }
    paths.truncate(MAX_SCOPE_PATHS);
    paths
}

/// `REQ-<PREFIX>-<NNN>` tokens of `text`, in order of appearance.
fn requirement_ids(text: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for (at, _) in text.match_indices("REQ-") {
        let token: String = text[at..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        let mut parts = token.split('-');
        let well_formed = parts.next() == Some("REQ")
            && parts.next().is_some_and(|prefix| !prefix.is_empty())
            && parts.next().is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()));
        if well_formed && !ids.contains(&token) {
            ids.push(token);
        }
    }
    ids
}

/// A path the platform may read from the repository: relative, forward
/// slashes, no `..` -- a requirement's `Источник:` is data, not authority.
fn repository_relative(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('/') && !path.contains('\\') && path.split('/').all(|part| !part.is_empty() && part != "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "## ADDED Requirements\n\n\
### Requirement: Место правки\n<!-- id: REQ-X-009 -->\nПлатформа MUST найти место.\n\
Источник: message:1, file:crates/agentgw/src/lib.rs, file:apps/server/src/main.rs\n\n\
#### Scenario: s\n- **WHEN** a\n- **THEN** b\n\n\
### Requirement: Чужое\n<!-- id: REQ-X-010 -->\nMUST other.\nИсточник: file:other/unrelated.rs\n";

    #[test]
    fn only_requirements_the_task_cites_contribute_their_file_sources() {
        let paths = source_file_paths("Find the place (REQ-X-009; proof: p)", &[SPEC]);
        assert_eq!(paths, vec!["crates/agentgw/src/lib.rs", "apps/server/src/main.rs"]);
    }

    #[test]
    fn a_task_citing_no_requirement_gets_no_paths() {
        assert!(source_file_paths("No ids here", &[SPEC]).is_empty());
    }

    #[test]
    fn paths_leaving_the_repository_are_dropped_and_duplicates_collapse() {
        let spec = "### Requirement: R\n<!-- id: REQ-Y-001 -->\nMUST.\n\
Источник: file:../etc/passwd, file:/abs/path, file:a/b.rs, file:a/b.rs, file:a\\b.rs, file:\n";
        assert_eq!(source_file_paths("REQ-Y-001", &[spec]), vec!["a/b.rs"]);
    }

    #[test]
    fn the_scope_is_capped() {
        let files = (0..20).map(|n| format!("file:f{n}.rs")).collect::<Vec<_>>().join(", ");
        let spec = format!("### Requirement: R\n<!-- id: REQ-Z-001 -->\nMUST.\nИсточник: {files}\n");
        assert_eq!(source_file_paths("REQ-Z-001", &[&spec]).len(), MAX_SCOPE_PATHS);
    }
}
