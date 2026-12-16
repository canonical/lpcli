//! Recorded Launchpad responses and shared `httpmock` helpers for HTTP
//! integration tests.
//!
//! A fixture is the JSON body Launchpad returned for one anonymous GET of a
//! public object, stored under `tests/fixtures/`. Tests serve it from a local
//! [`httpmock`] server, so the suite never contacts Launchpad.
//!
//! Re-record the fixtures the tests use with:
//!
//! ```sh
//! LPCLI_RECORD_FIXTURES=1 cargo test
//! ```
//!
//! Each fixture is then fetched again from `https://api.launchpad.net/devel`
//! without credentials and without following redirects, then rewritten
//! atomically (pretty-printed, so re-recordings diff cleanly) before the test
//! runs against it. Review the diff before committing: tests compare lpcli's
//! output with the fixture rather than with hard-coded values, but they assert
//! properties a fixture must keep, such as containing a `next_collection_link`.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use httpmock::{
    Method::{self, GET, POST},
    Mock, MockServer, When,
};
use serde::Serialize;
use serde_json::Value;
use tempfile::NamedTempFile;
use url::Url;

/// Root of the live, anonymous Launchpad API that fixtures are recorded from.
#[allow(dead_code)]
pub const LIVE_API: &str = "https://api.launchpad.net/devel";

/// Expected host for [`LIVE_API`].
const LIVE_API_HOST: &str = "api.launchpad.net";

/// Expected path prefix for [`LIVE_API`].
const LIVE_API_PATH: &str = "/devel";

/// Set this environment variable to refresh fixtures from [`LIVE_API`].
/// An empty value or `0` leaves them as they are.
const RECORD_ENV: &str = "LPCLI_RECORD_FIXTURES";

/// How long recording one fixture may take.
const RECORD_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum number of response body characters included in fetch error messages.
const ERROR_BODY_EXCERPT_CHARS: usize = 200;

/// Per-path async locks holding the recorded source URL (once fetched) in this
/// test binary, preventing concurrent writes, duplicate live requests, and
/// conflicting source URLs for the same fixture file.
type RecordLockMap = Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<Option<String>>>>>;

static RECORD_LOCKS: OnceLock<RecordLockMap> = OnceLock::new();

/// Tracks the source URL registered for each fixture path in this test binary
/// (even in replay mode) so two tests cannot silently point the same fixture
/// name at different API URLs.
static DECLARED_SOURCES: OnceLock<Mutex<HashMap<PathBuf, String>>> = OnceLock::new();

/// A recorded Launchpad response body.
#[allow(dead_code)]
pub struct Fixture {
    body: String,
    parsed: Value,
}

#[allow(dead_code)]
impl Fixture {
    /// Load `tests/fixtures/<name>.json`.
    ///
    /// When [`RECORD_ENV`] asks for it, first fetch [`LIVE_API`] + `api_path`
    /// (path and query starting with `/`, e.g. `/~launchpad`) and overwrite
    /// the fixture with the response.
    pub async fn load_or_record(name: &str, api_path: &str) -> Self {
        Self::load_or_record_url(name, api_path).await
    }

    /// Load `tests/fixtures/<name>.json`, recording from either a relative API
    /// path (`/...`) or a full [`LIVE_API`] URL (such as a recorded
    /// `next_collection_link`).
    ///
    /// Panics if `name` escapes `tests/fixtures/`, if `url_or_path` is not a
    /// valid [`LIVE_API`] target, if another test in this binary already
    /// declared a different source URL for `name`, or if the fixture file is
    /// missing or invalid JSON.
    pub async fn load_or_record_url(name: &str, url_or_path: &str) -> Self {
        let live_url = resolve_live_url(url_or_path)
            .unwrap_or_else(|err| panic!("invalid fixture source {url_or_path:?}: {err}"));
        let path = fixture_path(name);
        register_declared_source(&path, &live_url)
            .unwrap_or_else(|err| panic!("conflicting fixture declaration: {err}"));
        if should_record_fixtures() {
            record_once(&path, &live_url, || async { fetch(&live_url).await }).await;
        }
        Self::from_file(&path)
    }

    /// Load and validate a fixture from `path`.
    pub(crate) fn from_file(path: &Path) -> Self {
        let body = read_fixture(path);
        Self::from_raw(path, body).unwrap_or_else(|err| panic!("{err}"))
    }

    /// Parse `body` once, attaching `path` to any JSON parse error.
    pub(crate) fn from_raw(path: &Path, body: String) -> Result<Self, String> {
        let parsed = serde_json::from_str(&body)
            .map_err(|err| format!("fixture {} is not valid JSON: {err}", path.display()))?;
        Ok(Self { body, parsed })
    }

    /// The fixture parsed as JSON, for comparing with lpcli's results.
    pub fn json(&self) -> Value {
        self.parsed.clone()
    }

    /// The fixture parsed as JSON with all [`LIVE_API`] links rewritten to
    /// `base`, so multi-page and linked-object requests stay on the mock
    /// server's origin.
    pub fn json_rebased(&self, base: &str) -> Value {
        rebase_json(self.json(), base)
    }

    /// Serve the fixture verbatim for `GET path` on `server`.
    ///
    /// Any query matches unless `when` adds query matchers. The returned mock
    /// counts the requests it answered.
    pub async fn serve<'a>(
        &self,
        server: &'a MockServer,
        path: &str,
        when: impl FnOnce(When) -> When,
    ) -> Mock<'a> {
        serve_json_body(server, path, &self.body, when).await
    }

    /// Serve the fixture for `GET path` on `server` with [`LIVE_API`] links
    /// rewritten to `server.base_url()`.
    ///
    /// Use this when lpcli will follow links inside the fixture (such as
    /// `next_collection_link`, `self_link`, or `*_collection_link`), which
    /// must remain on the mock server's origin.
    pub async fn serve_rebased<'a>(
        &self,
        server: &'a MockServer,
        path: &str,
        when: impl FnOnce(When) -> When,
    ) -> Mock<'a> {
        let rebased = self.json_rebased(&server.base_url()).to_string();
        serve_json_body(server, path, &rebased, when).await
    }
}

/// Replace [`LIVE_API`] with `base` in JSON string values that are themselves
/// [`LIVE_API`] URLs (starting with [`LIVE_API`] followed by `/`, `?`, or end
/// of string).
///
/// Ordinary prose (such as bug descriptions mentioning `LIVE_API`), non-API
/// links (`https://launchpad.net/...`), unrelated prefixes (`.../devel-other`),
/// and non-string values are left untouched.
#[allow(dead_code)]
pub fn rebase_json(value: Value, base: &str) -> Value {
    let base = base.trim_end_matches('/');
    rebase_json_inner(value, base)
}

#[allow(dead_code)]
fn rebase_json_inner(value: Value, base: &str) -> Value {
    match value {
        Value::String(text) => Value::String(rebase_string(text, base)),
        Value::Array(values) => values
            .into_iter()
            .map(|item| rebase_json_inner(item, base))
            .collect(),
        Value::Object(map) => map
            .into_iter()
            .map(|(key, value)| (key, rebase_json_inner(value, base)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        other => other,
    }
}

#[allow(dead_code)]
fn rebase_string(text: String, base: &str) -> String {
    if let Some(rest) = text.strip_prefix(LIVE_API)
        && (rest.is_empty() || rest.starts_with('/') || rest.starts_with('?'))
    {
        format!("{base}{rest}")
    } else {
        text
    }
}

/// Top-level members of `raw` that the typed value does not model.
#[allow(dead_code)]
pub fn unmodelled_fields(raw: &Value, typed: &impl Serialize) -> BTreeSet<String> {
    let typed = serde_json::to_value(typed).expect("typed value serializes");
    raw.as_object()
        .expect("entry is a JSON object")
        .keys()
        .filter(|key| typed.get(key.as_str()).is_none())
        .cloned()
        .collect()
}

/// Fail loudly if a mock path embeds a `?query` string.
///
/// `httpmock`'s `When::path` matches only the URL path, so passing `?query`
/// silently never matches and turns into an `httpmock` 404.
#[allow(dead_code)]
fn assert_path_without_query(path: &str) {
    assert!(
        !path.contains('?'),
        "mock path {path:?} contains '?'; split query parameters with .query_param(...)"
    );
}

/// Serve `body` for `method path` with HTTP 200 and `application/json`.
#[allow(dead_code)]
pub async fn mock_json<'a>(
    server: &'a MockServer,
    method: Method,
    path: &str,
    body: &Value,
) -> Mock<'a> {
    assert_path_without_query(path);
    server
        .mock_async(|when, then| {
            when.method(method).path(path);
            then.status(200)
                .header("content-type", "application/json")
                .body(body.to_string());
        })
        .await
}

/// Serve `body` for `GET path` with any query, HTTP 200, and `application/json`.
#[allow(dead_code)]
pub async fn mock_get_json<'a>(server: &'a MockServer, path: &str, body: &Value) -> Mock<'a> {
    mock_json(server, GET, path, body).await
}

/// Serve `body` for every `GET` request, regardless of path or query.
#[allow(dead_code)]
pub async fn mock_any_get_json<'a>(server: &'a MockServer, body: &Value) -> Mock<'a> {
    server
        .mock_async(|when, then| {
            when.method(GET);
            then.status(200)
                .header("content-type", "application/json")
                .body(body.to_string());
        })
        .await
}

/// Serve HTTP 201 Created with a `Location` header for `POST path`.
#[allow(dead_code)]
pub async fn mock_created<'a>(server: &'a MockServer, path: &str, location: &str) -> Mock<'a> {
    assert_path_without_query(path);
    server
        .mock_async(|when, then| {
            when.method(POST).path(path);
            then.status(201).header("location", location);
        })
        .await
}

/// Register a mock for `method path` (any query) intended to receive zero calls.
///
/// Responds with HTTP 500 if unexpectedly hit so forbidden requests fail loudly
/// immediately. Callers should still assert `mock.assert_calls_async(0).await`
/// (or pass it to [`assert_none`]); `httpmock`'s `assert_async()` always checks
/// for 1 call.
#[allow(dead_code)]
pub async fn mock_never<'a>(server: &'a MockServer, method: Method, path: &str) -> Mock<'a> {
    assert_path_without_query(path);
    server
        .mock_async(|when, then| {
            when.method(method).path(path);
            then.status(500)
                .header("content-type", "text/plain")
                .body("unexpected request to mock_never");
        })
        .await
}

/// Register a catch-all mock matching any HTTP method, path, and query on
/// `server` intended to receive zero calls (e.g., a foreign-origin server in
/// credential-leak tests).
#[allow(dead_code)]
pub async fn mock_never_any<'a>(server: &'a MockServer) -> Mock<'a> {
    server
        .mock_async(|when, then| {
            when.any_request();
            then.status(500)
                .header("content-type", "text/plain")
                .body("unexpected request to mock_never_any");
        })
        .await
}

/// Assert that every mock in `mocks` was called exactly once.
#[allow(dead_code)]
pub async fn assert_all(mocks: &[Mock<'_>]) {
    for mock in mocks {
        mock.assert_async().await;
    }
}

/// Assert that every mock in `mocks` was never called.
#[allow(dead_code)]
pub async fn assert_none(mocks: &[Mock<'_>]) {
    for mock in mocks {
        mock.assert_calls_async(0).await;
    }
}

#[allow(dead_code)]
async fn serve_json_body<'a>(
    server: &'a MockServer,
    path: &str,
    body: &str,
    when: impl FnOnce(When) -> When,
) -> Mock<'a> {
    assert_path_without_query(path);
    server
        .mock_async(|w, then| {
            when(w.method(GET).path(path));
            then.status(200)
                .header("content-type", "application/json")
                .body(body);
        })
        .await
}

/// Resolve a relative API path (`/...`) or full [`LIVE_API`] URL to a live
/// Launchpad API URL, validating with [`url::Url`] and rejecting any other
/// scheme, host, port, credentials, fragment, or path traversal outside
/// `/devel`.
#[allow(dead_code)]
pub(crate) fn resolve_live_url(url_or_path: &str) -> Result<String, String> {
    let candidate = if url_or_path.starts_with('/') {
        if url_or_path.starts_with("//") {
            return Err("relative API path must not start with '//'".to_owned());
        }
        format!("{LIVE_API}{url_or_path}")
    } else if url_or_path.starts_with("https://") {
        url_or_path.to_owned()
    } else {
        return Err(format!("must start with '/' or '{LIVE_API}'"));
    };

    if has_dot_path_segment(&candidate) {
        return Err("URL path must not contain '.' or '..' segments".to_owned());
    }

    let parsed = Url::parse(&candidate).map_err(|err| format!("malformed URL: {err}"))?;
    validate_live_url(&parsed)?;
    Ok(parsed.into())
}

/// Check that a raw URL's path portion has no `.` or `..` segments before
/// normalization so paths like `/../devel/bugs/1` are rejected too.
#[allow(dead_code)]
fn has_dot_path_segment(raw_url: &str) -> bool {
    let after_scheme = raw_url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(raw_url);
    let path_start = after_scheme.find('/').unwrap_or(after_scheme.len());
    let path_and_more = &after_scheme[path_start..];
    let path_only = path_and_more
        .split(['?', '#'])
        .next()
        .unwrap_or(path_and_more);
    path_only
        .split('/')
        .any(|segment| segment == "." || segment == "..")
}

#[allow(dead_code)]
fn validate_live_url(parsed: &Url) -> Result<(), String> {
    if parsed.scheme() != "https" {
        return Err(format!("scheme must be 'https', got {:?}", parsed.scheme()));
    }
    if parsed.host_str() != Some(LIVE_API_HOST) {
        return Err(format!(
            "host must be '{LIVE_API_HOST}', got {:?}",
            parsed.host_str()
        ));
    }
    if parsed.port().is_some() {
        return Err("explicit non-default port is not allowed".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("URL userinfo is not allowed".to_owned());
    }
    if parsed.fragment().is_some() {
        return Err("URL fragment is not allowed".to_owned());
    }
    let path = parsed.path();
    let in_devel = path == LIVE_API_PATH || path.starts_with("/devel/");
    if !in_devel {
        return Err(format!(
            "path must be '{LIVE_API_PATH}' or under '/devel/', got {path:?}"
        ));
    }
    Ok(())
}

/// Resolve and validate the file path under `tests/fixtures/` for `name`.
#[allow(dead_code)]
pub(crate) fn resolve_fixture_path(name: &str) -> Result<PathBuf, String> {
    if name.is_empty() {
        return Err("fixture name must not be empty".to_owned());
    }
    if name.contains('\\') {
        return Err("fixture name must not contain backslashes".to_owned());
    }
    if name.starts_with('/') || name.ends_with('/') {
        return Err("fixture name must be relative without leading or trailing '/'".to_owned());
    }
    if name
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(format!(
            "fixture name {name:?} must not contain empty, '.', or '..' path segments"
        ));
    }

    let rel = Path::new(name);
    let mut has_component = false;
    for component in rel.components() {
        match component {
            Component::Normal(_) => has_component = true,
            _ => {
                return Err(format!(
                    "fixture name {name:?} must contain only normal path components"
                ));
            }
        }
    }
    if !has_component {
        return Err("fixture name must not be empty".to_owned());
    }

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let full = root.join(format!("{name}.json"));
    if !full.starts_with(&root) {
        return Err(format!(
            "fixture path {} escapes {}",
            full.display(),
            root.display()
        ));
    }
    Ok(full)
}

/// The file that holds the fixture called `name`.
#[allow(dead_code)]
pub(crate) fn fixture_path(name: &str) -> PathBuf {
    resolve_fixture_path(name).unwrap_or_else(|err| panic!("invalid fixture name {name:?}: {err}"))
}

/// Ensure every test in this binary agrees on the source URL for `path`.
#[allow(dead_code)]
pub(crate) fn register_declared_source(path: &Path, source_url: &str) -> Result<(), String> {
    let map = DECLARED_SOURCES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().expect("fixture source map poisoned");
    match guard.get(path) {
        Some(existing) if existing != source_url => Err(format!(
            "fixture {} declared with {existing:?} and {source_url:?}",
            path.display()
        )),
        Some(_) => Ok(()),
        None => {
            guard.insert(path.to_path_buf(), source_url.to_owned());
            Ok(())
        }
    }
}

/// Whether [`RECORD_ENV`] asks for the fixtures to be recorded.
#[allow(dead_code)]
fn should_record_fixtures() -> bool {
    records_fixtures(std::env::var_os(RECORD_ENV).as_deref())
}

/// Whether a value of [`RECORD_ENV`] asks for recording: set, not empty, and not `0`.
#[allow(dead_code)]
pub(crate) fn records_fixtures(value: Option<&OsStr>) -> bool {
    value.is_some_and(|value| !value.is_empty() && value != "0")
}

/// Read a recorded fixture, with a hint on how to record a missing one.
#[allow(dead_code)]
fn read_fixture(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|err| {
        panic!(
            "cannot read fixture {}: {err}; record it with {RECORD_ENV}=1",
            path.display()
        )
    })
}

/// Serialize and deduplicate recording for `path` within the current process.
///
/// Panics if `path` was already recorded in this process from a different
/// `source_url`.
#[allow(dead_code)]
pub(crate) async fn record_once<F, Fut>(path: &Path, source_url: &str, fetch_body: F)
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Value>,
{
    record_once_checked(path, source_url, fetch_body)
        .await
        .unwrap_or_else(|err| panic!("{err}"));
}

#[allow(dead_code)]
pub(crate) async fn record_once_checked<F, Fut>(
    path: &Path,
    source_url: &str,
    fetch_body: F,
) -> Result<(), String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Value>,
{
    let locks = RECORD_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let per_path = {
        let mut map = locks.lock().expect("fixture record lock map poisoned");
        Arc::clone(
            map.entry(path.to_path_buf())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(None))),
        )
    };
    let mut recorded = per_path.lock().await;
    match recorded.as_deref() {
        Some(prev) if prev == source_url => Ok(()),
        Some(prev) => Err(format!(
            "fixture {} was already recorded from {prev:?}, cannot also record from {source_url:?}",
            path.display()
        )),
        None => {
            let body = fetch_body().await;
            record(path, &body);
            *recorded = Some(source_url.to_owned());
            Ok(())
        }
    }
}

/// Build the anonymous HTTP client used to record fixtures.
///
/// Redirects are disabled so recording can never follow a redirect to an
/// untrusted host.
#[allow(dead_code)]
pub(crate) fn recorder_client() -> reqwest::Client {
    reqwest::Client::builder()
        // Launchpad rejects some anonymous requests that carry no User-Agent.
        .user_agent(concat!(
            "lpcli/",
            env!("CARGO_PKG_VERSION"),
            " (test fixture recorder)"
        ))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(RECORD_TIMEOUT)
        .build()
        .expect("build the HTTP client")
}

/// Fetch `url` with `client` and decode a JSON response body, including a short
/// response body excerpt on HTTP or JSON errors.
#[allow(dead_code)]
pub(crate) async fn fetch_json(client: &reqwest::Client, url: &str) -> Result<Value, String> {
    let response = client
        .get(url)
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|err| format!("cannot record {url}: {err}"))?;
    let status = response.status();
    let final_url = response.url().clone();
    let text = response
        .text()
        .await
        .map_err(|err| format!("cannot read body from {url} (HTTP {status}): {err}"))?;
    if !status.is_success() {
        return Err(format!(
            "cannot record {url}: HTTP {status} (final URL {final_url}): {}",
            body_excerpt(&text)
        ));
    }
    serde_json::from_str(&text).map_err(|err| {
        format!(
            "{url} did not return valid JSON: {err}; body: {}",
            body_excerpt(&text)
        )
    })
}

/// Fetch `url` anonymously from [`LIVE_API`] and return the JSON body.
#[allow(dead_code)]
async fn fetch(url: &str) -> Value {
    let parsed = Url::parse(url).unwrap_or_else(|err| panic!("invalid record URL {url:?}: {err}"));
    validate_live_url(&parsed)
        .unwrap_or_else(|err| panic!("refusing to record non-Launchpad URL {url:?}: {err}"));
    let client = recorder_client();
    fetch_json(&client, url)
        .await
        .unwrap_or_else(|err| panic!("{err}"))
}

#[allow(dead_code)]
fn body_excerpt(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "<empty body>".to_owned();
    }
    let mut excerpt: String = trimmed.chars().take(ERROR_BODY_EXCERPT_CHARS).collect();
    if trimmed.chars().count() > ERROR_BODY_EXCERPT_CHARS {
        excerpt.push_str("...");
    }
    excerpt
}

/// Write `body` to `path` atomically, pretty-printed so that re-recordings
/// diff cleanly.
#[allow(dead_code)]
pub(crate) fn record(path: &Path, body: &Value) {
    let mut text = serde_json::to_string_pretty(body).expect("JSON serializes");
    text.push('\n');
    let parent = path.parent().expect("fixture has a directory");
    std::fs::create_dir_all(parent).expect("create fixture directory");
    let mut temp = NamedTempFile::new_in(parent).expect("create temporary fixture file");
    temp.write_all(text.as_bytes())
        .expect("write temporary fixture file");
    temp.flush().expect("flush temporary fixture file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o644))
            .expect("set fixture file permissions");
    }
    temp.as_file().sync_all().expect("sync fixture file");
    temp.persist(path).expect("persist fixture file");
}
