    use super::backend_build_info;

    #[test]
    fn exposes_stable_backend_identity_fields() {
        let info = backend_build_info();
        assert_eq!(info.service, "server");
        assert!(!info.version.is_empty());
        assert!(!info.schema_head.is_empty());
        assert_eq!(info.schema_head, "0204");
    }
