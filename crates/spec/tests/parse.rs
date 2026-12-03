//! Task 9a-3's behaviour tests.
//!
//! Every fixture is a real file read with `include_str!`, per
//! `IMPLEMENTATION_PRINCIPLES.md` §4b — the test exercises the artifact,
//! not a copy of it. Two of the fixtures are not hand-written at all:
//! `openspec-emitted.md` and `no-ids.md` are the **verbatim output of
//! `@fission-ai/openspec@1.11.0`** from the 9a-2 spike, `openspec-emitted.md`
//! having been rewritten by the tool's own `archive` command. That makes
//! the central compatibility claim (**D4**: our ID comments survive the
//! real tool) checkable against what the tool actually produced, rather
//! than against my transcription of what it produces.

use spec::{check_unique_ids, parse, render, scenario_verifications, Capability, FindingKind, ParseError, RequirementId};

#[test]
fn scenario_verification_contracts_are_extracted_without_affecting_openspec_text() {
    let text = "- **WHEN** a session expires\n<!-- verify: context=ci/session; command=cargo test --locked -p auth -->\n";
    assert_eq!(
        scenario_verifications(text),
        vec![spec::ScenarioVerification {
            context: "ci/session".to_string(),
            command: Some("cargo test --locked -p auth".to_string()),
            required: false,
        }]
    );
    assert!(scenario_verifications("<!-- verify: context=bad context -->").is_empty());
    assert_eq!(scenario_verifications("<!-- an ordinary comment -->"), Vec::new());
}

const OPENSPEC_EMITTED: &str = include_str!("fixtures/openspec-emitted.md");
const NO_IDS: &str = include_str!("fixtures/no-ids.md");
const DUPLICATE_IN_FILE: &str = include_str!("fixtures/duplicate-in-file.md");
const AMBIGUOUS: &str = include_str!("fixtures/ambiguous.md");
const MALFORMED_ID: &str = include_str!("fixtures/malformed-id.md");

fn ids(cap: &Capability) -> Vec<(&str, &str)> {
    cap.requirements.iter().map(|r| (r.name.as_str(), r.id.as_str())).collect()
}

/// The load-bearing compatibility test. This fixture was produced by the
/// real tool, and it contains all three states at once: an ID the tool
/// preserved in the right place, an ID the tool relocated into the
/// previous scenario's text (silently mis-associating it), and a
/// requirement with a correctly-placed ID that arrived via a change
/// delta through `openspec archive`.
#[test]
fn the_real_tools_own_output_parses_with_the_identities_it_preserved() {
    let cap = parse("release-ids", OPENSPEC_EMITTED).expect("the tool's own output must parse");

    assert_eq!(cap.title.as_deref(), Some("Release IDs"));
    assert_eq!(cap.purpose.as_deref(), Some("Publishing tagged releases with attached artifacts."));

    assert_eq!(
        ids(&cap),
        vec![
            ("Release creation", "REQ-REL-001"),
            // REQ-REL-002 was written before this heading, so the tool
            // parsed it into the *previous* scenario. We refuse to
            // silently adopt it, and this requirement stays provisional.
            ("Artifact upload", "PROV-RELEASE-IDS-ARTIFACT-UPLOAD"),
            ("Release notes", "REQ-REL-003"),
        ]
    );

    let misplaced: Vec<_> = cap.findings.iter().filter(|f| f.kind == FindingKind::MisplacedId).collect();
    assert_eq!(misplaced.len(), 1, "exactly the one stray id the tool relocated: {:?}", cap.findings);
    assert!(misplaced[0].detail.contains("REQ-REL-002"), "{:?}", misplaced[0]);
    assert_eq!(misplaced[0].requirement.as_deref(), Some("Release creation"), "the stray id sits in this requirement's scenario");

    let missing: Vec<_> = cap.findings.iter().filter(|f| f.kind == FindingKind::MissingId).collect();
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].requirement.as_deref(), Some("Artifact upload"));

    // Scenarios survive with their bodies attached to the right owner.
    let creation = &cap.requirements[0];
    assert_eq!(creation.scenarios.len(), 1);
    assert_eq!(creation.scenarios[0].name, "Maintainer creates a release");
    assert!(creation.scenarios[0].text.contains("**WHEN** a maintainer creates a release for tag v1.0.0"));
    // The stray comment stays in the bytes it was found in, rather than
    // being dropped — see the round-trip test.
    assert!(creation.scenarios[0].text.contains("REQ-REL-002"));
    assert!(!creation.text.contains("REQ-REL-001"), "an adopted id is identity, not body text");
}

/// Error path 1 of the two the task's DoD names: **a missing ID is a
/// finding, not a refusal** — the requirement is still projected, under
/// a key that makes it visible and therefore fixable (**D5**).
#[test]
fn a_missing_id_is_a_finding_and_the_requirement_is_still_projected() {
    let cap = parse("release", NO_IDS).expect("a spec with no ids at all is a normal spec");

    assert_eq!(cap.requirements.len(), 1);
    assert!(matches!(cap.requirements[0].id, RequirementId::Provisional(_)));
    assert_eq!(cap.requirements[0].id.as_str(), "PROV-RELEASE-RELEASE-CREATION");
    assert_eq!(cap.findings.len(), 1);
    assert_eq!(cap.findings[0].kind, FindingKind::MissingId);
}

/// The provisional key must not churn: the same un-ID'd requirement has
/// to keep the same key across imports, or every push rewrites the
/// projection and every link to it breaks.
#[test]
fn a_provisional_key_is_deterministic() {
    let a = parse("release", NO_IDS).unwrap();
    let b = parse("release", NO_IDS).unwrap();
    assert_eq!(ids(&a), ids(&b));
    // ...and it is derived from the capability, so the same requirement
    // name in a different capability is a different key.
    let elsewhere = parse("packaging", NO_IDS).unwrap();
    assert_ne!(ids(&a), ids(&elsewhere));
}

/// Error path 2: **a duplicate ID within a System is an error** — there
/// is no honest projection of two requirements with one identity
/// (**D5**). This is the cross-capability case, which is the one D5
/// actually specifies.
#[test]
fn a_duplicate_id_across_capabilities_is_an_error() {
    let one = parse("release", "### Requirement: A\n<!-- id: REQ-SHARED-001 -->\nText.\n").unwrap();
    let two = parse("packaging", "### Requirement: B\n<!-- id: REQ-SHARED-001 -->\nText.\n").unwrap();

    assert!(check_unique_ids(std::slice::from_ref(&one)).is_ok(), "one capability alone is fine");

    let duplicates = check_unique_ids(&[one, two]).expect_err("the same id in two capabilities must be rejected");
    assert_eq!(duplicates.len(), 1);
    assert_eq!(duplicates[0].id, "REQ-SHARED-001");
    assert_eq!(duplicates[0].claimants, vec![("release".to_string(), "A".to_string()), ("packaging".to_string(), "B".to_string())]);
}

#[test]
fn a_duplicate_id_within_one_file_is_an_error() {
    let err = parse("duplicate", DUPLICATE_IN_FILE).expect_err("one id cannot name two requirements");
    assert_eq!(err, ParseError::DuplicateRequirementId { id: "REQ-DUP-001".to_string(), first: "First".to_string(), second: "Second".to_string() });
}

#[test]
fn two_ids_on_one_requirement_are_ambiguous() {
    let err = parse("ambiguous", AMBIGUOUS).expect_err("a requirement with two ids has no identity");
    assert_eq!(
        err,
        ParseError::AmbiguousRequirementId { requirement: "Two identities".to_string(), first: "REQ-AMB-001".to_string(), second: "REQ-AMB-002".to_string() }
    );
}

#[test]
fn a_malformed_id_is_a_finding_not_an_identity() {
    let cap = parse("malformed", MALFORMED_ID).expect("a broken id must not hide the requirement");
    assert_eq!(cap.requirements[0].id.as_str(), "PROV-MALFORMED-BAD-ID");
    assert_eq!(cap.findings[0].kind, FindingKind::MalformedId);
    // Not adopted, and not thrown away either.
    assert!(cap.requirements[0].text.contains("not-a-req-id"));
}

/// A capability id comes from a path inside a git tree, which is content
/// an untrusted author controls.
#[test]
fn a_capability_id_that_could_escape_its_directory_is_rejected() {
    for bad in ["../escape", "a/b", "", "Release", "with space"] {
        assert!(matches!(parse(bad, NO_IDS), Err(ParseError::InvalidCapabilityId { .. })), "{bad:?} must be rejected");
    }
}

#[test]
fn a_scenario_outside_any_requirement_is_an_error() {
    let err = parse("stray", "# T\n\n#### Scenario: Orphan\n- **WHEN** x\n").expect_err("a scenario must belong to a requirement");
    assert!(matches!(err, ParseError::ScenarioOutsideRequirement { .. }), "{err:?}");
}

#[test]
fn an_oversized_file_is_refused_before_it_is_scanned() {
    let huge = "x".repeat(spec::MAX_FILE_BYTES + 1);
    assert!(matches!(parse("big", &huge), Err(ParseError::TooLarge { .. })));
}

/// Rendering normalises the ID to its canonical position, and parsing
/// the result reproduces the model exactly — findings included, which is
/// what proves the misplaced and malformed comments survive in the bytes
/// instead of being silently discarded.
#[test]
fn render_round_trips_every_fixture() {
    for (id, source) in [("release-ids", OPENSPEC_EMITTED), ("release", NO_IDS), ("malformed", MALFORMED_ID)] {
        let original = parse(id, source).unwrap();
        let rendered = render(&original);
        let reparsed = parse(id, &rendered).unwrap_or_else(|e| panic!("re-parsing rendered {id} failed: {e}"));
        assert_eq!(reparsed, original, "round-trip changed the model for {id}\n--- rendered ---\n{rendered}");
        assert_eq!(render(&reparsed), rendered, "rendering is not idempotent for {id}");
    }
}

/// The canonical position is the line immediately after the heading —
/// the one position the 9a-2 spike proved OpenSpec associates correctly.
#[test]
fn render_puts_the_id_immediately_after_its_heading() {
    let cap = parse("release-ids", OPENSPEC_EMITTED).unwrap();
    let rendered = render(&cap);
    assert!(rendered.contains("### Requirement: Release creation\n<!-- id: REQ-REL-001 -->\n"), "{rendered}");
    // A provisional key is ours, not the file's, and must never be
    // written back as though it were an allocated identity.
    assert!(!rendered.contains("PROV-"), "{rendered}");
}
