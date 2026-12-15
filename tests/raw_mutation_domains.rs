//! Raw JSON fidelity for Git, queue, webhook, snap, and access-token APIs.
//!
//! These tests check that `*_raw` functions return Launchpad's JSON
//! unmodified (including fields lpcli does not model and `null`s), that
//! collections keep Launchpad's shape, and that a failed read-back after a
//! successful mutation is reported as `LpError::Partial`.

mod support;

use httpmock::{
    Method::{GET, POST},
    MockServer,
};
use lpcli::{
    access_tokens,
    client::LaunchpadClient,
    error::{ErrorKind, LpError},
    git, queue, snaps, webhooks,
};
use serde_json::{Value, json};
use support::{Fixture, mock_created, mock_get_json, mock_never, unmodelled_fields};

fn client(server: &MockServer) -> LaunchpadClient {
    LaunchpadClient::new(None).with_base_url(server.base_url())
}

fn assert_partial(err: LpError, location: &str) {
    assert_eq!(err.kind(), ErrorKind::Partial, "{err:?}");
    match err {
        LpError::Partial(msg) => assert!(msg.contains(location), "{msg}"),
        other => panic!("expected Partial, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Git
// ---------------------------------------------------------------------------

#[tokio::test]
async fn git_repository_raw_preserves_launchpad_entry() {
    let server = MockServer::start_async().await;
    let fixture = Fixture::load_or_record(
        "raw_mutation_domains/git_repo_launchpad",
        "/~launchpad/launchpad/+git/launchpad",
    )
    .await;
    let body = fixture.json();
    let mock = fixture
        .serve(&server, "/~launchpad/launchpad/+git/launchpad", |when| when)
        .await;

    let repo = git::get_git_repository_raw(&client(&server), "~launchpad/launchpad/+git/launchpad")
        .await
        .unwrap();

    assert_eq!(repo.raw, body);
    assert_eq!(repo.value.name.as_deref(), Some("launchpad"));
    // Keep the fixture meaningful across re-recordings: it must contain
    // nulls and members the typed `GitRepository` does not model.
    assert!(body.as_object().unwrap().values().any(Value::is_null));
    assert!(!unmodelled_fields(&repo.raw, &repo.value).is_empty());
    mock.assert_async().await;
}

#[tokio::test]
async fn git_refs_raw_merges_pages_and_keeps_collection_metadata() {
    let server = MockServer::start_async().await;
    let next = format!(
        "{}/~jdoe/proj/+git/repo/refs?ws.start=1&ws.size=1",
        server.base_url()
    );
    let first_ref = json!({"path": "refs/heads/main", "commit_sha1": "aaa", "extra": null});
    let second_ref = json!({"path": "refs/tags/v1", "commit_sha1": "bbb", "extra": true});

    let page1 = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/~jdoe/proj/+git/repo/refs")
                .query_param_count(".*", ".*", 0);
            then.status(200)
                .header("content-type", "application/json")
                .body(
                json!({
                    "total_size": 2,
                    "start": 0,
                    "next_collection_link": next,
                    "entries": [first_ref],
                    "resource_type_link": "https://api.launchpad.net/devel/#git_ref-page-resource"
                })
                .to_string(),
            );
        })
        .await;
    let page2 = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/~jdoe/proj/+git/repo/refs")
                .query_param("ws.start", "1");
            then.status(200)
                .header("content-type", "application/json")
                .body(
                    json!({
                        "start": 1,
                        "prev_collection_link": "ignored",
                        "entries": [second_ref]
                    })
                    .to_string(),
                );
        })
        .await;

    let refs = git::list_git_refs_raw(&client(&server), "/~jdoe/proj/+git/repo")
        .await
        .unwrap();

    assert_eq!(
        refs.raw,
        json!({"total_size": 2, "start": 0, "entries": [first_ref, second_ref]})
    );
    assert_eq!(refs.value.len(), 2);
    page1.assert_async().await;
    page2.assert_async().await;
}

#[tokio::test]
async fn merge_proposals_raw_passes_total_size_link_through() {
    let server = MockServer::start_async().await;
    let size_link = format!(
        "{}/~jdoe/proj/+git/repo?ws.op=getMergeProposals&ws.show=total_size",
        server.base_url()
    );
    let entry = json!({"queue_status": "Needs review", "self_link": "x/+merge/7", "votes": []});
    let mock = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/~jdoe/proj/+git/repo")
                .query_param("ws.op", "getMergeProposals")
                .query_param("status", "Needs review");
            then.status(200)
                .header("content-type", "application/json")
                .body(
                    json!({"total_size_link": size_link, "start": 0, "entries": [entry]})
                        .to_string(),
                );
        })
        .await;

    let mps = git::list_merge_proposals_raw(
        &client(&server),
        "~jdoe/proj/+git/repo",
        Some("Needs review"),
    )
    .await
    .unwrap();

    assert_eq!(
        mps.raw,
        json!({"total_size_link": size_link, "start": 0, "entries": [entry]})
    );
    assert!(mps.raw.get("total_size").is_none());
    mock.assert_async().await;
}

#[tokio::test]
async fn inline_comments_raw_returns_launchpad_array() {
    let server = MockServer::start_async().await;
    let diff_link = format!(
        "{}/~jdoe/proj/+git/repo/+merge/7/+preview-diff/99",
        server.base_url()
    );
    let mp = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/~jdoe/proj/+git/repo/+merge/7")
                .query_param_count(".*", ".*", 0);
            then.status(200)
                .header("content-type", "application/json")
                .body(json!({"preview_diff_link": diff_link}).to_string());
        })
        .await;
    let comments_body = json!([
        {
            "line_number": "12",
            "person": {"display_name": "J Doe", "name": "jdoe"},
            "text": "Nit: typo",
            "date": "2024-05-06T07:08:09+00:00",
            "unmodelled": null
        }
    ]);
    let comments = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/~jdoe/proj/+git/repo/+merge/7")
                .query_param("ws.op", "getInlineComments")
                .query_param("previewdiff_id", "99");
            then.status(200)
                .header("content-type", "application/json")
                .body(comments_body.to_string());
        })
        .await;
    let diff = mock_get_json(
        &server,
        "/~jdoe/proj/+git/repo/+merge/7/+preview-diff/99",
        &json!({"id": 99, "diff_text_link": null}),
    )
    .await;

    let (raw, map) =
        git::get_inline_comments_raw(&client(&server), "~jdoe/proj/+git/repo", 7, None)
            .await
            .unwrap();

    assert_eq!(raw.raw, comments_body);
    assert!(raw.raw.is_array());
    assert_eq!(raw.value.len(), 1);
    assert!(map.is_empty());
    mp.assert_async().await;
    comments.assert_async().await;
    diff.assert_async().await;
}

#[tokio::test]
async fn inline_comments_raw_without_preview_diff_is_empty_array() {
    let server = MockServer::start_async().await;
    let mp = mock_get_json(
        &server,
        "/~jdoe/proj/+git/repo/+merge/7",
        &json!({"preview_diff_link": null}),
    )
    .await;

    let (raw, map) =
        git::get_inline_comments_raw(&client(&server), "~jdoe/proj/+git/repo", 7, None)
            .await
            .unwrap();

    assert_eq!(raw.raw, json!([]));
    assert!(map.is_empty());
    mp.assert_async().await;
}

#[tokio::test]
async fn preview_diffs_raw_follows_collection_link() {
    let server = MockServer::start_async().await;
    let coll_link = format!(
        "{}/~jdoe/proj/+git/repo/+merge/7/preview_diffs",
        server.base_url()
    );
    let mp = mock_get_json(
        &server,
        "/~jdoe/proj/+git/repo/+merge/7",
        &json!({"preview_diffs_collection_link": coll_link}),
    )
    .await;
    let entry = json!({"id": 1, "title": "diff", "conflicts": null});
    let diffs = mock_get_json(
        &server,
        "/~jdoe/proj/+git/repo/+merge/7/preview_diffs",
        &json!({"total_size": 1, "start": 0, "entries": [entry]}),
    )
    .await;

    let raw = git::get_preview_diffs_raw(&client(&server), "~jdoe/proj/+git/repo", 7)
        .await
        .unwrap();

    assert_eq!(
        raw.raw,
        json!({"total_size": 1, "start": 0, "entries": [entry]})
    );
    mp.assert_async().await;
    diffs.assert_async().await;
}

// ---------------------------------------------------------------------------
// Upload queue
// ---------------------------------------------------------------------------

#[tokio::test]
async fn queue_search_page_raw_honours_limit_and_keeps_continuation() {
    let server = MockServer::start_async().await;
    let next = format!(
        "{}/ubuntu/resolute?ws.op=getPackageUploads&ws.size=1&ws.start=1",
        server.base_url()
    );
    let size_link = format!(
        "{}/ubuntu/resolute?ws.op=getPackageUploads&ws.show=total_size",
        server.base_url()
    );
    let entry = json!({
        "id": 42,
        "self_link": "https://api.launchpad.net/devel/ubuntu/resolute/+upload/42",
        "package_name": "mutter",
        "status": "New",
        "date_created": "2026-01-01T00:00:00.000001+00:00",
        "customfile_urls": [],
        "copy_source_archive_link": null
    });
    let page = json!({
        "total_size_link": size_link,
        "start": 0,
        "next_collection_link": next,
        "entries": [entry]
    });
    let first = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/ubuntu/resolute")
                .query_param("ws.op", "getPackageUploads")
                .query_param("status", "New")
                .query_param("ws.size", "1");
            then.status(200)
                .header("content-type", "application/json")
                .body(page.to_string());
        })
        .await;
    let second = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/ubuntu/resolute")
                .query_param("ws.start", "1");
            then.status(500)
                .header("content-type", "text/plain")
                .body("unexpected second page request");
        })
        .await;

    let params = queue::QueueSearchParams {
        status: Some("New"),
        limit: Some(1),
        ..Default::default()
    };
    let raw = queue::get_package_uploads_page_raw(&client(&server), "ubuntu", "resolute", &params)
        .await
        .unwrap();

    assert_eq!(raw.raw, page);
    assert_eq!(raw.value.entries.len(), 1);
    assert_eq!(
        raw.value.next_collection_link.as_deref(),
        Some(next.as_str())
    );
    first.assert_calls_async(1).await;
    second.assert_calls_async(0).await;
}

#[tokio::test]
async fn queue_binary_properties_raw_preserves_unmodelled_fields() {
    let server = MockServer::start_async().await;
    let upload = format!("{}/ubuntu/resolute/+upload/42", server.base_url());
    let body = json!([
        {"name": "libfoo1", "version": "1.0", "architecture": "amd64", "is_new": true, "dbgsym": null}
    ]);
    let mock = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/ubuntu/resolute/+upload/42")
                .query_param("ws.op", "getBinaryProperties");
            then.status(200)
                .header("content-type", "application/json")
                .body(body.to_string());
        })
        .await;

    let raw = queue::get_binary_properties_raw(&client(&server), &upload)
        .await
        .unwrap();

    assert_eq!(raw.raw, body);
    mock.assert_async().await;
}

#[tokio::test]
async fn queue_accept_raw_reads_back_upload() {
    let server = MockServer::start_async().await;
    let upload = format!("{}/ubuntu/resolute/+upload/42", server.base_url());
    let accept = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/ubuntu/resolute/+upload/42")
                .form_urlencoded_tuple("ws.op", "acceptFromQueue");
            then.status(200)
                .header("content-type", "application/json")
                .body("null");
        })
        .await;
    let body = json!({
        "id": 42,
        "self_link": upload,
        "status": "Accepted",
        "http_etag": "\"etag\"",
        "pocket": "Proposed"
    });
    let read = mock_get_json(&server, "/ubuntu/resolute/+upload/42", &body).await;

    let raw = queue::accept_from_queue_raw(&client(&server), &upload)
        .await
        .unwrap();

    assert_eq!(raw.raw, body);
    assert_eq!(raw.value.status.as_deref(), Some("Accepted"));
    accept.assert_async().await;
    read.assert_async().await;
}

#[tokio::test]
async fn queue_reject_raw_read_back_failure_is_partial() {
    let server = MockServer::start_async().await;
    let upload = format!("{}/ubuntu/resolute/+upload/42", server.base_url());
    let reject = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/ubuntu/resolute/+upload/42")
                .form_urlencoded_tuple("ws.op", "rejectFromQueue")
                .form_urlencoded_tuple("comment", "bad upload");
            then.status(200).body("null");
        })
        .await;
    let read = server
        .mock_async(|when, then| {
            when.method(GET).path("/ubuntu/resolute/+upload/42");
            then.status(404).body("gone");
        })
        .await;

    let err = queue::reject_from_queue_raw(&client(&server), &upload, Some("bad upload"))
        .await
        .unwrap_err();

    assert_partial(err, &upload);
    reject.assert_async().await;
    read.assert_async().await;
}

#[tokio::test]
async fn queue_accept_raw_post_failure_is_not_partial() {
    let server = MockServer::start_async().await;
    let upload = format!("{}/ubuntu/resolute/+upload/42", server.base_url());
    let accept = server
        .mock_async(|when, then| {
            when.method(POST).path("/ubuntu/resolute/+upload/42");
            then.status(403).body("forbidden");
        })
        .await;
    let read = mock_never(&server, GET, "/ubuntu/resolute/+upload/42").await;

    let err = queue::accept_from_queue_raw(&client(&server), &upload)
        .await
        .unwrap_err();

    assert_eq!(err.kind(), ErrorKind::PermissionDenied, "{err:?}");
    accept.assert_async().await;
    read.assert_calls_async(0).await;
}

#[tokio::test]
async fn queue_upload_logs_raw_keeps_collection_shape() {
    let server = MockServer::start_async().await;
    let logs = format!("{}/ubuntu/resolute/+upload/42/logs", server.base_url());
    let entry = json!({"old_status": "New", "new_status": "Rejected", "comment": null});
    let mock = mock_get_json(
        &server,
        "/ubuntu/resolute/+upload/42/logs",
        &json!({"total_size": 1, "start": 0, "entries": [entry]}),
    )
    .await;

    let raw = queue::get_upload_logs_raw(&client(&server), &logs)
        .await
        .unwrap();

    assert_eq!(
        raw.raw,
        json!({"total_size": 1, "start": 0, "entries": [entry]})
    );
    mock.assert_async().await;
}

// ---------------------------------------------------------------------------
// Webhooks
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_webhook_raw_returns_created_entry() {
    let server = MockServer::start_async().await;
    let location = format!("{}/launchpad/+webhook/5", server.base_url());
    let create = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/launchpad")
                .form_urlencoded_tuple("ws.op", "newWebhook")
                .form_urlencoded_tuple("delivery_url", "https://example.com/hook")
                .form_urlencoded_tuple("event_types", "git:push:0.1");
            then.status(201).header("location", &location);
        })
        .await;
    let body = json!({
        "delivery_url": "https://example.com/hook",
        "active": true,
        "event_types": ["git:push:0.1"],
        "self_link": location,
        "web_link": null,
        "resource_type_link": "https://api.launchpad.net/devel/#webhook",
        "deliveries_collection_link": format!("{location}/deliveries")
    });
    let read = mock_get_json(&server, "/launchpad/+webhook/5", &body).await;

    let raw = webhooks::create_webhook_raw(
        &client(&server),
        "/launchpad",
        "https://example.com/hook",
        &["git:push:0.1"],
        true,
        None,
    )
    .await
    .unwrap();

    assert_eq!(raw.raw, body);
    create.assert_async().await;
    read.assert_async().await;
}

#[tokio::test]
async fn create_webhook_raw_read_back_failure_is_partial() {
    let server = MockServer::start_async().await;
    let location = format!("{}/launchpad/+webhook/5", server.base_url());
    let create = mock_created(&server, "/launchpad", &location).await;
    let read = server
        .mock_async(|when, then| {
            when.method(GET).path("/launchpad/+webhook/5");
            then.status(404);
        })
        .await;

    let err = webhooks::create_webhook_raw(
        &client(&server),
        "launchpad",
        "https://example.com/hook",
        &["git:push:0.1"],
        true,
        Some("s3cret"),
    )
    .await
    .unwrap_err();

    let message = err.to_string();
    assert!(!message.contains("s3cret"), "{message}");
    assert_partial(err, &location);
    create.assert_async().await;
    read.assert_async().await;
}

#[tokio::test]
async fn ping_webhook_raw_read_back_failure_is_partial() {
    let server = MockServer::start_async().await;
    let hook = format!("{}/launchpad/+webhook/5", server.base_url());
    let location = format!("{hook}/+delivery/9");
    let ping = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/launchpad/+webhook/5")
                .form_urlencoded_tuple("ws.op", "ping");
            then.status(201).header("location", &location);
        })
        .await;
    let read = server
        .mock_async(|when, then| {
            when.method(GET).path("/launchpad/+webhook/5/+delivery/9");
            then.status(500);
        })
        .await;

    let err = webhooks::ping_webhook_raw(&client(&server), &hook)
        .await
        .unwrap_err();

    assert_partial(err, &location);
    ping.assert_async().await;
    read.assert_async().await;
}

#[tokio::test]
async fn webhook_lists_raw_keep_collection_shape() {
    let server = MockServer::start_async().await;
    let hook_entry = json!({"delivery_url": "https://example.com/hook", "secret": null});
    let delivery_entry =
        json!({"successful": true, "response_status_code": 200, "error_message": null});
    let hooks = mock_get_json(
        &server,
        "/launchpad/webhooks",
        &json!({"total_size": 1, "start": 0, "entries": [hook_entry]}),
    )
    .await;
    let deliveries = mock_get_json(
        &server,
        "/launchpad/+webhook/5/deliveries",
        &json!({"total_size": 1, "start": 0, "entries": [delivery_entry]}),
    )
    .await;
    let c = client(&server);

    let raw_hooks = webhooks::list_target_webhooks_raw(&c, "launchpad")
        .await
        .unwrap();
    let raw_deliveries =
        webhooks::list_deliveries_raw(&c, &format!("{}/launchpad/+webhook/5", server.base_url()))
            .await
            .unwrap();

    assert_eq!(
        raw_hooks.raw,
        json!({"total_size": 1, "start": 0, "entries": [hook_entry]})
    );
    assert_eq!(
        raw_deliveries.raw,
        json!({"total_size": 1, "start": 0, "entries": [delivery_entry]})
    );
    hooks.assert_async().await;
    deliveries.assert_async().await;
}

// ---------------------------------------------------------------------------
// Snaps
// ---------------------------------------------------------------------------

#[tokio::test]
async fn snap_raw_preserves_launchpad_entry() {
    let server = MockServer::start_async().await;
    let body = json!({
        "name": "my-snap",
        "store_name": null,
        "auto_build": false,
        "processors_collection_link": "https://api.launchpad.net/devel/~jdoe/+snap/my-snap/processors",
        "http_etag": "\"etag\""
    });
    let mock = mock_get_json(&server, "/~jdoe/+snap/my-snap", &body).await;

    let raw = snaps::get_snap_raw(
        &client(&server),
        &snaps::SnapRef {
            owner: "jdoe",
            project: None,
            name: "my-snap",
        },
    )
    .await
    .unwrap();

    assert_eq!(raw.raw, body);
    mock.assert_async().await;
}

#[tokio::test]
async fn request_snap_builds_raw_returns_created_entry() {
    let server = MockServer::start_async().await;
    let location = format!("{}/~jdoe/+snap/my-snap/+build-request/1", server.base_url());
    let post = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/~jdoe/+snap/my-snap")
                .form_urlencoded_tuple("ws.op", "requestBuilds");
            then.status(201).header("location", &location);
        })
        .await;
    let body = json!({
        "status": "Pending",
        "error_message": null,
        "builds_collection_link": format!("{location}/builds"),
        "self_link": location
    });
    let read = mock_get_json(&server, "/~jdoe/+snap/my-snap/+build-request/1", &body).await;

    let raw = snaps::request_snap_builds_raw(
        &client(&server),
        &snaps::SnapRef {
            owner: "jdoe",
            project: None,
            name: "my-snap",
        },
        "https://api.launchpad.net/devel/ubuntu/+archive/primary",
        "Updates",
    )
    .await
    .unwrap();

    assert_eq!(raw.raw, body);
    post.assert_async().await;
    read.assert_async().await;
}

#[tokio::test]
async fn request_snap_builds_raw_read_back_failure_is_partial() {
    let server = MockServer::start_async().await;
    let location = format!("{}/~jdoe/+snap/my-snap/+build-request/1", server.base_url());
    let post = mock_created(&server, "/~jdoe/+snap/my-snap", &location).await;
    let read = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/~jdoe/+snap/my-snap/+build-request/1");
            then.status(404);
        })
        .await;

    let err = snaps::request_snap_builds_raw(
        &client(&server),
        &snaps::SnapRef {
            owner: "jdoe",
            project: None,
            name: "my-snap",
        },
        "https://api.launchpad.net/devel/ubuntu/+archive/primary",
        "Updates",
    )
    .await
    .unwrap_err();

    assert_partial(err, &location);
    post.assert_async().await;
    read.assert_async().await;
}

#[tokio::test]
async fn snap_collections_raw_keep_collection_shape() {
    let server = MockServer::start_async().await;
    let snap_entry = json!({"name": "my-snap", "store_channels": ["stable"]});
    let build_entry =
        json!({"title": "build", "buildstate": "Needs building", "arch_tag": "amd64"});
    let by_store = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/+snaps")
                .query_param("ws.op", "findByStoreName")
                .query_param("store_name", "my-snap");
            then.status(200)
                .header("content-type", "application/json")
                .body(json!({"total_size": 1, "start": 0, "entries": [snap_entry]}).to_string());
        })
        .await;
    let by_owner = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/+snaps")
                .query_param("ws.op", "findByOwner");
            then.status(200)
                .header("content-type", "application/json")
                .body(json!({"total_size": 1, "start": 0, "entries": [snap_entry]}).to_string());
        })
        .await;
    let pending = mock_get_json(
        &server,
        "/~jdoe/+snap/my-snap/pending_builds",
        &json!({"total_size": 1, "start": 0, "entries": [build_entry]}),
    )
    .await;
    let c = client(&server);

    let expected_snaps = json!({"total_size": 1, "start": 0, "entries": [snap_entry]});
    assert_eq!(
        snaps::find_snaps_by_store_name_raw(&c, "my-snap")
            .await
            .unwrap()
            .raw,
        expected_snaps
    );
    assert_eq!(
        snaps::find_snaps_by_owner_raw(&c, "jdoe")
            .await
            .unwrap()
            .raw,
        expected_snaps
    );
    assert_eq!(
        snaps::get_snap_pending_builds_raw(
            &c,
            &snaps::SnapRef {
                owner: "jdoe",
                project: None,
                name: "my-snap",
            },
        )
        .await
        .unwrap()
        .raw,
        json!({"total_size": 1, "start": 0, "entries": [build_entry]})
    );
    by_store.assert_async().await;
    by_owner.assert_async().await;
    pending.assert_async().await;
}

// ---------------------------------------------------------------------------
// Access tokens
// ---------------------------------------------------------------------------

#[tokio::test]
async fn access_token_lists_raw_keep_collection_shape() {
    let server = MockServer::start_async().await;
    let entry = json!({
        "description": "push",
        "scopes": ["repository:push"],
        "owner_link": "https://api.launchpad.net/devel/~jdoe",
        "date_expires": null
    });
    let page = json!({"total_size": 1, "start": 0, "entries": [entry]});
    let project = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/launchpad")
                .query_param("ws.op", "getAccessTokens");
            then.status(200)
                .header("content-type", "application/json")
                .body(page.to_string());
        })
        .await;
    let repo = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/~jdoe/proj/+git/repo")
                .query_param("ws.op", "getAccessTokens");
            then.status(200)
                .header("content-type", "application/json")
                .body(page.to_string());
        })
        .await;
    let c = client(&server);

    let project_raw = access_tokens::list_project_access_tokens_raw(&c, "launchpad")
        .await
        .unwrap();
    let repo_raw = access_tokens::list_git_access_tokens_raw(&c, "/~jdoe/proj/+git/repo")
        .await
        .unwrap();

    assert_eq!(project_raw.raw, page);
    assert_eq!(repo_raw.raw, page);
    assert_eq!(project_raw.value.len(), 1);
    project.assert_async().await;
    repo.assert_async().await;
}

#[tokio::test]
async fn issue_access_token_still_returns_plain_secret() {
    let server = MockServer::start_async().await;
    let mock = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/launchpad")
                .form_urlencoded_tuple("ws.op", "issueAccessToken")
                .form_urlencoded_tuple("scopes", "repository:push");
            then.status(200)
                .header("content-type", "application/json")
                .body(Value::String("tok-secret".into()).to_string());
        })
        .await;

    let secret = access_tokens::issue_project_access_token(
        &client(&server),
        "launchpad",
        "push",
        &["repository:push"],
    )
    .await
    .unwrap();

    assert_eq!(secret, "tok-secret");
    mock.assert_async().await;
}
