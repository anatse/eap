//! What a call took, written to the ledger once the answer has ended (REQ-MGW-005): the usage the provider reports in the stream replaces the
//! reservation, and everything else is classified the way the worker classifies it today.

use common::RepoId;
use model_core::{ModelLedger, NewDeploymentTokenUsageEvent};
use uuid::Uuid;

/// The longest line of the stream that is kept while it waits for its end. A longer one is skipped: the usage event is a short line.
const MAX_LINE_BYTES: usize = 1 << 20;

/// Reads the usage out of a server-sent-events stream as its bytes go by. The bytes are only looked at; they are not changed or held back.
#[derive(Debug, Default)]
pub struct UsageScanner {
    line: Vec<u8>,
    skipping: bool,
    usage: Option<(i64, i64)>,
    provider_usage: Option<serde_json::Value>,
}

impl UsageScanner {
    pub fn push(&mut self, bytes: &[u8]) {
        for piece in bytes.split_inclusive(|byte| *byte == b'\n') {
            let ends_line = piece.last() == Some(&b'\n');
            if !self.skipping {
                self.line.extend_from_slice(piece);
                if self.line.len() > MAX_LINE_BYTES {
                    self.skipping = true;
                    self.line.clear();
                }
            }
            if ends_line {
                if !self.skipping {
                    self.read_line();
                }
                self.line.clear();
                self.skipping = false;
            }
        }
    }

    /// The input and output tokens of the last event that carried both, if there was one.
    pub fn usage(&mut self) -> Option<(i64, i64)> {
        // A last event without its line break still counts.
        if !self.line.is_empty() && !self.skipping {
            self.read_line();
        }
        self.usage
    }

    pub fn provider_usage(&mut self) -> Option<serde_json::Value> {
        if !self.line.is_empty() && !self.skipping { self.read_line(); }
        self.provider_usage.clone()
    }

    fn read_line(&mut self) {
        let Ok(text) = std::str::from_utf8(&self.line) else { return };
        let Some(payload) = text.trim().strip_prefix("data:") else { return };
        let Ok(event) = serde_json::from_str::<serde_json::Value>(payload.trim()) else { return };
        let usage = &event["usage"];
        if let (Some(input), Some(output)) = (usage["prompt_tokens"].as_i64(), usage["completion_tokens"].as_i64()) {
            self.usage = Some((input, output));
            let cache_read = usage["prompt_cache_hit_tokens"].as_i64()
                .or_else(|| usage["prompt_tokens_details"]["cached_tokens"].as_i64());
            let uncached = usage["prompt_cache_miss_tokens"].as_i64()
                .or_else(|| cache_read.and_then(|cached| input.checked_sub(cached)));
            self.provider_usage = Some(serde_json::json!({
                "original": usage,
                "normalized": {
                    "input_tokens": input,
                    "uncached_input_tokens": uncached,
                    "cache_read_input_tokens": cache_read,
                    "cache_write_input_tokens": usage["prompt_cache_write_tokens"].as_i64(),
                    "output_tokens": output,
                    "total_tokens": usage["total_tokens"].as_i64()
                },
                "cost": {"amount_micros": null, "currency": null, "price_source": null, "price_version": null}
            }));
        }
    }
}

/// The outcome of a request by the provider's status, as the worker classifies it: 400, 401 and 403 are the caller's own request or
/// credential and are not retried; every other refusal is the provider's state and is temporary.
pub fn status_outcome(status: u16) -> &'static str {
    match status {
        400 | 401 | 403 => "permanent_failure",
        _ => "transient_failure",
    }
}

/// How the answer ended, as far as the gateway can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// The stream ended cleanly. Its usage, when it carried a complete one.
    Finished(Option<(i64, i64)>),
    /// The connection to the provider broke, or the provider fell silent past the deployment's time.
    Broken,
}

/// The outcome and the tokens to write for an answer with `status` that ended as `ending`. A request without a complete usage is written with
/// no tokens: the ledger keeps it as unknown, which keeps the deployment closed for the window.
pub fn settlement(status: u16, ending: Ending) -> (&'static str, Option<i64>, Option<i64>) {
    if !(200..300).contains(&status) {
        return (status_outcome(status), None, None);
    }
    match ending {
        Ending::Broken => ("transient_failure", None, None),
        Ending::Finished(Some((input, output))) => ("success", Some(input), Some(output)),
        Ending::Finished(None) => ("success", None, None),
    }
}

/// Everything the ledger needs to name one admitted request.
#[derive(Debug, Clone)]
pub struct AdmittedRequest {
    pub deployment_id: Uuid,
    pub repo_id: RepoId,
    pub run_id: Uuid,
    pub subject: String,
    pub request_key: String,
    pub origin: String,
}

/// What the ledger is told when a call is done: a run's request or a diagnostic of the control plane. A call of a run in `shadow` mode is not told to
/// the ledger at all: the worker admits and reports it, and the gateway only writes down what it saw and compares it with the worker's report.
#[derive(Debug, Clone)]
pub enum Settlement {
    Run(AdmittedRequest),
    Diagnostic { deployment_id: Uuid, request_key: String },
    Shadow(ShadowCall),
}

/// A call of a run in `shadow` mode, as far as the gateway keeps it.
#[derive(Debug, Clone)]
pub struct ShadowCall {
    pub pool: sqlx::PgPool,
    pub deployment_id: Uuid,
    pub run_id: Uuid,
    /// The worker's request key, when it sent one; without it the call is observed and cannot be compared.
    pub request_key: Option<String>,
    /// How long the gateway waits for the worker's report of the call.
    pub wait: std::time::Duration,
}

/// How what the gateway saw in the stream compares with what the worker reported: the same two numbers, or not. Absent numbers count as numbers:
/// a worker that recorded none where the stream carried usage (or the other way round) is a disagreement worth naming.
pub fn compare_usage(observed: (Option<i64>, Option<i64>), reported: (Option<i64>, Option<i64>)) -> &'static str {
    if observed == reported { "match" } else { "mismatch" }
}

/// What the ledger holds for a shadow call by the worker: its state and the two counts.
type WorkerReport = (String, Option<i64>, Option<i64>);

impl ShadowCall {
    /// Writes what the stream carried, then compares it with the worker's report once that is in the ledger.
    async fn observe(&self, outcome: &str, input: Option<i64>, output: Option<i64>) {
        let comparable = self.request_key.is_some();
        let inserted: Result<Option<Uuid>, sqlx::Error> = sqlx::query_scalar(
            "INSERT INTO model_gateway_usage_observation (deployment_catalog_entity_id, agent_run_id, request_key, gateway_outcome, observed_input_tokens, observed_output_tokens, comparison) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (agent_run_id, request_key) WHERE request_key IS NOT NULL DO NOTHING RETURNING id",
        )
        .bind(self.deployment_id).bind(self.run_id).bind(&self.request_key).bind(outcome).bind(input).bind(output)
        .bind(if comparable { "pending" } else { "not_comparable" })
        .fetch_optional(&self.pool).await;
        let id = match inserted {
            Ok(Some(id)) => id,
            // The same key seen again, or nothing to compare: the first observation stands.
            Ok(None) => return,
            Err(error) => {
                tracing::error!(%error, deployment_id = %self.deployment_id, "gateway could not write the observation of a shadow call");
                return;
            }
        };
        let Some(request_key) = &self.request_key else { return };
        let deadline = tokio::time::Instant::now() + self.wait;
        let reported = loop {
            let row: Result<Option<WorkerReport>, sqlx::Error> = sqlx::query_as(
                "SELECT request_state, input_tokens, output_tokens FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND agent_run_id = $2 AND request_key = $3",
            )
            .bind(self.deployment_id).bind(self.run_id).bind(request_key).fetch_optional(&self.pool).await;
            match row {
                Ok(Some((state, worker_input, worker_output))) if state != "reserved" => break Some((worker_input, worker_output)),
                Ok(_) => {}
                Err(error) => {
                    tracing::error!(%error, deployment_id = %self.deployment_id, "gateway could not read the worker's report of a shadow call");
                    return;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                break None;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        };
        let (comparison, worker_input, worker_output) = match reported {
            Some((worker_input, worker_output)) => (compare_usage((input, output), (worker_input, worker_output)), worker_input, worker_output),
            None => ("worker_not_reported", None, None),
        };
        if comparison != "match" {
            tracing::warn!(deployment_id = %self.deployment_id, run_id = %self.run_id, request_key = %request_key, comparison,
                gateway_input = ?input, gateway_output = ?output, worker_input = ?worker_input, worker_output = ?worker_output,
                "the gateway's count of a shadow call and the worker's report disagree");
        }
        let updated = sqlx::query("UPDATE model_gateway_usage_observation SET comparison = $2, worker_input_tokens = $3, worker_output_tokens = $4, compared_at = now() WHERE id = $1")
            .bind(id).bind(comparison).bind(worker_input).bind(worker_output).execute(&self.pool).await;
        if let Err(error) = updated {
            tracing::error!(%error, "gateway could not write the comparison of a shadow call");
        }
    }
}

impl Settlement {
    /// Whether the client's stream may end before the call is settled: a shadow call waits for the worker's report, which comes after the client
    /// has read the whole answer, so the client must not wait for it.
    pub fn lets_the_client_go_first(&self) -> bool {
        matches!(self, Self::Shadow(_))
    }

    pub async fn settle(&self, ledger: &dyn ModelLedger, outcome: &str, input_tokens: Option<i64>, output_tokens: Option<i64>, provider_usage: Option<serde_json::Value>) {
        match self {
            Self::Run(request) => settle(ledger, request, outcome, input_tokens, output_tokens, provider_usage).await,
            Self::Shadow(call) => call.observe(outcome, input_tokens, output_tokens).await,
            Self::Diagnostic { deployment_id, request_key } => {
                // A diagnostic has no breaker and no outcome: only its tokens are recorded. A failed write is tried once more, as the server did.
                let mut last_error = None;
                for _ in 0..2 {
                    match ledger.record_diagnostic_usage(*deployment_id, request_key, input_tokens, output_tokens).await {
                        Ok(_) => return,
                        Err(error) => last_error = Some(error),
                    }
                }
                if let Some(error) = last_error {
                    tracing::error!(%error, %deployment_id, "gateway could not write the usage of a diagnostic request");
                }
            }
        }
    }
}

/// Writes what the request took. The ledger takes the first final record of a request and repeats the same one, so this is safe to call again.
pub async fn settle(ledger: &dyn ModelLedger, request: &AdmittedRequest, outcome: &str, input_tokens: Option<i64>, output_tokens: Option<i64>, provider_usage: Option<serde_json::Value>) {
    let event = NewDeploymentTokenUsageEvent {
        deployment_catalog_entity_id: request.deployment_id,
        repo_id: request.repo_id,
        agent_run_id: request.run_id,
        subject: request.subject.clone(),
        request_key: request.request_key.clone(),
        origin: request.origin.clone(),
        input_tokens,
        output_tokens,
        provider_usage,
        request_outcome: outcome.to_owned(),
    };
    if let Err(error) = ledger.record_deployment_usage(event).await {
        // The reservation stands as reserved; the end of the run turns it into unknown, so nothing is freed that should not be.
        tracing::error!(%error, deployment_id = %request.deployment_id, "gateway could not write the usage of a model request");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(chunks: &[&[u8]]) -> Option<(i64, i64)> {
        let mut scanner = UsageScanner::default();
        for chunk in chunks {
            scanner.push(chunk);
        }
        scanner.usage()
    }

    #[test]
    fn usage_is_found_wherever_the_chunks_are_cut() {
        let stream = b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}],\"usage\":null}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":34}}\n\ndata: [DONE]\n\n";
        assert_eq!(scan(&[stream]), Some((12, 34)));
        for cut in 1..stream.len() {
            assert_eq!(scan(&[&stream[..cut], &stream[cut..]]), Some((12, 34)), "cut at {cut}");
        }
    }

    #[test]
    fn an_incomplete_usage_and_a_stream_without_one_give_none() {
        assert_eq!(scan(&[b"data: {\"usage\":{\"prompt_tokens\":5}}\n\n"]), None);
        assert_eq!(scan(&[b"data: {\"choices\":[]}\n\ndata: [DONE]\n\n"]), None);
        assert_eq!(scan(&[b"data: {\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":6}}"]), Some((5, 6)), "an event without its line break still counts");
        assert_eq!(scan(&[]), None);
    }

    #[test]
    fn a_line_longer_than_the_limit_is_skipped_and_the_next_one_is_read() {
        let mut long = b"data: ".to_vec();
        long.extend(std::iter::repeat_n(b'x', MAX_LINE_BYTES + 10));
        long.extend_from_slice(b"\ndata: {\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":2}}\n");
        assert_eq!(scan(&[&long]), Some((1, 2)));
    }

    #[test]
    fn the_counts_agree_only_when_both_numbers_are_the_same() {
        assert_eq!(compare_usage((Some(40), Some(7)), (Some(40), Some(7))), "match");
        assert_eq!(compare_usage((Some(40), Some(7)), (Some(41), Some(7))), "mismatch");
        assert_eq!(compare_usage((Some(40), Some(7)), (Some(40), Some(8))), "mismatch");
        assert_eq!(compare_usage((Some(40), Some(7)), (None, None)), "mismatch", "a worker that recorded nothing where the stream carried usage");
        assert_eq!(compare_usage((None, None), (Some(40), Some(7))), "mismatch", "a stream without usage where the worker recorded some");
        assert_eq!(compare_usage((None, None), (None, None)), "match");
    }

    #[test]
    fn the_outcome_follows_the_workers_classification() {
        for status in [400, 401, 403] {
            assert_eq!(settlement(status, Ending::Finished(None)).0, "permanent_failure", "{status}");
        }
        for status in [404, 408, 429, 500, 502, 503] {
            assert_eq!(settlement(status, Ending::Finished(None)).0, "transient_failure", "{status}");
        }
        assert_eq!(settlement(200, Ending::Finished(Some((3, 4)))), ("success", Some(3), Some(4)));
        assert_eq!(settlement(200, Ending::Finished(None)), ("success", None, None));
        assert_eq!(settlement(200, Ending::Broken), ("transient_failure", None, None));
        assert_eq!(settlement(403, Ending::Broken).0, "permanent_failure", "the status decides, not the way the body ended");
    }
}
