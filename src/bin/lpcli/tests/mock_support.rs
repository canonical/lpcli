//! Shared `httpmock` helpers for the `lpcli` binary unit and snapshot tests.
//!
//! Centralizes URL rebasing/stabilization, path `?query` guards, common query
//! combinators (`no_query`, `op`), zero-call and foreign-origin guards, and
//! range call-count assertions across `tests.rs` and `tests/phase*.rs`.

use httpmock::{
    Method::{self, GET},
    Mock, MockServer, When,
};
use serde_json::Value;

pub(super) const LP: &str = "https://api.launchpad.net/devel";

/// Fail loudly if a mock path embeds a `?query` string.
///
/// `httpmock`'s `When::path` matches only the URL path, so passing `?query`
/// silently never matches and turns into an `httpmock` 404.
pub(super) fn assert_path_without_query(path: &str) {
    assert!(
        !path.contains('?'),
        "mock path {path:?} contains '?'; split query parameters with .query_param(...)"
    );
}

/// Match only requests that carry no query parameters.
pub(super) fn no_query(when: When) -> When {
    when.query_param_count(".*", ".*", 0)
}

/// Match requests carrying `ws.op=<name>`.
pub(super) fn op(name: &str) -> impl FnOnce(When) -> When + '_ {
    move |when| when.query_param("ws.op", name)
}

/// Replace the production API root in every JSON string value so links in
/// mocked bodies point at the local mock server and pagination links can be
/// followed.
pub(super) fn rebase(value: Value, base: &str) -> Value {
    match value {
        Value::String(text) => Value::String(text.replace(LP, base)),
        Value::Array(values) => values.into_iter().map(|v| rebase(v, base)).collect(),
        Value::Object(map) => map
            .into_iter()
            .map(|(key, value)| (key, rebase(value, base)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        other => other,
    }
}

/// Replace the mock-server URL with the production API root across both string
/// values and object keys so snapshots do not depend on the ephemeral server
/// port.
pub(super) fn stable(value: &Value, base: &str) -> Value {
    match value {
        Value::String(text) => Value::String(text.replace(base, LP)),
        Value::Array(values) => values.iter().map(|v| stable(v, base)).collect(),
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| (key.replace(base, LP), stable(value, base)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        other => other.clone(),
    }
}

/// Serve `body` for `GET path` (any query) with HTTP 200 and `application/json`.
pub(super) async fn mock_get_json<'a>(
    server: &'a MockServer,
    path: &str,
    body: &Value,
) -> Mock<'a> {
    mock_get_json_when(server, path, |when| when, body).await
}

/// Serve `body` for `GET path` with extra `When` matchers, HTTP 200, and
/// `application/json`.
pub(super) async fn mock_get_json_when<'a>(
    server: &'a MockServer,
    path: &str,
    when_fn: impl FnOnce(When) -> When,
    body: &Value,
) -> Mock<'a> {
    assert_path_without_query(path);
    server
        .mock_async(|when, then| {
            when_fn(when.method(GET).path(path));
            then.status(200)
                .header("content-type", "application/json")
                .body(body.to_string());
        })
        .await
}

/// Serve `body` for an unsigned `GET path` (requiring `authorization` header
/// to be absent) with extra `When` matchers, HTTP 200, and `application/json`.
pub(super) async fn mock_unsigned_get_json<'a>(
    server: &'a MockServer,
    path: &str,
    when_fn: impl FnOnce(When) -> When,
    body: &Value,
) -> Mock<'a> {
    mock_get_json_when(
        server,
        path,
        |when| when_fn(when.header_missing("authorization")),
        body,
    )
    .await
}

/// Register a mock for `method path` (any query) intended to receive zero calls.
pub(super) async fn mock_never<'a>(server: &'a MockServer, method: Method, path: &str) -> Mock<'a> {
    mock_never_when(server, method, path, |when| when).await
}

/// Register a mock for `method path` with extra `When` matchers intended to
/// receive zero calls.
pub(super) async fn mock_never_when<'a>(
    server: &'a MockServer,
    method: Method,
    path: &str,
    when_fn: impl FnOnce(When) -> When,
) -> Mock<'a> {
    assert_path_without_query(path);
    server
        .mock_async(|when, then| {
            when_fn(when.method(method).path(path));
            then.status(500)
                .header("content-type", "text/plain")
                .body("unexpected request");
        })
        .await
}

/// Register a catch-all mock on a foreign-origin server intended to receive
/// zero requests of any HTTP method.
#[cfg(feature = "authentication")]
pub(super) async fn mock_never_foreign<'a>(server: &'a MockServer) -> Mock<'a> {
    server
        .mock_async(|when, then| {
            when.any_request();
            then.status(500)
                .header("content-type", "text/plain")
                .body("unexpected request to foreign server");
        })
        .await
}

/// Assert that `mock` received at least `min` calls.
pub(super) async fn assert_calls_at_least(mock: &Mock<'_>, min: usize) {
    let calls = mock.calls_async().await;
    assert!(calls >= min, "expected at least {min} call(s), got {calls}");
}

/// Assert that `mock` received at most `max` calls.
pub(super) async fn assert_calls_at_most(mock: &Mock<'_>, max: usize) {
    let calls = mock.calls_async().await;
    assert!(calls <= max, "expected at most {max} call(s), got {calls}");
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[tokio::test]
    #[should_panic(expected = "contains '?'")]
    async fn mock_get_json_rejects_embedded_query_string_in_path() {
        let server = MockServer::start_async().await;
        let _ = mock_get_json(&server, "/bugs?ws.op=searchTasks", &json!({})).await;
    }

    #[tokio::test]
    #[should_panic(expected = "contains '?'")]
    async fn mock_never_rejects_embedded_query_string_in_path() {
        let server = MockServer::start_async().await;
        let _ = mock_never(&server, GET, "/bugs?ws.op=searchTasks").await;
    }

    #[tokio::test]
    #[should_panic(expected = "contains '?'")]
    async fn mock_never_when_rejects_embedded_query_string_in_path() {
        let server = MockServer::start_async().await;
        let _ = mock_never_when(&server, GET, "/bugs?ws.op=searchTasks", |w| w).await;
    }

    #[tokio::test]
    async fn mock_never_and_mock_never_when_return_500() {
        let server = MockServer::start_async().await;
        let specific = mock_never(&server, GET, "/forbidden").await;
        let scoped = mock_never_when(&server, GET, "/scoped", op("getPublishedBinaries")).await;
        let client = reqwest::Client::new();

        let resp = client
            .get(format!("{}/forbidden", server.base_url()))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 500);
        assert_eq!(resp.text().await.unwrap(), "unexpected request");
        specific.assert_calls_async(1).await;

        let resp = client
            .get(format!(
                "{}/scoped?ws.op=getPublishedBinaries",
                server.base_url()
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 500);
        assert_eq!(resp.text().await.unwrap(), "unexpected request");
        scoped.assert_calls_async(1).await;

        assert_calls_at_least(&scoped, 1).await;
        assert_calls_at_most(&scoped, 1).await;
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn mock_never_foreign_intercepts_all_methods_with_500() {
        let foreign = MockServer::start_async().await;
        let catch_all = mock_never_foreign(&foreign).await;
        let client = reqwest::Client::new();

        for (method, path) in [
            (reqwest::Method::GET, "/a"),
            (reqwest::Method::POST, "/b"),
            (reqwest::Method::PATCH, "/c"),
            (reqwest::Method::DELETE, "/d"),
        ] {
            let r = client
                .request(method, format!("{}{path}", foreign.base_url()))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status().as_u16(), 500);
            assert_eq!(
                r.text().await.unwrap(),
                "unexpected request to foreign server"
            );
        }
        assert_calls_at_least(&catch_all, 4).await;
        assert_calls_at_most(&catch_all, 4).await;
    }
}
