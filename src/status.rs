//! Connectivity and authentication status checks.
//!
//! Provides lightweight checks to verify:
//!
//! * Whether the user has stored OAuth credentials or a hardware-bound grant,
//!   with the default `authentication` feature.
//! * Whether the Launchpad REST API is reachable and returning valid responses.
//!
//! These checks are intentionally separate from the other domain modules so
//! that the `status` command can surface helpful diagnostics even when
//! something is misconfigured.
//!
//! # Example
//!
//! ```no_run
//! use lpcli::status;
//!
//! #[tokio::main]
//! async fn main() {
//!     let server = status::check_server().await;
//!     println!("Server reachable: {}", server.reachable);
//! }
//! ```

use serde::Deserialize;

#[cfg(feature = "authentication")]
use crate::auth;
use crate::client::LaunchpadClient;
use crate::error::LpError;
#[cfg(feature = "authentication")]
use crate::hardware_tokens::GrantStore;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Outcome of checking the Launchpad REST API server availability.
#[derive(Debug, Clone)]
pub struct ServerStatus {
    /// `true` when the API root endpoint returned a successful JSON response.
    pub reachable: bool,
    /// HTTP status code returned by the server, if a response was received.
    pub http_status: Option<u16>,
    /// The `resource_type_link` field from the API root JSON, confirming that
    /// the endpoint is serving a valid Launchpad API response.
    pub resource_type_link: Option<String>,
    /// Human-readable error description when `reachable` is `false`.
    pub error: Option<String>,
}

/// Outcome of checking the user's local authentication credentials.
#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
#[derive(Debug, Clone, Default)]
pub struct AuthStatus {
    /// `true` when a credential file was found and successfully parsed.
    pub logged_in: bool,
    /// Launchpad username (e.g. `"~someuser"`) obtained from a successful
    /// authenticated API call; `None` when not logged in or when the server
    /// is unreachable.
    pub username: Option<String>,
    /// The account of a stored hardware-bound grant.  When set, the grant is
    /// used for authenticated requests.  It is not verified with Launchpad,
    /// because minting a token would need a touch of the security key.
    pub hardware_account: Option<String>,
    /// Error encountered while loading a stored hardware-bound grant, when one
    /// is configured or present on disk/keyring but unreadable. When set,
    /// classic credentials are not consulted so hardware-grant precedence is
    /// preserved.
    pub hardware_error: Option<String>,
}

// ---------------------------------------------------------------------------
// Minimal deserialization of the Launchpad service-root
// ---------------------------------------------------------------------------

/// Subset of the Launchpad service-root JSON response used for status checks.
///
/// All other fields returned by the API are silently ignored.
#[derive(Debug, Deserialize)]
struct ApiRoot {
    /// Identifies this endpoint as a valid Launchpad service root.
    resource_type_link: Option<String>,
    /// Points to the authenticated user's person resource.
    /// Present and non-null only for authenticated requests.
    #[cfg(feature = "authentication")]
    me_link: Option<String>,
}

/// Minimal deserialisation of a Launchpad person resource used to extract the
/// authenticated user's Launchpad username.
#[cfg(feature = "authentication")]
#[derive(Debug, Deserialize)]
struct MePerson {
    /// Launchpad username (e.g. `"someuser"`), without the leading `~`.
    name: Option<String>,
}

// ---------------------------------------------------------------------------
// Public functions
// ---------------------------------------------------------------------------

/// Check whether the Launchpad REST API server is reachable and functional.
///
/// Makes an **unauthenticated** GET request to the API root
/// (`https://api.launchpad.net/devel/`) and verifies that a valid JSON
/// response is received.
///
/// This function does not return `Err`; all failures are encoded in the
/// returned [`ServerStatus`] so callers can display them without propagating
/// errors.
pub async fn check_server() -> ServerStatus {
    let client = LaunchpadClient::anonymous();
    match client.get::<ApiRoot>("").await {
        Ok(root) => ServerStatus {
            reachable: true,
            http_status: Some(200),
            resource_type_link: root.resource_type_link,
            error: None,
        },
        Err(e) => {
            let http_status = match &e {
                LpError::Api { status, .. } => Some(*status),
                _ => None,
            };
            ServerStatus {
                reachable: false,
                http_status,
                resource_type_link: None,
                error: Some(crate::error::redact_secrets(&e.to_string())),
            }
        }
    }
}

/// Check whether the user has stored OAuth credentials and, if so, verify
/// them against the Launchpad API.
///
/// Behaviour:
///
/// * If a hardware-bound grant is stored, returns `logged_in: true` with
///   `hardware_account` set, without contacting Launchpad.
/// * If loading a stored hardware-bound grant fails, returns
///   `AuthStatus { logged_in: false, hardware_error: Some(...), .. }` without
///   falling back to classic credentials.
/// * If no credential file exists, returns
///   `AuthStatus { logged_in: false, username: None, .. }`.
/// * If credentials exist and the server is reachable, an authenticated
///   request is made to the API root to obtain the Launchpad username from
///   the `me_link` field.
/// * If credentials exist but the server cannot be reached (or the token has
///   been revoked), returns `AuthStatus { logged_in: true, username: None, .. }`
///   to indicate that local credentials are present but unverified.
#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
pub async fn check_auth() -> AuthStatus {
    check_auth_with(&GrantStore::from_env(), auth::load_credentials, None).await
}

#[cfg(feature = "authentication")]
async fn check_auth_with(
    store: &GrantStore,
    load_classic: impl FnOnce() -> crate::error::Result<auth::Credentials>,
    api_base_url: Option<&str>,
) -> AuthStatus {
    // 1. A stored hardware-bound grant takes precedence over classic
    //    credentials, matching how lpcli chooses credentials for requests.
    //    Preserve load errors instead of falling back to classic credentials.
    match store.load() {
        Ok(Some(credentials)) => {
            return AuthStatus {
                logged_in: true,
                username: None,
                hardware_account: Some(credentials.grant().account().to_string()),
                hardware_error: None,
            };
        }
        Err(err) => {
            return AuthStatus {
                logged_in: false,
                username: None,
                hardware_account: None,
                hardware_error: Some(crate::error::redact_secrets(&err.to_string())),
            };
        }
        Ok(None) => {}
    }

    // 2. Try to load credentials from the OS keyring or fallback file.
    let creds = match load_classic() {
        Ok(c) => c,
        Err(_) => return AuthStatus::default(),
    };

    // 3. Credentials are present; make an authenticated request to the API
    //    root to obtain the `me_link` and extract the Launchpad username.
    let mut client = LaunchpadClient::new(Some(creds));
    if let Some(base) = api_base_url {
        client = client.with_base_url(base);
    }
    let username = fetch_username(&client).await;

    AuthStatus {
        logged_in: true,
        username,
        hardware_account: None,
        hardware_error: None,
    }
}

#[cfg(feature = "authentication")]
async fn fetch_username(client: &LaunchpadClient) -> Option<String> {
    let root = client.get::<ApiRoot>("").await.ok()?;
    // `me_link` is "https://api.launchpad.net/devel/people/+me",
    // which redirects to the authenticated user's person resource.
    // Follow it with another authenticated GET to obtain the real
    // username from the `name` field.
    let me_url = root.me_link?;
    client.ensure_same_api_origin(&me_url, "me_link").ok()?;
    let person = client.get_url::<MePerson>(&me_url).await.ok()?;
    person.name.map(|n| format!("~{n}"))
}

#[cfg(all(test, feature = "authentication"))]
mod tests {
    use super::*;
    use crate::hardware_tokens::{
        HARDWARE_CONSUMER_KEY, HardwareTokenCredentials, HardwareTokenGrant,
    };
    use httpmock::{Method::GET, MockServer};

    fn test_classic_creds() -> auth::Credentials {
        auth::Credentials::new("lpcli", "tok", "topsecret")
    }

    #[tokio::test]
    async fn check_auth_follows_same_origin_me_link() {
        let server = MockServer::start_async().await;
        let base = server.base_url();
        let dir = tempfile::tempdir().unwrap();
        let store = GrantStore::File(dir.path().join("missing-grant.json"));

        let root = server
            .mock_async(|when, then| {
                when.method(GET).path("/");
                then.status(200)
                    .body(format!(r#"{{"me_link": "{base}/people/+me"}}"#));
            })
            .await;
        let me = server
            .mock_async(|when, then| {
                when.method(GET).path("/people/+me");
                then.status(200).body(r#"{"name": "alice"}"#);
            })
            .await;

        let status = check_auth_with(&store, || Ok(test_classic_creds()), Some(&base)).await;
        assert!(status.logged_in);
        assert_eq!(status.username.as_deref(), Some("~alice"));
        assert_eq!(status.hardware_account, None);
        assert_eq!(status.hardware_error, None);

        root.assert_async().await;
        me.assert_async().await;
    }

    #[tokio::test]
    async fn check_auth_rejects_cross_origin_and_credentialed_me_link() {
        let api = MockServer::start_async().await;
        let foreign = MockServer::start_async().await;
        let api_base = api.base_url();
        let foreign_base = foreign.base_url();
        let dir = tempfile::tempdir().unwrap();
        let store = GrantStore::File(dir.path().join("missing-grant.json"));

        let never_foreign = crate::test_support::mock_never_foreign(&foreign).await;
        let root_cross = api
            .mock_async(|when, then| {
                when.method(GET).path("/");
                then.status(200)
                    .body(format!(r#"{{"me_link": "{foreign_base}/people/+me"}}"#));
            })
            .await;

        let status = check_auth_with(&store, || Ok(test_classic_creds()), Some(&api_base)).await;
        assert!(status.logged_in);
        assert_eq!(status.username, None);
        assert_eq!(status.hardware_error, None);
        root_cross.assert_async().await;
        root_cross.delete_async().await;

        // Embedded userinfo credentials in same-origin me_link are also refused.
        let authed_host = api_base
            .strip_prefix("http://")
            .map(|rest| format!("http://user:secret@{rest}/people/+me"))
            .unwrap();
        let root_creds = api
            .mock_async(|when, then| {
                when.method(GET).path("/");
                then.status(200)
                    .body(format!(r#"{{"me_link": "{authed_host}"}}"#));
            })
            .await;
        let never_me = crate::test_support::mock_never(&api, GET, "/people/+me").await;

        let status = check_auth_with(&store, || Ok(test_classic_creds()), Some(&api_base)).await;
        assert!(status.logged_in);
        assert_eq!(status.username, None);
        root_creds.assert_async().await;
        never_me.assert_calls_async(0).await;
        never_foreign.assert_calls_async(0).await;
    }

    #[tokio::test]
    async fn check_auth_does_not_downgrade_to_classic_when_hardware_grant_fails_to_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("grant.json");
        std::fs::write(&path, b"{corrupt json").unwrap();
        let store = GrantStore::File(path);

        let status = check_auth_with(
            &store,
            || panic!("classic credentials must not be loaded when hardware grant fails"),
            None,
        )
        .await;
        assert!(!status.logged_in);
        assert_eq!(status.username, None);
        assert_eq!(status.hardware_account, None);
        assert!(status.hardware_error.is_some());
    }

    #[tokio::test]
    async fn check_auth_hardware_grant_takes_precedence_without_classic_or_network() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("grant.json");
        let creds = HardwareTokenCredentials::new(
            HardwareTokenGrant::new("refresh-tok", "refresh-sec", "alice").unwrap(),
            HARDWARE_CONSUMER_KEY,
        )
        .unwrap();
        std::fs::write(&path, creds.to_json().unwrap().as_bytes()).unwrap();
        let store = GrantStore::File(path);

        let status = check_auth_with(
            &store,
            || panic!("classic credentials must not be loaded when hardware grant is present"),
            None,
        )
        .await;
        assert!(status.logged_in);
        assert_eq!(status.username, None);
        assert_eq!(status.hardware_account.as_deref(), Some("alice"));
        assert_eq!(status.hardware_error, None);
    }
}
