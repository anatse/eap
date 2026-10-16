//! The estimate of the input of a model request: the size of the request without its response limit, as serialized JSON in UTF-8 bytes, divided
//! by four. Decision 2 of `model-deployment-token-budget` fixes it as approximate for good; the worker and the gateway read it from here.

use serde_json::{json, Value};

pub const ESTIMATE_METHOD: &str = "serialized_json_utf8_bytes_divided_by_4";

/// What the worker records about a request it is about to send: its sizes, the estimate of its input and the response limit it carries.
pub fn request_measurements(request: &Value) -> Result<Value, serde_json::Error> {
    let request_bytes_utf8 = serde_json::to_vec(request)?.len();
    let messages_bytes_utf8 = serde_json::to_vec(&request["messages"])?.len();
    let tools_bytes_utf8 = serde_json::to_vec(&request["tools"])?.len();
    let input_request_bytes_utf8 = input_bytes(request)?;
    Ok(json!({
        "request_bytes_utf8": request_bytes_utf8,
        "input_request_bytes_utf8": input_request_bytes_utf8,
        "messages_bytes_utf8": messages_bytes_utf8,
        "tools_bytes_utf8": tools_bytes_utf8,
        "estimated_input_tokens": estimate_of(input_request_bytes_utf8),
        "estimate_method": ESTIMATE_METHOD,
        "output_reserve_tokens": request.get("max_tokens").and_then(Value::as_u64)
    }))
}

/// The estimated input tokens of a request.
pub fn estimated_input_tokens(request: &Value) -> Result<u64, serde_json::Error> {
    Ok(estimate_of(input_bytes(request)?))
}

/// The same estimate from the bytes of a request as they were sent: for a caller that has the body and not the value it came from.
pub fn estimated_input_tokens_of_body(body: &[u8]) -> Result<u64, serde_json::Error> {
    estimated_input_tokens(&serde_json::from_slice::<Value>(body)?)
}

/// The size of the request without the response limit: the limit is not input, under whichever name the request carries it (a deployment may
/// name its limit `max_completion_tokens`, REQ-MGW-006).
fn input_bytes(request: &Value) -> Result<usize, serde_json::Error> {
    let mut input_request = request.clone();
    if let Some(fields) = input_request.as_object_mut() {
        fields.remove("max_tokens");
        fields.remove("max_completion_tokens");
    }
    Ok(serde_json::to_vec(&input_request)?.len())
}

fn estimate_of(input_request_bytes_utf8: usize) -> u64 {
    u64::try_from(input_request_bytes_utf8.saturating_add(3) / 4).unwrap_or(u64::MAX)
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking.
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn request() -> Value {
        json!({"model": "m", "messages": [{"role": "user", "content": "Прочитай файл и скажи, что в нём"}], "tools": [{"type": "function", "function": {"name": "read"}}],
               "stream": true, "stream_options": {"include_usage": true}, "max_tokens": 4096})
    }

    #[test]
    fn the_response_limit_is_not_input() {
        let with_limit = request();
        let mut without_limit = request();
        without_limit.as_object_mut().unwrap().remove("max_tokens");
        assert_eq!(estimated_input_tokens(&with_limit).unwrap(), estimated_input_tokens(&without_limit).unwrap());
    }

    /// REQ-MGW-006: a request that carries its limit as `max_completion_tokens` is estimated as one without a limit, not with the limit as input.
    #[test]
    fn the_response_limit_is_not_input_under_either_name() {
        let mut without_limit = request();
        without_limit.as_object_mut().unwrap().remove("max_tokens");
        let mut renamed = without_limit.clone();
        renamed["max_completion_tokens"] = json!(4096);
        assert_eq!(estimated_input_tokens(&renamed).unwrap(), estimated_input_tokens(&without_limit).unwrap());
        assert_eq!(estimated_input_tokens_of_body(&serde_json::to_vec(&renamed).unwrap()).unwrap(), estimated_input_tokens(&without_limit).unwrap());
    }

    #[test]
    fn the_estimate_is_a_quarter_of_the_serialized_bytes_rounded_up() {
        let mut without_limit = request();
        without_limit.as_object_mut().unwrap().remove("max_tokens");
        let bytes = serde_json::to_vec(&without_limit).unwrap().len();
        assert_eq!(estimated_input_tokens(&request()).unwrap(), bytes.div_ceil(4) as u64);
        let measured = request_measurements(&request()).unwrap();
        assert_eq!(measured["estimated_input_tokens"], estimated_input_tokens(&request()).unwrap());
        assert_eq!(measured["input_request_bytes_utf8"], bytes);
        assert_eq!(measured["estimate_method"], ESTIMATE_METHOD);
        assert_eq!(measured["output_reserve_tokens"], 4096);
    }

    /// The gateway has the bytes the worker sent, not the value: the two give the same estimate when the worker serialized the value
    /// with `serde_json`, as its transport does.
    #[test]
    fn the_estimate_from_the_bytes_that_were_sent_is_the_estimate_of_the_value_they_came_from() {
        let value = request();
        let sent = serde_json::to_vec(&value).unwrap();
        assert_eq!(estimated_input_tokens_of_body(&sent).unwrap(), estimated_input_tokens(&value).unwrap());
    }

    #[test]
    fn a_body_that_is_not_json_has_no_estimate() {
        assert!(estimated_input_tokens_of_body(b"not json").is_err());
    }
}
