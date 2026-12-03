use super::{request_too_large, DeploymentBudgetUnavailable, ModelConnectionError, RequestExceedsBudget, StopRequested};
use adapter_contracts::{ModelCallAdmission, ModelCallDenial, ModelCallFailure, ModelCallGate, ModelCallOutcome, ModelCallRequest, StopReason};

/// 1.2 (REQ-ART-001, REQ-ART-002): the seams the `AgentRuntime` wrapper uses, in the real `managed_model_turn_for`. The gate a session gives the
/// worker stands in front of every model call, a refusal of it reaches the worker as the typed error the worker has always raised, and a stop
/// request is looked at before the call, not after.
struct LoggingGate {
    log: std::sync::Mutex<Vec<String>>,
    requests: std::sync::Mutex<Vec<ModelCallRequest>>,
    settled: std::sync::Mutex<Vec<ModelCallOutcome>>,
    model_hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    deny: Option<ModelCallDenial>,
}

impl LoggingGate {
    fn new(model_hits: std::sync::Arc<std::sync::atomic::AtomicUsize>, deny: Option<ModelCallDenial>) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self { log: Default::default(), requests: Default::default(), settled: Default::default(), model_hits, deny })
    }
}

#[adapter_contracts::async_trait]
impl ModelCallGate for LoggingGate {
    async fn admit(&self, call: &ModelCallRequest) -> adapter_contracts::Result<ModelCallAdmission> {
        self.log.lock().unwrap().push(format!("admit model_hits={}", self.model_hits.load(std::sync::atomic::Ordering::SeqCst)));
        self.requests.lock().unwrap().push(call.clone());
        Ok(match &self.deny {
            Some(denial) => ModelCallAdmission::Denied(denial.clone()),
            None => ModelCallAdmission::Allowed { max_output_tokens: Some(777), probe_deadline_seconds: None },
        })
    }

    async fn settle(&self, _call: &ModelCallRequest, outcome: ModelCallOutcome) -> adapter_contracts::Result<()> {
        self.log.lock().unwrap().push("settle".into());
        self.settled.lock().unwrap().push(outcome);
        Ok(())
    }
}

fn user_message() -> Vec<Value> {
    vec![json!({"role": "user", "content": "hello"})]
}

#[tokio::test]
async fn a_gate_given_to_the_worker_stands_in_front_of_every_model_call() -> anyhow::Result<()> {
    let workspace = unique_workspace("runtime-gate");
    fs::create_dir_all(&workspace)?;
    let (model, hits, bodies) = mock_model_recording_with_usage(vec!["one".into(), "two".into()], vec![Some((10, 4)), Some((20, 6))]).await;
    let gate = LoggingGate::new(hits.clone(), None);
    // The platform of this worker is unreachable: a gate that stood in front of the calls leaves it nothing to do.
    let mut worker = worker_talking_to(workspace.clone(), &model);
    worker.tap.gate = Some(gate.clone());
    worker.managed_model_turn("coding-plan", &user_message(), &[], None).await?;
    worker.managed_model_turn("coding-edit", &user_message(), &[], None).await?;

    assert_eq!(*gate.log.lock().unwrap(), ["admit model_hits=0", "settle", "admit model_hits=1", "settle"], "asked before each call, settled after it");
    let requests = gate.requests.lock().unwrap().clone();
    let sent = bodies.lock().unwrap().clone();
    assert_eq!(requests.iter().map(|call| (call.round, call.origin.as_str())).collect::<Vec<_>>(), [(0, "coding-plan"), (1, "coding-edit")]);
    for (call, body) in requests.iter().zip(&sent) {
        assert_eq!(body["_request_key"], call.call_key.as_str(), "the call the model received is the call the gate was asked about");
    }
    assert!(sent[0].to_string().contains("777"), "the output cap of the admission reached the request: {}", sent[0]);
    let settled = gate.settled.lock().unwrap().clone();
    let usage = |outcome: &ModelCallOutcome| match outcome {
        ModelCallOutcome::Completed { usage, .. } => (usage.input_tokens, usage.output_tokens),
        other => panic!("a call that answered settles as completed, got {other:?}"),
    };
    assert_eq!(settled.iter().map(usage).collect::<Vec<_>>(), [(Some(10), Some(4)), (Some(20), Some(6))]);
    assert_eq!((worker.known_usage_count, worker.terminal_usage), (2, Some((30, 10))), "the run's own totals follow what the calls reported");
    fs::remove_dir_all(workspace)?;
    Ok(())
}

#[tokio::test]
async fn a_refusal_of_the_gate_is_the_typed_error_the_worker_always_raised_and_no_call_goes_out() -> anyhow::Result<()> {
    let workspace = unique_workspace("runtime-denial");
    fs::create_dir_all(&workspace)?;
    let (model, hits, _) = mock_model_recording_with_usage(vec!["never".into()], vec![None]).await;
    let mut worker = worker_talking_to(workspace.clone(), &model);

    let breaker = ModelCallDenial::BudgetUnavailable { retry_at: Some("2026-10-22T12:00:00Z".into()), breaker_open: true };
    worker.tap.gate = Some(LoggingGate::new(hits.clone(), Some(breaker)));
    let error = worker.managed_model_turn("coding-edit", &user_message(), &[], None).await.unwrap_err();
    let budget = error.downcast_ref::<DeploymentBudgetUnavailable>().expect("a budget refusal is the worker's own type");
    assert_eq!((budget.limit_source, budget.retry_at.as_deref()), ("circuit_breaker", Some("2026-10-22T12:00:00Z")));

    let too_large = ModelCallDenial::ExceedsBudget { message: "needs more".into(), needed_tokens: Some(900), token_limit: Some(500) };
    worker.tap.gate = Some(LoggingGate::new(hits.clone(), Some(too_large)));
    let error = worker.managed_model_turn("coding-edit", &user_message(), &[], None).await.unwrap_err();
    let exceeds = error.downcast_ref::<RequestExceedsBudget>().expect("a request over the whole limit is the worker's own type");
    assert_eq!((exceeds.needed_tokens, exceeds.token_limit), (Some(900), Some(500)));
    assert!(request_too_large(&error).is_some(), "and the worker still classifies it as request_too_large");
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0, "a refused call never reached the model");
    fs::remove_dir_all(workspace)?;
    Ok(())
}

#[tokio::test]
async fn a_call_that_fails_is_settled_as_failed_and_the_error_is_the_calls_own() -> anyhow::Result<()> {
    let workspace = unique_workspace("runtime-failed-call");
    fs::create_dir_all(&workspace)?;
    let gate = LoggingGate::new(Default::default(), None);
    let mut worker = worker_talking_to(workspace.clone(), "http://127.0.0.1:1");
    worker.tap.gate = Some(gate.clone());
    let error = worker.managed_model_turn("coding-edit", &user_message(), &[], None).await.unwrap_err();
    assert!(error.chain().any(|cause| cause.is::<ModelConnectionError>()), "the connection failure is not wrapped away: {error:#}");
    let settled = gate.settled.lock().unwrap().clone();
    assert!(matches!(settled.as_slice(), [ModelCallOutcome::Failed { failure: ModelCallFailure::Transient, .. }]), "{settled:?}");
    fs::remove_dir_all(workspace)?;
    Ok(())
}

#[tokio::test]
async fn a_stop_request_is_looked_at_before_the_model_call_and_is_not_a_failure() -> anyhow::Result<()> {
    let workspace = unique_workspace("runtime-stop");
    fs::create_dir_all(&workspace)?;
    let (model, hits, _) = mock_model_recording_with_usage(vec!["never".into()], vec![None]).await;
    let gate = LoggingGate::new(hits.clone(), None);
    let mut worker = worker_talking_to(workspace.clone(), &model);
    worker.tap.gate = Some(gate.clone());
    for (flag, expected) in [(1, StopReason::Paused), (2, StopReason::Cancelled)] {
        worker.tap.stop.store(flag, std::sync::atomic::Ordering::SeqCst);
        let error = worker.managed_model_turn("coding-edit", &user_message(), &[], None).await.unwrap_err();
        let stop = error.downcast_ref::<StopRequested>().expect("a stop is its own error");
        assert_eq!(stop.0, expected);
        assert!(terminal_failure_report(&error, "run", None).is_none(), "a stop is never reported to the platform as a failed attempt");
    }
    assert!(gate.log.lock().unwrap().is_empty(), "the gate was not asked about a call that was never made");
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    fs::remove_dir_all(workspace)?;
    Ok(())
}

/// How a run ended is the state of its session, and a paused session hands over the messages it had.
#[tokio::test]
async fn how_a_run_ends_is_the_state_of_its_session_and_a_paused_one_has_a_checkpoint() {
    use super::runtime::{PlatformLoopRuntime, Session};
    use adapter_contracts::{AgentRuntime, ModelMessage, SessionId, SessionOutcome, SessionState};
    let new_session = || {
        let (state, _) = tokio::sync::watch::channel(SessionState::Running);
        std::sync::Arc::new(Session { events: Default::default(), state, stop: Default::default(), messages: Default::default(), calls: Default::default(), bridge: super::McpBridge::new(&worker_with_workspace(unique_workspace("runtime-bridge")).config).unwrap() })
    };
    let ended = |result: anyhow::Result<()>| {
        let session = new_session();
        session.finish(Ok(result));
        session.state.borrow().clone()
    };
    assert_eq!(ended(Ok(())), SessionState::Finished(SessionOutcome::Succeeded));
    assert_eq!(ended(Err(anyhow::Error::new(StopRequested(StopReason::Paused)))), SessionState::Paused, "a pause is resumable, not finished");
    assert_eq!(ended(Err(anyhow::Error::new(StopRequested(StopReason::Cancelled)))), SessionState::Finished(SessionOutcome::Cancelled));
    assert!(matches!(ended(Err(anyhow!("the check failed"))), SessionState::Finished(SessionOutcome::Failed { .. })));

    // stop(): the answer comes when the run has stopped, and a paused session's checkpoint holds its messages.
    let mut config = worker_with_workspace(unique_workspace("runtime-session")).config;
    config.mode = WorkerMode::Coding;
    let runtime = PlatformLoopRuntime::new(config).unwrap();
    let session = new_session();
    *session.messages.lock().unwrap() = vec![ModelMessage::user("go")];
    session.calls.store(3, std::sync::atomic::Ordering::SeqCst);
    let id = SessionId::new("platform-loop:run").unwrap();
    runtime.sessions.lock().unwrap().insert(id.clone(), session.clone());
    assert!(runtime.checkpoint(&id).await.is_err(), "a running session has no checkpoint");
    let run = session.clone();
    tokio::spawn(async move {
        while run.stop.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        run.finish(Ok(Err(anyhow::Error::new(StopRequested(StopReason::Paused)))));
    });
    assert_eq!(runtime.stop(&id, StopReason::Paused).await.unwrap(), SessionState::Paused);
    assert_eq!(session.stop.load(std::sync::atomic::Ordering::SeqCst), 1);
    let checkpoint = runtime.checkpoint(&id).await.unwrap();
    assert!(checkpoint.validate().is_ok());
    assert_eq!((checkpoint.round, checkpoint.messages), (3, vec![ModelMessage::user("go")]));
}

/// The worker's own gate speaks the contract's `Error`, but what a caller of the worker classifies by is the chain of the error the call failed
/// with (a platform that does not answer is a reqwest error, with the context the worker has always given it).
#[tokio::test]
async fn the_workers_own_gate_keeps_the_chain_of_the_error_it_failed_with() -> anyhow::Result<()> {
    let workspace = unique_workspace("runtime-own-gate-error");
    fs::create_dir_all(&workspace)?;
    let (model, hits, _) = mock_model_recording_with_usage(vec!["never".into()], vec![None]).await;
    let mut worker = worker_talking_to(workspace.clone(), &model);
    worker.config.platform_url = "http://127.0.0.1:1".into();
    worker.mcp = super::McpBridge::new(&worker.config)?;
    let error = worker.managed_model_turn("coding-edit", &user_message(), &[], None).await.unwrap_err();
    assert!(error.chain().any(|cause| cause.is::<reqwest::Error>()), "the transport error is still in the chain: {error:#}");
    assert!(format!("{error:#}").contains("admit managed model request before outbound HTTP"), "{error:#}");
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0, "an admission that failed let no call out");
    fs::remove_dir_all(workspace)?;
    Ok(())
}
