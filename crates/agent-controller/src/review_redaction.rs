//! Redacts sensitive text from complete managed-review requests before any provider call.

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

pub const REVIEW_INPUT_REDACTED_EVENT: &str = "review_input_redacted";

const REDACTED_SECRET: &str = "[REDACTED_SECRET]";
const REDACTED_PII: &str = "[REDACTED_PII]";

static PATTERNS: OnceLock<Result<Vec<Regex>, regex::Error>> = OnceLock::new();

fn patterns() -> Result<&'static [Regex], String> {
    PATTERNS
        .get_or_init(|| {
            [
                (r"(?is)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)", REDACTED_SECRET),
                (r#"(?i)(?:api[_-]?key|secret|password|token|authorization)\s*[:=]\s*[\"']?[^\s,\"']+"#, REDACTED_SECRET),
                (r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]+", REDACTED_SECRET),
                (r"\b(?:sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16})\b", REDACTED_SECRET),
                (r"(?i)\b[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}\b", REDACTED_PII),
                (r"\b(?:\+?[0-9][0-9 ().-]{7,}[0-9])\b", REDACTED_PII),
                (r"\b(?:[0-9]{1,3}\.){3}[0-9]{1,3}\b", REDACTED_PII),
            ]
            .into_iter()
            .map(|(pattern, _)| Regex::new(pattern))
            .collect()
        })
        .as_ref()
        .map(Vec::as_slice)
        .map_err(ToString::to_string)
}

pub fn is_available() -> bool {
    patterns().is_ok()
}

/// Redacts every string value in an outbound JSON body, regardless of which review stage added it.
/// This covers prompts, context-pack content, previous-stage summaries, and read-only tool results.
pub fn redact_request(request: &Value) -> Result<(Value, usize), String> {
    let mut redacted = request.clone();
    let mut count = 0;
    redact_value(&mut redacted, &mut count)?;
    Ok((redacted, count))
}

fn redact_value(value: &mut Value, count: &mut usize) -> Result<(), String> {
    match value {
        Value::String(text) => {
            let mut redacted = text.clone();
            for (pattern, replacement) in patterns()?.iter().zip([
                REDACTED_SECRET,
                REDACTED_SECRET,
                REDACTED_SECRET,
                REDACTED_SECRET,
                REDACTED_PII,
                REDACTED_PII,
                REDACTED_PII,
            ]) {
                let matches = pattern.find_iter(&redacted).count();
                if matches > 0 {
                    *count = count.saturating_add(matches);
                    redacted = pattern.replace_all(&redacted, replacement).into_owned();
                }
            }
            *text = redacted;
        }
        Value::Array(items) => {
            for item in items {
                redact_value(item, count)?;
            }
        }
        Value::Object(fields) => {
            for field in fields.values_mut() {
                redact_value(field, count)?;
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn redacts_secrets_and_pii_recursively_across_every_outbound_component() {
        let request = json!({
            "messages": [
                {"role": "system", "content": "Contact reviewer at alice@example.com"},
                {"role": "user", "content": "diff token=ghp_abcdefghijklmnopqrstuvwxyz123456"}
            ],
            "context_pack": {"files": [{"path": "src/config.rs", "content": "password: swordfish"}]},
            "tool_outputs": [{"name": "read_file", "content": "Call +1 (212) 555-0100; key=sk-12345678901234567890"}],
            "stage_summaries": ["Connect from 192.168.10.7"]
        });

        let (safe, count) = redact_request(&request).expect("patterns are valid");

        assert!(
            count >= 6,
            "expected all embedded secrets and PII to be counted: {count}"
        );
        let encoded = safe.to_string();
        for sensitive in [
            "alice@example.com",
            "ghp_abcdefghijklmnopqrstuvwxyz123456",
            "swordfish",
            "+1 (212) 555-0100",
            "sk-12345678901234567890",
            "192.168.10.7",
        ] {
            assert!(
                !encoded.contains(sensitive),
                "outbound request retained {sensitive}"
            );
        }
        assert!(encoded.contains(REDACTED_SECRET));
        assert!(encoded.contains(REDACTED_PII));
        assert_eq!(
            request
                .pointer("/context_pack/files/0/content")
                .and_then(Value::as_str),
            Some("password: swordfish")
        );
    }
}
