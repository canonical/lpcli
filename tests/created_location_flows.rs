mod support;

use httpmock::{
    Method::{GET, POST},
    MockServer,
};
use lpcli::{bugs, client::LaunchpadClient, error::LpError, snaps, webhooks};
use support::mock_created;

#[tokio::test]
async fn create_bug_follows_location_and_returns_created_bug() {
    let server = MockServer::start_async().await;

    let bug_location = format!("{}/bugs/123", server.base_url());

    let create_bug_mock = mock_created(&server, "/bugs", &bug_location).await;

    let fetch_bug_mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/bugs/123");
            then.status(200)
                .header("content-type", "application/json")
                .body(
                    r#"{
                "id": 123,
                "title": "Kernel panic on boot",
                "description": "Booting on amd64 crashes during init.",
                "tags": ["regression", "jammy"],
                "date_created": null,
                "date_last_updated": null,
                "self_link": "https://api.launchpad.net/devel/bugs/123",
                "web_link": "https://bugs.launchpad.net/bugs/123",
                "owner_link": null,
                "users_affected_count": 2
            }"#,
                );
        })
        .await;

    let client = LaunchpadClient::new(None).with_base_url(server.base_url());
    let bug = bugs::create_bug(
        &client,
        "launchpad",
        "Kernel panic on boot",
        "Booting on amd64 crashes during init.",
    )
    .await
    .expect("create_bug should follow Location and fetch the created bug");

    assert_eq!(bug.id, 123);
    assert_eq!(bug.title, "Kernel panic on boot");
    assert_eq!(bug.tags, vec!["regression", "jammy"]);

    create_bug_mock.assert_async().await;
    fetch_bug_mock.assert_async().await;
}

#[tokio::test]
async fn request_snap_builds_follows_location_and_returns_build_request() {
    let server = MockServer::start_async().await;

    let request_location = format!("{}/~jdoe/+snap/my-snap/+build-request/1", server.base_url());

    let request_build_mock = mock_created(&server, "/~jdoe/+snap/my-snap", &request_location).await;

    let fetch_request_mock = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/~jdoe/+snap/my-snap/+build-request/1");
            then.status(200)
                .header("content-type", "application/json")
                .body(
                    r#"{
                "status": "Pending",
                "error_message": null,
                "date_requested": null,
                "date_finished": null,
                "self_link": "https://api.launchpad.net/devel/~jdoe/+snap/my-snap/+build-request/1",
                "web_link": null
            }"#,
                );
        })
        .await;

    let client = LaunchpadClient::new(None).with_base_url(server.base_url());
    let req = snaps::request_snap_builds(
        &client,
        &snaps::SnapRef {
            owner: "jdoe",
            project: None,
            name: "my-snap",
        },
        "https://api.launchpad.net/devel/ubuntu/+archive/primary",
        "Release",
    )
    .await
    .expect("request_snap_builds should follow Location and fetch the build request");

    assert_eq!(req.status.as_deref(), Some("Pending"));
    assert!(req.error_message.is_none());

    request_build_mock.assert_async().await;
    fetch_request_mock.assert_async().await;
}

#[tokio::test]
async fn webhook_create_and_ping_follow_location() {
    let server = MockServer::start_async().await;

    let webhook_location = format!("{}/launchpad/+webhook/1", server.base_url());
    let delivery_location = format!("{}/launchpad/+webhook/1/+delivery/1", server.base_url());
    let webhook_body = format!(
        r#"{{
                "delivery_url": "https://example.com/hook",
                "active": true,
                "event_types": ["git:push:0.1"],
                "target_link": "https://api.launchpad.net/devel/launchpad",
                "registrant_link": null,
                "date_created": null,
                "date_last_modified": null,
                "self_link": "{webhook_location}",
                "web_link": null
            }}"#
    );
    let delivery_body = format!(
        r#"{{
                "successful": true,
                "response_status_code": 200,
                "pending": false,
                "date_sent": null,
                "webhook_link": "{webhook_location}",
                "self_link": "{delivery_location}",
                "web_link": null
            }}"#
    );

    let create_webhook_mock = mock_created(&server, "/launchpad", &webhook_location).await;

    let fetch_webhook_mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/launchpad/+webhook/1");
            then.status(200)
                .header("content-type", "application/json")
                .body(webhook_body);
        })
        .await;

    let ping_webhook_mock =
        mock_created(&server, "/launchpad/+webhook/1", &delivery_location).await;

    let fetch_delivery_mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/launchpad/+webhook/1/+delivery/1");
            then.status(200)
                .header("content-type", "application/json")
                .body(delivery_body);
        })
        .await;

    let client = LaunchpadClient::new(None).with_base_url(server.base_url());

    let webhook = webhooks::create_webhook(
        &client,
        "/launchpad",
        "https://example.com/hook",
        &["git:push:0.1"],
        true,
        None,
    )
    .await
    .expect("create_webhook should follow Location and fetch webhook");

    let delivery = webhooks::ping_webhook(
        &client,
        webhook
            .self_link
            .as_deref()
            .expect("mocked webhook should include self_link"),
    )
    .await
    .expect("ping_webhook should follow Location and fetch delivery");

    assert_eq!(delivery.successful, Some(true));
    assert_eq!(delivery.response_status_code, Some(200));

    create_webhook_mock.assert_async().await;
    fetch_webhook_mock.assert_async().await;
    ping_webhook_mock.assert_async().await;
    fetch_delivery_mock.assert_async().await;
}

#[tokio::test]
async fn created_location_requires_location_header() {
    let server = MockServer::start_async().await;

    let post_mock = server
        .mock_async(|when, then| {
            when.method(POST).path("/bugs");
            then.status(201);
        })
        .await;

    let client = LaunchpadClient::new(None).with_base_url(server.base_url());

    let params = std::collections::HashMap::from([
        ("ws.op", "createBug"),
        ("title", "Missing Location header"),
        ("description", "This should fail"),
        ("target", "https://api.launchpad.net/devel/launchpad"),
    ]);

    let err = client
        .post_created_location("/bugs", &params)
        .await
        .expect_err("201 Created without Location must return an error");

    match err {
        LpError::Partial(msg) => {
            assert!(msg.contains("Location"));
        }
        other => panic!("unexpected error variant: {other}"),
    }

    post_mock.assert_async().await;
}

#[tokio::test]
async fn add_bug_attachment_with_url_follows_location() {
    let server = MockServer::start_async().await;

    let attachment_location = format!("{}/bugs/123/comments/1", server.base_url());

    let add_attachment_mock = mock_created(&server, "/bugs/123", &attachment_location).await;

    let client = LaunchpadClient::new(None).with_base_url(server.base_url());
    let params = bugs::AddAttachmentParams {
        comment: "",
        file_path: None,
        url: Some("https://example.com/log.txt"),
        filename: None,
        description: Some("attachment log"),
        is_patch: false,
    };

    let loc = bugs::add_bug_attachment(&client, 123, &params)
        .await
        .expect("add_bug_attachment should return Location");

    assert_eq!(loc, attachment_location);
    add_attachment_mock.assert_async().await;
}

#[tokio::test]
async fn add_bug_attachment_with_file_follows_location() {
    let server = MockServer::start_async().await;

    let attachment_location = format!("{}/bugs/123/comments/1", server.base_url());

    let add_attachment_mock = mock_created(&server, "/bugs/123", &attachment_location).await;

    let temp_path = std::env::temp_dir().join(format!("test_patch_{}.patch", std::process::id()));
    std::fs::write(&temp_path, b"patch content").unwrap();

    let client = LaunchpadClient::new(None).with_base_url(server.base_url());
    let params = bugs::AddAttachmentParams {
        comment: "",
        file_path: Some(&temp_path),
        url: None,
        filename: Some("fix.patch"),
        description: Some("bug fix"),
        is_patch: true,
    };

    let loc = bugs::add_bug_attachment(&client, 123, &params)
        .await
        .expect("add_bug_attachment should return Location");

    let _ = std::fs::remove_file(&temp_path);

    assert_eq!(loc, attachment_location);
    add_attachment_mock.assert_async().await;
}
