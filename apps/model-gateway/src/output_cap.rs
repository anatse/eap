//! The name under which the response limit goes to the provider (`model-gateway` REQ-MGW-006).
//!
//! Providers disagree about the name: most take `max_tokens`, some only `max_completion_tokens`, some take none and run to their own end. The
//! worker writes `max_tokens`; the deployment says what its provider takes, and the gateway changes the name of that one field on the way out.
//! Everything else in the body is passed on as it came (REQ-MGW-003): each field keeps its order and the bytes of its value; only the white
//! space between fields goes.

use axum::body::Bytes;
use serde_json::value::RawValue;
use serde_json::Value;

const MAX_TOKENS: &str = "max_tokens";
const MAX_COMPLETION_TOKENS: &str = "max_completion_tokens";

/// What the deployment's provider takes as the response limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputCapParameter {
    /// The limit goes as `max_tokens`: the default, and what a deployment without the setting always did.
    MaxTokens,
    MaxCompletionTokens,
    /// The provider takes no limit: it is not sent, but the budget still reserves it.
    None,
}

impl OutputCapParameter {
    /// The setting of the current version of a deployment's catalog body. A value the validator would refuse (a body written before it did)
    /// is read as the default.
    pub fn from_body(body: &Value) -> Self {
        match body.get("output_cap_parameter").and_then(Value::as_str) {
            Some("max_completion_tokens") => Self::MaxCompletionTokens,
            Some("none") => Self::None,
            _ => Self::MaxTokens,
        }
    }

    /// The body to send. The default and a body that is not a JSON object are returned untouched, byte for byte.
    pub fn apply(self, body: Bytes) -> Bytes {
        if self == Self::MaxTokens {
            return body;
        }
        let Some(Fields(fields)) = Fields::parse(&body) else { return body };
        let limit = fields.iter().rev().find(|(name, _)| name == MAX_TOKENS).map(|(_, value)| value);
        let mut out: Vec<u8> = Vec::with_capacity(body.len());
        out.push(b'{');
        let mut first = true;
        let mut push = |out: &mut Vec<u8>, name: &str, raw: &str| {
            if !first {
                out.push(b',');
            }
            first = false;
            out.extend_from_slice(serde_json::to_string(name).unwrap_or_default().as_bytes());
            out.push(b':');
            out.extend_from_slice(raw.as_bytes());
        };
        for (name, value) in &fields {
            // The limit is rewritten below, once, wherever the worker put it; a limit under the other name would contradict it.
            if name == MAX_TOKENS || name == MAX_COMPLETION_TOKENS {
                continue;
            }
            push(&mut out, name, value.get());
        }
        if self == Self::MaxCompletionTokens && let Some(limit) = limit {
            push(&mut out, MAX_COMPLETION_TOKENS, limit.get());
        }
        out.push(b'}');
        Bytes::from(out)
    }
}

/// The fields of a JSON object in the order they were written, each with the exact text of its value. `None` for anything that is not an
/// object. Read with `serde_json` alone: the object is walked token by token, the values taken as raw text.
struct Fields(Vec<(String, Box<RawValue>)>);

impl Fields {
    fn parse(body: &[u8]) -> Option<Self> {
        let mut position = skip_space(body, 0);
        if body.get(position) != Some(&b'{') {
            return None;
        }
        position = skip_space(body, position + 1);
        let mut fields = Vec::new();
        if body.get(position) == Some(&b'}') {
            return (skip_space(body, position + 1) == body.len()).then_some(Self(fields));
        }
        loop {
            let (key, next) = raw_value_at(body, position)?;
            let name: String = serde_json::from_str(key.get()).ok()?;
            position = skip_space(body, next);
            if body.get(position) != Some(&b':') {
                return None;
            }
            let (value, next) = raw_value_at(body, skip_space(body, position + 1))?;
            fields.push((name, value));
            position = skip_space(body, next);
            match body.get(position)? {
                b',' => position = skip_space(body, position + 1),
                b'}' => return (skip_space(body, position + 1) == body.len()).then_some(Self(fields)),
                _ => return None,
            }
        }
    }
}

fn skip_space(body: &[u8], mut position: usize) -> usize {
    while body.get(position).is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r')) {
        position += 1;
    }
    position
}

/// The JSON value that starts at `position` as raw text, and where it ends.
fn raw_value_at(body: &[u8], position: usize) -> Option<(Box<RawValue>, usize)> {
    let mut values = serde_json::Deserializer::from_slice(body.get(position..)?).into_iter::<Box<RawValue>>();
    let value = values.next()?.ok()?;
    Some((value, position + values.byte_offset()))
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking.
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const BODY: &str = r#"{"model":"m",  "messages":[{"role":"user","content":"hi \u00e9"}],"max_tokens": 4096,"temperature":0.10,"unknown":{"a":1.50,"b":[1e3,null]},"stream":true}"#;

    fn applied(setting: OutputCapParameter, body: &str) -> String {
        String::from_utf8(setting.apply(Bytes::from(body.to_owned())).to_vec()).unwrap()
    }

    #[test]
    fn the_default_leaves_the_bytes_alone() {
        assert_eq!(applied(OutputCapParameter::MaxTokens, BODY), BODY);
        assert_eq!(OutputCapParameter::from_body(&serde_json::json!({})), OutputCapParameter::MaxTokens);
    }

    #[test]
    fn the_name_is_changed_and_every_other_field_keeps_its_place_and_its_text() {
        let sent = applied(OutputCapParameter::MaxCompletionTokens, BODY);
        assert_eq!(
            sent,
            r#"{"model":"m","messages":[{"role":"user","content":"hi \u00e9"}],"temperature":0.10,"unknown":{"a":1.50,"b":[1e3,null]},"stream":true,"max_completion_tokens":4096}"#
        );
        let value: Value = serde_json::from_str(&sent).unwrap();
        assert!(value.get("max_tokens").is_none());
    }

    #[test]
    fn none_sends_no_limit_under_any_name() {
        let sent = applied(OutputCapParameter::None, r#"{"model":"m","max_tokens":10,"max_completion_tokens":20,"stream":true}"#);
        assert_eq!(sent, r#"{"model":"m","stream":true}"#);
    }

    #[test]
    fn a_body_without_a_limit_gets_none() {
        assert_eq!(applied(OutputCapParameter::MaxCompletionTokens, r#"{"model":"m","stream":true}"#), r#"{"model":"m","stream":true}"#);
    }

    #[test]
    fn a_body_that_is_not_an_object_is_passed_on_untouched() {
        for body in ["[1,2]", "not json", "", "\"max_tokens\""] {
            assert_eq!(applied(OutputCapParameter::None, body), body);
        }
    }

    #[test]
    fn the_setting_is_read_from_the_body_and_an_unknown_value_is_the_default() {
        let read = |value: Value| OutputCapParameter::from_body(&serde_json::json!({ "output_cap_parameter": value }));
        assert_eq!(read(serde_json::json!("max_completion_tokens")), OutputCapParameter::MaxCompletionTokens);
        assert_eq!(read(serde_json::json!("none")), OutputCapParameter::None);
        assert_eq!(read(serde_json::json!("max_tokens")), OutputCapParameter::MaxTokens);
        assert_eq!(read(serde_json::json!("bogus")), OutputCapParameter::MaxTokens);
        assert_eq!(read(Value::Null), OutputCapParameter::MaxTokens);
    }
}
