    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn lost_create_response_reuses_matching_job() {
        let execution_id = Uuid::new_v4();
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let mut existing = k8s_openapi::api::batch::v1::Job::default();
        existing.metadata.uid = Some("job-uid".into());
        existing.metadata.labels = Some(BTreeMap::from([(
            "enterprisegitplatform.io/validation-execution".into(),
            execution_id.simple().to_string(),
        )]));
        existing.metadata.annotations = Some(BTreeMap::from([(
            "enterprisegitplatform.io/implementation-sha".into(),
            sha.into(),
        )]));

        let recovered = recover_validation_job_after_create_error(Some(existing), execution_id, sha)
            .expect("lost create response should recover the already-created Job");
        assert_eq!(recovered.metadata.uid.as_deref(), Some("job-uid"));
    }
