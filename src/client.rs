//! Low-level Launchpad API HTTP client.
//!
//! [`LaunchpadClient`] wraps a [`reqwest::Client`] and is responsible for:
//!
//! * Attaching OAuth 1.0a `Authorization` headers to every authenticated request,
//!   using either stored credentials or short-lived access tokens minted from a
//!   hardware-bound grant, with the default `authentication` feature.
//! * Sending GET and POST requests to the Launchpad REST API.
//! * Deserialising JSON responses into domain types.
//! * Translating HTTP errors into [`LpError`] values.
//!
//! The Launchpad REST API root is `https://api.launchpad.net/devel/`.
//!
//! # Example
//!
//! ```no_run
//! # use lpcli::client::LaunchpadClient;
//! # tokio_test::block_on(async {
//! let client = LaunchpadClient::anonymous();
//! # });
//! ```

#[cfg(feature = "authentication")]
use std::collections::HashMap;
#[cfg(feature = "authentication")]
use std::sync::Arc;
use std::time::{Duration, SystemTime};

#[cfg(feature = "authentication")]
use crate::auth::{self, Credentials};
use crate::error::{LpError, Result};
#[cfg(feature = "authentication")]
use crate::hardware_tokens::HardwareTokenSession;
use reqwest::{
    StatusCode,
    header::{HeaderMap, LOCATION, RETRY_AFTER},
};
use serde::de::DeserializeOwned;

fn api_http_client(base_url: &str) -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("lpcli/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        .redirect(redirect_policy(Some(base_url)))
        .build()
        .expect("Failed to build HTTP client")
}

fn redirect_policy(signing_origin: Option<&str>) -> reqwest::redirect::Policy {
    let Some(signing_origin) = signing_origin.map(str::to_owned) else {
        return reqwest::redirect::Policy::limited(10);
    };
    reqwest::redirect::Policy::custom(move |attempt| {
        let previous = attempt.previous();
        if previous.len() >= 10 {
            return attempt.error("too many redirects");
        }
        // Once a redirect leaves the signing origin, reqwest removes the
        // Authorization header. Do not follow a bounce back to that origin:
        // its eventual 401 would otherwise be mistaken for a signed request.
        if let Some(original) = previous.first()
            && same_origin(original.as_str(), &signing_origin)
            && same_origin(attempt.url().as_str(), original.as_str())
            && previous
                .iter()
                .any(|url| !same_origin(url.as_str(), original.as_str()))
        {
            return attempt.stop();
        }
        attempt.follow()
    })
}

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Base URL for the Launchpad devel API.
pub const API_BASE: &str = "https://api.launchpad.net/devel";

/// Default maximum `Retry-After` delay honoured by [`LaunchpadClient`] before
/// giving up on automatic retries (5 minutes).
pub const DEFAULT_MAX_RETRY_AFTER: Duration = Duration::from_mins(5);

/// Maximum size in bytes read by [`LaunchpadClient::get_public_text_url()`].
const MAX_PUBLIC_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// Total request and body timeout enforced by [`LaunchpadClient::get_public_text_url()`].
const PUBLIC_TEXT_TIMEOUT: Duration = Duration::from_secs(120);

// ---------------------------------------------------------------------------
// Not-found classification
// ---------------------------------------------------------------------------

/// Message for a Launchpad 404 that is a genuinely absent object.
///
/// Download and public-text handlers use this text too, and
/// `src/bin/lpcli/commands/builds.rs` matches `"does not exist on Launchpad"`
/// to add its private-PPA hint; change all of them together.
const NOT_FOUND_MESSAGE: &str = "The requested resource does not exist on Launchpad.";

/// Maximum bytes read from a 404 response body for classification.
///
/// Launchpad's 404 bodies are a single short line. The cap only guards
/// against a proxy or misconfiguration returning something much larger.
const NOT_FOUND_BODY_LIMIT: usize = 4 * 1024;

/// How a Launchpad 404 response body describes the failed lookup.
#[derive(Debug, PartialEq, Eq)]
enum NotFoundBody<'a> {
    /// The path resolved to a Zope web page instead of a REST resource.
    WebUiPage,
    /// The path reached an API object that has no such part.
    MissingPart {
        /// Short description of the object that was reached, for example
        /// `Person desktop-snappers` or `ProductSet`.
        object: &'a str,
        /// The path segment or attribute that the object does not provide.
        name: &'a str,
    },
    /// Anything else: a genuinely absent object or an unknown top-level path.
    Generic,
}

/// Classify the body of a Launchpad 404 response.
///
/// Launchpad serves API 404s as `text/plain` bodies of the form
/// `Object: <...>, name: '...'`. A web-UI view (for example
/// `/+git` on a person) fails with a Zope browser page whose template name
/// leaks into the body, while a genuinely absent object fails on an
/// application object (`WebServiceApplication`, `MaloneApplication`, ...).
/// A path that resolves to a real API object but names a part it does not
/// have fails with that object in the description.
fn classify_not_found_body(body: &str) -> NotFoundBody<'_> {
    let body = body.trim();
    if body.contains(['\r', '\n']) {
        return NotFoundBody::Generic;
    }
    let Some(rest) = body.strip_prefix("Object: <") else {
        return NotFoundBody::Generic;
    };
    let Some((object, tail)) = rest.split_once(">, name: ") else {
        return NotFoundBody::Generic;
    };
    if tail.starts_with('\'')
        && (object.starts_with("zope.browserpage.")
            || (object.contains(" from /") && object.contains(".pt object at 0x")))
    {
        return NotFoundBody::WebUiPage;
    }
    let Some(name) = tail
        .strip_prefix('\'')
        .and_then(|tail| tail.strip_suffix('\''))
    else {
        return NotFoundBody::Generic;
    };
    let object = object
        .split_once(" object at 0x")
        .map_or(object, |(head, _)| head);
    // Shorten Python model paths (`lp.registry.model.product.ProductSet`) to
    // their class name, but leave human descriptions with spaces intact: a
    // person's name may itself contain a dot or the word "Application".
    let (object, is_application) = if object.contains(' ') {
        (object, false)
    } else {
        let class = object.rsplit_once('.').map_or(object, |(_, short)| short);
        (class, class.contains("Application"))
    };
    // Application objects answer for whole top-level namespaces (`bugs`,
    // `people`, ...), so their 404 means the looked-up object is absent, not
    // that a web-UI route was mistaken for an API one.
    if name.is_empty() || is_application {
        return NotFoundBody::Generic;
    }
    NotFoundBody::MissingPart { object, name }
}

/// The web-UI URL matching an API URL, when one can be derived.
///
/// Only real Launchpad API URLs map cleanly; test servers and other origins
/// return `None`.
fn web_ui_url(api_url: &url::Url) -> Option<String> {
    if api_url.scheme() != "https"
        || api_url.host_str()? != "api.launchpad.net"
        || api_url.port_or_known_default() != Some(443)
    {
        return None;
    }
    let rest = match api_url.path() {
        "/devel" => "",
        path => path.strip_prefix("/devel/")?,
    };
    let mut web_url = url::Url::parse("https://launchpad.net/").ok()?;
    web_url.set_path(&format!("/{rest}"));
    Some(web_url.to_string())
}

/// Build the [`LpError::NotFound`] message for a 404 response.
fn not_found_message(api_url: &url::Url, body: &str) -> String {
    // `api_url` may carry query parameters (for example an OAuth token), so
    // only show the redacted form. Derive the web page from the raw URL.
    let display_url = crate::download::redact_url_for_display(api_url.as_str());
    match classify_not_found_body(body) {
        NotFoundBody::WebUiPage => {
            let mut message = format!(
                "'{display_url}' is a Launchpad web-UI page, not a REST API resource. \
                 Use an lpcli command that reads this data through the API instead."
            );
            if let Some(web_url) = web_ui_url(api_url) {
                message.push_str(&format!(" The web page is {web_url}."));
            }
            message
        }
        NotFoundBody::MissingPart { object, name } => {
            let safe_object =
                crate::error::redact_secrets(&crate::download::sanitize_terminal_fragment(object));
            let safe_name =
                crate::error::redact_secrets(&crate::download::sanitize_terminal_fragment(name));
            let mut message = format!(
                "'{display_url}' does not exist on the Launchpad API: the object \
                 <{safe_object}> has no '{safe_name}' part."
            );
            // A `+`-prefixed part is the shape of a web-UI view. A plain part
            // is usually a misspelt object name, where "web-UI URL" would
            // wrongly suggest giving up instead of correcting the name.
            if name.starts_with('+') {
                message.push_str(" This path looks like a web-UI URL rather than an API resource.");
            }
            message
        }
        NotFoundBody::Generic => NOT_FOUND_MESSAGE.to_string(),
    }
}

/// Read at most [`NOT_FOUND_BODY_LIMIT`] bytes of a response body.
///
/// Used for 404 bodies, which are short; the cap keeps an unexpectedly large
/// body from being buffered. Invalid UTF-8 is replaced lossily, as the caller
/// only looks for ASCII markers.
async fn read_error_body(resp: &mut reqwest::Response) -> String {
    let mut body = Vec::new();
    while body.len() < NOT_FOUND_BODY_LIMIT {
        let Ok(Some(chunk)) = resp.chunk().await else {
            break;
        };
        if chunk.is_empty() {
            break;
        }
        let take = (NOT_FOUND_BODY_LIMIT - body.len()).min(chunk.len());
        body.extend_from_slice(&chunk[..take]);
    }
    String::from_utf8_lossy(&body).into_owned()
}

/// Build the error for an HTTP 404.
///
/// The response body is read (no extra request) to tell a Launchpad web-UI
/// page or an unsupported sub-path apart from a genuinely absent API object;
/// see [`not_found_message`].
async fn not_found_error(mut resp: reqwest::Response) -> LpError {
    let url = resp.url().clone();
    let body = read_error_body(&mut resp).await;
    LpError::NotFound(not_found_message(&url, &body))
}

// Private response metadata; never infer a rejected generation from the
// session's current credentials, which may already have changed.
#[cfg(feature = "authentication")]
#[derive(Clone)]
struct RejectedRequestCredentials(Credentials);

// This type has no values in anonymous-only builds. Shared response handlers
// can use the same metadata type while signing and invalidation compile out.
#[cfg(not(feature = "authentication"))]
#[derive(Clone)]
enum RejectedRequestCredentials {}

#[cfg(feature = "authentication")]
#[derive(Debug, Clone)]
enum HardwareSession {
    Real(Arc<HardwareTokenSession>),
    #[cfg(test)]
    Test(Arc<tests::TestHardwareSession>),
}

#[cfg(feature = "authentication")]
impl HardwareSession {
    async fn access_credentials(&self) -> Result<Credentials> {
        match self {
            Self::Real(session) => session.access_credentials().await,
            #[cfg(test)]
            Self::Test(session) => session.access_credentials().await,
        }
    }

    async fn invalidate_rejected_access_token(&self, credentials: &Credentials) -> Result<bool> {
        match self {
            Self::Real(session) => session.invalidate_rejected_access_token(credentials).await,
            #[cfg(test)]
            Self::Test(session) => session.invalidate_rejected_access_token(credentials).await,
        }
    }
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// An authenticated (or unauthenticated) HTTP client for the Launchpad API.
#[derive(Debug, Clone)]
pub struct LaunchpadClient {
    http: reqwest::Client,
    #[cfg(feature = "authentication")]
    credentials: Option<Credentials>,
    /// A hardware-bound session; when set it signs requests instead of
    /// `credentials`.
    #[cfg(feature = "authentication")]
    hardware: Option<HardwareSession>,
    /// Override the API base URL (useful in tests).
    base_url: String,
    /// Maximum number of retry attempts for 429 and 5xx responses.
    /// `0` means no retries (default).
    max_retries: u32,
    /// Initial delay between retry attempts in milliseconds.
    /// Doubles after each retry (exponential backoff).  Defaults to 1000 ms.
    initial_retry_delay_ms: u64,
    /// Maximum `Retry-After` delay honoured on HTTP `429` responses.
    /// `Some(DEFAULT_MAX_RETRY_AFTER)` by default; `None` disables the cap.
    max_retry_after: Option<Duration>,
}

impl Default for LaunchpadClient {
    fn default() -> Self {
        Self::anonymous()
    }
}

impl LaunchpadClient {
    /// Create a new client.
    ///
    /// Pass `Some(creds)` for authenticated calls; `None` for anonymous access.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub fn new(credentials: Option<Credentials>) -> Self {
        Self {
            credentials,
            ..Self::anonymous()
        }
    }

    /// Create a client for anonymous access, available with any feature configuration.
    pub fn anonymous() -> Self {
        Self {
            http: api_http_client(API_BASE),
            #[cfg(feature = "authentication")]
            credentials: None,
            #[cfg(feature = "authentication")]
            hardware: None,
            base_url: API_BASE.to_string(),
            max_retries: 0,
            initial_retry_delay_ms: 1_000,
            max_retry_after: Some(DEFAULT_MAX_RETRY_AFTER),
        }
    }

    /// Create a client that signs requests with short-lived access tokens
    /// minted from a hardware-bound grant.
    ///
    /// The first signed request mints a token, which needs a touch of the
    /// security key; later requests reuse it until shortly before it
    /// expires.  Requests to hosts other than the API host are sent without
    /// an `Authorization` header. A redirect that leaves the signing origin
    /// and later returns to it is not followed: its request would no longer
    /// carry the original authorization, so a 401 could not identify the token.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub fn with_hardware_token(session: Arc<HardwareTokenSession>) -> Self {
        Self {
            hardware: Some(HardwareSession::Real(session)),
            ..Self::anonymous()
        }
    }

    /// Whether this client signs requests with a hardware-bound session.
    pub fn is_hardware_bound(&self) -> bool {
        #[cfg(feature = "authentication")]
        {
            self.hardware.is_some()
        }
        #[cfg(not(feature = "authentication"))]
        {
            false
        }
    }

    /// Override the base URL (used in integration tests with a mock server).
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self.http = api_http_client(&self.base_url);
        self
    }

    /// Set the maximum number of retry attempts for rate-limited (429) and
    /// server-error (5xx) responses.
    ///
    /// `0` (the default) disables retries. The backoff starts at
    /// `initial_retry_delay_ms` milliseconds, doubling after each attempt, and
    /// is clamped per attempt to [`Self::with_max_retry_after()`]. For 429
    /// responses, a valid `Retry-After` header (delay-seconds or HTTP-date)
    /// overrides the backoff, including a zero delay for past dates.
    ///
    /// Note that `max_retry_after` bounds each retry attempt individually, so
    /// the worst-case total sleep across `max_retries` attempts can be up to
    /// `max_retries * max_retry_after` (for example, up to 10 minutes with
    /// `max_retries = 2` and the default 5-minute [`DEFAULT_MAX_RETRY_AFTER`]),
    /// in addition to per-request timeouts. If a `429` `Retry-After` delay
    /// exceeds `max_retry_after`, retries stop immediately and return
    /// [`LpError::RateLimit`] with the server's `retry_after_secs`.
    pub fn with_max_retries(mut self, max_retries: u32) -> Self {
        self.max_retries = max_retries;
        self
    }

    /// Set the initial backoff delay in milliseconds used between retries.
    ///
    /// Defaults to `1000` ms. The delay doubles after each failed attempt.
    pub fn with_retry_delay_ms(mut self, ms: u64) -> Self {
        self.initial_retry_delay_ms = ms;
        self
    }

    /// Set the maximum per-attempt retry delay honoured when retrying responses.
    ///
    /// Defaults to `Some(`[`DEFAULT_MAX_RETRY_AFTER`]`)` (5 minutes). When a
    /// `429` response carries a valid `Retry-After` delay larger than this
    /// limit, retries stop immediately without sleeping and [`LpError::RateLimit`]
    /// is returned with the server's advertised `retry_after_secs`.
    /// Exponential backoff sleeps (for `5xx` responses and `429` responses
    /// without a usable `Retry-After`) are clamped per attempt to this limit.
    ///
    /// Pass `None` to remove the limit on both backoff and `Retry-After`;
    /// even with `None`, a `Retry-After` delay that overflows the runtime
    /// timer stops retries immediately and returns [`LpError::RateLimit`]
    /// rather than retrying early.
    pub fn with_max_retry_after(mut self, max_retry_after: Option<Duration>) -> Self {
        self.max_retry_after = max_retry_after;
        self
    }

    /// Resolve a relative path against the configured base URL.
    pub fn url(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    /// Verify that `url` shares the configured Launchpad API origin and carries
    /// no embedded userinfo credentials.
    ///
    /// # Errors
    ///
    /// Returns [`LpError::Other`] when `url` is malformed, contains embedded
    /// username/password credentials, or does not match the client's API origin.
    pub fn ensure_same_api_origin(&self, url: &str, context: &str) -> Result<()> {
        let parsed = url::Url::parse(url).map_err(|_| {
            LpError::Other(format!(
                "Refusing to follow invalid Launchpad {context}: {}",
                crate::download::redact_url_for_display(url)
            ))
        })?;
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(LpError::Other(format!(
                "Refusing to follow Launchpad {context} with embedded credentials: {}",
                crate::download::redact_url_for_display(url)
            )));
        }
        if !same_origin(url, &self.base_url) {
            return Err(LpError::Other(format!(
                "Refusing to follow cross-origin Launchpad {context}: {}",
                crate::download::redact_url_for_display(url)
            )));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // HTTP helpers
    // -----------------------------------------------------------------------

    /// Perform an authenticated GET request and deserialise the JSON body.
    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.get_url(&self.url(path)).await
    }

    /// Like [`Self::get()`], but also keep the exact JSON that Launchpad
    /// returned.
    pub async fn get_raw<T: DeserializeOwned>(&self, path: &str) -> Result<Raw<T>> {
        self.get_url_raw(&self.url(path)).await
    }

    /// Like [`Self::get_url()`], but also keep the exact JSON that Launchpad
    /// returned, for output that must reproduce Launchpad's representation.
    pub async fn get_url_raw<T: DeserializeOwned>(&self, url: &str) -> Result<Raw<T>> {
        Raw::from_value(self.get_url(url).await?)
    }

    /// Read back an entry after a mutation has already succeeded.
    ///
    /// A failed read-back becomes [`LpError::Partial`], so callers can tell
    /// users that Launchpad may already contain the change.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn get_created_raw<T: DeserializeOwned>(
        &self,
        location: &str,
        description: &str,
    ) -> Result<Raw<T>> {
        self.get_url_raw(location).await.map_err(|error| {
            LpError::Partial(format!(
                "{description} succeeded, but reading the result from {location} failed: {error}"
            ))
        })
    }

    /// Perform an authenticated GET request against an absolute URL.
    ///
    /// With a hardware-bound session, a request rejected because its access
    /// token expired or was revoked is retried once with a new token.  Only
    /// safe (GET) requests are retried, since repeating others could
    /// duplicate their effects.
    pub async fn get_url<T: DeserializeOwned>(&self, url: &str) -> Result<T> {
        for attempt in 0..2 {
            let req = self.http.get(url).header("Accept", "application/json");
            let (req, credentials) = self.authorize_request(req, url).await?;
            let resp = self.send_with_retry(req).await?;
            let resp = self.attach_request_credentials(resp, credentials);
            let signed = resp
                .extensions()
                .get::<RejectedRequestCredentials>()
                .is_some();
            match self.handle_response(resp).await {
                Err(e) if attempt == 0 && signed && Self::hardware_token_rejected(&e) => continue,
                result => return result,
            }
        }
        unreachable!("the second GET attempt always returns")
    }

    /// Fetch a file resource URL (e.g. `diff_text_link`) and return the body
    /// as plain text.
    ///
    /// The Launchpad API `diff_text` endpoint rejects both anonymous and
    /// OAuth-authenticated requests.  Instead, the equivalent content is
    /// available via the web interface at `code.launchpad.net` which issues a
    /// 303 redirect to the librarian with an embedded download token.
    ///
    /// This method converts an API file-resource URL of the form:
    ///   `https://api.launchpad.net/devel/.../+preview-diff/ID/diff_text`
    /// to the corresponding web URL:
    ///   `https://code.launchpad.net/.../+preview-diff/ID/+files/preview.diff`
    /// and fetches that (following redirects).
    pub async fn get_text_url(&self, url: &str) -> Result<String> {
        // Convert API URL to web URL.
        if !url.starts_with("https://api.launchpad.net/devel/") || !url.ends_with("/diff_text") {
            return Err(LpError::Other(format!("unexpected diff_text URL: {url}")));
        }
        let web_url = url
            .replace(
                "https://api.launchpad.net/devel/",
                "https://code.launchpad.net/",
            )
            .replace("/diff_text", "/+files/preview.diff");

        let resp = self.send_with_retry(self.http.get(&web_url)).await?;

        if resp.status().is_success() {
            return resp.text().await.map_err(|e| LpError::Api {
                status: 0,
                message: format!("failed to read response: {e}"),
            });
        }

        let status = resp.status().as_u16();
        let body = resp
            .text()
            .await
            .unwrap_or_else(|_| "(could not read response body)".to_string());
        Err(LpError::Api {
            status,
            message: body,
        })
    }

    /// Perform an authenticated POST request with a JSON body.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &HashMap<&str, &str>,
    ) -> Result<T> {
        let url = self.url(path);
        self.post_url(&url, params).await
    }

    /// Perform an authenticated POST request against an absolute URL.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn post_url<T: DeserializeOwned>(
        &self,
        url: &str,
        params: &HashMap<&str, &str>,
    ) -> Result<T> {
        let req = self
            .http
            .post(url)
            .header("Accept", "application/json")
            .form(params);

        let (req, credentials) = self.authorize_request(req, url).await?;

        let resp = self.send_with_retry(req).await?;
        let resp = self.attach_request_credentials(resp, credentials);
        self.handle_response(resp).await
    }

    /// Perform an authenticated PATCH request (used to update Launchpad resources).
    ///
    /// The Launchpad REST API requires `PATCH` bodies to be `application/json`.
    /// No `If-Match` header is sent: Launchpad applies the change unconditionally
    /// when the header is absent.  Sending `If-Match: *` would cause Launchpad to
    /// respond with 412 because it treats the literal string `"*"` as an ETag
    /// value that never matches, rather than honouring the RFC wildcard semantics.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn patch_url<T: DeserializeOwned>(
        &self,
        url: &str,
        params: &HashMap<&str, &str>,
    ) -> Result<T> {
        let req = self
            .http
            .patch(url)
            .header("Accept", "application/json")
            .json(params);

        let (req, credentials) = self.authorize_request(req, url).await?;

        let resp = self.send_with_retry(req).await?;
        let resp = self.attach_request_credentials(resp, credentials);
        self.handle_response(resp).await
    }

    /// Perform an authenticated PATCH request with an arbitrary JSON value body.
    ///
    /// Use this when the PATCH body contains non-string fields such as arrays
    /// (e.g. for updating a bug's `tags` field on the Launchpad API, which
    /// requires `{"tags": ["tag1", "tag2"]}` rather than a flat string map).
    ///
    /// The same `If-Match` caveat as [`Self::patch_url()`] applies.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn patch_url_with_value<T: DeserializeOwned>(
        &self,
        url: &str,
        body: &serde_json::Value,
    ) -> Result<T> {
        let req = self
            .http
            .patch(url)
            .header("Accept", "application/json")
            .json(body);

        let (req, credentials) = self.authorize_request(req, url).await?;

        let resp = self.send_with_retry(req).await?;
        let resp = self.attach_request_credentials(resp, credentials);
        self.handle_response(resp).await
    }

    /// Perform an authenticated POST request and return `Ok(())` on success,
    /// discarding the response body.
    ///
    /// Use this for operations whose success response carries no JSON body
    /// (e.g. Launchpad `newMessage`, which returns `201 Created` with a
    /// `Location` header but an empty body).
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn post_ok(&self, path: &str, params: &HashMap<&str, &str>) -> Result<()> {
        let url = self.url(path);
        let req = self
            .http
            .post(&url)
            .header("Accept", "application/json")
            .form(params);

        let (req, credentials) = self.authorize_request(req, &url).await?;

        let resp = self.send_with_retry(req).await?;
        let resp = self.attach_request_credentials(resp, credentials);
        self.handle_response_ok(resp).await
    }

    /// Perform an authenticated POST request against an absolute URL and return
    /// `Ok(())` on success, discarding the response body.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn post_url_ok(&self, url: &str, params: &HashMap<&str, &str>) -> Result<()> {
        let req = self
            .http
            .post(url)
            .header("Accept", "application/json")
            .form(params);

        let (req, credentials) = self.authorize_request(req, url).await?;

        let resp = self.send_with_retry(req).await?;
        let resp = self.attach_request_credentials(resp, credentials);
        self.handle_response_ok(resp).await
    }

    /// Perform an authenticated POST request and return the `Location` header
    /// from a successful response.
    ///
    /// Use this for Launchpad operations that return `201 Created` with an
    /// empty body and provide the created resource URL in `Location`. The
    /// location is resolved against the response URL and must be on the
    /// configured API origin before it is returned, because callers fetch it
    /// with this credential-bearing client.
    ///
    /// # Errors
    ///
    /// Besides HTTP status errors, returns [`LpError::Partial`] when a
    /// successful response has no valid `Location` header or reports a
    /// location outside the configured API origin. The request may already
    /// have succeeded in either case.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn post_created_location(
        &self,
        path: &str,
        params: &HashMap<&str, &str>,
    ) -> Result<String> {
        let url = self.url(path);
        self.post_url_created_location(&url, params).await
    }

    /// Perform an authenticated POST request against an absolute URL and
    /// return the `Location` header from a successful response.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn post_url_created_location(
        &self,
        url: &str,
        params: &HashMap<&str, &str>,
    ) -> Result<String> {
        let req = self
            .http
            .post(url)
            .header("Accept", "application/json")
            .form(params);

        let (req, credentials) = self.authorize_request(req, url).await?;

        let resp = self.send_with_retry(req).await?;
        let resp = self.attach_request_credentials(resp, credentials);
        self.handle_created_location(resp).await
    }

    /// Perform an authenticated DELETE on an absolute URL, discarding the body.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn delete_url_ok(&self, url: &str) -> Result<()> {
        let req = self.http.delete(url).header("Accept", "application/json");

        let (req, credentials) = self.authorize_request(req, url).await?;

        let resp = self.send_with_retry(req).await?;
        let resp = self.attach_request_credentials(resp, credentials);
        self.handle_response_ok(resp).await
    }

    /// POST with a slice of key-value pairs, allowing repeated keys (needed for
    /// Launchpad list parameters such as `event_types` and `scopes`).
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn post_pairs<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<T> {
        let url = self.url(path);
        self.post_pairs_url(&url, params).await
    }

    /// POST with key-value pairs against an absolute URL, returning a
    /// deserialised JSON body.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn post_pairs_url<T: DeserializeOwned>(
        &self,
        url: &str,
        params: &[(&str, &str)],
    ) -> Result<T> {
        let body = encode_pairs(params);
        let req = self
            .http
            .post(url)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body);

        let (req, credentials) = self.authorize_request(req, url).await?;

        let resp = self.send_with_retry(req).await?;
        let resp = self.attach_request_credentials(resp, credentials);
        self.handle_response(resp).await
    }

    /// POST with key-value pairs against a relative path, discarding the body.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn post_pairs_ok(&self, path: &str, params: &[(&str, &str)]) -> Result<()> {
        let url = self.url(path);
        self.post_pairs_url_ok(&url, params).await
    }

    /// POST with key-value pairs against a relative path and return the
    /// `Location` header from a successful response.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn post_pairs_created_location(
        &self,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<String> {
        let url = self.url(path);
        self.post_pairs_url_created_location(&url, params).await
    }

    /// POST with key-value pairs against an absolute URL, discarding the body.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn post_pairs_url_ok(&self, url: &str, params: &[(&str, &str)]) -> Result<()> {
        let body = encode_pairs(params);
        let req = self
            .http
            .post(url)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body);

        let (req, credentials) = self.authorize_request(req, url).await?;

        let resp = self.send_with_retry(req).await?;
        let resp = self.attach_request_credentials(resp, credentials);
        self.handle_response_ok(resp).await
    }

    /// POST with key-value pairs against an absolute URL and return the
    /// `Location` header from a successful response.
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn post_pairs_url_created_location(
        &self,
        url: &str,
        params: &[(&str, &str)],
    ) -> Result<String> {
        let body = encode_pairs(params);
        let req = self
            .http
            .post(url)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body);

        let (req, credentials) = self.authorize_request(req, url).await?;

        let resp = self.send_with_retry(req).await?;
        let resp = self.attach_request_credentials(resp, credentials);
        self.handle_created_location(resp).await
    }

    /// Perform an authenticated form POST with repeatable keys and return
    /// the raw response, optionally sending a `Cookie` header.
    ///
    /// Used for multi-step operations whose server-side state lives in a
    /// session cookie, such as WebAuthn registration.
    #[cfg(feature = "authentication")]
    pub(crate) async fn post_pairs_url_raw(
        &self,
        url: &str,
        params: &[(&str, &str)],
        cookie: Option<&str>,
    ) -> Result<reqwest::Response> {
        let mut req = self
            .http
            .post(url)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(encode_pairs(params));
        if let Some(cookie) = cookie {
            req = req.header(reqwest::header::COOKIE, cookie);
        }
        let (req, credentials) = self.authorize_request(req, url).await?;
        let resp = req.send().await?;
        Ok(self.attach_request_credentials(resp, credentials))
    }

    // -----------------------------------------------------------------------
    // Request signing
    // -----------------------------------------------------------------------

    /// Sign the request and retain the exact hardware credentials used for it.
    #[cfg(feature = "authentication")]
    async fn authorize_request(
        &self,
        mut req: reqwest::RequestBuilder,
        url: &str,
    ) -> Result<(reqwest::RequestBuilder, Option<RejectedRequestCredentials>)> {
        let same_api_origin = same_origin(url, &self.base_url);
        let hardware_credentials = if let Some(session) = &self.hardware {
            if same_api_origin {
                Some(session.access_credentials().await?)
            } else {
                None
            }
        } else {
            None
        };
        let signing_credentials = if self.hardware.is_some() {
            hardware_credentials.as_ref()
        } else if same_api_origin {
            self.credentials.as_ref()
        } else {
            None
        };
        if let Some(creds) = signing_credentials {
            req = req.header("Authorization", auth::build_auth_header(creds)?);
        }
        Ok((req, hardware_credentials.map(RejectedRequestCredentials)))
    }

    #[cfg(not(feature = "authentication"))]
    async fn authorize_request(
        &self,
        req: reqwest::RequestBuilder,
        _url: &str,
    ) -> Result<(reqwest::RequestBuilder, Option<RejectedRequestCredentials>)> {
        Ok((req, None))
    }

    /// Keep the signing identity with the response, including raw responses
    /// passed to the crate-visible response handlers by other modules.
    #[cfg(feature = "authentication")]
    fn attach_request_credentials(
        &self,
        mut resp: reqwest::Response,
        credentials: Option<RejectedRequestCredentials>,
    ) -> reqwest::Response {
        if resp.status() == StatusCode::UNAUTHORIZED
            && same_origin(resp.url().as_str(), &self.base_url)
            && let Some(credentials) = credentials
        {
            resp.extensions_mut().insert(credentials);
        }
        resp
    }

    #[cfg(not(feature = "authentication"))]
    fn attach_request_credentials(
        &self,
        resp: reqwest::Response,
        _credentials: Option<RejectedRequestCredentials>,
    ) -> reqwest::Response {
        resp
    }

    #[cfg(feature = "authentication")]
    async fn note_unauthorized(&self, credentials: Option<RejectedRequestCredentials>, body: &str) {
        if let (Some(session), Some(credentials)) = (&self.hardware, credentials)
            && is_rejected_token_message(body)
        {
            // Local invalidation and blacklisting precede persistent cleanup.
            // A keyring failure must not hide Launchpad's rejection; explicit
            // cache-clearing operations still report their own errors.
            let _ = session
                .invalidate_rejected_access_token(&credentials.0)
                .await;
        }
    }

    #[cfg(not(feature = "authentication"))]
    async fn note_unauthorized(
        &self,
        _credentials: Option<RejectedRequestCredentials>,
        _body: &str,
    ) {
    }

    /// Whether `error` reports a rejected hardware-bound access token.
    fn hardware_token_rejected(error: &LpError) -> bool {
        matches!(error, LpError::Api { status: 401, message }
            if is_rejected_token_message(message))
    }

    // -----------------------------------------------------------------------
    // Retry helper
    // -----------------------------------------------------------------------

    /// Send a request, retrying on 429 and 5xx responses up to `max_retries`
    /// times with exponential backoff.
    ///
    /// For 429 responses, `Retry-After` can specify delay-seconds or an
    /// HTTP-date. Future dates wait until that date unless the delay exceeds
    /// `max_retry_after` (`Some(DEFAULT_MAX_RETRY_AFTER)` by default) or
    /// overflows the runtime timer, in which case retries stop immediately and
    /// the final 429 response is returned so callers receive [`LpError::RateLimit`]
    /// with the server's `retry_after_secs`. Current/past dates do not wait.
    /// Missing, invalid or unrepresentable hints use the current backoff
    /// (which starts at `initial_retry_delay_ms`, doubles after each
    /// unsuccessful attempt, and is clamped per attempt to `max_retry_after`).
    /// 5xx responses continue to use the clamped exponential backoff.
    ///
    /// Returns the final `reqwest::Response` (which may still carry a 429 or
    /// 5xx status if all retries were exhausted).  Transport-level errors
    /// (`reqwest::Error`) are returned immediately without retry.
    async fn send_with_retry(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> reqwest::Result<reqwest::Response> {
        let mut delay_ms = self.initial_retry_delay_ms;
        let mut current = builder;
        let mut retries_left = self.max_retries;

        loop {
            // Clone the builder before sending so we can retry if needed.
            let (to_send, saved) = if retries_left > 0 {
                match current.try_clone() {
                    Some(clone) => (current, Some(clone)),
                    // Body is not cloneable (e.g. streaming); skip retry.
                    None => (current, None),
                }
            } else {
                (current, None)
            };

            let resp = to_send.send().await?;
            let status = resp.status();

            if let Some(next) = saved
                && (status.as_u16() == 429 || status.is_server_error())
                && let Some(sleep_for) = calculate_retry_delay(
                    status,
                    resp.headers(),
                    Duration::from_millis(delay_ms),
                    self.max_retry_after,
                    SystemTime::now(),
                )
            {
                tokio::time::sleep(sleep_for).await;
                delay_ms = delay_ms.saturating_mul(2);
                retries_left -= 1;
                current = next;
                continue;
            }

            return Ok(resp);
        }
    }

    // -----------------------------------------------------------------------
    // Response handling
    // -----------------------------------------------------------------------

    pub(crate) async fn handle_response<T: DeserializeOwned>(
        &self,
        mut resp: reqwest::Response,
    ) -> Result<T> {
        let status = resp.status();
        if status == StatusCode::UNAUTHORIZED {
            let credentials = resp.extensions_mut().remove::<RejectedRequestCredentials>();
            // Read the response body so the exact Launchpad error message is
            // surfaced to the user rather than a generic string.
            let body = resp
                .text()
                .await
                .unwrap_or_else(|_| "(could not read response body)".to_string());
            self.note_unauthorized(credentials, &body).await;
            return Err(LpError::Api {
                status: 401,
                message: body,
            });
        }
        if status == StatusCode::FORBIDDEN {
            let body = resp
                .text()
                .await
                .unwrap_or_else(|_| "(could not read response body)".to_string());
            return Err(LpError::Api {
                status: 403,
                message: format!(
                    "Permission denied. Verify your Launchpad account has the \
                     required permissions. {body}"
                ),
            });
        }
        if status == StatusCode::NOT_FOUND {
            return Err(not_found_error(resp).await);
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after = retry_after_seconds(resp.headers(), SystemTime::now());
            return Err(LpError::RateLimit {
                retry_after_secs: retry_after,
            });
        }
        if status == StatusCode::PRECONDITION_FAILED {
            return Err(LpError::Api {
                status: 412,
                message: "Precondition failed: the resource was modified by another \
                          client since it was last fetched. Retry the operation to \
                          apply your change to the current version."
                    .to_string(),
            });
        }
        if !status.is_success() {
            let code = status.as_u16();
            let message = resp.text().await.unwrap_or_else(|_| status.to_string());
            return Err(LpError::Api {
                status: code,
                message,
            });
        }

        let bytes = resp.bytes().await?;
        serde_json::from_slice(&bytes).map_err(LpError::Json)
    }

    /// Like [`handle_response`] but discards the response body on success.
    ///
    /// Used for operations that return `201 Created` with no JSON body.
    #[cfg(feature = "authentication")]
    async fn handle_response_ok(&self, mut resp: reqwest::Response) -> Result<()> {
        let status = resp.status();
        if status == StatusCode::UNAUTHORIZED {
            let credentials = resp.extensions_mut().remove::<RejectedRequestCredentials>();
            let body = resp
                .text()
                .await
                .unwrap_or_else(|_| "(could not read response body)".to_string());
            self.note_unauthorized(credentials, &body).await;
            return Err(LpError::Api {
                status: 401,
                message: body,
            });
        }
        if status == StatusCode::FORBIDDEN {
            let body = resp
                .text()
                .await
                .unwrap_or_else(|_| "(could not read response body)".to_string());
            return Err(LpError::Api {
                status: 403,
                message: format!(
                    "Permission denied. Verify your Launchpad account has the \
                     required permissions. {body}"
                ),
            });
        }
        if status == StatusCode::NOT_FOUND {
            return Err(not_found_error(resp).await);
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after = retry_after_seconds(resp.headers(), SystemTime::now());
            return Err(LpError::RateLimit {
                retry_after_secs: retry_after,
            });
        }
        if status == StatusCode::PRECONDITION_FAILED {
            return Err(LpError::Api {
                status: 412,
                message: "Precondition failed: the resource was modified by another \
                          client since it was last fetched. Retry the operation to \
                          apply your change to the current version."
                    .to_string(),
            });
        }
        if !status.is_success() {
            let code = status.as_u16();
            let message = resp.text().await.unwrap_or_else(|_| status.to_string());
            return Err(LpError::Api {
                status: code,
                message,
            });
        }
        Ok(())
    }

    /// Like [`handle_response_ok`] but returns the `Location` header value on
    /// success.
    ///
    /// Callers fetch the returned location with this client, which signs
    /// requests with any stored credentials. The location is therefore
    /// resolved against the response URL and rejected unless it is on the
    /// configured API origin (exact scheme, host and effective port), so a
    /// foreign `Location` can never receive Launchpad credentials.
    ///
    /// # Errors
    ///
    /// Besides HTTP status errors, returns [`LpError::Partial`] when a
    /// successful response has no valid `Location` header, or when the
    /// location is outside the configured API origin. The mutation may
    /// already have succeeded.
    #[cfg(feature = "authentication")]
    pub(crate) async fn handle_created_location(
        &self,
        mut resp: reqwest::Response,
    ) -> Result<String> {
        let status = resp.status();
        if status == StatusCode::UNAUTHORIZED {
            let credentials = resp.extensions_mut().remove::<RejectedRequestCredentials>();
            let body = resp
                .text()
                .await
                .unwrap_or_else(|_| "(could not read response body)".to_string());
            self.note_unauthorized(credentials, &body).await;
            return Err(LpError::Api {
                status: 401,
                message: body,
            });
        }
        if status == StatusCode::FORBIDDEN {
            let body = resp
                .text()
                .await
                .unwrap_or_else(|_| "(could not read response body)".to_string());
            return Err(LpError::Api {
                status: 403,
                message: format!(
                    "Permission denied. Verify your Launchpad account has the \
                     required permissions. {body}"
                ),
            });
        }
        if status == StatusCode::NOT_FOUND {
            return Err(not_found_error(resp).await);
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after = retry_after_seconds(resp.headers(), SystemTime::now());
            return Err(LpError::RateLimit {
                retry_after_secs: retry_after,
            });
        }
        if !status.is_success() {
            let code = status.as_u16();
            let message = resp.text().await.unwrap_or_else(|_| status.to_string());
            return Err(LpError::Api {
                status: code,
                message,
            });
        }

        let location = resp
            .headers()
            .get(LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| {
                LpError::Partial(
                    "Launchpad response did not include a valid Location header. The \
                     request may already have succeeded; verify the result on Launchpad \
                     before retrying."
                        .to_string(),
                )
            })?;

        self.trusted_created_location(resp.url(), location)
    }

    /// Resolve a created-resource `location` against the URL of the response
    /// that carried it, and require the result to be on the configured API
    /// origin before any caller fetches it with credentials.
    #[cfg(feature = "authentication")]
    fn trusted_created_location(&self, response_url: &url::Url, location: &str) -> Result<String> {
        let resolved = response_url
            .join(location)
            .ok()
            .filter(|resolved| same_origin(resolved.as_str(), &self.base_url));
        resolved.map(String::from).ok_or_else(|| {
            let api_origin = url::Url::parse(&self.base_url)
                .map(|base| base.origin().ascii_serialization())
                .unwrap_or_else(|_| self.base_url.clone());
            LpError::Partial(format!(
                "Launchpad reported the created resource at '{location}', which is not \
                 on the configured API origin '{api_origin}'. It was not fetched, \
                 because requests from this client carry Launchpad credentials. The \
                 request may already have succeeded; verify the result on Launchpad \
                 before retrying."
            ))
        })
    }

    // -----------------------------------------------------------------------
    // File download
    // -----------------------------------------------------------------------

    /// Download a file from `url` and write it to `dest`, returning the number
    /// of bytes written.
    ///
    /// The request is authenticated when credentials are present on the client.
    /// Launchpad librarian URLs (which are typically public) will be followed
    /// through redirects automatically by the underlying HTTP client.
    ///
    /// This method streams the response body to disk in chunks rather than
    /// buffering the entire file in memory, which avoids timeout errors on
    /// large files.
    pub async fn download_to_file(&self, url: &str, dest: &std::path::Path) -> Result<u64> {
        self.download_to_file_with_progress(url, dest, |_, _| {})
            .await
    }

    /// Download a file from `url` into `dest`, reporting progress via a callback.
    ///
    /// The callback `on_progress` is invoked with `(bytes_downloaded_so_far, total_size)`.
    /// `total_size` is `None` if the server did not provide a `Content-Length` header.
    ///
    /// Use [`crate::download::MilestoneProgress`] to report at fixed byte milestones.
    ///
    /// Returns the total number of bytes written to `dest`.
    pub async fn download_to_file_with_progress<F>(
        &self,
        url: &str,
        dest: &std::path::Path,
        on_progress: F,
    ) -> Result<u64>
    where
        F: FnMut(u64, Option<u64>),
    {
        let download_client = reqwest::Client::builder()
            .user_agent(concat!("lpcli/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(std::time::Duration::from_secs(30))
            .read_timeout(std::time::Duration::from_secs(300))
            .redirect(redirect_policy(Some(&self.base_url)))
            .build()
            .map_err(|e| LpError::Other(format!("Failed to build download client: {e}")))?;

        let req = download_client.get(url);

        let (req, credentials) = self.authorize_request(req, url).await?;

        let safe_url = crate::download::redact_url_for_display(url);
        let resp = req.send().await.map_err(|e| {
            if e.is_timeout() {
                LpError::Timeout(format!("Connection timed out downloading {safe_url}: {e}"))
            } else if e.is_connect() {
                LpError::Connect(format!("Connection failed downloading {safe_url}: {e}"))
            } else {
                LpError::Http(e)
            }
        })?;

        let mut resp = self.attach_request_credentials(resp, credentials);
        let status = resp.status();

        if !status.is_success() {
            let code = status.as_u16();
            let credentials = resp.extensions_mut().remove::<RejectedRequestCredentials>();
            let body = resp
                .text()
                .await
                .unwrap_or_else(|_| "(could not read body)".to_string());
            self.note_unauthorized(credentials, &body).await;
            return Err(LpError::Api {
                status: code,
                message: format!("Failed to download {safe_url}: HTTP {code} — {body}"),
            });
        }

        stream_response_to_file(resp, &safe_url, dest, false, on_progress).await
    }

    /// Validate that `url` is a trusted Launchpad or Librarian URL suitable for
    /// unauthenticated public text or log downloads.
    pub(crate) fn validate_public_url(&self, url: &str) -> Result<url::Url> {
        let parsed = url::Url::parse(url)?;
        if !is_trusted_public_text_url(&parsed, &self.base_url) {
            return Err(LpError::Other(format!(
                "Refusing to access untrusted public URL: {}",
                crate::download::redact_url_for_display(url)
            )));
        }
        Ok(parsed)
    }

    /// Download a public file from a Launchpad or Librarian URL into `dest`
    /// without attaching OAuth or hardware-bound credentials.
    ///
    /// Both the initial URL and any redirect hops are restricted to HTTPS URLs
    /// under `launchpad.net` or `launchpadlibrarian.net`, or the client's
    /// configured `base_url` origin (for local test servers). Creates `dest`
    /// exclusively (`create_new(true)`) so existing files and symlinks are not
    /// overwritten or followed, and removes any partial file it created if the
    /// transfer fails. Invokes `on_progress` with
    /// `(bytes_downloaded_so_far, total_size)`.
    ///
    /// Use [`crate::download::MilestoneProgress`] to report at fixed byte milestones.
    pub async fn download_public_to_file_with_progress<F>(
        &self,
        url: &str,
        dest: &std::path::Path,
        on_progress: F,
    ) -> Result<u64>
    where
        F: FnMut(u64, Option<u64>),
    {
        let parsed = self.validate_public_url(url)?;
        let safe_url = crate::download::redact_url_for_display(url);
        let download_client = reqwest::Client::builder()
            .user_agent(concat!("lpcli/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(300))
            .redirect(public_trusted_redirect_policy(&self.base_url))
            .build()
            .map_err(|e| LpError::Other(format!("Failed to build download client: {e}")))?;

        let req = download_client.get(parsed);
        let resp = self.send_with_retry(req).await.map_err(|e| {
            if e.is_timeout() {
                LpError::Timeout(format!("Connection timed out downloading {safe_url}: {e}"))
            } else if e.is_connect() {
                LpError::Connect(format!("Connection failed downloading {safe_url}: {e}"))
            } else {
                LpError::Http(e)
            }
        })?;

        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            return Err(LpError::NotFound(NOT_FOUND_MESSAGE.to_string()));
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after = retry_after_seconds(resp.headers(), SystemTime::now());
            return Err(LpError::RateLimit {
                retry_after_secs: retry_after,
            });
        }
        if !status.is_success() {
            let code = status.as_u16();
            let body = resp
                .text()
                .await
                .unwrap_or_else(|_| "(could not read body)".to_string());
            return Err(LpError::Api {
                status: code,
                message: format!("Failed to download {safe_url}: HTTP {code} — {body}"),
            });
        }

        stream_response_to_file(resp, &safe_url, dest, true, on_progress).await
    }

    /// Perform an authenticated GET against an absolute URL and return the
    /// JSON response body as a `Vec<String>`.
    ///
    /// Use this for Launchpad custom GET methods that return a JSON list of
    /// strings (e.g. `sourceFileUrls`, `binaryFileUrls`).
    pub async fn get_url_string_list(&self, url: &str) -> Result<Vec<String>> {
        self.get_url(url).await
    }

    /// Fetch public text content from a Launchpad or Librarian URL without
    /// attaching OAuth or hardware-bound credentials.
    ///
    /// Both the initial URL and any redirect hops are restricted to HTTPS URLs
    /// under `launchpad.net` or `launchpadlibrarian.net`, or the client's
    /// configured `base_url` origin (for local test servers). Response bodies
    /// are capped at 16 MiB and decoded lossily if non-UTF-8 bytes appear.
    ///
    /// # Errors
    ///
    /// Returns [`LpError::Url`] on malformed URLs, [`LpError::NotFound`] on HTTP
    /// 404, [`LpError::RateLimit`] on HTTP 429, [`LpError::Timeout`] on request or
    /// stream timeout, [`LpError::Api`] on other non-success status codes, or
    /// [`LpError::Other`] when the URL/redirect target is untrusted or the
    /// response exceeds the size limit.
    pub async fn get_public_text_url(&self, url: &str) -> Result<String> {
        self.get_public_text_url_with_limit(url, MAX_PUBLIC_TEXT_BYTES)
            .await
    }

    async fn get_public_text_url_with_limit(&self, url: &str, max_bytes: usize) -> Result<String> {
        self.get_public_text_url_with_options(url, max_bytes, PUBLIC_TEXT_TIMEOUT)
            .await
    }

    async fn get_public_text_url_with_options(
        &self,
        url: &str,
        max_bytes: usize,
        timeout: Duration,
    ) -> Result<String> {
        let parsed = url::Url::parse(url)?;
        if !is_trusted_public_text_url(&parsed, &self.base_url) {
            return Err(LpError::Other(format!(
                "Refusing to fetch untrusted public text URL: {}",
                crate::download::redact_url_for_display(url)
            )));
        }
        let http = public_text_http_client(&self.base_url, timeout)?;
        let req = http.get(parsed);
        let resp = self.send_with_retry(req).await?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            return Err(LpError::NotFound(NOT_FOUND_MESSAGE.to_string()));
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after = retry_after_seconds(resp.headers(), SystemTime::now());
            return Err(LpError::RateLimit {
                retry_after_secs: retry_after,
            });
        }
        if !status.is_success() {
            let code = status.as_u16();
            let message = resp.text().await.unwrap_or_else(|_| status.to_string());
            return Err(LpError::Api {
                status: code,
                message,
            });
        }
        if resp
            .content_length()
            .is_some_and(|len| len > max_bytes as u64)
        {
            return Err(LpError::Other(format!(
                "Public text response exceeds maximum size ({max_bytes} bytes)."
            )));
        }

        let buf = tokio::time::timeout(timeout, async {
            let mut buf = Vec::new();
            let mut stream = resp.bytes_stream();
            use futures_util::StreamExt;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk?;
                if buf.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(LpError::Other(format!(
                        "Public text response exceeds maximum size ({max_bytes} bytes)."
                    )));
                }
                buf.extend_from_slice(&chunk);
            }
            Ok(buf)
        })
        .await
        .map_err(|_| {
            LpError::Timeout(format!(
                "Timed out reading public text from {}",
                crate::download::redact_url_for_display(url)
            ))
        })??;

        Ok(match String::from_utf8(buf) {
            Ok(text) => text,
            Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
        })
    }

    /// Perform an authenticated multipart POST and return the `Location`
    /// header from a `201 Created` response.
    ///
    /// Used for Launchpad operations that accept file uploads (e.g.
    /// `addAttachment`).
    #[cfg(feature = "authentication")]
    #[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
    pub async fn post_multipart_created_location(
        &self,
        path: &str,
        form: reqwest::multipart::Form,
    ) -> Result<String> {
        let url = self.url(path);
        let req = self
            .http
            .post(&url)
            .header("Accept", "application/json")
            .multipart(form);

        let (req, credentials) = self.authorize_request(req, &url).await?;

        let resp = self.send_with_retry(req).await?;
        let resp = self.attach_request_credentials(resp, credentials);
        self.handle_created_location(resp).await
    }

    /// Resolve a redirect URL without following it.
    ///
    /// Sends an authenticated GET with redirect policy set to `none` and
    /// returns the `Location` header value from a 3xx response.  Returns
    /// `None` if the response is not a redirect or lacks a `Location` header.
    /// A rejected hardware-bound access token returns the original 401 error.
    pub async fn resolve_redirect(&self, url: &str) -> Result<Option<String>> {
        let no_redirect_client = reqwest::Client::builder()
            .user_agent(concat!("lpcli/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| LpError::Other(format!("Failed to build HTTP client: {e}")))?;

        let req = no_redirect_client
            .get(url)
            .header("Accept", "application/json");

        let (req, credentials) = self.authorize_request(req, url).await?;

        let resp = req.send().await?;
        let mut resp = self.attach_request_credentials(resp, credentials);

        if resp.status() == StatusCode::UNAUTHORIZED {
            let credentials = resp.extensions_mut().remove::<RejectedRequestCredentials>();
            let body = resp.text().await.unwrap_or_default();
            let rejected = credentials.is_some() && is_rejected_token_message(&body);
            self.note_unauthorized(credentials, &body).await;
            return if rejected {
                Err(LpError::Api {
                    status: 401,
                    message: body,
                })
            } else {
                Ok(None)
            };
        }
        if resp.status().is_redirection() {
            let location = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            Ok(location)
        } else {
            Ok(None)
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Percent-encode a string for use as a URL path segment or query parameter value.
///
/// Exported so that library modules can produce safe URLs without a separate
/// dependency on `url::form_urlencoded`.
pub fn urlenc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// Parse RFC 9110 Retry-After advice, using an explicit clock for date math.
/// Unrepresentable delays are rejected rather than overflowing a deadline.
fn parse_retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim_matches([' ', '\t']);
    let delay = if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        Duration::from_secs(value.parse().ok()?)
    } else {
        httpdate::parse_http_date(value)
            .ok()?
            .duration_since(now)
            .unwrap_or(Duration::ZERO)
    };
    now.checked_add(delay)?;
    Some(delay)
}

/// Extract and parse the `Retry-After` header from `headers` into a wait
/// [`Duration`] relative to `now`.
///
/// Returns `None` if the header is missing, contains non-ASCII bytes, or does
/// not contain a valid, representable RFC 9110 `Retry-After` value.
fn parse_retry_after_header(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    parse_retry_after(headers.get(RETRY_AFTER)?.to_str().ok()?, now)
}

/// Calculate the duration to wait before the next retry attempt, or `None` when
/// automatic retries should stop immediately.
///
/// For `429 Too Many Requests` responses, a valid `Retry-After` header delay
/// takes precedence over `backoff` when it does not exceed `max_retry_after`
/// and can be scheduled by the Tokio timer. If the server's `Retry-After`
/// delay exceeds `max_retry_after` (or overflows the timer), returns `None`
/// so [`LaunchpadClient::send_with_retry`] fails fast instead of sleeping
/// longer than the cap or retrying earlier than the server requested.
/// All other retryable statuses (such as `5xx` server errors), or responses
/// without a usable `Retry-After` header, fall back to `backoff` clamped to
/// `max_retry_after` (or `None` if that overflows the timer).
fn calculate_retry_delay(
    status: StatusCode,
    headers: &HeaderMap,
    backoff: Duration,
    max_retry_after: Option<Duration>,
    now: SystemTime,
) -> Option<Duration> {
    let capped_backoff = || {
        let clamped = max_retry_after.map_or(backoff, |max| backoff.min(max));
        tokio::time::Instant::now()
            .checked_add(clamped)
            .map(|_| clamped)
    };
    if status == StatusCode::TOO_MANY_REQUESTS {
        match parse_retry_after_header(headers, now) {
            Some(delay) => {
                if max_retry_after.is_some_and(|max| delay > max) {
                    return None;
                }
                tokio::time::Instant::now()
                    .checked_add(delay)
                    .map(|_| delay)
            }
            None => capped_backoff(),
        }
    } else {
        capped_backoff()
    }
}

/// RateLimit exposes whole seconds; round up so its advice never retries early.
fn retry_after_seconds(headers: &HeaderMap, now: SystemTime) -> Option<u64> {
    parse_retry_after_header(headers, now).map(|delay| {
        delay
            .as_secs()
            .saturating_add(u64::from(delay.subsec_nanos() != 0))
    })
}

/// Whether a 401 response body says that the access token itself was
/// rejected (as opposed to, say, a missing permission).
fn is_rejected_token_message(body: &str) -> bool {
    body.starts_with("Expired token") || body.starts_with("Unknown access token")
}

/// Whether `url` has the same scheme, host and port as `base`.
fn same_origin(url: &str, base: &str) -> bool {
    match (url::Url::parse(url), url::Url::parse(base)) {
        (Ok(a), Ok(b)) => {
            a.scheme() == b.scheme()
                && a.host_str() == b.host_str()
                && a.port_or_known_default() == b.port_or_known_default()
        }
        _ => false,
    }
}

fn is_trusted_public_text_url(url: &url::Url, base_url: &str) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if same_origin(url.as_str(), base_url) {
        return true;
    }
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.');
    ["launchpad.net", "launchpadlibrarian.net"]
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

fn public_trusted_redirect_policy(base_url: &str) -> reqwest::redirect::Policy {
    let trusted_base = base_url.to_string();
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.error("too many redirects");
        }
        if !is_trusted_public_text_url(attempt.url(), &trusted_base) {
            return attempt.error("refusing redirect to untrusted host");
        }
        attempt.follow()
    })
}

fn public_text_http_client(base_url: &str, timeout: Duration) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(concat!("lpcli/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .timeout(timeout)
        .redirect(public_trusted_redirect_policy(base_url))
        .build()
        .map_err(|e| LpError::Other(format!("Failed to build HTTP client: {e}")))
}

async fn stream_response_to_file<F>(
    resp: reqwest::Response,
    safe_url: &str,
    dest: &std::path::Path,
    create_new: bool,
    mut on_progress: F,
) -> Result<u64>
where
    F: FnMut(u64, Option<u64>),
{
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;

    let content_length = resp.content_length();
    let mut file = if create_new {
        tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)
            .await
    } else {
        tokio::fs::File::create(dest).await
    }
    .map_err(|e| {
        LpError::Io(std::io::Error::new(
            e.kind(),
            format!("Failed to create file '{}': {e}", dest.display()),
        ))
    })?;

    let result: Result<u64> = async {
        let mut total_bytes: u64 = 0;
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| {
                LpError::Other(format!(
                    "Network error while downloading '{}': {e}",
                    dest.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| safe_url.to_string()),
                ))
            })?;
            file.write_all(&chunk).await.map_err(|e| {
                LpError::Io(std::io::Error::new(
                    e.kind(),
                    format!("Failed to write to '{}': {e}", dest.display()),
                ))
            })?;
            total_bytes += chunk.len() as u64;
            on_progress(total_bytes, content_length);
        }

        file.flush().await.map_err(|e| {
            LpError::Io(std::io::Error::new(
                e.kind(),
                format!("Failed to flush file '{}': {e}", dest.display()),
            ))
        })?;

        Ok(total_bytes)
    }
    .await;

    if result.is_err() {
        drop(file);
        let _ = tokio::fs::remove_file(dest).await;
    }

    result
}

/// Encode a slice of key-value tuples as URL form-encoded data, allowing
/// repeated keys (which `HashMap` cannot represent).
#[cfg(feature = "authentication")]
fn encode_pairs(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(k, v)| {
            let ek: String = url::form_urlencoded::byte_serialize(k.as_bytes()).collect();
            let ev: String = url::form_urlencoded::byte_serialize(v.as_bytes()).collect();
            format!("{ek}={ev}")
        })
        .collect::<Vec<_>>()
        .join("&")
}

// ---------------------------------------------------------------------------
// Pagination helpers
// ---------------------------------------------------------------------------

/// A typed Launchpad value together with the exact JSON it was decoded from.
///
/// The typed `value` keeps only the fields lpcli models, and re-encoding it
/// could change Launchpad's representation. `raw` is the unmodified JSON
/// (field names, `null`s, links and values), for output that must match
/// Launchpad's own representation.
#[derive(Debug, Clone, PartialEq)]
pub struct Raw<T> {
    /// The decoded value.
    pub value: T,
    /// The JSON exactly as Launchpad returned it.
    pub raw: serde_json::Value,
}

impl<T: DeserializeOwned> Raw<T> {
    /// Decode `raw` into `T`, keeping the original JSON alongside it.
    ///
    /// # Errors
    ///
    /// Returns [`LpError::Json`] if `raw` does not match `T`.
    pub fn from_value(raw: serde_json::Value) -> Result<Self> {
        let value = T::deserialize(&raw)?;
        Ok(Self { value, raw })
    }
}

/// A generic Launchpad collection response.
#[derive(Debug, serde::Deserialize)]
pub struct Collection<T> {
    /// The items in this page of results.
    pub entries: Vec<T>,
    /// URL of the next page, if any.
    pub next_collection_link: Option<String>,
    /// Total number of items across all pages.
    pub total_size: Option<u64>,
}

impl<T: DeserializeOwned + std::fmt::Debug> Collection<T> {
    /// Fetch all pages, returning the complete list of entries.
    ///
    /// Use this for queries where the full result set is required (e.g. listing
    /// all milestones or team members). For user-facing searches that include a
    /// `ws.size=N` page-size limit, use [`Self::fetch_page()`] instead to avoid
    /// exhausting all pages when only the first is needed.
    pub async fn fetch_all(client: &LaunchpadClient, first_url: &str) -> Result<Vec<T>> {
        let mut results = Vec::new();
        let mut url = first_url.to_string();
        loop {
            let page: Collection<T> = client.get_url(&url).await?;
            results.extend(page.entries);
            match page.next_collection_link {
                Some(next) => {
                    client.ensure_same_api_origin(&next, "next_collection_link")?;
                    url = next;
                }
                None => break,
            }
        }
        Ok(results)
    }

    /// Fetch a single page of results without following pagination links.
    ///
    /// Use this when the URL already contains a `ws.size=N` page-size limit
    /// (e.g. user-facing searches that should respect a `--limit` flag).
    /// Unlike [`Self::fetch_all()`], this makes exactly one HTTP request and returns
    /// only the entries on that page.
    pub async fn fetch_page(client: &LaunchpadClient, url: &str) -> Result<Vec<T>> {
        let page: Collection<T> = client.get_url(url).await?;
        Ok(page.entries)
    }

    /// Fetch every page and return Launchpad's collection shape with exact
    /// entries.
    ///
    /// The first page's `total_size` or `total_size_link` is passed through.
    /// `next_collection_link` is omitted because every page was fetched.
    pub async fn fetch_all_raw(client: &LaunchpadClient, first_url: &str) -> Result<Raw<Vec<T>>> {
        let first: Raw<Collection<serde_json::Value>> = client.get_url_raw(first_url).await?;
        let mut raw_entries = first.value.entries;
        let mut next = first.value.next_collection_link;
        while let Some(url) = next {
            client.ensure_same_api_origin(&url, "next_collection_link")?;
            let page: Collection<serde_json::Value> = client.get_url(&url).await?;
            raw_entries.extend(page.entries);
            next = page.next_collection_link;
        }
        let value = raw_entries
            .iter()
            .map(T::deserialize)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut raw = serde_json::Map::new();
        for key in ["total_size", "total_size_link"] {
            if let Some(field) = first.raw.get(key) {
                raw.insert(key.into(), field.clone());
            }
        }
        raw.insert("start".into(), 0.into());
        raw.insert("entries".into(), raw_entries.into());
        Ok(Raw {
            value,
            raw: raw.into(),
        })
    }

    /// Like [`Self::fetch_page()`], but return the whole page, together with
    /// the exact JSON Launchpad returned for it (including `total_size`,
    /// `total_size_link`, `start` and `next_collection_link`, when present).
    pub async fn fetch_page_raw(client: &LaunchpadClient, url: &str) -> Result<Raw<Self>> {
        client.get_url_raw(url).await
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) fn test_client_with_optional_auth(
    base_url: impl Into<String>,
    _token: &str,
    _secret: &str,
) -> LaunchpadClient {
    #[cfg(feature = "authentication")]
    let client = LaunchpadClient::new(Some(Credentials::new("lpcli", _token, _secret)));
    #[cfg(not(feature = "authentication"))]
    let client = LaunchpadClient::anonymous();
    client.with_base_url(base_url)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "authentication")]
    use std::sync::atomic::{AtomicBool, Ordering};

    use httpmock::Method::GET;
    #[cfg(feature = "authentication")]
    use httpmock::Method::{DELETE, PATCH, POST};
    use httpmock::MockServer;

    #[cfg(feature = "authentication")]
    #[derive(Debug, Default)]
    struct TestSessionState {
        current: Option<Credentials>,
        minted: usize,
        rejected: Vec<Credentials>,
    }

    #[cfg(feature = "authentication")]
    #[derive(Debug, Default)]
    pub(super) struct TestHardwareSession {
        state: tokio::sync::Mutex<TestSessionState>,
        fail_invalidation: AtomicBool,
    }

    #[cfg(feature = "authentication")]
    impl TestHardwareSession {
        pub(super) async fn access_credentials(&self) -> Result<Credentials> {
            let mut state = self.state.lock().await;
            if let Some(credentials) = &state.current {
                return Ok(credentials.clone());
            }
            state.minted += 1;
            let credentials =
                Credentials::new("test-consumer", format!("token{}", state.minted), "secret");
            state.current = Some(credentials.clone());
            Ok(credentials)
        }

        pub(super) async fn invalidate_rejected_access_token(
            &self,
            credentials: &Credentials,
        ) -> Result<bool> {
            let mut state = self.state.lock().await;
            state.rejected.push(credentials.clone());
            let matches = state.current.as_ref() == Some(credentials);
            if matches {
                state.current = None;
            }
            if self.fail_invalidation.load(Ordering::SeqCst) {
                return Err(LpError::Keyring("test deletion failure".into()));
            }
            Ok(matches)
        }
    }

    #[cfg(feature = "authentication")]
    fn test_hardware_client(base: &str) -> (LaunchpadClient, Arc<TestHardwareSession>) {
        let session = Arc::new(TestHardwareSession::default());
        let mut client = LaunchpadClient::new(None).with_base_url(base);
        client.hardware = Some(HardwareSession::Test(session.clone()));
        (client, session)
    }

    #[cfg(feature = "authentication")]
    fn token_header(token: &str) -> String {
        format!(r#"oauth_token="{token}""#)
    }

    const HTTP_DATE: &str = "Sun, 06 Nov 1994 08:49:37 GMT";

    fn date() -> SystemTime {
        httpdate::parse_http_date(HTTP_DATE).unwrap()
    }

    fn retry_headers(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, value.parse().unwrap());
        headers
    }

    #[test]
    fn retry_after_parses_integer_seconds() {
        for (value, secs) in [("0", 0), ("120", 120), ("0012", 12), (" \t12\t ", 12)] {
            assert_eq!(
                parse_retry_after(value, date()),
                Some(Duration::from_secs(secs))
            );
        }
    }

    #[test]
    fn retry_after_accepts_all_http_date_formats() {
        let now = date() - Duration::from_secs(120);
        for value in [
            HTTP_DATE,
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
        ] {
            assert_eq!(
                parse_retry_after(value, now),
                Some(Duration::from_secs(120))
            );
        }
        assert_eq!(
            parse_retry_after(&format!(" \t{HTTP_DATE}\t "), now),
            Some(Duration::from_secs(120))
        );
    }

    #[test]
    fn retry_after_past_and_current_dates_are_zero() {
        assert_eq!(parse_retry_after(HTTP_DATE, date()), Some(Duration::ZERO));
        assert_eq!(
            parse_retry_after(HTTP_DATE, date() + Duration::from_secs(1)),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn retry_after_preserves_fractional_delay_and_rounds_up_for_errors() {
        let now = date() - Duration::from_millis(1250);
        let headers = retry_headers(HTTP_DATE);
        assert_eq!(
            parse_retry_after_header(&headers, now),
            Some(Duration::from_millis(1250))
        );
        assert_eq!(retry_after_seconds(&headers, now), Some(2));
        assert_eq!(retry_after_seconds(&headers, date()), Some(0));
        assert_eq!(retry_after_seconds(&retry_headers("120"), now), Some(120));
        assert_eq!(
            retry_after_seconds(&headers, date() - Duration::from_millis(1)),
            Some(1)
        );
    }

    #[test]
    fn retry_after_rejects_invalid_and_unrepresentable_values() {
        for value in [
            "",
            " ",
            "-1",
            "+1",
            "1.5",
            "١٢",
            "１２",
            "12 seconds",
            "not a date",
            "Sun, 32 Nov 1994 08:49:37 GMT",
            "18446744073709551616",
            "18446744073709551615",
        ] {
            assert_eq!(parse_retry_after(value, date()), None, "{value}");
        }
        assert_eq!(retry_after_seconds(&HeaderMap::new(), date()), None);
        let mut headers = HeaderMap::new();
        headers.insert(
            RETRY_AFTER,
            reqwest::header::HeaderValue::from_bytes(b"\xff").unwrap(),
        );
        assert_eq!(parse_retry_after_header(&headers, date()), None);
        headers.insert(
            RETRY_AFTER,
            reqwest::header::HeaderValue::from_bytes("１２".as_bytes()).unwrap(),
        );
        assert_eq!(parse_retry_after_header(&headers, date()), None);
    }

    #[test]
    fn default_max_retry_after_is_five_minutes_and_configurable() {
        assert_eq!(DEFAULT_MAX_RETRY_AFTER, Duration::from_secs(300));
        let default_client = LaunchpadClient::anonymous();
        assert_eq!(
            default_client.max_retry_after,
            Some(DEFAULT_MAX_RETRY_AFTER)
        );
        let custom_client = default_client
            .clone()
            .with_max_retry_after(Some(Duration::from_secs(30)));
        assert_eq!(custom_client.max_retry_after, Some(Duration::from_secs(30)));
        let unbounded_client = custom_client.with_max_retry_after(None);
        assert_eq!(unbounded_client.max_retry_after, None);
    }

    #[test]
    fn calculate_retry_delay_uses_backoff_only_without_usable_429_advice() {
        let backoff = Duration::from_millis(100);
        let default_cap = Some(DEFAULT_MAX_RETRY_AFTER);
        for headers in [
            HeaderMap::new(),
            retry_headers("invalid"),
            retry_headers("18446744073709551615"),
        ] {
            assert_eq!(
                calculate_retry_delay(
                    StatusCode::TOO_MANY_REQUESTS,
                    &headers,
                    backoff,
                    default_cap,
                    date(),
                ),
                Some(backoff)
            );
            assert_eq!(
                calculate_retry_delay(
                    StatusCode::TOO_MANY_REQUESTS,
                    &headers,
                    backoff,
                    Some(Duration::ZERO),
                    date(),
                ),
                Some(Duration::ZERO)
            );
        }
        assert_eq!(
            calculate_retry_delay(
                StatusCode::TOO_MANY_REQUESTS,
                &retry_headers(HTTP_DATE),
                backoff,
                default_cap,
                date(),
            ),
            Some(Duration::ZERO)
        );
        // HTTP-date parsing does not broaden which statuses honor Retry-After.
        assert_eq!(
            calculate_retry_delay(
                StatusCode::SERVICE_UNAVAILABLE,
                &retry_headers("0"),
                backoff,
                default_cap,
                date(),
            ),
            Some(backoff)
        );
    }

    #[test]
    fn calculate_retry_delay_clamps_exponential_backoff_to_max_retry_after() {
        let large_backoff = Duration::from_secs(600);
        assert_eq!(
            calculate_retry_delay(
                StatusCode::INTERNAL_SERVER_ERROR,
                &HeaderMap::new(),
                large_backoff,
                Some(DEFAULT_MAX_RETRY_AFTER),
                date(),
            ),
            Some(DEFAULT_MAX_RETRY_AFTER)
        );
        assert_eq!(
            calculate_retry_delay(
                StatusCode::TOO_MANY_REQUESTS,
                &retry_headers("invalid"),
                Duration::from_millis(100),
                Some(Duration::from_millis(50)),
                date(),
            ),
            Some(Duration::from_millis(50))
        );
        assert_eq!(
            calculate_retry_delay(
                StatusCode::SERVICE_UNAVAILABLE,
                &HeaderMap::new(),
                large_backoff,
                None,
                date(),
            ),
            Some(large_backoff)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn calculate_retry_delay_checks_clock_bounds_for_unbounded_delays() {
        tokio::time::advance(Duration::from_secs(1_000)).await;
        let now = SystemTime::UNIX_EPOCH;
        let timer_now = tokio::time::Instant::now();
        let backoff = Duration::from_millis(100);
        let delay = Duration::from_secs((i64::MAX as u64) - 500);
        // A large header can overflow the wall clock or the timer, which have
        // independent ranges that vary by platform.
        let expected = if now.checked_add(delay).is_none() {
            Some(backoff)
        } else {
            timer_now.checked_add(delay).map(|_| delay)
        };
        assert_eq!(
            calculate_retry_delay(
                StatusCode::TOO_MANY_REQUESTS,
                &retry_headers(&delay.as_secs().to_string()),
                backoff,
                None,
                now,
            ),
            expected
        );

        // An overflowing backoff must also stop retries when no cap is set.
        assert!(timer_now.checked_add(Duration::MAX).is_none());
        assert_eq!(
            calculate_retry_delay(
                StatusCode::TOO_MANY_REQUESTS,
                &HeaderMap::new(),
                Duration::MAX,
                None,
                now,
            ),
            None
        );
    }

    #[test]
    fn calculate_retry_delay_enforces_max_retry_after_bound() {
        let backoff = Duration::from_millis(100);
        let cap = Some(DEFAULT_MAX_RETRY_AFTER);

        // Within and exactly at the 5-minute bound (integer seconds & HTTP-date).
        assert_eq!(
            calculate_retry_delay(
                StatusCode::TOO_MANY_REQUESTS,
                &retry_headers("300"),
                backoff,
                cap,
                date(),
            ),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            calculate_retry_delay(
                StatusCode::TOO_MANY_REQUESTS,
                &retry_headers(HTTP_DATE),
                backoff,
                cap,
                date() - Duration::from_secs(300),
            ),
            Some(Duration::from_secs(300))
        );

        // Exceeding the cap (even by 1ms or 1s) stops retries immediately.
        assert_eq!(
            calculate_retry_delay(
                StatusCode::TOO_MANY_REQUESTS,
                &retry_headers("301"),
                backoff,
                cap,
                date(),
            ),
            None
        );
        assert_eq!(
            calculate_retry_delay(
                StatusCode::TOO_MANY_REQUESTS,
                &retry_headers(HTTP_DATE),
                backoff,
                cap,
                date() - Duration::from_secs(300) - Duration::from_millis(1),
            ),
            None
        );

        // A zero-second cap allows 0s/past Retry-After and rejects positive delays.
        assert_eq!(
            calculate_retry_delay(
                StatusCode::TOO_MANY_REQUESTS,
                &retry_headers("0"),
                backoff,
                Some(Duration::ZERO),
                date(),
            ),
            Some(Duration::ZERO)
        );
        assert_eq!(
            calculate_retry_delay(
                StatusCode::TOO_MANY_REQUESTS,
                &retry_headers("1"),
                backoff,
                Some(Duration::ZERO),
                date(),
            ),
            None
        );

        // Disabling the cap allows long delays (integer seconds & HTTP-date).
        assert_eq!(
            calculate_retry_delay(
                StatusCode::TOO_MANY_REQUESTS,
                &retry_headers("3600"),
                backoff,
                None,
                date(),
            ),
            Some(Duration::from_secs(3600))
        );
        assert_eq!(
            calculate_retry_delay(
                StatusCode::TOO_MANY_REQUESTS,
                &retry_headers(HTTP_DATE),
                backoff,
                None,
                date() - Duration::from_secs(3600),
            ),
            Some(Duration::from_secs(3600))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn retry_after_sleep_preserves_server_delay() {
        // Exercise the same delay selection and timer used by send_with_retry,
        // without real socket I/O or a wall clock that moves during the test.
        for (header, max_retry_after, delay) in [
            ("2", Some(DEFAULT_MAX_RETRY_AFTER), Duration::from_secs(2)),
            (
                HTTP_DATE,
                Some(DEFAULT_MAX_RETRY_AFTER),
                Duration::from_millis(1250),
            ),
            ("3600", None, Duration::from_secs(3600)),
        ] {
            let selected = calculate_retry_delay(
                StatusCode::TOO_MANY_REQUESTS,
                &retry_headers(header),
                Duration::from_millis(1),
                max_retry_after,
                date() - Duration::from_millis(1250),
            )
            .expect("delay within bound should be selected");
            assert_eq!(selected, delay);
            let sleep = tokio::time::sleep(selected);
            tokio::pin!(sleep);
            assert!(futures_util::poll!(sleep.as_mut()).is_pending());
            tokio::time::advance(delay - Duration::from_millis(1)).await;
            assert!(futures_util::poll!(sleep.as_mut()).is_pending());
            tokio::time::advance(Duration::from_millis(1)).await;
            assert!(futures_util::poll!(sleep.as_mut()).is_ready());
        }
    }

    #[test]
    fn url_builder_no_double_slash() {
        let client = LaunchpadClient::anonymous();
        let url = client.url("/bugs/1");
        assert_eq!(url, "https://api.launchpad.net/devel/bugs/1");
    }

    #[test]
    fn url_builder_without_leading_slash() {
        let client = LaunchpadClient::anonymous();
        let url = client.url("bugs/1");
        assert_eq!(url, "https://api.launchpad.net/devel/bugs/1");
    }

    #[test]
    fn with_base_url_overrides() {
        let client = LaunchpadClient::anonymous().with_base_url("http://localhost:1234");
        let url = client.url("/bugs/1");
        assert_eq!(url, "http://localhost:1234/bugs/1");
    }

    #[test]
    fn client_is_clone() {
        let client = LaunchpadClient::anonymous();
        let _cloned = client.clone();
    }

    /// Verify that unauthenticated clients send no credentials and report not hardware-bound.
    #[tokio::test]
    async fn anonymous_client_sends_public_requests_without_credentials() {
        let server = MockServer::start_async().await;
        let clients = [
            LaunchpadClient::anonymous(),
            LaunchpadClient::default(),
            #[cfg(feature = "authentication")]
            LaunchpadClient::new(None),
        ];
        let public = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/public")
                    .header_missing("authorization");
                then.status(200).body(r#"{"name":"ubuntu"}"#);
            })
            .await;

        let client_count = clients.len();
        for client in clients {
            assert!(!client.is_hardware_bound());
            let entry: serde_json::Value = client
                .with_base_url(server.base_url())
                .get("/public")
                .await
                .unwrap();
            assert_eq!(entry["name"], "ubuntu");
        }
        public.assert_calls_async(client_count).await;
    }

    #[test]
    fn same_origin_compares_scheme_host_and_port() {
        let base = "https://api.launchpad.net/devel";
        assert!(same_origin("https://api.launchpad.net/devel/~me", base));
        assert!(same_origin("https://api.launchpad.net:443/devel", base));
        assert!(!same_origin("https://launchpadlibrarian.net/1/file", base));
        assert!(!same_origin("http://api.launchpad.net/devel", base));
        assert!(!same_origin("not a url", base));
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn successful_create_without_location_is_partial() {
        let server = MockServer::start_async().await;
        let mock = server
            .mock_async(|when, then| {
                when.method(POST).path("/bugs");
                then.status(201);
            })
            .await;
        let client = LaunchpadClient::new(None).with_base_url(server.base_url());
        let error = client
            .post_created_location("/bugs", &HashMap::from([("ws.op", "createBug")]))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), crate::error::ErrorKind::Partial);
        assert_eq!(error.exit_code(), 7);
        assert!(error.to_string().contains("may already have succeeded"));
        mock.assert_calls_async(1).await;
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn successful_create_with_malformed_location_is_partial() {
        let server = MockServer::start_async().await;
        let post = server
            .mock_async(|when, then| {
                when.method(POST).path("/bugs");
                then.status(201).header("location", "http://[invalid");
            })
            .await;
        let client = LaunchpadClient::new(None).with_base_url(server.base_url());
        let error = client
            .post_created_location("/bugs", &HashMap::from([("ws.op", "createBug")]))
            .await
            .unwrap_err();
        assert_eq!(error.exit_code(), 7);
        assert!(error.to_string().contains("configured API origin"));
        post.assert_calls_async(1).await;
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn successful_create_with_foreign_location_is_partial_without_fetching_it() {
        let server = MockServer::start_async().await;
        let foreign = MockServer::start_async().await;
        let post = server
            .mock_async(|when, then| {
                when.method(POST).path("/bugs");
                then.status(201)
                    .header("location", format!("{}/resource", foreign.base_url()));
            })
            .await;
        let foreign_hit = crate::test_support::mock_never_foreign(&foreign).await;
        let api_get = crate::test_support::mock_never(&server, GET, "/resource").await;
        let client = LaunchpadClient::new(None).with_base_url(server.base_url());
        let error = client
            .post_created_location("/bugs", &HashMap::from([("ws.op", "createBug")]))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), crate::error::ErrorKind::Partial);
        assert_eq!(error.exit_code(), 7);
        assert!(
            error
                .to_string()
                .contains("not on the configured API origin")
        );
        post.assert_calls_async(1).await;
        foreign_hit.assert_calls_async(0).await;
        api_get.assert_calls_async(0).await;
    }

    #[cfg(feature = "authentication")]
    #[test]
    fn created_locations_are_resolved_and_kept_on_the_api_origin() {
        let client = LaunchpadClient::new(None).with_base_url("https://api.launchpad.net/devel");
        let response = url::Url::parse("https://api.launchpad.net/devel/bugs/42").unwrap();
        for (location, expected) in [
            (
                "https://api.launchpad.net/devel/bugs/42/+watch/7",
                "https://api.launchpad.net/devel/bugs/42/+watch/7",
            ),
            (
                "https://api.launchpad.net:443/devel/bugs/42/+watch/7",
                "https://api.launchpad.net/devel/bugs/42/+watch/7",
            ),
            (
                "/devel/bugs/42/+watch/7",
                "https://api.launchpad.net/devel/bugs/42/+watch/7",
            ),
            (
                "42/+watch/7",
                "https://api.launchpad.net/devel/bugs/42/+watch/7",
            ),
        ] {
            assert_eq!(
                client
                    .trusted_created_location(&response, location)
                    .unwrap(),
                expected,
                "location '{location}'"
            );
        }
        for foreign in [
            "https://evil.example/bugs/42/+watch/7",
            "https://api.launchpad.net.evil.example/devel/bugs/42/+watch/7",
            "http://api.launchpad.net/devel/bugs/42/+watch/7",
            "https://api.launchpad.net:8443/devel/bugs/42/+watch/7",
            "//evil.example/bugs/42/+watch/7",
            "ftp://api.launchpad.net/devel/bugs/42",
            "https://[::1",
        ] {
            match client.trusted_created_location(&response, foreign) {
                Err(LpError::Partial(message)) => assert!(
                    message.contains("not on the configured API origin")
                        && message.contains("may already have succeeded"),
                    "unexpected message for '{foreign}': {message}"
                ),
                other => panic!("'{foreign}' must be rejected, got {other:?}"),
            }
        }
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn foreign_created_location_is_never_signed_or_fetched() {
        let api = MockServer::start_async().await;
        let foreign = MockServer::start_async().await;
        let create = api
            .mock_async(|when, then| {
                when.method(POST).path("/bugs/42");
                then.status(201).header(
                    "location",
                    format!("{}/bugs/42/+watch/7", foreign.base_url()),
                );
            })
            .await;
        let foreign_request = crate::test_support::mock_never_foreign(&foreign).await;
        let client = test_client_with_optional_auth(api.base_url(), "token", "secret");
        let params = HashMap::from([("ws.op", "addWatch")]);
        let error = client
            .post_created_location("/bugs/42", &params)
            .await
            .expect_err("a foreign Location must be rejected");
        assert!(
            matches!(&error, LpError::Partial(message) if message.contains("not on the configured API origin")),
            "unexpected error: {error:?}"
        );
        assert!(!error.to_string().contains("secret"));
        create.assert_calls_async(1).await;
        foreign_request.assert_calls_async(0).await;
    }

    #[test]
    fn rejected_token_messages() {
        assert!(is_rejected_token_message("Expired token (abc)"));
        assert!(is_rejected_token_message("Unknown access token (abc)."));
        assert!(!is_rejected_token_message(
            "Unauthorized: missing permission"
        ));
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn signed_get_retries_once_and_invalidates_each_rejected_generation() {
        let server = MockServer::start_async().await;
        let first = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/item")
                    .header_matches("authorization", token_header("token1"));
                then.status(401).body("Expired token (token1)");
            })
            .await;
        let second = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/item")
                    .header_matches("authorization", token_header("token2"));
                then.status(401).body("Unknown access token (token2)");
            })
            .await;
        let (client, session) = test_hardware_client(&server.base_url());
        let result: Result<serde_json::Value> = client.get("item").await;
        assert!(matches!(result, Err(LpError::Api { status: 401, .. })));
        first.assert_calls_async(1).await;
        second.assert_calls_async(1).await;
        let state = session.state.lock().await;
        assert_eq!(state.minted, 2);
        assert_eq!(
            state
                .rejected
                .iter()
                .map(|c| c.access_token.token.as_str())
                .collect::<Vec<_>>(),
            ["token1", "token2"]
        );
        assert!(state.current.is_none());
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn get_recovers_after_persistent_invalidation_failure() {
        let server = MockServer::start_async().await;
        let rejected = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/item")
                    .header_matches("authorization", token_header("token1"));
                then.status(401).body("Expired token");
            })
            .await;
        let fresh = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/item")
                    .header_matches("authorization", token_header("token2"));
                then.status(200).body("{}");
            })
            .await;
        let (client, session) = test_hardware_client(&server.base_url());
        session.fail_invalidation.store(true, Ordering::SeqCst);
        let _: serde_json::Value = client.get("item").await.unwrap();
        rejected.assert_calls_async(1).await;
        fresh.assert_calls_async(1).await;
        let state = session.state.lock().await;
        assert_eq!(state.minted, 2);
        assert_eq!(state.rejected[0].access_token.token, "token1");
        assert_eq!(state.current.as_ref().unwrap().access_token.token, "token2");
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn get_and_mutation_rejections_survive_invalidation_failure() {
        let server = MockServer::start_async().await;
        let first = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/item")
                    .header_matches("authorization", token_header("token1"));
                then.status(401).body("Expired token");
            })
            .await;
        let second = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/item")
                    .header_matches("authorization", token_header("token2"));
                then.status(401).body("Unknown access token");
            })
            .await;
        let mutation = server
            .mock_async(|when, then| {
                when.method(POST)
                    .path("/item")
                    .header_matches("authorization", token_header("token3"));
                then.status(401).body("Expired token");
            })
            .await;
        let (client, session) = test_hardware_client(&server.base_url());
        session.fail_invalidation.store(true, Ordering::SeqCst);
        let result: Result<serde_json::Value> = client.get("item").await;
        assert!(
            matches!(result, Err(LpError::Api { status: 401, message }) if message == "Unknown access token")
        );
        let result: Result<serde_json::Value> = client.post("item", &HashMap::new()).await;
        assert!(
            matches!(result, Err(LpError::Api { status: 401, message }) if message == "Expired token")
        );
        for mock in [first, second, mutation] {
            mock.assert_calls_async(1).await;
        }
        let state = session.state.lock().await;
        assert_eq!(state.minted, 3);
        assert_eq!(state.rejected.len(), 3);
        assert!(state.current.is_none());
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn delayed_raw_response_does_not_invalidate_renewed_credentials() {
        let server = MockServer::start_async().await;
        let old = server
            .mock_async(|when, then| {
                when.method(POST)
                    .path("/old")
                    .header_matches("authorization", token_header("token1"));
                then.status(401).body("Unknown access token");
            })
            .await;
        let expired = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/rotate")
                    .header_matches("authorization", token_header("token1"));
                then.status(401).body("Expired token");
            })
            .await;
        let renewed = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/rotate")
                    .header_matches("authorization", token_header("token2"));
                then.status(200).body("{}");
            })
            .await;
        let check = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/check")
                    .header_matches("authorization", token_header("token2"));
                then.status(200).body("{}");
            })
            .await;
        let (client, session) = test_hardware_client(&server.base_url());
        let delayed_client = client.clone();
        let old_url = client.url("old");
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let delayed = tokio::spawn(async move {
            let response = delayed_client
                .post_pairs_url_raw(&old_url, &[], None)
                .await
                .unwrap();
            ready_tx.send(()).unwrap();
            release_rx.await.unwrap();
            delayed_client.handle_created_location(response).await
        });
        ready_rx.await.unwrap();
        let _: serde_json::Value = client.get("rotate").await.unwrap();
        release_tx.send(()).unwrap();
        assert!(matches!(
            delayed.await.unwrap(),
            Err(LpError::Api { status: 401, .. })
        ));
        let _: serde_json::Value = client.get("check").await.unwrap();
        for mock in [old, expired, renewed, check] {
            mock.assert_calls_async(1).await;
        }
        let state = session.state.lock().await;
        assert_eq!(state.minted, 2);
        assert_eq!(state.current.as_ref().unwrap().access_token.token, "token2");
        assert_eq!(
            state
                .rejected
                .iter()
                .map(|c| c.access_token.token.as_str())
                .collect::<Vec<_>>(),
            ["token1", "token1"]
        );
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn unsigned_and_unrelated_errors_do_not_invalidate_or_retry() {
        let api = MockServer::start_async().await;
        let foreign = MockServer::start_async().await;
        let permission = api
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/permission")
                    .header_matches("authorization", token_header("token1"));
                then.status(401).body("Unauthorized: missing permission");
            })
            .await;
        let non_401 = api
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/other")
                    .header_matches("authorization", token_header("token1"));
                then.status(403).body("Expired token");
            })
            .await;
        let unsigned = foreign
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/foreign")
                    .header_missing("authorization");
                then.status(401).body("Expired token");
            })
            .await;
        let (client, session) = test_hardware_client(&api.base_url());
        let _: Result<serde_json::Value> = client.get("permission").await;
        let _: Result<serde_json::Value> = client.get("other").await;
        let result: Result<serde_json::Value> = client
            .get_url(&format!("{}/foreign", foreign.base_url()))
            .await;
        assert!(matches!(result, Err(LpError::Api { status: 401, .. })));
        for mock in [permission, non_401, unsigned] {
            mock.assert_calls_async(1).await;
        }
        let state = session.state.lock().await;
        assert_eq!(state.minted, 1);
        assert!(state.rejected.is_empty());
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn cross_origin_redirects_never_attribute_unsigned_rejections_to_the_token() {
        let api = MockServer::start_async().await;
        let foreign = MockServer::start_async().await;
        let outward = api
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/outward")
                    .header_matches("authorization", token_header("token1"));
                then.status(302)
                    .header("location", format!("{}/reject", foreign.base_url()));
            })
            .await;
        let foreign_rejection = foreign
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/reject")
                    .header_missing("authorization");
                then.status(401).body("Expired token");
            })
            .await;
        let bounce_start = api
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/bounce")
                    .header_matches("authorization", token_header("token1"));
                then.status(302)
                    .header("location", format!("{}/bounce", foreign.base_url()));
            })
            .await;
        let bounce_back = foreign
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/bounce")
                    .header_missing("authorization");
                then.status(302)
                    .header("location", format!("{}/return", api.base_url()));
            })
            .await;
        let not_followed = crate::test_support::mock_never(&api, GET, "/return").await;
        let (client, session) = test_hardware_client(&api.base_url());
        let result: Result<serde_json::Value> = client.get("outward").await;
        assert!(matches!(result, Err(LpError::Api { status: 401, .. })));
        let result: Result<serde_json::Value> = client.get("bounce").await;
        assert!(matches!(result, Err(LpError::Api { status: 302, .. })));
        for mock in [outward, foreign_rejection, bounce_start, bounce_back] {
            mock.assert_calls_async(1).await;
        }
        not_followed.assert_calls_async(0).await;
        let state = session.state.lock().await;
        assert_eq!(state.minted, 1);
        assert!(state.rejected.is_empty());
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn cleanup_failure_preserves_rejections_across_request_methods() {
        let server = MockServer::start_async().await;
        let (client, session) = test_hardware_client(&server.base_url());
        let client = client.with_max_retries(2).with_retry_delay_ms(0);
        session.fail_invalidation.store(true, Ordering::SeqCst);
        let params = HashMap::new();
        let dir = tempfile::tempdir().unwrap();
        for (index, (method, path)) in [
            (POST, "/post"),
            (PATCH, "/patch"),
            (DELETE, "/delete"),
            (POST, "/location"),
            (POST, "/multipart"),
            (POST, "/raw"),
            (GET, "/download"),
            (GET, "/progress"),
            (GET, "/redirect"),
        ]
        .into_iter()
        .enumerate()
        {
            let token = format!("token{}", index + 1);
            let rejected = server
                .mock_async(|when, then| {
                    when.method(method)
                        .path(path)
                        .header_matches("authorization", token_header(&token));
                    then.status(401).body("Expired token");
                })
                .await;
            let url = format!("{}{path}", server.base_url());
            let result: Result<()> = match path {
                "/post" => client
                    .post_url::<serde_json::Value>(&url, &params)
                    .await
                    .map(|_| ()),
                "/patch" => client
                    .patch_url::<serde_json::Value>(&url, &params)
                    .await
                    .map(|_| ()),
                "/delete" => client.delete_url_ok(&url).await,
                "/location" => client
                    .post_url_created_location(&url, &params)
                    .await
                    .map(|_| ()),
                "/multipart" => client
                    .post_multipart_created_location(path, reqwest::multipart::Form::new())
                    .await
                    .map(|_| ()),
                "/raw" => {
                    let resp = client.post_pairs_url_raw(&url, &[], None).await.unwrap();
                    client
                        .handle_response::<serde_json::Value>(resp)
                        .await
                        .map(|_| ())
                }
                "/download" => client
                    .download_to_file(&url, &dir.path().join("file"))
                    .await
                    .map(|_| ()),
                "/progress" => client
                    .download_to_file_with_progress(&url, &dir.path().join("file"), |_, _| {})
                    .await
                    .map(|_| ()),
                "/redirect" => client.resolve_redirect(&url).await.map(|_| ()),
                _ => unreachable!(),
            };
            match result {
                Err(LpError::Api {
                    status: 401,
                    message,
                }) => {
                    if matches!(path, "/download" | "/progress") {
                        assert!(message.contains("Expired token"), "{path}");
                    } else {
                        assert_eq!(message, "Expired token", "{path}");
                    }
                }
                other => panic!("unexpected result for {path}: {other:?}"),
            }
            rejected.assert_calls_async(1).await;
        }
        let state = session.state.lock().await;
        assert_eq!(state.minted, 9);
        assert_eq!(state.rejected.len(), 9);
        assert!(state.current.is_none());
    }

    /// Verify that an authenticated client stores its credentials.
    #[cfg(feature = "authentication")]
    #[test]
    fn authenticated_client_stores_credentials() {
        use crate::auth::Credentials;
        let creds = Credentials::new("lpcli", "token", "secret");
        let client = LaunchpadClient::new(Some(creds.clone()));
        assert_eq!(
            client.credentials.as_ref().unwrap().access_token.token,
            "token"
        );
    }

    #[test]
    fn is_trusted_public_text_url_allows_launchpad_domains_and_test_origin() {
        let base = "http://127.0.0.1:4567";
        for ok in [
            "https://launchpad.net/ubuntu/+archive/primary/+sourcepub/1/+files/changelog",
            "https://code.launchpad.net/foo",
            "https://launchpadlibrarian.net/12345/changelog",
            "https://foo.launchpadlibrarian.net/12345/changelog",
            "http://127.0.0.1:4567/changelog",
        ] {
            let parsed = url::Url::parse(ok).unwrap();
            assert!(
                is_trusted_public_text_url(&parsed, base),
                "expected trusted URL: {ok}"
            );
        }
        for bad in [
            "http://launchpad.net/changelog",
            "http://launchpadlibrarian.net/12345/changelog",
            "https://evil-launchpad.net/changelog",
            "https://example.invalid/changelog",
            "https://user:pass@launchpad.net/changelog",
            "http://127.0.0.1:9999/changelog",
        ] {
            let parsed = url::Url::parse(bad).unwrap();
            assert!(
                !is_trusted_public_text_url(&parsed, base),
                "expected untrusted URL: {bad}"
            );
        }
    }

    #[tokio::test]
    async fn get_public_text_url_never_sends_credentials_and_validates_redirects() {
        let server = MockServer::start_async().await;
        let untrusted = MockServer::start_async().await;

        let target_mock = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/librarian/changelog")
                    .header_missing("authorization");
                then.status(200).body(
                    "unbound (1.0) noble; urgency=low\n\n  * Note.\n\n -- Dev <d@example>  Mon, 01 Jan 2024 00:00:00 +0000\n",
                );
            })
            .await;
        let redirect_mock = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/pub/changelog")
                    .header_missing("authorization");
                then.status(302).header(
                    "location",
                    format!("{}/librarian/changelog", server.base_url()),
                );
            })
            .await;
        let bad_redirect_mock = server
            .mock_async(|when, then| {
                when.method(GET).path("/pub/evil");
                then.status(302)
                    .header("location", format!("{}/steal", untrusted.base_url()));
            })
            .await;
        let untrusted_mock = crate::test_support::mock_never_foreign(&untrusted).await;
        let binary_mock = server
            .mock_async(|when, then| {
                when.method(GET).path("/pub/latin1");
                then.status(200).body(b"hi \xff\n");
            })
            .await;
        let big_mock = server
            .mock_async(|when, then| {
                when.method(GET).path("/pub/big");
                then.status(200).body("0123456789abcdef");
            })
            .await;
        let missing_mock = server
            .mock_async(|when, then| {
                when.method(GET).path("/pub/missing");
                then.status(404);
            })
            .await;

        let client = test_client_with_optional_auth(server.base_url(), "tok", "sec");

        let text = client
            .get_public_text_url(&format!("{}/pub/changelog", server.base_url()))
            .await
            .unwrap();
        assert!(text.contains("unbound (1.0)"), "{text}");
        redirect_mock.assert_calls_async(1).await;
        target_mock.assert_calls_async(1).await;

        // Untrusted initial URL and untrusted redirect are rejected.
        assert!(
            client
                .get_public_text_url("https://example.invalid/changelog")
                .await
                .is_err()
        );
        assert!(
            client
                .get_public_text_url(&format!("{}/pub/evil", server.base_url()))
                .await
                .is_err()
        );
        bad_redirect_mock.assert_calls_async(1).await;
        untrusted_mock.assert_calls_async(0).await;

        // Lossy UTF-8 decoding succeeds.
        let lossy = client
            .get_public_text_url(&format!("{}/pub/latin1", server.base_url()))
            .await
            .unwrap();
        assert_eq!(lossy, "hi \u{FFFD}\n");
        binary_mock.assert_calls_async(1).await;

        // Exceeding byte limit fails.
        assert!(
            client
                .get_public_text_url_with_limit(&format!("{}/pub/big", server.base_url()), 8)
                .await
                .is_err()
        );
        big_mock.assert_calls_async(1).await;

        // 404 maps to LpError::NotFound.
        let not_found = client
            .get_public_text_url(&format!("{}/pub/missing", server.base_url()))
            .await
            .unwrap_err();
        assert!(matches!(not_found, LpError::NotFound(_)), "{not_found:?}");
        missing_mock.assert_calls_async(1).await;
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn classic_oauth_credentials_are_not_sent_to_cross_origin_urls() {
        let api = MockServer::start_async().await;
        let foreign = MockServer::start_async().await;
        // Registered before `foreign_mock` so any leaked Authorization header
        // fails loudly with 500 instead of an opaque 404.
        let leaked_auth = foreign
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/secret-check")
                    .header_exists("authorization");
                then.status(500)
                    .body("unexpected Authorization header sent to foreign origin");
            })
            .await;
        let foreign_mock = foreign
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/secret-check")
                    .header_missing("authorization");
                then.status(200).body(r#"{"ok":true}"#);
            })
            .await;

        let client = LaunchpadClient::new(Some(Credentials::new(
            "lpcli",
            "classic-token",
            "classic-secret",
        )))
        .with_base_url(api.base_url());

        let value: serde_json::Value = client
            .get_url(&format!("{}/secret-check", foreign.base_url()))
            .await
            .unwrap();
        assert_eq!(value["ok"], true);
        leaked_auth.assert_calls_async(0).await;
        foreign_mock.assert_calls_async(1).await;
    }

    #[tokio::test]
    async fn collection_fetch_all_and_fetch_all_raw_reject_cross_origin_next_link() {
        let api = MockServer::start_async().await;
        let foreign = MockServer::start_async().await;
        let foreign_mock = crate::test_support::mock_never_foreign(&foreign).await;

        let body = serde_json::json!({
            "start": 0,
            "total_size": 2,
            "entries": [{"name": "item-1"}],
            "next_collection_link": format!("{}/steal?oauth_token=leak", foreign.base_url()),
        })
        .to_string();
        let page1_mock = api
            .mock_async(|when, then| {
                when.method(GET).path("/items");
                then.status(200).body(&body);
            })
            .await;

        let client = test_client_with_optional_auth(api.base_url(), "tok", "supersecret");

        let first_url = client.url("/items");
        let err = Collection::<serde_json::Value>::fetch_all(&client, &first_url)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("cross-origin"), "{err}");
        assert!(!err.contains("oauth_token=leak"), "{err}");
        assert!(!err.contains("supersecret"), "{err}");

        let raw_err = Collection::<serde_json::Value>::fetch_all_raw(&client, &first_url)
            .await
            .unwrap_err()
            .to_string();
        assert!(raw_err.contains("cross-origin"), "{raw_err}");
        assert!(!raw_err.contains("oauth_token=leak"), "{raw_err}");
        assert!(!raw_err.contains("supersecret"), "{raw_err}");

        page1_mock.assert_calls_async(2).await;
        foreign_mock.assert_calls_async(0).await;
    }

    #[tokio::test]
    async fn get_public_text_url_redacts_query_fragment_and_userinfo_in_error() {
        let client = LaunchpadClient::anonymous();
        let err = client
            .get_public_text_url(
                "https://user:pwsecret@example.invalid/pub/changelog?token=toksecret#frag",
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Refusing to fetch untrusted public text URL"),
            "{err}"
        );
        assert!(!err.contains("pwsecret"), "{err}");
        assert!(!err.contains("toksecret"), "{err}");
        assert!(!err.contains("frag"), "{err}");
    }

    #[tokio::test]
    async fn get_public_text_url_times_out_on_stalled_stream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhello")
                .await;
            let _ = socket.flush().await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });

        let client = LaunchpadClient::anonymous().with_base_url(format!("http://{addr}"));
        let err = client
            .get_public_text_url_with_options(
                &format!("http://{addr}/pub/changelog?token=s3cr3t"),
                1024,
                Duration::from_millis(50),
            )
            .await
            .unwrap_err();
        match &err {
            LpError::Timeout(msg) => assert!(!msg.contains("s3cr3t"), "{msg}"),
            other => panic!("expected LpError::Timeout, got {other:?}"),
        }
        server_task.abort();
    }

    #[tokio::test]
    async fn download_public_to_file_with_progress_enforces_trust_redaction_and_no_creds() {
        let server = MockServer::start_async().await;
        let untrusted = MockServer::start_async().await;
        let dir = tempfile::tempdir().unwrap();

        let target_mock = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/librarian/buildlog.txt.gz")
                    .header_missing("authorization");
                then.status(200).body(b"gz-bytes");
            })
            .await;
        let redirect_mock = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/pub/buildlog.txt.gz")
                    .header_missing("authorization");
                then.status(302).header(
                    "location",
                    format!("{}/librarian/buildlog.txt.gz", server.base_url()),
                );
            })
            .await;
        let bad_redirect_mock = server
            .mock_async(|when, then| {
                when.method(GET).path("/pub/evil.log");
                then.status(302)
                    .header("location", format!("{}/steal.log", untrusted.base_url()));
            })
            .await;
        let untrusted_mock = crate::test_support::mock_never_foreign(&untrusted).await;
        let missing_mock = server
            .mock_async(|when, then| {
                when.method(GET).path("/pub/missing.log");
                then.status(404);
            })
            .await;

        let client = test_client_with_optional_auth(server.base_url(), "toksecret", "secsecret");

        let ok_dest = dir.path().join("ok.txt.gz");
        let mut progress_seen = Vec::new();
        let bytes = client
            .download_public_to_file_with_progress(
                &format!("{}/pub/buildlog.txt.gz", server.base_url()),
                &ok_dest,
                |downloaded, _total| progress_seen.push(downloaded),
            )
            .await
            .unwrap();
        assert_eq!(bytes, 8);
        assert_eq!(std::fs::read(&ok_dest).unwrap(), b"gz-bytes");
        assert_eq!(progress_seen.last().copied(), Some(8));

        let untrusted_err = client
            .download_public_to_file_with_progress(
                "https://user:pwsecret@example.invalid/build.log?oauth_token=tok2#frag",
                &dir.path().join("bad1.log"),
                |_, _| {},
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(untrusted_err.contains("untrusted"), "{untrusted_err}");
        assert!(!untrusted_err.contains("pwsecret"), "{untrusted_err}");
        assert!(!untrusted_err.contains("tok2"), "{untrusted_err}");
        assert!(!untrusted_err.contains("frag"), "{untrusted_err}");

        assert!(
            client
                .download_public_to_file_with_progress(
                    &format!("{}/pub/evil.log", server.base_url()),
                    &dir.path().join("bad2.log"),
                    |_, _| {},
                )
                .await
                .is_err()
        );

        let not_found = client
            .download_public_to_file_with_progress(
                &format!("{}/pub/missing.log", server.base_url()),
                &dir.path().join("missing.log"),
                |_, _| {},
            )
            .await
            .unwrap_err();
        assert!(matches!(not_found, LpError::NotFound(_)), "{not_found:?}");

        redirect_mock.assert_calls_async(1).await;
        target_mock.assert_calls_async(1).await;
        bad_redirect_mock.assert_calls_async(1).await;
        untrusted_mock.assert_calls_async(0).await;
        missing_mock.assert_calls_async(1).await;
    }

    #[tokio::test]
    async fn download_public_to_file_refuses_overwrite_symlinks_and_cleans_up_partial_writes() {
        let server = MockServer::start_async().await;
        let dir = tempfile::tempdir().unwrap();

        let ok_mock = server
            .mock_async(|when, then| {
                when.method(GET).path("/pub/buildlog.txt.gz");
                then.status(200).body(b"fresh-log");
            })
            .await;
        let not_found_mock = server
            .mock_async(|when, then| {
                when.method(GET).path("/pub/missing.txt.gz");
                then.status(404);
            })
            .await;

        let client = LaunchpadClient::anonymous().with_base_url(server.base_url());

        // Pre-existing file is not overwritten or removed on AlreadyExists or 404.
        let existing = dir.path().join("existing.txt.gz");
        std::fs::write(&existing, b"keep-me").unwrap();

        let err_exists = client
            .download_public_to_file_with_progress(
                &format!("{}/pub/buildlog.txt.gz", server.base_url()),
                &existing,
                |_, _| {},
            )
            .await
            .unwrap_err();
        assert!(
            matches!(&err_exists, LpError::Io(io_err) if io_err.kind() == std::io::ErrorKind::AlreadyExists),
            "{err_exists:?}"
        );
        assert_eq!(std::fs::read(&existing).unwrap(), b"keep-me");

        let err_404 = client
            .download_public_to_file_with_progress(
                &format!("{}/pub/missing.txt.gz", server.base_url()),
                &existing,
                |_, _| {},
            )
            .await
            .unwrap_err();
        assert!(matches!(err_404, LpError::NotFound(_)), "{err_404:?}");
        assert_eq!(std::fs::read(&existing).unwrap(), b"keep-me");

        // Symlinks (pointing to a file or dangling) are rejected without modifying target.
        #[cfg(unix)]
        {
            let target = dir.path().join("target.txt");
            std::fs::write(&target, b"untouched").unwrap();
            let symlink = dir.path().join("link.txt");
            std::os::unix::fs::symlink(&target, &symlink).unwrap();
            let err_link = client
                .download_public_to_file_with_progress(
                    &format!("{}/pub/buildlog.txt.gz", server.base_url()),
                    &symlink,
                    |_, _| {},
                )
                .await
                .unwrap_err();
            assert!(
                matches!(&err_link, LpError::Io(io_err) if io_err.kind() == std::io::ErrorKind::AlreadyExists),
                "{err_link:?}"
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"untouched");

            let dangling = dir.path().join("dangling.txt");
            std::os::unix::fs::symlink(dir.path().join("missing-target"), &dangling).unwrap();
            let err_dangling = client
                .download_public_to_file_with_progress(
                    &format!("{}/pub/buildlog.txt.gz", server.base_url()),
                    &dangling,
                    |_, _| {},
                )
                .await
                .unwrap_err();
            assert!(
                matches!(&err_dangling, LpError::Io(io_err) if io_err.kind() == std::io::ErrorKind::AlreadyExists),
                "{err_dangling:?}"
            );
            assert!(dangling.symlink_metadata().is_ok());
        }

        // Mid-stream EOF removes the partial file created by this download.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accept_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nhello",
                    )
                    .await;
                let _ = stream.shutdown().await;
            }
        });

        let trunc_base = format!("http://{addr}");
        let trunc_client = LaunchpadClient::anonymous().with_base_url(trunc_base.clone());
        let partial_dest = dir.path().join("truncated.txt.gz");
        let trunc_err = trunc_client
            .download_public_to_file_with_progress(
                &format!("{trunc_base}/truncated.txt.gz"),
                &partial_dest,
                |_, _| {},
            )
            .await
            .unwrap_err();
        accept_task.await.unwrap();
        assert!(
            trunc_err.to_string().contains("Network error"),
            "{trunc_err:?}"
        );
        assert!(
            !partial_dest.exists(),
            "partial file must be removed after stream error"
        );

        ok_mock
            .assert_calls_async(if cfg!(unix) { 3 } else { 1 })
            .await;
        not_found_mock.assert_calls_async(1).await;
    }

    #[test]
    fn not_found_body_classification() {
        let web_view = "Object: <zope.browserpage.simpleviewclass.SimpleViewClass from \
                        /srv/launchpad/payloads/abc/lib/lp/code/templates/gitlisting.pt \
                        object at 0x7f00>, name: ''";
        assert_eq!(classify_not_found_body(web_view), NotFoundBody::WebUiPage);
        assert_eq!(
            classify_not_found_body(
                "Object: <zope.browserpage.metaconfigure.PersonView object at 0x1>, name: ''"
            ),
            NotFoundBody::WebUiPage
        );

        // Genuinely absent objects fail on an application object.
        assert_eq!(
            classify_not_found_body(
                "Object: <lp.systemhomes.WebServiceApplication object at 0x1>, \
                 name: 'no-such-collection'"
            ),
            NotFoundBody::Generic
        );
        assert_eq!(
            classify_not_found_body(
                "Object: <lp.systemhomes.MaloneApplication object at 0x1>, \
                 name: '999999999'"
            ),
            NotFoundBody::Generic
        );
        assert_eq!(classify_not_found_body(""), NotFoundBody::Generic);

        // A real API object reached but lacking the requested part.
        assert_eq!(
            classify_not_found_body(
                "Object: <Person desktop-snappers (Desktop Snappers Team)>, name: 'foo'"
            ),
            NotFoundBody::MissingPart {
                object: "Person desktop-snappers (Desktop Snappers Team)",
                name: "foo",
            }
        );
        assert_eq!(
            classify_not_found_body(
                "Object: <lp.registry.model.product.ProductSet object at 0x1>, name: '+git'"
            ),
            NotFoundBody::MissingPart {
                object: "ProductSet",
                name: "+git",
            }
        );
        assert_eq!(
            classify_not_found_body(
                "Object: <Distribution 'Ubuntu' (ubuntu)>, name: 'no-such-part'"
            ),
            NotFoundBody::MissingPart {
                object: "Distribution 'Ubuntu' (ubuntu)",
                name: "no-such-part",
            }
        );
        assert_eq!(
            classify_not_found_body("Object: <Product object at 0x1>, name: 'no-such-part'"),
            NotFoundBody::MissingPart {
                object: "Product",
                name: "no-such-part",
            }
        );
        // A dotted name with a space is a human description, not a model path.
        assert_eq!(
            classify_not_found_body("Object: <Person jane.doe (Jane Doe)>, name: 'x'"),
            NotFoundBody::MissingPart {
                object: "Person jane.doe (Jane Doe)",
                name: "x",
            }
        );
        // Only a class name containing "Application" identifies a namespace;
        // a display name that merely contains the word does not.
        assert_eq!(
            classify_not_found_body(
                "Object: <Person application-team (Application Team)>, name: 'x'"
            ),
            NotFoundBody::MissingPart {
                object: "Person application-team (Application Team)",
                name: "x",
            }
        );
        // An empty name is never a useful "missing part".
        assert_eq!(
            classify_not_found_body("Object: <Person desktop-snappers>, name: ''"),
            NotFoundBody::Generic
        );
        // Display names or HTML pages mentioning Zope browser-page markers
        // outside the Zope class/template framing must not misclassify.
        assert_eq!(
            classify_not_found_body("Object: <Person alice (zope.browserpage)>, name: 'badpart'"),
            NotFoundBody::MissingPart {
                object: "Person alice (zope.browserpage)",
                name: "badpart",
            }
        );
        assert_eq!(
            classify_not_found_body(
                "<html>proxy error mentioning zope.browserpage and .pt object at 0x1</html>"
            ),
            NotFoundBody::Generic
        );
        // Multi-line bodies are rejected, while a trailing newline is trimmed.
        assert_eq!(
            classify_not_found_body("Object: <Foo>, name: 'a'\nline two 'b'"),
            NotFoundBody::Generic
        );
        assert_eq!(
            classify_not_found_body("Object: <Foo>, name: 'a'\r\nline two 'b'"),
            NotFoundBody::Generic
        );
        assert_eq!(
            classify_not_found_body("Object: <Product object at 0x1>, name: 'foo'\n"),
            NotFoundBody::MissingPart {
                object: "Product",
                name: "foo",
            }
        );
    }

    #[test]
    fn web_ui_url_maps_only_real_api_urls() {
        let api =
            url::Url::parse("https://api.launchpad.net/devel/~x/+git?ws.op=foo#frag").unwrap();
        assert_eq!(
            web_ui_url(&api).as_deref(),
            Some("https://launchpad.net/~x/+git")
        );
        let with_userinfo =
            url::Url::parse("https://user:secretpw@api.launchpad.net/devel/~x/+git").unwrap();
        assert_eq!(
            web_ui_url(&with_userinfo).as_deref(),
            Some("https://launchpad.net/~x/+git")
        );
        let root_devel = url::Url::parse("https://api.launchpad.net/devel").unwrap();
        assert_eq!(
            web_ui_url(&root_devel).as_deref(),
            Some("https://launchpad.net/")
        );
        let prefix_collision = url::Url::parse("https://api.launchpad.net/developer/~x").unwrap();
        assert_eq!(web_ui_url(&prefix_collision), None);
        let custom_port = url::Url::parse("https://api.launchpad.net:8443/devel/~x/+git").unwrap();
        assert_eq!(web_ui_url(&custom_port), None);
        let explicit_default_port =
            url::Url::parse("https://api.launchpad.net:443/devel/~x/+git").unwrap();
        assert_eq!(
            web_ui_url(&explicit_default_port).as_deref(),
            Some("https://launchpad.net/~x/+git")
        );
        let http = url::Url::parse("http://api.launchpad.net/devel/~x").unwrap();
        assert_eq!(web_ui_url(&http), None);
        let not_devel = url::Url::parse("https://api.launchpad.net/other/~x").unwrap();
        assert_eq!(web_ui_url(&not_devel), None);
        let test_server = url::Url::parse("http://127.0.0.1:9000/devel/~x").unwrap();
        assert_eq!(web_ui_url(&test_server), None);
    }

    #[test]
    fn not_found_messages() {
        let api_url =
            url::Url::parse("https://api.launchpad.net/devel/~desktop-snappers/+git").unwrap();
        let web_view = "Object: <zope.browserpage.simpleviewclass.SimpleViewClass from \
                        /srv/launchpad/payloads/abc/lib/lp/code/templates/gitlisting.pt \
                        object at 0x1>, name: ''";
        let message = not_found_message(&api_url, web_view);
        assert!(message.contains("web-UI page"), "{message}");
        assert!(
            message.contains("https://launchpad.net/~desktop-snappers/+git"),
            "{message}"
        );
        assert!(!message.contains("gitlisting.pt"), "{message}");

        assert_eq!(
            not_found_message(
                &api_url,
                "Object: <lp.systemhomes.WebServiceApplication object at 0x1>, name: 'x'"
            ),
            "The requested resource does not exist on Launchpad."
        );

        let message = not_found_message(
            &api_url,
            "Object: <Person desktop-snappers (Desktop Snappers Team)>, name: 'foo'",
        );
        assert!(message.contains("has no 'foo' part"), "{message}");
        assert!(message.contains("<Person desktop-snappers"), "{message}");
        // A plain (non-`+`) part is usually a misspelt name, not a web view.
        assert!(!message.contains("web-UI"), "{message}");

        let message = not_found_message(
            &api_url,
            "Object: <lp.registry.model.product.ProductSet object at 0x1>, name: '+git'",
        );
        assert!(message.contains("web-UI URL"), "{message}");

        // Userinfo, query parameters, and fragments must not leak into either URL.
        let secret_url = url::Url::parse(
            "https://user:secretpw@api.launchpad.net/devel/~x/+git?oauth_token=secret-token#frag",
        )
        .unwrap();
        let message = not_found_message(
            &secret_url,
            "Object: <zope.browserpage.metaconfigure.PersonView object at 0x1>, name: ''",
        );
        assert!(
            message.contains("https://api.launchpad.net/devel/~x/+git"),
            "{message}"
        );
        assert!(
            message.contains("https://launchpad.net/~x/+git"),
            "{message}"
        );
        assert!(!message.contains("user"), "{message}");
        assert!(!message.contains("secretpw"), "{message}");
        assert!(!message.contains("secret-token"), "{message}");
        assert!(!message.contains('?'), "{message}");
        assert!(!message.contains("frag"), "{message}");

        // Server-supplied object and name fragments must be sanitized and redacted.
        let unsafe_body =
            "Object: <Person \x1b[31malice\u{202E}>, name: 'oauth_token=leaked-value'";
        let message = not_found_message(&api_url, unsafe_body);
        assert!(!message.contains('\x1b'), "{message}");
        assert!(!message.contains('\u{202E}'), "{message}");
        assert!(!message.contains("leaked-value"), "{message}");
        assert!(message.contains("[redacted]"), "{message}");
    }

    #[tokio::test]
    async fn api_404_reports_web_ui_pages_and_keeps_generic_not_found() {
        let server = MockServer::start_async().await;
        let web_mock = server
            .mock_async(|when, then| {
                when.method(GET).path("/~desktop-snappers/+git");
                then.status(404)
                    .header("content-type", "text/plain;charset=utf-8")
                    .body(
                        "Object: <zope.browserpage.simpleviewclass.SimpleViewClass from \
                         /srv/launchpad/payloads/abc/lib/lp/code/templates/gitlisting.pt \
                         object at 0x1>, name: ''",
                    );
            })
            .await;
        let missing_mock = server
            .mock_async(|when, then| {
                when.method(GET).path("/bugs/999999999");
                then.status(404)
                    .header("content-type", "text/plain;charset=utf-8")
                    .body(
                        "Object: <lp.systemhomes.MaloneApplication object at 0x1>, \
                         name: '999999999'",
                    );
            })
            .await;
        let client = LaunchpadClient::anonymous().with_base_url(server.base_url());

        let err = client
            .get::<serde_json::Value>("/~desktop-snappers/+git")
            .await
            .unwrap_err();
        let LpError::NotFound(message) = err else {
            panic!("unexpected error: {err:?}");
        };
        assert!(message.contains("web-UI page"), "{message}");

        let err = client
            .get::<serde_json::Value>("/bugs/999999999")
            .await
            .unwrap_err();
        let LpError::NotFound(message) = err else {
            panic!("unexpected error: {err:?}");
        };
        assert_eq!(
            message,
            "The requested resource does not exist on Launchpad."
        );

        web_mock.assert_calls_async(1).await;
        missing_mock.assert_calls_async(1).await;
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn all_api_response_handlers_classify_404_bodies() {
        let server = MockServer::start_async().await;
        let mock = server
            .mock_async(|when, then| {
                when.method(GET).path("/devel/~x/+karma");
                then.status(404).body(
                    "Object: <zope.browserpage.metaconfigure.PersonView object at 0x1>, name: ''",
                );
            })
            .await;
        let client = LaunchpadClient::new(None).with_base_url(server.base_url());
        let http = reqwest::Client::new();
        let url = format!("{}/devel/~x/+karma", server.base_url());

        let resp = http.get(&url).send().await.unwrap();
        let err = client.handle_response_ok(resp).await.unwrap_err();
        assert!(
            matches!(&err, LpError::NotFound(message) if message.contains("web-UI page")),
            "{err:?}"
        );

        let resp = http.get(&url).send().await.unwrap();
        let err = client.handle_created_location(resp).await.unwrap_err();
        assert!(
            matches!(&err, LpError::NotFound(message) if message.contains("web-UI page")),
            "{err:?}"
        );

        mock.assert_calls_async(2).await;
    }

    #[tokio::test]
    async fn not_found_body_read_is_capped() {
        let server = MockServer::start_async().await;
        let marker = "Object: <zope.browserpage.simpleviewclass.SimpleViewClass from \
                      /srv/launchpad/payloads/abc/lib/lp/code/templates/gitlisting.pt \
                      object at 0x1>, name: ''";
        let early_mock = server
            .mock_async(|when, then| {
                when.method(GET).path("/devel/early");
                then.status(404)
                    .body(format!("{marker}{}", "x".repeat(NOT_FOUND_BODY_LIMIT)));
            })
            .await;
        let late_mock = server
            .mock_async(|when, then| {
                when.method(GET).path("/devel/late");
                then.status(404)
                    .body(format!("{}{marker}", "x".repeat(NOT_FOUND_BODY_LIMIT)));
            })
            .await;
        let client = LaunchpadClient::anonymous().with_base_url(server.base_url());

        let err = client
            .get::<serde_json::Value>("/devel/early")
            .await
            .unwrap_err();
        assert!(
            matches!(&err, LpError::NotFound(message) if message.contains("web-UI page")),
            "{err:?}"
        );

        let err = client
            .get::<serde_json::Value>("/devel/late")
            .await
            .unwrap_err();
        assert!(
            matches!(&err, LpError::NotFound(message) if message == NOT_FOUND_MESSAGE),
            "{err:?}"
        );

        early_mock.assert_calls_async(1).await;
        late_mock.assert_calls_async(1).await;
    }

    #[test]
    fn ensure_same_api_origin_accepts_same_origin_and_rejects_foreign_or_credentialed() {
        let client = LaunchpadClient::anonymous().with_base_url("https://api.launchpad.net/devel");
        client
            .ensure_same_api_origin("https://api.launchpad.net/1.0/people/+me", "me_link")
            .unwrap();

        let err_cross = client
            .ensure_same_api_origin(
                "https://evil.example/people/+me?oauth_token=toksecret",
                "me_link",
            )
            .unwrap_err()
            .to_string();
        assert!(err_cross.contains("cross-origin"), "{err_cross}");
        assert!(!err_cross.contains("toksecret"), "{err_cross}");

        let err_creds = client
            .ensure_same_api_origin(
                "https://user:pwsecret@api.launchpad.net/devel/people/+me",
                "me_link",
            )
            .unwrap_err()
            .to_string();
        assert!(err_creds.contains("embedded credentials"), "{err_creds}");
        assert!(!err_creds.contains("pwsecret"), "{err_creds}");
    }
}
