    use super::{AgentGateway, ContextRetrievalInput};
    use auth::{Claims, pat::AgentScope};
    use common::RepoId;
    use serde_json::json;
    use uuid::Uuid;

    fn manifest(repo_id: RepoId) -> serde_json::Value {
        let source_sha = "0123456789abcdef0123456789abcdef01234567";
        json!({
            "repository": { "id": repo_id.as_uuid(), "source_sha": source_sha },
            "authoritative": {
                "specification": {
                    "identity": format!("specification:{repo_id}:{source_sha}"),
                    "source": { "repository_id": repo_id.as_uuid(), "source_sha": source_sha }
                }
            }
        })
    }

    #[test]
    fn accepts_authoritative_entries_with_their_own_repository_and_sha() {
        let repo_id = RepoId::new(Uuid::new_v4());
        assert!(AgentGateway::validate_authoritative_entries(&manifest(repo_id), repo_id, "0123456789abcdef0123456789abcdef01234567").is_ok());
    }

    #[test]
    fn retrieval_results_need_the_exact_execution_repository_ref_and_sha() {
        let repo_id = Uuid::new_v4();
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let result = |source_ref: &str, source_sha: &str| json!({
            "source": { "repository_id": repo_id, "source_ref": source_ref, "source_sha": source_sha },
            "evidence": { "text": "projection" }
        });
        let (kept, filtered) = AgentGateway::filter_retrieval_results(
            vec![result("refs/heads/release/2.4", sha), result("refs/heads/main", sha), result("refs/heads/release/2.4", "ffffffffffffffffffffffffffffffffffffffff")],
            &[json!({ "repository_id": repo_id, "source_ref": "refs/heads/release/2.4", "source_sha": sha })],
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(filtered.len(), 2);
        assert!(filtered.iter().all(|item| item["reason"].as_str().is_some_and(|reason| reason.contains("pinned execution participant"))));
    }

    #[test]
    fn rejects_authoritative_entries_from_another_repository() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let mut value = manifest(repo_id);
        value["authoritative"]["specification"]["source"]["repository_id"] = json!(Uuid::new_v4());
        assert!(AgentGateway::validate_authoritative_entries(&value, repo_id, "0123456789abcdef0123456789abcdef01234567").is_err());
    }

    #[test]
    fn unrestricted_scope_can_receive_the_specification() {
        let claims = Claims::from_subject_scoped("agent".to_string(), AgentScope::default());
        assert!(AgentGateway::specification_path_is_visible(&claims));
    }

    #[test]
    fn repository_path_scope_hides_the_specification_tree() {
        let claims = Claims::from_subject_scoped(
            "agent".to_string(),
            AgentScope { path_globs: Some(vec!["src/**".to_string()]), ..AgentScope::default() },
        );
        assert!(!AgentGateway::specification_path_is_visible(&claims));
    }

    #[test]
    fn openspec_path_scope_keeps_the_specification_visible() {
        let claims = Claims::from_subject_scoped(
            "agent".to_string(),
            AgentScope { path_globs: Some(vec!["openspec/**".to_string()]), ..AgentScope::default() },
        );
        assert!(AgentGateway::specification_path_is_visible(&claims));
    }

    #[test]
    fn retrieval_evidence_is_explicitly_non_authoritative() {
        let items = vec![ContextRetrievalInput {
            kind: "semantic_search_specifications".to_string(),
            query: "safe retry policy".to_string(),
            source: json!({ "repository_id": Uuid::new_v4(), "source_sha": "a".repeat(40) }),
            evidence: json!({ "requirement_key": "REQ-1", "distance": 0.12 }),
        }];
        let output = AgentGateway::serialize_retrieval_results(&items).unwrap();
        assert_eq!(output[0]["authority"], "retrieval");
        assert_eq!(output[0]["query"], "safe retry policy");
        assert_eq!(output[0]["evidence"]["requirement_key"], "REQ-1");
        assert!(output[0].get("authoritative").is_none());
    }

    #[test]
    fn malformed_retrieval_evidence_is_rejected() {
        let items = vec![ContextRetrievalInput {
            kind: "semantic_search_files".to_string(),
            query: " ".to_string(),
            source: json!({ "blob_oid": "deadbeef" }),
            evidence: serde_json::Value::Null,
        }];
        assert!(AgentGateway::serialize_retrieval_results(&items).is_err());
    }
    #[test]
    fn v1_edit_scope_is_an_array_validated_by_its_own_source_sha() {
        // REQ-ACI-009: v1 packs carry the edit scope as an array of entries (including the workspace-member
        // `area_directory`), each stamped with the pack's source sha. It is repository-backed content, so a missing or
        // foreign sha must still be refused -- but the array shape itself is not an error.
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let mut value = manifest(repo_id);
        value["authoritative"]["edit_scope"] = json!([
            { "path": "crates/model-core/src/", "via": "workspace_member", "found": false, "source_sha": sha, "reason": "area_directory" },
            { "path": "src/lib.rs", "via": "named_path", "found": true, "source_sha": sha, "content": "fn x() {}" }
        ]);
        assert!(AgentGateway::validate_authoritative_entries(&value, repo_id, sha).is_ok());
        value["authoritative"]["edit_scope"][0]["source_sha"] = json!("f".repeat(40));
        assert!(AgentGateway::validate_authoritative_entries(&value, repo_id, sha).is_err(), "an entry from another source must be refused");
    }

    #[test]
    fn v2_validates_each_repository_against_its_own_provenance() {
        let anchor = RepoId::new(Uuid::new_v4()); let other = RepoId::new(Uuid::new_v4());
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let value = json!({"schema_version":2,"repository":{"id":anchor.as_uuid(),"source_sha":sha},"authoritative":{"repositories":[
            {"repository":{"id":anchor.as_uuid(),"source_sha":sha},"specification":{"identity":"anchor","source":{"repository_id":anchor.as_uuid(),"source_sha":sha}}},
            {"repository":{"id":other.as_uuid(),"source_sha":sha},"specification":{"identity":"other","source":{"repository_id":other.as_uuid(),"source_sha":sha}}}
        ]}});
        assert!(AgentGateway::validate_authoritative_entries(&value, anchor, sha).is_ok());
    }
    #[test]
    fn the_context_manifest_hash_does_not_depend_on_key_order() {
        // JSONB hands object keys back in its own order; with `preserve_order` on, a hash over the `Value` as written
        // would differ from the one taken over the stored copy and the pack would read as tampered with.
        let written: serde_json::Value = serde_json::from_str(r#"{"scope":{"zeta":1,"alpha":2},"schema_version":2,"a":[{"y":1,"x":2}]}"#).unwrap();
        let stored: serde_json::Value = serde_json::from_str(r#"{"a":[{"x":2,"y":1}],"schema_version":2,"scope":{"alpha":2,"zeta":1}}"#).unwrap();
        assert_eq!(AgentGateway::context_manifest_hash(&written).unwrap(), AgentGateway::context_manifest_hash(&stored).unwrap());
    }

    #[test]
    fn v2_hash_is_stable_and_hidden_retrieval_is_omitted() {
        let visible = Uuid::new_v4(); let hidden = Uuid::new_v4();
        let manifest = json!({"schema_version":2,"scope":{"repositories":[visible]}});
        assert_eq!(AgentGateway::context_manifest_hash(&manifest).unwrap(), AgentGateway::context_manifest_hash(&manifest).unwrap());
        let items = vec![
            ContextRetrievalInput { kind:"semantic_search_files".into(), query:"visible".into(), source:json!({"repository_id":visible}), evidence:json!({"path":"src/lib.rs"}) },
            ContextRetrievalInput { kind:"semantic_search_files".into(), query:"hidden".into(), source:json!({"repository_id":hidden}), evidence:json!({"path":"secret.rs"}) },
        ];
        let kept: Vec<_> = AgentGateway::serialize_retrieval_results(&items).unwrap().into_iter().filter(|item| item.pointer("/source/repository_id").and_then(serde_json::Value::as_str).and_then(|id| Uuid::parse_str(id).ok()) == Some(visible)).collect();
        assert_eq!(kept.len(), 1); assert!(kept[0].to_string().contains("src/lib.rs")); assert!(!kept[0].to_string().contains("secret.rs"));
    }

