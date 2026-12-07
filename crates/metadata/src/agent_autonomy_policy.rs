//! S4 `agent-autonomy-policy` (REQ-AAU-001): resolve the human-approval mode
//! across the existing Deployment -> Organization -> Repository -> Task
//! inheritance. The mode is a policy setting, not an authorization grant:
//! `autonomy_mandatory` makes an upper level's value a ceiling lower levels
//! cannot loosen; a task tag can only tighten the result.

use common::{Error, RepoId, Result};
use sqlx::PgPool;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutonomyMode {
    StrictControl,
    StandardEngineeringAutonomy,
}

impl AutonomyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StrictControl => "strict_control",
            Self::StandardEngineeringAutonomy => "standard_engineering_autonomy",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "strict_control" => Some(Self::StrictControl),
            "standard_engineering_autonomy" => Some(Self::StandardEngineeringAutonomy),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutonomySource {
    Repository,
    Organization(String),
    Deployment,
    Task,
    Default,
}

impl AutonomySource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Repository => "repository",
            Self::Organization(_) => "organization",
            Self::Deployment => "deployment",
            Self::Task => "task",
            Self::Default => "default",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAutonomyPolicy {
    pub mode: AutonomyMode,
    pub source: AutonomySource,
    pub source_org_path: Option<String>,
    /// True when the value comes from a mandatory upper level rather than
    /// being only the selected default.
    pub mandatory: bool,
}

/// The task tag that may only tighten a resolved policy.
pub const TASK_AUTONOMY_TAG_PREFIX: &str = "autonomy:";

fn task_mode(tags: &[String]) -> Option<AutonomyMode> {
    tags.iter()
        .find_map(|tag| tag.strip_prefix(TASK_AUTONOMY_TAG_PREFIX))
        .and_then(AutonomyMode::parse)
}

type AutonomyPolicyRow = (Option<String>, bool, String, Option<String>, bool);

/// Resolve the effective mode for one repository. `default_mode` is the
/// deployment-level fallback (Strict when no deployment override exists).
pub async fn resolve_for(
    pool: &PgPool,
    repo_id: RepoId,
    task_tags: &[String],
    default_mode: AutonomyMode,
    default_mandatory: bool,
) -> Result<ResolvedAutonomyPolicy> {
    let row: Option<AutonomyPolicyRow> = sqlx::query_as(
        "SELECT r.autonomy_mode, r.autonomy_mandatory, ro.path::text, ro.autonomy_mode, ro.autonomy_mandatory \
         FROM repository r JOIN organization ro ON ro.id = r.org_id WHERE r.id = $1",
    )
    .bind(repo_id.as_uuid())
    .fetch_optional(pool)
    .await
    .map_err(|error| Error::Other(format!("failed to resolve agent autonomy policy: {error}")))?;
    let Some((repo_mode, repo_mandatory, org_path, org_mode, org_mandatory)) = row else {
        return Err(Error::NotFound("repository not found".into()));
    };

    let ancestors: Vec<(String, Option<String>, bool)> = sqlx::query_as(
        "SELECT o.path::text, o.autonomy_mode, o.autonomy_mandatory \
         FROM repository r \
         JOIN organization ro ON ro.id = r.org_id \
         JOIN organization o ON o.path @> ro.path AND o.repo_id IS NULL \
         WHERE r.id = $1 AND (o.autonomy_mode IS NOT NULL OR o.autonomy_mandatory) \
         ORDER BY nlevel(o.path) DESC",
    )
    .bind(repo_id.as_uuid())
    .fetch_all(pool)
    .await
    .map_err(|error| Error::Other(format!("failed to inspect autonomy ancestors: {error}")))?;

    // Selected default: repository, then nearest ancestor, then deployment.
    let (mut selected, mut source, mut source_path) = if let Some(mode) = repo_mode.as_deref().and_then(AutonomyMode::parse) {
        (mode, AutonomySource::Repository, None)
    } else if let Some((path, mode, _)) = ancestors
        .iter()
        .find_map(|(path, mode, _)| mode.as_deref().and_then(AutonomyMode::parse).map(|mode| (path, mode, ())))
    {
        (mode, AutonomySource::Organization(path.clone()), Some(path.clone()))
    } else {
        (default_mode, AutonomySource::Deployment, None)
    };
    if repo_mode.is_none() && org_mode.as_deref().and_then(AutonomyMode::parse).is_some() {
        // The repository's own organization is the nearest ancestor; the
        // query above already includes it, but keep this explicit for the
        // mandatory check below.
        source_path = Some(org_path.clone());
    }

    // Mandatory strict at any upper level (or the deployment default) is a
    // ceiling: no lower level may turn it into Standard.
    let mandatory_strict = repo_mandatory && repo_mode.as_deref() == Some("strict_control")
        || ancestors.iter().any(|(_, mode, mandatory)| *mandatory && mode.as_deref() == Some("strict_control"))
        || (default_mandatory && default_mode == AutonomyMode::StrictControl);
    let mandatory_source = if repo_mandatory && repo_mode.as_deref() == Some("strict_control") {
        Some(AutonomySource::Repository)
    } else if let Some((path, _, _)) = ancestors
        .iter()
        .find(|(_, mode, mandatory)| *mandatory && mode.as_deref() == Some("strict_control"))
    {
        Some(AutonomySource::Organization(path.clone()))
    } else if default_mandatory && default_mode == AutonomyMode::StrictControl {
        Some(AutonomySource::Deployment)
    } else {
        None
    };

    if let Some(task) = task_mode(task_tags) {
        // A task can only tighten: Strict always wins; Standard cannot lift
        // a mandatory Strict ceiling.
        if task == AutonomyMode::StrictControl || !mandatory_strict {
            selected = task;
            source = AutonomySource::Task;
            source_path = None;
        }
    }
    if mandatory_strict {
        let mandatory_source = mandatory_source.unwrap_or(AutonomySource::Deployment);
        let path = match &mandatory_source {
            AutonomySource::Organization(path) => Some(path.clone()),
            _ => None,
        };
        return Ok(ResolvedAutonomyPolicy { mode: AutonomyMode::StrictControl, source: mandatory_source, source_org_path: path, mandatory: true });
    }

    // `org_mode`/`org_mandatory` are already represented in `ancestors`; keep
    // the tuple fields read to make the query shape explicit.
    let _ = (org_mode, org_mandatory);
    Ok(ResolvedAutonomyPolicy { mode: selected, source, source_org_path: source_path, mandatory: false })
}
