//! Launchpad Snap recipe operations.
//!
//! # Supported operations
//!
//! | Function | Description |
//! |----------|-------------|
//! | [`get_snap`] | Fetch a snap recipe by owner and name |
//! | [`find_snaps_by_owner`] | List snaps owned by a Launchpad person |
//! | [`find_snaps_by_store_name`] | Find snaps by registered store name |
//! | [`get_snap_pending_builds`] | List pending builds for a snap |
//! | [`get_snap_completed_builds`] | List recent completed builds for a snap |
//! | [`get_snap_completed_builds_for_url_raw`] | Fetch completed builds from a resolved snap URL |
//! | `request_snap_builds` | Request builds for a snap recipe *(requires `authentication`)* |
//! | [`resolve_snap_url`] | Resolve a project-scoped recipe from a 404 |
//!
//! Reads and entry-creating mutations also have `*_raw` counterparts that
//! keep the exact JSON Launchpad returned (see [`Raw`]).
//!
//! Recipes that belong to a project live at `/~owner/project/+snap/name`
//! instead of `/~owner/+snap/name`. Pass the project in [`SnapRef`] when it is
//! known; otherwise a 404 on the owner-level path is resolved through the
//! owner's recipe list by [`resolve_snap_url()`].

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
#[cfg(feature = "authentication")]
use std::collections::HashMap;

use crate::client::{Collection, LaunchpadClient, Raw};
use crate::error::{LpError, Result};

// ---------------------------------------------------------------------------
// Domain types
// ---------------------------------------------------------------------------

/// A Launchpad snap recipe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snap {
    /// Recipe name.
    pub name: Option<String>,
    /// API link to the owner.
    pub owner_link: Option<String>,
    /// Registered store package name, if any.
    pub store_name: Option<String>,
    /// Whether builds are automatically uploaded to the store.
    pub store_upload: Option<bool>,
    /// Whether the recipe is private.
    pub private: Option<bool>,
    /// Description of the snap.
    pub description: Option<String>,
    /// The Git repository URL this snap builds from.
    pub git_repository_url: Option<String>,
    /// The Git repository API link.
    pub git_repository_link: Option<String>,
    /// The Git branch path.
    pub git_path: Option<String>,
    /// API self-link.
    pub self_link: Option<String>,
    /// Launchpad web link.
    pub web_link: Option<String>,
    /// Date the recipe was created.
    pub date_created: Option<Timestamp>,
}

/// A snap build record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapBuild {
    /// Human-readable title.
    pub title: Option<String>,
    /// The pocket built against.
    pub pocket: Option<String>,
    /// Build farm job state.
    pub buildstate: Option<String>,
    /// API link to the person who requested the build.
    pub requester_link: Option<String>,
    /// API link to the target distribution architecture series.
    pub distro_arch_series_link: Option<String>,
    /// When the build started running.
    pub date_started: Option<Timestamp>,
    /// When the build finished, for completed builds.
    #[serde(rename = "datebuilt")]
    pub date_built: Option<Timestamp>,
    /// Architecture the build targets, e.g. `"amd64"`.
    pub arch_tag: Option<String>,
    /// Build farm queue score.
    pub score: Option<i64>,
    /// Store upload status.
    pub store_upload_status: Option<String>,
    /// URL of the upload failure log, if any.
    pub upload_log_url: Option<String>,
    /// API self-link.
    pub self_link: Option<String>,
    /// Launchpad web link.
    pub web_link: Option<String>,
}

/// A request to build a snap for multiple architectures.
#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapBuildRequest {
    /// Request status: `"Pending"`, `"Failed"`, or `"Completed"`.
    pub status: Option<String>,
    /// Error message, if the request failed.
    pub error_message: Option<String>,
    /// When the request was created.
    pub date_requested: Option<Timestamp>,
    /// When the request finished.
    pub date_finished: Option<Timestamp>,
    /// API self-link.
    pub self_link: Option<String>,
    /// Launchpad web link.
    pub web_link: Option<String>,
}

// ---------------------------------------------------------------------------
// Recipe references
// ---------------------------------------------------------------------------

/// Identifies a snap recipe, which may belong to a project.
///
/// A recipe lives at `/~owner/+snap/name`, or at `/~owner/project/+snap/name`
/// when it belongs to a project. Launchpad exposes no `project` field, so the
/// project is only known when the caller supplies it; otherwise a 404 on the
/// owner-level path resolves it from the owner's recipe list (see
/// [`resolve_snap_url()`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapRef<'a> {
    /// Owner Launchpad name, without `~`.
    pub owner: &'a str,
    /// Project the recipe belongs to, when it is project-scoped.
    pub project: Option<&'a str>,
    /// Recipe name.
    pub name: &'a str,
}

impl SnapRef<'_> {
    /// The recipe's API path, relative to the API root.
    fn path(&self) -> String {
        match self.project {
            Some(project) => format!(
                "/~{}/{}/+snap/{}",
                urlenc(self.owner),
                urlenc(project),
                urlenc(self.name)
            ),
            None => format!("/~{}/+snap/{}", urlenc(self.owner), urlenc(self.name)),
        }
    }

    fn validated_path(&self) -> Result<String> {
        validate_segment("owner", self.owner)?;
        if let Some(project) = self.project {
            validate_segment("project", project)?;
        }
        validate_segment("name", self.name)?;
        Ok(self.path())
    }
}

fn validate_segment(label: &str, value: &str) -> Result<()> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed != value
        || matches!(value, "." | "..")
        || value.contains(['/', '\\', '?', '#'])
        || value.chars().any(char::is_control)
    {
        let safe =
            crate::error::redact_secrets(&crate::download::sanitize_terminal_fragment(value));
        return Err(LpError::Usage(format!(
            "Invalid snap {label} '{safe}': must be a single non-empty path segment."
        )));
    }
    Ok(())
}

fn validate_snap_self_link(client: &LaunchpadClient, raw: &str) -> Result<String> {
    client.ensure_same_api_origin(raw, "snap self_link")?;
    let mut parsed = url::Url::parse(raw).map_err(|_| {
        LpError::Other(format!(
            "Refusing to follow invalid Launchpad snap self_link: {}",
            crate::download::redact_url_for_display(raw)
        ))
    })?;
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(LpError::Other(format!(
            "Refusing to follow Launchpad snap self_link with query or fragment: {}",
            crate::download::redact_url_for_display(raw)
        )));
    }
    let trimmed_path = parsed.path().trim_end_matches('/').to_string();
    let segments: Vec<&str> = trimmed_path.split('/').filter(|s| !s.is_empty()).collect();
    let is_snap_path = segments.len() >= 3
        && segments[segments.len() - 2] == "+snap"
        && !segments[segments.len() - 1].is_empty()
        && (segments[segments.len() - 3].starts_with('~')
            || (segments.len() >= 4 && segments[segments.len() - 4].starts_with('~')));
    if !is_snap_path {
        return Err(LpError::Other(format!(
            "Refusing to follow non-snap Launchpad snap self_link: {}",
            crate::download::redact_url_for_display(raw)
        )));
    }
    parsed.set_path(&trimmed_path);
    Ok(parsed.to_string())
}

/// Resolve the API URL of a recipe whose owner-level path returned `not_found`.
///
/// The project segment cannot be guessed (it need not match the recipe name),
/// so it is looked up from the owner's recipes. Shades of cost: this runs only
/// after a failure, and only when no project was given.
///
/// Returns the original error when the owner has no recipe with that name, and
/// a usage error when several projects use the same name.
pub async fn resolve_snap_url(
    client: &LaunchpadClient,
    snap: &SnapRef<'_>,
    not_found: LpError,
) -> Result<String> {
    if snap.project.is_some() {
        return Err(not_found);
    }
    let owner_path = snap.validated_path()?;
    let owner_snaps = match find_snaps_by_owner(client, snap.owner).await {
        Ok(snaps) => snaps,
        Err(LpError::NotFound(_)) => return Err(not_found),
        Err(LpError::Api {
            status: 400,
            ref message,
        }) if message.contains("owner: No such object") => return Err(not_found),
        Err(err) => return Err(err),
    };
    let candidates: Vec<Snap> = owner_snaps
        .into_iter()
        .filter(|candidate| candidate.name.as_deref() == Some(snap.name))
        .collect();
    if let [only] = candidates.as_slice() {
        let Some(link) = only.self_link.as_deref() else {
            return Err(not_found);
        };
        let resolved = validate_snap_self_link(client, link)?;
        let owner_url = client.url(&owner_path);
        let normalized_owner = url::Url::parse(&owner_url)
            .ok()
            .map(|mut parsed| {
                let trimmed = parsed.path().trim_end_matches('/').to_string();
                parsed.set_path(&trimmed);
                parsed.to_string()
            })
            .unwrap_or(owner_url);
        if resolved == normalized_owner {
            return Err(not_found);
        }
        return Ok(resolved);
    }
    if candidates.len() > 1 {
        let total = candidates.len();
        let mut links: Vec<String> = candidates
            .into_iter()
            .filter_map(|candidate| candidate.web_link.or(candidate.self_link))
            .map(|link| crate::download::redact_url_for_display(&link))
            .collect();
        links.sort();
        let safe_owner =
            crate::error::redact_secrets(&crate::download::sanitize_terminal_fragment(snap.owner));
        let safe_name =
            crate::error::redact_secrets(&crate::download::sanitize_terminal_fragment(snap.name));
        let detail = if links.is_empty() {
            String::new()
        } else {
            format!(": {}", links.join(", "))
        };
        return Err(LpError::Usage(format!(
            "{total} snap recipes owned by '{safe_owner}' are named '{safe_name}'{detail}. \
             Pass --project to choose one."
        )));
    }
    Err(not_found)
}

// ---------------------------------------------------------------------------
// API functions
// ---------------------------------------------------------------------------

/// Fetch a snap recipe identified by [`SnapRef`].
pub async fn get_snap(client: &LaunchpadClient, snap: &SnapRef<'_>) -> Result<Snap> {
    let url = client.url(&snap.validated_path()?);
    match client.get_url(&url).await {
        Err(err @ LpError::NotFound(_)) => {
            let url = resolve_snap_url(client, snap, err).await?;
            client.get_url(&url).await
        }
        result => result,
    }
}

/// Like [`get_snap()`], but also keep the exact Launchpad JSON.
pub async fn get_snap_raw(client: &LaunchpadClient, snap: &SnapRef<'_>) -> Result<Raw<Snap>> {
    let url = client.url(&snap.validated_path()?);
    match client.get_url_raw(&url).await {
        Err(err @ LpError::NotFound(_)) => {
            let url = resolve_snap_url(client, snap, err).await?;
            client.get_url_raw(&url).await
        }
        result => result,
    }
}

/// List snap recipes owned by a Launchpad person or team.
pub async fn find_snaps_by_owner(client: &LaunchpadClient, owner: &str) -> Result<Vec<Snap>> {
    Collection::fetch_all(client, &snaps_by_owner_url(client, owner)).await
}

/// Like [`find_snaps_by_owner()`], but return Launchpad's collection shape
/// with every page's entries unmodified.
pub async fn find_snaps_by_owner_raw(
    client: &LaunchpadClient,
    owner: &str,
) -> Result<Raw<Vec<Snap>>> {
    Collection::fetch_all_raw(client, &snaps_by_owner_url(client, owner)).await
}

fn snaps_by_owner_url(client: &LaunchpadClient, owner: &str) -> String {
    let owner_url = client.url(&format!("/~{}", urlenc(owner)));
    let enc: String = url::form_urlencoded::byte_serialize(owner_url.as_bytes()).collect();
    client.url(&format!("/+snaps?ws.op=findByOwner&owner={enc}"))
}

/// Find snap recipes by their registered store package name.
pub async fn find_snaps_by_store_name(
    client: &LaunchpadClient,
    store_name: &str,
) -> Result<Vec<Snap>> {
    Collection::fetch_all(client, &snaps_by_store_name_url(client, store_name)).await
}

/// Like [`find_snaps_by_store_name()`], but return Launchpad's collection
/// shape with every page's entries unmodified.
pub async fn find_snaps_by_store_name_raw(
    client: &LaunchpadClient,
    store_name: &str,
) -> Result<Raw<Vec<Snap>>> {
    Collection::fetch_all_raw(client, &snaps_by_store_name_url(client, store_name)).await
}

fn snaps_by_store_name_url(client: &LaunchpadClient, store_name: &str) -> String {
    let enc: String = url::form_urlencoded::byte_serialize(store_name.as_bytes()).collect();
    client.url(&format!("/+snaps?ws.op=findByStoreName&store_name={enc}"))
}

/// List pending builds for a snap recipe.
pub async fn get_snap_pending_builds(
    client: &LaunchpadClient,
    snap: &SnapRef<'_>,
) -> Result<Vec<SnapBuild>> {
    let url = client.url(&format!("{}/pending_builds", snap.validated_path()?));
    match Collection::fetch_all(client, &url).await {
        Err(err @ LpError::NotFound(_)) => {
            let url = resolve_snap_url(client, snap, err).await?;
            Collection::fetch_all(client, &format!("{url}/pending_builds")).await
        }
        result => result,
    }
}

/// Like [`get_snap_pending_builds()`], but return Launchpad's collection
/// shape with every page's entries unmodified.
pub async fn get_snap_pending_builds_raw(
    client: &LaunchpadClient,
    snap: &SnapRef<'_>,
) -> Result<Raw<Vec<SnapBuild>>> {
    let url = client.url(&format!("{}/pending_builds", snap.validated_path()?));
    match Collection::fetch_all_raw(client, &url).await {
        Err(err @ LpError::NotFound(_)) => {
            let url = resolve_snap_url(client, snap, err).await?;
            Collection::fetch_all_raw(client, &format!("{url}/pending_builds")).await
        }
        result => result,
    }
}

/// List the most recent completed builds for a snap recipe.
///
/// Launchpad returns completed builds newest first by `datebuilt`, so `limit`
/// is the number of most recent builds to fetch.
pub async fn get_snap_completed_builds(
    client: &LaunchpadClient,
    snap: &SnapRef<'_>,
    limit: u32,
) -> Result<Vec<SnapBuild>> {
    ensure_positive_limit(limit)?;
    let url = client.url(&completed_builds_path(&snap.validated_path()?, limit));
    match Collection::fetch_page(client, &url).await {
        Err(err @ LpError::NotFound(_)) => {
            let url = resolve_snap_url(client, snap, err).await?;
            Collection::fetch_page(client, &format!("{url}/completed_builds?ws.size={limit}")).await
        }
        result => result,
    }
}

/// Like [`get_snap_completed_builds()`], but return Launchpad's result page.
///
/// The page keeps `next_collection_link` when `limit` cut the results short,
/// and its entries are unmodified.
pub async fn get_snap_completed_builds_raw(
    client: &LaunchpadClient,
    snap: &SnapRef<'_>,
    limit: u32,
) -> Result<Raw<Collection<SnapBuild>>> {
    ensure_positive_limit(limit)?;
    let url = client.url(&completed_builds_path(&snap.validated_path()?, limit));
    match Collection::fetch_page_raw(client, &url).await {
        Err(err @ LpError::NotFound(_)) => {
            let url = resolve_snap_url(client, snap, err).await?;
            Collection::fetch_page_raw(client, &format!("{url}/completed_builds?ws.size={limit}"))
                .await
        }
        result => result,
    }
}

/// Like [`get_snap_completed_builds_raw()`], but fetch directly from a
/// validated snap recipe `self_link`.
///
/// Used when the caller already fetched the recipe entry and wants to avoid
/// repeating a project-scope resolution request.
pub async fn get_snap_completed_builds_for_url_raw(
    client: &LaunchpadClient,
    snap_url: &str,
    limit: u32,
) -> Result<Raw<Collection<SnapBuild>>> {
    ensure_positive_limit(limit)?;
    let base = validate_snap_self_link(client, snap_url)?;
    Collection::fetch_page_raw(client, &format!("{base}/completed_builds?ws.size={limit}")).await
}

fn ensure_positive_limit(limit: u32) -> Result<()> {
    if limit == 0 {
        return Err(LpError::Usage(
            "limit must be a positive number".to_string(),
        ));
    }
    Ok(())
}

fn completed_builds_path(snap_path: &str, limit: u32) -> String {
    format!("{snap_path}/completed_builds?ws.size={limit}")
}

/// Request builds for a snap recipe.
///
/// `archive_url` should be the full Launchpad API URL of the archive, e.g.
/// `"https://api.launchpad.net/devel/ubuntu/+archive/primary"`.
///
/// `pocket` is one of: `"Release"`, `"Security"`, `"Updates"`,
/// `"Proposed"`, `"Backports"`.
#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
pub async fn request_snap_builds(
    client: &LaunchpadClient,
    snap: &SnapRef<'_>,
    archive_url: &str,
    pocket: &str,
) -> Result<SnapBuildRequest> {
    let location = request_snap_builds_location(client, snap, archive_url, pocket).await?;
    client.get_url(&location).await
}

/// Like [`request_snap_builds()`], but return the created build request's
/// exact Launchpad JSON.
///
/// # Errors
///
/// If Launchpad accepts the request but reading it back from the reported
/// location fails, returns [`LpError::Partial`].
#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
pub async fn request_snap_builds_raw(
    client: &LaunchpadClient,
    snap: &SnapRef<'_>,
    archive_url: &str,
    pocket: &str,
) -> Result<Raw<SnapBuildRequest>> {
    let location = request_snap_builds_location(client, snap, archive_url, pocket).await?;
    client
        .get_created_raw(&location, "Requesting snap builds")
        .await
}

#[cfg(feature = "authentication")]
async fn request_snap_builds_location(
    client: &LaunchpadClient,
    snap: &SnapRef<'_>,
    archive_url: &str,
    pocket: &str,
) -> Result<String> {
    let path = snap.validated_path()?;
    let mut params = HashMap::new();
    params.insert("ws.op", "requestBuilds");
    params.insert("archive", archive_url);
    params.insert("pocket", pocket);
    match client.post_created_location(&path, &params).await {
        Err(err @ LpError::NotFound(_)) => {
            let url = resolve_snap_url(client, snap, err).await?;
            client.post_url_created_location(&url, &params).await
        }
        result => result,
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn urlenc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use httpmock::Method::GET;
    #[cfg(feature = "authentication")]
    use httpmock::Method::POST;
    use httpmock::MockServer;

    #[test]
    fn snap_deserialise_minimal() {
        let json = r#"{
            "name": "my-snap",
            "owner_link": "https://api.launchpad.net/devel/~jdoe",
            "store_name": "my-snap",
            "store_upload": true,
            "private": false,
            "description": null,
            "git_repository_url": null,
            "git_repository_link": null,
            "git_path": "refs/heads/main",
            "self_link": null,
            "web_link": null,
            "date_created": null
        }"#;
        let snap: Snap = serde_json::from_str(json).unwrap();
        assert_eq!(snap.name.as_deref(), Some("my-snap"));
        assert_eq!(snap.store_upload, Some(true));
    }

    #[test]
    fn snap_ref_path_includes_the_project_when_known() {
        let plain = SnapRef {
            owner: "jdoe",
            project: None,
            name: "my-snap",
        };
        assert_eq!(plain.path(), "/~jdoe/+snap/my-snap");
        let scoped = SnapRef {
            owner: "jdoe",
            project: Some("my-project"),
            name: "my-snap",
        };
        assert_eq!(scoped.path(), "/~jdoe/my-project/+snap/my-snap");
    }

    #[test]
    fn snap_build_deserialise_completed() {
        let json = r#"{
            "title": "amd64 build of my-snap snap package in ubuntu jammy-updates",
            "pocket": "Updates",
            "buildstate": "Successfully built",
            "requester_link": "https://api.launchpad.net/devel/~jdoe",
            "distro_arch_series_link": "https://api.launchpad.net/devel/ubuntu/jammy/amd64",
            "date_started": "2024-03-06T16:30:16.383012+00:00",
            "datebuilt": "2024-03-06T16:44:25.170667+00:00",
            "arch_tag": "amd64",
            "score": null,
            "store_upload_status": "Uploaded",
            "upload_log_url": null,
            "self_link": "https://api.launchpad.net/devel/~jdoe/+snap/my-snap/+build/2411844",
            "web_link": "https://launchpad.net/~jdoe/+snap/my-snap/+build/2411844"
        }"#;
        let build: SnapBuild = serde_json::from_str(json).unwrap();
        assert_eq!(build.arch_tag.as_deref(), Some("amd64"));
        assert_eq!(build.buildstate.as_deref(), Some("Successfully built"));
        assert_eq!(
            build.date_built.map(|ts| ts.to_string()),
            Some("2024-03-06T16:44:25.170667Z".to_string())
        );
    }

    #[cfg(feature = "authentication")]
    #[test]
    fn snap_build_request_deserialise() {
        let json = r#"{
            "status": "Pending",
            "error_message": null,
            "date_requested": null,
            "date_finished": null,
            "self_link": "https://api.launchpad.net/devel/~jdoe/+snap/my-snap/+build-request/1",
            "web_link": null
        }"#;
        let req: SnapBuildRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.status.as_deref(), Some("Pending"));
    }

    #[test]
    fn snap_ref_rejects_invalid_segments() {
        for bad in ["", "  ", ".", "..", "a/b", "a\\b", "a?b", "a#b", "a\nb"] {
            assert!(
                matches!(
                    SnapRef {
                        owner: bad,
                        project: None,
                        name: "my-snap",
                    }
                    .validated_path(),
                    Err(LpError::Usage(_))
                ),
                "owner {bad:?} must fail"
            );
            assert!(
                matches!(
                    SnapRef {
                        owner: "jdoe",
                        project: Some(bad),
                        name: "my-snap",
                    }
                    .validated_path(),
                    Err(LpError::Usage(_))
                ),
                "project {bad:?} must fail"
            );
            assert!(
                matches!(
                    SnapRef {
                        owner: "jdoe",
                        project: None,
                        name: bad,
                    }
                    .validated_path(),
                    Err(LpError::Usage(_))
                ),
                "name {bad:?} must fail"
            );
        }
    }

    #[tokio::test]
    async fn completed_builds_rejects_zero_limit() {
        let client = LaunchpadClient::anonymous();
        let snap = SnapRef {
            owner: "jdoe",
            project: None,
            name: "my-snap",
        };
        assert!(matches!(
            get_snap_completed_builds(&client, &snap, 0).await,
            Err(LpError::Usage(_))
        ));
        assert!(matches!(
            get_snap_completed_builds_raw(&client, &snap, 0).await,
            Err(LpError::Usage(_))
        ));
        assert!(matches!(
            get_snap_completed_builds_for_url_raw(
                &client,
                "https://api.launchpad.net/devel/~jdoe/+snap/my-snap",
                0,
            )
            .await,
            Err(LpError::Usage(_))
        ));
    }

    #[tokio::test]
    async fn resolve_snap_url_rejects_untrusted_or_malformed_self_links() {
        let server = MockServer::start_async().await;
        let base = server.base_url();
        let client = LaunchpadClient::anonymous().with_base_url(base.clone());
        let snap = SnapRef {
            owner: "jdoe",
            project: None,
            name: "my-snap",
        };

        let credentialed = base.replacen("http://", "http://user:pw@", 1);
        let bad_links = [
            "https://evil.example/~jdoe/proj/+snap/my-snap".to_string(),
            format!("{credentialed}/~jdoe/proj/+snap/my-snap"),
            format!("{base}/~jdoe/proj/+snap/my-snap?ws.op=foo"),
            format!("{base}/~jdoe/proj/+snap/my-snap#frag"),
            format!("{base}/~jdoe/not-a-snap"),
        ];

        for bad_link in bad_links {
            let body = serde_json::json!({
                "total_size": 1,
                "start": 0,
                "entries": [{
                    "name": "my-snap",
                    "self_link": bad_link,
                }]
            });
            let mock = server
                .mock_async(|when, then| {
                    when.method(GET)
                        .path("/+snaps")
                        .query_param("ws.op", "findByOwner")
                        .query_param("owner", format!("{base}/~jdoe"));
                    then.status(200).body(body.to_string());
                })
                .await;

            let err = resolve_snap_url(&client, &snap, LpError::NotFound("orig".into()))
                .await
                .unwrap_err();
            assert!(
                matches!(err, LpError::Other(_)),
                "bad link {bad_link} gave {err:?}"
            );
            mock.assert_async().await;
            mock.delete_async().await;
        }

        // A self_link equal to the already-attempted owner-level URL must not
        // retry the same URL (returns the original NotFound instead).
        let owner_body = serde_json::json!({
            "total_size": 1,
            "start": 0,
            "entries": [{
                "name": "my-snap",
                "self_link": format!("{base}/~jdoe/+snap/my-snap/"),
            }]
        });
        let owner_mock = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/+snaps")
                    .query_param("ws.op", "findByOwner")
                    .query_param("owner", format!("{base}/~jdoe"));
                then.status(200).body(owner_body.to_string());
            })
            .await;
        let err = resolve_snap_url(&client, &snap, LpError::NotFound("orig".into()))
            .await
            .unwrap_err();
        assert!(
            matches!(err, LpError::NotFound(ref m) if m == "orig"),
            "{err:?}"
        );
        owner_mock.assert_async().await;
    }

    #[tokio::test]
    async fn resolve_snap_url_preserves_not_found_for_unknown_owner_and_propagates_5xx() {
        let server = MockServer::start_async().await;
        let base = server.base_url();
        let client = LaunchpadClient::anonymous().with_base_url(base.clone());
        let snap = SnapRef {
            owner: "nonexistent",
            project: None,
            name: "my-snap",
        };

        let bad_owner = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/+snaps")
                    .query_param("ws.op", "findByOwner")
                    .query_param("owner", format!("{base}/~nonexistent"));
                then.status(400)
                    .body(format!("owner: No such object \"{base}/~nonexistent\"."));
            })
            .await;

        let err = resolve_snap_url(&client, &snap, LpError::NotFound("orig-404".into()))
            .await
            .unwrap_err();
        assert!(
            matches!(err, LpError::NotFound(ref m) if m == "orig-404"),
            "{err:?}"
        );
        bad_owner.assert_async().await;
        bad_owner.delete_async().await;

        let server_err = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/+snaps")
                    .query_param("ws.op", "findByOwner")
                    .query_param("owner", format!("{base}/~nonexistent"));
                then.status(502).body("Bad Gateway");
            })
            .await;
        let err = resolve_snap_url(&client, &snap, LpError::NotFound("orig-404".into()))
            .await
            .unwrap_err();
        assert!(matches!(err, LpError::Api { status: 502, .. }), "{err:?}");
        server_err.assert_async().await;
    }

    #[tokio::test]
    async fn resolve_snap_url_ambiguous_handles_missing_links_and_sanitizes() {
        let server = MockServer::start_async().await;
        let base = server.base_url();
        let client = LaunchpadClient::anonymous().with_base_url(base.clone());
        let snap = SnapRef {
            owner: "jdoe",
            project: None,
            name: "my-snap",
        };

        // Two matches with neither web_link nor self_link still count as 2.
        let body_no_links = serde_json::json!({
            "total_size": 2,
            "start": 0,
            "entries": [
                {"name": "my-snap"},
                {"name": "my-snap"},
            ]
        });
        let mock_no_links = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/+snaps")
                    .query_param("ws.op", "findByOwner")
                    .query_param("owner", format!("{base}/~jdoe"));
                then.status(200).body(body_no_links.to_string());
            })
            .await;
        let err = resolve_snap_url(&client, &snap, LpError::NotFound("orig".into()))
            .await
            .unwrap_err();
        let LpError::Usage(msg) = err else {
            panic!("expected usage error, got {err:?}");
        };
        assert!(msg.starts_with("2 snap recipes owned by 'jdoe'"), "{msg}");
        assert!(!msg.contains(": ."), "{msg}");
        mock_no_links.assert_async().await;
        mock_no_links.delete_async().await;

        // Unsafe characters and query secrets in candidate links are stripped.
        let body_dirty = serde_json::json!({
            "total_size": 2,
            "start": 0,
            "entries": [
                {
                    "name": "my-snap",
                    "web_link": "https://user:secretpw@launchpad.net/~jdoe/one/+snap/my-snap?oauth_token=leak#frag",
                },
                {
                    "name": "my-snap",
                    "self_link": format!("{base}/~jdoe/two\x1b[31m/+snap/my-snap"),
                },
            ]
        });
        let mock_dirty = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/+snaps")
                    .query_param("ws.op", "findByOwner")
                    .query_param("owner", format!("{base}/~jdoe"));
                then.status(200).body(body_dirty.to_string());
            })
            .await;
        let err = resolve_snap_url(&client, &snap, LpError::NotFound("orig".into()))
            .await
            .unwrap_err();
        let LpError::Usage(msg) = err else {
            panic!("expected usage error, got {err:?}");
        };
        assert!(!msg.contains("secretpw"), "{msg}");
        assert!(!msg.contains("leak"), "{msg}");
        assert!(!msg.contains('\x1b'), "{msg}");
        assert!(!msg.contains('?'), "{msg}");
        assert!(!msg.contains("frag"), "{msg}");
        mock_dirty.assert_async().await;
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn request_snap_builds_resolves_project_and_blocks_cross_origin_redirect() {
        let server = MockServer::start_async().await;
        let base = server.base_url();
        let client = LaunchpadClient::anonymous().with_base_url(base.clone());
        let snap = SnapRef {
            owner: "jdoe",
            project: None,
            name: "my-snap",
        };
        let archive = format!("{base}/ubuntu/+archive/primary");

        let owner_404 = server
            .mock_async(|when, then| {
                when.method(POST).path("/~jdoe/+snap/my-snap");
                then.status(404)
                    .body("Object: <Person jdoe>, name: 'my-snap'");
            })
            .await;
        let find_ok = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/+snaps")
                    .query_param("ws.op", "findByOwner")
                    .query_param("owner", format!("{base}/~jdoe"));
                then.status(200).body(
                    serde_json::json!({
                        "total_size": 1,
                        "start": 0,
                        "entries": [{
                            "name": "my-snap",
                            "self_link": format!("{base}/~jdoe/my-proj/+snap/my-snap"),
                        }]
                    })
                    .to_string(),
                );
            })
            .await;
        let scoped_post = server
            .mock_async(|when, then| {
                when.method(POST).path("/~jdoe/my-proj/+snap/my-snap");
                then.status(201).header(
                    "Location",
                    format!("{base}/~jdoe/my-proj/+snap/my-snap/+build-request/7"),
                );
            })
            .await;
        let read_back = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/~jdoe/my-proj/+snap/my-snap/+build-request/7");
                then.status(200).body(r#"{"status":"Pending"}"#);
            })
            .await;

        let raw = request_snap_builds_raw(&client, &snap, &archive, "Release")
            .await
            .unwrap();
        assert_eq!(raw.value.status.as_deref(), Some("Pending"));
        owner_404.assert_async().await;
        find_ok.assert_async().await;
        scoped_post.assert_async().await;
        read_back.assert_async().await;
        owner_404.delete_async().await;
        find_ok.delete_async().await;

        // A cross-origin self_link must never receive a POST (verified against
        // a real second local server, not just an unresolvable hostname).
        let foreign = MockServer::start_async().await;
        let foreign_hit = crate::test_support::mock_never_foreign(&foreign).await;
        let owner_404_2 = server
            .mock_async(|when, then| {
                when.method(POST).path("/~jdoe/+snap/my-snap");
                then.status(404)
                    .body("Object: <Person jdoe>, name: 'my-snap'");
            })
            .await;
        let find_evil = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/+snaps")
                    .query_param("ws.op", "findByOwner")
                    .query_param("owner", format!("{base}/~jdoe"));
                then.status(200).body(
                    serde_json::json!({
                        "total_size": 1,
                        "start": 0,
                        "entries": [{
                            "name": "my-snap",
                            "self_link": format!(
                                "{}/~jdoe/my-proj/+snap/my-snap",
                                foreign.base_url()
                            ),
                        }]
                    })
                    .to_string(),
                );
            })
            .await;
        let err = request_snap_builds_raw(&client, &snap, &archive, "Release")
            .await
            .unwrap_err();
        assert!(matches!(err, LpError::Other(_)), "{err:?}");
        owner_404_2.assert_async().await;
        find_evil.assert_async().await;
        foreign_hit.assert_calls_async(0).await;
    }
}
