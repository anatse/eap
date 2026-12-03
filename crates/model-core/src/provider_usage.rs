//! Preserve provider usage verbatim and give known counter names one shared interpretation.

use serde_json::{Value, json};

fn counter(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|value| i64::try_from(value).ok()))
}

fn first_counter(values: &[&Value]) -> Option<i64> {
    values.iter().find_map(|value| counter(value))
}

/// Build the receipt shared by the Model Gateway and managed worker. Provider
/// fields stay in `original`; normalized counters keep missing values unknown.
pub fn provider_usage_receipt(original: &Value) -> Value {
    let input = first_counter(&[&original["prompt_tokens"], &original["input_tokens"]]);
    let output = first_counter(&[&original["completion_tokens"], &original["output_tokens"]]);
    let cache_read = first_counter(&[
        &original["prompt_cache_hit_tokens"],
        &original["prompt_tokens_details"]["cached_tokens"],
        &original["cache_read_input_tokens"],
        &original["input_tokens_details"]["cached_tokens"],
    ]);
    let uncached = first_counter(&[
        &original["prompt_cache_miss_tokens"],
        &original["uncached_input_tokens"],
    ])
    .or_else(|| {
        input
            .zip(cache_read)
            .and_then(|(input, cached)| input.checked_sub(cached))
    });
    let cache_write = first_counter(&[
        &original["prompt_cache_write_tokens"],
        &original["cache_creation_input_tokens"],
        &original["cache_write_input_tokens"],
    ]);
    let credit = original
        .get("credit")
        .filter(|value| value.is_number())
        .cloned();

    json!({
        "original": original,
        "normalized": {
            "input_tokens": input,
            "uncached_input_tokens": uncached,
            "cache_read_input_tokens": cache_read,
            "cache_write_input_tokens": cache_write,
            "output_tokens": output,
            "total_tokens": counter(&original["total_tokens"]),
        },
        "cost": {
            "amount_micros": null,
            "currency": null,
            "price_source": null,
            "price_version": null,
            "provider_reported": credit.map(|amount| json!({
                "amount": amount,
                "unit": "credit",
                "source": "provider_usage",
            })),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::provider_usage_receipt;
    use serde_json::json;

    #[test]
    fn normalizes_provider_aliases_without_counting_cached_input_twice() {
        let receipt = provider_usage_receipt(&json!({
            "prompt_tokens": 7,
            "completion_tokens": 3,
            "total_tokens": 10,
            "prompt_cache_hit_tokens": 2,
            "prompt_cache_miss_tokens": 5,
            "prompt_cache_write_tokens": 4,
            "credit": 0.0123
        }));

        assert_eq!(receipt["normalized"]["input_tokens"], 7);
        assert_eq!(receipt["normalized"]["uncached_input_tokens"], 5);
        assert_eq!(receipt["normalized"]["cache_read_input_tokens"], 2);
        assert_eq!(receipt["normalized"]["cache_write_input_tokens"], 4);
        assert_eq!(receipt["normalized"]["output_tokens"], 3);
        assert_eq!(receipt["cost"]["amount_micros"], serde_json::Value::Null);
        assert_eq!(receipt["cost"]["provider_reported"]["amount"], 0.0123);
        assert_eq!(receipt["cost"]["provider_reported"]["unit"], "credit");
        assert_eq!(
            receipt["cost"]["provider_reported"]["source"],
            "provider_usage"
        );
    }

    #[test]
    fn recognizes_cache_creation_alias_and_keeps_absent_counters_unknown() {
        let receipt = provider_usage_receipt(&json!({
            "input_tokens": 12,
            "output_tokens": 2,
            "input_tokens_details": {"cached_tokens": 4},
            "cache_creation_input_tokens": 6
        }));

        assert_eq!(receipt["normalized"]["cache_read_input_tokens"], 4);
        assert_eq!(receipt["normalized"]["uncached_input_tokens"], 8);
        assert_eq!(receipt["normalized"]["cache_write_input_tokens"], 6);
        assert_eq!(
            receipt["normalized"]["total_tokens"],
            serde_json::Value::Null
        );
        assert_eq!(
            receipt["cost"]["provider_reported"],
            serde_json::Value::Null
        );
    }
}
