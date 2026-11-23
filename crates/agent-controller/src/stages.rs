//! agent-coding-iteration REQ-ACI-018: the generic executor of a
//! `ProcessDefinition`'s stage list.
//!
//! The executor walks the list in document order. It never names a stage:
//! a `platform` stage is looked up in the primitive registry
//! ([`PlatformPrimitive`]) and handed to the host as an enum value, a
//! `model` stage is handed over as the document's own [`ProcessStage`]. What a
//! stage *does* is the host's business; which stages exist and in which order
//! is the document's.

use crate::{ProcessDefinition, ProcessStage, ProcessStageKind};

/// Version of the primitive registry, separate from any process document
/// (REQ-ACI-018): a document version says which primitives run in which
/// order, this says what a primitive of that name means. Bump it when a
/// primitive's contract changes.
pub const PLATFORM_PRIMITIVES_VERSION: u32 = 2;

/// The controller's deterministic stage primitives (REQ-ACI-009/013/011/015).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlatformPrimitive {
    Locate,
    /// Runs the task's evidence test before the edit; only a run in which a test
    /// ran and failed lets the attempt go on (REQ-ACI-015).
    ProveRed,
    Verify,
    Classify,
}

impl PlatformPrimitive {
    /// The single registry: published `platform` stage names resolve here.
    pub const ALL: [PlatformPrimitive; 4] = [Self::Locate, Self::ProveRed, Self::Verify, Self::Classify];

    pub fn name(self) -> &'static str {
        match self {
            Self::Locate => "locate",
            Self::ProveRed => "prove_red",
            Self::Verify => "verify",
            Self::Classify => "classify",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|primitive| primitive.name() == name)
    }
}

/// What a stage tells the executor to do next.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StageFlow {
    Continue,
    /// The run reached its own end inside this stage (for example it is
    /// waiting for a human): later stages do not run.
    Finish,
}

/// The side that gives stages their effect. Implemented by the worker.
#[allow(async_fn_in_trait)] // used only through a generic bound, never as `dyn`
pub trait StageHost {
    type Error;
    async fn platform(&mut self, primitive: PlatformPrimitive) -> Result<StageFlow, Self::Error>;
    async fn model(&mut self, stage: &ProcessStage) -> Result<StageFlow, Self::Error>;
    /// A stage finished and the run goes on: the boundary a checkpoint is taken at (REQ-ACI-027). Nothing by default.
    async fn stage_finished(&mut self, _stage: &ProcessStage) -> Result<(), Self::Error> {
        Ok(())
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum StageRunError<E> {
    /// A `platform` stage names no registered primitive. The server refuses to
    /// publish such a document (REQ-ACI-019); this is the defensive backstop.
    UnknownPrimitive(String),
    Host(E),
}

/// Which stages ran, in order, and whether the run ended inside one.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct StageTrace {
    pub ran: Vec<String>,
    pub finished_early: bool,
}

pub async fn run_stages<H: StageHost>(process: &ProcessDefinition, host: &mut H) -> Result<StageTrace, StageRunError<H::Error>> {
    let mut trace = StageTrace::default();
    for stage in &process.stages {
        let flow = match stage.kind {
            ProcessStageKind::Platform => {
                let primitive = PlatformPrimitive::from_name(&stage.name).ok_or_else(|| StageRunError::UnknownPrimitive(stage.name.clone()))?;
                host.platform(primitive).await
            }
            ProcessStageKind::Model => host.model(stage).await,
        }
        .map_err(StageRunError::Host)?;
        trace.ran.push(stage.name.clone());
        if flow == StageFlow::Finish {
            trace.finished_early = true;
            break;
        }
        host.stage_finished(stage).await.map_err(StageRunError::Host)?;
    }
    Ok(trace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KNOWN_PLATFORM_STAGE_NAMES;
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = pin!(future);
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
                return value;
            }
        }
    }

    #[derive(Default)]
    struct Recorder {
        calls: Vec<String>,
        finish_at: Option<&'static str>,
        fail_at: Option<&'static str>,
    }

    impl Recorder {
        fn step(&mut self, label: String) -> Result<StageFlow, String> {
            self.calls.push(label.clone());
            if self.fail_at == Some(label.as_str()) {
                return Err(format!("boom at {label}"));
            }
            Ok(if self.finish_at == Some(label.as_str()) { StageFlow::Finish } else { StageFlow::Continue })
        }
    }

    impl StageHost for Recorder {
        type Error = String;
        async fn platform(&mut self, primitive: PlatformPrimitive) -> Result<StageFlow, String> {
            self.step(format!("platform:{}", primitive.name()))
        }
        async fn model(&mut self, stage: &ProcessStage) -> Result<StageFlow, String> {
            self.step(format!("model:{}:{}", stage.name, stage.skills.join("+")))
        }
    }

    fn stage(name: &str, kind: ProcessStageKind, skills: &[&str]) -> ProcessStage {
        ProcessStage { name: name.into(), kind, skills: skills.iter().map(|s| s.to_string()).collect(), tools: Vec::new(), variants: Default::default(), notes: Default::default(), check_every_n_edits: None }
    }

    #[test]
    fn the_built_in_default_runs_every_stage_in_document_order() {
        let mut host = Recorder::default();
        let trace = block_on(run_stages(&ProcessDefinition::built_in_default(), &mut host)).unwrap();
        assert_eq!(host.calls, ["platform:locate", "model:write_test:write_test", "platform:prove_red", "model:plan:plan", "model:edit:edit", "platform:verify", "platform:classify"]);
        assert_eq!(trace.ran, ["locate", "write_test", "prove_red", "plan", "edit", "verify", "classify"]);
        assert!(!trace.finished_early);
    }

    /// The trap of REQ-ACI-018: an executor that knows stage names by a branch
    /// of code. A document with names and an order no release has seen must run
    /// exactly as written.
    #[test]
    fn a_document_with_stages_no_release_knows_runs_as_written() {
        let process = ProcessDefinition {
            id: "weak-model-cycle".into(),
            version: 7,
            stages: vec![
                stage("edit", ProcessStageKind::Model, &["edit-strict"]),
                stage("second-look", ProcessStageKind::Model, &["review", "edit"]),
                stage("verify", ProcessStageKind::Platform, &[]),
                stage("locate", ProcessStageKind::Platform, &[]),
            ],
        };
        let mut host = Recorder::default();
        block_on(run_stages(&process, &mut host)).unwrap();
        assert_eq!(host.calls, ["model:edit:edit-strict", "model:second-look:review+edit", "platform:verify", "platform:locate"]);
    }

    #[test]
    fn a_stage_that_finishes_the_run_stops_the_later_stages() {
        let mut host = Recorder { finish_at: Some("model:plan:plan"), ..Recorder::default() };
        let trace = block_on(run_stages(&ProcessDefinition::built_in_default(), &mut host)).unwrap();
        assert_eq!(trace.ran, ["locate", "write_test", "prove_red", "plan"]);
        assert!(trace.finished_early);
    }

    #[test]
    fn a_failing_stage_stops_the_run_and_reports_the_host_error() {
        let mut host = Recorder { fail_at: Some("platform:verify"), ..Recorder::default() };
        let error = block_on(run_stages(&ProcessDefinition::built_in_default(), &mut host)).unwrap_err();
        assert_eq!(error, StageRunError::Host("boom at platform:verify".to_owned()));
        assert_eq!(host.calls.last().map(String::as_str), Some("platform:verify"));
    }

    #[test]
    fn an_unregistered_platform_stage_is_refused_before_the_host_sees_it() {
        let process = ProcessDefinition { id: "x".into(), version: 1, stages: vec![stage("teleport", ProcessStageKind::Platform, &[])] };
        let mut host = Recorder::default();
        assert_eq!(block_on(run_stages(&process, &mut host)).unwrap_err(), StageRunError::UnknownPrimitive("teleport".into()));
        assert!(host.calls.is_empty());
    }

    /// The publish-time validator checks names against `KNOWN_PLATFORM_STAGE_NAMES`;
    /// the executor resolves them through the registry. Two lists must not drift.
    #[test]
    fn the_registry_and_the_published_name_list_agree() {
        let mut registry: Vec<&str> = PlatformPrimitive::ALL.iter().map(|p| p.name()).collect();
        let mut published: Vec<&str> = KNOWN_PLATFORM_STAGE_NAMES.to_vec();
        registry.sort_unstable();
        published.sort_unstable();
        assert_eq!(registry, published);
    }
}
