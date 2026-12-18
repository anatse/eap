    use super::*;

    #[test]
    fn checkout_fetches_only_the_requested_sha_with_parent_and_uses_fetch_head() {
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let command = vec!["git".to_string(), "diff".to_string(), "--check".to_string(), "HEAD^".to_string(), "HEAD".to_string()];
        let script = validation_checkout_script("https://git:token@example.test/repo.git", sha);

        assert!(script.contains("git init --quiet"));
        assert!(script.contains(&format!("git -c http.sslVerify=false fetch --quiet --depth=2 origin '{sha}'")));
        assert!(script.contains("git checkout --quiet --detach FETCH_HEAD"));
        assert!(script.contains(&format!("test \"$(git rev-parse HEAD)\" = '{sha}'")));
        assert!(!script.contains("git clone"));
        assert!(!script.contains("--all"));
        let command_script = validation_command_script(&command);
        assert!(command_script.contains("cd /tmp/workspace"));
        assert!(command_script.contains("'git' 'diff' '--check' 'HEAD^' 'HEAD'"));
        let login_command = validation_command_script(&["sh".to_string(), "-lc".to_string(), "cargo check".to_string()]);
        assert!(login_command.contains("'export PATH=/usr/local/cargo/bin:$PATH; cargo check'"));
    }

    #[test]
    fn repository_task_graph_is_topologically_ordered_and_emits_task_identity() {
        let yaml = br#"
tasks:
  - id: test
    type: test
    depends_on: [build]
    command: ["make", "test-ci"]
  - id: build
    type: build
    command: ["make", "build-ci"]
"#;
        let commands = parse_validation_task_graph(yaml).expect("valid graph");
        assert_eq!(commands.iter().map(|task| task.id.as_str()).collect::<Vec<_>>(), vec!["build", "test"]);
        let script = validation_commands_script(&commands);
        assert!(script.contains("TASK_RESULT id=%s type=%s status=started"));
        assert!(script.contains("'build' 'build'"));
        assert!(script.contains("'test' 'test'"));
    }

    #[test]
    fn repository_task_graph_rejects_duplicate_unknown_and_cyclic_tasks() {
        let duplicate = br#"tasks:
  - id: build
    type: build
    command: ["make"]
  - id: build
    type: test
    command: ["make"]
"#;
        assert!(parse_validation_task_graph(duplicate).is_err());

        let unknown = br#"tasks:
  - id: test
    type: test
    depends_on: [missing]
    command: ["make"]
"#;
        assert!(parse_validation_task_graph(unknown).unwrap_err().contains("unknown task"));

        let cyclic = br#"tasks:
  - id: a
    type: build
    depends_on: [b]
    command: ["make"]
  - id: b
    type: test
    depends_on: [a]
    command: ["make"]
"#;
        assert!(parse_validation_task_graph(cyclic).unwrap_err().contains("cycle"));
    }

    #[test]
    fn task_result_markers_parse_the_fields_the_script_actually_emits() {
        let logs = "noise before\nTASK_RESULT id=build type=build status=started ts=1000\nbuild output\nTASK_RESULT id=build type=build status=success ts=1001\nTASK_RESULT id=test type=test status=failure exit_code=7 ts=1002\nnot a marker line\n";
        let markers = parse_task_result_markers(logs);
        assert_eq!(
            markers,
            vec![
                TaskResultMarker { id: "build".into(), status: TaskMarkerStatus::Started, exit_code: None, timestamp: Some(1000) },
                TaskResultMarker { id: "build".into(), status: TaskMarkerStatus::Success, exit_code: None, timestamp: Some(1001) },
                TaskResultMarker { id: "test".into(), status: TaskMarkerStatus::Failure, exit_code: Some(7), timestamp: Some(1002) },
            ]
        );
    }

    #[test]
    fn task_logs_slice_keeps_only_the_one_tasks_own_output() {
        let logs = "TASK_RESULT id=build type=build status=started ts=1000\nbuild line one\nbuild line two\nTASK_RESULT id=build type=build status=success ts=1001\nTASK_RESULT id=test type=test status=started ts=1002\ntest line\nTASK_RESULT id=test type=test status=failure exit_code=1 ts=1003\n";
        assert_eq!(task_logs_slice(logs, "build"), "build line one\nbuild line two");
        assert_eq!(task_logs_slice(logs, "test"), "test line");
    }

    #[tokio::test]
    async fn persist_validation_task_results_writes_canonical_and_declared_contexts_and_marks_unreached_tasks_skipped() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/repo-{repo_id}"))
            .execute(&pool)
            .await
            .unwrap();
        let check_runs: Arc<dyn CheckRunRepository> = Arc::new(metadata::PostgresCheckRunRepository::new(pool));
        let sha = common::Oid::new("a".repeat(40)).unwrap();
        let commands = vec![
            ValidationCommand { id: "build".into(), task_type: "build".into(), command: vec!["true".into()], contexts: vec!["ci/scenario/build".into()], runner: None, services: Vec::new(), image: None },
            ValidationCommand { id: "test".into(), task_type: "test".into(), command: vec!["false".into()], contexts: Vec::new(), runner: None, services: Vec::new(), image: None },
            ValidationCommand { id: "package".into(), task_type: "package".into(), command: vec!["true".into()], contexts: Vec::new(), runner: None, services: Vec::new(), image: None },
        ];
        // The script (`validation_commands_script`) exits after the first failing task, so
        // `package` is declared but never actually runs -- no marker for it at all.
        let logs = "TASK_RESULT id=build type=build status=started ts=1000\nbuild output\nTASK_RESULT id=build type=build status=success ts=1001\nTASK_RESULT id=test type=test status=started ts=1002\ntest failing output\nTASK_RESULT id=test type=test status=failure exit_code=1 ts=1003\n";
        let job_started_at = chrono::DateTime::from_timestamp(1000, 0).unwrap();
        let job_finished_at = chrono::DateTime::from_timestamp(1003, 0).unwrap();

        persist_validation_task_results(check_runs.as_ref(), repo_id, &sha, "acme/widgets", &commands, logs, job_started_at, job_finished_at).await;

        let build_canonical = check_runs.list_check_runs_by_context_prefix(repo_id, "build-task/build").await.unwrap();
        assert_eq!(build_canonical.len(), 1);
        assert_eq!(build_canonical[0].conclusion, Some(CheckConclusion::Success));
        let build_scenario = check_runs.list_check_runs_by_context_prefix(repo_id, "ci/scenario/build").await.unwrap();
        assert_eq!(build_scenario.len(), 1);
        assert_eq!(build_scenario[0].details, build_canonical[0].details, "the declared scenario context must carry the exact same result");

        let test_run = check_runs.list_check_runs_by_context_prefix(repo_id, "build-task/test").await.unwrap();
        assert_eq!(test_run[0].conclusion, Some(CheckConclusion::Failure));
        assert!(test_run[0].details["logs"].as_str().unwrap().contains("test failing output"));

        let package_run = check_runs.list_check_runs_by_context_prefix(repo_id, "build-task/package").await.unwrap();
        assert_eq!(package_run.len(), 1, "a never-reached task must still be persisted, not silently dropped");
        assert_eq!(package_run[0].conclusion, Some(CheckConclusion::Cancelled));
        assert!(package_run[0].details["logs"].as_str().unwrap().contains("skipped"));
    }

    /// `repository-native-build-tasks` 3.1/REQ-RBT-006: a repository with
    /// only `.platform/verify.yaml` gets the exact same structured,
    /// persisted result a declared task would -- not a second,
    /// legacy-only code path, and not silently skipped.
    #[tokio::test]
    async fn persist_validation_task_results_persists_the_synthetic_legacy_verify_task_like_any_other() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/repo-{repo_id}"))
            .execute(&pool)
            .await
            .unwrap();
        let check_runs: Arc<dyn CheckRunRepository> = Arc::new(metadata::PostgresCheckRunRepository::new(pool));
        let sha = common::Oid::new("a".repeat(40)).unwrap();
        let commands = vec![ValidationCommand { id: "legacy-verify".into(), task_type: "legacy".into(), command: vec!["true".into()], contexts: Vec::new(), runner: None, services: Vec::new(), image: None }];
        let logs = "TASK_RESULT id=legacy-verify type=legacy status=started ts=1000\nverify output\nTASK_RESULT id=legacy-verify type=legacy status=success ts=1001\n";
        let job_started_at = chrono::DateTime::from_timestamp(1000, 0).unwrap();
        let job_finished_at = chrono::DateTime::from_timestamp(1001, 0).unwrap();

        persist_validation_task_results(check_runs.as_ref(), repo_id, &sha, "acme/widgets", &commands, logs, job_started_at, job_finished_at).await;

        let legacy_run = check_runs.list_check_runs_by_context_prefix(repo_id, "build-task/legacy-verify").await.unwrap();
        assert_eq!(legacy_run.len(), 1, "a verify.yaml-only repository must still get a durable, structured result");
        assert_eq!(legacy_run[0].conclusion, Some(CheckConclusion::Success));
        assert!(legacy_run[0].details["logs"].as_str().unwrap().contains("verify output"));
    }

    #[test]
    fn validation_log_truncation_preserves_the_failure_tail() {
        let logs = format!("head\n{}\ntail-error: OOMKilled", "x".repeat(256));
        let truncated = truncate_validation_logs(logs, 96);

        assert!(truncated.len() <= 96);
        assert!(truncated.starts_with("head"));
        assert!(truncated.contains("tail-error: OOMKilled"));
        assert!(truncated.contains("middle truncated"));
    }

    /// A long job log is cut in the middle before the task markers are read. A task whose markers sat in the cut
    /// part then looked never reached and was stored as `cancelled`, although it ran and passed.
    #[test]
    fn task_markers_that_sit_in_the_cut_middle_of_a_long_log_survive_truncation() {
        let filler = "compiling a crate\n".repeat(8 * 1024);
        let mut logs = String::from("TASK_RESULT id=first type=test status=started ts=1\nTASK_RESULT id=first type=test status=success exit_code=0 ts=2\n");
        for (id, ts) in [("middle-a", 10), ("middle-b", 20)] {
            logs.push_str(&format!("TASK_RESULT id={id} type=test status=started ts={ts}\n{filler}TASK_RESULT id={id} type=test status=success exit_code=0 ts={}\n", ts + 1));
        }
        logs.push_str("TASK_RESULT id=last type=test status=started ts=90\nTASK_RESULT id=last type=test status=success exit_code=0 ts=91\n");
        assert!(logs.len() > 2 * VALIDATION_LOG_BYTE_LIMIT, "the fixture must be cut");

        let truncated = truncate_validation_logs(logs, VALIDATION_LOG_BYTE_LIMIT);
        let markers = parse_task_result_markers(&truncated);

        assert!(truncated.len() <= VALIDATION_LOG_BYTE_LIMIT);
        for id in ["first", "middle-a", "middle-b", "last"] {
            assert!(
                markers.iter().any(|marker| marker.id == id && marker.status == TaskMarkerStatus::Success),
                "the terminal marker of {id} was lost by truncation"
            );
        }
    }

    #[test]
    fn validation_result_opens_its_own_execution_not_the_commit_diff() {
        // REQ-VAL-007: the check's own result is the execution log, so the link names the execution even
        // while the Job runs. The reader follows it to the log, not to a diff they cannot act on.
        let repo_id = RepoId::new(Uuid::parse_str("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa").unwrap());
        let execution_id = Uuid::parse_str("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb").unwrap();
        assert_eq!(
            validation_target_url(repo_id, execution_id),
            "/repos/aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa/validations?execution=bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb"
        );
        let sha = common::Oid::new("0123456789abcdef0123456789abcdef01234567").unwrap();
        assert_eq!(
            commit_target_url(repo_id, &sha),
            "/repos/aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa/commits/0123456789abcdef0123456789abcdef01234567",
            "a check that never got an execution still points at its commit"
        );
    }

    #[test]
    fn validation_outcomes_map_onto_check_conclusions_exhaustively() {
        assert_eq!(validation_outcome_to_check("completed"), (CheckStatus::Completed, CheckConclusion::Success));
        assert_eq!(validation_outcome_to_check("job failed"), (CheckStatus::Completed, CheckConclusion::Failure));
        assert_eq!(validation_outcome_to_check("timed out"), (CheckStatus::Completed, CheckConclusion::TimedOut));
        assert_eq!(
            validation_outcome_to_check("error: no reachable Kubernetes cluster"),
            (CheckStatus::Completed, CheckConclusion::ActionRequired),
            "a tool-level failure (never reached a real Job) must still resolve to a real, human-actionable conclusion, not be silently dropped"
        );
        assert_eq!(
            validation_outcome_to_check("some future outcome string this function doesn't know about yet"),
            (CheckStatus::Completed, CheckConclusion::ActionRequired),
            "an unrecognized outcome must fail toward 'a human needs to look', never toward a silent Success"
        );
    }

#[cfg(test)]
mod live_progress_tests {
    use super::*;

    const MARKERS: &str = "TASK_RESULT id=a type=test status=started ts=1\nTASK_RESULT id=a type=test status=success ts=2\nTASK_RESULT id=b type=test status=started ts=3\n";

    #[test]
    fn the_current_task_is_the_last_started_one_without_a_terminal_marker() {
        assert_eq!(current_validation_task(MARKERS).as_deref(), Some("b"));
        assert_eq!(current_validation_task("TASK_RESULT id=a type=test status=started ts=1\nTASK_RESULT id=a type=test status=failure ts=2\n"), None);
        assert_eq!(current_validation_task("compiling...\n"), None);
        assert_eq!(current_validation_task(&format!("{MARKERS}TASK_RESULT id=b type=test status=success ts=4\nTASK_RESULT id=c type=test status=started ts=5\n")).as_deref(), Some("c"));
    }

    #[test]
    fn a_live_log_is_masked_before_it_is_stored_and_keeps_its_markers_when_cut() {
        let pat = "pat_0f0f0f0f-0000-0000-0000-000000000000_0123456789abcdef0123456789abcdef";
        let clone_url = "https://git:SECRET@host/repo.git";
        let raw = format!("fetch {clone_url} with {pat}\n{MARKERS}{}\nerror: the tail\n", "x".repeat(2 * VALIDATION_LOG_BYTE_LIMIT));
        let (diagnostics, task) = live_validation_progress(raw, pat, clone_url);

        assert!(!diagnostics.contains(pat) && !diagnostics.contains("SECRET"), "a credential was stored in a running log");
        assert!(diagnostics.len() <= VALIDATION_LOG_BYTE_LIMIT);
        assert!(diagnostics.contains("TASK_RESULT id=b type=test status=started") && diagnostics.ends_with("error: the tail\n"));
        assert_eq!(task.as_deref(), Some("b"));
    }
}

mod deadline_tests {
    use super::*;
    use chrono::{Duration, Utc};

    /// REQ-VAL-004: the platform ends a run that passed its deadline; one without a deadline, or before it, is left alone.
    #[test]
    fn an_execution_is_past_its_deadline_only_at_or_after_it() {
        let now = Utc::now();
        assert!(!validation_deadline_passed(None, now), "no deadline never expires");
        assert!(!validation_deadline_passed(Some(now + Duration::seconds(1)), now));
        assert!(validation_deadline_passed(Some(now), now), "the deadline instant itself is past");
        assert!(validation_deadline_passed(Some(now - Duration::seconds(1)), now));
    }

    #[test]
    fn the_deadline_setting_is_read_within_bounds_and_defaults_to_one_hour() {
        assert_eq!(validation_deadline_seconds(None), 3600);
        assert_eq!(validation_deadline_seconds(Some("90")), 90);
        assert_eq!(validation_deadline_seconds(Some(" 600 ")), 600);
        for bad in ["", "abc", "-5", "0", "29", "86401"] {
            assert_eq!(validation_deadline_seconds(Some(bad)), 3600, "{bad:?} keeps the default");
        }
        assert_eq!(validation_deadline_seconds(Some("30")), 30);
        assert_eq!(validation_deadline_seconds(Some("86400")), 86_400);
    }

    /// Only "the Job does not exist" is a missing Job; a failed request to the cluster is not.
    #[test]
    fn only_a_not_found_answer_means_the_job_is_missing() {
        let answer = |code: u16| kube::Error::Api(Box::new(kube::core::Status::failure("test", "test").with_code(code)));
        assert!(is_job_missing(&answer(404)));
        assert!(!is_job_missing(&answer(500)));
        assert!(!is_job_missing(&answer(403)));
    }

    /// A takeover creates the Job only when the earlier dispatcher never did.
    #[test]
    fn a_takeover_creates_no_second_job_when_the_recorded_one_is_gone() {
        assert!(!job_lost_before_takeover(None, false), "never created: create it");
        assert!(!job_lost_before_takeover(None, true));
        assert!(!job_lost_before_takeover(Some("agent-validate-x"), true), "still there: resume it");
        assert!(job_lost_before_takeover(Some("agent-validate-x"), false), "recorded and gone: fail, do not recreate");
    }
}
