    use super::{validate_workspace_branch_prefix, validate_workspace_component, workspace_diverged};

    #[test]
    fn equal_live_tip_is_not_diverged() {
        assert!(!workspace_diverged(Some("abc"), Some("abc")));
    }

    #[test]
    fn changed_live_tip_is_diverged() {
        assert!(workspace_diverged(Some("abc"), Some("def")));
    }

    #[test]
    fn missing_live_tip_after_snapshot_is_diverged() {
        assert!(workspace_diverged(Some("abc"), None));
    }

    #[test]
    fn missing_snapshot_is_not_reported_as_divergence() {
        assert!(!workspace_diverged(None, Some("abc")));
        assert!(!workspace_diverged(None, None));
    }

    #[test]
    fn workspace_identity_inputs_reject_path_traversal() {
        assert!(validate_workspace_component("demo-1", "workspace_key").is_ok());
        assert!(validate_workspace_component("demo/1", "workspace_key").is_err());
        assert!(validate_workspace_component(".", "workspace_key").is_err());
        assert!(validate_workspace_branch_prefix("agent/workspace").is_ok());
        assert!(validate_workspace_branch_prefix("agent/../main").is_err());
        assert!(validate_workspace_branch_prefix("agent/./main").is_err());
    }
