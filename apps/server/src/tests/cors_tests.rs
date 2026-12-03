//! The browser's preflight: `Access-Control-Allow-Headers` names the headers the web client sends, `authorization` among them.
//! A wildcard does not cover `Authorization` in the Fetch spec, so a browser that follows the spec refuses every authorized call.

use super::*;

#[tokio::test]
async fn a_preflight_allows_authorization_by_name_and_not_by_wildcard() {
    let repo_root = tempfile::tempdir().unwrap();
    let app = build_app(test_state_ephemeral_db(repo_root.path()).await);

    let preflight = Request::builder()
        .method("OPTIONS")
        .uri("/repos")
        .header("origin", "http://localhost:5173")
        .header("access-control-request-method", "POST")
        .header("access-control-request-headers", "authorization,content-type")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(preflight).await.unwrap();
    assert!(response.status().is_success(), "the preflight is answered: {}", response.status());
    let allowed = response.headers().get("access-control-allow-headers").and_then(|value| value.to_str().ok()).unwrap_or_default().to_ascii_lowercase();
    let names: Vec<&str> = allowed.split(',').map(str::trim).collect();
    for header in ["authorization", "content-type", "accept"] {
        assert!(names.contains(&header), "{header} is allowed by name: {allowed:?}");
    }
    assert!(!names.contains(&"*"), "no wildcard stands in for the names: {allowed:?}");
    assert_eq!(response.headers().get("access-control-allow-origin").and_then(|value| value.to_str().ok()), Some("*"), "the origin policy is unchanged");
    assert!(response.headers().get("access-control-allow-credentials").is_none(), "credentials stay off");
}
