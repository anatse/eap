//! The order in which the merge requests of a set merge (`multi-repo-orchestration` 2.1, REQ-MRO-003).
//!
//! A task of one repository that depends on a task of another repository makes the first repository merge after the second. Repositories
//! with no edge between them keep the order of `repository_change.position`. The function is pure: the caller hands it the repositories in
//! position order and the edges, and nothing is stored.

use std::collections::{HashMap, HashSet};

use common::{Error, Result};
use uuid::Uuid;

use crate::store::SpecStore;

/// `dependent` has a task that depends on a task of `prerequisite`, so `prerequisite` merges first.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct MergeEdge {
    pub dependent: Uuid,
    pub prerequisite: Uuid,
}

/// The repositories in merge order. `by_position` lists every repository of the set once, in `repository_change.position` order.
/// Edges that touch a repository outside the set, and edges inside one repository, are ignored. `None` when the edges form a cycle: the
/// adoption refuses a cycle between tasks, so a cycle here means the stored edges changed after adoption.
pub fn merge_order(by_position: &[Uuid], edges: &[MergeEdge]) -> Option<Vec<Uuid>> {
    let place: HashMap<Uuid, usize> = by_position.iter().enumerate().map(|(index, repo)| (*repo, index)).collect();
    let mut waiting_for: HashMap<Uuid, HashSet<Uuid>> = by_position.iter().map(|repo| (*repo, HashSet::new())).collect();
    for edge in edges {
        if edge.dependent != edge.prerequisite && place.contains_key(&edge.dependent) && place.contains_key(&edge.prerequisite) {
            waiting_for.entry(edge.dependent).or_default().insert(edge.prerequisite);
        }
    }
    let mut order = Vec::with_capacity(by_position.len());
    let mut merged: HashSet<Uuid> = HashSet::new();
    while order.len() < by_position.len() {
        let next = by_position.iter().find(|repo| !merged.contains(*repo) && waiting_for[*repo].iter().all(|prerequisite| merged.contains(prerequisite)))?;
        merged.insert(*next);
        order.push(*next);
    }
    Some(order)
}

/// The repositories that must merge before `repo` and have not: every earlier one in `order` that `repo` waits for, directly or through
/// another repository. Empty when `repo` may merge now.
pub fn merge_first(repo: Uuid, edges: &[MergeEdge], order: &[Uuid], merged: &HashSet<Uuid>) -> Vec<Uuid> {
    let mut needed: HashSet<Uuid> = HashSet::new();
    let mut frontier = vec![repo];
    while let Some(current) = frontier.pop() {
        for edge in edges.iter().filter(|edge| edge.dependent == current && edge.prerequisite != current) {
            if needed.insert(edge.prerequisite) {
                frontier.push(edge.prerequisite);
            }
        }
    }
    order.iter().filter(|candidate| needed.contains(*candidate) && !merged.contains(*candidate)).copied().collect()
}

impl SpecStore {
    /// The edges between the repositories of a change: a task of `dependent` is blocked by a task of `prerequisite`, both under repository changes of the same change.
    pub async fn merge_edges(&self, spec_change_id: Uuid) -> Result<Vec<MergeEdge>> {
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT DISTINCT blocked_rc.repo_id, blocking_rc.repo_id \
             FROM agent_task_dependency d \
             JOIN agent_task blocked ON blocked.id = d.blocked_task_id \
             JOIN repository_change blocked_rc ON blocked_rc.id = blocked.repository_change_id \
             JOIN agent_task blocking ON blocking.id = d.blocking_task_id \
             JOIN repository_change blocking_rc ON blocking_rc.id = blocking.repository_change_id \
             WHERE blocked_rc.spec_change_id = $1 AND blocking_rc.spec_change_id = $1 AND blocked_rc.repo_id <> blocking_rc.repo_id",
        )
        .bind(spec_change_id)
        .fetch_all(self.pool())
        .await
        .map_err(|e| Error::Other(format!("failed to read the dependencies between repositories: {e}")))?;
        Ok(rows.into_iter().map(|(dependent, prerequisite)| MergeEdge { dependent, prerequisite }).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repos(count: usize) -> Vec<Uuid> {
        (0..count).map(|_| Uuid::new_v4()).collect()
    }

    fn edge(dependent: Uuid, prerequisite: Uuid) -> MergeEdge {
        MergeEdge { dependent, prerequisite }
    }

    #[test]
    fn without_edges_the_order_is_the_position() {
        let r = repos(3);
        assert_eq!(merge_order(&r, &[]), Some(r));
    }

    #[test]
    fn a_dependent_repository_merges_after_the_one_it_depends_on() {
        let r = repos(2);
        // The frontend (position 0) has a task that depends on a task of the backend (position 1).
        assert_eq!(merge_order(&r, &[edge(r[0], r[1])]), Some(vec![r[1], r[0]]));
    }

    #[test]
    fn the_edge_decides_in_the_direction_it_points() {
        let r = repos(2);
        assert_eq!(merge_order(&r, &[edge(r[1], r[0])]), Some(vec![r[0], r[1]]));
    }

    #[test]
    fn three_repositories_in_a_chain_merge_from_the_bottom_up() {
        let r = repos(3);
        let edges = [edge(r[0], r[1]), edge(r[1], r[2])];
        assert_eq!(merge_order(&r, &edges), Some(vec![r[2], r[1], r[0]]));
    }

    #[test]
    fn repositories_without_an_edge_keep_their_position_around_an_edge() {
        let r = repos(3);
        // r0 waits for r2; r1 is free and sits between them by position, so it merges first.
        assert_eq!(merge_order(&r, &[edge(r[0], r[2])]), Some(vec![r[1], r[2], r[0]]));
    }

    #[test]
    fn edges_outside_the_set_and_inside_one_repository_are_ignored() {
        let r = repos(2);
        let edges = [edge(r[0], Uuid::new_v4()), edge(r[1], r[1])];
        assert_eq!(merge_order(&r, &edges), Some(r));
    }

    #[test]
    fn a_cycle_has_no_order() {
        let r = repos(2);
        assert_eq!(merge_order(&r, &[edge(r[0], r[1]), edge(r[1], r[0])]), None);
    }

    #[test]
    fn merge_first_names_the_repositories_that_wait_to_merge() {
        let r = repos(3);
        let edges = [edge(r[0], r[1]), edge(r[1], r[2])];
        let order = merge_order(&r, &edges).unwrap();
        assert_eq!(merge_first(r[0], &edges, &order, &HashSet::new()), vec![r[2], r[1]]);
        assert_eq!(merge_first(r[0], &edges, &order, &HashSet::from([r[2]])), vec![r[1]]);
        assert!(merge_first(r[0], &edges, &order, &HashSet::from([r[1], r[2]])).is_empty());
        assert!(merge_first(r[2], &edges, &order, &HashSet::new()).is_empty());
    }

    #[test]
    fn merge_first_ignores_a_repository_that_only_comes_earlier_by_position() {
        let r = repos(2);
        assert!(merge_first(r[1], &[], &r, &HashSet::new()).is_empty());
    }
}
