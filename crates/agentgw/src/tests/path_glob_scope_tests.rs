    use super::path_glob_matches;

    #[test]
    fn supports_repository_style_recursive_and_extension_globs() {
        assert!(path_glob_matches("src/lib.rs", "src/**"));
        assert!(path_glob_matches("src/deep/lib.rs", "src/**"));
        assert!(path_glob_matches("apps/server/src/lib.rs", "**/src/**"));
        assert!(path_glob_matches("src/lib.rs", "*.rs"));
        assert!(!path_glob_matches("src/lib.py", "*.rs"));
    }

    #[test]
    fn keeps_the_empty_root_scope_and_rejects_unrelated_paths() {
        assert!(path_glob_matches("", ""));
        assert!(!path_glob_matches("README.md", ""));
        assert!(!path_glob_matches("tests/lib.rs", "src/**"));
    }
