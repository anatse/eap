//! CAG Stage A, task 1.1/1.2 (REQ-CAG-003, design D3/D4): stable scenario identity and a versioned content
//! fingerprint.
//!
//! The existing `scenario_key` is a content hash (it changes whenever the text changes), so it cannot serve as an
//! identity. This module separates the two:
//! - [`scenario_id`] is the stable identity — an allocated `<!-- scenario-id: … -->` token when present, else the
//!   deterministic provisional `PROV-SCEN-<requirement>-<name>`;
//! - [`scenario_fingerprint`] is the versioned content fingerprint (`cag-fp/1:`) over the canonicalised normative
//!   fields, so a changed text/verify/requiredness changes the fingerprint while the identity stays.

use sha2::{Digest, Sha256};

/// The versioned prefix of the content fingerprint. Bumping it invalidates every earlier fingerprint on purpose.
pub const FINGERPRINT_VERSION: &str = "cag-fp/1";

/// The comment that carries an allocated stable scenario id inside the scenario body.
const SCENARIO_ID_COMMENT: &str = "<!-- scenario-id:";

/// One explicitly declared verify instruction, as the fingerprint sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintVerification {
    pub context: String,
    pub command: Option<String>,
}

/// Canonical whitespace: the fingerprint must not change because an author re-wrapped a line.
fn canonical(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn slug(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Reads the allocated `<!-- scenario-id: … -->` token from a scenario body, if it carries one.
pub fn parse_scenario_id(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix(SCENARIO_ID_COMMENT) else { continue };
        let Some(rest) = rest.strip_suffix("-->") else { continue };
        let id = rest.trim();
        if !id.is_empty() {
            return Some(id.to_owned());
        }
    }
    None
}

/// The deterministic provisional identity of a scenario that has no allocated token yet. Stable across imports and
/// unchanged by a body edit; a rename yields a different provisional id (the recognised remove+add, design D3).
pub fn provisional_scenario_id(requirement_id: &str, name: &str) -> String {
    format!("PROV-SCEN-{requirement_id}-{}", slug(name))
}

/// The canonical identity: the allocated token when present, else the provisional one.
pub fn scenario_id(requirement_id: &str, name: &str, text: &str) -> String {
    parse_scenario_id(text).unwrap_or_else(|| provisional_scenario_id(requirement_id, name))
}

/// The versioned content fingerprint over the canonicalised normative fields (design D4). Deterministic field order,
/// canonical text, and verify instructions sorted by context; the version prefix makes a change of the covered field
/// set observable.
pub fn scenario_fingerprint(
    capability_id: &str,
    requirement_id: &str,
    id: &str,
    name: &str,
    text: &str,
    required: bool,
    verifications: &[FingerprintVerification],
) -> String {
    let mut ordered = verifications.to_vec();
    ordered.sort_by(|left, right| left.context.cmp(&right.context).then(left.command.cmp(&right.command)));
    let mut digest = Sha256::new();
    digest.update(FINGERPRINT_VERSION.as_bytes());
    digest.update([0]);
    digest.update(capability_id.as_bytes());
    digest.update([0]);
    digest.update(requirement_id.as_bytes());
    digest.update([0]);
    digest.update(id.as_bytes());
    digest.update([0]);
    digest.update(canonical(name).as_bytes());
    digest.update([0]);
    digest.update(canonical(text).as_bytes());
    digest.update([0]);
    digest.update([u8::from(required)]);
    for verification in ordered {
        digest.update([0]);
        digest.update(verification.context.as_bytes());
        digest.update([0]);
        digest.update(verification.command.unwrap_or_default().as_bytes());
    }
    let hex: String = digest.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{FINGERPRINT_VERSION}:{hex}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "<!-- acceptance: required -->\n- **WHEN** a\n- **THEN** b";
    fn verify() -> Vec<FingerprintVerification> {
        vec![FingerprintVerification { context: "ci/x".to_owned(), command: Some("cargo test".to_owned()) }]
    }

    #[test]
    fn an_allocated_id_is_read_and_a_provisional_one_is_deterministic() {
        assert_eq!(parse_scenario_id(TEXT), None);
        assert_eq!(provisional_scenario_id("REQ-CAG-001", "Partial → Full"), "PROV-SCEN-REQ-CAG-001-partial-full");
        let with_id = "<!-- scenario-id: SC-42 -->\n- **WHEN** a";
        assert_eq!(parse_scenario_id(with_id), Some("SC-42".to_owned()));
        assert_eq!(scenario_id("REQ-X", "Name", with_id), "SC-42");
    }

    #[test]
    fn editing_the_body_does_not_change_the_identity_but_changes_the_fingerprint() {
        let before = scenario_fingerprint("cap", "REQ-X", "SC-1", "Name", TEXT, true, &verify());
        let reflowed = scenario_fingerprint("cap", "REQ-X", "SC-1", "Name", &TEXT.replace(' ', "  \n "), true, &verify());
        assert_eq!(before, reflowed, "canonical whitespace keeps the fingerprint");
        let edited = scenario_fingerprint("cap", "REQ-X", "SC-1", "Name", &format!("{TEXT} changed"), true, &verify());
        assert_ne!(before, edited, "a body edit changes the fingerprint");
        assert_eq!(scenario_id("REQ-X", "Name", TEXT), scenario_id("REQ-X", "Name", &format!("{TEXT} changed")));
    }

    #[test]
    fn requiredness_and_verify_instructions_are_part_of_the_fingerprint() {
        let base = scenario_fingerprint("cap", "REQ-X", "SC-1", "Name", TEXT, true, &verify());
        assert_ne!(base, scenario_fingerprint("cap", "REQ-X", "SC-1", "Name", TEXT, false, &verify()), "requiredness counts");
        let other_context = [FingerprintVerification { context: "ci/y".into(), command: Some("cargo test".into()) }];
        assert_ne!(base, scenario_fingerprint("cap", "REQ-X", "SC-1", "Name", TEXT, true, &other_context), "verify context counts");
        assert!(base.starts_with("cag-fp/1:"), "the fingerprint is versioned");
    }
}
