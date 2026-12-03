    use super::backend_build_info;

    #[test]
    fn exposes_stable_backend_identity_fields() {
        let info = backend_build_info();
        assert_eq!(info.service, "server");
        assert!(!info.version.is_empty());
        assert!(!info.schema_head.is_empty());
    }

    /// The default `schema_head` is the number of the newest Liquibase changelog of the repository, read from `db/changelogs`
    /// itself, so that a new migration without the constant is red here and not found on a stand.
    #[test]
    fn the_schema_head_is_the_newest_changelog_of_the_repository() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../db/changelogs");
        let newest = std::fs::read_dir(&directory).unwrap().filter_map(|entry| entry.ok()?.file_name().into_string().ok()).filter_map(|name| name.split('-').next().filter(|number| number.len() == 4 && number.chars().all(|c| c.is_ascii_digit())).map(str::to_owned)).max().unwrap();
        assert_eq!(backend_build_info().schema_head, newest);
    }
