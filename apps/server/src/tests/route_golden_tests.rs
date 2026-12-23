//! A golden regression test of the whole route table. The test reads `src/routes/*.rs`
//! (the artifact itself, not a hand-kept copy), extracts every `.route(..)` and its
//! methods, calls each (method, path) with the token of a user who has no rights, and
//! compares the answers with `golden/route_table.txt`. The suite shares one database per
//! process, so the data inside a 200 JSON answer is not recorded, only its shape.
//!
//! Why this is not the 401 sweep of `routes_tests`: an unauthenticated request to a
//! route that was deleted falls into the git catch-all `/{*path}`, which answers 401 as
//! well, so that sweep cannot see the loss. A token turns the answer of every real
//! handler into its own text (404 "repository <id> not found", 403, 400 on a bad body...),
//! and a deleted route either loses its line here or answers like the catch-all.
//!
//! To rewrite the golden after a deliberate change of the route table or of a handler
//! answer: `UPDATE_ROUTE_GOLDEN=1 cargo test -p server --bin server route_table`, then
//! read the diff of the golden file.

use super::*;

const ROUTE_FILES: &[(&str, &str)] = &[
    ("access.rs", include_str!("../routes/access.rs")),
    ("agents.rs", include_str!("../routes/agents.rs")),
    ("conversations.rs", include_str!("../routes/conversations.rs")),
    ("gateways.rs", include_str!("../routes/gateways.rs")),
    ("models.rs", include_str!("../routes/models.rs")),
    ("platform.rs", include_str!("../routes/platform.rs")),
    ("repositories.rs", include_str!("../routes/repositories.rs")),
    ("review.rs", include_str!("../routes/review.rs")),
    ("spec.rs", include_str!("../routes/spec.rs")),
    ("pslc-intake.rs", include_str!("../../../../crates/pslc-reference/src/intake.rs")),
    ("pslc-work-items.rs", include_str!("../routes/pslc_work_items.rs")),
];

const GOLDEN: &str = include_str!("golden/route_table.txt");

/// One extracted route: the path as written and the methods its handler chain names.
struct Extracted {
    path: String,
    methods: Vec<&'static str>,
}

fn extract_routes(source: &str) -> Vec<Extracted> {
    let code: String = source.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    let start = regex::Regex::new(r"\.route(_service)?\(").unwrap();
    let method = regex::Regex::new(r"\b(get|post|put|patch|delete)\(").unwrap();
    let mut out = Vec::new();
    for m in start.find_iter(&code) {
        // the statement runs to the matching closing parenthesis
        let bytes = code.as_bytes();
        let mut depth = 0usize;
        let mut end = m.end() - 1;
        for (i, &b) in bytes.iter().enumerate().skip(m.end() - 1) {
            match b {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let text = &code[m.end()..end];
        let path_start = text.find('"').unwrap() + 1;
        let path_len = text[path_start..].find('"').unwrap();
        let path = text[path_start..path_start + path_len].to_string();
        let mut methods: Vec<&'static str> = Vec::new();
        for c in method.captures_iter(&text[path_start + path_len..]) {
            let name = match &c[1] {
                "get" => "GET",
                "post" => "POST",
                "put" => "PUT",
                "patch" => "PATCH",
                _ => "DELETE",
            };
            if !methods.contains(&name) {
                methods.push(name);
            }
        }
        if methods.is_empty() {
            // `route_service` (the MCP gateway) names no method: ask it both ways
            methods = vec!["GET", "POST"];
        }
        out.push(Extracted { path, methods });
    }
    out
}

/// Fixed values, so the golden is the same on every run.
fn instantiate(path: &str) -> String {
    let id = "00000000-0000-0000-0000-000000000001";
    let re = regex::Regex::new(r"\{([a-z_]+)\}").unwrap();
    re.replace_all(path, |c: &regex::Captures| match &c[1] {
        "sha" => "0123456789abcdef0123456789abcdef01234567".to_string(),
        "operation_id" => "operation-1".to_string(),
        "seq" => "1".to_string(),
        "name" => "main".to_string(),
        "subject" => "someone".to_string(),
        "slug" | "key" | "requirement_key" => "x".to_string(),
        _ => id.to_string(),
    })
    .into_owned()
}

fn mask(text: &str) -> String {
    let uuid = regex::Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").unwrap();
    let tmp = regex::Regex::new(r"/\.tmp[A-Za-z0-9]+/[0-9a-f/]*").unwrap();
    let digits = regex::Regex::new(r"[0-9]+").unwrap();
    let s = uuid.replace_all(text, "<uuid>");
    let s = tmp.replace_all(&s, "<path>");
    digits.replace_all(&s, "#").into_owned()
}

async fn answer(app: &Router, auth: &str, method: &str, uri: &str) -> String {
    let mut request = Request::builder().method(method).uri(uri).header("authorization", auth);
    let body = if matches!(method, "POST" | "PUT" | "PATCH") {
        request = request.header("content-type", "application/json");
        Body::from("{}")
    } else {
        Body::empty()
    };
    let response = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status().as_u16();
    let ctype = response.headers().get("content-type").map(|v| v.to_str().unwrap_or("?").to_string()).unwrap_or_default();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    // A 200 JSON body is the data of the whole shared test database (other tests fill it
    // while the suite runs), so only its shape is recorded; error texts do not depend on data.
    let text: String = if status == 200 && ctype.starts_with("application/json") {
        String::from_utf8_lossy(&bytes).chars().take(1).collect()
    } else {
        String::from_utf8_lossy(&bytes).replace('\n', " ").chars().take(70).collect()
    };
    format!("{status} [{ctype}] {}", mask(&text))
}

#[tokio::test]
async fn the_route_table_answers_as_the_golden_file_records() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let auth = authenticated_as(&pool, "route-golden-user").await;
    let app = build_app(state);

    let mut lines: Vec<String> = Vec::new();
    let mut count = 0usize;
    for (_file, source) in ROUTE_FILES {
        for route in extract_routes(source) {
            if route.path.contains("{*") {
                continue; // the git catch-all is the thing every other answer is told apart from
            }
            for method in &route.methods {
                let uri = instantiate(&route.path);
                lines.push(format!("{method} {} -> {}", route.path, answer(&app, &auth, method, &uri).await));
                count += 1;
            }
        }
    }
    lines.sort();
    let actual = lines.join("\n") + "\n";

    // A route that is gone answers like the catch-all; no recorded line may do that.
    let missing = answer(&app, &auth, "GET", "/no/such/route/at/all/x").await;
    for line in &lines {
        let (head, tail) = line.split_once(" -> ").unwrap();
        assert!(tail != missing, "{head} answers like the git catch-all ({missing}); the route is missing or unreachable");
    }
    assert!(count > 200, "only {count} (method, path) pairs were extracted from src/routes");

    if std::env::var("UPDATE_ROUTE_GOLDEN").is_ok() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/tests/golden/route_table.txt");
        std::fs::write(path, &actual).unwrap();
        return;
    }
    if actual != GOLDEN {
        let expected: std::collections::BTreeSet<&str> = GOLDEN.lines().collect();
        let got: std::collections::BTreeSet<&str> = actual.lines().collect();
        let gone: Vec<&&str> = expected.difference(&got).take(8).collect();
        let new: Vec<&&str> = got.difference(&expected).take(8).collect();
        panic!("the route table no longer answers as golden/route_table.txt records.\nonly in the golden:\n{}\nonly now:\n{}\nIf this is deliberate: UPDATE_ROUTE_GOLDEN=1 cargo test -p server --bin server route_table", gone.iter().map(|s| format!("  {s}")).collect::<Vec<_>>().join("\n"), new.iter().map(|s| format!("  {s}")).collect::<Vec<_>>().join("\n"));
    }
}
