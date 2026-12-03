//! Where the key of a deployment's provider is kept, and so whether the Model Gateway can use it (`model-gateway` REQ-MGW-007).
//!
//! The gateway reads a key from the platform's store and from nowhere else. The platform server shows the administrator, on the Models page,
//! whether a deployment's calls will be admitted; it asks this function, the same one the gateway asks, so the page cannot say "ready" for a
//! deployment the gateway will turn away.

use serde_json::Value;

/// The key of a provider as its catalog body declares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    /// The provider declares no key: an endpoint without authentication. The gateway sends none.
    NoKey,
    /// The key is a secret of the platform's own store, by name and (when the body pins one) version.
    Platform { name: String, version: Option<i64> },
    /// The key is held elsewhere (a Kubernetes Secret, say). The gateway does not admit calls with it.
    Outside { store: String, name: String },
}

impl KeySource {
    /// Reads the `secret_ref` of a provider's catalog body. An absent or `null` reference is no key; a reference whose store is not `platform`
    /// (or names no store at all) is outside the platform.
    pub fn of_provider(provider_body: &Value) -> Self {
        let reference = provider_body.get("secret_ref").unwrap_or(&Value::Null);
        if reference.is_null() {
            return Self::NoKey;
        }
        let name = reference.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
        match reference.get("store").and_then(Value::as_str) {
            Some("platform") => Self::Platform { name, version: reference.get("version").and_then(Value::as_i64) },
            other => Self::Outside { store: other.unwrap_or_default().to_owned(), name },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_provider_without_a_reference_has_no_key() {
        assert_eq!(KeySource::of_provider(&json!({ "base_url": "http://x/v1" })), KeySource::NoKey);
        assert_eq!(KeySource::of_provider(&json!({ "secret_ref": null })), KeySource::NoKey);
    }

    #[test]
    fn a_reference_to_the_platform_store_is_a_platform_key_with_its_pinned_version() {
        assert_eq!(
            KeySource::of_provider(&json!({ "secret_ref": { "store": "platform", "name": "k", "version": 3 } })),
            KeySource::Platform { name: "k".into(), version: Some(3) }
        );
        assert_eq!(
            KeySource::of_provider(&json!({ "secret_ref": { "store": "platform", "name": "k" } })),
            KeySource::Platform { name: "k".into(), version: None }
        );
    }

    #[test]
    fn any_other_store_is_outside_the_platform() {
        assert_eq!(
            KeySource::of_provider(&json!({ "secret_ref": { "store": "kubernetes", "name": "k", "version": 1 } })),
            KeySource::Outside { store: "kubernetes".into(), name: "k".into() }
        );
        assert_eq!(KeySource::of_provider(&json!({ "secret_ref": { "name": "k" } })), KeySource::Outside { store: String::new(), name: "k".into() });
        assert_eq!(KeySource::of_provider(&json!({ "secret_ref": { "store": "Platform", "name": "k" } })), KeySource::Outside { store: "Platform".into(), name: "k".into() });
    }
}
