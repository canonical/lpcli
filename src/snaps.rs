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
//! | [`request_snap_builds`] | Request builds for a snap recipe |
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
    let candidates: Vec<Snap> = find_snaps_by_owner(client, snap.owner)
        .await?
        .into_iter()
        .filter(|candidate| candidate.name.as_deref() == Some(snap.name))
        .collect();
    if let [only] = candidates.as_slice() {
        return only.self_link.clone().ok_or(not_found);
    }
    if candidates.len() > 1 {
        let mut candidates: Vec<String> = candidates
            .into_iter()
            .filter_map(|candidate| candidate.web_link.or(candidate.self_link))
            .collect();
        candidates.sort();
        return Err(LpError::Usage(format!(
            "{} snap recipes owned by '{}' are named '{}': {}. \
             Pass --project to choose one.",
            candidates.len(),
            snap.owner,
            snap.name,
            candidates.join(", ")
        )));
    }
    Err(not_found)
}

// ---------------------------------------------------------------------------
// API functions
// ---------------------------------------------------------------------------

/// Fetch a snap recipe by owner and name.
///
/// `owner` is the Launchpad name without `~`; `name` is the recipe name.
pub async fn get_snap(client: &LaunchpadClient, snap: &SnapRef<'_>) -> Result<Snap> {
    let url = client.url(&snap.path());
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
    let url = client.url(&snap.path());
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
    let url = client.url(&format!("{}/pending_builds", snap.path()));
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
    let url = client.url(&format!("{}/pending_builds", snap.path()));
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
    let url = client.url(&completed_builds_path(snap, limit));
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
    let url = client.url(&completed_builds_path(snap, limit));
    match Collection::fetch_page_raw(client, &url).await {
        Err(err @ LpError::NotFound(_)) => {
            let url = resolve_snap_url(client, snap, err).await?;
            Collection::fetch_page_raw(client, &format!("{url}/completed_builds?ws.size={limit}"))
                .await
        }
        result => result,
    }
}

fn completed_builds_path(snap: &SnapRef<'_>, limit: u32) -> String {
    format!("{}/completed_builds?ws.size={limit}", snap.path())
}

/// Request builds for a snap recipe.
///
/// `archive_url` should be the full Launchpad API URL of the archive, e.g.
/// `"https://api.launchpad.net/devel/ubuntu/+archive/primary"`.
///
/// `pocket` is one of: `"Release"`, `"Security"`, `"Updates"`,
/// `"Proposed"`, `"Backports"`.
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

async fn request_snap_builds_location(
    client: &LaunchpadClient,
    snap: &SnapRef<'_>,
    archive_url: &str,
    pocket: &str,
) -> Result<String> {
    let mut params = HashMap::new();
    params.insert("ws.op", "requestBuilds");
    params.insert("archive", archive_url);
    params.insert("pocket", pocket);
    let path = snap.path();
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
}
