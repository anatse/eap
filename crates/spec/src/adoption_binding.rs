//! Which `tasks.md` lines belong to one repository of a change (REQ-TRB-002…004).
//!
//! `AgentTaskRepository::adopt` creates the tasks it is told to create and nothing else; the decision of which lines
//! those are belongs here, because the reading of a line (`parse_task_line`) and the rules for a repository binding
//! (`resolve_task_repository_bindings`) live in this crate and `metadata` cannot depend on it. Every caller of `adopt`
//! asks this function first, so the REST route, the MCP tool and the proposal queue cannot disagree.

use crate::{declared_dependency_cycles, resolve_task_repository_bindings, SpecStore, TaskRepositoryBindingProblem, TaskRepositoryScope};
use common::{Error, Result};
use metadata::MetadataRepository;
use uuid::Uuid;

impl SpecStore {
    /// The ids of the `spec_change_task` rows whose lines belong to `repository_change_id`, in checklist order.
    ///
    /// The rules are the ones the proposal check applies, over the real scope of the change (every repository change it
    /// has): a line names its repository by path; a line without a binding goes to the only repository of a change with
    /// one; anything else is refused with the line and the reason (`Error::Conflict`). The refusal covers the whole
    /// change, not only the repository asked about, so a caller that adopts repository after repository sees it before
    /// the first task exists.
    pub async fn tasks_bound_to_repository_change(
        &self,
        metadata: &dyn MetadataRepository,
        system_id: Uuid,
        slug: &str,
        repository_change_id: Uuid,
    ) -> Result<Vec<Uuid>> {
        let change = self.get_change(system_id, slug).await?.ok_or_else(|| Error::NotFound(format!("spec change {slug:?}")))?;
        let mut scope = Vec::new();
        let mut target = None;
        for repository_change in self.list_repository_changes(system_id, slug).await? {
            let repository = metadata.get_repository(repository_change.repo_id).await?;
            if repository_change.id == repository_change_id {
                target = Some(repository_change.repo_id.as_uuid());
            }
            scope.push(TaskRepositoryScope { repository_id: repository_change.repo_id.as_uuid(), path: repository.path.as_str().to_owned() });
        }
        let target = target.ok_or_else(|| Error::NotFound(format!("repository change {repository_change_id} of spec change {slug:?}")))?;

        // The rows have no physical line; the position stands in for it so a refusal can name the task it is about.
        let mut tasks = change.tasks;
        for (index, task) in tasks.iter_mut().enumerate() {
            task.line_number = index + 1;
        }
        // A cycle in the declared dependencies cannot be adopted whichever repositories its lines belong to. It is refused here,
        // before the first task of the change exists, with the lines that form it (REQ-ENC-002).
        let cycles = declared_dependency_cycles(&tasks);
        if !cycles.is_empty() {
            let groups: Vec<String> = cycles.iter().map(|cycle| format!("lines {} depend, directly or through others, on each other", cycle.join(", "))).collect();
            return Err(Error::Conflict(format!("task dependency cycle: {}", groups.join("; "))));
        }
        match resolve_task_repository_bindings(&tasks, &scope) {
            Ok(bindings) => Ok(bindings.into_iter().filter(|binding| binding.repository_id == target).filter_map(|binding| tasks[binding.task_index].id).collect()),
            Err(problems) => Err(Error::Conflict(refusal(&tasks, &problems))),
        }
    }
}

fn refusal(tasks: &[crate::ChangeTask], problems: &[TaskRepositoryBindingProblem]) -> String {
    let lines: Vec<String> = problems
        .iter()
        .map(|problem| {
            let task = problem.line_number.checked_sub(1).and_then(|index| tasks.get(index));
            let name = task.and_then(|task| task.number.clone()).unwrap_or_else(|| format!("item {}", problem.line_number));
            format!("task {name}: {}", problem.detail)
        })
        .collect();
    format!("task repository binding refused: {}", lines.join("; "))
}
