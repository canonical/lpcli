//! Integration tests for retry/back-off logic and non-2xx error classification.
//!
//! These tests exercise `LaunchpadClient` end-to-end against a local mock
//! server (`httpmock`) and do **not** contact the real Launchpad API.
//!
//! Coverage:
//! * 429 → rate-limit (max_retries=0)
//! * 429 retried N times, then exhausted → `LpError::RateLimit`
//! * 429 Retry-After header value surfaced in the error
//! * 5xx retried N times, then exhausted → `LpError::Api`
//! * 401 / 403 / 404 / 400 returned immediately, never retried
//! * 200 with JSON body never triggers a retry

#[cfg(feature = "authentication")]
use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use httpmock::Method::GET;
#[cfg(feature = "authentication")]
use httpmock::Method::POST;
use httpmock::MockServer;
use lpcli::{client::LaunchpadClient, error::LpError};

// ---------------------------------------------------------------------------
// Rate-limit (429) tests
// ---------------------------------------------------------------------------

/// With `max_retries=0` (the default) a single 429 response is immediately
/// surfaced as `LpError::RateLimit` without any retry attempt.
#[tokio::test]
async fn rate_limit_no_retry_returns_rate_limit_error() {
    let server = MockServer::start_async().await;

    let mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/bugs/1");
            then.status(429);
        })
        .await;

    let client = LaunchpadClient::anonymous().with_base_url(server.base_url());
    let err = client
        .get::<serde_json::Value>("/bugs/1")
        .await
        .expect_err("429 must be an error");

    assert!(
        matches!(err, LpError::RateLimit { .. }),
        "expected RateLimit, got: {err}"
    );

    mock.assert_calls_async(1).await;
}

/// With `max_retries=2` on an endpoint that always returns 429 the client
/// should make exactly 3 calls (1 initial + 2 retries) before giving up.
#[tokio::test]
async fn rate_limit_retried_exhausted() {
    let server = MockServer::start_async().await;

    let mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/bugs/1");
            then.status(429);
        })
        .await;

    let client = LaunchpadClient::anonymous()
        .with_base_url(server.base_url())
        .with_max_retries(2)
        .with_retry_delay_ms(1); // keep the test fast

    let err = client
        .get::<serde_json::Value>("/bugs/1")
        .await
        .expect_err("exhausted 429s must be an error");

    assert!(
        matches!(err, LpError::RateLimit { .. }),
        "expected RateLimit, got: {err}"
    );

    mock.assert_calls_async(3).await; // initial + 2 retries
}

/// The `Retry-After` header value from the **final** 429 response (after all
/// retries are exhausted) is surfaced in the `retry_after_secs` field.
#[tokio::test]
async fn rate_limit_retry_after_header_is_captured() {
    let server = MockServer::start_async().await;

    let mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/bugs/1");
            then.status(429).header("Retry-After", "12");
        })
        .await;

    let client = LaunchpadClient::anonymous()
        .with_base_url(server.base_url())
        .with_max_retries(1)
        .with_retry_delay_ms(1);

    let err = client
        .get::<serde_json::Value>("/bugs/1")
        .await
        .expect_err("exhausted 429s must be an error");

    match err {
        LpError::RateLimit {
            retry_after_secs: Some(secs),
        } => {
            assert_eq!(secs, 12, "Retry-After header value must be surfaced");
        }
        other => panic!("expected RateLimit with retry_after_secs=Some(12), got: {other}"),
    }

    mock.assert_calls_async(2).await; // initial + 1 retry
}

// ---------------------------------------------------------------------------
// Issue #56: Retry-After dates and consistent metadata across response handlers
// ---------------------------------------------------------------------------

const RETRY_AFTER_CASES: &[(&str, &str)] = &[
    ("GET", "/get-json"),
    ("GET", "/pub/changelog"),
    ("GET", "/pub/file.tar.gz"),
    #[cfg(feature = "authentication")]
    ("POST", "/json"),
    #[cfg(feature = "authentication")]
    ("POST", "/empty"),
    #[cfg(feature = "authentication")]
    ("POST", "/location"),
];

// Each branch reaches a different response handler through a public method.
async fn retry_after_request(
    client: &LaunchpadClient,
    base_url: &str,
    path: &str,
) -> lpcli::error::Result<()> {
    match path {
        "/get-json" => client.get::<serde_json::Value>(path).await.map(|_| ()),
        "/pub/changelog" => client
            .get_public_text_url(&format!("{base_url}{path}"))
            .await
            .map(|_| ()),
        "/pub/file.tar.gz" => {
            let dir = tempfile::tempdir().expect("tempdir");
            let dest = dir.path().join("file.tar.gz");
            client
                .download_public_to_file_with_progress(
                    &format!("{base_url}{path}"),
                    &dest,
                    |_, _| {},
                )
                .await
                .map(|_| ())
        }
        #[cfg(feature = "authentication")]
        "/json" => {
            let params: HashMap<&str, &str> = HashMap::new();
            client
                .post::<serde_json::Value>(path, &params)
                .await
                .map(|_| ())
        }
        #[cfg(feature = "authentication")]
        "/empty" => {
            let params: HashMap<&str, &str> = HashMap::new();
            client.post_ok(path, &params).await
        }
        #[cfg(feature = "authentication")]
        "/location" => {
            let params: HashMap<&str, &str> = HashMap::new();
            client
                .post_created_location(path, &params)
                .await
                .map(|_| ())
        }
        _ => unreachable!("unknown response path"),
    }
}

fn rate_limit_seconds(err: LpError) -> Option<u64> {
    match err {
        LpError::RateLimit { retry_after_secs } => retry_after_secs,
        other => panic!("expected RateLimit, got: {other}"),
    }
}

fn ceil_seconds(duration: Duration) -> u64 {
    duration.as_secs() + u64::from(duration.subsec_nanos() != 0)
}

#[tokio::test]
async fn retry_after_future_dates_surface_bounded_metadata_in_all_handlers() {
    let server = MockServer::start_async().await;
    let header = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(120));
    // Round-trip the header because HTTP dates have only whole-second precision.
    let target = httpdate::parse_http_date(&header).expect("valid generated HTTP date");
    let date = jiff::Timestamp::try_from(target).expect("HTTP date is representable");
    let headers = [
        header,
        date.strftime("%A, %d-%b-%y %H:%M:%S GMT").to_string(),
        date.strftime("%a %b %e %H:%M:%S %Y").to_string(),
    ];
    let base = server.base_url();
    let client = LaunchpadClient::anonymous()
        .with_base_url(&base)
        .with_max_retries(0);

    for header in headers {
        for &(method, path) in RETRY_AFTER_CASES {
            let mock = server
                .mock_async(|when, then| {
                    when.method(method).path(path);
                    then.status(429).header("Retry-After", &header);
                })
                .await;
            let before = SystemTime::now();
            let err = retry_after_request(&client, &base, path)
                .await
                .expect_err("429");
            let after = SystemTime::now();
            let seconds = rate_limit_seconds(err).expect("future date must supply metadata");
            let lower = ceil_seconds(target.duration_since(after).unwrap_or_default());
            let upper = ceil_seconds(target.duration_since(before).unwrap_or_default());
            assert!(
                (lower..=upper).contains(&seconds),
                "{path}, {header}: {seconds} not in {lower}..={upper}"
            );
            mock.assert_calls_async(1).await;
            mock.delete_async().await;
        }
    }
}

#[tokio::test]
async fn retry_after_invalid_missing_integer_and_expired_metadata_in_all_handlers() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let client = LaunchpadClient::anonymous()
        .with_base_url(&base)
        .with_max_retries(0);
    let expired = httpdate::fmt_http_date(SystemTime::UNIX_EPOCH);
    let cases = [
        (None, None),
        (Some("not-a-date"), None),
        (Some(""), None),
        (Some("+12"), None),
        (Some("-1"), None),
        (Some("1.5"), None),
        (Some("18446744073709551616"), None),
        // Non-ASCII header bytes ("１２") are covered by the raw TCP test below
        // because http 1.6+ rejects non-ASCII characters in HeaderValue.
        (Some("0"), Some(0)),
        (Some("00012"), Some(12)),
        (Some(expired.as_str()), Some(0)),
    ];

    for (header, expected) in cases {
        for &(method, path) in RETRY_AFTER_CASES {
            let mock = server
                .mock_async(|when, then| {
                    when.method(method).path(path);
                    let then = then.status(429);
                    if let Some(header) = header {
                        then.header("Retry-After", header);
                    }
                })
                .await;
            let err = retry_after_request(&client, &base, path)
                .await
                .expect_err("429");
            assert_eq!(rate_limit_seconds(err), expected, "{path}, {header:?}");
            mock.assert_calls_async(1).await;
            mock.delete_async().await;
        }
    }
}

#[tokio::test]
async fn retry_after_non_ascii_header_bytes_produce_none_metadata_in_all_handlers() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let expected_requests = RETRY_AFTER_CASES.len();
    let server = tokio::spawn(async move {
        for _ in 0..expected_requests {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let mut read = 0;
            while read < buf.len() {
                let n = stream.read(&mut buf[read..]).await.unwrap();
                if n == 0 {
                    break;
                }
                read += n;
                if buf[..read].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            stream
                .write_all(
                    b"HTTP/1.1 429 Too Many Requests\r\n\
                      Retry-After: \xef\xbc\x91\xef\xbc\x92\r\n\
                      Content-Length: 0\r\n\
                      Connection: close\r\n\r\n",
                )
                .await
                .unwrap();
            stream.flush().await.unwrap();
            let _ = stream.shutdown().await;
        }
    });

    let base_url = format!("http://{addr}");
    let client = LaunchpadClient::anonymous()
        .with_base_url(&base_url)
        .with_max_retries(0);
    for &(_method, path) in RETRY_AFTER_CASES {
        let err = retry_after_request(&client, &base_url, path)
            .await
            .expect_err("429");
        assert_eq!(rate_limit_seconds(err), None, "{path}");
    }
    server.await.unwrap();
}

#[tokio::test]
async fn retry_after_expired_date_retries_then_succeeds_without_fallback() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let expired = httpdate::fmt_http_date(SystemTime::UNIX_EPOCH);
    let client = LaunchpadClient::anonymous()
        .with_base_url(&base)
        .with_max_retries(1)
        .with_retry_delay_ms(60_000);

    for &(method, path) in RETRY_AFTER_CASES {
        let limited = server
            .mock_async(|when, then| {
                when.method(method).path(path);
                then.status(429)
                    .header("Retry-After", &expired)
                    .up_to_n_times(1);
            })
            .await;
        let status: u16 = if method == "GET" { 200 } else { 201 };
        let body = match path {
            "/get-json" | "/json" => "{}",
            "/pub/changelog" | "/pub/file.tar.gz" => "ok",
            _ => "",
        };
        let location = format!("{base}/created");
        let success = server
            .mock_async(|when, then| {
                when.method(method).path(path);
                then.status(status)
                    .header("content-type", "application/json")
                    .header("Location", &location)
                    .body(body)
                    .up_to_n_times(1);
            })
            .await;
        // A fallback would wait 60 seconds; bound failure without elapsed-time assertions.
        tokio::time::timeout(
            Duration::from_secs(10),
            retry_after_request(&client, &base, path),
        )
        .await
        .expect("expired date must bypass the fallback delay")
        .expect("retry must reach the successful response");
        limited.assert_calls_async(1).await;
        success.assert_calls_async(1).await;
        limited.delete_async().await;
        success.delete_async().await;
    }
}

#[tokio::test]
async fn retry_after_expired_date_exhausts_exact_retry_count_in_all_handlers() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let expired = httpdate::fmt_http_date(SystemTime::UNIX_EPOCH);

    for max_retries in [0, 2] {
        let client = LaunchpadClient::anonymous()
            .with_base_url(&base)
            .with_max_retries(max_retries)
            .with_retry_delay_ms(1);
        for &(method, path) in RETRY_AFTER_CASES {
            let mock = server
                .mock_async(|when, then| {
                    when.method(method).path(path);
                    then.status(429).header("Retry-After", &expired);
                })
                .await;
            let err = retry_after_request(&client, &base, path)
                .await
                .expect_err("exhausted 429s");
            assert_eq!(rate_limit_seconds(err), Some(0), "{path}, {max_retries}");
            mock.assert_calls_async(1 + max_retries as usize).await;
            mock.delete_async().await;
        }
    }
}

// ---------------------------------------------------------------------------
// 5xx server-error retry tests
// ---------------------------------------------------------------------------

/// A 500 Internal Server Error is retried up to `max_retries` times and then
/// returned as `LpError::Api { status: 500 }`.
#[tokio::test]
async fn server_error_5xx_is_retried_and_returns_api_error() {
    let server = MockServer::start_async().await;

    let mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/projects/ubuntu");
            then.status(500).body("internal server error");
        })
        .await;

    let client = LaunchpadClient::anonymous()
        .with_base_url(server.base_url())
        .with_max_retries(2)
        .with_retry_delay_ms(1);

    let err = client
        .get::<serde_json::Value>("/projects/ubuntu")
        .await
        .expect_err("5xx must be an error");

    match err {
        LpError::Api { status, .. } => {
            assert_eq!(status, 500, "status code must be preserved");
        }
        other => panic!("expected Api error, got: {other}"),
    }

    mock.assert_calls_async(3).await; // initial + 2 retries
}

/// A 503 Service Unavailable is treated the same as other 5xx errors.
#[tokio::test]
async fn server_error_503_is_retried() {
    let server = MockServer::start_async().await;

    let mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/bugs/2");
            then.status(503);
        })
        .await;

    let client = LaunchpadClient::anonymous()
        .with_base_url(server.base_url())
        .with_max_retries(1)
        .with_retry_delay_ms(1);

    let err = client
        .get::<serde_json::Value>("/bugs/2")
        .await
        .expect_err("503 must be an error");

    assert!(
        matches!(err, LpError::Api { status: 503, .. }),
        "expected Api(503), got: {err}"
    );

    mock.assert_calls_async(2).await; // initial + 1 retry
}

// ---------------------------------------------------------------------------
// Non-retryable status codes
// ---------------------------------------------------------------------------

/// 401 Unauthorized is returned immediately as `LpError::Api` without any
/// retry.  Making one call is enough to surface auth failures quickly.
#[tokio::test]
async fn unauthorized_401_is_not_retried() {
    let server = MockServer::start_async().await;

    let mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/bugs/3");
            then.status(401).body("Unauthorized");
        })
        .await;

    let client = LaunchpadClient::anonymous()
        .with_base_url(server.base_url())
        .with_max_retries(3)
        .with_retry_delay_ms(1);

    let err = client
        .get::<serde_json::Value>("/bugs/3")
        .await
        .expect_err("401 must be an error");

    assert!(
        matches!(err, LpError::Api { status: 401, .. }),
        "expected Api(401), got: {err}"
    );

    mock.assert_calls_async(1).await;
}

/// 403 Forbidden is returned immediately without retry.
#[tokio::test]
async fn forbidden_403_is_not_retried() {
    let server = MockServer::start_async().await;

    let mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/bugs/4");
            then.status(403).body("Forbidden");
        })
        .await;

    let client = LaunchpadClient::anonymous()
        .with_base_url(server.base_url())
        .with_max_retries(3)
        .with_retry_delay_ms(1);

    let err = client
        .get::<serde_json::Value>("/bugs/4")
        .await
        .expect_err("403 must be an error");

    assert!(
        matches!(err, LpError::Api { status: 403, .. }),
        "expected Api(403), got: {err}"
    );

    mock.assert_calls_async(1).await;
}

/// 404 Not Found is returned as `LpError::NotFound` without retry.
#[tokio::test]
async fn not_found_404_is_not_retried() {
    let server = MockServer::start_async().await;

    let mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/bugs/9999");
            then.status(404);
        })
        .await;

    let client = LaunchpadClient::anonymous()
        .with_base_url(server.base_url())
        .with_max_retries(3)
        .with_retry_delay_ms(1);

    let err = client
        .get::<serde_json::Value>("/bugs/9999")
        .await
        .expect_err("404 must be an error");

    assert!(
        matches!(err, LpError::NotFound(..)),
        "expected NotFound, got: {err}"
    );

    mock.assert_calls_async(1).await;
}

/// 400 Bad Request is returned as `LpError::Api` without retry.
#[tokio::test]
async fn bad_request_400_is_not_retried() {
    let server = MockServer::start_async().await;

    let get_mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/bugs");
            then.status(400).body("invalid query parameter");
        })
        .await;

    let client = LaunchpadClient::anonymous()
        .with_base_url(server.base_url())
        .with_max_retries(3)
        .with_retry_delay_ms(1);

    let get_err = client
        .get::<serde_json::Value>("/bugs")
        .await
        .expect_err("400 must be an error");
    match get_err {
        LpError::Api {
            status,
            ref message,
        } => {
            assert_eq!(status, 400);
            assert!(message.contains("query") || message.contains("400") || !message.is_empty());
        }
        other => panic!("expected Api(400), got: {other}"),
    }
    get_mock.assert_calls_async(1).await;

    #[cfg(feature = "authentication")]
    {
        let post_mock = server
            .mock_async(|when, then| {
                when.method(POST).path("/bugs");
                then.status(400).body("missing required field 'title'");
            })
            .await;

        let params = HashMap::from([
            ("ws.op", "createBug"),
            ("target", "https://api.launchpad.net/devel/launchpad"),
        ]);
        let post_err = client
            .post::<serde_json::Value>("/bugs", &params)
            .await
            .expect_err("400 must be an error");
        match post_err {
            LpError::Api {
                status,
                ref message,
            } => {
                assert_eq!(status, 400);
                assert!(
                    message.contains("field") || message.contains("400") || !message.is_empty()
                );
            }
            other => panic!("expected Api(400), got: {other}"),
        }
        post_mock.assert_calls_async(1).await;
    }
}

// ---------------------------------------------------------------------------
// Successful response never triggers a retry
// ---------------------------------------------------------------------------

/// A 200 OK response is accepted immediately; the mock must be called exactly
/// once even when `max_retries` is set.
#[tokio::test]
async fn success_200_is_not_retried() {
    let server = MockServer::start_async().await;

    let mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/bugs/10");
            then.status(200)
                .header("content-type", "application/json")
                .body(
                    r#"{
                "id": 10,
                "title": "Sample bug",
                "description": "desc",
                "tags": [],
                "date_created": null,
                "date_last_updated": null,
                "self_link": "https://api.launchpad.net/devel/bugs/10",
                "web_link": "https://bugs.launchpad.net/bugs/10",
                "owner_link": null,
                "users_affected_count": 0
            }"#,
                );
        })
        .await;

    let client = LaunchpadClient::anonymous()
        .with_base_url(server.base_url())
        .with_max_retries(3)
        .with_retry_delay_ms(1);

    let bug: lpcli::bugs::Bug = client.get("/bugs/10").await.expect("200 OK must succeed");

    assert_eq!(bug.id, 10);

    mock.assert_calls_async(1).await;
}

// ---------------------------------------------------------------------------
// POST helpers propagate status codes correctly
// ---------------------------------------------------------------------------

/// A POST that returns 422 Unprocessable Entity is not retried and surfaces as
/// `LpError::Api`.
#[cfg(feature = "authentication")]
#[tokio::test]
async fn post_non_retryable_422_returns_api_error() {
    let server = MockServer::start_async().await;

    let mock = server
        .mock_async(|when, then| {
            when.method(POST).path("/bugs");
            then.status(422).body("Unprocessable Entity");
        })
        .await;

    let client = LaunchpadClient::anonymous()
        .with_base_url(server.base_url())
        .with_max_retries(2)
        .with_retry_delay_ms(1);

    let params = HashMap::from([("ws.op", "createBug"), ("title", "t"), ("target", "p")]);
    let err = client
        .post::<serde_json::Value>("/bugs", &params)
        .await
        .expect_err("422 must be an error");

    assert!(
        matches!(err, LpError::Api { status: 422, .. }),
        "expected Api(422), got: {err}"
    );

    mock.assert_calls_async(1).await;
}

/// A POST that returns 500 is retried and eventually surfaces as
/// `LpError::Api { status: 500 }`.
#[cfg(feature = "authentication")]
#[tokio::test]
async fn post_5xx_is_retried() {
    let server = MockServer::start_async().await;

    let mock = server
        .mock_async(|when, then| {
            when.method(POST).path("/bugs");
            then.status(500).body("server error");
        })
        .await;

    let client = LaunchpadClient::anonymous()
        .with_base_url(server.base_url())
        .with_max_retries(1)
        .with_retry_delay_ms(1);

    let params = HashMap::from([("ws.op", "createBug"), ("title", "t"), ("target", "p")]);
    let err = client
        .post::<serde_json::Value>("/bugs", &params)
        .await
        .expect_err("500 POST must be an error");

    assert!(
        matches!(err, LpError::Api { status: 500, .. }),
        "expected Api(500), got: {err}"
    );

    mock.assert_calls_async(2).await; // initial + 1 retry
}

// ---------------------------------------------------------------------------
// Issue #55: Bounded Retry-After fail-fast behaviour
// ---------------------------------------------------------------------------

#[tokio::test]
async fn retry_after_exceeding_max_fails_fast_without_retrying_in_all_handlers() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let default_client = LaunchpadClient::anonymous()
        .with_base_url(&base)
        .with_max_retries(2)
        .with_retry_delay_ms(1);

    let future_header = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(3600));
    for header in ["3600", future_header.as_str()] {
        for &(method, path) in RETRY_AFTER_CASES {
            let mock = server
                .mock_async(|when, then| {
                    when.method(method).path(path);
                    then.status(429).header("Retry-After", header);
                })
                .await;
            let err = tokio::time::timeout(
                Duration::from_secs(5),
                retry_after_request(&default_client, &base, path),
            )
            .await
            .expect("excessive Retry-After must fail fast without sleeping")
            .expect_err("429 must be returned as an error");

            let secs = rate_limit_seconds(err).expect("server Retry-After secs must be surfaced");
            if header == "3600" {
                assert_eq!(secs, 3600, "{path}");
            } else {
                assert!((3590..=3601).contains(&secs), "{path}: {secs}");
            }
            mock.assert_calls_async(1).await;
            mock.delete_async().await;
        }
    }

    // Explicit lower limit also fails fast and preserves true retry_after_secs.
    let short_cap_client = LaunchpadClient::anonymous()
        .with_base_url(&base)
        .with_max_retries(2)
        .with_retry_delay_ms(1)
        .with_max_retry_after(Some(Duration::from_secs(1)));
    let mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/get-json");
            then.status(429).header("Retry-After", "2");
        })
        .await;
    let err = retry_after_request(&short_cap_client, &base, "/get-json")
        .await
        .expect_err("2s > 1s cap must fail fast");
    assert_eq!(rate_limit_seconds(err), Some(2));
    mock.assert_calls_async(1).await;
}

#[tokio::test]
async fn retry_after_within_max_retries_and_none_disables_cap() {
    let server = MockServer::start_async().await;

    // A zero-second cap still allows zero-delay retries, while failing fast on 1s.
    let zero_cap_client = LaunchpadClient::anonymous()
        .with_base_url(server.base_url())
        .with_max_retries(1)
        .with_retry_delay_ms(1)
        .with_max_retry_after(Some(Duration::ZERO));
    let zero_limited = server
        .mock_async(|when, then| {
            when.method(GET).path("/ok-on-zero");
            then.status(429).header("Retry-After", "0").up_to_n_times(1);
        })
        .await;
    let zero_ok = server
        .mock_async(|when, then| {
            when.method(GET).path("/ok-on-zero");
            then.status(200)
                .header("content-type", "application/json")
                .body(r#"{"ok":true}"#);
        })
        .await;
    let body: serde_json::Value = zero_cap_client.get("/ok-on-zero").await.unwrap();
    assert_eq!(body["ok"], true);
    zero_limited.assert_calls_async(1).await;
    zero_ok.assert_calls_async(1).await;

    let fail_on_one = server
        .mock_async(|when, then| {
            when.method(GET).path("/reject-one");
            then.status(429).header("Retry-After", "1");
        })
        .await;
    let err = zero_cap_client
        .get::<serde_json::Value>("/reject-one")
        .await
        .unwrap_err();
    assert_eq!(rate_limit_seconds(err), Some(1));
    fail_on_one.assert_calls_async(1).await;

    // Passing `None` disables the cap so the exact same 1s Retry-After is retried.
    let unbounded_client = zero_cap_client.with_max_retry_after(None);
    let one_limited = server
        .mock_async(|when, then| {
            when.method(GET).path("/ok-when-unbounded");
            then.status(429).header("Retry-After", "1").up_to_n_times(1);
        })
        .await;
    let one_ok = server
        .mock_async(|when, then| {
            when.method(GET).path("/ok-when-unbounded");
            then.status(200)
                .header("content-type", "application/json")
                .body(r#"{"ok":true}"#);
        })
        .await;
    let body: serde_json::Value = tokio::time::timeout(
        Duration::from_secs(5),
        unbounded_client.get("/ok-when-unbounded"),
    )
    .await
    .expect("1s Retry-After with unbounded cap should finish quickly")
    .unwrap();
    assert_eq!(body["ok"], true);
    one_limited.assert_calls_async(1).await;
    one_ok.assert_calls_async(1).await;
}
