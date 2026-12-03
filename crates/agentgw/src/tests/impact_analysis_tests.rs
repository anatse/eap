    use super::{impact_binding_matches_paths, impact_canonical_path, impact_resolve_repo_url};

    #[test]
    fn resolves_absolute_and_scp_repository_urls_to_canonical_paths() {
        assert_eq!(impact_resolve_repo_url("team/app", "https://git.example/team/lib.git"), Some("team/lib".to_string()));
        assert_eq!(impact_resolve_repo_url("team/app", "git@git.example:team/lib.git"), Some("team/lib".to_string()));
        assert_eq!(impact_resolve_repo_url("team/app", "../shared/lib.git"), Some("shared/lib".to_string()));
    }

    #[test]
    fn keeps_repository_namespace_and_rejects_empty_urls() {
        assert_eq!(impact_resolve_repo_url("team/app", "https://git.example/lib.git"), Some("lib".to_string()));
        assert_eq!(impact_resolve_repo_url("team/app", "../other.git"), Some("other".to_string()));
        assert_eq!(impact_resolve_repo_url("team/app", ""), None);
        assert_eq!(impact_canonical_path("../../".to_string()), None);
    }

    #[test]
    fn path_filter_requires_a_matching_architecture_binding() {
        assert!(impact_binding_matches_paths(Some("src/**"), &["src/lib.rs".to_string()]));
        assert!(!impact_binding_matches_paths(Some("src/**"), &["tests/lib.rs".to_string()]));
        assert!(impact_binding_matches_paths(None, &["anywhere.txt".to_string()]));
        assert!(impact_binding_matches_paths(Some("src/**"), &[]));
    }
