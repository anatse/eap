//! `apps/server/openapi.yaml` is the written contract of the API, and a whole document. It was once replaced by the truncated output of a tool (a
//! pasted warning on top, three thousand lines gone) and nothing noticed for a month, because nothing read it. These tests read it the way a client would.
use std::collections::BTreeSet;

const OPENAPI: &str = include_str!("../../openapi.yaml");

/// The contract parses as OpenAPI 3: one `components.schemas`, every path an object, no pasted tool output.
#[test]
fn the_openapi_contract_is_a_whole_openapi_document() {
    for marker in ["Warning: truncated output", "Total output lines", "tokens truncated"] {
        assert!(!OPENAPI.contains(marker), "the contract holds pasted tool output: {marker:?}");
    }
    let spec: openapiv3::OpenAPI = serde_yaml::from_str(OPENAPI).expect("openapi.yaml parses as an OpenAPI document");
    assert!(spec.openapi.starts_with("3."), "{}", spec.openapi);
    assert!(spec.paths.paths.len() >= 130, "the contract lists {} paths; it had 134 when it was last whole", spec.paths.paths.len());
}

/// Every schema a path or another schema points at is defined: a lost part of the file shows as a reference to nothing.
#[test]
fn every_schema_the_openapi_contract_refers_to_is_defined() {
    let spec: openapiv3::OpenAPI = serde_yaml::from_str(OPENAPI).expect("openapi.yaml parses as an OpenAPI document");
    let defined: BTreeSet<String> = spec.components.expect("components").schemas.keys().cloned().collect();
    let mut referred = BTreeSet::new();
    for piece in OPENAPI.split("#/components/schemas/").skip(1) {
        let name: String = piece.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')).collect();
        referred.insert(name);
    }
    let missing: Vec<_> = referred.difference(&defined).collect();
    assert!(missing.is_empty(), "the contract refers to schemas it does not define: {missing:?}");
    // Schemas added after the file was damaged are in it too.
    for added in ["ArchitectureDeploymentBinding", "DeploymentSecretRef", "DeploymentSecretRefUpsert"] {
        assert!(defined.contains(added), "{added} is missing from the contract");
    }
}
