    use super::{CapabilitySummary, ListCapabilitiesOutput};
    use uuid::Uuid;

    #[test]
    fn serialized_output_carries_the_owning_system_id() {
        let system_id = Uuid::new_v4();
        let output = ListCapabilitiesOutput {
            system_id: Some(system_id),
            source_repo_id: Uuid::new_v4(),
            resolution: "system".to_string(),
            requested_repo_has_own_projection: true,
            source_sha: "deadbeef".to_string(),
            line_ref: None,
            last_good_sha: None,
            parse_error: None,
        line_ref: None,
            system_registration_out_of_date: false,
            capabilities: vec![CapabilitySummary {
                key: "agent-work-continuity".to_string(),
                title: Some("Agent work continuity".to_string()),
                purpose: None,
                requirement_count: 1,
            }],
        };

        let json = serde_json::to_value(output).expect("capability output should serialize");
        assert_eq!(json["system_id"], serde_json::json!(system_id));
    }
