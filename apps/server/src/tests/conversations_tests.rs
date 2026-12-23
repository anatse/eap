use super::*;

    /// A conversation is an exploration or an intent, chosen when it is created and never changed, and it
    /// has a name a person can set. The two used to share one page: answers of an explorer were read as
    /// results of the proposal, and every conversation stayed untitled.
    #[tokio::test]
    async fn a_conversation_has_a_kind_chosen_at_creation_and_a_name_its_owner_can_set() {
        let fixture = proposal_fixture(false).await;
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let repo = fixture.repo_id;
        let create = |body: serde_json::Value| {
            let (app, human) = (fixture.app.clone(), human.clone());
            async move { post_json_as(&app, Some(&human), &format!("/repos/{repo}/conversations"), body).await }
        };
        let (status, plain) = create(serde_json::json!({})).await;
        assert_eq!((status, plain["mode"].as_str()), (StatusCode::OK, Some("explore")), "the default is an exploration: {plain}");
        let (_, named) = create(serde_json::json!({"title": "Show the model", "mode": "intent"})).await;
        assert_eq!((named["mode"].as_str(), named["title"].as_str()), (Some("intent"), Some("Show the model")));
        let (status, _) = create(serde_json::json!({"mode": "brainstorm"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an unknown kind is refused");

        // Naming: the owner may; blank clears; too long is refused; another person may not.
        let uri = format!("/repos/{repo}/conversations/{}", plain["id"].as_str().unwrap());
        let (status, renamed) = patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({"title": "  Where is the catalog  "})).await;
        assert_eq!((status, renamed["title"].as_str(), renamed["mode"].as_str()), (StatusCode::OK, Some("Where is the catalog"), Some("explore")), "{renamed}");
        let (_, cleared) = patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({"title": "   "})).await;
        assert!(cleared["title"].is_null(), "{cleared}");
        let (status, _) = patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({"title": "x".repeat(121)})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let other = format!("other-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&fixture.state, common::OrgId::new(sqlx::query_scalar::<_, Uuid>("SELECT org_id FROM repository WHERE id = $1").bind(repo.as_uuid()).fetch_one(&fixture.pool).await.unwrap()), &other, metadata::Role::Developer, metadata::Effect::Allow).await;
        let stranger = authenticated_as(&fixture.pool, &other).await;
        let (status, _) = patch_json_as(&fixture.app, Some(&stranger), &uri, serde_json::json!({"title": "mine now"})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "a private conversation of another person is not found, so not renamed either");

        // The kind decides what the conversation may do.
        let ask_explorer = |session: &str| {
            let (app, human) = (fixture.app.clone(), human.clone());
            let uri = format!("/repos/{repo}/conversations/{session}/explore");
            async move { post_json_as(&app, Some(&human), &uri, serde_json::json!({"client_event_id": "q-1", "question": "Where is the catalog?"})).await }
        };
        let ask_proposal = |session: &str| {
            let (app, human) = (fixture.app.clone(), human.clone());
            let uri = format!("/repos/{repo}/conversations/{session}/proposal-request");
            async move { post_json_as(&app, Some(&human), &uri, serde_json::json!({"client_event_id": "p-1", "instruction": "Write the proposal"})).await }
        };
        let (explore_id, intent_id) = (plain["id"].as_str().unwrap().to_owned(), named["id"].as_str().unwrap().to_owned());
        let (status, body) = ask_explorer(&intent_id).await;
        assert_eq!(status, StatusCode::CONFLICT, "an intent conversation asks no explorer: {body}");
        let (status, body) = ask_proposal(&explore_id).await;
        assert_eq!(status, StatusCode::CONFLICT, "an exploration writes no proposal: {body}");
        let (status, body) = ask_proposal(&intent_id).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, body) = ask_explorer(&explore_id).await;
        assert!(status.is_success(), "an exploration asks its explorer: {status} {body}");
    }

    /// system-development-context 2.3: starting from an inherited catalog pins its source and target
    /// on a fresh intent session without copying approvals or queued proposal work.
    #[tokio::test]
    async fn an_inherited_change_starts_a_pinned_intent_without_copying_workflow_state() {
        let fixture = proposal_fixture(false).await;
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let repo = fixture.repo_id;
        let bare = fixture.state.storage.repo_dir(repo);
        let temp = tempfile::tempdir().unwrap();
        let checkout = temp.path().join("checkout");
        let temp_path = temp.path().to_str().unwrap();
        run_git(
            &["clone", bare.to_str().unwrap(), checkout.to_str().unwrap()],
            temp_path,
        )
        .await;
        let checkout_path = checkout.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], checkout_path).await;
        run_git(&["config", "user.name", "Test"], checkout_path).await;
        let change_dir = checkout.join("openspec/changes/inherited-demo");
        std::fs::create_dir_all(&change_dir).unwrap();
        std::fs::write(
            change_dir.join("proposal.md"),
            "# Inherited demo\n\nA legacy proposal.\n",
        )
        .unwrap();
        run_git(
            &["add", "openspec/changes/inherited-demo/proposal.md"],
            checkout_path,
        )
        .await;
        run_git(
            &["commit", "-m", "seed inherited OpenSpec proposal"],
            checkout_path,
        )
        .await;
        run_git(&["push", "origin", "HEAD:refs/heads/main"], checkout_path).await;
        std::fs::write(checkout.join("release-note.txt"), "Release only\n").unwrap();
        run_git(&["add", "release-note.txt"], checkout_path).await;
        run_git(&["commit", "-m", "advance the release branch"], checkout_path).await;
        let source_sha = rev_parse(checkout_path, "HEAD").await;
        run_git(
            &["push", "origin", "HEAD:refs/heads/release/2.4"],
            checkout_path,
        )
        .await;

        let source_ref = "refs/heads/release/2.4";
        let target_ref = source_ref;
        let membership = fixture.state.system_repositories.list_for_repo(repo).await.unwrap();
        let system_id = membership[0].system_id;
        let (status, catalog) = get_json_as(
            &fixture.app,
            Some(&human),
            &format!("/systems/{system_id}/spec/changes?ref={source_ref}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{catalog}");
        let entry = catalog
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["slug"] == "inherited-demo")
            .expect("the selected branch contains the inherited entry");
        assert_eq!(entry["catalog_origin"], "inherited");
        assert_eq!(entry["created_from_sha"], source_sha);

        let (status, session) = post_json_as(
            &fixture.app,
            Some(&human),
            &format!("/repos/{repo}/conversations"),
            serde_json::json!({
                "title": "Continue inherited demo",
                "mode": "intent",
                "client_key": "inherited-demo:release-2.4",
                "spec_sha": source_sha,
                "inherited_source": {
                    "target_ref": target_ref,
                    "source_ref": source_ref,
                    "source_sha": source_sha,
                    "source_path": "openspec/changes/inherited-demo/"
                }
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "the inherited catalog entry starts: {session}"
        );
        assert_eq!(session["mode"], "intent");
        assert_eq!(session["spec_sha"], source_sha);

        let session_id = session["id"].as_str().unwrap();
        let (status, events) = get_json_as(
            &fixture.app,
            Some(&human),
            &format!("/repos/{repo}/conversations/{session_id}/events"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{events}");
        let events = events.as_array().unwrap();
        let provenance = events
            .iter()
            .find(|event| event["kind"] == "provenance")
            .expect("the source pin is durable");
        assert_eq!(provenance["payload"]["action"], "inherited_source_pinned");
        assert_eq!(
            provenance["payload"]["source_repo_id"],
            repo.as_uuid().to_string()
        );
        assert_eq!(provenance["payload"]["source_ref"], source_ref);
        assert_eq!(provenance["payload"]["source_sha"], source_sha);
        assert_eq!(
            provenance["payload"]["source_path"],
            "openspec/changes/inherited-demo/"
        );
        assert_eq!(provenance["payload"]["target_ref"], target_ref);
        assert_eq!(provenance["payload"]["target_sha_at_start"], source_sha);
        let context = events
            .iter()
            .find(|event| event["kind"] == "message")
            .expect("the inherited documents enter the intent");
        assert!(
            context["payload"]["text"]
                .as_str()
                .unwrap()
                .contains("не переноси задачи, approvals, evidence, workspace или статусы")
        );

        let session_id: Uuid = session_id.parse().unwrap();
        let approvals: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM conversation_version_approval WHERE session_id = $1",
        )
        .bind(session_id)
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
        let requests: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM conversation_proposal_request WHERE session_id = $1",
        )
        .bind(session_id)
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(
            (approvals, requests),
            (0, 0),
            "the inherited source adds no old approval or queued proposal request"
        );
    }

    /// public-dialogs 1.2 (REQ-DLG-017): the answer about a conversation says whether it is private or public -- in the answer to its creation, to
    /// reading it, and in the list -- for a conversation made now and for one that existed before the column. The word is the table's, not a
    /// constant of the answer: a conversation made public in the table is public in all three.
    #[tokio::test]
    async fn the_answer_about_a_conversation_says_whether_it_is_private_or_public() {
        let fixture = proposal_fixture(false).await;
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let repo = fixture.repo_id;
        let (status, created) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations"), serde_json::json!({})).await;
        assert_eq!((status, created["visibility"].as_str()), (StatusCode::OK, Some("private")), "a new conversation is private: {created}");
        // One written without naming the column: what a conversation that existed before it looks like.
        let old: Uuid = sqlx::query_scalar("INSERT INTO conversation_session (repo_id, subject) VALUES ($1, $2) RETURNING id")
            .bind(repo.as_uuid()).bind(&fixture.subject).fetch_one(&fixture.pool).await.unwrap();
        let read = |id: String| {
            let (app, human) = (fixture.app.clone(), human.clone());
            async move { get_json_as(&app, Some(&human), &format!("/repos/{repo}/conversations/{id}")).await }
        };
        let listed = || {
            let (app, human) = (fixture.app.clone(), human.clone());
            async move {
                let (_, list) = get_json_as(&app, Some(&human), &format!("/repos/{repo}/conversations")).await;
                list.as_array().unwrap().iter().map(|s| (s["id"].as_str().unwrap().to_owned(), s["visibility"].as_str().map(str::to_owned))).collect::<std::collections::BTreeMap<_, _>>()
            }
        };
        let new_id = created["id"].as_str().unwrap().to_owned();
        let (_, one) = read(old.to_string()).await;
        assert_eq!(one["visibility"].as_str(), Some("private"), "an existing conversation reads as private: {one}");
        let list = listed().await;
        assert_eq!((list.get(&new_id), list.get(&old.to_string())), (Some(&Some("private".to_owned())), Some(&Some("private".to_owned()))), "{list:?}");

        sqlx::query("UPDATE conversation_session SET visibility = 'public' WHERE id = $1").bind(old).execute(&fixture.pool).await.unwrap();
        let (_, one) = read(old.to_string()).await;
        assert_eq!(one["visibility"].as_str(), Some("public"), "read from the table: {one}");
        let list = listed().await;
        assert_eq!((list.get(&new_id), list.get(&old.to_string())), (Some(&Some("private".to_owned())), Some(&Some("public".to_owned()))), "{list:?}");
    }

    /// public-dialogs 1.3 (REQ-DLG-017, REQ-DLG-019): the owner makes a conversation public and private again through the same PATCH that names it; a
    /// person who is not the owner is refused, and the visibility stays what it was. Naming and visibility do not touch each other.
    #[tokio::test]
    async fn only_the_owner_makes_a_conversation_public_or_private_through_the_patch_that_names_it() {
        let fixture = proposal_fixture(false).await;
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let repo = fixture.repo_id;
        let (_, created) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations"), serde_json::json!({"title": "Where is the catalog"})).await;
        let uri = format!("/repos/{repo}/conversations/{}", created["id"].as_str().unwrap());
        let stored = || {
            let (pool, id) = (fixture.pool.clone(), created["id"].as_str().unwrap().parse::<Uuid>().unwrap());
            async move { sqlx::query_as::<_, (String, Option<String>)>("SELECT visibility, title FROM conversation_session WHERE id = $1").bind(id).fetch_one(&pool).await.unwrap() }
        };

        let (status, public) = patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({"visibility": "public"})).await;
        assert_eq!((status, public["visibility"].as_str(), public["title"].as_str()), (StatusCode::OK, Some("public"), Some("Where is the catalog")), "the name stays when only the visibility is sent: {public}");
        assert_eq!(stored().await, ("public".to_owned(), Some("Where is the catalog".to_owned())));
        let (_, read) = get_json_as(&fixture.app, Some(&human), &uri).await;
        assert_eq!(read["visibility"].as_str(), Some("public"), "{read}");
        let (status, renamed) = patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({"title": "Renamed"})).await;
        assert_eq!((status, renamed["visibility"].as_str(), renamed["title"].as_str()), (StatusCode::OK, Some("public"), Some("Renamed")), "naming leaves the visibility: {renamed}");
        let (status, both) = patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({"title": null, "visibility": "private"})).await;
        assert!(status.is_success() && both["visibility"] == "private" && both["title"].is_null(), "both at once; a null name clears it: {both}");
        patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({"title": "Kept", "visibility": "public"})).await;

        // Refused before anything is written.
        let (status, _) = patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({"visibility": "secret"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a third word is refused");
        let (status, _) = patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({"title": "x".repeat(121), "visibility": "private"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a PATCH that changes nothing says so");
        assert_eq!(stored().await, ("public".to_owned(), Some("Kept".to_owned())), "none of the refused ones wrote");

        // A person with write access who is not the owner: refused, in both directions, and nothing changes.
        let other = format!("other-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&fixture.state, common::OrgId::new(sqlx::query_scalar::<_, Uuid>("SELECT org_id FROM repository WHERE id = $1").bind(repo.as_uuid()).fetch_one(&fixture.pool).await.unwrap()), &other, metadata::Role::Developer, metadata::Effect::Allow).await;
        let stranger = authenticated_as(&fixture.pool, &other).await;
        let (status, _) = patch_json_as(&fixture.app, Some(&stranger), &uri, serde_json::json!({"visibility": "private"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a public conversation is not the stranger's to close");
        assert_eq!(stored().await.0, "public");
        patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({"visibility": "private"})).await;
        let (status, _) = patch_json_as(&fixture.app, Some(&stranger), &uri, serde_json::json!({"visibility": "public"})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "a private one is not even found, let alone opened");
        assert_eq!(stored().await.0, "private");
    }

    /// public-dialogs 2.1 (REQ-DLG-018): another person's private conversation is not found by id -- in every handler that takes one -- and is
    /// answered exactly like an id that is nothing; the owner still has all of it, and a public conversation is not closed by this rule.
    #[tokio::test]
    async fn another_persons_private_conversation_is_not_found_by_id_in_any_handler() {
        let fixture = proposal_fixture(false).await;
        let owner = authenticated_as(&fixture.pool, &fixture.subject).await;
        let repo = fixture.repo_id;
        let (_, created) = post_json_as(&fixture.app, Some(&owner), &format!("/repos/{repo}/conversations"), serde_json::json!({"title": "Private plans"})).await;
        let id = created["id"].as_str().unwrap().to_owned();
        let base = format!("/repos/{repo}/conversations/{id}");
        let (status, _) = post_json_as(&fixture.app, Some(&owner), &format!("{base}/events"), serde_json::json!({"client_event_id": "m-1", "kind": "message", "payload": {"text": "SECRET-PLAN-TEXT"}})).await;
        assert_eq!(status, StatusCode::CREATED);

        let other = format!("other-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&fixture.state, common::OrgId::new(sqlx::query_scalar::<_, Uuid>("SELECT org_id FROM repository WHERE id = $1").bind(repo.as_uuid()).fetch_one(&fixture.pool).await.unwrap()), &other, metadata::Role::Developer, metadata::Effect::Allow).await;
        let stranger = authenticated_as(&fixture.pool, &other).await;
        // Every handler that takes a conversation by id: (method, path suffix, body).
        let calls: Vec<(&str, &str, serde_json::Value)> = vec![
            ("GET", "", serde_json::Value::Null),
            ("PATCH", "", serde_json::json!({"title": "mine"})),
            ("DELETE", "", serde_json::Value::Null),
            ("GET", "/events", serde_json::Value::Null),
            ("POST", "/events", serde_json::json!({"client_event_id": "s-1", "kind": "message", "payload": {"text": "from the stranger"}})),
            ("GET", "/stream", serde_json::Value::Null),
            ("GET", "/questions", serde_json::Value::Null),
            ("POST", "/explore", serde_json::json!({"client_event_id": "q-1", "question": "Where is it?"})),
            ("POST", "/proposal-request", serde_json::json!({"client_event_id": "p-1", "instruction": "Write it"})),
            ("POST", "/proposal", serde_json::json!({"client_event_id": "c-1", "slug": "private-plans", "title": "Private plans"})),
            ("POST", "/actions", serde_json::json!({"client_event_id": "a-1", "action": "approval", "intent_sha": "x", "spec_sha": "y", "payload": {}})),
        ];
        let send = |auth: String, method: &'static str, uri: String, body: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                match method {
                    "GET" => get_json_as(&app, Some(&auth), &uri).await,
                    "PATCH" => patch_json_as(&app, Some(&auth), &uri, body).await,
                    "DELETE" => delete_as(&app, Some(&auth), &uri).await,
                    _ => post_json_as(&app, Some(&auth), &uri, body).await,
                }
            }
        };
        let nothing = Uuid::new_v4();
        for (method, suffix, body) in &calls {
            if *suffix == "/stream" {
                // A stream does not end: only its status is looked at, never its body -- a stream that was wrongly opened must fail this test, not hang it.
                let status_of = |auth: &str, uri: String| {
                    let (app, auth) = (fixture.app.clone(), auth.to_owned());
                    async move { app.oneshot(Request::builder().uri(uri).header("authorization", auth).body(Body::empty()).unwrap()).await.unwrap().status() }
                };
                assert_eq!(status_of(&stranger, format!("{base}/stream")).await, StatusCode::NOT_FOUND, "the stranger's stream");
                assert_eq!(status_of(&stranger, format!("/repos/{repo}/conversations/{nothing}/stream")).await, StatusCode::NOT_FOUND, "a stream of nothing");
                assert_eq!(status_of(&owner, format!("{base}/stream")).await, StatusCode::OK, "the owner's stream");
                continue;
            }
            let (status, answer) = send(stranger.clone(), method, format!("{base}{suffix}"), body.clone()).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {suffix}: {answer}");
            assert!(!answer.to_string().contains("SECRET-PLAN-TEXT") && !answer.to_string().contains("Private plans"), "{method} {suffix} told what it holds: {answer}");
            // Not told apart from an id that is nothing.
            let (gone_status, gone) = send(stranger.clone(), method, format!("/repos/{repo}/conversations/{nothing}{suffix}"), body.clone()).await;
            assert_eq!((status, answer.to_string().contains(&id)), (gone_status, false), "{method} {suffix}: private {answer} / absent {gone}");
            // The owner is not shut out: whatever the handler says, it is not "not found". (A delete would take the conversation with it: last.)
            if *method != "DELETE" {
                let (owner_status, owner_answer) = send(owner.clone(), method, format!("{base}{suffix}"), body.clone()).await;
                assert_ne!(owner_status, StatusCode::NOT_FOUND, "the owner's {method} {suffix}: {owner_answer}");
            }
        }
        let (_, intact) = get_json_as(&fixture.app, Some(&owner), &format!("{base}/events")).await;
        assert!(intact.to_string().contains("SECRET-PLAN-TEXT") && !intact.to_string().contains(&other), "the stranger wrote nothing: {intact}");

        let (status, _) = delete_as(&fixture.app, Some(&owner), &base).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "the owner may delete their own");

        // A public conversation is seen by the stranger: this rule closes private ones.
        let (_, other_conversation) = post_json_as(&fixture.app, Some(&owner), &format!("/repos/{repo}/conversations"), serde_json::json!({})).await;
        sqlx::query("UPDATE conversation_session SET visibility = 'public' WHERE id = $1").bind(other_conversation["id"].as_str().unwrap().parse::<Uuid>().unwrap()).execute(&fixture.pool).await.unwrap();
        let (status, seen) = get_json_as(&fixture.app, Some(&stranger), &format!("/repos/{repo}/conversations/{}", other_conversation["id"].as_str().unwrap())).await;
        assert_eq!((status, seen["visibility"].as_str()), (StatusCode::OK, Some("public")), "{seen}");
    }

    /// A person may delete their conversations. Not while an agent works on one, and not one whose version
    /// a person approved (that record outlives the dialogue); what it had queued is cancelled.
    #[tokio::test]
    async fn a_conversation_can_be_deleted_by_its_owner_unless_an_agent_works_on_it_or_a_version_was_approved() {
        let fixture = proposal_fixture(false).await;
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let repo = fixture.repo_id;
        let uri = format!("/repos/{repo}/conversations/{}", fixture.session_id);
        let delete_with = |app: Router, auth: String, uri: String| {
            async move {
                let response = app.oneshot(Request::builder().method("DELETE").uri(uri).header("authorization", auth).body(Body::empty()).unwrap()).await.unwrap();
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, String::from_utf8_lossy(&bytes).into_owned())
            }
        };
        let delete = |auth: String, uri: String| delete_with(fixture.app.clone(), auth, uri);
        // The conversation asked for a proposal: one task is queued for it.
        let (status, asked) = post_json_as(&fixture.app, Some(&human), &format!("{uri}/proposal-request"), serde_json::json!({"client_event_id": "ask-1", "instruction": "Write the proposal"})).await;
        assert_eq!(status, StatusCode::CREATED, "{asked}");
        let task_id: Uuid = asked["task_id"].as_str().unwrap().parse().unwrap();

        // Not another person's.
        let other = format!("other-{}", Uuid::new_v4().simple());
        let org: Uuid = sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1").bind(repo.as_uuid()).fetch_one(&fixture.pool).await.unwrap();
        bind_and_invalidate(&fixture.state, common::OrgId::new(org), &other, metadata::Role::Developer, metadata::Effect::Allow).await;
        let stranger = authenticated_as(&fixture.pool, &other).await;
        assert_eq!(delete(stranger, uri.clone()).await.0, StatusCode::NOT_FOUND, "a private conversation of another person is not found");

        // Not while an agent works on it: a run linked to the queued task is still going.
        sqlx::query("UPDATE agent_run SET agent_task_id = $2, status = 'running' WHERE id = $1").bind(fixture.run_id).bind(task_id).execute(&fixture.pool).await.unwrap();
        let (status, body) = delete(human.clone(), uri.clone()).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("still working"), "{body}");

        // Once the agent is done it may be deleted, and what it had queued is cancelled.
        sqlx::query("UPDATE agent_run SET status = 'failed' WHERE id = $1").bind(fixture.run_id).execute(&fixture.pool).await.unwrap();
        let (status, body) = delete(human.clone(), uri.clone()).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let (gone,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_session WHERE id = $1").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        let (events,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_event WHERE session_id = $1").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!((gone, events), (0, 0), "the conversation and its events are gone");
        let (task_status,): (String,) = sqlx::query_as("SELECT status FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(task_status, "cancelled", "no agent starts on a conversation that is gone");
        assert_eq!(delete(human, uri).await.0, StatusCode::NOT_FOUND);

        // A version a person approved is a record that stays.
        let approved = proposal_fixture(true).await;
        let approver = authenticated_as(&approved.pool, &approved.subject).await;
        let (status, body) = delete_with(approved.app.clone(), approver, format!("/repos/{}/conversations/{}", approved.repo_id, approved.session_id)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("approved"), "{body}");
        let (kept,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_session WHERE id = $1").bind(approved.session_id).fetch_one(&approved.pool).await.unwrap();
        assert_eq!(kept, 1);
    }

    /// Conversations that already worked as intents (a version was named) become intents when the kind
    /// is introduced; the rest stay explorations. The statement under test is the one in the migration file.
    #[tokio::test]
    async fn the_migration_makes_the_conversations_that_already_worked_as_intents_intents() {
        let fixture = proposal_fixture(false).await;
        let sql = include_str!("../../../../db/changelogs/0146-conversation-mode.sql");
        let start = sql.find("UPDATE conversation_session").expect("the migration backfills the kind");
        let statement = &sql[start..start + sql[start..].find(';').unwrap()];
        let (with_version, without): (Uuid, Uuid) = (Uuid::new_v4(), Uuid::new_v4());
        for (id, intent) in [(with_version, Some("intent-v1")), (without, None)] {
            sqlx::query("INSERT INTO conversation_session (id, repo_id, subject, mode, intent_sha, spec_sha) VALUES ($1, $2, 'legacy', 'explore', $3, $3)").bind(id).bind(fixture.repo_id.as_uuid()).bind(intent).execute(&fixture.pool).await.unwrap();
        }
        sqlx::query(statement).execute(&fixture.pool).await.unwrap();
        let mode = |id: Uuid| { let pool = fixture.pool.clone(); async move { sqlx::query_scalar::<_, String>("SELECT mode FROM conversation_session WHERE id = $1").bind(id).fetch_one(&pool).await.unwrap() } };
        assert_eq!(mode(with_version).await, "intent");
        assert_eq!(mode(without).await, "explore");
    }

    /// `mvp-ai-programming-path` task 3.1's own restart claim ("restart
    /// browser/server не теряет сессию") demands a *second* `AppState` built
    /// fresh from the same durable pool -- a second `authz_test_state` call
    /// would open a brand-new ephemeral database and prove nothing. This is
    /// that second boot: same `db_pool`, a fresh `Authorizer` cache and a
    /// fresh in-memory everything else, exactly what a real process restart
    /// gives you.
    async fn authz_test_state_reusing_pool(repo_root: &std::path::Path, search_index_dir: &std::path::Path, callback_base_url: String, pool: sqlx::PgPool) -> AppState {
        build_state(
            repo_root,
            search_index_dir,
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await
    }

    /// `mvp-ai-programming-path` task 3.1, доказательство #1: a conversation
    /// session and its events are read back from a **second, independently
    /// built `AppState` sharing only the durable pool** -- not the same
    /// in-process `Arc<dyn ConversationRepository>`, which would prove
    /// nothing about durability. Postgres is the only thing carrying the
    /// data across this "restart".
    #[tokio::test]
    async fn conversation_session_and_events_survive_a_simulated_server_restart() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Conversation Org", common::OrgSlug::new(format!("conversation_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("conversation-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;

        let app = build_app(state);
        let (status, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "title": "before restart" })).await;
        assert_eq!(status, StatusCode::OK, "got {session}");
        let session_id = session["id"].as_str().unwrap();

        let (status, event) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid()),
            serde_json::json!({ "client_event_id": "msg-1", "kind": "message", "payload": {"text": "hello before restart"} }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "got {event}");

        // The "restart": a second AppState, built the same way `main()`
        // would on process start, sharing nothing with the first except
        // the durable pool.
        // A separate on-disk search index -- restarting a real process
        // closes the first `IndexWriter`'s lock before opening a new one;
        // here both `AppState`s stay alive at once, so a shared index
        // directory would deadlock on tantivy's own lockfile for a reason
        // that has nothing to do with what this test is proving.
        let search_index_root = tempfile::tempdir().unwrap();
        let state2 = authz_test_state_reusing_pool(repo_root.path(), &search_index_root.path().join(".search-index"), format!("http://127.0.0.1:{}", addr.port()), pool.clone()).await;
        let app2 = build_app(state2);

        let (status, events) = get_json_as(&app2, Some(&alice), &format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid())).await;
        assert_eq!(status, StatusCode::OK, "got {events}");
        let events = events.as_array().unwrap();
        assert_eq!(events.len(), 1, "the event written before the restart must still be there, got {events:?}");
        assert_eq!(events[0]["client_event_id"], "msg-1");
        assert_eq!(events[0]["payload"]["text"], "hello before restart");
    }

    /// `mvp-ai-programming-path` task 3.1, доказательство #2: "duplicate
    /// client id не дублирует сообщение" -- a retried append (the real
    /// scenario, a client that never saw its own 201 and retries) returns
    /// the *original* event, not a second sequence, and a client_event_id
    /// reused for a genuinely different event is a real conflict, not a
    /// silent overwrite.
    #[tokio::test]
    async fn duplicate_client_event_id_does_not_duplicate_the_conversation_event() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Conversation Org", common::OrgSlug::new(format!("conversation_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("conversation-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({})).await;
        let session_id = session["id"].as_str().unwrap();
        let events_uri = format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid());

        let (status, first) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": "retry-me", "kind": "message", "payload": {"text": "hi"} })).await;
        assert_eq!(status, StatusCode::CREATED, "got {first}");

        // The exact retry a client that timed out on its own 201 would send.
        let (status, retried) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": "retry-me", "kind": "message", "payload": {"text": "hi"} })).await;
        assert_eq!(status, StatusCode::OK, "a retried client_event_id must not be a new 201, got {retried}");
        assert_eq!(retried["id"], first["id"], "a retried append must return the original event, not a new one");
        assert_eq!(retried["sequence"], first["sequence"]);

        let (status, list) = get_json_as(&app, Some(&alice), &events_uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list.as_array().unwrap().len(), 1, "a duplicate client_event_id must never produce a second event, got {list}");

        // Reusing the same client_event_id for a genuinely different event
        // is a real conflict, not a second silent write.
        let (status, conflict) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": "retry-me", "kind": "message", "payload": {"text": "a different message"} })).await;
        assert_eq!(status, StatusCode::CONFLICT, "reusing client_event_id for a different event must conflict, got {conflict}");
    }

    /// `mvp-ai-programming-path` task 3.1, доказательство #3: "ACL скрытого
    /// репозитория проверен" -- reading a conversation is gated by the same
    /// repository ACL as everything else, not merely by holding a valid
    /// credential, and a session id cannot be read through a *different*
    /// repository's own conversations path even by its own owner.
    #[tokio::test]
    async fn conversation_events_are_gated_by_the_real_repository_acl() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Conversation Org", common::OrgSlug::new(format!("conversation_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("conversation-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        // bob holds a real, valid credential but no binding anywhere near
        // this repository's org -- a plain "logged in", not "authorized".
        let alice = authenticated_as(&pool, "alice").await;
        let bob = authenticated_as(&pool, "bob").await;

        // A second, unrelated repository -- to prove a session can't be
        // read through the wrong repository's own conversations path.
        let other_org_id = common::OrgId::generate();
        state.organizations.create_organization(other_org_id, None, "Other", common::OrgSlug::new(format!("other_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, other_org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        let other_repo_id = create_repo_in_org(&state, other_org_id, &format!("other-{}", Uuid::new_v4().simple())).await;

        let app = build_app(state);
        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({})).await;
        let session_id = session["id"].as_str().unwrap();
        let events_uri = format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid());
        let (status, _) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": "e1", "kind": "message", "payload": {} })).await;
        assert_eq!(status, StatusCode::CREATED);

        let (status, forbidden) = get_json_as(&app, Some(&bob), &events_uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a credential with no ACL on this repository must not read its conversation, got {forbidden}");

        // Same session id, same owner, wrong repository in the path.
        let wrong_repo_uri = format!("/repos/{}/conversations/{session_id}/events", other_repo_id.as_uuid());
        let (status, not_found) = get_json_as(&app, Some(&alice), &wrong_repo_uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "a session must not resolve through a different repository's own path, got {not_found}");
    }

    /// `mvp-ai-programming-path` task 3.2's own version/subject gate: a
    /// typed conversation action (clarification/approval/risk_approval/
    /// acceptance) only lands for the exact `intent_sha`/`spec_sha` pair the
    /// session was opened on, and only from the session's own subject --
    /// the task's named ловушка is a stale approval silently carrying
    /// forward onto an edited proposal.
    #[tokio::test]
    async fn conversation_actions_require_the_exact_session_version_and_subject() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Conversation Org", common::OrgSlug::new(format!("conversation_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("conversation-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "carol", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let carol = authenticated_as(&pool, "carol").await;
        let app = build_app(state);

        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
        let session_id = session["id"].as_str().unwrap();
        let actions_uri = format!("/repos/{}/conversations/{session_id}/actions", repo_id.as_uuid());

        // A stale approval -- the intent moved on to v2, this one still
        // names v1.
        let (status, stale) = post_json_as(&app, Some(&alice), &actions_uri, serde_json::json!({ "client_event_id": "a1", "action": "approval", "intent_sha": "intent-v1", "spec_sha": "spec-v2" })).await;
        assert_eq!(status, StatusCode::CONFLICT, "an action naming a stale spec_sha must be refused, got {stale}");

        // Another repository member, not this session's own subject.
        let (status, wrong_subject) = post_json_as(&app, Some(&carol), &actions_uri, serde_json::json!({ "client_event_id": "a2", "action": "approval", "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
        // The session is private: another person is not told it exists (public-dialogs, REQ-DLG-018).
        assert_eq!(status, StatusCode::NOT_FOUND, "an action from a subject other than the session's own owner must be refused, got {wrong_subject}");

        // The exact pair, from the session's own subject: a real,
        // ordinary "одобряю" is just a message, but a typed action needs
        // the gate to actually land.
        let (status, ok) = post_json_as(&app, Some(&alice), &actions_uri, serde_json::json!({ "client_event_id": "a3", "action": "approval", "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
        assert_eq!(status, StatusCode::CREATED, "the exact matching version from the session owner must land, got {ok}");
        assert_eq!(ok["payload"]["action"], "approval");
        let approvals: (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_version_approval WHERE session_id = $1 AND intent_sha = 'intent-v1' AND spec_sha = 'spec-v1'")
            .bind(Uuid::parse_str(session_id).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(approvals.0, 1, "initial typed approval must be durable evidence, not only an event");
    }

    /// The UI's own "your conversations" list (`GET /repos/{id}/
    /// conversations`): newest-first, scoped to the caller's own
    /// sessions -- a durable store nobody can navigate back into isn't
    /// durable in any way that matters to the human using it.
    #[tokio::test]
    async fn conversation_sessions_are_listed_newest_first_and_scoped_to_the_caller() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Conversation Org", common::OrgSlug::new(format!("conversation_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("conversation-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "carol", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let carol = authenticated_as(&pool, "carol").await;
        let app = build_app(state);

        let (_, first) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "title": "first" })).await;
        let (_, second) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "title": "second" })).await;
        let (_, _carols_own) = post_json_as(&app, Some(&carol), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "title": "carol's own" })).await;

        let (status, list) = get_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid())).await;
        assert_eq!(status, StatusCode::OK, "got {list}");
        let ids: Vec<&str> = list.as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec![second["id"].as_str().unwrap(), first["id"].as_str().unwrap()], "must be newest-first and scoped to alice's own sessions, got {list}");
    }

    /// `mvp-ai-programming-path` task 3.2's named ловушка: "UI-кнопка скрыта,
    /// но свободный текст или прямой REST обходят gate". The typed-action
    /// gate (`submit_action`: exact `intent_sha`/`spec_sha`, session owner
    /// only) is worthless if the plain event endpoint will store the same
    /// `{"action": "approval", ...}` payload under `kind: "request"` with no
    /// such check -- so a stale-version approval, or one from a subject that
    /// isn't the session's owner, could be written directly. A plain
    /// «одобряю» typed as a message must stay exactly that: a message.
    #[tokio::test]
    async fn typed_actions_cannot_be_forged_through_the_plain_event_endpoint() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Conversation Org", common::OrgSlug::new(format!("conversation_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("conversation-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "carol", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "conversation-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let carol = authenticated_as(&pool, "carol").await;
        let agent_token = auth::pat::create_agent(&pool, "conversation-agent", "conversation agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
        let session_id = session["id"].as_str().unwrap();
        let events_uri = format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid());

        let forged_event = serde_json::json!({ "client_event_id": "f1", "kind": "request", "payload": {"action": "approval", "intent_sha": "intent-v1", "spec_sha": "spec-v1"} });
        // A new conversation is private (REQ-DLG-018): another person does not find it by id, so the forger learns nothing.
        let (status, hidden) = post_json_as(&app, Some(&carol), &events_uri, forged_event.clone()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "another person's private conversation is not found, got {hidden}");
        // The owner shares it; now another member can reach it and the rule under test applies.
        let (status, shared) = patch_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{session_id}", repo_id.as_uuid()), serde_json::json!({"visibility": "public"})).await;
        assert_eq!(status, StatusCode::OK, "{shared}");

        // Another member forging the exact, correct-looking approval into
        // alice's session.
        let (status, forged) = post_json_as(&app, Some(&carol), &events_uri, forged_event).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a typed action written through the plain event endpoint must be refused, got {forged}");

        // Even the session's own owner, naming a stale version, cannot
        // sidestep the version check by using the plain endpoint.
        let (status, stale) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": "f2", "kind": "request", "payload": {"action": "risk_approval", "intent_sha": "intent-v0", "spec_sha": "spec-v0"} })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "got {stale}");

        // Free text saying "одобряю" is just a message.
        let (status, message) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": "m1", "kind": "message", "payload": {"text": "одобряю"} })).await;
        assert_eq!(status, StatusCode::CREATED, "got {message}");
        assert_eq!(message["kind"], "message");

        // The same forgery through MCP's own append tool.
        let mcp_session = mcp_initialize(&app).await;
        let mcp_forged = mcp_call_tool(&app, &mcp_session, Some(&bearer), "append_conversation_event", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "session_id": session_id, "client_event_id": "f3", "kind": "request",
            "payload": {"action": "acceptance", "intent_sha": "intent-v1", "spec_sha": "spec-v1"},
        })).await;
        let mcp_refused = mcp_forged["error"].is_object() || mcp_forged["result"]["isError"] == serde_json::json!(true);
        assert!(mcp_refused, "the MCP append tool must refuse a typed action too, got {mcp_forged}");

        // Only forged/refused writes so far: the log holds exactly the one
        // real message.
        let (_, list) = get_json_as(&app, Some(&alice), &events_uri).await;
        let kinds: Vec<&str> = list.as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, vec!["message"], "no forged action may reach the event log, got {list}");

        // MCP clients can double-encode the structured payload as a JSON
        // string. The server must normalize it before the event is persisted.
        let encoded_payload = serde_json::json!({ "text": "please update intent.md" }).to_string();
        let appended = mcp_call_tool(&app, &mcp_session, Some(&bearer), "append_conversation_event", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "session_id": session_id, "client_event_id": "mcp-encoded", "kind": "message",
            "payload": encoded_payload,
        })).await;
        assert!(appended["error"].is_null(), "encoded JSON payload should be accepted: {appended}");
        let (_, after_mcp) = get_json_as(&app, Some(&alice), &events_uri).await;
        let stored = after_mcp.as_array().unwrap().iter().find(|event| event["client_event_id"] == "mcp-encoded").unwrap();
        assert_eq!(stored["payload"], serde_json::json!({ "text": "please update intent.md" }));

        // The real gate still lands.
        let (status, ok) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{session_id}/actions", repo_id.as_uuid()), serde_json::json!({ "client_event_id": "a1", "action": "approval", "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
        assert_eq!(status, StatusCode::CREATED, "got {ok}");
    }

    /// `mvp-ai-programming-path` task 3.2's "обрыв потока восстанавливает
    /// историю": a browser `EventSource` that loses its connection
    /// reconnects with a `Last-Event-ID` header (the last SSE `id:` it saw,
    /// which `sse_event` sets to the event's own sequence), not with an
    /// `after_sequence` query the browser cannot know to add. The stream
    /// must resume *after* that id -- neither replaying what the client has
    /// nor skipping what it missed.
    #[tokio::test]
    async fn conversation_stream_resumes_after_last_event_id() {
        use futures::StreamExt;
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Conversation Org", common::OrgSlug::new(format!("conversation_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("conversation-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({})).await;
        let session_id = session["id"].as_str().unwrap();
        let events_uri = format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid());
        for n in 1..=3 {
            let (status, _) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": format!("e{n}"), "kind": "message", "payload": {"text": format!("message {n}")} })).await;
            assert_eq!(status, StatusCode::CREATED);
        }

        // The reconnect: the client last saw sequence 1.
        let request = Request::builder()
            .uri(format!("/repos/{}/conversations/{session_id}/stream", repo_id.as_uuid()))
            .header("authorization", &alice)
            .header("last-event-id", "1")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let mut stream = response.into_body().into_data_stream();
        let mut seen = String::new();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while !(seen.contains("message 2") && seen.contains("message 3")) {
            let chunk = tokio::time::timeout_at(deadline, stream.next()).await.expect("the resumed stream must deliver the missed events within 5s").expect("stream ended early").unwrap();
            seen.push_str(&String::from_utf8_lossy(&chunk));
        }
        assert!(!seen.contains("message 1"), "an event the client already had must not be replayed, got {seen}");
    }

    /// `GET /repos/{id}/conversations/{session_id}`: what the chat page
    /// reads to learn the exact version its typed-action buttons must
    /// name. Gated like every other read of the session.
    #[tokio::test]
    async fn a_single_conversation_session_is_readable_with_its_version_and_gated_by_acl() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Conversation Org", common::OrgSlug::new(format!("conversation_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("conversation-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let other_repo_id = create_repo_in_org(&state, org_id, &format!("other-{}", Uuid::new_v4().simple())).await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let bob = authenticated_as(&pool, "bob").await;
        let app = build_app(state);

        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
        let session_id = session["id"].as_str().unwrap();

        let (status, got) = get_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{session_id}", repo_id.as_uuid())).await;
        assert_eq!(status, StatusCode::OK, "got {got}");
        assert_eq!(got["intent_sha"], "intent-v1");
        assert_eq!(got["spec_sha"], "spec-v1");

        let (status, forbidden) = get_json_as(&app, Some(&bob), &format!("/repos/{}/conversations/{session_id}", repo_id.as_uuid())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "got {forbidden}");

        let (status, wrong_repo) = get_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{session_id}", other_repo_id.as_uuid())).await;
        assert!(status == StatusCode::NOT_FOUND || status == StatusCode::FORBIDDEN, "a session must not resolve through another repository's path, got {status} {wrong_repo}");
    }

/// REQ-AAP-009, paid for by a live client incident (2026-11-23): a version approval is a
/// *person's* action. On an agent-authored conversation the session's owner is the agent's own
/// subject, and nothing recorded the approver's token kind -- the agent could submit the
/// approval itself, the durable row named it, the adoption fence read it as a person's, and the
/// person found the approval button already gone. The boundary: an agent token cannot submit an
/// approval (REST and MCP alike); the durable record carries the approver's kind; only a human
/// approval counts, and a row written before the column existed counts as little as an agent's.
#[tokio::test]
async fn an_agent_token_cannot_approve_a_version_and_only_a_human_approval_counts() {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(org_id, None, "Approval boundary", common::OrgSlug::new(format!("approval_boundary_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    let repo_id = RepoId::generate();
    state.metadata.create_repository(repo_id, common::RepoPath::new(format!("approval-boundary-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
    // The session's owner is the AGENT's own subject: the agent-authored proposal shape.
    let agent_subject = format!("authoring-agent-{}", Uuid::new_v4().simple());
    bind_and_invalidate(&state, org_id, &agent_subject, metadata::Role::Owner, metadata::Effect::Allow).await;
    let agent_token = auth::pat::create_agent(&pool, &agent_subject, "the authoring agent", None).await.unwrap();
    let agent_bearer = format!("Bearer {}", agent_token.token);
    let agent_basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
    // A person's token on the SAME subject: the session is theirs too, only the kind differs.
    let human_basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", auth::pat::create(&pool, &agent_subject, "the person behind the agent", None).await.unwrap().token)));
    let app = build_app(state.clone());
    let (_, created) = post_json_as(&app, Some(&agent_basic), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
    let session_id = created["id"].as_str().unwrap().parse::<Uuid>().unwrap();
    let actions_uri = format!("/repos/{}/conversations/{session_id}/actions", repo_id.as_uuid());

    // The agent that owns the session still cannot approve the version.
    let (status, refused) = post_json_as(&app, Some(&agent_basic), &actions_uri, serde_json::json!({ "client_event_id": "a-agent", "action": "approval", "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "only a person approves a version: {refused}");
    assert!(refused.to_string().contains("only a person"), "the refusal names the boundary: {refused}");
    let approved: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM conversation_version_approval WHERE session_id = $1)")
        .bind(session_id).fetch_one(&pool).await.unwrap();
    assert!(!approved, "the refused call recorded nothing");

    // The person's token on the same subject can, and the approval counts.
    let (status, approved_event) = post_json_as(&app, Some(&human_basic), &actions_uri, serde_json::json!({ "client_event_id": "a-human", "action": "approval", "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
    assert_eq!(status, StatusCode::CREATED, "the person's own approval lands: {approved_event}");
    assert!(state.conversations.has_version_approval(session_id, "intent-v1", "spec-v1").await.unwrap(), "a human approval counts");

    // The same boundary on the MCP surface.
    let sid = mcp_initialize(&app).await;
    let answer = mcp_call_tool(&app, &sid, Some(&agent_bearer), "submit_conversation_action", serde_json::json!({
        "repo_id": repo_id.as_uuid(), "session_id": session_id, "client_event_id": "mcp-agent",
        "action": "approval", "intent_sha": "intent-v1", "spec_sha": "spec-v1", "payload": {}
    })).await;
    assert!(answer["error"].is_object() || answer["result"]["isError"] == serde_json::json!(true), "the MCP surface refuses the agent token too: {answer}");
    let refusal_text = answer.to_string();
    assert!(refusal_text.contains("only a person"), "the refusal names the boundary: {refusal_text}");

    // What the durable record says about the approver's kind is what the fence reads:
    // an agent's own row does not count, and neither does a row from before the column existed.
    state.conversations.approve_version(session_id, "intent-v1", "spec-v1", "intent-v2", "spec-v2", "self-approving-agent", "agent", "a-self", None, &serde_json::json!({}), &[]).await.unwrap();
    assert!(!state.conversations.has_version_approval(session_id, "intent-v2", "spec-v2").await.unwrap(), "an approval the agent recorded for itself does not count");
    sqlx::query("UPDATE conversation_version_approval SET approved_kind = NULL WHERE intent_sha = 'intent-v2'").execute(&pool).await.unwrap();
    assert!(!state.conversations.has_version_approval(session_id, "intent-v2", "spec-v2").await.unwrap(), "a row from before the kind was recorded does not count either -- the approval returns to a person");
}

/// intent-to-delivery-short-path REQ-ITD-001 (ITD-R01/D2): the owner forms the
/// intent from the Conversation UI itself. The Explore source is checked
/// before the linked Intent session is saved, the version pair plus its
/// provenance land in one transaction, a repeated `client_event_id` never
/// moves the current version, only a human publishes, and the existing
/// approval gate stays shut until the exact pair is approved by a person.
#[tokio::test]
async fn the_owner_publishes_the_first_version_without_client_shas_and_only_a_human_publishes() {
    let fixture = proposal_fixture(false).await;
    let human = authenticated_as(&fixture.pool, &fixture.subject).await;
    let repo = fixture.repo_id;

    // The research context lives in an exploration.
    let (_, explore) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations"), serde_json::json!({"title": "Research"})).await;
    let explore_id = explore["id"].as_str().unwrap().to_owned();

    // A link requires an intent session; an explore session cannot be linked.
    let (status, _) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations"), serde_json::json!({"linked_source_session_id": explore_id})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a linked source only makes sense for an intent session");

    // ITD-R01: the action starts a LINKED intent session; the source keeps its mode.
    let (status, linked) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations"), serde_json::json!({"mode": "intent", "title": "Greeting", "linked_source_session_id": explore_id})).await;
    assert_eq!(status, StatusCode::OK, "{linked}");
    let intent_id = linked["id"].as_str().unwrap().to_owned();
    assert_eq!(linked["mode"].as_str(), Some("intent"));
    let (_, source) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{explore_id}")).await;
    assert_eq!(source["mode"].as_str(), Some("explore"), "the exploration keeps its mode");
    let (_, events) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/events")).await;
    assert!(events.to_string().contains("session_linked"), "the link provenance is durable: {events}");

    // Only an exploration can be linked as the source.
    let (status, _) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations"), serde_json::json!({"mode": "intent", "linked_source_session_id": intent_id})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an intent session is not a research source");

    // A stranger's exploration is not found, so not linked either.
    let other = format!("other-{}", Uuid::new_v4().simple());
    bind_and_invalidate(&fixture.state, common::OrgId::new(sqlx::query_scalar::<_, Uuid>("SELECT org_id FROM repository WHERE id = $1").bind(repo.as_uuid()).fetch_one(&fixture.pool).await.unwrap()), &other, metadata::Role::Developer, metadata::Effect::Allow).await;
    let stranger = authenticated_as(&fixture.pool, &other).await;
    let (status, _) = post_json_as(&fixture.app, Some(&stranger), &format!("/repos/{repo}/conversations"), serde_json::json!({"mode": "intent", "linked_source_session_id": explore_id})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "another person's session is not a source");

    // The owner publishes the first version: the server, never the client, names the SHAs.
    let publish_uri = format!("/repos/{repo}/conversations/{intent_id}/publish-version");
    let body = serde_json::json!({"client_event_id": "pv-1", "intent_text": "Add a greeting command", "specs": [{"capability": "demo", "content": "# Demo\n\nPrint ci/demo/greeting."}]});
    let (status, published) = post_json_as(&fixture.app, Some(&human), &publish_uri, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{published}");
    assert_eq!(published["inserted"].as_bool(), Some(true), "{published}");
    let intent_sha = published["intent_sha"].as_str().unwrap().to_owned();
    let spec_sha = published["spec_sha"].as_str().unwrap().to_owned();
    use sha2::Digest as _;
    let expected_intent = sha2::Sha256::digest(body["intent_text"].as_str().unwrap().as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>();
    assert_eq!(intent_sha, expected_intent, "the hash is the real content hash, computed server-side");

    // The pair is the session's current one, and the page reload recovers the
    // exact published content from the durable provenance event.
    let (_, session) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}")).await;
    assert_eq!((session["intent_sha"].as_str(), session["spec_sha"].as_str()), (Some(intent_sha.as_str()), Some(spec_sha.as_str())));
    let (_, events) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/events")).await;
    let provenance = events.as_array().unwrap().iter().find(|e| e["payload"]["action"] == serde_json::json!("version_published")).expect("the publication provenance is in the log");
    assert_eq!(provenance["payload"]["action"].as_str(), Some("version_published"));
    assert_eq!(provenance["payload"]["intent_text"].as_str(), Some("Add a greeting command"), "the exact content survives a reload: {provenance}");
    assert!(provenance["payload"]["specs"].is_array());

    // An agent token may not publish the owner's version, and records nothing.
    let agent_token = auth::pat::create_agent(&fixture.pool, &fixture.subject, "publish test agent", None).await.unwrap();
    let agent_basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
    let (status, refused) = post_json_as(&fixture.app, Some(&agent_basic), &publish_uri, serde_json::json!({"client_event_id": "pv-agent", "intent_text": "hijack"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");

    // A stranger may not publish into someone else's session.
    let (status, _) = post_json_as(&fixture.app, Some(&stranger), &publish_uri, serde_json::json!({"client_event_id": "pv-stranger", "intent_text": "mine now"})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "another person's intent session is not found");

    // No approval yet: the existing gate stays shut on the published pair.
    let (status, pr_body) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/proposal-request"), serde_json::json!({"client_event_id": "pr-1", "instruction": "Write the proposal"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "the published version is not approved yet: {pr_body}");

    // Repeating the same client_event_id with the same content is idempotent:
    // the stored pair comes back and the current version does not move.
    let (status, again) = post_json_as(&fixture.app, Some(&human), &publish_uri, body.clone()).await;
    assert_eq!((status, again["inserted"].as_bool(), again["intent_sha"].as_str()), (StatusCode::OK, Some(false), Some(intent_sha.as_str())), "{again}");

    // The same client_event_id with different content is a conflict, and the
    // session's current version is untouched by the refused call.
    let mut different = body.clone();
    different["intent_text"] = serde_json::json!("A different intent");
    let (status, conflict) = post_json_as(&fixture.app, Some(&human), &publish_uri, different).await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    let (_, session) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}")).await;
    assert_eq!(session["intent_sha"].as_str(), Some(intent_sha.as_str()), "a refused republication leaves the version alone");

    // The person approves the exact pair through the usual action, and the
    // existing gate opens.
    let (status, _) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/actions"), serde_json::json!({"client_event_id": "a-1", "action": "approval", "intent_sha": intent_sha, "spec_sha": spec_sha})).await;
    assert!(status.is_success(), "the owner approves the exact pair: {status}");
    let (status, _) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/proposal-request"), serde_json::json!({"client_event_id": "pr-2", "instruction": "Write the proposal"})).await;
    assert_eq!(status, StatusCode::CREATED, "the approved version carries the proposal request");

    // Changing the approved version invalidates the approval: a new
    // publication leaves the old approval standing but no longer matching, so
    // the gate shuts again until a person approves the new pair.
    let (status, republished) = post_json_as(&fixture.app, Some(&human), &publish_uri, serde_json::json!({"client_event_id": "pv-2", "intent_text": "Add a greeting command, revised", "specs": [{"capability": "demo", "content": "# Demo\n\nPrint ci/demo/greeting, revised."}]})).await;
    assert_eq!(status, StatusCode::OK, "{republished}");
    let new_intent_sha = republished["intent_sha"].as_str().unwrap().to_owned();
    assert_ne!(new_intent_sha, intent_sha);
    let approved_old: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM conversation_version_approval WHERE session_id = $1 AND intent_sha = $2 AND spec_sha = $3 AND approved_kind = 'human')")
        .bind(Uuid::parse_str(&intent_id).unwrap()).bind(&intent_sha).bind(&spec_sha).fetch_one(&fixture.pool).await.unwrap();
    assert!(approved_old, "the old approval stands in the record");
    let (status, _) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/proposal-request"), serde_json::json!({"client_event_id": "pr-3", "instruction": "Write the proposal"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "an approval of an older version does not carry after an edit");
}

#[tokio::test]
async fn the_approved_intent_reaches_the_proposal_context_and_provenance_shapes_are_reserved() {
    let fixture = proposal_fixture(false).await;
    let human = authenticated_as(&fixture.pool, &fixture.subject).await;
    let repo = fixture.repo_id;

    // An exploration with the discussion in it.
    let (_, explore) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations"), serde_json::json!({"title": "Research"})).await;
    let explore_id = explore["id"].as_str().unwrap().to_owned();
    let (status, _) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{explore_id}/events"), serde_json::json!({"client_event_id": "d-1", "kind": "message", "payload": {"text": "В обсуждении: приветствие и каталог"}})).await;
    assert!(status.is_success());

    // The linked intent session, and the owner publishes the FINAL intent --
    // deliberately different from the discussion, with no spec files at all:
    // the technical specification is the propose agent's job.
    let (_, linked) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations"), serde_json::json!({"mode": "intent", "title": "Greeting", "linked_source_session_id": explore_id})).await;
    let intent_id = linked["id"].as_str().unwrap().to_owned();
    let publish_uri = format!("/repos/{repo}/conversations/{intent_id}/publish-version");
    let body = serde_json::json!({"client_event_id": "pv-1", "intent_text": "Финальное намерение: только команда приветствия, каталог не трогаем"});


    // The platform's own provenance shapes are reserved: a plain append with
    // either is refused before it can forge what approval trusts.
    for (client_event_id, action) in [("f-1", "session_linked"), ("f-2", "version_published")] {
        let (status, refused) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/events"), serde_json::json!({"client_event_id": client_event_id, "kind": "provenance", "payload": {"action": action}})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{action} must not be appendable as a plain event: {refused}");
    }

    // Review round 4: the 505 events are created FIRST, so the tested
    // publication's provenance lives far beyond the first 500 events the
    // handler's pre-check would scan.
    for i in 0..505 {
        let (status, _) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/events"), serde_json::json!({"client_event_id": format!("noise-{i}"), "kind": "message", "payload": {"text": "noise"}})).await;
        assert!(status.is_success(), "noise event {i}: {status}");
    }
    // Now the owner publishes the FINAL intent -- its provenance lands
    // beyond sequence 500, where only the store can find it.
    let (status, published) = post_json_as(&fixture.app, Some(&human), &publish_uri, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{published}");
    let intent_sha = published["intent_sha"].as_str().unwrap().to_owned();
    let spec_sha = published["spec_sha"].as_str().unwrap().to_owned();
    let (provenance_sequence,): (i64,) = sqlx::query_as("SELECT sequence FROM conversation_event WHERE session_id = $1 AND kind = 'provenance' AND payload->>'action' = 'version_published' AND payload->>'intent_sha' = $2")
        .bind(Uuid::parse_str(&intent_id).unwrap()).bind(&intent_sha).fetch_one(&fixture.pool).await.unwrap();
    assert!(provenance_sequence > 500, "the publication provenance must live beyond the pre-check window: {provenance_sequence}");
    // Review round 4: the authoritative version-content route answers from
    // the whole history and refuses a pair that was never published.
    let (status, content) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/version-content?intent_sha={intent_sha}&spec_sha={spec_sha}")).await;
    assert_eq!(status, StatusCode::OK, "{content}");
    assert_eq!(content["intent_text"].as_str(), Some("Финальное намерение: только команда приветствия, каталог не трогаем"));
    let (status, _) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/version-content?intent_sha=0000000000000000000000000000000000000000000000000000000000000000&spec_sha={spec_sha}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a pair that was never published has no content");

    // Approve the exact pair; the existing gate opens and the propose task is queued.
    let (status, _) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/actions"), serde_json::json!({"client_event_id": "a-1", "action": "approval", "intent_sha": intent_sha, "spec_sha": spec_sha})).await;
    assert!(status.is_success());
    let (status, _) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/proposal-request"), serde_json::json!({"client_event_id": "pr-1", "instruction": "Подготовь proposal по одобренному намерению"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, again) = post_json_as(&fixture.app, Some(&human), &publish_uri, body.clone()).await;
    assert_eq!((status, again["inserted"].as_bool(), again["intent_sha"].as_str()), (StatusCode::OK, Some(false), Some(intent_sha.as_str())), "{again}");
    let mut different = body.clone();
    different["intent_text"] = serde_json::json!("Поздний повтор с другим содержанием");
    let (status, _) = post_json_as(&fixture.app, Some(&human), &publish_uri, different).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (_, session) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}")).await;
    assert_eq!((session["intent_sha"].as_str(), session["spec_sha"].as_str()), (Some(intent_sha.as_str()), Some(spec_sha.as_str())), "a late refused duplicate leaves the version alone");


    // P0: the approved version is published AGAIN (a new pair B) AFTER the
    // request was made on pair A. The worker's context must still be A: the
    // request, not the session's current pair, names what was approved.
    let (status, republished) = post_json_as(&fixture.app, Some(&human), &publish_uri, serde_json::json!({"client_event_id": "pv-B", "intent_text": "Версия B: совсем другое намерение"})).await;
    assert_eq!(status, StatusCode::OK, "{republished}");
    assert_ne!(republished["intent_sha"].as_str().unwrap(), intent_sha);
    // Repeating the OLD publication after a NEW one is still idempotent and
    // must keep the CURRENT version (B) exactly as it is.
    let (status, stale) = post_json_as(&fixture.app, Some(&human), &publish_uri, body.clone()).await;
    assert_eq!((status, stale["inserted"].as_bool()), (StatusCode::OK, Some(false)), "{stale}");
    let (_, session_now) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}")).await;
    assert_eq!(session_now["intent_sha"].as_str(), republished["intent_sha"].as_str(), "a stale repeat never moves the current version");
    let (task_id,): (Uuid,) = sqlx::query_as("SELECT id FROM agent_task WHERE status = 'open' AND title LIKE 'Propose:%' ORDER BY created_at DESC LIMIT 1").fetch_one(&fixture.pool).await.unwrap();

    // A real worker's view: a run on that task reads the proposal context.
    let (status, run) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/agent-runs"), serde_json::json!({"harness": "opencode", "agent_task_id": task_id})).await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    let run_id: Uuid = run["id"].as_str().unwrap().parse().unwrap();
    let sid = mcp_initialize(&fixture.app).await;
    let answer = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "get_proposal_context", serde_json::json!({ "repo_id": repo.as_uuid(), "agent_run_id": run_id })).await;
    let context = &answer["result"]["structuredContent"];
    assert!(context.is_object(), "{answer}");
    assert_eq!(context["intent_sha"].as_str(), Some(intent_sha.as_str()), "the context is bound to the REQUEST's pair A, not the session's current pair B: {context}");
    assert_ne!(context["intent_sha"].as_str(), republished["intent_sha"].as_str());
    let messages = context["messages"].to_string();
    assert!(messages.contains("[approved intent] Финальное намерение: только команда приветствия"), "the exact approved intent reaches the worker: {messages}");
    assert!(!messages.contains("Версия B"), "a later publication must not leak into an earlier request: {messages}");
    assert!(messages.contains("[explore] В обсуждении: приветствие"), "the carried research context reaches the worker: {messages}");

    // Concurrent publications sharing one client_event_id with different
    // content: exactly one wins, the loser is a conflict, and the pair is
    // the winner's.
    let owned = publish_uri.clone();
    let body_a = serde_json::json!({"client_event_id": "pv-race", "intent_text": "Победитель A"});
    let body_b = serde_json::json!({"client_event_id": "pv-race", "intent_text": "Победитель B"});
    let fut_a = post_json_as(&fixture.app, Some(&human), &owned, body_a);
    let fut_b = post_json_as(&fixture.app, Some(&human), &owned, body_b);
    let (race_a, race_b) = tokio::join!(fut_a, fut_b);
    let statuses = (race_a.0.as_u16(), race_b.0.as_u16());
    assert!(statuses.0 == 200 && statuses.1 == 409 || statuses.0 == 409 && statuses.1 == 200, "one winner, one conflict: {statuses:?}");
    let winner_sha = if statuses.0 == 200 { race_a.1["intent_sha"].as_str().unwrap().to_owned() } else { race_b.1["intent_sha"].as_str().unwrap().to_owned() };
    let (_, session) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}")).await;
    assert_eq!(session["intent_sha"].as_str(), Some(winner_sha.as_str()), "the pair is exactly the winner's publication");
}

/// intent-to-delivery-short-path, review round 3: a DIRECT intent start (no
/// Explore) whose approved intent is far longer than any display cap must
/// reach the proposal context IN FULL -- a silently truncated intent would be
/// approved as one thing and delivered as another.
#[tokio::test]
async fn a_direct_intent_reaches_the_proposal_context_in_full_without_truncation() {
    let fixture = proposal_fixture(false).await;
    let human = authenticated_as(&fixture.pool, &fixture.subject).await;
    let repo = fixture.repo_id;

    let (_, intent) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations"), serde_json::json!({"mode": "intent", "title": "Direct"})).await;
    let intent_id = intent["id"].as_str().unwrap().to_owned();

    // Long past every display cap: a head, 9000 characters of body, and a
    // tail marker only a full-text read can see.
    let filler = "x".repeat(9000);
    let intent_text = format!("HEAD::{filler}::TAIL-ФИН");
    let (status, published) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/publish-version"), serde_json::json!({"client_event_id": "pv-1", "intent_text": intent_text})).await;
    assert_eq!(status, StatusCode::OK, "{published}");
    let intent_sha = published["intent_sha"].as_str().unwrap().to_owned();
    let spec_sha = published["spec_sha"].as_str().unwrap().to_owned();

    let (status, _) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/actions"), serde_json::json!({"client_event_id": "a-1", "action": "approval", "intent_sha": intent_sha, "spec_sha": spec_sha})).await;
    assert!(status.is_success());
    let (status, _) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{intent_id}/proposal-request"), serde_json::json!({"client_event_id": "pr-1", "instruction": "Подготовь proposal"})).await;
    assert_eq!(status, StatusCode::CREATED);
    let (task_id,): (Uuid,) = sqlx::query_as("SELECT id FROM agent_task WHERE status = 'open' AND title LIKE 'Propose:%' ORDER BY created_at DESC LIMIT 1").fetch_one(&fixture.pool).await.unwrap();
    let (status, run) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/agent-runs"), serde_json::json!({"harness": "opencode", "agent_task_id": task_id})).await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    let run_id: Uuid = run["id"].as_str().unwrap().parse().unwrap();

    let sid = mcp_initialize(&fixture.app).await;
    let answer = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "get_proposal_context", serde_json::json!({ "repo_id": repo.as_uuid(), "agent_run_id": run_id })).await;
    let context = &answer["result"]["structuredContent"];
    let messages = context["messages"].to_string();
    assert!(messages.contains("HEAD::"), "the head arrives: {messages}");
    assert!(messages.contains("::TAIL-ФИН"), "the FULL approved intent arrives without truncation: {messages}");
}
