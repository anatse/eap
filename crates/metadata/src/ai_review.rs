//! `managed-mr-ai-review` task 1.1 (REQ-CR-014): the repo-level AI review
//! rule, the durable per-`(repo, MR)` marker generation, and the run identity
//! `(repo_id, mr_id, head_sha, generation)`.
//!
//! The rule is one row per repository and disabled until someone configures
//! it ([`AiReviewRuleRepository::get_rule`] returning `None` is the default
//! state). Idempotency lives in the database, not in a process: the unique
//! key on [`AiReviewRun`] is what makes a re-delivered MR event a no-op after
//! a restart or a concurrent delivery, and the upsert in
//! [`AiReviewRuleRepository::observe_title`] is what makes the generation move
//! only on an absent→present marker transition.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

/// The maximum number of reviewer agents one rule may declare.
pub const MAX_REVIEWERS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiReviewProcessStage {
    pub profiles: Vec<Uuid>,
    pub mode: AiReviewSequenceMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AiReviewBlock {
    Stage {
        id: Uuid,
        reviewers: AiReviewProcessStage,
        supervisor_profile_id: Uuid,
    },
    Sequence {
        blocks: Vec<AiReviewBlock>,
    },
    Parallel {
        blocks: Vec<AiReviewBlock>,
    },
    Branch {
        cases: Vec<AiReviewBranchCase>,
        default: Box<AiReviewBlock>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiReviewBranchCase {
    pub condition: AiReviewCondition,
    pub block: AiReviewBlock,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AiReviewCondition {
    TaskType { value: String },
    ChangedPath { prefix: String },
    Requirement { id: String },
    Tag { value: String },
    StageOutcome { stage_id: Uuid, is: String },
    FindingCount { stage_id: Uuid, minimum: u32 },
    All { conditions: Vec<AiReviewCondition> },
    Any { conditions: Vec<AiReviewCondition> },
    Not { condition: Box<AiReviewCondition> },
}

#[derive(Debug)]
pub struct AiReviewConditionContext<'a> {
    pub task_type: Option<&'a str>,
    pub changed_paths: &'a [&'a str],
    pub requirements: &'a std::collections::BTreeSet<String>,
    pub tag: &'a str,
    pub tags: &'a [String],
    pub saved_branches: &'a std::collections::HashMap<Vec<i32>, i32>,
    pub outcomes: &'a std::collections::HashMap<Uuid, String>,
    pub finding_counts: &'a std::collections::HashMap<Uuid, u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewTreeSelection {
    pub stages: Vec<(Vec<i32>, Uuid, AiReviewProcessStage, Uuid)>,
    pub skipped_paths: Vec<Vec<i32>>,
    pub branch_selections: Vec<(Vec<i32>, Option<i32>)>,
    pub pending_branch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewExecutionFrontier {
    pub ready_paths: Vec<Vec<i32>>,
    pub complete: bool,
}

impl AiReviewCondition {
    fn is_ready(&self, context: &AiReviewConditionContext<'_>) -> bool {
        match self {
            Self::StageOutcome { stage_id, .. } => context.outcomes.contains_key(stage_id),
            Self::FindingCount { stage_id, .. } => context.finding_counts.contains_key(stage_id),
            Self::All { conditions } | Self::Any { conditions } => conditions
                .iter()
                .all(|condition| condition.is_ready(context)),
            Self::Not { condition } => condition.is_ready(context),
            Self::TaskType { .. } | Self::Tag { .. } | Self::ChangedPath { .. } | Self::Requirement { .. } => true,
        }
    }

    pub fn matches(&self, context: &AiReviewConditionContext<'_>) -> bool {
        match self {
            Self::TaskType { value } => context.task_type == Some(value.as_str()),
            Self::ChangedPath { prefix } => context.changed_paths.iter().any(|path| {
                *path == prefix || path.strip_prefix(prefix).is_some_and(|tail| tail.starts_with('/'))
            }),
            Self::Requirement { id } => context.requirements.contains(id),
            Self::Tag { value } => context.tag == value || context.tags.contains(value),
            Self::StageOutcome { stage_id, is } => context.outcomes.get(stage_id) == Some(is),
            Self::FindingCount { stage_id, minimum } => context
                .finding_counts
                .get(stage_id)
                .is_some_and(|count| count >= minimum),
            Self::All { conditions } => {
                !conditions.is_empty()
                    && conditions
                        .iter()
                        .all(|condition| condition.matches(context))
            }
            Self::Any { conditions } => conditions
                .iter()
                .any(|condition| condition.matches(context)),
            Self::Not { condition } => !condition.matches(context),
        }
    }
}

impl AiReviewBlock {
    pub fn execution_frontier(
        &self,
        selection: &AiReviewTreeSelection,
        statuses: &std::collections::HashMap<Vec<i32>, String>,
    ) -> AiReviewExecutionFrontier {
        fn visit(
            block: &AiReviewBlock,
            path: &mut Vec<i32>,
            selection: &AiReviewTreeSelection,
            statuses: &std::collections::HashMap<Vec<i32>, String>,
            ready: &mut Vec<Vec<i32>>,
        ) -> bool {
            match block {
                AiReviewBlock::Stage { .. } => {
                    match statuses.get(path).map(String::as_str) {
                        Some("done" | "skipped") => true,
                        Some("failed") => false,
                        _ => {
                            ready.push(path.clone());
                            false
                        }
                    }
                }
                AiReviewBlock::Sequence { blocks } => {
                    for (index, child) in blocks.iter().enumerate() {
                        path.push(index as i32);
                        let complete = visit(child, path, selection, statuses, ready);
                        path.pop();
                        if !complete {
                            return false;
                        }
                    }
                    true
                }
                AiReviewBlock::Parallel { blocks } => {
                    let mut complete = true;
                    for (index, child) in blocks.iter().enumerate() {
                        path.push(index as i32);
                        complete &= visit(child, path, selection, statuses, ready);
                        path.pop();
                    }
                    complete
                }
                AiReviewBlock::Branch { cases, default } => {
                    let Some((_, selected)) = selection
                        .branch_selections
                        .iter()
                        .find(|(branch_path, _)| branch_path == path)
                    else {
                        return false;
                    };
                    let (index, child) = match selected {
                        Some(index) => {
                            let Ok(index) = usize::try_from(*index) else {
                                return false;
                            };
                            let Some(case) = cases.get(index) else {
                                return false;
                            };
                            (index, &case.block)
                        }
                        None => (cases.len(), default.as_ref()),
                    };
                    path.push(index as i32);
                    let complete = visit(child, path, selection, statuses, ready);
                    path.pop();
                    complete
                }
            }
        }
        let mut ready_paths = Vec::new();
        let complete = visit(self, &mut Vec::new(), selection, statuses, &mut ready_paths);
        AiReviewExecutionFrontier {
            ready_paths,
            complete,
        }
    }

    pub fn block_paths(&self) -> Vec<Vec<i32>> {
        fn walk(block: &AiReviewBlock, path: &mut Vec<i32>, paths: &mut Vec<Vec<i32>>) {
            paths.push(path.clone());
            match block {
                AiReviewBlock::Stage { .. } => (),
                AiReviewBlock::Sequence { blocks } | AiReviewBlock::Parallel { blocks } => {
                    for (index, child) in blocks.iter().enumerate() {
                        path.push(index as i32);
                        walk(child, path, paths);
                        path.pop();
                    }
                }
                AiReviewBlock::Branch { cases, default } => {
                    for (index, case) in cases.iter().enumerate() {
                        path.push(index as i32);
                        walk(&case.block, path, paths);
                        path.pop();
                    }
                    path.push(cases.len() as i32);
                    walk(default, path, paths);
                    path.pop();
                }
            }
        }
        let mut paths = Vec::new();
        walk(self, &mut Vec::new(), &mut paths);
        paths
    }

    pub fn stage_path(&self, stage_id: Uuid) -> Option<Vec<i32>> {
        fn find(block: &AiReviewBlock, id: Uuid, path: &mut Vec<i32>) -> bool {
            let children: Vec<&AiReviewBlock> = match block {
                AiReviewBlock::Stage { id: candidate, .. } => return *candidate == id,
                AiReviewBlock::Parallel { blocks } | AiReviewBlock::Sequence { blocks } => blocks.iter().collect(),
                AiReviewBlock::Branch { cases, default } => cases.iter().map(|case| &case.block)
                    .chain(std::iter::once(default.as_ref())).collect(),
            };
            for (index, child) in children.into_iter().enumerate() {
                path.push(index as i32);
                if find(child, id, path) {
                    return true;
                }
                path.pop();
            }
            false
        }
        let mut path = Vec::new();
        find(self, stage_id, &mut path).then_some(path)
    }

    pub fn stages(&self) -> Vec<AiReviewProcessStage> {
        fn visit(block: &AiReviewBlock, stages: &mut Vec<AiReviewProcessStage>) {
            match block {
                AiReviewBlock::Stage { reviewers, .. } => stages.push(reviewers.clone()),
                AiReviewBlock::Sequence { blocks } | AiReviewBlock::Parallel { blocks } => {
                    for block in blocks {
                        visit(block, stages);
                    }
                }
                AiReviewBlock::Branch { cases, default } => {
                    for case in cases {
                        visit(&case.block, stages);
                    }
                    visit(default, stages);
                }
            }
        }
        let mut stages = Vec::new();
        visit(self, &mut stages);
        stages
    }

    pub fn stage_ids(&self) -> Vec<Uuid> {
        fn visit(block: &AiReviewBlock, ids: &mut Vec<Uuid>) {
            match block {
                AiReviewBlock::Stage { id, .. } => ids.push(*id),
                AiReviewBlock::Sequence { blocks } | AiReviewBlock::Parallel { blocks } => {
                    for block in blocks {
                        visit(block, ids);
                    }
                }
                AiReviewBlock::Branch { cases, default } => {
                    for case in cases {
                        visit(&case.block, ids);
                    }
                    visit(default, ids);
                }
            }
        }
        let mut ids = Vec::new();
        visit(self, &mut ids);
        ids
    }

    pub fn selected_stages(&self, context: &AiReviewConditionContext<'_>) -> AiReviewTreeSelection {
        fn walk(
            block: &AiReviewBlock,
            path: &mut Vec<i32>,
            context: &AiReviewConditionContext<'_>,
            stages: &mut Vec<(Vec<i32>, Uuid, AiReviewProcessStage, Uuid)>,
            skipped: &mut Vec<Vec<i32>>,
            branches: &mut Vec<(Vec<i32>, Option<i32>)>,
            pending_branch: &mut bool,
        ) {
            match block {
                AiReviewBlock::Stage {
                    id,
                    reviewers,
                    supervisor_profile_id,
                } => stages.push((path.clone(), *id, reviewers.clone(), *supervisor_profile_id)),
                AiReviewBlock::Sequence { blocks } => {
                    for (index, child) in blocks.iter().enumerate() {
                        path.push(index as i32);
                        let mut child_pending = false;
                        walk(
                            child,
                            path,
                            context,
                            stages,
                            skipped,
                            branches,
                            &mut child_pending,
                        );
                        path.pop();
                        if child_pending {
                            *pending_branch = true;
                            break;
                        }
                    }
                }
                AiReviewBlock::Parallel { blocks } => {
                    for (index, child) in blocks.iter().enumerate() {
                        path.push(index as i32);
                        let mut child_pending = false;
                        walk(
                            child,
                            path,
                            context,
                            stages,
                            skipped,
                            branches,
                            &mut child_pending,
                        );
                        path.pop();
                        *pending_branch |= child_pending;
                    }
                }
                AiReviewBlock::Branch { cases, default } => {
                    let selected = if let Some(saved) = context.saved_branches.get(path) {
                        usize::try_from(*saved).ok()
                    } else {
                        let mut selected = None;
                        for (index, case) in cases.iter().enumerate() {
                            if !case.condition.is_ready(context) {
                                *pending_branch = true;
                                return;
                            }
                            if case.condition.matches(context) {
                                selected = Some(index);
                                break;
                            }
                        }
                        selected
                    };
                    branches.push((path.clone(), selected.map(|index| index as i32)));
                    for (index, case) in cases.iter().enumerate() {
                        if Some(index) != selected {
                            collect_paths(&case.block, path, index as i32, skipped);
                        }
                    }
                    if let Some(index) = selected {
                        collect_paths(default, path, cases.len() as i32, skipped);
                        path.push(index as i32);
                        let mut child_pending = false;
                        walk(
                            &cases[index].block,
                            path,
                            context,
                            stages,
                            skipped,
                            branches,
                            &mut child_pending,
                        );
                        path.pop();
                        *pending_branch |= child_pending;
                    } else {
                        path.push(cases.len() as i32);
                        let mut child_pending = false;
                        walk(
                            default,
                            path,
                            context,
                            stages,
                            skipped,
                            branches,
                            &mut child_pending,
                        );
                        path.pop();
                        *pending_branch |= child_pending;
                    }
                }
            }
        }
        fn collect_paths(
            block: &AiReviewBlock,
            parent: &[i32],
            index: i32,
            skipped: &mut Vec<Vec<i32>>,
        ) {
            let mut path = parent.to_vec();
            path.push(index);
            skipped.push(path.clone());
            match block {
                AiReviewBlock::Stage { .. } => (),
                AiReviewBlock::Sequence { blocks } | AiReviewBlock::Parallel { blocks } => {
                    for (i, child) in blocks.iter().enumerate() {
                        collect_paths(child, &path, i as i32, skipped);
                    }
                }
                AiReviewBlock::Branch { cases, default } => {
                    for (i, case) in cases.iter().enumerate() {
                        collect_paths(&case.block, &path, i as i32, skipped);
                    }
                    collect_paths(default, &path, cases.len() as i32, skipped);
                }
            }
        }
        let mut stages = Vec::new();
        let mut skipped = Vec::new();
        let mut branches = Vec::new();
        let mut pending_branch = false;
        walk(
            self,
            &mut Vec::new(),
            context,
            &mut stages,
            &mut skipped,
            &mut branches,
            &mut pending_branch,
        );
        AiReviewTreeSelection {
            stages,
            skipped_paths: skipped,
            branch_selections: branches,
            pending_branch,
        }
    }

    pub fn validate(&self) -> Result<()> {
        fn collect(block: &AiReviewBlock, ids: &mut std::collections::HashSet<Uuid>) -> Result<()> {
            match block {
                AiReviewBlock::Stage { id, reviewers, .. } => {
                    if reviewers.profiles.is_empty() || !ids.insert(*id) {
                        return Err(Error::InvalidInput(
                            "review stages need reviewer profiles and unique stable IDs".to_owned(),
                        ));
                    }
                }
                AiReviewBlock::Sequence { blocks } | AiReviewBlock::Parallel { blocks } => {
                    if blocks.is_empty() {
                        return Err(Error::InvalidInput(
                            "review sequences and parallel blocks must not be empty".to_owned(),
                        ));
                    }
                    for block in blocks {
                        collect(block, ids)?;
                    }
                }
                AiReviewBlock::Branch { cases, default } => {
                    if cases.is_empty() {
                        return Err(Error::InvalidInput(
                            "review branches need at least one case".to_owned(),
                        ));
                    }
                    for case in cases {
                        collect(&case.block, ids)?;
                    }
                    collect(default, ids)?;
                }
            }
            Ok(())
        }
        let mut ids = std::collections::HashSet::new();
        collect(self, &mut ids)?;
        if ids.len() > i16::MAX as usize {
            return Err(Error::InvalidInput(
                "review process has too many stages".to_owned(),
            ));
        }
        fn has_one_terminal_stage(block: &AiReviewBlock) -> bool {
            match block {
                AiReviewBlock::Stage { .. } => true,
                AiReviewBlock::Sequence { blocks } => {
                    blocks.last().is_some_and(has_one_terminal_stage)
                }
                AiReviewBlock::Parallel { blocks } => {
                    matches!(blocks.as_slice(), [block] if has_one_terminal_stage(block))
                }
                AiReviewBlock::Branch { cases, default } => {
                    has_one_terminal_stage(default)
                        && cases.iter().all(|case| has_one_terminal_stage(&case.block))
                }
            }
        }
        if !has_one_terminal_stage(self) {
            return Err(Error::InvalidInput(
                "review process needs exactly one terminal supervisor stage per execution".to_owned(),
            ));
        }
        fn validate_conditions(
            block: &AiReviewBlock,
            ids: &std::collections::HashSet<Uuid>,
            available: &mut std::collections::HashSet<Uuid>,
        ) -> Result<()> {
            fn condition_refs(
                condition: &AiReviewCondition,
                ids: &std::collections::HashSet<Uuid>,
                available: &std::collections::HashSet<Uuid>,
            ) -> Result<()> {
                match condition {
                    AiReviewCondition::All { conditions }
                    | AiReviewCondition::Any { conditions }
                        if conditions.is_empty() =>
                    {
                        Err(Error::InvalidInput(
                            "review condition groups must not be empty".to_owned(),
                        ))
                    }
                    AiReviewCondition::ChangedPath { prefix }
                        if prefix.split('/').any(|part| matches!(part, "" | "." | "..")) =>
                    {
                        Err(Error::InvalidInput("review path condition needs a repository-relative file or directory".into()))
                    }
                    AiReviewCondition::Requirement { id } if !id.starts_with("REQ-") || id.trim() != id =>
                    {
                        Err(Error::InvalidInput("review requirement condition needs a requirement id".into()))
                    }
                    AiReviewCondition::StageOutcome { stage_id, .. }
                    | AiReviewCondition::FindingCount { stage_id, .. }
                        if !ids.contains(stage_id) =>
                    {
                        Err(Error::InvalidInput(format!(
                            "review condition references unknown stage {stage_id}"
                        )))
                    }
                    AiReviewCondition::StageOutcome { stage_id, .. }
                    | AiReviewCondition::FindingCount { stage_id, .. }
                        if !available.contains(stage_id) =>
                    {
                        Err(Error::InvalidInput(format!(
                            "review condition stage {stage_id} must complete before the branch"
                        )))
                    }
                    AiReviewCondition::All { conditions }
                    | AiReviewCondition::Any { conditions } => conditions
                        .iter()
                        .try_for_each(|condition| condition_refs(condition, ids, available)),
                    AiReviewCondition::Not { condition } => {
                        condition_refs(condition, ids, available)
                    }
                    _ => Ok(()),
                }
            }
            fn guaranteed_stages(block: &AiReviewBlock) -> std::collections::HashSet<Uuid> {
                match block {
                    AiReviewBlock::Stage { id, .. } => [*id].into_iter().collect(),
                    AiReviewBlock::Sequence { blocks } | AiReviewBlock::Parallel { blocks } => {
                        blocks.iter().flat_map(guaranteed_stages).collect()
                    }
                    AiReviewBlock::Branch { cases, default } => {
                        let mut guaranteed = guaranteed_stages(default);
                        for case in cases {
                            let case_stages = guaranteed_stages(&case.block);
                            guaranteed.retain(|id| case_stages.contains(id));
                        }
                        guaranteed
                    }
                }
            }
            match block {
                AiReviewBlock::Stage { id, .. } => {
                    available.insert(*id);
                    Ok(())
                }
                AiReviewBlock::Sequence { blocks } => {
                    for child in blocks {
                        validate_conditions(child, ids, available)?;
                    }
                    Ok(())
                }
                AiReviewBlock::Parallel { blocks } => {
                    for child in blocks {
                        validate_conditions(child, ids, &mut available.clone())?;
                    }
                    for child in blocks {
                        available.extend(guaranteed_stages(child));
                    }
                    Ok(())
                }
                AiReviewBlock::Branch { cases, default } => {
                    for case in cases {
                        condition_refs(&case.condition, ids, available)?;
                        validate_conditions(&case.block, ids, &mut available.clone())?;
                    }
                    validate_conditions(default, ids, &mut available.clone())?;
                    available.extend(guaranteed_stages(block));
                    Ok(())
                }
            }
        }
        validate_conditions(self, &ids, &mut std::collections::HashSet::new())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiReviewPreflight {
    pub image: String,
    pub tasks: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewProcess {
    pub policy: AiReviewProcessPolicy,
    pub preflight: Option<AiReviewPreflight>,
    pub id: Uuid,
    pub org_id: Option<Uuid>,
    pub repo_id: Option<RepoId>,
    pub tag: String,
    pub stages: Vec<AiReviewProcessStage>,
    pub tree: AiReviewBlock,
    pub supervisor_profile_id: Uuid,
    pub version: i32,
    pub updated_by: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewProcessConfig {
    pub policy: AiReviewProcessPolicy,
    pub preflight: Option<AiReviewPreflight>,
    pub org_id: Option<Uuid>,
    pub repo_id: Option<RepoId>,
    pub tag: String,
    pub stages: Vec<AiReviewProcessStage>,
    pub tree: Option<AiReviewBlock>,
    pub supervisor_profile_id: Uuid,
    pub updated_by: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiReviewProcessPolicy {
    pub follow_up_tasks: bool,
    pub auto_fix_categories: Vec<AiReviewFindingCategory>,
}

/// Which user-controlled signal opts a merge request into AI review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiReviewTriggerMode {
    Title,
    Tags,
}

impl AiReviewTriggerMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Tags => "tags",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "title" => Ok(Self::Title),
            "tags" => Ok(Self::Tags),
            other => Err(Error::Other(format!(
                "unknown ai_review_rule.trigger_mode {other:?} in a stored row"
            ))),
        }
    }
}

/// How the reviewer agents of one run are executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiReviewSequenceMode {
    Sequential,
    Parallel,
}

impl AiReviewSequenceMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            AiReviewSequenceMode::Sequential => "sequential",
            AiReviewSequenceMode::Parallel => "parallel",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "sequential" => Ok(AiReviewSequenceMode::Sequential),
            "parallel" => Ok(AiReviewSequenceMode::Parallel),
            other => Err(Error::Other(format!(
                "unknown ai_review_rule.sequence_mode {other:?} in a stored row"
            ))),
        }
    }
}

impl Serialize for AiReviewSequenceMode {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AiReviewSequenceMode {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

/// The durable lifecycle of one review run. Publishing and stale handling
/// are later tasks; this task only needs the states to be storable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiReviewRunState {
    Queued,
    Running,
    Published,
    Stale,
    Cancelled,
    Failed,
    DryRunComplete,
}

impl AiReviewRunState {
    pub fn as_str(&self) -> &'static str {
        match self {
            AiReviewRunState::Queued => "queued",
            AiReviewRunState::Running => "running",
            AiReviewRunState::Published => "published",
            AiReviewRunState::Stale => "stale",
            AiReviewRunState::Cancelled => "cancelled",
            AiReviewRunState::Failed => "failed",
            AiReviewRunState::DryRunComplete => "dry_run_completed",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "queued" => Ok(AiReviewRunState::Queued),
            "running" => Ok(AiReviewRunState::Running),
            "published" => Ok(AiReviewRunState::Published),
            "stale" => Ok(AiReviewRunState::Stale),
            "cancelled" => Ok(AiReviewRunState::Cancelled),
            "failed" => Ok(AiReviewRunState::Failed),
            "dry_run_completed" => Ok(AiReviewRunState::DryRunComplete),
            other => Err(Error::Other(format!(
                "unknown ai_review_run.state {other:?} in a stored row"
            ))),
        }
    }
}

/// One reviewer agent a rule declares: which model, which focus, which
/// skills. `position` is the execution order for `Sequential` and the stable
/// identity for `Parallel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewReviewer {
    pub position: i16,
    pub model: String,
    pub focus: String,
    pub skills: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiReviewFindingCategory {
    Correctness,
    Security,
    Tests,
    Performance,
    Style,
    Other,
}

impl AiReviewFindingCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Correctness => "correctness",
            Self::Security => "security",
            Self::Tests => "tests",
            Self::Performance => "performance",
            Self::Style => "style",
            Self::Other => "other",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "correctness" | "bug" => Some(Self::Correctness),
            "security" => Some(Self::Security),
            "tests" | "test" | "testing" => Some(Self::Tests),
            "performance" | "perf" => Some(Self::Performance),
            "style" => Some(Self::Style),
            "other" => Some(Self::Other),
            _ => None,
        }
    }

}

/// The rule as stored for one repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewRule {
    pub repo_id: RepoId,
    pub enabled: bool,
    pub trigger_mode: AiReviewTriggerMode,
    pub sequence_mode: AiReviewSequenceMode,
    pub synthesizer_model: Option<String>,
    /// The finite total token budget one run may spend, checked before the
    /// first model call by task 1.3. `None` is only legal while disabled.
    pub token_budget: Option<i64>,
    /// Follow-up tasks for critical findings are opt-in and off by default (D4).
    pub follow_up_tasks: bool,
    pub auto_fix_categories: Vec<AiReviewFindingCategory>,
    pub reviewers: Vec<AiReviewReviewer>,
    pub updated_at: DateTime<Utc>,
}

/// What a caller saves over the repository's rule. The rule is replaced
/// wholesale, so a reviewer removed here is removed from the stored rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewRuleConfig {
    pub enabled: bool,
    pub trigger_mode: AiReviewTriggerMode,
    pub sequence_mode: AiReviewSequenceMode,
    pub synthesizer_model: Option<String>,
    pub token_budget: Option<i64>,
    pub follow_up_tasks: bool,
    /// Omitted by clients that do not manage the auto-fix policy.
    pub auto_fix_categories: Option<Vec<AiReviewFindingCategory>>,
    pub reviewers: Vec<NewAiReviewReviewer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAiReviewReviewer {
    pub model: String,
    pub focus: String,
    pub skills: Vec<String>,
}

/// The marker state of one `(repo, MR)` pair and the generation it is at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiReviewGeneration {
    pub generation: i64,
    pub marker_present: bool,
}

/// Inputs that identify one observed MR trigger selection.
#[derive(Debug, Clone, Copy)]
pub struct AiReviewSelection<'a> {
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub trigger_mode: AiReviewTriggerMode,
    pub selected_tag: Option<&'a str>,
    pub process_id: Option<Uuid>,
    pub process_version: Option<i32>,
    pub active: bool,
}

/// Inputs for inserting one durable AI review run.
#[derive(Debug, Clone, Copy)]
pub struct NewAiReviewRun<'a> {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub head_sha: &'a str,
    pub base_sha: &'a str,
    pub selected_tag: &'a str,
    pub process_id: Option<Uuid>,
    pub process_version: Option<i32>,
    pub generation: i64,
}

/// Inputs for an idempotent human-triggered AI review rerun.
#[derive(Debug, Clone, Copy)]
pub struct ManualAiReviewRerun<'a> {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub idempotency_key: &'a str,
    pub trigger_mode: AiReviewTriggerMode,
    pub head_sha: &'a str,
    pub base_sha: &'a str,
    pub selected_tag: &'a str,
    pub process_id: Option<Uuid>,
    pub process_version: Option<i32>,
}

/// One durable review run, pinned to both git sides and the selected process tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewRun {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub mr_id: Uuid,
    pub head_sha: String,
    pub base_sha: String,
    pub selected_tag: String,
    pub process_id: Option<Uuid>,
    pub process_version: Option<i32>,
    pub current_stage: i16,
    pub generation: i64,
    pub state: AiReviewRunState,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[async_trait]
pub trait AiReviewRuleRepository: Send + Sync {
    async fn list_processes(
        &self,
        org_id: Option<Uuid>,
        repo_id: Option<RepoId>,
    ) -> Result<Vec<AiReviewProcess>>;
    async fn save_process(&self, config: AiReviewProcessConfig) -> Result<AiReviewProcess>;
    async fn select_process(&self, repo_id: RepoId, tags: &[String]) -> Result<Option<(AiReviewProcess, String)>>;

    async fn get_process_version(&self, id: Uuid, version: i32) -> Result<Option<AiReviewProcess>>;
    /// `None` means the repository has no configured rule — the default,
    /// disabled state.
    async fn get_rule(&self, repo_id: RepoId) -> Result<Option<AiReviewRule>>;

    /// Replaces the repository's rule and its whole reviewer list in one
    /// transaction. Refuses more than [`MAX_REVIEWERS`] reviewers, an empty
    /// model, or an enabled rule without a synthesizer model and a positive
    /// token budget.
    async fn save_rule(&self, repo_id: RepoId, config: AiReviewRuleConfig) -> Result<AiReviewRule>;

    /// Records whether the title currently carries the marker and returns the
    /// resulting generation. The generation increases only on an
    /// absent→present transition, including the implicit initial absence.
    async fn observe_title(
        &self,
        repo_id: RepoId,
        mr_id: Uuid,
        marker_present: bool,
    ) -> Result<AiReviewGeneration>;

    /// Records the selected trigger/process. A new active selection advances generation.
    async fn observe_selection(
        &self,
        selection: AiReviewSelection<'_>,
    ) -> Result<AiReviewGeneration>;

    /// Inserts the run for its identity, answering `None` when that identity
    /// already exists (a re-delivered event or a concurrent duplicate).
    async fn enqueue_run(&self, run: NewAiReviewRun<'_>) -> Result<Option<AiReviewRun>>;

    async fn enqueue_dry_run(&self, request: ManualAiReviewRerun<'_>) -> Result<AiReviewRun>;

    async fn get_run(&self, id: Uuid) -> Result<Option<AiReviewRun>>;

    /// Claims the oldest run that is due: `queued`, or left `running` for longer than
    /// `stale_after_seconds` (a crashed attempt). A claimed run is `running`; `None` means the
    /// queue has nothing to do. `FOR UPDATE SKIP LOCKED` keeps two workers from taking one run.
    async fn claim_run(
        &self,
        repo_id: Option<RepoId>,
        stale_after_seconds: i64,
    ) -> Result<Option<AiReviewRun>>;

    /// Cancels the queued/running runs of one `(repo, MR)`, sparing the run
    /// whose `head_sha` is `keep_head_sha` (the one just enqueued for the
    /// current push). `None` cancels every outstanding run — the marker was
    /// removed, or the merge request closed/merged. Best effort: a model call
    /// already in flight still has to lose the publish gate.
    async fn cancel_outstanding_runs(
        &self,
        repo_id: RepoId,
        mr_id: Uuid,
        keep_head_sha: Option<&str>,
    ) -> Result<u64>;

    async fn cancel_runs_except_identity(
        &self,
        repo_id: RepoId,
        mr_id: Uuid,
        head_sha: &str,
        base_sha: &str,
        generation: i64,
        selected_tag: &str,
    ) -> Result<u64>;

    /// Compare-and-swap on the run state: `expected: None` always applies.
    /// Returns `false` when the row is in another state (or absent), so two
    /// schedulers cannot both move the same run.
    async fn set_run_state(
        &self,
        id: Uuid,
        expected: Option<AiReviewRunState>,
        next: AiReviewRunState,
    ) -> Result<bool>;
}

pub struct PostgresAiReviewRuleRepository {
    pool: PgPool,
}

impl PostgresAiReviewRuleRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn replay_review(
        &self,
        mr_id: Uuid,
        repo_id: RepoId,
        source_run_id: Uuid,
        requested_by: &str,
        key: &str,
    ) -> Result<AiReviewRun> {
        if key.trim().is_empty() || key.len() > 191 {
            return Err(Error::InvalidInput(
                "Idempotency-Key must contain 1 to 191 characters".to_owned(),
            ));
        }
        let key = format!("replay:{key}");
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("ai-review-rerun:{repo_id}:{mr_id}:{key}"))
            .execute(&mut *tx)
            .await
            .map_err(|error| Error::Other(format!("failed to lock historical review key: {error}")))?;
        let existing: Option<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT request.review_run_id, dry.source_run_id
             FROM ai_review_manual_request request JOIN ai_review_dry_run dry ON dry.run_id = request.review_run_id
             WHERE request.repo_id = $1 AND request.mr_id = $2 AND request.idempotency_key = $3",
        )
        .bind(repo_id.as_uuid()).bind(mr_id).bind(&key)
        .fetch_optional(&mut *tx).await
        .map_err(|error| Error::Other(format!("failed to read historical review key: {error}")))?;
        if let Some((existing_run, existing_source)) = existing {
            if existing_source != source_run_id {
                return Err(Error::Conflict("the dry-run key already identifies a different source run".to_owned()));
            }
            tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
            return self.get_run(existing_run).await?
                .ok_or_else(|| Error::NotFound(format!("AI review dry-run {existing_run}")));
        }

        let run_id = Uuid::new_v4();
        let row: Option<ManualAiReviewRunRow> = sqlx::query_as(
            "INSERT INTO ai_review_run
                 (id, repo_id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, generation, dry_run, mr_snapshot, context_manifest)
             SELECT $1, source.repo_id, source.mr_id, source.head_sha, source.base_sha, source.selected_tag,
                    source.process_id, source.process_version, source.generation, true,
                    source.mr_snapshot, source.context_manifest
             FROM ai_review_run source
             JOIN merge_request mr ON mr.id = source.mr_id AND mr.target_repo_id = source.repo_id AND mr.source_repo_id = source.repo_id
             WHERE source.id = $2 AND source.repo_id = $3 AND source.mr_id = $4
               AND NOT source.dry_run AND source.state IN ('published', 'stale')
               AND source.process_id IS NOT NULL AND source.process_version IS NOT NULL AND source.mr_snapshot IS NOT NULL
             RETURNING id, repo_id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, current_stage, generation, state, created_at, updated_at",
        )
        .bind(run_id).bind(source_run_id).bind(repo_id.as_uuid()).bind(mr_id)
        .fetch_optional(&mut *tx).await
        .map_err(|error| Error::Other(format!("failed to queue historical review: {error}")))?;
        let row = row.ok_or_else(|| Error::NotFound("the MR has no matching completed managed review snapshot".to_owned()))?;
        sqlx::query("INSERT INTO ai_review_dry_run (id, run_id, source_run_id, requested_by) VALUES ($1, $1, $2, $3)")
            .bind(run_id).bind(source_run_id).bind(requested_by)
            .execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to record historical review audit: {error}")))?;
        sqlx::query("INSERT INTO ai_review_manual_request (repo_id, mr_id, idempotency_key, review_run_id) VALUES ($1, $2, $3, $4)")
            .bind(repo_id.as_uuid()).bind(mr_id).bind(key).bind(run_id)
            .execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to record historical review key: {error}")))?;
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
        run_from_manual_row(row)
    }

    pub async fn retry_stage(
        &self,
        run: &AiReviewRun,
        stage_id: Uuid,
        requested_by: &str,
        key: &str,
    ) -> Result<()> {
        if key.trim().is_empty() || key.len() > 191 {
            return Err(Error::InvalidInput("Idempotency-Key must contain 1 to 191 characters".to_owned()));
        }
        let process = match (run.process_id, run.process_version) {
            (Some(id), Some(version)) => self.get_process_version(id, version).await?,
            _ => None,
        }.ok_or_else(|| Error::NotFound("the run has no pinned managed review process".to_owned()))?;
        let path = process.tree.stage_path(stage_id)
            .ok_or_else(|| Error::NotFound(format!("review stage {stage_id}")))?;
        let stage = process.tree.stage_ids().iter().position(|id| *id == stage_id)
            .and_then(|index| i16::try_from(index).ok())
            .ok_or_else(|| Error::InvalidInput("invalid review stage identity".to_owned()))?;

        let mut tx = self.pool.begin().await.map_err(review_retry_error)?;
        let state: String = sqlx::query_scalar(
            "SELECT state FROM ai_review_run WHERE id = $1 AND NOT dry_run FOR UPDATE",
        ).bind(run.id).fetch_optional(&mut *tx).await.map_err(review_retry_error)?
            .ok_or_else(|| Error::NotFound(format!("review run {}", run.id)))?;
        let repeated: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM ai_review_stage_retry
             WHERE run_id = $1 AND block_path = $2 AND idempotency_key = $3)",
        ).bind(run.id).bind(&path).bind(key).fetch_one(&mut *tx).await.map_err(review_retry_error)?;
        if repeated {
            return Ok(());
        }
        if state != "failed" {
            return Err(Error::Conflict("the review run is not failed".to_owned()));
        }
        let block_changed = sqlx::query(
            "UPDATE ai_review_block_task SET status = 'pending', updated_at = now()
             WHERE run_id = $1 AND block_path = $2 AND status = 'failed'",
        ).bind(run.id).bind(&path).execute(&mut *tx).await.map_err(review_retry_error)?.rows_affected();
        if block_changed != 1 {
            return Err(Error::Conflict("the selected stage is not failed".to_owned()));
        }
        let latest_and_current: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM ai_review_generation generation
                JOIN merge_request mr ON mr.id = generation.mr_id
                WHERE generation.repo_id = $1 AND generation.mr_id = $2
                  AND generation.generation = $3 AND generation.marker_present
                  AND generation.selected_tag = $4
                  AND mr.status = 'open' AND NOT mr.is_draft AND $4 = ANY(mr.tags)
                  AND $5 = (SELECT id FROM ai_review_run WHERE repo_id = $1 AND mr_id = $2 AND NOT dry_run
                            ORDER BY created_at DESC, id DESC LIMIT 1)
                FOR SHARE OF generation, mr
            )",
        ).bind(run.repo_id.as_uuid()).bind(run.mr_id).bind(run.generation).bind(&run.selected_tag).bind(run.id)
            .fetch_one(&mut *tx).await.map_err(review_retry_error)?;
        if !latest_and_current {
            return Err(Error::Conflict("the review snapshot has been superseded".to_owned()));
        }
        let tasks: Vec<Uuid> = sqlx::query_scalar(
            "SELECT binding.agent_task_id FROM ai_review_process_task binding
             JOIN agent_task task ON task.id = binding.agent_task_id
             WHERE binding.review_run_id = $1 AND binding.stage = $2 AND task.status = 'cancelled'",
        ).bind(run.id).bind(stage).fetch_all(&mut *tx).await.map_err(review_retry_error)?;
        sqlx::query(
            "UPDATE managed_job_intent intent
             SET state = 'blocked', last_error = 'the review attempted the stage again',
                 lease_owner = NULL, lease_expires_at = NULL, updated_at = now()
             FROM agent_run run
             WHERE intent.task_id = ANY($1) AND intent.run_id = run.id
               AND intent.state IN ('run_created', 'job_created')
               AND run.status IN ('completed', 'failed', 'cancelled', 'timed_out')",
        ).bind(&tasks).execute(&mut *tx).await.map_err(review_retry_error)?;
        for task_id in &tasks {
            crate::agent_task::reopen_cancelled_task(&mut tx, *task_id).await?;
        }
        sqlx::query(
            "UPDATE ai_review_process_task SET result_body = NULL, completed_at = NULL WHERE agent_task_id = ANY($1)",
        ).bind(&tasks).execute(&mut *tx).await.map_err(review_retry_error)?;
        sqlx::query(
            "INSERT INTO ai_review_stage_retry (run_id, block_path, idempotency_key, requested_by) VALUES ($1, $2, $3, $4)",
        ).bind(run.id).bind(&path).bind(key).bind(requested_by).execute(&mut *tx).await.map_err(review_retry_error)?;
        sqlx::query("UPDATE ai_review_run SET state = 'queued', updated_at = now() WHERE id = $1")
            .bind(run.id).execute(&mut *tx).await.map_err(review_retry_error)?;
        tx.commit().await.map_err(review_retry_error)
    }

    pub async fn enqueue_dry_run(&self, request: ManualAiReviewRerun<'_>) -> Result<AiReviewRun> {
        let ManualAiReviewRerun {
            id,
            repo_id,
            mr_id,
            idempotency_key,
            trigger_mode,
            head_sha,
            base_sha,
            selected_tag,
            process_id,
            process_version,
        } = request;
        if idempotency_key.trim().is_empty() || idempotency_key.len() > 191 {
            return Err(Error::InvalidInput(
                "Idempotency-Key must contain 1 to 191 characters".to_owned(),
            ));
        }
        let key = format!("dry-run:{idempotency_key}");
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|error| Error::Other(error.to_string()))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("ai-review-rerun:{repo_id}:{mr_id}:{key}"))
            .execute(&mut *tx)
            .await
            .map_err(|error| {
                Error::Other(format!("failed to lock AI review dry-run key: {error}"))
            })?;
        let existing: Option<ManualAiReviewRunRow> = sqlx::query_as(
            "SELECT run.id, run.repo_id, run.mr_id, run.head_sha, run.base_sha, run.selected_tag, run.process_id, run.process_version, run.current_stage, run.generation, run.state, run.created_at, run.updated_at \
             FROM ai_review_manual_request request JOIN ai_review_run run ON run.id = request.review_run_id \
             WHERE request.repo_id = $1 AND request.mr_id = $2 AND request.idempotency_key = $3",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(&key)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to read AI review dry-run key: {error}")))?;
        if let Some(row) = existing {
            tx.commit()
                .await
                .map_err(|error| Error::Other(error.to_string()))?;
            return run_from_manual_row(row);
        }
        sqlx::query(
            "INSERT INTO ai_review_generation (repo_id, mr_id, generation, marker_present, trigger_mode, selected_tag, process_id, process_version) \
             VALUES ($1, $2, 1, true, $3, $4, $5, COALESCE($6, 0)) ON CONFLICT DO NOTHING",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(trigger_mode.as_str())
        .bind(selected_tag)
        .bind(process_id)
        .bind(process_version)
        .execute(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to pin AI review dry-run generation: {error}")))?;
        let generation: i64 = sqlx::query_scalar(
            "SELECT generation FROM ai_review_generation WHERE repo_id = $1 AND mr_id = $2",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| {
            Error::Other(format!(
                "failed to read AI review dry-run generation: {error}"
            ))
        })?;
        let row: ManualAiReviewRunRow = sqlx::query_as(
            "INSERT INTO ai_review_run (id, repo_id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, generation, dry_run, mr_snapshot) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, true, \
                 (SELECT jsonb_build_object('title', mr.title, 'description', mr.description, 'task_type', mr.change_intent, 'tags', mr.tags, 'language', COALESCE(org.ai_review_language, 'en')) \
                  FROM merge_request mr JOIN repository repo ON repo.id = mr.target_repo_id \
                  LEFT JOIN organization org ON org.id = repo.org_id WHERE mr.id = $3)) \
             RETURNING id, repo_id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, current_stage, generation, state, created_at, updated_at",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(head_sha)
        .bind(base_sha)
        .bind(selected_tag)
        .bind(process_id)
        .bind(process_version)
        .bind(generation)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to enqueue AI review dry-run: {error}")))?;
        sqlx::query("INSERT INTO ai_review_manual_request (repo_id, mr_id, idempotency_key, review_run_id) VALUES ($1, $2, $3, $4)")
            .bind(repo_id.as_uuid()).bind(mr_id).bind(key).bind(id)
            .execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to store AI review dry-run key: {error}")))?;
        tx.commit()
            .await
            .map_err(|error| Error::Other(error.to_string()))?;
        run_from_manual_row(row)
    }

    /// Creates one new generation for a human rerun, idempotent by caller key.
    pub async fn manual_rerun(&self, request: ManualAiReviewRerun<'_>) -> Result<AiReviewRun> {
        let ManualAiReviewRerun {
            id,
            repo_id,
            mr_id,
            idempotency_key,
            trigger_mode,
            head_sha,
            base_sha,
            selected_tag,
            process_id,
            process_version,
        } = request;
        if idempotency_key.trim().is_empty() || idempotency_key.len() > 200 {
            return Err(Error::InvalidInput(
                "Idempotency-Key must contain 1 to 200 characters".to_owned(),
            ));
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|error| Error::Other(error.to_string()))?;
        let lock_key = format!("ai-review-rerun:{repo_id}:{mr_id}:{idempotency_key}");
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(lock_key)
            .execute(&mut *tx)
            .await
            .map_err(|error| {
                Error::Other(format!("failed to lock AI review rerun key: {error}"))
            })?;
        let existing: Option<ManualAiReviewRunRow> = sqlx::query_as(
            "SELECT run.id, run.repo_id, run.mr_id, run.head_sha, run.base_sha, run.selected_tag, run.process_id, run.process_version, run.current_stage, run.generation, run.state, run.created_at, run.updated_at \
             FROM ai_review_manual_request request JOIN ai_review_run run ON run.id = request.review_run_id \
             WHERE request.repo_id = $1 AND request.mr_id = $2 AND request.idempotency_key = $3",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(idempotency_key)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to read AI review rerun key: {error}")))?;
        if let Some(row) = existing {
            tx.commit()
                .await
                .map_err(|error| Error::Other(error.to_string()))?;
            return run_from_manual_row(row);
        }
        let generation: i64 = sqlx::query_scalar(
            "INSERT INTO ai_review_generation (repo_id, mr_id, generation, marker_present, trigger_mode, selected_tag, process_id, process_version) \
             VALUES ($1, $2, 1, true, $3, $4, $5, COALESCE($6, 0)) \
             ON CONFLICT (repo_id, mr_id) DO UPDATE SET generation = ai_review_generation.generation + 1, \
               marker_present = true, trigger_mode = EXCLUDED.trigger_mode, selected_tag = EXCLUDED.selected_tag, \
               process_id = EXCLUDED.process_id, process_version = EXCLUDED.process_version, updated_at = now() \
             RETURNING generation",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(trigger_mode.as_str())
        .bind(selected_tag)
        .bind(process_id)
        .bind(process_version)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to advance AI review generation: {error}")))?;
        let row: ManualAiReviewRunRow = sqlx::query_as(
            "INSERT INTO ai_review_run (id, repo_id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, generation, mr_snapshot) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, \
                 (SELECT jsonb_build_object('title', mr.title, 'description', mr.description, 'task_type', mr.change_intent, 'tags', mr.tags, 'language', COALESCE(org.ai_review_language, 'en')) \
                  FROM merge_request mr JOIN repository repo ON repo.id = mr.target_repo_id \
                  LEFT JOIN organization org ON org.id = repo.org_id WHERE mr.id = $3)) \
             RETURNING id, repo_id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, current_stage, generation, state, created_at, updated_at",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(head_sha)
        .bind(base_sha)
        .bind(selected_tag)
        .bind(process_id)
        .bind(process_version)
        .bind(generation)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to create manual AI review run: {error}")))?;
        sqlx::query("INSERT INTO ai_review_manual_request (repo_id, mr_id, idempotency_key, review_run_id) VALUES ($1, $2, $3, $4)")
            .bind(repo_id.as_uuid()).bind(mr_id).bind(idempotency_key).bind(id)
            .execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to store AI review rerun key: {error}")))?;
        tx.commit()
            .await
            .map_err(|error| Error::Other(error.to_string()))?;
        run_from_manual_row(row)
    }
}

type ManualAiReviewRunRow = (
    Uuid,
    Uuid,
    Uuid,
    String,
    String,
    String,
    Option<Uuid>,
    Option<i32>,
    i16,
    i64,
    String,
    DateTime<Utc>,
    DateTime<Utc>,
);

fn run_from_manual_row(row: ManualAiReviewRunRow) -> Result<AiReviewRun> {
    Ok(AiReviewRun {
        id: row.0,
        repo_id: RepoId::new(row.1),
        mr_id: row.2,
        head_sha: row.3,
        base_sha: row.4,
        selected_tag: row.5,
        process_id: row.6,
        process_version: row.7,
        current_stage: row.8,
        generation: row.9,
        state: AiReviewRunState::parse(&row.10)?,
        created_at: row.11,
        updated_at: row.12,
    })
}

fn validate(config: &AiReviewRuleConfig) -> Result<()> {
    if config.trigger_mode == AiReviewTriggerMode::Title && config.reviewers.is_empty() {
        return Err(Error::InvalidInput(
            "a title-triggered AI review rule needs at least one reviewer".to_owned(),
        ));
    }
    if config.reviewers.len() > MAX_REVIEWERS {
        return Err(Error::InvalidInput(format!(
            "an AI review rule allows at most {MAX_REVIEWERS} reviewers"
        )));
    }
    for reviewer in &config.reviewers {
        if reviewer.model.trim().is_empty() {
            return Err(Error::InvalidInput(
                "a reviewer model must not be empty".to_owned(),
            ));
        }
    }
    if let Some(budget) = config.token_budget
        && budget <= 0
    {
        return Err(Error::InvalidInput(
            "the token budget must be positive".to_owned(),
        ));
    }
    if config.enabled && config.token_budget.is_none() {
        return Err(Error::InvalidInput(
            "an enabled AI review rule needs a positive token budget".to_owned(),
        ));
    }
    if config.enabled
        && config.trigger_mode == AiReviewTriggerMode::Title
        && config.synthesizer_model.is_none()
    {
        return Err(Error::InvalidInput(
            "a title-triggered AI review rule needs a synthesizer model".to_owned(),
        ));
    }
    Ok(())
}

/// Performs the deterministic rule-shape checks before provider admission work.
pub fn validate_ai_review_rule(config: &AiReviewRuleConfig) -> Result<()> {
    validate(config)
}

fn review_retry_error(error: sqlx::Error) -> Error {
    Error::Other(format!("failed to retry AI review stage: {error}"))
}

async fn cancel_managed_review_tasks(conn: &mut sqlx::PgConnection, run_ids: &[Uuid]) -> Result<()> {
    if run_ids.is_empty() {
        return Ok(());
    }
    let task_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT agent_task_id FROM ai_review_process_task WHERE review_run_id = ANY($1)",
    )
    .bind(run_ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(|error| Error::Other(format!("failed to find cancelled review tasks: {error}")))?;
    crate::agent_task::cancel_review_tasks(conn, &task_ids).await
}

fn read_process_policy(config: &serde_json::Value) -> Result<AiReviewProcessPolicy> {
    config.get("policy").cloned().map(serde_json::from_value).transpose()
        .map(|policy| policy.unwrap_or_default())
        .map_err(|error| Error::Other(format!("invalid AI review process policy: {error}")))
}

#[async_trait]
impl AiReviewRuleRepository for PostgresAiReviewRuleRepository {
    async fn list_processes(
        &self,
        org_id: Option<Uuid>,
        repo_id: Option<RepoId>,
    ) -> Result<Vec<AiReviewProcess>> {
        let rows: Vec<(Uuid, Option<Uuid>, Option<Uuid>, String, serde_json::Value, serde_json::Value, Uuid, i32, String, DateTime<Utc>, Option<serde_json::Value>)> =
            sqlx::query_as("SELECT id, org_id, repo_id, tag, stages, tree, supervisor_profile_id, version, updated_by, updated_at  , (SELECT h.config FROM ai_review_process_history h WHERE h.process_id = ai_review_process.id AND h.version = ai_review_process.version) FROM ai_review_process WHERE ($1::uuid IS NULL OR org_id = $1) AND ($2::uuid IS NULL OR repo_id = $2) ORDER BY tag")
                .bind(org_id).bind(repo_id.map(|id| id.as_uuid())).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter()
            .map(
                |(
                    id,
                    org_id,
                    repo_id,
                    tag,
                    stages,
                    tree,
                    supervisor_profile_id,
                    version,
                    updated_by,
                    updated_at,
                    history,
                )| {
                    let stages = serde_json::from_value(stages).map_err(|e| {
                        Error::Other(format!("invalid stored AI review stages: {e}"))
                    })?;
                    let tree: AiReviewBlock = serde_json::from_value(tree)
                        .map_err(|e| Error::Other(format!("invalid stored AI review tree: {e}")))?;
                    let history = history.unwrap_or_default();
                    let preflight = serde_json::from_value(history["preflight"].clone())
                        .map_err(|error| Error::Other(format!("invalid AI review preflight history: {error}")))?;
                    Ok(AiReviewProcess {
                        policy: read_process_policy(&history)?,
                        preflight,
                        id,
                        org_id,
                        repo_id: repo_id.map(RepoId::new),
                        tag,
                        stages,
                        tree,
                        supervisor_profile_id,
                        version,
                        updated_by,
                        updated_at,
                    })
                },
            )
            .collect()
    }

    async fn select_process(&self, repo_id: RepoId, tags: &[String]) -> Result<Option<(AiReviewProcess, String)>> {
        let selected: Option<(Uuid, i32, String)> = sqlx::query_as(
            "SELECT * FROM ai_review_selected_process($1, $2)",
        )
        .bind(repo_id.as_uuid())
        .bind(tags)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| Error::Other(error.to_string()))?;
        let Some((id, version, tag)) = selected else { return Ok(None); };
        self.get_process_version(id, version).await.map(|process| process.map(|process| (process, tag)))
    }

    async fn get_process_version(&self, id: Uuid, version: i32) -> Result<Option<AiReviewProcess>> {
        let row: Option<(serde_json::Value, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT config, changed_by, changed_at FROM ai_review_process_history WHERE process_id = $1 AND version = $2",
        )
        .bind(id)
        .bind(version)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read AI review process version: {error}")))?;
        let Some((config, updated_by, updated_at)) = row else {
            return Ok(None);
        };
        let uuid_field = |name: &str| -> Result<Option<Uuid>> {
            config
                .get(name)
                .and_then(serde_json::Value::as_str)
                .map(Uuid::parse_str)
                .transpose()
                .map_err(|error| {
                    Error::Other(format!(
                        "invalid {name} in AI review process history: {error}"
                    ))
                })
        };
        let tag = config
            .get("tag")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::Other("AI review process history has no tag".to_owned()))?;
        let stages = serde_json::from_value(config.get("stages").cloned().unwrap_or_default())
            .map_err(|error| {
                Error::Other(format!("invalid AI review process history stages: {error}"))
            })?;
        let supervisor_profile_id = uuid_field("supervisor_profile_id")?.ok_or_else(|| {
            Error::Other("AI review process history has no supervisor profile".to_owned())
        })?;
        let tree: AiReviewBlock = serde_json::from_value(
            config.get("tree").cloned().unwrap_or_default(),
        )
        .map_err(|e| Error::Other(format!("invalid AI review process history tree: {e}")))?;
        let preflight = serde_json::from_value(config.get("preflight").cloned().unwrap_or_default())
            .map_err(|error| Error::Other(format!("invalid AI review preflight history: {error}")))?;
        Ok(Some(AiReviewProcess {
            policy: read_process_policy(&config)?,
            preflight,
            id,
            org_id: uuid_field("org_id")?,
            repo_id: uuid_field("repo_id")?.map(RepoId::new),
            tag: tag.to_owned(),
            stages,
            tree,
            supervisor_profile_id,
            version,
            updated_by,
            updated_at,
        }))
    }

    async fn save_process(&self, config: AiReviewProcessConfig) -> Result<AiReviewProcess> {
        let tag = config.tag.trim();
        if tag.is_empty()
            || config.org_id.is_some() == config.repo_id.is_some()
            || config.updated_by.trim().is_empty()
            || config.stages.iter().any(|stage| stage.profiles.is_empty())
        {
            return Err(Error::InvalidInput(
                "AI review process needs exactly one scope, a tag, and non-empty stages".to_owned(),
            ));
        }
        if let Some(preflight) = &config.preflight {
            let unique: std::collections::HashSet<_> = preflight.tasks.iter().collect();
            if preflight.image.trim().is_empty()
                || preflight.tasks.is_empty()
                || unique.len() != preflight.tasks.len()
                || preflight.tasks.iter().any(|id| id.is_empty() || id.trim() != id)
            {
                return Err(Error::InvalidInput(
                    "AI review preflight needs a validation image and distinct task ids".to_owned(),
                ));
            }
        }
        let tree = config.tree.unwrap_or_else(|| AiReviewBlock::Sequence {
            blocks: config
                .stages
                .iter()
                .map(|stage| AiReviewBlock::Stage {
                    id: Uuid::new_v4(),
                    reviewers: stage.clone(),
                    supervisor_profile_id: config.supervisor_profile_id,
                })
                .collect(),
        });
        tree.validate()?;
        let legacy_stages = if config.stages.is_empty() {
            tree.stages()
        } else {
            config.stages.clone()
        };
        if legacy_stages.is_empty() {
            return Err(Error::InvalidInput(
                "AI review process must contain at least one stage".to_owned(),
            ));
        }
        let stages =
            serde_json::to_value(&legacy_stages).map_err(|e| Error::Other(e.to_string()))?;
        let tree_value = serde_json::to_value(&tree).map_err(|e| Error::Other(e.to_string()))?;
        let id = Uuid::new_v4();
        let query = if let Some(org_id) = config.org_id {
            sqlx::query_as("INSERT INTO ai_review_process (id, org_id, repo_id, tag, stages, tree, supervisor_profile_id, updated_by) VALUES ($1, $2, NULL, $3, $4, $5, $6, $7) ON CONFLICT (org_id, tag) WHERE org_id IS NOT NULL DO UPDATE SET stages = EXCLUDED.stages, tree = EXCLUDED.tree, supervisor_profile_id = EXCLUDED.supervisor_profile_id, version = ai_review_process.version + 1, updated_by = EXCLUDED.updated_by, updated_at = now() RETURNING id, org_id, repo_id, tag, stages, supervisor_profile_id, version, updated_by, updated_at")
                .bind(id).bind(org_id).bind(tag).bind(stages).bind(&tree_value).bind(config.supervisor_profile_id).bind(&config.updated_by)
        } else {
            sqlx::query_as("INSERT INTO ai_review_process (id, org_id, repo_id, tag, stages, tree, supervisor_profile_id, updated_by) VALUES ($1, NULL, $2, $3, $4, $5, $6, $7) ON CONFLICT (repo_id, tag) WHERE repo_id IS NOT NULL DO UPDATE SET stages = EXCLUDED.stages, tree = EXCLUDED.tree, supervisor_profile_id = EXCLUDED.supervisor_profile_id, version = ai_review_process.version + 1, updated_by = EXCLUDED.updated_by, updated_at = now() RETURNING id, org_id, repo_id, tag, stages, supervisor_profile_id, version, updated_by, updated_at")
                .bind(id).bind(config.repo_id.map(|repo_id| repo_id.as_uuid())).bind(tag).bind(stages).bind(&tree_value).bind(config.supervisor_profile_id).bind(&config.updated_by)
        };
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        let row: (
            Uuid,
            Option<Uuid>,
            Option<Uuid>,
            String,
            serde_json::Value,
            Uuid,
            i32,
            String,
            DateTime<Utc>,
        ) = query
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        let history_config = serde_json::json!({"tag": &row.3, "org_id": row.1, "repo_id": row.2, "stages": &row.4, "tree": &tree_value, "supervisor_profile_id": row.5, "preflight": &config.preflight, "policy": &config.policy});
        sqlx::query("INSERT INTO ai_review_process_history (process_id, version, config, changed_by) VALUES ($1, $2, $3, $4)")
            .bind(row.0).bind(row.6).bind(history_config).bind(&config.updated_by).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        let stages = serde_json::from_value(row.4).map_err(|e| Error::Other(e.to_string()))?;
        Ok(AiReviewProcess {
            policy: config.policy,
            preflight: config.preflight,
            id: row.0,
            org_id: row.1,
            repo_id: row.2.map(RepoId::new),
            tag: row.3,
            stages,
            tree,
            supervisor_profile_id: row.5,
            version: row.6,
            updated_by: row.7,
            updated_at: row.8,
        })
    }

    async fn get_rule(&self, repo_id: RepoId) -> Result<Option<AiReviewRule>> {
        let row: Option<(bool, String, String, Option<String>, Option<i64>, bool, Vec<String>, DateTime<Utc>)> = sqlx::query_as(
            "SELECT enabled, trigger_mode, sequence_mode, synthesizer_model, token_budget, follow_up_tasks, auto_fix_categories, updated_at FROM ai_review_rule WHERE repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the AI review rule: {e}")))?;
        let Some((
            enabled,
            trigger_mode,
            sequence_mode,
            synthesizer_model,
            token_budget,
            follow_up_tasks,
            auto_fix_categories,
            updated_at,
        )) = row
        else {
            return Ok(None);
        };
        let reviewers: Vec<(i16, String, String, Vec<String>)> = sqlx::query_as(
            "SELECT position, model, focus, skills FROM ai_review_rule_reviewer WHERE repo_id = $1 ORDER BY position",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the AI review reviewers: {e}")))?;
        Ok(Some(AiReviewRule {
            repo_id,
            enabled,
            trigger_mode: AiReviewTriggerMode::parse(&trigger_mode)?,
            sequence_mode: AiReviewSequenceMode::parse(&sequence_mode)?,
            synthesizer_model,
            token_budget,
            follow_up_tasks,
            auto_fix_categories: auto_fix_categories.into_iter().map(|category| {
                AiReviewFindingCategory::parse(&category)
                    .ok_or_else(|| Error::Other(format!("unknown stored AI review finding category: {category}")))
            }).collect::<Result<Vec<_>>>()?,
            reviewers: reviewers
                .into_iter()
                .map(|(position, model, focus, skills)| AiReviewReviewer {
                    position,
                    model,
                    focus,
                    skills,
                })
                .collect(),
            updated_at,
        }))
    }

    async fn save_rule(&self, repo_id: RepoId, config: AiReviewRuleConfig) -> Result<AiReviewRule> {
        validate(&config)?;
        let mut tx = self.pool.begin().await.map_err(|e| {
            Error::Other(format!(
                "failed to start the AI review rule transaction: {e}"
            ))
        })?;
        sqlx::query(
            "INSERT INTO ai_review_rule (repo_id, enabled, trigger_mode, sequence_mode, synthesizer_model, token_budget, follow_up_tasks, auto_fix_categories) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, COALESCE($8, ARRAY[]::text[])) \
             ON CONFLICT (repo_id) DO UPDATE SET enabled = EXCLUDED.enabled, trigger_mode = EXCLUDED.trigger_mode, sequence_mode = EXCLUDED.sequence_mode, \
               synthesizer_model = EXCLUDED.synthesizer_model, token_budget = EXCLUDED.token_budget, \
               follow_up_tasks = EXCLUDED.follow_up_tasks,
               auto_fix_categories = COALESCE($8, ai_review_rule.auto_fix_categories), updated_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(config.enabled)
        .bind(config.trigger_mode.as_str())
        .bind(config.sequence_mode.as_str())
        .bind(&config.synthesizer_model)
        .bind(config.token_budget)
        .bind(config.follow_up_tasks)
        .bind(config.auto_fix_categories.as_ref().map(|categories| {
            let mut values: Vec<_> = categories.iter().map(|category| category.as_str()).collect();
            values.sort_unstable();
            values.dedup();
            values
        }))
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to save the AI review rule: {e}")))?;
        sqlx::query("DELETE FROM ai_review_rule_reviewer WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to replace the AI review reviewers: {e}")))?;
        for (index, reviewer) in config.reviewers.iter().enumerate() {
            sqlx::query(
                "INSERT INTO ai_review_rule_reviewer (repo_id, position, model, focus, skills) VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(repo_id.as_uuid())
            .bind(index as i16 + 1)
            .bind(&reviewer.model)
            .bind(&reviewer.focus)
            .bind(&reviewer.skills)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to save an AI review reviewer: {e}")))?;
        }
        tx.commit()
            .await
            .map_err(|e| Error::Other(format!("failed to commit the AI review rule: {e}")))?;
        self.get_rule(repo_id)
            .await?
            .ok_or_else(|| Error::Other("the saved AI review rule cannot be read back".to_owned()))
    }

    async fn observe_title(
        &self,
        repo_id: RepoId,
        mr_id: Uuid,
        marker_present: bool,
    ) -> Result<AiReviewGeneration> {
        self.observe_selection(AiReviewSelection {
            repo_id,
            mr_id,
            trigger_mode: AiReviewTriggerMode::Title,
            selected_tag: marker_present.then_some("AI Review"),
            process_id: None,
            process_version: None,
            active: marker_present,
        })
        .await
    }

    async fn observe_selection(
        &self,
        selection: AiReviewSelection<'_>,
    ) -> Result<AiReviewGeneration> {
        let AiReviewSelection {
            repo_id,
            mr_id,
            trigger_mode,
            selected_tag,
            process_id,
            process_version,
            active,
        } = selection;
        let (generation, marker_present): (i64, bool) = sqlx::query_as(
            "INSERT INTO ai_review_generation (repo_id, mr_id, generation, marker_present, trigger_mode, selected_tag, process_id, process_version) \
             VALUES ($1, $2, CASE WHEN $7 THEN 1 ELSE 0 END, $7, $3, $4, $5, COALESCE($6, 0)) \
             ON CONFLICT (repo_id, mr_id) DO UPDATE SET \
               generation = ai_review_generation.generation + CASE WHEN EXCLUDED.marker_present AND ( \
                 NOT ai_review_generation.marker_present OR \
                 ai_review_generation.trigger_mode <> EXCLUDED.trigger_mode OR \
                 ai_review_generation.selected_tag IS DISTINCT FROM EXCLUDED.selected_tag OR \
                 ai_review_generation.process_id IS DISTINCT FROM EXCLUDED.process_id OR \
                 ai_review_generation.process_version <> EXCLUDED.process_version \
               ) THEN 1 ELSE 0 END, \
               marker_present = EXCLUDED.marker_present, trigger_mode = EXCLUDED.trigger_mode, \
               selected_tag = EXCLUDED.selected_tag, process_id = EXCLUDED.process_id, \
               process_version = EXCLUDED.process_version, updated_at = now() \
             RETURNING generation, marker_present",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(trigger_mode.as_str())
        .bind(selected_tag)
        .bind(process_id)
        .bind(process_version)
        .bind(active)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to record the AI review selection: {e}")))?;
        Ok(AiReviewGeneration {
            generation,
            marker_present,
        })
    }

    async fn enqueue_run(&self, run: NewAiReviewRun<'_>) -> Result<Option<AiReviewRun>> {
        let NewAiReviewRun {
            id,
            repo_id,
            mr_id,
            head_sha,
            base_sha,
            selected_tag,
            process_id,
            process_version,
            generation,
        } = run;
        let row: Option<(Uuid, Uuid, String, String, String, Option<Uuid>, Option<i32>, i16, i64, String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
            "INSERT INTO ai_review_run (id, repo_id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, generation, mr_snapshot) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, \
                 (SELECT jsonb_build_object('title', mr.title, 'description', mr.description, 'task_type', mr.change_intent, 'tags', mr.tags, 'language', COALESCE(org.ai_review_language, 'en')) \
                  FROM merge_request mr JOIN repository repo ON repo.id = mr.target_repo_id \
                  LEFT JOIN organization org ON org.id = repo.org_id WHERE mr.id = $3)) \
             ON CONFLICT (repo_id, mr_id, head_sha, base_sha, generation, selected_tag) WHERE dry_run = false DO NOTHING \
             RETURNING id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, current_stage, generation, state, created_at, updated_at",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(head_sha)
        .bind(base_sha)
        .bind(selected_tag)
        .bind(process_id)
        .bind(process_version)
        .bind(generation)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to enqueue the AI review run: {e}")))?;
        row.map(
            |(
                id,
                mr_id,
                head_sha,
                base_sha,
                selected_tag,
                process_id,
                process_version,
                current_stage,
                generation,
                state,
                created_at,
                updated_at,
            )| {
                Ok(AiReviewRun {
                    id,
                    repo_id,
                    mr_id,
                    head_sha,
                    base_sha,
                    selected_tag,
                    process_id,
                    process_version,
                    current_stage,
                    generation,
                    state: AiReviewRunState::parse(&state)?,
                    created_at,
                    updated_at,
                })
            },
        )
        .transpose()
    }

    async fn enqueue_dry_run(&self, request: ManualAiReviewRerun<'_>) -> Result<AiReviewRun> {
        PostgresAiReviewRuleRepository::enqueue_dry_run(self, request).await
    }

    async fn get_run(&self, id: Uuid) -> Result<Option<AiReviewRun>> {
        let row: Option<(Uuid, Uuid, Uuid, String, String, String, Option<Uuid>, Option<i32>, i16, i64, String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
            "SELECT id, repo_id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, current_stage, generation, state, created_at, updated_at FROM ai_review_run WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the AI review run: {e}")))?;
        row.map(
            |(
                id,
                repo_id,
                mr_id,
                head_sha,
                base_sha,
                selected_tag,
                process_id,
                process_version,
                current_stage,
                generation,
                state,
                created_at,
                updated_at,
            )| {
                Ok(AiReviewRun {
                    id,
                    repo_id: RepoId::new(repo_id),
                    mr_id,
                    head_sha,
                    base_sha,
                    selected_tag,
                    process_id,
                    process_version,
                    current_stage,
                    generation,
                    state: AiReviewRunState::parse(&state)?,
                    created_at,
                    updated_at,
                })
            },
        )
        .transpose()
    }

    async fn claim_run(
        &self,
        repo_id: Option<RepoId>,
        stale_after_seconds: i64,
    ) -> Result<Option<AiReviewRun>> {
        let row: Option<(Uuid, Uuid, Uuid, String, String, String, Option<Uuid>, Option<i32>, i16, i64, String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
            "UPDATE ai_review_run SET state = 'running', updated_at = now() \
             WHERE id = ( \
                 SELECT id FROM ai_review_run \
                 WHERE ($2::uuid IS NULL OR repo_id = $2) \
                   AND (state = 'queued' OR (state = 'running' AND updated_at < now() - ($1::double precision * interval '1 second'))) \
                 ORDER BY created_at LIMIT 1 FOR UPDATE SKIP LOCKED \
             ) \
             RETURNING id, repo_id, mr_id, head_sha, base_sha, selected_tag, process_id, process_version, current_stage, generation, state, created_at, updated_at",
        )
        .bind(stale_after_seconds)
        .bind(repo_id.map(|repo_id| repo_id.as_uuid()))
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to claim an AI review run: {e}")))?;
        row.map(
            |(
                id,
                repo_id,
                mr_id,
                head_sha,
                base_sha,
                selected_tag,
                process_id,
                process_version,
                current_stage,
                generation,
                state,
                created_at,
                updated_at,
            )| {
                Ok(AiReviewRun {
                    id,
                    repo_id: RepoId::new(repo_id),
                    mr_id,
                    head_sha,
                    base_sha,
                    selected_tag,
                    process_id,
                    process_version,
                    current_stage,
                    generation,
                    state: AiReviewRunState::parse(&state)?,
                    created_at,
                    updated_at,
                })
            },
        )
        .transpose()
    }

    async fn cancel_outstanding_runs(
        &self,
        repo_id: RepoId,
        mr_id: Uuid,
        keep_head_sha: Option<&str>,
    ) -> Result<u64> {
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        let updated: Vec<Uuid> = sqlx::query_scalar(
            "UPDATE ai_review_run SET state = 'cancelled', updated_at = now() \
             WHERE repo_id = $1 AND mr_id = $2 AND NOT dry_run AND state IN ('queued', 'running') AND ($3::text IS NULL OR head_sha <> $3) RETURNING id",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(keep_head_sha)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to cancel the AI review runs: {e}")))?;
        cancel_managed_review_tasks(&mut tx, &updated).await?;
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
        Ok(updated.len() as u64)
    }

    async fn cancel_runs_except_identity(
        &self,
        repo_id: RepoId,
        mr_id: Uuid,
        head_sha: &str,
        base_sha: &str,
        generation: i64,
        selected_tag: &str,
    ) -> Result<u64> {
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        let updated: Vec<Uuid> = sqlx::query_scalar(
            "UPDATE ai_review_run SET state = 'cancelled', updated_at = now() \
             WHERE repo_id = $1 AND mr_id = $2 AND NOT dry_run AND state IN ('queued', 'running') \
               AND NOT (head_sha = $3 AND base_sha = $4 AND generation = $5 AND selected_tag = $6) RETURNING id",
        )
        .bind(repo_id.as_uuid())
        .bind(mr_id)
        .bind(head_sha)
        .bind(base_sha)
        .bind(generation)
        .bind(selected_tag)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to cancel superseded AI review runs: {e}")))?;
        cancel_managed_review_tasks(&mut tx, &updated).await?;
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
        Ok(updated.len() as u64)
    }

    async fn set_run_state(
        &self,
        id: Uuid,
        expected: Option<AiReviewRunState>,
        next: AiReviewRunState,
    ) -> Result<bool> {
        let mut tx = self.pool.begin().await.map_err(|error| Error::Other(error.to_string()))?;
        let updated: Vec<Uuid> = sqlx::query_scalar(
            "UPDATE ai_review_run SET state = $2, updated_at = now() WHERE id = $1 AND ($3::text IS NULL OR state = $3) RETURNING id",
        )
        .bind(id)
        .bind(next.as_str())
        .bind(expected.map(|state| state.as_str()))
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to move the AI review run: {e}")))?;
        if next == AiReviewRunState::Failed && !updated.is_empty() {
            sqlx::query("UPDATE ai_review_block_task SET status = 'failed', updated_at = now()
                         WHERE run_id = ANY($1) AND status = 'running'")
                .bind(&updated).execute(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to mark stopped review blocks: {error}")))?;
        }
        if matches!(next, AiReviewRunState::Cancelled | AiReviewRunState::Failed) {
            cancel_managed_review_tasks(&mut tx, &updated).await?;
        }
        tx.commit().await.map_err(|error| Error::Other(error.to_string()))?;
        Ok(!updated.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MergeRequestRepository;

    #[test]
    fn conditions_select_specialists_for_changed_paths_and_requirements() {
        let context = AiReviewConditionContext {
            task_type: None,
            changed_paths: &["db/changelogs/0262-example.sql"],
            requirements: &["REQ-AWA-001".to_owned()].into_iter().collect(),
            tag: "review",
            tags: &[],
            saved_branches: &Default::default(),
            outcomes: &Default::default(),
            finding_counts: &Default::default(),
        };
        assert!(AiReviewCondition::ChangedPath { prefix: "db/changelogs".into() }.matches(&context));
        assert!(!AiReviewCondition::ChangedPath { prefix: "db/change".into() }.matches(&context));
        assert!(AiReviewCondition::Requirement { id: "REQ-AWA-001".into() }.matches(&context));
        assert!(!AiReviewCondition::Requirement { id: "REQ-AWA-002".into() }.matches(&context));
    }

    #[test]
    fn tree_selects_first_matching_case_and_records_skipped_paths() {
        let first_id = Uuid::new_v4();
        let fallback_id = Uuid::new_v4();
        let block = AiReviewBlock::Branch {
            cases: vec![AiReviewBranchCase {
                condition: AiReviewCondition::Tag {
                    value: "review".to_owned(),
                },
                block: AiReviewBlock::Stage {
                    id: first_id,
                    reviewers: AiReviewProcessStage {
                        profiles: vec![Uuid::new_v4()],
                        mode: AiReviewSequenceMode::Parallel,
                    },
                    supervisor_profile_id: Uuid::new_v4(),
                },
            }],
            default: Box::new(AiReviewBlock::Stage {
                id: fallback_id,
                reviewers: AiReviewProcessStage {
                    profiles: vec![Uuid::new_v4()],
                    mode: AiReviewSequenceMode::Parallel,
                },
                supervisor_profile_id: Uuid::new_v4(),
            }),
        };
        let outcomes = std::collections::HashMap::new();
        let finding_counts = std::collections::HashMap::new();
        let context = AiReviewConditionContext {
            task_type: None,
            changed_paths: &[],
            requirements: &Default::default(),
            tag: "review",
            tags: &[],
            saved_branches: &Default::default(),
            outcomes: &outcomes,
            finding_counts: &finding_counts,
        };
        let selection = block.selected_stages(&context);
        assert_eq!(selection.stages.len(), 1);
        assert_eq!(selection.stages[0].1, first_id);
        assert_eq!(selection.skipped_paths, vec![vec![1]]);
        assert_eq!(selection.branch_selections, vec![(vec![], Some(0))]);
    }

    #[test]
    fn task_type_uses_explicit_intent_and_defaults_when_absent() {
        let stage = || {
            let id = Uuid::new_v4();
            (
                id,
                AiReviewBlock::Stage {
                    id,
                    reviewers: AiReviewProcessStage {
                        profiles: vec![Uuid::new_v4()],
                        mode: AiReviewSequenceMode::Parallel,
                    },
                    supervisor_profile_id: Uuid::new_v4(),
                },
            )
        };
        let (selected_id, _) = stage();
        let (default_id, default) = stage();
        let tree = AiReviewBlock::Sequence {
            blocks: vec![
                AiReviewBlock::Branch {
                    cases: vec![AiReviewBranchCase {
                        condition: AiReviewCondition::TaskType {
                            value: "bugfix".to_owned(),
                        },
                        block: AiReviewBlock::Stage {
                            id: selected_id,
                            reviewers: AiReviewProcessStage {
                                profiles: vec![Uuid::new_v4()],
                                mode: AiReviewSequenceMode::Parallel,
                            },
                            supervisor_profile_id: Uuid::new_v4(),
                        },
                    }],
                    default: Box::new(default),
                },
                stage().1,
            ],
        };
        let outcomes = std::collections::HashMap::new();
        let finding_counts = std::collections::HashMap::new();
        let context = AiReviewConditionContext {
            task_type: Some("bugfix"),
            changed_paths: &[],
            requirements: &Default::default(),
            tag: "review",
            tags: &[],
            saved_branches: &Default::default(),
            outcomes: &outcomes,
            finding_counts: &finding_counts,
        };
        let selected = tree.selected_stages(&context);
        assert_eq!(selected.stages[0].1, selected_id);
        let no_intent = AiReviewConditionContext {
            task_type: None,
            ..context
        };
        let fallback = tree.selected_stages(&no_intent);
        assert_eq!(fallback.stages[0].1, default_id);
        assert_eq!(fallback.skipped_paths, vec![vec![0, 0]]);

        let saved = std::collections::HashMap::from([(vec![0], 0)]);
        let resumed = tree.selected_stages(&AiReviewConditionContext {
            saved_branches: &saved,
            ..no_intent
        });
        assert_eq!(resumed, selected);

    }

    #[test]
    fn stage_outcome_branch_waits_for_durable_outcome() {
        let make_stage = |id| AiReviewBlock::Stage {
            id,
            reviewers: AiReviewProcessStage {
                profiles: vec![Uuid::new_v4()],
                mode: AiReviewSequenceMode::Parallel,
            },
            supervisor_profile_id: Uuid::new_v4(),
        };
        let previous_id = Uuid::new_v4();
        let selected_id = Uuid::new_v4();
        let tree = AiReviewBlock::Sequence {
            blocks: vec![
                make_stage(previous_id),
                AiReviewBlock::Branch {
                    cases: vec![AiReviewBranchCase {
                        condition: AiReviewCondition::StageOutcome {
                            stage_id: previous_id,
                            is: "completed".to_owned(),
                        },
                        block: make_stage(selected_id),
                    }],
                    default: Box::new(make_stage(Uuid::new_v4())),
                },
                make_stage(Uuid::new_v4()),
            ],
        };
        let outcomes = std::collections::HashMap::new();
        let finding_counts = std::collections::HashMap::new();
        let pending = tree.selected_stages(&AiReviewConditionContext {
            task_type: None,
            changed_paths: &[],
            requirements: &Default::default(),
            tag: "review",
            tags: &[],
            saved_branches: &Default::default(),
            outcomes: &outcomes,
            finding_counts: &finding_counts,
        });
        assert_eq!(pending.stages.len(), 1);
        assert!(pending.pending_branch);
        assert!(pending.skipped_paths.is_empty());

        let outcomes = [(previous_id, "completed".to_owned())].into();
        let ready = tree.selected_stages(&AiReviewConditionContext {
            task_type: None,
            changed_paths: &[],
            requirements: &Default::default(),
            tag: "review",
            tags: &[],
            saved_branches: &Default::default(),
            outcomes: &outcomes,
            finding_counts: &finding_counts,
        });
        assert!(!ready.pending_branch);
        assert_eq!(ready.stages[1].1, selected_id);
    }

    #[test]
    fn tree_rejects_conditions_with_unknown_stage_ids() {
        let stage = || AiReviewBlock::Stage {
            id: Uuid::new_v4(),
            reviewers: AiReviewProcessStage {
                profiles: vec![Uuid::new_v4()],
                mode: AiReviewSequenceMode::Parallel,
            },
            supervisor_profile_id: Uuid::new_v4(),
        };
        let block = AiReviewBlock::Sequence {
            blocks: vec![
                AiReviewBlock::Branch {
                    cases: vec![AiReviewBranchCase {
                        condition: AiReviewCondition::StageOutcome {
                            stage_id: Uuid::new_v4(),
                            is: "completed".to_owned(),
                        },
                        block: stage(),
                    }],
                    default: Box::new(stage()),
                },
                stage(),
            ],
        };
        assert!(block.validate().is_err());
    }

    #[test]
    fn tree_rejects_outcome_conditions_that_depend_on_a_future_stage() {
        let make_stage = |id| AiReviewBlock::Stage {
            id,
            reviewers: AiReviewProcessStage {
                profiles: vec![Uuid::new_v4()],
                mode: AiReviewSequenceMode::Parallel,
            },
            supervisor_profile_id: Uuid::new_v4(),
        };
        let future_id = Uuid::new_v4();
        let tree = AiReviewBlock::Sequence {
            blocks: vec![
                AiReviewBlock::Branch {
                    cases: vec![AiReviewBranchCase {
                        condition: AiReviewCondition::StageOutcome {
                            stage_id: future_id,
                            is: "completed".to_owned(),
                        },
                        block: make_stage(Uuid::new_v4()),
                    }],
                    default: Box::new(make_stage(Uuid::new_v4())),
                },
                make_stage(future_id),
                make_stage(Uuid::new_v4()),
            ],
        };
        assert!(tree.validate().is_err());
    }

    #[test]
    fn branch_tree_serializes_cases_as_named_objects() {
        let block = AiReviewBlock::Branch {
            cases: vec![AiReviewBranchCase {
                condition: AiReviewCondition::Tag {
                    value: "review".to_owned(),
                },
                block: AiReviewBlock::Sequence {
                    blocks: vec![AiReviewBlock::Stage {
                        id: Uuid::nil(),
                        reviewers: AiReviewProcessStage {
                            profiles: vec![Uuid::nil()],
                            mode: AiReviewSequenceMode::Parallel,
                        },
                        supervisor_profile_id: Uuid::nil(),
                    }],
                },
            }],
            default: Box::new(AiReviewBlock::Parallel {
                blocks: vec![AiReviewBlock::Stage {
                    id: Uuid::new_v4(),
                    reviewers: AiReviewProcessStage {
                        profiles: vec![Uuid::new_v4()],
                        mode: AiReviewSequenceMode::Sequential,
                    },
                    supervisor_profile_id: Uuid::new_v4(),
                }],
            }),
        };
        let value = serde_json::to_value(&block).unwrap();
        assert!(value["cases"][0]["condition"].is_object());
        assert!(value["cases"][0]["block"].is_object());
        assert_eq!(
            serde_json::from_value::<AiReviewBlock>(value).unwrap(),
            block
        );
    }

    #[test]
    fn terminal_parallel_paths_require_a_shared_synthesis_stage() {
        let stage = || AiReviewBlock::Stage {
            id: Uuid::new_v4(),
            reviewers: AiReviewProcessStage {
                profiles: vec![Uuid::new_v4()],
                mode: AiReviewSequenceMode::Parallel,
            },
            supervisor_profile_id: Uuid::new_v4(),
        };
        let parallel = AiReviewBlock::Parallel {
            blocks: vec![stage(), stage()],
        };
        let outcomes = std::collections::HashMap::new();
        let finding_counts = std::collections::HashMap::new();
        let selection = parallel.selected_stages(&AiReviewConditionContext {
            task_type: None,
            changed_paths: &[],
            requirements: &Default::default(),
            tag: "review",
            tags: &[],
            saved_branches: &Default::default(),
            outcomes: &outcomes,
            finding_counts: &finding_counts,
        });
        let frontier = parallel.execution_frontier(&selection, &std::collections::HashMap::new());
        assert_eq!(frontier.ready_paths, vec![vec![0], vec![1]]);
        assert!(!frontier.complete);
        assert!(parallel.validate().is_err());
        AiReviewBlock::Sequence {
            blocks: vec![parallel, stage()],
        }
        .validate()
        .unwrap();
    }

    #[test]
    fn execution_frontier_runs_parallel_children_then_the_sequence_tail() {
        let stage = || AiReviewBlock::Stage {
            id: Uuid::new_v4(),
            reviewers: AiReviewProcessStage {
                profiles: vec![Uuid::new_v4()],
                mode: AiReviewSequenceMode::Parallel,
            },
            supervisor_profile_id: Uuid::new_v4(),
        };
        let tree = AiReviewBlock::Sequence {
            blocks: vec![
                AiReviewBlock::Parallel {
                    blocks: vec![stage(), stage()],
                },
                stage(),
            ],
        };
        let outcomes = std::collections::HashMap::new();
        let finding_counts = std::collections::HashMap::new();
        let selection = tree.selected_stages(&AiReviewConditionContext {
            task_type: None,
            changed_paths: &[],
            requirements: &Default::default(),
            tag: "review",
            tags: &[],
            saved_branches: &Default::default(),
            outcomes: &outcomes,
            finding_counts: &finding_counts,
        });
        let mut statuses = std::collections::HashMap::new();
        let frontier = tree.execution_frontier(&selection, &statuses);
        assert_eq!(frontier.ready_paths, vec![vec![0, 0], vec![0, 1]]);
        statuses.insert(vec![0, 0], "done".to_owned());
        assert_eq!(
            tree.execution_frontier(&selection, &statuses).ready_paths,
            vec![vec![0, 1]]
        );
        statuses.insert(vec![0, 1], "done".to_owned());
        assert_eq!(
            tree.execution_frontier(&selection, &statuses).ready_paths,
            vec![vec![1]]
        );
        statuses.insert(vec![1], "done".to_owned());
        let complete = tree.execution_frontier(&selection, &statuses);
        assert!(complete.complete);
        assert!(complete.ready_paths.is_empty());
    }

    async fn make_repo(pool: &PgPool) -> RepoId {
        let id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(id.as_uuid())
            .bind(format!("repo-{id}"))
            .bind(format!("/tmp/repo-{id}"))
            .execute(pool)
            .await
            .unwrap();
        id
    }

    async fn make_mr(pool: &PgPool, repo_id: RepoId) -> Uuid {
        let id = Uuid::new_v4();
        let merge_requests = crate::PostgresMergeRequestRepository::new(pool.clone());
        merge_requests
            .create(
                id,
                repo_id,
                "master",
                repo_id,
                &format!("feature-{id}"),
                "Review me",
                "",
                "alice",
                false,
                None,
            )
            .await
            .unwrap();
        id
    }

    #[tokio::test]
    async fn dry_run_is_idempotent_and_does_not_occupy_the_published_run_identity() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let rules = PostgresAiReviewRuleRepository::new(pool.clone());
        let head = "b".repeat(40);
        let base = "a".repeat(40);
        let request = |id| ManualAiReviewRerun {
            id,
            repo_id,
            mr_id,
            idempotency_key: "preview-1",
            trigger_mode: AiReviewTriggerMode::Tags,
            head_sha: &head,
            base_sha: &base,
            selected_tag: "security",
            process_id: None,
            process_version: None,
        };
        let preview = rules
            .enqueue_dry_run(request(Uuid::new_v4()))
            .await
            .unwrap();
        let repeated = rules
            .enqueue_dry_run(request(Uuid::new_v4()))
            .await
            .unwrap();
        assert_eq!(preview.id, repeated.id);
        assert_eq!(preview.generation, repeated.generation);
        let dry_run: bool = sqlx::query_scalar("SELECT dry_run FROM ai_review_run WHERE id = $1")
            .bind(preview.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(dry_run);
        assert!(
            rules
                .enqueue_run(NewAiReviewRun {
                    id: Uuid::new_v4(),
                    repo_id,
                    mr_id,
                    head_sha: &head,
                    base_sha: &base,
                    selected_tag: "security",
                    process_id: None,
                    process_version: None,
                    generation: preview.generation,
                })
                .await
                .unwrap()
                .is_some()
        );
    }

    fn config() -> AiReviewRuleConfig {
        AiReviewRuleConfig {
            enabled: true,
            trigger_mode: AiReviewTriggerMode::Title,
            sequence_mode: AiReviewSequenceMode::Sequential,
            synthesizer_model: Some("synth".to_owned()),
            token_budget: Some(10_000),
            follow_up_tasks: false,
            auto_fix_categories: None,
            reviewers: vec![
                NewAiReviewReviewer {
                    model: "opus".to_owned(),
                    focus: "correctness".to_owned(),
                    skills: vec!["review".to_owned()],
                },
                NewAiReviewReviewer {
                    model: "sonnet".to_owned(),
                    focus: "tests".to_owned(),
                    skills: vec![],
                },
            ],
        }
    }

    #[tokio::test]
    async fn a_repository_without_a_rule_is_disabled_and_saving_round_trips_it() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let rules = PostgresAiReviewRuleRepository::new(pool);

        assert_eq!(
            rules.get_rule(repo_id).await.unwrap(),
            None,
            "the default state is no configured rule, which is disabled"
        );

        let saved = rules.save_rule(repo_id, config()).await.unwrap();
        assert!(saved.enabled);
        assert!(saved.auto_fix_categories.is_empty());
        assert_eq!(saved.sequence_mode, AiReviewSequenceMode::Sequential);
        assert_eq!(saved.synthesizer_model.as_deref(), Some("synth"));
        assert_eq!(saved.token_budget, Some(10_000));
        assert_eq!(
            saved
                .reviewers
                .iter()
                .map(|r| r.position)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );

        let mut disabled = config();
        disabled.enabled = false;
        disabled.synthesizer_model = None;
        disabled.token_budget = None;
        disabled.reviewers.truncate(1);
        let saved = rules.save_rule(repo_id, disabled).await.unwrap();
        assert!(
            !saved.enabled,
            "a rule may be saved disabled until someone turns it on"
        );
        assert_eq!(
            saved.reviewers.len(),
            1,
            "saving replaces the whole reviewer list"
        );
    }

    #[tokio::test]
    async fn auto_fix_is_opt_in_per_category_and_legacy_writes_preserve_the_policy() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let rules = PostgresAiReviewRuleRepository::new(pool);

        let saved = rules.save_rule(repo_id, config()).await.unwrap();
        assert!(saved.auto_fix_categories.is_empty());

        let mut opt_in = config();
        opt_in.auto_fix_categories = Some(vec![AiReviewFindingCategory::Correctness]);
        let saved = rules.save_rule(repo_id, opt_in).await.unwrap();
        assert_eq!(saved.auto_fix_categories, vec![AiReviewFindingCategory::Correctness]);

        let saved = rules.save_rule(repo_id, config()).await.unwrap();
        assert_eq!(saved.auto_fix_categories, vec![AiReviewFindingCategory::Correctness]);

        let mut opt_out = config();
        opt_out.auto_fix_categories = Some(Vec::new());
        let saved = rules.save_rule(repo_id, opt_out).await.unwrap();
        assert!(saved.auto_fix_categories.is_empty());
    }

    #[tokio::test]
    async fn saving_refuses_more_than_five_reviewers_and_an_enabled_rule_without_a_budget() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let rules = PostgresAiReviewRuleRepository::new(pool);

        let mut too_many = config();
        too_many.reviewers = (0..=MAX_REVIEWERS)
            .map(|_| NewAiReviewReviewer {
                model: "m".to_owned(),
                focus: String::new(),
                skills: vec![],
            })
            .collect();
        assert!(matches!(
            rules.save_rule(repo_id, too_many).await,
            Err(Error::InvalidInput(_))
        ));

        let mut no_budget = config();
        no_budget.token_budget = None;
        assert!(matches!(
            rules.save_rule(repo_id, no_budget).await,
            Err(Error::InvalidInput(_))
        ));
    }

    #[tokio::test]
    async fn generation_increases_only_when_the_marker_turns_on() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let rules = PostgresAiReviewRuleRepository::new(pool);

        assert_eq!(
            rules.observe_title(repo_id, mr_id, false).await.unwrap(),
            AiReviewGeneration {
                generation: 0,
                marker_present: false
            }
        );
        assert_eq!(
            rules
                .observe_title(repo_id, mr_id, false)
                .await
                .unwrap()
                .generation,
            0
        );
        assert_eq!(
            rules.observe_title(repo_id, mr_id, true).await.unwrap(),
            AiReviewGeneration {
                generation: 1,
                marker_present: true
            }
        );
        assert_eq!(
            rules
                .observe_title(repo_id, mr_id, true)
                .await
                .unwrap()
                .generation,
            1,
            "staying present is not a new generation"
        );
        assert_eq!(
            rules
                .observe_title(repo_id, mr_id, false)
                .await
                .unwrap()
                .generation,
            1,
            "removing the marker does not consume a generation"
        );
        assert_eq!(
            rules
                .observe_title(repo_id, mr_id, true)
                .await
                .unwrap()
                .generation,
            2,
            "adding it back is a new generation"
        );
    }

    #[tokio::test]
    async fn the_same_run_identity_is_enqueued_once_at_the_database() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let rules = PostgresAiReviewRuleRepository::new(pool);
        let generation = rules
            .observe_title(repo_id, mr_id, true)
            .await
            .unwrap()
            .generation;
        let head = "a".repeat(40);

        let first = rules
            .enqueue_run(NewAiReviewRun {
                id: Uuid::new_v4(),
                repo_id,
                mr_id,
                head_sha: &head,
                base_sha: "base",
                selected_tag: "AI Review",
                process_id: None,
                process_version: None,
                generation,
            })
            .await
            .unwrap();
        let duplicate = rules
            .enqueue_run(NewAiReviewRun {
                id: Uuid::new_v4(),
                repo_id,
                mr_id,
                head_sha: &head,
                base_sha: "base",
                selected_tag: "AI Review",
                process_id: None,
                process_version: None,
                generation,
            })
            .await
            .unwrap();
        assert!(first.is_some());
        assert_eq!(
            duplicate, None,
            "a re-delivered event or restart must not create a second run for the same identity"
        );

        let next_generation = rules
            .observe_title(repo_id, mr_id, true)
            .await
            .unwrap()
            .generation;
        assert!(
            rules
                .enqueue_run(NewAiReviewRun {
                    id: Uuid::new_v4(),
                    repo_id,
                    mr_id,
                    head_sha: &head,
                    base_sha: "base",
                    selected_tag: "AI Review",
                    process_id: None,
                    process_version: None,
                    generation: next_generation + 1,
                })
                .await
                .unwrap()
                .is_some(),
            "a new generation is a new work identity"
        );

        let unseen_mr = make_mr(&rules.pool, repo_id).await;
        assert!(
            rules
                .enqueue_run(NewAiReviewRun {
                    id: Uuid::new_v4(),
                    repo_id,
                    mr_id: unseen_mr,
                    head_sha: &head,
                    base_sha: "base",
                    selected_tag: "AI Review",
                    process_id: None,
                    process_version: None,
                    generation: 1,
                })
                .await
                .is_err(),
            "a run must name a generation the repository has already observed"
        );
    }

    #[tokio::test]
    async fn run_state_moves_by_compare_and_swap() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_mr(&pool, repo_id).await;
        let rules = PostgresAiReviewRuleRepository::new(pool);
        let generation = rules
            .observe_title(repo_id, mr_id, true)
            .await
            .unwrap()
            .generation;
        let run = rules
            .enqueue_run(NewAiReviewRun {
                id: Uuid::new_v4(),
                repo_id,
                mr_id,
                head_sha: &"b".repeat(40),
                base_sha: &"a".repeat(40),
                selected_tag: "AI Review",
                process_id: None,
                process_version: None,
                generation,
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run.state, AiReviewRunState::Queued);

        assert!(
            rules
                .set_run_state(
                    run.id,
                    Some(AiReviewRunState::Queued),
                    AiReviewRunState::Running
                )
                .await
                .unwrap()
        );
        assert!(
            !rules
                .set_run_state(
                    run.id,
                    Some(AiReviewRunState::Queued),
                    AiReviewRunState::Running
                )
                .await
                .unwrap(),
            "the second scheduler sees the state already moved"
        );
        assert_eq!(
            rules.get_run(run.id).await.unwrap().unwrap().state,
            AiReviewRunState::Running
        );
    }

    #[tokio::test]
    async fn review_process_schema_is_applied_by_registered_migrations() {
        let pool = test_support::ephemeral_db_pool().await;
        let exists: bool =
            sqlx::query_scalar("SELECT to_regclass('public.ai_review_process') IS NOT NULL")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(
            exists,
            "the registered migration chain must create ai_review_process"
        );
    }

    #[tokio::test]
    async fn review_process_round_trips_ordered_stages_for_organization_and_repository() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let org_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug) VALUES ($1, 'Review', $2)")
            .bind(org_id)
            .bind(format!("review_{}", &org_id.simple().to_string()[..8]))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1")
            .bind(repo_id.as_uuid())
            .bind(org_id)
            .execute(&pool)
            .await
            .unwrap();
        let profile = sqlx::query_scalar::<_, Uuid>("INSERT INTO catalog_entity (org_id, kind, slug, current_version, created_by) VALUES ($1, 'profile', $2, 1, 'test') RETURNING id")
            .bind(org_id).bind(format!("reviewer-{}", &org_id.simple().to_string()[..8])).fetch_one(&pool).await.unwrap();
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, '{}'::jsonb, 'test')")
            .bind(profile).execute(&pool).await.unwrap();
        let repo = PostgresAiReviewRuleRepository::new(pool.clone());
        let saved = repo
            .save_process(AiReviewProcessConfig {
                policy: AiReviewProcessPolicy {
                    follow_up_tasks: true,
                    auto_fix_categories: vec![AiReviewFindingCategory::Correctness],
                },
                preflight: Some(AiReviewPreflight {
                    image: "validation-image".into(),
                    tasks: vec!["lint".into(), "trace".into()],
                }),
                org_id: Some(org_id),
                repo_id: None,
                tag: "AI Review".into(),
                stages: vec![
                    AiReviewProcessStage {
                        profiles: vec![profile],
                        mode: AiReviewSequenceMode::Parallel,
                    },
                    AiReviewProcessStage {
                        profiles: vec![profile],
                        mode: AiReviewSequenceMode::Sequential,
                    },
                ],
                tree: None,
                supervisor_profile_id: profile,
                updated_by: "tester".into(),
            })
            .await
            .unwrap();
        assert_eq!(
            repo.list_processes(Some(org_id), None).await.unwrap(),
            vec![saved.clone()]
        );
        let tags = vec![saved.tag.clone()];
        let current_policy = |version| {
            sqlx::query_scalar::<_, Option<serde_json::Value>>(
                "SELECT ai_review_current_process_policy($1, $2, $3, $4, $5)",
            )
            .bind(repo_id.as_uuid()).bind(&tags).bind(saved.id).bind(version).bind(&saved.tag)
            .fetch_one(&pool)
        };
        assert_eq!(current_policy(saved.version).await.unwrap().unwrap(), serde_json::json!({
            "follow_up_tasks": true, "auto_fix_categories": ["correctness"]
        }));
        let updated = repo
            .save_process(AiReviewProcessConfig {
                policy: Default::default(),
                preflight: None,
                org_id: Some(org_id),
                repo_id: None,
                tag: "AI Review".into(),
                stages: vec![AiReviewProcessStage {
                    profiles: vec![profile],
                    mode: AiReviewSequenceMode::Sequential,
                }],
                tree: None,
                supervisor_profile_id: profile,
                updated_by: "editor".into(),
            })
            .await
            .unwrap();
        assert_eq!(
            updated.id, saved.id,
            "editing a tag updates its process instead of creating a duplicate"
        );
        assert_eq!(updated.version, 2, "editing a process appends a version");
        assert!(updated.preflight.is_none());
        let pinned = repo.get_process_version(saved.id, saved.version).await.unwrap().unwrap();
        assert_eq!(pinned.preflight, saved.preflight);
        assert_eq!(pinned.policy, saved.policy);
        assert!(current_policy(saved.version).await.unwrap().is_none());
        assert_eq!(updated.policy, AiReviewProcessPolicy::default());


        assert_eq!(updated.updated_by, "editor");
        assert_eq!(
            updated.stages,
            vec![AiReviewProcessStage {
                profiles: vec![profile],
                mode: AiReviewSequenceMode::Sequential
            }]
        );
        assert_eq!(
            repo.list_processes(Some(org_id), None).await.unwrap(),
            vec![updated]
        );
        let history_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM ai_review_process_history WHERE process_id = $1",
        )
        .bind(saved.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            history_count, 2,
            "each saved version leaves an audit snapshot"
        );
        assert!(
            repo.list_processes(None, Some(repo_id))
                .await
                .unwrap()
                .is_empty()
        );

        // Exercise the registered migration against legacy rows inserted after test setup.
        // All DDL and data changes remain inside the test transaction.
        let unconfigured = make_repo(&pool).await;
        let disabled = make_repo(&pool).await;
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1")
            .bind(disabled.as_uuid()).bind(org_id).execute(&mut *tx).await.unwrap();
        sqlx::query(
            "INSERT INTO ai_review_rule (repo_id, enabled, trigger_mode, synthesizer_model,
                token_budget, follow_up_tasks, auto_fix_categories)
             SELECT id, id <> $3, 'tags', 'test', 1000, true, ARRAY['correctness'] FROM repository
             WHERE id IN ($1, $2, $3)",
        )
        .bind(repo_id.as_uuid()).bind(unconfigured.as_uuid()).bind(disabled.as_uuid())
        .execute(&mut *tx).await.unwrap();
        sqlx::raw_sql(
            "DROP FUNCTION ai_review_current_process_policy(UUID, TEXT[], UUID, INTEGER, TEXT);
             DROP FUNCTION ai_review_selected_process(UUID, TEXT[])",
        ).execute(&mut *tx).await.unwrap();
        sqlx::raw_sql(include_str!("../../../db/changelogs/0284-ai-review-process-fix-policy.sql"))
            .execute(&mut *tx).await.unwrap();

        let overrides: std::collections::HashMap<Uuid, serde_json::Value> = sqlx::query_as(
            "SELECT process.repo_id, history.config->'policy'
             FROM ai_review_process process JOIN ai_review_process_history history
                  ON history.process_id = process.id AND history.version = process.version
             WHERE process.repo_id IN ($1, $2, $3)",
        )
        .bind(repo_id.as_uuid()).bind(unconfigured.as_uuid()).bind(disabled.as_uuid())
        .fetch_all(&mut *tx).await.unwrap().into_iter().collect();
        assert_eq!(overrides, std::collections::HashMap::from([
            (repo_id.as_uuid(), serde_json::json!({"follow_up_tasks": true, "auto_fix_categories": ["correctness"]})),
            (disabled.as_uuid(), serde_json::json!({"follow_up_tasks": false, "auto_fix_categories": ["correctness"]})),
        ]));
        tx.rollback().await.unwrap();
    }
}
