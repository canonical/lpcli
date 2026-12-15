//! Phase 1 CLI tests for queue commands.
//!
//! - `queue search` prints Launchpad's single result page unchanged, keeping
//!   `next_collection_link` when `--limit` cut the results short, and is the
//!   only queue command with `tsv` output.
//! - `queue info` and `queue download` print lpcli-defined objects whose
//!   members are unmodified Launchpad responses.
//! - `queue download` returns `LpError::Partial` (exit 7) after printing its
//!   results when only some files fail, and a general error when all fail.
//! - `queue accept` and `queue reject` print the upload read back from
//!   Launchpad, or with `--quiet` only its `self_link`.
//!
//! Snapshots redact mock-server URLs, temporary paths, and timestamps.

use super::mock_support::{LP, assert_calls_at_least, mock_get_json_when, rebase, stable};
#[allow(unused_imports)]
use super::*;
use crate::output::tests::{assert_plain_invariants, assert_tsv_invariants};
#[cfg(feature = "authentication")]
use httpmock::Method::POST;
use httpmock::{Method::GET, Mock, MockServer, When};
use lpcli::error::LpError;
use serde_json::{Value, json};

macro_rules! assert_json_report {
    ($name:expr, $value:expr) => {
        insta::assert_json_snapshot!($name, $value, {
            ".**.date_created" => "[timestamp]",
            ".lpcli.output_directory" => "[output directory]",
            ".lpcli.downloads[].path" => "[output path]",
        })
    };
}

fn render(report: &Report, mode: OutputMode) -> String {
    Output::fixed(mode, false, 100).render(report)
}

fn assert_modes(report: &Report) {
    let json: Value = serde_json::from_str(&render(report, OutputMode::Json))
        .expect("json output must always parse");
    assert_eq!(json, report.json);
    assert_plain_invariants(&render(report, OutputMode::Plain));
    assert!(!render(report, OutputMode::Rich).contains('\u{1b}'));
}

/// A Launchpad `package_upload` entry, including fields lpcli does not model.
fn upload_json(id: u64, name: &str, version: &str, arches: &str, status: &str) -> Value {
    json!({
        "self_link": format!("{LP}/ubuntu/noble/+upload/{id}"),
        "web_link": format!("https://launchpad.net/ubuntu/noble/+upload/{id}"),
        "resource_type_link": format!("{LP}/#package_upload"),
        "http_etag": "\"etag-upload\"",
        "id": id,
        "package_name": name,
        "package_version": version,
        "display_name": name,
        "display_version": version,
        "display_arches": arches,
        "component_name": "main",
        "section_name": "web",
        "pocket": "Proposed",
        "status": status,
        "archive_link": format!("{LP}/ubuntu/+archive/primary"),
        "distroseries_link": format!("{LP}/ubuntu/noble"),
        "changes_file_url": format!("https://launchpad.net/ubuntu/noble/+upload/{id}/+files/{name}_{version}_source.changes"),
        "contains_source": arches == "source",
        "contains_build": arches != "source",
        "contains_copy": false,
        "copy_source_archive_link": null,
        "custom_file_urls": [],
        "logs_collection_link": format!("{LP}/ubuntu/noble/+upload/{id}/logs"),
        "date_created": "2026-04-05T06:07:08.901234+00:00",
    })
}

fn noble_archive(client: &LaunchpadClient) -> QueueArchive {
    resolve_queue_archive(client, "ubuntu", None, None).unwrap()
}

fn with_uploads_query(when: When, archive: &QueueArchive, name: &str, status: &str) -> When {
    when.query_param("ws.op", "getPackageUploads")
        .query_param("archive", &archive.api_url)
        .query_param("name", name)
        .query_param("status", status)
        .query_param("exact_match", "true")
}

fn queue_command(argv: &[&str]) -> QueueCommand {
    let mut full = vec!["lpcli", "queue"];
    full.extend(argv);
    match Cli::try_parse_from(full).unwrap().command {
        Command::Queue(command) => command,
        other => panic!("unexpected command: {other:?}"),
    }
}

fn validates(argv: &[&str]) -> bool {
    Cli::try_parse_from(argv)
        .map(|cli| validate_cli(&cli).is_ok())
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Supported modes and flags
// ---------------------------------------------------------------------------

const INFO: &[&str] = &[
    "info", "--name", "curl", "--status", "new", "--arch", "source",
];
const DOWNLOAD: &[&str] = &[
    "download", "--name", "curl", "--status", "new", "--arch", "source",
];
#[cfg(feature = "authentication")]
const ACCEPT: &[&str] = &["accept", "--name", "curl", "--arch", "source"];
#[cfg(feature = "authentication")]
const REJECT: &[&str] = &["reject", "--name", "curl", "--arch", "source"];
const SEARCH: &[&str] = &["search", "--status", "new"];

#[test]
fn every_queue_command_supports_json_and_only_search_supports_tsv() {
    let commands = [
        SEARCH,
        INFO,
        DOWNLOAD,
        #[cfg(feature = "authentication")]
        ACCEPT,
        #[cfg(feature = "authentication")]
        REJECT,
    ];
    for argv in commands {
        let command = queue_command(argv);
        let list = matches!(command, QueueCommand::Search { .. });
        assert!(queue_supports_json(&command), "{argv:?}");
        assert_eq!(queue_supports_tsv(&command), list, "{argv:?}");
        for (format, supported) in [("json", true), ("tsv", list)] {
            let full = [&["lpcli", "--format", format, "queue"][..], argv].concat();
            assert_eq!(validates(&full), supported, "{full:?}");
        }
    }
}

#[cfg(feature = "authentication")]
#[test]
fn quiet_is_accepted_for_accept_and_reject_and_rejected_for_reads() {
    for argv in [ACCEPT, REJECT] {
        assert!(
            validates(&[&["lpcli", "--quiet", "queue"][..], argv].concat()),
            "{argv:?}"
        );
    }
    for argv in [SEARCH, INFO, DOWNLOAD] {
        assert!(
            !validates(&[&["lpcli", "--quiet", "queue"][..], argv].concat()),
            "{argv:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// queue search
// ---------------------------------------------------------------------------

#[tokio::test]
async fn queue_search_prints_the_launchpad_page_and_keeps_the_continuation() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let client = mock_read_client(&server, false);
    let archive = noble_archive(&client);
    let body = json!({
        "total_size": 3,
        "start": 0,
        "entries": [
            rebase(upload_json(1, "curl", "8.5.0-2ubuntu10", "source", "New"), &base),
            rebase(upload_json(2, "curl", "8.5.0-2ubuntu10", "amd64, arm64", "New"), &base),
        ],
        "next_collection_link": format!("{base}/ubuntu/noble?ws.op=getPackageUploads&ws.size=2&memo=2&ws.start=2"),
    });
    let mock = mock_get_json_when(
        &server,
        "/ubuntu/noble",
        |when| {
            when.query_param("ws.op", "getPackageUploads")
                .query_param("archive", &archive.api_url)
                .query_param("status", "New")
                .query_param("pocket", "Proposed")
                .query_param("ws.size", "2")
        },
        &body,
    )
    .await;

    let search = queue_search(
        &client,
        Some(Pocket::Proposed),
        Some("New"),
        None,
        None,
        false,
        &archive,
        "ubuntu",
        Some("noble".into()),
        2,
    )
    .await
    .unwrap();
    let report = queue_search_report(&search);
    assert_eq!(
        report.json, body,
        "JSON must be the Launchpad page exactly, without following next_collection_link"
    );
    assert_modes(&report);
    let tsv = render(&report, OutputMode::Tsv);
    assert_tsv_invariants(&tsv, 2);
    assert!(tsv.starts_with(
        "package_name\tpackage_version\tcomponent_name\tpocket\tstatus\tdisplay_arches\tdate_created\n"
    ));
    let plain = render(&report, OutputMode::Plain);
    assert!(plain.starts_with("Upload queue for ubuntu/noble\n2 uploads found."));
    assert!(plain.contains("raise --limit"), "{plain}");
    assert_json_report!("queue_search_json", stable(&report.json, &base));
    mock.assert_async().await;
}

#[tokio::test]
async fn queue_search_resolves_the_development_series_and_shows_the_ppa() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let client = mock_read_client(&server, true);
    let ppa = parse_ppa_ref("owner/test").unwrap();
    let archive = resolve_queue_archive(&client, "ubuntu", None, Some(&ppa)).unwrap();
    let distro = mock_get_json_when(
        &server,
        "/ubuntu",
        |when| when,
        &json!({"current_series_link": format!("{base}/ubuntu/tenacious")}),
    )
    .await;
    let body = json!({"total_size": 0, "start": 0, "entries": []});
    let uploads = mock_get_json_when(
        &server,
        "/ubuntu/tenacious",
        |when| when.query_param("archive", &archive.api_url),
        &body,
    )
    .await;
    let search = queue_search(
        &client,
        None,
        Some("Done"),
        Some("mutter"),
        None,
        false,
        &archive,
        "ubuntu",
        None,
        30,
    )
    .await
    .unwrap();
    let report = queue_search_report(&search);
    assert_eq!(report.json, body);
    assert_eq!(
        render(&report, OutputMode::Plain),
        "Upload queue for ubuntu/tenacious (~owner/test)\nNo packages found in the queue.\n"
    );
    assert_tsv_invariants(&render(&report, OutputMode::Tsv), 0);
    distro.assert_async().await;
    uploads.assert_async().await;
}

// ---------------------------------------------------------------------------
// queue info
// ---------------------------------------------------------------------------

fn binary_json(name: &str, arch: &str) -> Value {
    json!({
        "name": name,
        "version": "8.5.0-2ubuntu10",
        "architecture": arch,
        "component": "main",
        "section": "web",
        "priority": "optional",
        "is_new": false,
        "customformat": "",
    })
}

#[tokio::test]
async fn queue_info_is_an_lpcli_object_with_upload_binaries_and_rejection_logs() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let client = mock_read_client(&server, false);
    let archive = noble_archive(&client);
    let skipped = rebase(
        upload_json(2, "curl", "8.5.0-2ubuntu9", "source", "Rejected"),
        &base,
    );
    let upload = rebase(
        upload_json(3, "curl", "8.5.0-2ubuntu10", "amd64", "Rejected"),
        &base,
    );
    let uploads = mock_get_json_when(
        &server,
        "/ubuntu/noble",
        |when| with_uploads_query(when, &archive, "curl", "Rejected"),
        &json!({"total_size": 2, "start": 0, "entries": [skipped, upload]}),
    )
    .await;
    let log = json!({
        "self_link": format!("{base}/ubuntu/noble/+upload/3/logs/1"),
        "resource_type_link": format!("{base}/#package_upload_log"),
        "http_etag": "\"etag-log\"",
        "reviewer_link": format!("{base}/~archive-admin"),
        "old_status": "New",
        "new_status": "Rejected",
        "comment": "Needs a bug reference.",
        "date_created": "2026-04-06T07:08:09.012345+00:00",
    });
    let logs = mock_get_json_when(
        &server,
        "/ubuntu/noble/+upload/3/logs",
        |when| when,
        &json!({"total_size": 1, "start": 0, "entries": [log]}),
    )
    .await;
    let binaries_body = json!([
        binary_json("curl", "amd64"),
        binary_json("libcurl4t64", "amd64"),
        binary_json("curl-dbgsym", "amd64"),
    ]);
    let binaries = mock_get_json_when(
        &server,
        "/ubuntu/noble/+upload/3",
        |when| when.query_param("ws.op", "getBinaryProperties"),
        &binaries_body,
    )
    .await;

    let info = queue_info(
        &client,
        "curl",
        None,
        "Rejected",
        QueueArch::Arch(Architecture::Amd64),
        &archive,
        "ubuntu",
        Some("noble".into()),
    )
    .await
    .unwrap();
    let json = info.json();
    assert_eq!(
        json["package_upload"], upload,
        "the matching entry, unchanged"
    );
    assert_eq!(json["binary_properties"], binaries_body);
    assert_eq!(
        json["logs"],
        json!({"total_size": 1, "start": 0, "entries": [log]})
    );
    assert_eq!(
        json["lpcli"],
        json!({"archive": "ubuntu", "series": "noble"})
    );

    let output = Output::fixed(OutputMode::Json, false, 100);
    assert_eq!(
        serde_json::from_str::<Value>(&info.render(&output)).unwrap(),
        json
    );
    let plain = info.render(&Output::fixed(OutputMode::Plain, false, 100));
    assert_plain_invariants(&plain);
    assert!(
        plain.contains("Reason: Needs a bug reference.\n"),
        "{plain}"
    );
    assert!(plain.contains("2 binary packages found."), "{plain}");
    assert!(plain.contains("1 debug symbol package found."), "{plain}");
    assert!(
        plain.contains("Total: 3 binary package(s) (2 .deb, 1 .ddeb)"),
        "{plain}"
    );
    let rich = info.render(&Output::fixed(OutputMode::Rich, false, 100));
    assert!(!rich.contains('\u{1b}'));
    assert_json_report!("queue_info_json", stable(&json, &base));
    uploads.assert_async().await;
    logs.assert_async().await;
    binaries.assert_async().await;
}

#[tokio::test]
async fn queue_info_for_a_source_upload_has_no_logs_member() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let client = mock_read_client(&server, false);
    let archive = noble_archive(&client);
    let upload = rebase(
        upload_json(1, "curl", "8.5.0-2ubuntu10", "source", "New"),
        &base,
    );
    let uploads = mock_get_json_when(
        &server,
        "/ubuntu/noble",
        |when| with_uploads_query(when, &archive, "curl", "New"),
        &json!({"start": 0, "entries": [upload]}),
    )
    .await;
    let binaries = mock_get_json_when(
        &server,
        "/ubuntu/noble/+upload/1",
        |when| when.query_param("ws.op", "getBinaryProperties"),
        &json!([]),
    )
    .await;
    let info = queue_info(
        &client,
        "curl",
        None,
        "New",
        QueueArch::Source,
        &archive,
        "ubuntu",
        Some("noble".into()),
    )
    .await
    .unwrap();
    let json = info.json();
    assert!(json.get("logs").is_none(), "{json}");
    assert_eq!(json["binary_properties"], json!([]));
    let plain = info.render(&Output::fixed(OutputMode::Plain, false, 100));
    assert!(
        plain.contains("No binary packages (.deb/.ddeb) found for this upload."),
        "{plain}"
    );
    uploads.assert_async().await;
    binaries.assert_async().await;
}

// ---------------------------------------------------------------------------
// queue download
// ---------------------------------------------------------------------------

/// Mock an upload with two source files; `fail` makes the second 404.
async fn mock_download<'a>(
    server: &'a MockServer,
    archive: &QueueArchive,
    fail: &[&str],
) -> (Vec<Mock<'a>>, Value) {
    let base = server.base_url();
    let upload = rebase(
        upload_json(1, "curl", "8.5.0-2ubuntu10", "source", "New"),
        &base,
    );
    let urls = json!([
        format!("{base}/files/curl_8.5.0-2ubuntu10.dsc"),
        format!("{base}/files/curl_8.5.0.orig.tar.gz"),
    ]);
    let mut mocks = vec![
        mock_get_json_when(
            server,
            "/ubuntu/noble",
            |when| with_uploads_query(when, archive, "curl", "New"),
            &json!({"start": 0, "entries": [upload]}),
        )
        .await,
        mock_get_json_when(
            server,
            "/ubuntu/noble/+upload/1",
            |when| when.query_param("ws.op", "sourceFileUrls"),
            &urls,
        )
        .await,
    ];
    for file in ["curl_8.5.0-2ubuntu10.dsc", "curl_8.5.0.orig.tar.gz"] {
        let should_fail = fail.contains(&file);
        let mock = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path(format!("/files/{file}"))
                    .header_missing("authorization");
                if should_fail {
                    then.status(404).body("Not found");
                } else {
                    then.status(200).body(format!("contents of {file}"));
                }
            })
            .await;
        mocks.push(mock);
    }
    (mocks, urls)
}

#[tokio::test]
async fn queue_download_is_an_lpcli_object_and_succeeds_when_every_file_downloads() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let client = mock_read_client(&server, false);
    let archive = noble_archive(&client);
    let (mocks, urls) = mock_download(&server, &archive, &[]).await;
    let dir = tempfile::tempdir().unwrap();

    let target = queue_download_target(
        &client,
        "curl",
        None,
        "New",
        QueueArch::Source,
        &archive,
        "ubuntu",
        Some("noble".into()),
    )
    .await
    .unwrap();
    assert!(
        target.binary_file_urls.is_none(),
        "not requested for sources"
    );
    let outcomes = download_public_files(&target.urls(), dir.path())
        .await
        .unwrap();
    let download = QueueDownload {
        target,
        output_dir: dir.path().to_path_buf(),
        outcomes,
    };
    download.status().unwrap();
    let report = download.report();
    assert_eq!(report.json["source_file_urls"], urls);
    assert!(report.json.get("binary_file_urls").is_none());
    assert_eq!(report.json["lpcli"]["downloaded"], 2);
    assert_eq!(report.json["lpcli"]["failed"], 0);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("curl_8.5.0-2ubuntu10.dsc")).unwrap(),
        "contents of curl_8.5.0-2ubuntu10.dsc"
    );
    assert_modes(&report);
    assert_json_report!("queue_download_json", stable(&report.json, &base));
    for mock in mocks {
        mock.assert_async().await;
    }
}

#[tokio::test]
async fn queue_download_partial_failures_return_partial_after_printing() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let client = mock_read_client(&server, false);
    let archive = noble_archive(&client);
    let (mocks, _) = mock_download(&server, &archive, &["curl_8.5.0.orig.tar.gz"]).await;
    let dir = tempfile::tempdir().unwrap();

    let err = handle_queue_download(
        &Output::fixed(OutputMode::Json, false, 100),
        &client,
        "curl".into(),
        None,
        "New".into(),
        QueueArch::Source,
        &archive,
        "ubuntu".into(),
        Some("noble".into()),
        dir.path().to_string_lossy().into_owned(),
    )
    .await
    .unwrap_err();
    match &err {
        LpError::Partial(message) => {
            assert!(message.contains("Downloaded 1 of 2"), "{message}");
            assert!(message.contains("curl_8.5.0.orig.tar.gz"), "{message}");
        }
        other => panic!("expected a partial failure, got {other:?}"),
    }
    assert_eq!(err.exit_code(), 7);
    assert!(dir.path().join("curl_8.5.0-2ubuntu10.dsc").exists());
    assert!(!dir.path().join("curl_8.5.0.orig.tar.gz").exists());

    // The printed report lists both outcomes.
    let target = queue_download_target(
        &client,
        "curl",
        None,
        "New",
        QueueArch::Source,
        &archive,
        "ubuntu",
        Some("noble".into()),
    )
    .await
    .unwrap();
    let download = QueueDownload {
        outcomes: download_public_files(&target.urls(), dir.path())
            .await
            .unwrap(),
        target,
        output_dir: dir.path().to_path_buf(),
    };
    let report = download.report();
    assert_eq!(report.json["lpcli"]["downloaded"], 1);
    assert_eq!(report.json["lpcli"]["failed"], 1);
    let plain = render(&report, OutputMode::Plain);
    assert_plain_invariants(&plain);
    assert!(plain.contains("Error: curl_8.5.0.orig.tar.gz: "), "{plain}");
    assert!(plain.contains("1 file(s) downloaded from ubuntu/noble, 1 failed."));
    assert_json_report!("queue_download_partial_json", stable(&report.json, &base));
    for mock in mocks {
        assert_calls_at_least(&mock, 1).await;
    }
}

#[tokio::test]
async fn queue_download_where_every_file_fails_is_a_general_error() {
    let server = MockServer::start_async().await;
    let client = mock_read_client(&server, false);
    let archive = noble_archive(&client);
    let (mocks, _) = mock_download(
        &server,
        &archive,
        &["curl_8.5.0-2ubuntu10.dsc", "curl_8.5.0.orig.tar.gz"],
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let err = handle_queue_download(
        &Output::fixed(OutputMode::Json, false, 100),
        &client,
        "curl".into(),
        None,
        "New".into(),
        QueueArch::Source,
        &archive,
        "ubuntu".into(),
        Some("noble".into()),
        dir.path().to_string_lossy().into_owned(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, LpError::Other(_)), "{err:?}");
    assert_eq!(err.exit_code(), 1);
    for mock in mocks {
        mock.assert_async().await;
    }
}

#[tokio::test]
async fn queue_download_of_a_missing_upload_is_not_found() {
    let server = MockServer::start_async().await;
    let client = mock_read_client(&server, false);
    let archive = noble_archive(&client);
    let uploads = mock_get_json_when(
        &server,
        "/ubuntu/noble",
        |when| with_uploads_query(when, &archive, "curl", "New"),
        &json!({"start": 0, "entries": []}),
    )
    .await;
    let err = handle_queue_download(
        &Output::fixed(OutputMode::Json, false, 100),
        &client,
        "curl".into(),
        None,
        "New".into(),
        QueueArch::Source,
        &archive,
        "ubuntu".into(),
        Some("noble".into()),
        ".".into(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, LpError::LocalNotFound(_)), "{err:?}");
    uploads.assert_async().await;
}

// ---------------------------------------------------------------------------
// queue accept and reject
// ---------------------------------------------------------------------------

/// Mock finding upload 1, the queue operation, and the read-back.
#[cfg(feature = "authentication")]
async fn mock_mutation<'a>(
    server: &'a MockServer,
    archive: &QueueArchive,
    operation: impl FnOnce(When) -> When,
    refreshed_status: &str,
) -> (Vec<Mock<'a>>, Value) {
    let base = server.base_url();
    let found = rebase(
        upload_json(1, "curl", "8.5.0-2ubuntu10", "source", "Unapproved"),
        &base,
    );
    let refreshed = rebase(
        upload_json(1, "curl", "8.5.0-2ubuntu10", "source", refreshed_status),
        &base,
    );
    let mocks = vec![
        mock_get_json_when(
            server,
            "/ubuntu/noble",
            |when| with_uploads_query(when, archive, "curl", "Unapproved"),
            &json!({"start": 0, "entries": [found]}),
        )
        .await,
        server
            .mock_async(|when, then| {
                operation(when.method(POST).path("/ubuntu/noble/+upload/1"));
                then.status(200).body("null");
            })
            .await,
        mock_get_json_when(
            server,
            "/ubuntu/noble/+upload/1",
            |when| when.query_param_count(".*", ".*", 0),
            &refreshed,
        )
        .await,
    ];
    (mocks, refreshed)
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn queue_accept_prints_the_refreshed_entry_and_quiet_prints_its_self_link() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let client = mock_read_client(&server, true);
    let archive = noble_archive(&client);
    let (mocks, refreshed) = mock_mutation(
        &server,
        &archive,
        |when| when.form_urlencoded_tuple("ws.op", "acceptFromQueue"),
        "Accepted",
    )
    .await;

    let mutation = handle_queue_accept(
        &client,
        "curl".into(),
        None,
        "Unapproved".into(),
        QueueArch::Source,
        &archive,
        "ubuntu".into(),
        Some("noble".into()),
    )
    .await
    .unwrap();
    let entry = refresh_queue_upload(&client, &mutation).await.unwrap();
    assert_eq!(entry.raw, refreshed, "the entry read back, unchanged");

    let report = queue_mutation_report(&mutation, &entry);
    assert_eq!(report.json, refreshed);
    assert_modes(&report);
    let plain = render(&report, OutputMode::Plain);
    assert!(
        plain.starts_with("OK: Accepted curl (8.5.0-2ubuntu10) [source] in ubuntu/noble.\n"),
        "{plain}"
    );
    assert!(plain.contains("Status: Accepted\n"), "{plain}");
    for mode in [OutputMode::Rich, OutputMode::Plain, OutputMode::Json] {
        assert_eq!(
            render_queue_mutation(&Output::fixed(mode, false, 100), true, &mutation, &entry),
            format!("{base}/ubuntu/noble/+upload/1\n"),
            "--quiet in {mode:?}"
        );
    }
    assert_json_report!("queue_accept_json", stable(&report.json, &base));
    for mock in mocks {
        mock.assert_async().await;
    }
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn queue_reject_prints_the_refreshed_entry_and_quiet_prints_its_self_link() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let client = mock_read_client(&server, true);
    let archive = noble_archive(&client);
    let (mocks, refreshed) = mock_mutation(
        &server,
        &archive,
        |when| {
            when.form_urlencoded_tuple("ws.op", "rejectFromQueue")
                .form_urlencoded_tuple("comment", "Needs a bug fix.")
        },
        "Rejected",
    )
    .await;

    let mutation = handle_queue_reject(
        &client,
        "curl".into(),
        None,
        "Unapproved".into(),
        QueueArch::Source,
        &archive,
        Some("Needs a bug fix.".into()),
        "ubuntu".into(),
        Some("noble".into()),
    )
    .await
    .unwrap();
    let entry = refresh_queue_upload(&client, &mutation).await.unwrap();
    let report = queue_mutation_report(&mutation, &entry);
    assert_eq!(report.json, refreshed);
    assert_modes(&report);
    let plain = render(&report, OutputMode::Plain);
    assert!(plain.contains("Rejected curl (8.5.0-2ubuntu10)"), "{plain}");
    assert!(plain.contains("Comment: Needs a bug fix.\n"), "{plain}");
    assert_eq!(
        render_queue_mutation(
            &Output::fixed(OutputMode::Json, false, 100),
            true,
            &mutation,
            &entry
        ),
        format!("{base}/ubuntu/noble/+upload/1\n")
    );
    assert_json_report!("queue_reject_json", stable(&report.json, &base));
    for mock in mocks {
        mock.assert_async().await;
    }
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn queue_mutation_read_back_failure_is_partial() {
    let server = MockServer::start_async().await;
    let client = mock_read_client(&server, true);
    let archive = noble_archive(&client);
    let base = server.base_url();
    let found = rebase(
        upload_json(1, "curl", "8.5.0-2ubuntu10", "source", "Unapproved"),
        &base,
    );
    let uploads = mock_get_json_when(
        &server,
        "/ubuntu/noble",
        |when| with_uploads_query(when, &archive, "curl", "Unapproved"),
        &json!({"start": 0, "entries": [found]}),
    )
    .await;
    let accept = server
        .mock_async(|when, then| {
            when.method(POST).path("/ubuntu/noble/+upload/1");
            then.status(200);
        })
        .await;
    let refresh = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/ubuntu/noble/+upload/1")
                .query_param_count(".*", ".*", 0);
            then.status(404).body("Gone");
        })
        .await;
    let mutation = handle_queue_accept(
        &client,
        "curl".into(),
        None,
        "Unapproved".into(),
        QueueArch::Source,
        &archive,
        "ubuntu".into(),
        Some("noble".into()),
    )
    .await
    .unwrap();
    let err = refresh_queue_upload(&client, &mutation).await.unwrap_err();
    match &err {
        LpError::Partial(message) => {
            assert!(
                message.starts_with("Accepting the upload succeeded"),
                "{message}"
            )
        }
        other => panic!("expected a partial failure, got {other:?}"),
    }
    assert_eq!(err.exit_code(), 7);
    uploads.assert_async().await;
    accept.assert_async().await;
    refresh.assert_async().await;
}

#[cfg(feature = "authentication")]
#[test]
fn quiet_prints_nothing_without_a_self_link_and_neutralises_controls() {
    let upload: queue::PackageUpload =
        serde_json::from_value(upload_json(1, "curl", "1", "source", "Accepted")).unwrap();
    let mutation = QueueMutation {
        action: QueueAction::Accept,
        upload,
        self_link: format!("{LP}/ubuntu/noble/+upload/1"),
        target: "ubuntu/noble".into(),
        comment: None,
    };
    let output = Output::fixed(OutputMode::Rich, false, 100);
    let without: Raw<queue::PackageUpload> =
        Raw::from_value(json!({"status": "Accepted"})).unwrap();
    assert_eq!(
        render_queue_mutation(&output, true, &mutation, &without),
        ""
    );
    let hostile: Raw<queue::PackageUpload> =
        Raw::from_value(json!({"self_link": "https://example.com/\u{1b}[31mred\nline"})).unwrap();
    let line = render_queue_mutation(&output, true, &mutation, &hostile);
    assert_eq!(line.lines().count(), 1, "{line:?}");
    assert!(!line.contains('\u{1b}'), "{line:?}");
}

#[test]
fn queue_download_redacts_secrets_in_failed_outcomes() {
    let upload_val = upload_json(1, "curl", "1.0", "source", "New");
    let upload: queue::PackageUpload = serde_json::from_value(upload_val.clone()).unwrap();
    let download = QueueDownload {
        target: QueueDownloadTarget {
            target: "ubuntu/noble".into(),
            archive_label: "ubuntu/noble".into(),
            series: "noble".into(),
            upload: Raw {
                value: upload,
                raw: upload_val,
            },
            source_file_urls: None,
            binary_file_urls: None,
        },
        output_dir: std::path::PathBuf::from("/tmp/out"),
        outcomes: vec![download::DownloadOutcome::Failed {
            filename: "curl.dsc?oauth_token=urlsecret".into(),
            error: "HTTP 403 {'oauth_token_secret': 'pysecret'} Authorization: Bearer hdrsecret"
                .into(),
        }],
    };
    let report = download.report();
    for mode in [OutputMode::Rich, OutputMode::Plain, OutputMode::Json] {
        let rendered = Output::fixed(mode, false, 100).render(&report);
        for leaked in ["urlsecret", "pysecret", "hdrsecret"] {
            assert!(
                !rendered.contains(leaked),
                "{mode:?} leaked {leaked}: {rendered}"
            );
        }
    }
}
