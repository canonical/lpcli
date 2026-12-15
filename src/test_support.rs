//! Shared `httpmock` helpers for library inline `#[cfg(test)]` modules.
//!
//! Mirrors the core safety guards in `tests/support/mod.rs` (path `?query`
//! enforcement and loud HTTP 500 zero-call / foreign-origin guards) for unit
//! tests inside `src/`.

use httpmock::{
    Method::{self, GET},
    Mock, MockServer,
};

/// Fail loudly if a mock path embeds a `?query` string.
///
/// `httpmock`'s `When::path` matches only the URL path, so passing `?query`
/// silently never matches and turns into an `httpmock` 404.
pub(crate) fn assert_path_without_query(path: &str) {
    assert!(
        !path.contains('?'),
        "mock path {path:?} contains '?'; split query parameters with .query_param(...)"
    );
}

/// Register a mock for `method path` (any query) intended to receive zero calls.
///
/// Responds with HTTP 500 so unexpected hits fail loudly. Callers must still
/// assert `mock.assert_calls_async(0).await`.
#[allow(dead_code)]
pub(crate) async fn mock_never<'a>(server: &'a MockServer, method: Method, path: &str) -> Mock<'a> {
    assert_path_without_query(path);
    server
        .mock_async(|when, then| {
            when.method(method).path(path);
            then.status(500)
                .header("content-type", "text/plain")
                .body("unexpected request");
        })
        .await
}

/// Register a catch-all mock matching any HTTP method, path, and query on
/// `server` intended to receive zero calls.
pub(crate) async fn mock_never_any<'a>(server: &'a MockServer) -> Mock<'a> {
    server
        .mock_async(|when, then| {
            when.any_request();
            then.status(500)
                .header("content-type", "text/plain")
                .body("unexpected request");
        })
        .await
}

/// Register a catch-all mock on a foreign-origin server intended to receive
/// zero requests of any HTTP method.
pub(crate) async fn mock_never_foreign<'a>(server: &'a MockServer) -> Mock<'a> {
    server
        .mock_async(|when, then| {
            when.any_request();
            then.status(500)
                .header("content-type", "text/plain")
                .body("unexpected request to foreign server");
        })
        .await
}

/// Serve `body` for `GET path` (any query) with HTTP 200 and `application/json`,
/// asserting that `path` does not embed a `?query` string.
#[allow(dead_code)]
pub(crate) async fn mock_get_json<'a>(server: &'a MockServer, path: &str, body: &str) -> Mock<'a> {
    assert_path_without_query(path);
    server
        .mock_async(|when, then| {
            when.method(GET).path(path);
            then.status(200)
                .header("content-type", "application/json")
                .body(body);
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[should_panic(expected = "contains '?'")]
    async fn mock_never_rejects_embedded_query_string_in_path() {
        let server = MockServer::start_async().await;
        let _ = mock_never(&server, GET, "/bugs?ws.op=searchTasks").await;
    }

    #[tokio::test]
    #[should_panic(expected = "contains '?'")]
    async fn mock_get_json_rejects_embedded_query_string_in_path() {
        let server = MockServer::start_async().await;
        let _ = mock_get_json(&server, "/bugs?ws.op=searchTasks", "{}").await;
    }

    #[tokio::test]
    async fn mock_never_returns_500_when_hit() {
        let server = MockServer::start_async().await;
        let forbidden = mock_never(&server, GET, "/forbidden").await;
        let untouched = mock_never(&server, GET, "/untouched").await;

        let resp = reqwest::get(format!("{}/forbidden", server.base_url()))
            .await
            .expect("request completes");
        assert_eq!(resp.status().as_u16(), 500);
        assert_eq!(resp.text().await.unwrap(), "unexpected request");

        forbidden.assert_calls_async(1).await;
        untouched.assert_calls_async(0).await;
    }

    #[tokio::test]
    async fn mock_never_any_and_foreign_intercept_all_methods_with_500() {
        let api = MockServer::start_async().await;
        let foreign = MockServer::start_async().await;
        let api_guard = mock_never_any(&api).await;
        let foreign_guard = mock_never_foreign(&foreign).await;
        let client = reqwest::Client::new();

        for (method, path) in [
            (reqwest::Method::GET, "/a"),
            (reqwest::Method::POST, "/b"),
            (reqwest::Method::PATCH, "/c"),
            (reqwest::Method::DELETE, "/d"),
        ] {
            let r1 = client
                .request(method.clone(), format!("{}{path}", api.base_url()))
                .send()
                .await
                .unwrap();
            assert_eq!(r1.status().as_u16(), 500);
            assert_eq!(r1.text().await.unwrap(), "unexpected request");

            let r2 = client
                .request(method, format!("{}{path}", foreign.base_url()))
                .send()
                .await
                .unwrap();
            assert_eq!(r2.status().as_u16(), 500);
            assert_eq!(
                r2.text().await.unwrap(),
                "unexpected request to foreign server"
            );
        }

        api_guard.assert_calls_async(4).await;
        foreign_guard.assert_calls_async(4).await;
    }
}
