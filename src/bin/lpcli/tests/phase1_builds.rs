//! Phase 1 CLI tests for `lpcli package build show | logs | retry`.

#[cfg(feature = "authentication")]
use super::mock_support::mock_never;
use super::mock_support::{LP, mock_get_json, mock_get_json_when, mock_never_when, rebase, stable};
#[allow(unused_imports)]
use super::*;
use crate::output::tests::assert_plain_invariants;
#[cfg(feature = "authentication")]
use httpmock::Method::POST;
use httpmock::{Method::GET, MockServer};
use lpcli::error::LpError;
use serde_json::{Value, json};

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

macro_rules! assert_json_snapshot_redacted {
    ($name:expr, $value:expr) => {
        insta::assert_json_snapshot!($name, $value, {
            ".**.datecreated" => "[timestamp]",
            ".**.date_first_dispatched" => "[timestamp]",
            ".**.date_started" => "[timestamp]",
            ".**.datebuilt" => "[timestamp]",
            ".lpcli.output_directory" => "[output directory]",
            ".lpcli.downloads[].path" => "[output path]",
            ".lpcli.saved_logs[].path" => "[output path]",
        })
    };
}

fn ppa_build_json(
    id: u64,
    series: &str,
    arch: &str,
    state: &str,
    can_be_retried: bool,
    log_path: Option<&str>,
) -> Value {
    json!({
        "self_link": format!("{LP}/~jdoe/+archive/ubuntu/test/+build/{id}"),
        "web_link": format!("https://launchpad.net/~jdoe/+archive/ubuntu/test/+build/{id}"),
        "resource_type_link": format!("{LP}/#build"),
        "http_etag": "\"etag-build\"",
        "title": format!("{arch} build of mutter 50.1-1~ppa1 in ubuntu {series} RELEASE"),
        "arch_tag": arch,
        "archive_link": format!("{LP}/~jdoe/+archive/ubuntu/test"),
        "builder_link": format!("{LP}/builders/bos03-{arch}-01"),
        "buildstate": state,
        "can_be_retried": can_be_retried,
        "can_be_cancelled": false,
        "can_be_rescored": false,
        "datecreated": "2026-10-08T08:59:00+00:00",
        "date_first_dispatched": "2026-10-08T09:00:00+00:00",
        "date_started": "2026-10-08T09:00:00+00:00",
        "datebuilt": "2026-10-08T09:04:54.281155+00:00",
        "duration": "0:04:54.281155",
        "build_log_url": log_path.map(|p| format!("{LP}{p}")),
        "upload_log_url": null,
        "buildinfo_url": null,
        "changesfile_url": null,
        "source_package_name": "mutter",
        "source_package_version": "50.1-1~ppa1",
        "distro_series_link": format!("{LP}/ubuntu/{series}"),
        "current_source_publication_link": format!("{LP}/~jdoe/+archive/ubuntu/test/+sourcepub/1"),
        "pocket": "Release",
        "dependencies": null,
        "external_dependencies": null,
        "score": null,
    })
}

#[tokio::test]
async fn package_build_show_renders_ppa_build() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let body = rebase(
        ppa_build_json(
            33961943,
            "noble",
            "amd64",
            "Failed to build",
            true,
            Some("/+files/buildlog_ubuntu-noble-amd64.mutter_50.1-1~ppa1_BUILDING.txt.gz"),
        ),
        &base,
    );
    let mock = mock_get_json(
        &server,
        "/~jdoe/+archive/ubuntu/test/+build/33961943",
        &body,
    )
    .await;

    let client = mock_read_client(&server, true);
    let report = build_show_report(
        &client,
        Some(33961943),
        None,
        None,
        Some("jdoe/test"),
        "ubuntu",
    )
    .await
    .unwrap();

    assert_eq!(report.json, body);
    assert_modes(&report);
    assert_json_snapshot_redacted!("package_build_show_json", stable(&report.json, &base));
    insta::assert_snapshot!(
        "package_build_show_plain",
        stable_text(&render(&report, OutputMode::Plain), &base)
    );
    insta::assert_snapshot!(
        "package_build_show_rich",
        stable_text(&render(&report, OutputMode::Rich), &base)
    );
    mock.assert_async().await;
}

fn stable_text(text: &str, base: &str) -> String {
    text.replace(base, LP)
}

#[tokio::test]
async fn package_build_logs_downloads_public_logs_skips_missing_and_reports_partial() {
    let server = MockServer::start_async().await;
    let base = server.base_url();

    let ppa_mock = mock_get_json_when(
        &server,
        "/~jdoe/+archive/ubuntu/test",
        |when| when.query_param_count(".*", ".*", 0),
        &json!({
            "name": "test",
            "self_link": format!("{base}/~jdoe/+archive/ubuntu/test"),
        }),
    )
    .await;

    let b1 = rebase(
        ppa_build_json(
            101,
            "noble",
            "amd64",
            "Failed to build",
            true,
            Some("/+files/shared_log.txt.gz"),
        ),
        &base,
    );
    let mut b2 = rebase(
        ppa_build_json(
            102,
            "noble",
            "amd64",
            "Failed to build",
            true,
            Some("/+files/shared_log.txt.gz"),
        ),
        &base,
    );
    b2["upload_log_url"] = json!(format!("{base}/+files/missing_upload.log"));
    let b3 = rebase(
        ppa_build_json(103, "noble", "amd64", "Failed to build", true, None),
        &base,
    );

    let records_mock = mock_get_json_when(
        &server,
        "/~jdoe/+archive/ubuntu/test",
        |when| {
            when.query_param("ws.op", "getBuildRecords")
                .query_param("build_state", "Failed to build")
        },
        &json!({"start": 0, "entries": [b1, b2, b3]}),
    )
    .await;

    let log_ok = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/+files/shared_log.txt.gz")
                .header_missing("authorization");
            then.status(200).body(b"build-log-content");
        })
        .await;
    let upload_missing = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/+files/missing_upload.log")
                .header_missing("authorization");
            then.status(404);
        })
        .await;

    let dir = tempfile::tempdir().unwrap();
    let client = mock_read_client(&server, true);
    let request = BuildLogsRequest {
        target: BuildTarget::Filter(BuildFilterRequest {
            owner: None,
            ppa: Some("jdoe/test".into()),
            name: None,
            version: None,
            series: Some("noble".into()),
            arch: vec!["amd64".into()],
            state: vec!["Failed to build".into()],
            exclude_state: Vec::new(),
            pocket: None,
            distro: "ubuntu".into(),
            limit: 30,
        }),
        output_dir: dir.path().to_path_buf(),
        include_upload_logs: true,
    };

    let executed = execute_build_logs(
        &client,
        &request,
        lpcli::download::ProgressMode::None,
        |_| Ok(()),
    )
    .await
    .unwrap();
    let report = build_logs_report(&executed);
    assert_eq!(report.json["lpcli"]["downloaded"], 2);
    assert_eq!(report.json["lpcli"]["failed"], 1);
    assert_eq!(report.json["lpcli"]["skipped_no_log"], 1);
    assert!(dir.path().join("build-101_shared_log.txt.gz").exists());
    assert!(dir.path().join("build-102_shared_log.txt.gz").exists());

    assert_modes(&report);
    assert_json_snapshot_redacted!(
        "package_build_logs_partial_json",
        stable(&report.json, &base)
    );

    let err = build_logs_result(&executed).unwrap_err();
    assert!(matches!(err, LpError::Partial(_)), "{err:?}");

    ppa_mock.assert_async().await;
    records_mock.assert_async().await;
    log_ok.assert_calls_async(2).await;
    upload_missing.assert_async().await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn package_build_retry_single_eligible_and_ineligible_and_quiet() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let eligible_body = rebase(
        ppa_build_json(
            201,
            "noble",
            "amd64",
            "Failed to build",
            true,
            Some("/+files/b201.txt.gz"),
        ),
        &base,
    );
    let retried_body = rebase(
        ppa_build_json(201, "noble", "amd64", "Needs building", false, None),
        &base,
    );
    let ineligible_body = rebase(
        ppa_build_json(202, "noble", "amd64", "Successfully built", false, None),
        &base,
    );

    let get_201 = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/~jdoe/+archive/ubuntu/test/+build/201");
            then.status(200)
                .header("content-type", "application/json")
                .body(eligible_body.to_string())
                .up_to_n_times(1);
        })
        .await;
    let post_201 = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/~jdoe/+archive/ubuntu/test/+build/201")
                .form_urlencoded_tuple("ws.op", "retry");
            then.status(200);
        })
        .await;
    let readback_201 = mock_get_json(
        &server,
        "/~jdoe/+archive/ubuntu/test/+build/201",
        &retried_body,
    )
    .await;

    let get_202 = mock_get_json(
        &server,
        "/~jdoe/+archive/ubuntu/test/+build/202",
        &ineligible_body,
    )
    .await;
    let no_post_202 = mock_never(&server, POST, "/~jdoe/+archive/ubuntu/test/+build/202").await;

    let client = mock_read_client(&server, true);
    let req_ok = BuildRetryRequest {
        target: BuildTarget::Single {
            build_id: Some(201),
            build_url: None,
            owner: None,
            ppa: Some("jdoe/test".into()),
            distro: "ubuntu".into(),
        },
        dry_run: false,
        yes: false,
        save_logs: None,
    };
    let outcome = execute_build_retry(&client, false, &req_ok, |_| {
        unreachable!("no prompt for single")
    })
    .await
    .unwrap();
    outcome.result.unwrap();
    assert_eq!(
        outcome.retried_links,
        vec![format!("{base}/~jdoe/+archive/ubuntu/test/+build/201")]
    );
    assert_modes(&outcome.report);
    assert_json_snapshot_redacted!(
        "package_build_retry_single_json",
        stable(&outcome.report.json, &base)
    );
    insta::assert_snapshot!(
        "package_build_retry_single_plain",
        stable_text(&render(&outcome.report, OutputMode::Plain), &base)
    );

    let req_bad = BuildRetryRequest {
        target: BuildTarget::Single {
            build_id: Some(202),
            build_url: None,
            owner: None,
            ppa: Some("jdoe/test".into()),
            distro: "ubuntu".into(),
        },
        dry_run: false,
        yes: false,
        save_logs: None,
    };
    let err = execute_build_retry(&client, false, &req_bad, |_| unreachable!())
        .await
        .unwrap_err();
    assert!(matches!(err, LpError::Usage(_)), "{err:?}");

    get_201.assert_async().await;
    post_201.assert_async().await;
    readback_201.assert_async().await;
    get_202.assert_async().await;
    no_post_202.assert_calls_async(0).await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn package_build_retry_bulk_dry_run_confirm_and_save_logs_prevents_retry_on_backup_failure() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let dir = tempfile::tempdir().unwrap();

    let ppa_mock = mock_get_json_when(
        &server,
        "/~jdoe/+archive/ubuntu/test",
        |when| when.query_param_count(".*", ".*", 0),
        &json!({
            "name": "test",
            "self_link": format!("{base}/~jdoe/+archive/ubuntu/test"),
        }),
    )
    .await;

    // 301 matches noble/amd64 failed + retryable + good log.
    let b301 = rebase(
        ppa_build_json(
            301,
            "noble",
            "amd64",
            "Failed to build",
            true,
            Some("/+files/b301.txt.gz"),
        ),
        &base,
    );
    // 302 matches noble/amd64 failed + retryable, but log backup returns 500 -> MUST NOT be retried!
    let b302 = rebase(
        ppa_build_json(
            302,
            "noble",
            "amd64",
            "Failed to build",
            true,
            Some("/+files/b302_fail.txt.gz"),
        ),
        &base,
    );
    // 303 matches noble/amd64 failed, but `can_be_retried: false` -> skipped.
    let b303 = rebase(
        ppa_build_json(303, "noble", "amd64", "Failed to build", false, None),
        &base,
    );
    // 304 is Dependency wait / jammy / arm64 -> filtered out by series/arch/exclude-state.
    let b304 = rebase(
        ppa_build_json(304, "jammy", "arm64", "Dependency wait", true, None),
        &base,
    );

    let records_mock = mock_get_json_when(
        &server,
        "/~jdoe/+archive/ubuntu/test",
        |when| {
            when.query_param("ws.op", "getBuildRecords")
                .query_param("build_state", "Failed to build")
        },
        &json!({"start": 0, "entries": [b301, b302, b303, b304]}),
    )
    .await;

    let log_301 = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/+files/b301.txt.gz")
                .header_missing("authorization");
            then.status(200).body(b"saved-301");
        })
        .await;
    let log_302_fail = server
        .mock_async(|when, then| {
            when.method(GET).path("/+files/b302_fail.txt.gz");
            then.status(500).body("storage error");
        })
        .await;

    let post_301 = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/~jdoe/+archive/ubuntu/test/+build/301")
                .form_urlencoded_tuple("ws.op", "retry");
            then.status(200);
        })
        .await;
    let readback_301 = mock_get_json(
        &server,
        "/~jdoe/+archive/ubuntu/test/+build/301",
        &rebase(
            ppa_build_json(301, "noble", "amd64", "Needs building", false, None),
            &base,
        ),
    )
    .await;

    // Critical regression guard: 302 must receive zero POST retry requests because saving its log failed!
    let no_post_302 = mock_never(&server, POST, "/~jdoe/+archive/ubuntu/test/+build/302").await;
    let no_post_303 = mock_never(&server, POST, "/~jdoe/+archive/ubuntu/test/+build/303").await;
    let no_post_304 = mock_never(&server, POST, "/~jdoe/+archive/ubuntu/test/+build/304").await;

    let client = mock_read_client(&server, true);
    let save_dir = dir.path().join("backup-logs");
    let target = BuildTarget::Filter(BuildFilterRequest {
        owner: None,
        ppa: Some("jdoe/test".into()),
        name: Some("mutter".into()),
        version: None,
        series: Some("noble".into()),
        arch: vec!["amd64".into()],
        state: vec!["Failed to build".into()],
        exclude_state: vec!["Dependency wait".into()],
        pocket: None,
        distro: "ubuntu".into(),
        limit: 30,
    });

    // 1. `--dry-run` does not create backup dir, prompt, or POST anything.
    let dry_run = execute_build_retry(
        &client,
        false,
        &BuildRetryRequest {
            target: target.clone(),
            dry_run: true,
            yes: false,
            save_logs: Some(save_dir.clone()),
        },
        |_| unreachable!("dry-run must not prompt"),
    )
    .await
    .unwrap();
    dry_run.result.unwrap();
    assert!(
        !save_dir.exists(),
        "dry-run must not create --save-logs dir"
    );
    assert!(dry_run.retried_links.is_empty());
    assert_eq!(dry_run.report.json["lpcli"]["dry_run"], true);
    assert_eq!(
        dry_run.report.json["lpcli"]["eligible"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        dry_run.report.json["lpcli"]["skipped"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_modes(&dry_run.report);
    assert_json_snapshot_redacted!(
        "package_build_retry_dry_run_json",
        stable(&dry_run.report.json, &base)
    );
    insta::assert_snapshot!(
        "package_build_retry_dry_run_plain",
        stable_text(&render(&dry_run.report, OutputMode::Plain), &base)
    );

    // 2. Interactive confirmation declined cancels cleanly without POST or disk writes.
    let declined = execute_build_retry(
        &client,
        false,
        &BuildRetryRequest {
            target: target.clone(),
            dry_run: false,
            yes: false,
            save_logs: Some(save_dir.clone()),
        },
        |candidates| {
            assert_eq!(candidates.len(), 2);
            Ok(false)
        },
    )
    .await
    .unwrap();
    declined.result.unwrap();
    assert_eq!(declined.report.json["lpcli"]["cancelled"], true);
    assert!(!save_dir.exists());
    assert_modes(&declined.report);
    assert_json_snapshot_redacted!(
        "package_build_retry_cancelled_json",
        stable(&declined.report.json, &base)
    );

    // 3. Pre-create existing `build-301_b301.txt.gz` so we also verify collision-safe naming!
    std::fs::create_dir_all(&save_dir).unwrap();
    std::fs::write(save_dir.join("build-301_b301.txt.gz"), b"previous-backup").unwrap();

    // 4. Execute with interactive accept: 301 saves log (with -2 suffix) then retries;
    //    302 fails log backup and skips POST retry; 303 is skipped -> Partial exit 7.
    let executed = execute_build_retry(
        &client,
        false,
        &BuildRetryRequest {
            target,
            dry_run: false,
            yes: false,
            save_logs: Some(save_dir.clone()),
        },
        |_| Ok(true),
    )
    .await
    .unwrap();
    assert!(
        matches!(executed.result, Err(LpError::Partial(_))),
        "{:?}",
        executed.result
    );
    assert_eq!(
        executed.retried_links,
        vec![format!("{base}/~jdoe/+archive/ubuntu/test/+build/301")]
    );
    assert_eq!(
        std::fs::read(save_dir.join("build-301_b301.txt.gz")).unwrap(),
        b"previous-backup"
    );
    assert_eq!(
        std::fs::read(save_dir.join("build-301_b301-2.txt.gz")).unwrap(),
        b"saved-301"
    );
    assert_eq!(
        executed.report.json["lpcli"]["failures"][0]["operation"],
        "save_log"
    );
    assert_modes(&executed.report);
    assert_json_snapshot_redacted!(
        "package_build_retry_partial_save_logs_json",
        stable(&executed.report.json, &base)
    );

    ppa_mock.assert_calls_async(3).await;
    records_mock.assert_calls_async(3).await;
    for mock in [log_301, log_302_fail, post_301, readback_301] {
        mock.assert_async().await;
    }
    for mock in [no_post_302, no_post_303, no_post_304] {
        mock.assert_calls_async(0).await;
    }
}

#[cfg(feature = "authentication")]
#[test]
fn bulk_retry_confirmation_accepts_short_yes_and_rejects_oversized_lines() {
    for accept in ["y\n", "YES\n", "  yes  \n", "yes"] {
        let mut cursor = std::io::Cursor::new(accept.as_bytes());
        assert!(
            read_confirmation_from(&mut cursor).unwrap(),
            "expected accept for {accept:?}"
        );
    }

    let padded_yesno = format!("{}yesno\n", " ".repeat(61));
    let padded_yes = format!("{}yes\n", " ".repeat(64));
    for reject in [
        "",
        "no\n",
        "yesno\n",
        padded_yesno.as_str(),
        padded_yes.as_str(),
    ] {
        let mut cursor = std::io::Cursor::new(reject.as_bytes());
        assert!(
            !read_confirmation_from(&mut cursor).unwrap(),
            "expected reject for len={}: {reject:?}",
            reject.len()
        );
    }
}

#[tokio::test]
async fn ppa_build_records_pagination_detects_cycles_and_enforces_page_cap() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let ppa_mock = mock_get_json_when(
        &server,
        "/~jdoe/+archive/ubuntu/test",
        |when| when.query_param_count(".*", ".*", 0),
        &json!({
            "name": "test",
            "self_link": format!("{base}/~jdoe/+archive/ubuntu/test"),
        }),
    )
    .await;

    let arm_entry = rebase(
        ppa_build_json(401, "noble", "arm64", "Failed to build", true, None),
        &base,
    );
    let page1_url = "/~jdoe/+archive/ubuntu/test?ws.op=getBuildRecords&ws.start=0";
    let page2_url = "/~jdoe/+archive/ubuntu/test?ws.op=getBuildRecords&ws.start=50";

    // Cycle test: page 1 -> page 2 -> page 1 -> cyclic error on repeat visit.
    let p1 = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/~jdoe/+archive/ubuntu/test")
                .query_param("ws.op", "getBuildRecords")
                .query_param("ws.start", "0");
            then.status(200)
                .body(
                    json!({
                        "start": 0,
                        "entries": [arm_entry],
                        "next_collection_link": format!("{base}{page2_url}"),
                    })
                    .to_string(),
                )
                .up_to_n_times(1);
        })
        .await;
    let p2 = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/~jdoe/+archive/ubuntu/test")
                .query_param("ws.op", "getBuildRecords")
                .query_param("ws.start", "50");
            then.status(200)
                .body(
                    json!({
                        "start": 50,
                        "entries": [arm_entry],
                        "next_collection_link": format!("{base}{page1_url}"),
                    })
                    .to_string(),
                )
                .up_to_n_times(1);
        })
        .await;
    let initial_cyclic = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/~jdoe/+archive/ubuntu/test")
                .query_param("ws.op", "getBuildRecords")
                .query_param("ws.size", "50");
            then.status(200)
                .body(
                    json!({
                        "start": 0,
                        "entries": [arm_entry],
                        "next_collection_link": format!("{base}{page2_url}"),
                    })
                    .to_string(),
                )
                .up_to_n_times(1);
        })
        .await;

    let client = mock_read_client(&server, true);
    let ppa = PpaRef {
        owner: "jdoe".into(),
        name: "test".into(),
    };
    let filter = BuildFilterRequest {
        owner: None,
        ppa: Some("jdoe/test".into()),
        name: None,
        version: None,
        series: Some("noble".into()),
        arch: vec!["amd64".into()],
        state: vec!["Failed to build".into()],
        exclude_state: Vec::new(),
        pocket: None,
        distro: "ubuntu".into(),
        limit: 10,
    };

    let cycle_err = resolve_ppa_build_records_filtered_with_max_pages(
        &client,
        &ppa,
        &filter,
        Some("noble"),
        10,
    )
    .await
    .err()
    .expect("cyclic pagination should error");
    assert!(cycle_err.to_string().contains("cyclic"), "{cycle_err}");

    p1.assert_async().await;
    p2.assert_async().await;
    initial_cyclic.assert_async().await;

    // Max-pages cap test: stops after max_pages=2 without fetching page 3.
    let page3_url = "/~jdoe/+archive/ubuntu/test?ws.op=getBuildRecords&ws.start=100";
    let cap_init = mock_get_json_when(
        &server,
        "/~jdoe/+archive/ubuntu/test",
        |when| {
            when.query_param("ws.op", "getBuildRecords")
                .query_param("ws.size", "50")
        },
        &json!({
            "start": 0,
            "entries": [arm_entry],
            "next_collection_link": format!("{base}{page2_url}"),
        }),
    )
    .await;
    let cap_p2 = mock_get_json_when(
        &server,
        "/~jdoe/+archive/ubuntu/test",
        |when| {
            when.query_param("ws.op", "getBuildRecords")
                .query_param("ws.start", "50")
        },
        &json!({
            "start": 50,
            "entries": [arm_entry],
            "next_collection_link": format!("{base}{page3_url}"),
        }),
    )
    .await;
    let no_p3 = mock_never_when(&server, GET, "/~jdoe/+archive/ubuntu/test", |when| {
        when.query_param("ws.op", "getBuildRecords")
            .query_param("ws.start", "100")
    })
    .await;

    let capped =
        resolve_ppa_build_records_filtered_with_max_pages(&client, &ppa, &filter, Some("noble"), 2)
            .await
            .unwrap();
    assert!(!capped.complete);
    assert!(capped.builds.is_empty());

    ppa_mock.assert_calls_async(2).await;
    cap_init.assert_async().await;
    cap_p2.assert_async().await;
    no_p3.assert_calls_async(0).await;
}

#[tokio::test]
async fn build_logs_preserves_existing_files_names_upload_logs_and_redacts_bad_urls() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let dir = tempfile::tempdir().unwrap();

    let mut b1 = rebase(
        ppa_build_json(
            501,
            "noble",
            "amd64",
            "Failed to build",
            true,
            Some("/+files/a/build.log"),
        ),
        &base,
    );
    b1["upload_log_url"] = json!(format!("{base}/+files/b/build.log"));
    let mut b2 = rebase(
        ppa_build_json(502, "noble", "amd64", "Failed to build", true, None),
        &base,
    );
    b2["build_log_url"] =
        json!("https://user:supersecret@example.invalid/..%2fbad?tok=abc\u{202E}");

    let b1_mock = mock_get_json(&server, "/~jdoe/+archive/ubuntu/test/+build/501", &b1).await;
    let log_a = server
        .mock_async(|when, then| {
            when.method(GET).path("/+files/a/build.log");
            then.status(200).body(b"new-build-log");
        })
        .await;
    let log_b = server
        .mock_async(|when, then| {
            when.method(GET).path("/+files/b/build.log");
            then.status(200).body(b"new-upload-log");
        })
        .await;

    // Pre-existing file with the same target name must stay intact; new log uses -2.
    std::fs::write(dir.path().join("build-501_build.log"), b"existing-log").unwrap();

    let client = mock_read_client(&server, true);
    let executed = execute_build_logs(
        &client,
        &BuildLogsRequest {
            target: BuildTarget::Single {
                build_id: Some(501),
                build_url: None,
                owner: None,
                ppa: Some("jdoe/test".into()),
                distro: "ubuntu".into(),
            },
            output_dir: dir.path().to_path_buf(),
            include_upload_logs: true,
        },
        lpcli::download::ProgressMode::None,
        |_| Ok(()),
    )
    .await
    .unwrap();
    build_logs_result(&executed).unwrap();

    assert_eq!(
        std::fs::read(dir.path().join("build-501_build.log")).unwrap(),
        b"existing-log"
    );
    assert_eq!(
        std::fs::read(dir.path().join("build-501_build-2.log")).unwrap(),
        b"new-build-log"
    );
    assert_eq!(
        std::fs::read(dir.path().join("build-501_upload_build.log")).unwrap(),
        b"new-upload-log"
    );

    // Unsafe URL with credentials, query, and bidi control characters must be redacted in report.
    let b2_mock = mock_get_json(&server, "/~jdoe/+archive/ubuntu/test/+build/502", &b2).await;
    let executed_bad = execute_build_logs(
        &client,
        &BuildLogsRequest {
            target: BuildTarget::Single {
                build_id: Some(502),
                build_url: None,
                owner: None,
                ppa: Some("jdoe/test".into()),
                distro: "ubuntu".into(),
            },
            output_dir: dir.path().to_path_buf(),
            include_upload_logs: false,
        },
        lpcli::download::ProgressMode::None,
        |_| Ok(()),
    )
    .await
    .unwrap();
    let bad_report = build_logs_report(&executed_bad);
    let dl_json = &bad_report.json["lpcli"]["downloads"][0];
    let shown_name = dl_json["filename"].as_str().unwrap();
    assert!(!shown_name.contains("supersecret"), "{shown_name}");
    assert!(!shown_name.contains("tok=abc"), "{shown_name}");
    assert!(!shown_name.contains('\u{202E}'), "{shown_name}");

    // `unique_backup_path` distinguishes upload_log and skips dangling symlinks.
    #[cfg(feature = "authentication")]
    {
        let mut used = std::collections::HashSet::new();
        let p_build = unique_backup_path(
            dir.path(),
            Some("700"),
            "build_log",
            false,
            "log.txt.gz",
            &mut used,
        );
        let p_upload = unique_backup_path(
            dir.path(),
            Some("700"),
            "upload_log",
            false,
            "log.txt.gz",
            &mut used,
        );
        assert_eq!(p_build.file_name().unwrap(), "build-700_log.txt.gz");
        assert_eq!(p_upload.file_name().unwrap(), "build-700_upload_log.txt.gz");

        let mut forced_used = std::collections::HashSet::new();
        let p_forced = unique_backup_path(
            dir.path(),
            Some("700"),
            "upload_log",
            true,
            "log.txt.gz",
            &mut forced_used,
        );
        assert_eq!(p_forced.file_name().unwrap(), "build-700_upload_log.txt.gz");

        #[cfg(unix)]
        {
            let mut sym_used = std::collections::HashSet::new();
            std::os::unix::fs::symlink(
                dir.path().join("missing"),
                dir.path().join("build-701_log.txt.gz"),
            )
            .unwrap();
            let p_sym = unique_backup_path(
                dir.path(),
                Some("701"),
                "build_log",
                false,
                "log.txt.gz",
                &mut sym_used,
            );
            assert_eq!(p_sym.file_name().unwrap(), "build-701_log-2.txt.gz");
        }
    }

    b1_mock.assert_async().await;
    b2_mock.assert_async().await;
    log_a.assert_async().await;
    log_b.assert_async().await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn retry_save_logs_partial_exit_7_when_retry_post_fails_after_local_backup() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let dir = tempfile::tempdir().unwrap();

    let b = rebase(
        ppa_build_json(
            601,
            "noble",
            "amd64",
            "Failed to build",
            true,
            Some("/+files/b601.txt.gz"),
        ),
        &base,
    );
    let get_b = mock_get_json(&server, "/~jdoe/+archive/ubuntu/test/+build/601", &b).await;
    let log_b = server
        .mock_async(|when, then| {
            when.method(GET).path("/+files/b601.txt.gz");
            then.status(200).body(b"backed-up-before-403");
        })
        .await;
    let post_forbidden = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/~jdoe/+archive/ubuntu/test/+build/601");
            then.status(403).body("not allowed");
        })
        .await;

    let client = mock_read_client(&server, true);
    let outcome = execute_build_retry(
        &client,
        false,
        &BuildRetryRequest {
            target: BuildTarget::Single {
                build_id: Some(601),
                build_url: None,
                owner: None,
                ppa: Some("jdoe/test".into()),
                distro: "ubuntu".into(),
            },
            dry_run: false,
            yes: true,
            save_logs: Some(dir.path().to_path_buf()),
        },
        |_| unreachable!(),
    )
    .await
    .unwrap();

    assert!(
        matches!(outcome.result, Err(LpError::Partial(_))),
        "local log backup + failed retry POST must yield Partial (exit 7): {:?}",
        outcome.result
    );
    assert_eq!(
        outcome.report.json["lpcli"]["saved_logs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        outcome.report.json["lpcli"]["failures"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        std::fs::read(dir.path().join("build-601_b601.txt.gz")).unwrap(),
        b"backed-up-before-403"
    );

    get_b.assert_async().await;
    log_b.assert_async().await;
    post_forbidden.assert_async().await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn fallback_build_resolution_deduplicates_and_package_builds_filters_pocket() {
    let server = MockServer::start_async().await;
    let base = server.base_url();

    let pub1 = json!({
        "self_link": format!("{base}/ubuntu/+archive/primary/+sourcepub/10"),
        "source_package_name": "mutter",
        "source_package_version": "50.1-1",
        "status": "Superseded",
        "pocket": "Updates",
        "distro_series_link": format!("{base}/ubuntu/noble"),
    });
    let pub2 = json!({
        "self_link": format!("{base}/ubuntu/+archive/primary/+sourcepub/11"),
        "source_package_name": "mutter",
        "source_package_version": "50.1-1",
        "status": "Published",
        "pocket": "Updates",
        "distro_series_link": format!("{base}/ubuntu/noble"),
    });

    let mut dup_build = rebase(
        ppa_build_json(701, "noble", "amd64", "Failed to build", true, None),
        &base,
    );
    dup_build["self_link"] = json!(format!("{base}/ubuntu/+archive/primary/+build/701"));
    dup_build["pocket"] = json!("Updates");

    let mut wrong_pocket_build = rebase(
        ppa_build_json(702, "noble", "amd64", "Failed to build", false, None),
        &base,
    );
    wrong_pocket_build["self_link"] = json!(format!("{base}/ubuntu/+archive/primary/+build/702"));
    wrong_pocket_build["pocket"] = json!("Release");

    let sources_mock = mock_get_json_when(
        &server,
        "/ubuntu/+archive/primary",
        |when| {
            when.query_param("ws.op", "getPublishedSources")
                .query_param("pocket", "Updates")
        },
        &json!({"start": 0, "entries": [pub1, pub2]}),
    )
    .await;

    let builds_pub1 = mock_get_json_when(
        &server,
        "/ubuntu/+archive/primary/+sourcepub/10",
        |when| when.query_param("ws.op", "getBuilds"),
        &json!({"start": 0, "entries": [dup_build, wrong_pocket_build]}),
    )
    .await;
    let builds_pub2 = mock_get_json_when(
        &server,
        "/ubuntu/+archive/primary/+sourcepub/11",
        |when| when.query_param("ws.op", "getBuilds"),
        &json!({"start": 0, "entries": [dup_build]}),
    )
    .await;

    let post_701 = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/ubuntu/+archive/primary/+build/701")
                .form_urlencoded_tuple("ws.op", "retry");
            then.status(200);
        })
        .await;
    let mut retried_701 = dup_build.clone();
    retried_701["buildstate"] = json!("Needs building");
    retried_701["can_be_retried"] = json!(false);
    let readback_701 =
        mock_get_json(&server, "/ubuntu/+archive/primary/+build/701", &retried_701).await;

    let client = mock_read_client(&server, true);
    let outcome = execute_build_retry(
        &client,
        false,
        &BuildRetryRequest {
            target: BuildTarget::Filter(BuildFilterRequest {
                owner: None,
                ppa: None,
                name: Some("mutter".into()),
                version: None,
                series: Some("noble".into()),
                arch: Vec::new(),
                state: vec!["Failed to build".into()],
                exclude_state: Vec::new(),
                pocket: Some(ubuntu_info_rust::Pocket::Updates),
                distro: "ubuntu".into(),
                limit: 30,
            }),
            dry_run: false,
            yes: true,
            save_logs: None,
        },
        |_| unreachable!(),
    )
    .await
    .unwrap();
    outcome.result.unwrap();
    assert_eq!(outcome.retried_links.len(), 1);

    // `package_builds` must also filter out `Release` builds when `--pocket updates` is requested.
    let list_report = package_builds(
        &client,
        &PackageBuildsRequest {
            owner: None,
            ppa: None,
            name: Some("mutter".into()),
            version: None,
            series: Some("noble".into()),
            arch: Vec::new(),
            state: Vec::new(),
            exclude_state: Vec::new(),
            pocket: Some(ubuntu_info_rust::Pocket::Updates),
            distro: "ubuntu".into(),
            limit: 30,
        },
    )
    .await
    .unwrap();
    let visible_ids: Vec<&str> = list_report.json["builds"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["self_link"].as_str())
        .collect();
    assert!(
        visible_ids.iter().all(|s| s.ends_with("/+build/701")),
        "unexpected Release build included: {visible_ids:?}"
    );

    sources_mock.assert_calls_async(2).await;
    builds_pub1.assert_calls_async(2).await;
    builds_pub2.assert_calls_async(2).await;
    post_701.assert_async().await;
    readback_701.assert_async().await;
}
