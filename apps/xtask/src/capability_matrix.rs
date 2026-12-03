//! NF-31 (`tasks/new_features_plan.md` §3.10). `tasks/new_features.md`'s
//! own review found "a live capability matrix page is structurally
//! impossible": `GATED_ROUTES` lives inside `#[cfg(test)] mod tests`
//! (`apps/server/src/main.rs`) and is never compiled into the release
//! binary, and axum exposes no route introspection to build one from at
//! runtime even if it were. This generates the same information
//! offline instead, from real, already-enforced sources: `GATED_ROUTES`
//! itself (text-scraped straight out of the real source -- an `xtask`
//! binary can't `use` a `#[cfg(test)]` item across the crate boundary
//! any more than the release binary could), `openapi.yaml`'s own typed
//! contract (`openapiv3`, the exact crate `apps/server`'s own
//! `openapi_contract` test already parses it with -- not a second,
//! independent YAML reader), real `#[tokio::test]` function names, and
//! the real `demo/scenario_*.sh` scripts.
//!
//! **The one gap this inherits, named here rather than glossed over**:
//! a route added to `build_app` but never added to `GATED_ROUTES` is
//! invisible to this generator for exactly the reason `GATED_ROUTES`'s
//! own doc comment already gives for the real 401-completeness sweep --
//! axum's `Router` exposes no way to enumerate itself from outside.
//! This tool reports what's *documented*, not what's *deployed*;
//! keeping the two in sync stays a real, hand-maintained obligation.
//!
//! Test-name and demo-script correlation are both best-effort keyword
//! matches (a route's own last, most specific path segment, checked as
//! a substring) -- flagged as such directly in the generated report,
//! not presented as exact.
//!
//! Run via `cargo run -p xtask -- capability-matrix`. Writes
//! `capability-matrix.md` at the workspace root -- gitignored, like
//! `build-summary.txt`: a generated report, not a committed artifact.

use std::process::ExitCode;

const OUTPUT_PATH: &str = "capability-matrix.md";
const MAIN_RS_PATH: &str = "apps/server/src/main.rs";
const OPENAPI_PATH: &str = "apps/server/openapi.yaml";
const DEMO_DIR: &str = "demo";

pub fn run(_args: &[String]) -> ExitCode {
    let main_rs = match std::fs::read_to_string(MAIN_RS_PATH) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("capability-matrix: failed to read {MAIN_RS_PATH}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let openapi_yaml = match std::fs::read_to_string(OPENAPI_PATH) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("capability-matrix: failed to read {OPENAPI_PATH}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let spec: openapiv3::OpenAPI = match serde_yaml::from_str(&openapi_yaml) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("capability-matrix: failed to parse {OPENAPI_PATH}: {e}");
            return ExitCode::FAILURE;
        }
    };

    let routes = extract_gated_routes(&main_rs);
    if routes.is_empty() {
        eprintln!(
            "capability-matrix: found zero routes in GATED_ROUTES -- {MAIN_RS_PATH}'s own shape \
             may have changed; refusing to write an empty, misleading report"
        );
        return ExitCode::FAILURE;
    }
    let test_names = extract_test_names(&main_rs);
    let demo_scripts = match read_demo_scripts(DEMO_DIR) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("capability-matrix: failed to read {DEMO_DIR}: {e}");
            return ExitCode::FAILURE;
        }
    };

    let report = render_report(&routes, &spec, &test_names, &demo_scripts);
    if let Err(e) = std::fs::write(OUTPUT_PATH, &report) {
        eprintln!("capability-matrix: failed to write {OUTPUT_PATH}: {e}");
        return ExitCode::FAILURE;
    }
    println!("capability-matrix: wrote {OUTPUT_PATH} ({} real, authenticated routes)", routes.len());
    ExitCode::SUCCESS
}

struct Route {
    method: String,
    path: String,
}

/// Every `"..."` value immediately following `needle` in `text`, in
/// order of appearance.
fn extract_quoted_values_after<'a>(text: &'a str, needle: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = text[cursor..].find(needle) {
        let value_start = cursor + rel + needle.len();
        match text[value_start..].find('"') {
            Some(rel_end) => {
                out.push(&text[value_start..value_start + rel_end]);
                cursor = value_start + rel_end + 1;
            }
            None => break,
        }
    }
    out
}

/// Text-scrapes `GATED_ROUTES`'s real `(method, path)` pairs straight
/// out of the source (see this module's own doc for why). Tolerant of
/// both the single-line and multi-line `RouteSpec { ... }` forms
/// already present in the real list -- `method:` and `path:` are
/// matched independently, in order, then paired positionally, since
/// every real entry has exactly one of each and always writes `method:`
/// before `path:`.
fn extract_gated_routes(main_rs: &str) -> Vec<Route> {
    let Some(start) = main_rs.find("const GATED_ROUTES: &[RouteSpec] = &[") else {
        return Vec::new();
    };
    let rest = &main_rs[start..];
    // The block's own closing line, whatever its real indentation happens
    // to be -- not a fixed-width string match, which would silently break
    // on nothing more than a reformat. `find_zero_routes` in `run` still
    // catches the case where this doesn't find one at all.
    let Some(end) = rest.lines().enumerate().find(|(_, line)| line.trim() == "];").map(|(i, _)| i) else {
        return Vec::new();
    };
    let block: String = rest.lines().take(end).collect::<Vec<_>>().join("\n");
    let block = block.as_str();

    let methods = extract_quoted_values_after(block, "method: \"");
    let paths = extract_quoted_values_after(block, "path: \"");
    methods
        .into_iter()
        .zip(paths)
        .map(|(method, path)| Route { method: method.to_string(), path: path.to_string() })
        .collect()
}

/// Every `#[tokio::test]`-annotated function's own name, tolerant of an
/// interleaving attribute (e.g. `#[ignore]`) between the annotation and
/// `async fn` -- a real, if imperfect, source of "what's actually
/// tested" for the best-effort correlation below.
fn extract_test_names(main_rs: &str) -> Vec<String> {
    const MARKER: &str = "#[tokio::test]";
    const SEARCH_WINDOW: usize = 500;
    let mut names = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = main_rs[cursor..].find(MARKER) {
        let after = cursor + rel + MARKER.len();
        let window_end = (after + SEARCH_WINDOW).min(main_rs.len());
        match main_rs[after..window_end].find("async fn ") {
            Some(fn_rel) => {
                let name_start = after + fn_rel + "async fn ".len();
                let name_end = main_rs[name_start..].find('(').map_or(main_rs.len(), |i| name_start + i);
                names.push(main_rs[name_start..name_end].trim().to_string());
                cursor = name_end;
            }
            None => cursor = after,
        }
    }
    names
}

fn read_demo_scripts(dir: &str) -> std::io::Result<Vec<(String, String)>> {
    let mut scripts = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        if name.starts_with("scenario_") && name.ends_with(".sh") {
            scripts.push((name, std::fs::read_to_string(&path)?));
        }
    }
    scripts.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(scripts)
}

/// The route's own most specific real signal for best-effort matching:
/// its last path segment that isn't a `{param}`, kebab-case normalized
/// to snake_case (path segments use hyphens, Rust test names use
/// underscores) so e.g. `/orgs/{id}/role-bindings` yields
/// `role_bindings`, matching test names like
/// `...grant_and_revoke_access...role_bindings...` on the shared
/// substring.
fn focus_keyword(path: &str) -> Option<String> {
    path.split('/')
        .rev()
        .find(|segment| !segment.is_empty() && !segment.starts_with('{'))
        .map(|segment| segment.replace('-', "_"))
}

fn find_summary(spec: &openapiv3::OpenAPI, route: &Route) -> Option<String> {
    let item = spec.paths.paths.get(&route.path)?.as_item()?;
    let op = match route.method.as_str() {
        "GET" => &item.get,
        "POST" => &item.post,
        "PATCH" => &item.patch,
        "DELETE" => &item.delete,
        "PUT" => &item.put,
        _ => return None,
    };
    op.as_ref().and_then(|o| o.summary.clone())
}

fn matching_tests<'a>(keyword: &str, test_names: &'a [String]) -> Vec<&'a str> {
    if keyword.len() < 4 {
        // Too generic to mean anything as a substring match (e.g. a
        // one-word final segment like `id` never occurs, but this
        // guards the same way against any future short segment).
        return Vec::new();
    }
    test_names.iter().filter(|name| name.contains(keyword)).map(String::as_str).collect()
}

fn covering_demo_scripts<'a>(keyword: &str, demo_scripts: &'a [(String, String)]) -> Vec<&'a str> {
    if keyword.len() < 4 {
        return Vec::new();
    }
    demo_scripts
        .iter()
        .filter(|(_, content)| content.to_lowercase().contains(&keyword.to_lowercase()))
        .map(|(name, _)| name.as_str())
        .collect()
}

fn render_report(routes: &[Route], spec: &openapiv3::OpenAPI, test_names: &[String], demo_scripts: &[(String, String)]) -> String {
    let mut out = String::new();
    out.push_str("# Capability matrix\n\n");
    out.push_str("Generated by `cargo run -p xtask -- capability-matrix` (NF-31) — every row below is a real,\n");
    out.push_str("authenticated REST route this server actually registers and enforces (`GATED_ROUTES`,\n");
    out.push_str("`apps/server/src/main.rs`), cross-referenced against the real `openapi.yaml` contract.\n\n");
    out.push_str("**Not a live page, and not exhaustive by construction.** A route added to the real router\n");
    out.push_str("but never added to `GATED_ROUTES` is invisible here for the same structural reason it's\n");
    out.push_str("invisible to the real 401-completeness sweep this list also drives — axum exposes no route\n");
    out.push_str("introspection to check against. `/healthz`, the git Smart HTTP wildcard, and `/mcp`\n");
    out.push_str("(MCP tools — see the separate agent-gateway demo) are real, public, documented routes too,\n");
    out.push_str("just not part of this specific 401-sweep list; they're excluded from the table below for\n");
    out.push_str("the same reason `GATED_ROUTES` itself excludes them.\n\n");
    out.push_str("**\"Tests\" and \"Demo coverage\" are both best-effort keyword matches**, not a precise\n");
    out.push_str("trace — a route's own last, most specific path segment, checked as a substring against\n");
    out.push_str("real `#[tokio::test]` function names and real `demo/scenario_*.sh` script contents. Read\n");
    out.push_str("an empty cell as \"not found by this heuristic,\" not as \"definitely untested\" — the\n");
    out.push_str("openapi.yaml `openapi_contract` test and this project's own full `cargo test --workspace`\n");
    out.push_str("run remain the actual source of truth for real coverage.\n\n");
    out.push_str(&format!(
        "{} real authenticated routes · {} real `#[tokio::test]` functions scanned · {} real `demo/scenario_*.sh` scripts scanned\n\n",
        routes.len(),
        test_names.len(),
        demo_scripts.len()
    ));
    out.push_str("| Method | Path | Summary (openapi.yaml) | Tests (best-effort) | Demo coverage (best-effort) |\n");
    out.push_str("|---|---|---|---|---|\n");

    for route in routes {
        let summary = find_summary(spec, route).unwrap_or_else(|| "*(not documented in openapi.yaml)*".to_string());
        let keyword = focus_keyword(&route.path).unwrap_or_default();
        let tests = matching_tests(&keyword, test_names);
        let test_cell = if tests.is_empty() {
            String::new()
        } else if tests.len() <= 3 {
            tests.join("<br>")
        } else {
            format!("{} tests (e.g. `{}`)", tests.len(), tests[0])
        };
        let scripts = covering_demo_scripts(&keyword, demo_scripts);
        let demo_cell = scripts.join(", ");
        out.push_str(&format!(
            "| {} | `{}` | {} | {} | {} |\n",
            route.method,
            route.path,
            summary.replace('|', "\\|"),
            test_cell,
            demo_cell
        ));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_both_single_line_and_multi_line_route_spec_entries_in_order() {
        let source = r##"
const GATED_ROUTES: &[RouteSpec] = &[
    RouteSpec { method: "GET", path: "/repos", body: None },
    RouteSpec {
        method: "POST",
        path: "/orgs/{id}/role-bindings",
        body: Some(r#"{"subject":"x"}"#),
    },
];
"##;
        let routes = extract_gated_routes(source);
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0].method, "GET");
        assert_eq!(routes[0].path, "/repos");
        assert_eq!(routes[1].method, "POST");
        assert_eq!(routes[1].path, "/orgs/{id}/role-bindings");
    }

    #[test]
    fn a_missing_gated_routes_constant_yields_an_empty_list_not_a_panic() {
        assert_eq!(extract_gated_routes("fn main() {}").len(), 0);
    }

    #[test]
    fn extracts_test_names_tolerating_an_interleaving_ignore_attribute() {
        let source = r#"
    #[tokio::test]
    async fn plain_test() {}

    #[tokio::test]
    #[ignore = "needs a real cluster"]
    async fn cluster_only_test() {}
"#;
        let names = extract_test_names(source);
        assert_eq!(names, vec!["plain_test".to_string(), "cluster_only_test".to_string()]);
    }

    #[test]
    fn focus_keyword_takes_the_last_non_param_segment_and_normalizes_hyphens() {
        assert_eq!(focus_keyword("/orgs/{id}/role-bindings"), Some("role_bindings".to_string()));
        assert_eq!(focus_keyword("/repos/{id}/commits/{sha}/diff"), Some("diff".to_string()));
        assert_eq!(focus_keyword("/repos"), Some("repos".to_string()));
    }
}
