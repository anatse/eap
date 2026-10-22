//! The budget of a deployment: what its window of the ledger holds and when a refused request may try again. One reading for the budget
//! endpoint and for enforcement (`model-deployment-token-budget`).

/// What a window of the ledger has taken from a deployment: known usage, live reservations, and how many results are unknown.
pub struct DeploymentBudgetUsage {
    pub used: u128,
    pub reserved: u128,
    pub unknown: usize,
}

// Each expiry index is guarded by a comparison with the vector length.
#[allow(clippy::indexing_slicing)]
/// When a request needing `needed_tokens` can next be admitted, from the same window the budget endpoint reads (`None`: never, or no event frees room).
pub fn deployment_budget_retry_at(
    snapshot: &crate::ledger::DeploymentTokenBudgetSnapshot,
    usage: &DeploymentBudgetUsage,
    token_limit: i64,
    window_seconds: i64,
    needed_tokens: u128,
) -> Option<chrono::DateTime<chrono::Utc>> {
    // A request larger than the whole limit can never fit, so no window expiry helps: refuse without a retry time.
    if needed_tokens > token_limit as u128 {
        return None;
    }
    let fits = |known_used: u128, unknown_left: usize| {
        unknown_left == 0 && known_used.saturating_add(usage.reserved).saturating_add(needed_tokens) <= token_limit as u128
    };
    if fits(usage.used, usage.unknown) {
        return Some(snapshot.now);
    }
    let is_unknown = |event: &crate::ledger::DeploymentTokenUsageEvent| {
        event.request_state == "unknown" || event.is_unknown || event.input_tokens.is_none_or(|tokens| tokens < 0) || event.output_tokens.is_none_or(|tokens| tokens < 0)
    };
    let event_tokens = |event: &crate::ledger::DeploymentTokenUsageEvent| {
        u128::try_from(event.input_tokens.unwrap_or_default()).unwrap_or_default()
            .saturating_add(u128::try_from(event.output_tokens.unwrap_or_default()).unwrap_or_default())
    };
    let expiry = |event: &crate::ledger::DeploymentTokenUsageEvent| {
        chrono::Duration::try_seconds(window_seconds).and_then(|window| event.server_recorded_at.checked_add_signed(window))
    };
    let mut expiries = snapshot.events.iter().filter(|event| event.request_state != "reserved").filter_map(|event| expiry(event).map(|at| (at, Some(event), None)))
        .chain(snapshot.diagnostic_events.iter().filter(|event| event.request_state != "reserved").filter_map(|event| event.server_recorded_at.and_then(|recorded| chrono::Duration::try_seconds(window_seconds).and_then(|window| recorded.checked_add_signed(window))).map(|at| (at, None, Some(event)))))
        .collect::<Vec<_>>();
    expiries.sort_by_key(|(at, _, _)| *at);
    let mut known_used = usage.used;
    let mut unknown_left = usage.unknown;
    let mut index = 0;
    while index < expiries.len() {
        let at = expiries[index].0;
        while index < expiries.len() && expiries[index].0 == at {
            if let Some(event) = expiries[index].1 {
                if is_unknown(event) { unknown_left = unknown_left.saturating_sub(1); }
                else { known_used = known_used.saturating_sub(event_tokens(event)); }
            } else if let Some(event) = expiries[index].2 {
                if event.request_state == "unknown" { unknown_left = unknown_left.saturating_sub(1); }
                else { known_used = known_used.saturating_sub(u128::try_from(event.input_tokens.unwrap_or_default()).unwrap_or_default().saturating_add(u128::try_from(event.output_tokens.unwrap_or_default()).unwrap_or_default())); }
            }
            index += 1;
        }
        if fits(known_used, unknown_left) { return Some(at); }
    }
    None
}

/// The usage of the window, read the same way for the budget endpoint and for enforcement.
pub fn deployment_budget_usage(
    snapshot: &crate::ledger::DeploymentTokenBudgetSnapshot,
    max_output_tokens: i64,
) -> DeploymentBudgetUsage {
    let tokens_or_zero = |tokens: Option<i64>| match tokens {
        Some(tokens) if tokens >= 0 => tokens as u128,
        _ => 0,
    };
    let is_unknown = |event: &crate::ledger::DeploymentTokenUsageEvent| {
        event.request_state == "unknown"
            || event.is_unknown
            || event.input_tokens.is_none_or(|tokens| tokens < 0)
            || event.output_tokens.is_none_or(|tokens| tokens < 0)
    };
    let event_tokens = |event: &crate::ledger::DeploymentTokenUsageEvent| {
        tokens_or_zero(event.input_tokens).saturating_add(tokens_or_zero(event.output_tokens))
    };
    let used = snapshot
        .events
        .iter()
        .filter(|event| event.request_state == "known" && !is_unknown(event))
        .fold(0_u128, |total, event| {
            total.saturating_add(event_tokens(event))
        })
        .saturating_add(
            snapshot
                .diagnostic_events
                .iter()
                .filter(|event| event.request_state == "known")
                .fold(0_u128, |total, event| {
                    total
                        .saturating_add(tokens_or_zero(event.input_tokens))
                        .saturating_add(tokens_or_zero(event.output_tokens))
                }),
        );
    let reserved = snapshot
        .events
        .iter()
        .filter(|event| event.request_state == "reserved")
        .fold(0_u128, |total, event| {
            let tokens = if event.reserved_tokens > 0 {
                event.reserved_tokens
            } else {
                event
                    .estimated_input_tokens
                    .saturating_add(max_output_tokens)
            };
            total.saturating_add(tokens as u128)
        })
        .saturating_add(
            snapshot
                .diagnostic_events
                .iter()
                .filter(|event| event.request_state == "reserved")
                .fold(0_u128, |total, event| {
                    total.saturating_add(event.reserved_tokens as u128)
                }),
        );
    let diagnostic_unknown = snapshot
        .diagnostic_events
        .iter()
        .filter(|event| {
            event.request_state == "unknown"
                || (event.request_state == "known"
                    && (event.input_tokens.is_none() || event.output_tokens.is_none()))
        })
        .count();
    let unknown = snapshot
        .events
        .iter()
        .filter(|event| {
            event.request_state == "unknown"
                || (event.request_state == "known" && is_unknown(event))
        })
        .count()
        .saturating_add(diagnostic_unknown);
    DeploymentBudgetUsage {
        used,
        reserved,
        unknown,
    }
}

/// REQ-ACI-026 (ACI 5.1): when a refused admission may next be re-estimated, from the same window the budget endpoint
/// reads. `None` when the window has no event that frees room.
pub async fn admission_retry_at(
    ledger: &dyn crate::ledger::ModelLedger,
    deployment_id: uuid::Uuid,
    token_limit: i64,
    window_seconds: i64,
    max_output_tokens: i64,
    needed_tokens: u128,
) -> common::Result<Option<chrono::DateTime<chrono::Utc>>> {
    let snapshot = ledger.deployment_usage_window(deployment_id, window_seconds).await?;
    let usage = deployment_budget_usage(&snapshot, max_output_tokens);
    Ok(deployment_budget_retry_at(&snapshot, &usage, token_limit, window_seconds, needed_tokens))
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking.
#[allow(clippy::unwrap_used, clippy::panic)]
mod deployment_budget_retry_tests {
    use super::*;
    use chrono::{DateTime, TimeZone};
    use common::RepoId;
    use uuid::Uuid;

    fn known_event(recorded_at: DateTime<chrono::Utc>, input: i64, output: i64) -> crate::ledger::DeploymentTokenUsageEvent {
        crate::ledger::DeploymentTokenUsageEvent {
            id: Uuid::new_v4(),
            deployment_catalog_entity_id: Uuid::new_v4(),
            repo_id: RepoId::new(Uuid::new_v4()),
            agent_run_id: Uuid::new_v4(),
            request_key: Uuid::new_v4().to_string(),
            origin: "explore".into(),
            input_tokens: Some(input),
            output_tokens: Some(output),
            provider_usage: None,
            is_unknown: false,
            request_state: "known".into(),
            request_outcome: "success".into(),
            reserved_tokens: 0,
            estimated_input_tokens: input,
            server_recorded_at: recorded_at,
        }
    }

    // Window 3600 s, limit 1000. One known response of 500 tokens recorded 600 s ago.
    fn one_response_snapshot(now: DateTime<chrono::Utc>) -> crate::ledger::DeploymentTokenBudgetSnapshot {
        crate::ledger::DeploymentTokenBudgetSnapshot {
            now,
            history_started_at: None,
            events: vec![known_event(now - chrono::Duration::seconds(600), 300, 200)],
            diagnostic_events: vec![],
        }
    }

    #[test]
    fn a_refused_request_waits_until_its_own_reservation_fits() {
        let now = chrono::Utc.with_ymd_and_hms(2026, 10, 7, 12, 0, 0).unwrap();
        let snapshot = one_response_snapshot(now);
        let usage = deployment_budget_usage(&snapshot, 500);
        // 500 used, room for 500; the refused request needs 800 (300 input + 500 output cap).
        let retry_at = deployment_budget_retry_at(&snapshot, &usage, 1000, 3600, 800);
        // Retry only once the 600 s-old response leaves the window: now - 600 s + 3600 s.
        assert_eq!(retry_at, Some(now + chrono::Duration::seconds(3000)));
    }

    #[test]
    fn a_request_larger_than_the_limit_never_waits() {
        let now = chrono::Utc.with_ymd_and_hms(2026, 10, 7, 12, 0, 0).unwrap();
        let snapshot = one_response_snapshot(now);
        let usage = deployment_budget_usage(&snapshot, 500);
        // 1200 needed > 1000 limit: no window expiry can ever admit it.
        assert_eq!(deployment_budget_retry_at(&snapshot, &usage, 1000, 3600, 1200), None);
    }

    #[test]
    fn a_request_that_fits_now_is_retried_now() {
        let now = chrono::Utc.with_ymd_and_hms(2026, 10, 7, 12, 0, 0).unwrap();
        let snapshot = one_response_snapshot(now);
        let usage = deployment_budget_usage(&snapshot, 500);
        assert_eq!(deployment_budget_retry_at(&snapshot, &usage, 1000, 3600, 500), Some(now));
    }
}
