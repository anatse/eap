//! CAG REQ-CAG-003 integration: the parser resolves a stable `scenario_id` for every scenario — the allocated token
//! verbatim, else the deterministic provisional id from the final requirement key (not a unit copy of the module).

use spec::parse;

#[test]
fn the_parser_resolves_scenario_identity_end_to_end() {
    let document = "## Requirements\n\n### Requirement: Classification\n<!-- id: REQ-CAG-003 -->\nThe platform MUST classify.\n\n#### Scenario: Allocated one\n<!-- scenario-id: SC-42 -->\n<!-- acceptance: required -->\n- **WHEN** a\n- **THEN** b\n\n#### Scenario: Provisional One\n- **WHEN** a\n- **THEN** b\n";
    let capability = parse("candidate-aware-merge-gate", document).expect("the spec parses");
    let requirement = &capability.requirements[0];
    let resolved: Vec<(&str, &str)> = requirement.scenarios.iter().map(|s| (s.name.as_str(), s.id.as_str())).collect();
    assert_eq!(
        resolved,
        vec![("Allocated one", "SC-42"), ("Provisional One", "PROV-SCEN-REQ-CAG-003-provisional-one")],
        "an allocated token is taken verbatim, an unnamed one gets a deterministic provisional id from the requirement key"
    );
}

#[test]
fn an_allocated_id_survives_a_body_edit_and_a_provisional_one_follows_the_requirement_key() {
    let base = |extra: &str| format!("## Requirements\n\n### Requirement: R\n<!-- id: REQ-X-001 -->\nIt MUST work.\n\n#### Scenario: S\n<!-- scenario-id: SC-7 -->\n- **WHEN** a\n- **THEN** b{extra}\n");
    let before = parse("cap", &base("")).expect("parses");
    let after = parse("cap", &base(" edited")).expect("parses");
    assert_eq!(before.requirements[0].scenarios[0].id, "SC-7");
    assert_eq!(after.requirements[0].scenarios[0].id, "SC-7", "an allocated id is stable across a body edit");

    let provisional = "## Requirements\n\n### Requirement: R\n<!-- id: REQ-X-001 -->\nIt MUST work.\n\n#### Scenario: S\n- **WHEN** a\n- **THEN** b\n";
    assert_eq!(
        parse("cap", provisional).expect("parses").requirements[0].scenarios[0].id,
        "PROV-SCEN-REQ-X-001-s"
    );
}

#[test]
fn two_scenarios_resolving_to_the_same_canonical_id_are_refused() {
    let document = "## Requirements\n\n### Requirement: One\n<!-- id: REQ-X-001 -->\nIt MUST.\n\n#### Scenario: A\n<!-- scenario-id: SAME -->\n- **WHEN** a\n\n### Requirement: Two\n<!-- id: REQ-X-002 -->\nIt MUST.\n\n#### Scenario: B\n<!-- scenario-id: SAME -->\n- **WHEN** b\n";
    let error = parse("cap", document).expect_err("a canonical id collision is refused, not silently merged");
    let message = error.to_string();
    assert!(message.contains("SAME") && message.contains("collides"), "{message}");
}

#[test]
fn distinct_provisional_ids_do_not_collide() {
    let document = "## Requirements\n\n### Requirement: R\n<!-- id: REQ-X-001 -->\nIt MUST.\n\n#### Scenario: First\n- **WHEN** a\n\n#### Scenario: Second\n- **WHEN** b\n";
    let capability = parse("cap", document).expect("distinct names yield distinct provisional ids");
    let ids: Vec<&str> = capability.requirements[0].scenarios.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["PROV-SCEN-REQ-X-001-first", "PROV-SCEN-REQ-X-001-second"]);
}
