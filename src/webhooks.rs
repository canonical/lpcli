//! Launchpad webhook management.
//!
//! # Supported operations
//!
//! | Function | Description |
//! |----------|-------------|
//! | `create_webhook` | Create a new webhook on a target *(requires `authentication`)* |
//! | [`list_target_webhooks`] | List webhooks for a project, distribution, or Git repo |
//! | `delete_webhook` | Delete a webhook by URL *(requires `authentication`)* |
//! | `ping_webhook` | Send a test ping delivery *(requires `authentication`)* |
//! | [`list_deliveries`] | List recent deliveries for a webhook |
//!
//! Reads and entry-creating mutations also have `*_raw` counterparts that
//! keep the exact JSON Launchpad returned (see [`Raw`]).

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::client::{Collection, LaunchpadClient, Raw};
use crate::error::Result;

// ---------------------------------------------------------------------------
// Domain types
// ---------------------------------------------------------------------------

/// A Launchpad webhook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Webhook {
    /// URL that receives event payloads.
    pub delivery_url: Option<String>,
    /// Whether the webhook is active.
    pub active: Option<bool>,
    /// The event type slugs subscribed to (e.g. `["git:push:0.1"]`).
    pub event_types: Option<Vec<String>>,
    /// API link to the target object.
    pub target_link: Option<String>,
    /// API link to the person who created the webhook.
    pub registrant_link: Option<String>,
    /// Date created.
    pub date_created: Option<Timestamp>,
    /// Date last modified.
    pub date_last_modified: Option<Timestamp>,
    /// API self-link.
    pub self_link: Option<String>,
    /// Launchpad web link.
    pub web_link: Option<String>,
}

/// A single delivery attempt for a webhook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookDelivery {
    /// Whether this delivery has been successfully acknowledged.
    pub successful: Option<bool>,
    /// HTTP response status code returned by the delivery target.
    pub response_status_code: Option<u64>,
    /// Whether the delivery is still pending.
    pub pending: Option<bool>,
    /// When the delivery was dispatched.
    pub date_sent: Option<Timestamp>,
    /// API link to the parent webhook.
    pub webhook_link: Option<String>,
    /// API self-link.
    pub self_link: Option<String>,
    /// Launchpad web link.
    pub web_link: Option<String>,
}

// ---------------------------------------------------------------------------
// API functions
// ---------------------------------------------------------------------------

/// Create a new webhook on a Launchpad target.
///
/// `target_path` is the API path for the target, e.g.:
/// - `"/launchpad"` for a project
/// - `"/ubuntu"` for a distribution
/// - `"/~person/project/+git/name"` for a Git repository
///
/// `event_types` is a slice of event type slugs such as
/// `["git:push:0.1", "merge-proposal:0.1"]`.
#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
pub async fn create_webhook(
    client: &LaunchpadClient,
    target_path: &str,
    delivery_url: &str,
    event_types: &[&str],
    active: bool,
    secret: Option<&str>,
) -> Result<Webhook> {
    let location = create_webhook_location(
        client,
        target_path,
        delivery_url,
        event_types,
        active,
        secret,
    )
    .await?;
    client.get_url(&location).await
}

/// Like [`create_webhook()`], but return the created webhook's exact
/// Launchpad JSON.
///
/// # Errors
///
/// If Launchpad creates the webhook but reading it back from the reported
/// location fails, returns [`LpError::Partial`](crate::error::LpError::Partial).
#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
pub async fn create_webhook_raw(
    client: &LaunchpadClient,
    target_path: &str,
    delivery_url: &str,
    event_types: &[&str],
    active: bool,
    secret: Option<&str>,
) -> Result<Raw<Webhook>> {
    let location = create_webhook_location(
        client,
        target_path,
        delivery_url,
        event_types,
        active,
        secret,
    )
    .await?;
    client
        .get_created_raw(&location, "Creating the webhook")
        .await
}

#[cfg(feature = "authentication")]
async fn create_webhook_location(
    client: &LaunchpadClient,
    target_path: &str,
    delivery_url: &str,
    event_types: &[&str],
    active: bool,
    secret: Option<&str>,
) -> Result<String> {
    let mut pairs: Vec<(&str, &str)> = vec![
        ("ws.op", "newWebhook"),
        ("delivery_url", delivery_url),
        ("active", if active { "true" } else { "false" }),
    ];
    for et in event_types {
        pairs.push(("event_types", et));
    }
    if let Some(s) = secret {
        pairs.push(("secret", s));
    }
    let clean = target_path.trim_start_matches('/');
    client
        .post_pairs_created_location(&format!("/{clean}"), &pairs)
        .await
}

/// List webhooks registered on a Launchpad target.
///
/// `target_path` is the API path for the target (e.g. `"/launchpad"`,
/// `"/ubuntu"`, or `"/~person/project/+git/name"`).
pub async fn list_target_webhooks(
    client: &LaunchpadClient,
    target_path: &str,
) -> Result<Vec<Webhook>> {
    Collection::fetch_all(client, &target_webhooks_url(client, target_path)).await
}

/// Like [`list_target_webhooks()`], but return Launchpad's collection shape
/// with every page's entries unmodified.
pub async fn list_target_webhooks_raw(
    client: &LaunchpadClient,
    target_path: &str,
) -> Result<Raw<Vec<Webhook>>> {
    Collection::fetch_all_raw(client, &target_webhooks_url(client, target_path)).await
}

fn target_webhooks_url(client: &LaunchpadClient, target_path: &str) -> String {
    let clean = target_path.trim_start_matches('/');
    client.url(&format!("/{clean}/webhooks"))
}

/// Fetch a webhook by its `self_link`, keeping the exact Launchpad JSON.
pub async fn get_webhook_raw(client: &LaunchpadClient, webhook_url: &str) -> Result<Raw<Webhook>> {
    client.get_url_raw(webhook_url).await
}

/// Delete a webhook.
///
/// `webhook_url` is the `self_link` of the webhook.
#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
pub async fn delete_webhook(client: &LaunchpadClient, webhook_url: &str) -> Result<()> {
    client.delete_url_ok(webhook_url).await
}

/// Send a test ping to a webhook.
///
/// Returns the resulting [`WebhookDelivery`] record.
#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
pub async fn ping_webhook(client: &LaunchpadClient, webhook_url: &str) -> Result<WebhookDelivery> {
    let location = client
        .post_pairs_url_created_location(webhook_url, &[("ws.op", "ping")])
        .await?;
    client.get_url(&location).await
}

/// Like [`ping_webhook()`], but return the created delivery's exact
/// Launchpad JSON.
///
/// # Errors
///
/// If the ping is sent but reading the delivery back from the reported
/// location fails, returns [`LpError::Partial`](crate::error::LpError::Partial).
#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
pub async fn ping_webhook_raw(
    client: &LaunchpadClient,
    webhook_url: &str,
) -> Result<Raw<WebhookDelivery>> {
    let location = client
        .post_pairs_url_created_location(webhook_url, &[("ws.op", "ping")])
        .await?;
    client
        .get_created_raw(&location, "Pinging the webhook")
        .await
}

/// List recent deliveries for a webhook.
pub async fn list_deliveries(
    client: &LaunchpadClient,
    webhook_url: &str,
) -> Result<Vec<WebhookDelivery>> {
    let url = format!("{webhook_url}/deliveries");
    Collection::fetch_all(client, &url).await
}

/// Like [`list_deliveries()`], but return Launchpad's collection shape with
/// every page's entries unmodified.
pub async fn list_deliveries_raw(
    client: &LaunchpadClient,
    webhook_url: &str,
) -> Result<Raw<Vec<WebhookDelivery>>> {
    let url = format!("{webhook_url}/deliveries");
    Collection::fetch_all_raw(client, &url).await
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhook_deserialise_minimal() {
        let json = r#"{
            "delivery_url": "https://example.com/hook",
            "active": true,
            "event_types": ["git:push:0.1"],
            "target_link": null,
            "registrant_link": null,
            "date_created": null,
            "date_last_modified": null,
            "self_link": "https://api.launchpad.net/devel/launchpad/+webhook/1",
            "web_link": null
        }"#;
        let wh: Webhook = serde_json::from_str(json).unwrap();
        assert_eq!(wh.delivery_url.as_deref(), Some("https://example.com/hook"));
        assert_eq!(wh.active, Some(true));
        assert_eq!(
            wh.event_types
                .as_ref()
                .map(|v| v.iter().map(String::as_str).collect::<Vec<_>>()),
            Some(vec!["git:push:0.1"])
        );
    }
}
