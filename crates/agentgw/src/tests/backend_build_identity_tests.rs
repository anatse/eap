    use super::backend_build_info;
    use std::process::Command;

    #[test]
    fn reports_the_sha_embedded_in_this_backend_binary() {
        if std::env::var_os("APP_BUILD_SHA_PROBE").is_some() {
            let expected = option_env!("APP_BUILD_GIT_SHA").unwrap_or("unknown");
            assert_eq!(backend_build_info().git_sha, expected);
            return;
        }

        let output = Command::new(std::env::current_exe().expect("test executable path"))
            .args([
                "--exact",
                "backend_build_identity_tests::reports_the_sha_embedded_in_this_backend_binary",
            ])
            .env("APP_BUILD_SHA_PROBE", "1")
            .env("APP_BUILD_GIT_SHA", "runtime-override-sha")
            .output()
            .expect("run isolated build identity probe");
        assert!(
            output.status.success(),
            "isolated build identity probe failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
