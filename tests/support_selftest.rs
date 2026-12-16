//! Self-tests for `tests/support/mod.rs`.
//!
//! Kept in a dedicated integration test binary so these tests run once per
//! `cargo test` invocation rather than repeating in every test binary that
//! includes `mod support;`.

mod support;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use httpmock::{Method::GET, MockServer};
use serde_json::{Value, json};
use support::{
    Fixture, assert_none, fetch_json, fixture_path, mock_created, mock_get_json, mock_json,
    mock_never, mock_never_any, rebase_json, record, record_once_checked, recorder_client,
    records_fixtures, register_declared_source, resolve_fixture_path, resolve_live_url,
};

#[test]
fn records_fixtures_only_when_set_to_something_other_than_empty_or_zero() {
    assert!(!records_fixtures(None));
    assert!(!records_fixtures(Some(OsStr::new(""))));
    assert!(!records_fixtures(Some(OsStr::new("0"))));
    assert!(records_fixtures(Some(OsStr::new("1"))));
    assert!(records_fixtures(Some(OsStr::new("yes"))));
}

#[test]
fn fixture_path_is_under_tests_fixtures() {
    let path = fixture_path("raw_read_domains/team_launchpad");
    assert!(path.ends_with("tests/fixtures/raw_read_domains/team_launchpad.json"));
}

#[test]
fn resolve_fixture_path_rejects_absolute_traversal_and_malformed_names() {
    for invalid in [
        "",
        "/tmp/evil",
        "raw_read_domains/",
        "/raw_read_domains/team",
        ".",
        "..",
        "../../src/lib",
        "raw_read_domains/../secret",
        "raw_read_domains/./team",
        "raw_read_domains//team",
        r"raw_read_domains\..\secret",
    ] {
        assert!(
            resolve_fixture_path(invalid).is_err(),
            "expected fixture name {invalid:?} to be rejected"
        );
    }
}

#[test]
fn rebase_json_rewrites_only_exact_launchpad_api_url_strings() {
    let input = json!({
        "self_link": "https://api.launchpad.net/devel/bugs/1",
        "root_link": "https://api.launchpad.net/devel",
        "query_link": "https://api.launchpad.net/devel?ws.op=foo",
        "web_link": "https://bugs.launchpad.net/bugs/1",
        "external_link": "https://example.com/bugs/1",
        "other_prefix": "https://api.launchpad.net/devel-other/bugs/1",
        "evil_prefix": "https://api.launchpad.net/devel.evil.example/bugs/1",
        "description": "See https://api.launchpad.net/devel/bugs/1 for details.",
        "next_collection_link": "https://api.launchpad.net/devel/bugs/1/bug_tasks?ws.start=1",
        "count": 42,
        "active": true,
        "empty": null,
        "entries": [
            {
                "owner_link": "https://api.launchpad.net/devel/~launchpad",
                "tags": ["regression"]
            }
        ]
    });

    let rebased = rebase_json(input, "http://127.0.0.1:45678/");

    assert_eq!(
        rebased,
        json!({
            "self_link": "http://127.0.0.1:45678/bugs/1",
            "root_link": "http://127.0.0.1:45678",
            "query_link": "http://127.0.0.1:45678?ws.op=foo",
            "web_link": "https://bugs.launchpad.net/bugs/1",
            "external_link": "https://example.com/bugs/1",
            "other_prefix": "https://api.launchpad.net/devel-other/bugs/1",
            "evil_prefix": "https://api.launchpad.net/devel.evil.example/bugs/1",
            "description": "See https://api.launchpad.net/devel/bugs/1 for details.",
            "next_collection_link": "http://127.0.0.1:45678/bugs/1/bug_tasks?ws.start=1",
            "count": 42,
            "active": true,
            "empty": null,
            "entries": [
                {
                    "owner_link": "http://127.0.0.1:45678/~launchpad",
                    "tags": ["regression"]
                }
            ]
        })
    );
}

#[test]
fn resolve_live_url_accepts_relative_paths_and_live_api_urls() {
    assert_eq!(
        resolve_live_url("/bugs/1").unwrap(),
        "https://api.launchpad.net/devel/bugs/1"
    );
    assert_eq!(
        resolve_live_url("https://api.launchpad.net/devel/bugs/1?ws.op=foo").unwrap(),
        "https://api.launchpad.net/devel/bugs/1?ws.op=foo"
    );
    assert_eq!(
        resolve_live_url("https://api.launchpad.net/devel?ws.op=foo").unwrap(),
        "https://api.launchpad.net/devel?ws.op=foo"
    );
    assert_eq!(
        resolve_live_url("https://api.launchpad.net/devel").unwrap(),
        "https://api.launchpad.net/devel"
    );
}

#[test]
fn resolve_live_url_rejects_untrusted_traversal_userinfo_ports_and_fragments() {
    for invalid in [
        "",
        "bugs/1",
        "//evil.example/bugs/1",
        "/../foo",
        "/../devel/bugs/1",
        "/%2e%2e/foo",
        "/bugs/./1",
        "http://api.launchpad.net/devel/bugs/1",
        "https://api.launchpad.net/devel/../foo",
        "https://api.launchpad.net/devel/%2e%2e/foo",
        "https://api.launchpad.net/devel.evil.example/bugs/1",
        "https://api.launchpad.net/devel-other/bugs/1",
        "https://user:pass@api.launchpad.net/devel/bugs/1",
        "https://api.launchpad.net:8443/devel/bugs/1",
        "https://api.launchpad.net/devel/bugs/1#section",
        "https://evil.example/bugs/1",
    ] {
        assert!(
            resolve_live_url(invalid).is_err(),
            "expected URL {invalid:?} to be rejected"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn record_once_serializes_concurrent_calls_deduplicates_and_rejects_url_conflicts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path_a = dir.path().join("nested/a.json");
    let path_b = dir.path().join("nested/b.json");
    let url_a = "https://api.launchpad.net/devel/bugs/1";
    let url_a_conflict = "https://api.launchpad.net/devel/bugs/2";
    let url_b = "https://api.launchpad.net/devel/launchpad";

    let calls_a = Arc::new(AtomicUsize::new(0));
    let active_a = Arc::new(AtomicUsize::new(0));
    let max_active_a = Arc::new(AtomicUsize::new(0));
    let calls_b = Arc::new(AtomicUsize::new(0));

    let pa1 = path_a.clone();
    let pa2 = path_a.clone();
    let pb = path_b.clone();
    let c1 = Arc::clone(&calls_a);
    let c2 = Arc::clone(&calls_a);
    let act1 = Arc::clone(&active_a);
    let act2 = Arc::clone(&active_a);
    let max1 = Arc::clone(&max_active_a);
    let max2 = Arc::clone(&max_active_a);
    let cb = Arc::clone(&calls_b);

    let (r1, r2, r3) = tokio::join!(
        tokio::spawn(async move {
            record_once_checked(&pa1, url_a, || async move {
                let now = act1.fetch_add(1, Ordering::SeqCst) + 1;
                max1.fetch_max(now, Ordering::SeqCst);
                tokio::task::yield_now().await;
                tokio::time::sleep(Duration::from_millis(25)).await;
                c1.fetch_add(1, Ordering::SeqCst);
                act1.fetch_sub(1, Ordering::SeqCst);
                json!({"id": 1, "note": "a"})
            })
            .await
        }),
        tokio::spawn(async move {
            record_once_checked(&pa2, url_a, || async move {
                let now = act2.fetch_add(1, Ordering::SeqCst) + 1;
                max2.fetch_max(now, Ordering::SeqCst);
                tokio::task::yield_now().await;
                c2.fetch_add(1, Ordering::SeqCst);
                act2.fetch_sub(1, Ordering::SeqCst);
                json!({"id": 2, "note": "duplicate"})
            })
            .await
        }),
        tokio::spawn(async move {
            record_once_checked(&pb, url_b, || async move {
                tokio::task::yield_now().await;
                cb.fetch_add(1, Ordering::SeqCst);
                json!({"id": 3, "note": "b"})
            })
            .await
        }),
    );

    r1.unwrap().unwrap();
    r2.unwrap().unwrap();
    r3.unwrap().unwrap();

    assert_eq!(calls_a.load(Ordering::SeqCst), 1);
    assert_eq!(max_active_a.load(Ordering::SeqCst), 1);
    assert_eq!(calls_b.load(Ordering::SeqCst), 1);

    let conflict = record_once_checked(&path_a, url_a_conflict, || async {
        panic!("conflicting URL must fail before fetching")
    })
    .await
    .expect_err("different source URL for same fixture path must fail");
    assert!(conflict.contains(url_a), "{conflict}");
    assert!(conflict.contains(url_a_conflict), "{conflict}");

    let text_a = std::fs::read_to_string(&path_a).expect("read a");
    assert!(text_a.ends_with('\n'));
    assert!(text_a.contains("\n  \"id\": 1,"));
    assert_eq!(
        serde_json::from_str::<Value>(&text_a).unwrap(),
        json!({"id": 1, "note": "a"})
    );
    assert_eq!(
        serde_json::from_str::<Value>(&std::fs::read_to_string(&path_b).unwrap()).unwrap(),
        json!({"id": 3, "note": "b"})
    );
}

#[cfg(unix)]
#[test]
fn record_writes_fixtures_with_0644_permissions() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("perms.json");
    record(&path, &json!({"ok": true}));

    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o644, "expected mode 0644, got {mode:o}");
}

#[test]
fn register_declared_source_allows_same_url_and_rejects_conflict() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("shared.json");
    let first = "https://api.launchpad.net/devel/bugs/1";
    let second = "https://api.launchpad.net/devel/bugs/2";

    register_declared_source(&path, first).expect("first declaration succeeds");
    register_declared_source(&path, first).expect("identical declaration succeeds");
    let err = register_declared_source(&path, second)
        .expect_err("conflicting declaration for same path must fail");
    assert!(err.contains(first), "{err}");
    assert!(err.contains(second), "{err}");
}

#[test]
fn fixture_from_raw_reports_path_and_error_for_invalid_json() {
    let path = std::path::Path::new("tests/fixtures/broken.json");
    let err = Fixture::from_raw(path, "{not json".to_owned())
        .err()
        .expect("invalid JSON must error");
    assert!(err.contains("tests/fixtures/broken.json"), "{err}");
    assert!(err.contains("not valid JSON"), "{err}");
}

#[tokio::test]
async fn recorder_client_does_not_follow_redirects_and_reports_body_excerpts() {
    let origin = MockServer::start_async().await;
    let other = MockServer::start_async().await;

    let other_never = mock_never(&other, GET, "/stolen").await;
    let redirect = origin
        .mock_async(|when, then| {
            when.method(GET).path("/redirect");
            then.status(302)
                .header("location", format!("{}/stolen", other.base_url()))
                .body("redirecting elsewhere");
        })
        .await;
    let bad_status = origin
        .mock_async(|when, then| {
            when.method(GET).path("/missing");
            then.status(404).body("No such object in Launchpad");
        })
        .await;
    let bad_json = origin
        .mock_async(|when, then| {
            when.method(GET).path("/html");
            then.status(200)
                .header("content-type", "text/html")
                .body("<html>maintenance</html>");
        })
        .await;

    let client = recorder_client();

    let redir_err = fetch_json(&client, &format!("{}/redirect", origin.base_url()))
        .await
        .expect_err("302 redirect must not be followed");
    assert!(redir_err.contains("302"), "{redir_err}");
    assert!(redir_err.contains("redirecting elsewhere"), "{redir_err}");

    let status_err = fetch_json(&client, &format!("{}/missing", origin.base_url()))
        .await
        .expect_err("404 must fail");
    assert!(status_err.contains("404"), "{status_err}");
    assert!(
        status_err.contains("No such object in Launchpad"),
        "{status_err}"
    );

    let json_err = fetch_json(&client, &format!("{}/html", origin.base_url()))
        .await
        .expect_err("HTML must fail JSON decode");
    assert!(json_err.contains("not return valid JSON"), "{json_err}");
    assert!(json_err.contains("<html>maintenance</html>"), "{json_err}");

    redirect.assert_async().await;
    bad_status.assert_async().await;
    bad_json.assert_async().await;
    assert_none(&[other_never]).await;
}

#[tokio::test]
async fn mock_never_fails_loudly_with_500_when_unexpectedly_hit() {
    let server = MockServer::start_async().await;
    let forbidden = mock_never(&server, GET, "/forbidden").await;
    let untouched = mock_never(&server, GET, "/untouched").await;

    let response = reqwest::get(format!("{}/forbidden", server.base_url()))
        .await
        .expect("request completes");
    assert_eq!(response.status().as_u16(), 500);
    assert_eq!(
        response.text().await.unwrap(),
        "unexpected request to mock_never"
    );

    forbidden.assert_calls_async(1).await;
    assert_none(&[untouched]).await;
}

#[tokio::test]
async fn mock_never_any_intercepts_every_http_method_with_500() {
    let server = MockServer::start_async().await;
    let catch_all = mock_never_any(&server).await;
    let client = reqwest::Client::new();

    for (method, path) in [
        (reqwest::Method::GET, "/a"),
        (reqwest::Method::POST, "/b"),
        (reqwest::Method::PATCH, "/c"),
        (reqwest::Method::DELETE, "/d"),
    ] {
        let resp = client
            .request(method, format!("{}{path}", server.base_url()))
            .send()
            .await
            .expect("request completes");
        assert_eq!(resp.status().as_u16(), 500);
        assert_eq!(
            resp.text().await.unwrap(),
            "unexpected request to mock_never_any"
        );
    }

    catch_all.assert_calls_async(4).await;
}

#[tokio::test]
#[should_panic(expected = "contains '?'")]
async fn mock_json_rejects_embedded_query_string_in_path() {
    let server = MockServer::start_async().await;
    let _ = mock_json(&server, GET, "/bugs?ws.op=searchTasks", &json!({})).await;
}

#[tokio::test]
#[should_panic(expected = "contains '?'")]
async fn mock_get_json_rejects_embedded_query_string_in_path() {
    let server = MockServer::start_async().await;
    let _ = mock_get_json(&server, "/bugs?ws.op=searchTasks", &json!({})).await;
}

#[tokio::test]
#[should_panic(expected = "contains '?'")]
async fn mock_created_rejects_embedded_query_string_in_path() {
    let server = MockServer::start_async().await;
    let _ = mock_created(&server, "/bugs?ws.op=createBug", "http://example/bugs/1").await;
}

#[tokio::test]
#[should_panic(expected = "contains '?'")]
async fn mock_never_rejects_embedded_query_string_in_path() {
    let server = MockServer::start_async().await;
    let _ = mock_never(&server, GET, "/bugs?ws.op=searchTasks").await;
}

#[tokio::test]
#[should_panic(expected = "contains '?'")]
async fn fixture_serve_rejects_embedded_query_string_in_path() {
    let server = MockServer::start_async().await;
    let fixture = Fixture::from_raw(std::path::Path::new("inline.json"), "{}".to_owned()).unwrap();
    let _ = fixture
        .serve(&server, "/bugs?ws.op=searchTasks", |when| when)
        .await;
}

#[tokio::test]
#[should_panic(expected = "contains '?'")]
async fn fixture_serve_rebased_rejects_embedded_query_string_in_path() {
    let server = MockServer::start_async().await;
    let fixture = Fixture::from_raw(std::path::Path::new("inline.json"), "{}".to_owned()).unwrap();
    let _ = fixture
        .serve_rebased(&server, "/bugs?ws.op=searchTasks", |when| when)
        .await;
}

#[tokio::test]
async fn serve_rebased_rewrites_links_for_local_mock_server() {
    let server = MockServer::start_async().await;
    let fixture = Fixture::from_raw(
        std::path::Path::new("inline.json"),
        json!({
            "self_link": "https://api.launchpad.net/devel/bugs/1",
            "web_link": "https://bugs.launchpad.net/bugs/1",
            "description": "Mentions https://api.launchpad.net/devel/bugs/1 in text",
            "next_collection_link": "https://api.launchpad.net/devel/bugs/1/bug_tasks?ws.start=1"
        })
        .to_string(),
    )
    .expect("valid inline fixture");
    let mock = fixture.serve_rebased(&server, "/bugs/1", |when| when).await;

    let client = lpcli::client::LaunchpadClient::anonymous().with_base_url(server.base_url());
    let response: Value = client.get("/bugs/1").await.expect("rebased GET succeeds");

    assert_eq!(response, fixture.json_rebased(&server.base_url()));
    assert_eq!(
        response["self_link"].as_str(),
        Some(format!("{}/bugs/1", server.base_url()).as_str())
    );
    assert_eq!(
        response["web_link"].as_str(),
        Some("https://bugs.launchpad.net/bugs/1")
    );
    assert_eq!(
        response["description"].as_str(),
        Some("Mentions https://api.launchpad.net/devel/bugs/1 in text")
    );
    mock.assert_async().await;
}

/// Scan Rust source code for `.path("...?")` literals (single-line or wrapped
/// across lines, ignoring `//` line comments) so no inline `httpmock` test can
/// silently embed a query string in `When::path`.
fn find_embedded_query_paths(source: &str) -> Vec<(usize, String)> {
    // Strip `//` comments while preserving line breaks so line numbers stay exact.
    let mut stripped = String::with_capacity(source.len());
    for line in source.lines() {
        let code = strip_line_comment(line);
        stripped.push_str(code);
        stripped.push('\n');
    }

    let mut findings = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = stripped[cursor..].find(".path(") {
        let call_start = cursor + rel;
        let line_no = stripped[..call_start]
            .bytes()
            .filter(|&b| b == b'\n')
            .count()
            + 1;
        let after_paren = call_start + ".path(".len();
        let rest = stripped[after_paren..].trim_start();
        if let Some(after_quote) = rest.strip_prefix('"')
            && let Some(literal) = take_string_literal(after_quote)
            && literal.contains('?')
        {
            findings.push((line_no, literal));
        }
        cursor = after_paren;
    }
    findings
}

fn strip_line_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_string = false;
    let mut escaped = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else if b == b'"' {
            in_string = true;
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

fn take_string_literal(after_opening_quote: &str) -> Option<String> {
    let mut out = String::new();
    let mut escaped = false;
    for ch in after_opening_quote.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

fn collect_rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("cannot read directory {}: {err}", dir.display()));
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_rust_files(&path, out);
        } else if path.extension() == Some(OsStr::new("rs")) {
            out.push(path);
        }
    }
}

#[test]
fn embedded_query_path_scanner_detects_single_and_multiline_calls_and_ignores_comments() {
    let sample = r#"
        // when.method(GET).path("/ignored?ws.op=comment");
        when.method(GET).path("/bugs").query_param("ws.op", "searchTasks");
        when.method(GET).path("/bugs?ws.op=singleLine");
        when.method(GET)
            .path(
                "/bugs/bugtrackers?ws.op=multiLine&name=debbugs"
            );
    "#;
    let hits = find_embedded_query_paths(sample);
    assert_eq!(
        hits,
        vec![
            (4, "/bugs?ws.op=singleLine".to_owned()),
            (
                6,
                "/bugs/bugtrackers?ws.op=multiLine&name=debbugs".to_owned()
            ),
        ]
    );
}

#[test]
fn no_rust_source_or_test_embeds_query_string_in_mock_path_call() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    collect_rust_files(&manifest_dir.join("src"), &mut files);
    collect_rust_files(&manifest_dir.join("tests"), &mut files);
    files.sort();
    assert!(!files.is_empty());

    let mut violations = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(manifest_dir)
            .unwrap_or(&file)
            .display()
            .to_string();
        // This self-test file intentionally includes sample strings with `.path("...?")`.
        if rel == "tests/support_selftest.rs" {
            continue;
        }
        let source = std::fs::read_to_string(&file)
            .unwrap_or_else(|err| panic!("cannot read {}: {err}", file.display()));
        for (line_no, literal) in find_embedded_query_paths(&source) {
            violations.push(format!("{rel}:{line_no}: .path({literal:?})"));
        }
    }

    assert!(
        violations.is_empty(),
        "found embedded '?' query strings in .path(...) calls (split with .query_param(...)):\n{}",
        violations.join("\n")
    );
}

fn collect_json_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("cannot read directory {}: {err}", dir.display()));
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_json_files(&path, out);
        } else if path.extension() == Some(OsStr::new("json")) {
            out.push(path);
        }
    }
}

#[test]
fn recorded_fixtures_are_valid_pretty_json_and_contain_no_credentials() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixtures_dir = manifest_dir.join("tests/fixtures");
    let mut files = Vec::new();
    collect_json_files(&fixtures_dir, &mut files);
    files.sort();
    assert!(
        !files.is_empty(),
        "expected recorded fixtures under tests/fixtures/"
    );

    for file in files {
        let raw = std::fs::read_to_string(&file)
            .unwrap_or_else(|err| panic!("cannot read {}: {err}", file.display()));
        assert!(
            raw.ends_with('\n'),
            "fixture {} should end with a trailing newline",
            file.display()
        );
        let parsed: Value = serde_json::from_str(&raw)
            .unwrap_or_else(|err| panic!("fixture {} is not valid JSON: {err}", file.display()));
        assert!(
            parsed.is_object(),
            "fixture {} should be a Launchpad JSON object",
            file.display()
        );
        let lower = raw.to_ascii_lowercase();
        for forbidden in [
            "oauth_token",
            "oauth_token_secret",
            "oauth_signature",
            "authorization:",
        ] {
            assert!(
                !lower.contains(forbidden),
                "fixture {} unexpectedly contains credential marker {forbidden:?}",
                file.display()
            );
        }
    }
}

#[test]
fn cargo_manifest_excludes_mockito_and_keeps_httpmock_default_features_off() {
    let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest_path).expect("read Cargo.toml");
    let manifest: toml::Value = toml::from_str(&text).expect("Cargo.toml is valid TOML");

    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(table) = manifest.get(section).and_then(toml::Value::as_table) {
            assert!(
                !table.contains_key("mockito"),
                "Cargo.toml [{section}] must not re-introduce mockito"
            );
        }
    }

    let httpmock = manifest
        .get("dev-dependencies")
        .and_then(|d| d.get("httpmock"))
        .and_then(toml::Value::as_table)
        .expect("httpmock dev-dependency must be configured as a table");
    assert_eq!(
        httpmock
            .get("default-features")
            .and_then(toml::Value::as_bool),
        Some(false),
        "httpmock must keep default-features = false (avoiding serde_yaml/unsafe-libyaml)"
    );
    let features: Vec<&str> = httpmock
        .get("features")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_str)
        .collect();
    assert!(
        !features.contains(&"record") && !features.contains(&"standalone"),
        "httpmock must not enable 'record' or 'standalone' (RUSTSEC-2024-0449): {features:?}"
    );
}
