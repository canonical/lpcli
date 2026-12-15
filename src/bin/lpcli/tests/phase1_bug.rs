//! Phase 1 CLI tests for bug commands.
//!
//! Each test parses a real command line, runs it against a mock Launchpad
//! with [`bug_outcome`], and renders the result in the requested mode. JSON
//! snapshots replace the mock-server URL with `[server]` and redact
//! timestamps.

#[allow(unused_imports)]
use super::*;

use super::mock_support::{LP, mock_get_json, mock_get_json_when};
#[cfg(feature = "authentication")]
use httpmock::Method::{DELETE, PATCH, POST};
#[cfg(feature = "authentication")]
use httpmock::Mock;
use httpmock::{Method::GET, MockServer};
use lpcli::error::{ErrorKind, LpError};

const TIMESTAMP_KEYS: [&str; 6] = [
    "date_created",
    "date_last_updated",
    "date_deleted",
    "date_last_checked",
    "date_last_changed",
    "date_last_message",
];

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

fn bug_command(argv: &[&str]) -> BugCommand {
    let cli = Cli::try_parse_from(argv).unwrap_or_else(|e| panic!("{argv:?}: {e}"));
    validate_cli(&cli).unwrap_or_else(|e| panic!("{argv:?}: {e}"));
    let Command::Bug(command) = cli.command else {
        panic!("{argv:?} is not a bug command");
    };
    command
}

async fn run(server: &MockServer, argv: &[&str]) -> lpcli::error::Result<BugOutcome> {
    let client = mock_read_client(server, true);
    bug_outcome(&client, bug_command(argv)).await
}

fn render(outcome: &BugOutcome, mode: OutputMode, quiet: bool) -> String {
    outcome.render(&Output::fixed(mode, false, 100), quiet)
}

/// The JSON output, with the mock-server URL replaced by `[server]`.
fn json_output(server: &MockServer, outcome: &BugOutcome) -> serde_json::Value {
    let rendered = render(outcome, OutputMode::Json, false);
    serde_json::from_str(&rendered.replace(&server.base_url(), "[server]"))
        .expect("json output must always parse")
}

fn assert_json(name: &str, value: &serde_json::Value) {
    let mut settings = insta::Settings::clone_current();
    for key in TIMESTAMP_KEYS {
        settings.add_dynamic_redaction(&format!(".**.{key}"), |value, _| {
            if value.as_str().is_some() {
                insta::internals::Content::from("[timestamp]")
            } else {
                value
            }
        });
    }
    settings.bind(|| insta::assert_json_snapshot!(name, value));
}

fn assert_tsv(server: &MockServer, name: &str, outcome: &BugOutcome, records: usize) {
    let rendered = render(outcome, OutputMode::Tsv, false);
    crate::output::tests::assert_tsv_invariants(&rendered, records);
    let redacted: String = rendered
        .replace(&server.base_url(), "[server]")
        .lines()
        .map(|line| {
            let fields: Vec<&str> = line
                .split('\t')
                .map(|field| match field.parse::<jiff::Timestamp>() {
                    Ok(_) => "[timestamp]",
                    Err(_) => field,
                })
                .collect();
            fields.join("\t") + "\n"
        })
        .collect();
    insta::assert_snapshot!(name, redacted);
}

fn collection(entries: Vec<serde_json::Value>) -> serde_json::Value {
    serde_json::json!({"total_size": entries.len(), "start": 0, "entries": entries})
}

// ---------------------------------------------------------------------------
// Fixtures: Launchpad entries, including attributes lpcli does not model
// ---------------------------------------------------------------------------

fn bug_json(base: &str, tags: &[&str]) -> serde_json::Value {
    serde_json::json!({
        "self_link": format!("{base}/bugs/42"),
        "web_link": "https://bugs.launchpad.net/bugs/42",
        "resource_type_link": format!("{base}/#bug"),
        "http_etag": "\"bug-etag\"",
        "id": 42,
        "title": "curl crashes on \"quoted\" URLs",
        "description": "Steps:\n1. curl 'http://x'\n2. crash",
        "tags": tags,
        "information_type": "Public",
        "heat": 12,
        "users_affected_count": 3,
        "owner_link": format!("{base}/~reporter"),
        "duplicate_of_link": null,
        "date_created": "2026-01-02T03:04:05.678901+00:00",
        "date_last_updated": "2026-02-03T04:05:06.789012+00:00",
        "bug_tasks_collection_link": format!("{base}/bugs/42/bug_tasks"),
    })
}

/// A bug task on `curl` in `series` (`None` for the distribution task).
fn task_json(base: &str, series: Option<&str>, status: &str) -> serde_json::Value {
    let path = match series {
        Some(series) => format!("ubuntu/{series}/+source/curl"),
        None => "ubuntu/+source/curl".to_string(),
    };
    let display = match series {
        Some(series) => format!("curl (Ubuntu {series})"),
        None => "curl (Ubuntu)".to_string(),
    };
    serde_json::json!({
        "self_link": format!("{base}/{path}/+bug/42"),
        "web_link": format!("https://bugs.launchpad.net/{path}/+bug/42"),
        "resource_type_link": format!("{base}/#bug_task"),
        "http_etag": "\"task-etag\"",
        "bug_link": format!("{base}/bugs/42"),
        "title": "Bug #42 in curl: \"crash\"",
        "status": status,
        "importance": "Medium",
        "assignee_link": null,
        "bug_target_display_name": display,
        "bug_target_name": display,
        "target_link": format!("{LP}/{path}"),
        "bug_watch_link": null,
        "milestone_link": null,
        "is_complete": false,
        "date_created": "2026-01-02T03:04:05.678901+00:00",
        "date_fix_released": null,
    })
}

fn attachment_json(base: &str, id: u64, data: bool) -> serde_json::Value {
    serde_json::json!({
        "self_link": format!("{base}/bugs/42/+attachment/{id}"),
        "web_link": format!("https://bugs.launchpad.net/bugs/42/+attachment/{id}"),
        "resource_type_link": format!("{base}/#bug_attachment"),
        "http_etag": "\"attachment-etag\"",
        "title": format!("trace-{id}.txt"),
        "type": if id == 1 { "Patch" } else { "Unspecified" },
        "bug_link": format!("{base}/bugs/42"),
        "data_link": if data { serde_json::json!(format!("{base}/bugs/42/+attachment/{id}/data")) } else { serde_json::Value::Null },
        "message_link": format!("{base}/bugs/42/comments/1"),
    })
}

fn message_json(base: &str, index: u64, content: &str, deleted: bool) -> serde_json::Value {
    serde_json::json!({
        "self_link": format!("{base}/bugs/42/comments/{index}"),
        "web_link": format!("https://bugs.launchpad.net/bugs/42/comments/{index}"),
        "resource_type_link": format!("{base}/#message"),
        "http_etag": "\"message-etag\"",
        "subject": "Re: curl crashes",
        "content": content,
        "owner_link": format!("{base}/~commenter"),
        "parent_link": null,
        "bug_attachments_collection_link": format!("{base}/bugs/42/comments/{index}/bug_attachments"),
        "date_created": "2026-01-03T00:00:00+00:00",
        "date_deleted": if deleted { serde_json::json!("2026-01-04T00:00:00+00:00") } else { serde_json::Value::Null },
        "date_last_edited": null,
    })
}

fn subscription_json(base: &str, person: &str) -> serde_json::Value {
    serde_json::json!({
        "self_link": format!("{base}/bugs/42/+subscription/{person}"),
        "web_link": format!("https://bugs.launchpad.net/bugs/42/+subscription/{person}"),
        "resource_type_link": format!("{base}/#bug_subscription"),
        "http_etag": "\"subscription-etag\"",
        "bug_link": format!("{base}/bugs/42"),
        "person_link": format!("{base}/~{person}"),
        "subscribed_by_link": format!("{base}/~reporter"),
        "date_created": "2026-01-05T00:00:00+00:00",
    })
}

fn watch_json(base: &str, id: u64, remote_bug: &str) -> serde_json::Value {
    serde_json::json!({
        "self_link": format!("{base}/bugs/42/+watch/{id}"),
        "web_link": format!("https://bugs.launchpad.net/bugs/42/+watch/{id}"),
        "resource_type_link": format!("{base}/#bug_watch"),
        "http_etag": "\"watch-etag\"",
        "bug_link": format!("{base}/bugs/42"),
        "bug_tracker_link": format!("{base}/bugs/bugtrackers/debbugs"),
        "remote_bug": remote_bug,
        "remote_status": "open",
        "remote_importance": null,
        "title": format!("Debian Bug tracker #{remote_bug}"),
        "url": format!("https://bugs.debian.org/cgi-bin/bugreport.cgi?bug={remote_bug}"),
        "owner_link": format!("{base}/~reporter"),
        "last_error_type": null,
        "date_created": "2026-01-06T00:00:00+00:00",
        "date_last_checked": null,
        "date_last_changed": null,
    })
}

// ---------------------------------------------------------------------------
// Output support
// ---------------------------------------------------------------------------

const READS: [&str; 8] = [
    "show -b 42",
    "tasks -b 42",
    "search --target ubuntu",
    "comments -b 42",
    "subscriptions -b 42",
    "attachments -b 42",
    "watches -b 42",
    "remote-bug-trackers",
];

#[cfg(feature = "authentication")]
const MUTATIONS: [&str; 17] = [
    "add-comment -b 42 -m hi",
    "delete-comment -b 42 -c 1",
    "create -T title -d description",
    "set-description -b 42 -d text",
    "mark-duplicate -b 42 --duplicate-of 43",
    "unmark-duplicate -b 42",
    "set-status -b 42 --all-targets --all-series -s confirmed",
    "set-importance -b 42 -t curl --no-series -i high",
    "set-assignee -b 42 --many-targets curl --series noble -n someone",
    "subscribe -b 42 -n someone",
    "unsubscribe -b 42 -n someone",
    "add-task -b 42 -p curl --many-series noble,jammy",
    "delete-task -b 42 -p curl",
    "tag -b 42 --add-tag foo",
    "link-remote -b 42 --github canonical/apport#658",
    "unlink-remote -b 42",
    "tracker create --base-url https://github.com/canonical/apport/issues",
];

fn argv(format: &str, args: &str) -> Vec<String> {
    let mut argv: Vec<String> = ["lpcli", "--format", format, "bug"]
        .into_iter()
        .map(str::to_string)
        .collect();
    argv.extend(shlex::split(args).unwrap());
    argv
}

#[test]
fn every_bug_read_and_mutation_accepts_json() {
    for args in READS {
        let cli = Cli::try_parse_from(argv("json", args)).unwrap();
        validate_cli(&cli).unwrap_or_else(|e| panic!("{args}: {e}"));
    }
    #[cfg(feature = "authentication")]
    for args in MUTATIONS {
        let cli = Cli::try_parse_from(argv("json", args)).unwrap();
        validate_cli(&cli).unwrap_or_else(|e| panic!("{args}: {e}"));
    }
}

#[test]
fn tsv_is_only_available_for_list_reads() {
    for args in READS.iter().filter(|args| !args.starts_with("show")) {
        let cli = Cli::try_parse_from(argv("tsv", args)).unwrap();
        validate_cli(&cli).unwrap_or_else(|e| panic!("{args}: {e}"));
    }
    let cli = Cli::try_parse_from(argv("tsv", "show -b 42")).unwrap();
    let error = validate_cli(&cli).expect_err("show -b 42");
    assert_eq!(error.exit_code(), 2);
    assert!(error.to_string().contains("--format tsv"));
    #[cfg(feature = "authentication")]
    for args in MUTATIONS {
        let cli = Cli::try_parse_from(argv("tsv", args)).unwrap();
        let error = validate_cli(&cli).expect_err(args);
        assert_eq!(error.exit_code(), 2, "{args}");
        assert!(error.to_string().contains("--format tsv"), "{args}");
    }
}

#[cfg(feature = "authentication")]
#[test]
fn quiet_is_accepted_for_bug_mutations_only() {
    for args in MUTATIONS {
        let mut full = argv("json", args);
        full.push("--quiet".into());
        validate_cli(&Cli::try_parse_from(&full).unwrap())
            .unwrap_or_else(|e| panic!("{args}: {e}"));
    }
    for args in READS {
        let mut full = argv("json", args);
        full.push("--quiet".into());
        let error = validate_cli(&Cli::try_parse_from(&full).unwrap()).expect_err(args);
        assert_eq!(error.exit_code(), 2, "{args}");
    }
}

// ---------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------

#[tokio::test]
async fn show_json_combines_unmodified_launchpad_members() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let bug = bug_json(&base, &["crash", "noble"]);
    let tasks = collection(vec![
        task_json(&base, None, "Confirmed"),
        task_json(&base, Some("noble"), "In Progress"),
    ]);
    let attachments = collection(vec![
        attachment_json(&base, 1, true),
        attachment_json(&base, 2, false),
    ]);
    let mocks = [
        mock_get_json(&server, "/bugs/42", &bug).await,
        mock_get_json(&server, "/bugs/42/bug_tasks", &tasks).await,
        mock_get_json(&server, "/bugs/42/attachments", &attachments).await,
        server
            .mock_async(|when, then| {
                when.method(GET).path("/bugs/42/+attachment/1/data");
                then.status(303)
                    .header("location", "https://launchpadlibrarian.net/1/trace-1.txt");
            })
            .await,
    ];

    let outcome = run(&server, &["lpcli", "bug", "show", "-b", "42"])
        .await
        .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered["bug"], bug, "the bug entry must be unmodified");
    assert_eq!(rendered["bug_tasks"], tasks);
    assert_eq!(rendered["attachments"], attachments);
    assert_eq!(
        rendered["lpcli"]["attachment_download_urls"][0]["download_url"],
        "https://launchpadlibrarian.net/1/trace-1.txt"
    );
    assert!(rendered["lpcli"]["attachment_download_urls"][1]["download_url"].is_null());
    assert_json("bug_show_json", &json_output(&server, &outcome));

    let rich = render(&outcome, OutputMode::Rich, false);
    assert!(
        rich.contains("Bug #42") && rich.contains("trace-1.txt"),
        "{rich}"
    );
    for mock in mocks {
        mock.assert_calls_async(1).await;
    }
}

#[tokio::test]
async fn show_displays_duplicate_state() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let mut bug = bug_json(&base, &[]);
    bug["duplicate_of_link"] = serde_json::json!(format!("{base}/bugs/43"));
    bug["number_of_duplicates"] = serde_json::json!(2);
    mock_get_json(&server, "/bugs/42", &bug).await;
    mock_get_json(
        &server,
        "/bugs/42/bug_tasks",
        &collection(vec![task_json(&base, None, "New")]),
    )
    .await;
    mock_get_json(&server, "/bugs/42/attachments", &collection(vec![])).await;

    let outcome = run(&server, &["lpcli", "bug", "show", "-b", "42"])
        .await
        .unwrap();
    let rich = render(&outcome, OutputMode::Rich, false);
    assert!(
        rich.contains("Duplicate of") && rich.contains("https://bugs.launchpad.net/bugs/43"),
        "{rich}"
    );
    assert!(
        rich.contains("Duplicates") && rich.contains("2 bug(s)"),
        "{rich}"
    );
    let plain = render(&outcome, OutputMode::Plain, false);
    assert!(
        plain.contains("Duplicate of: https://bugs.launchpad.net/bugs/43\n"),
        "{plain}"
    );
    assert!(plain.contains("Duplicates: 2 bug(s)\n"), "{plain}");

    // Zero duplicates is omitted, and a non-bug fallback link strips secrets.
    let server2 = MockServer::start_async().await;
    let base2 = server2.base_url();
    let mut bug2 = bug_json(&base2, &[]);
    bug2["duplicate_of_link"] =
        serde_json::json!("https://user:pwsecret@example.invalid/other/99?token=toksecret#frag");
    bug2["number_of_duplicates"] = serde_json::json!(0);
    mock_get_json(&server2, "/bugs/42", &bug2).await;
    mock_get_json(
        &server2,
        "/bugs/42/bug_tasks",
        &collection(vec![task_json(&base2, None, "New")]),
    )
    .await;
    mock_get_json(&server2, "/bugs/42/attachments", &collection(vec![])).await;

    let outcome2 = run(&server2, &["lpcli", "bug", "show", "-b", "42"])
        .await
        .unwrap();
    let plain2 = render(&outcome2, OutputMode::Plain, false);
    assert!(!plain2.contains("Duplicates:"), "{plain2}");
    assert!(
        plain2.contains("Duplicate of: https://example.invalid/other/99\n"),
        "{plain2}"
    );
    assert!(!plain2.contains("pwsecret"), "{plain2}");
    assert!(!plain2.contains("toksecret"), "{plain2}");
    assert!(!plain2.contains("frag"), "{plain2}");
}

#[tokio::test]
async fn show_fields_select_launchpad_attributes_in_each_member() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    mock_get_json(&server, "/bugs/42", &bug_json(&base, &[])).await;
    mock_get_json(
        &server,
        "/bugs/42/bug_tasks",
        &collection(vec![task_json(&base, None, "New")]),
    )
    .await;
    mock_get_json(&server, "/bugs/42/attachments", &collection(vec![])).await;

    let outcome = run(&server, &["lpcli", "bug", "show", "-b", "42"])
        .await
        .unwrap();
    let output = Output::fixed(OutputMode::Json, false, 100).with_fields(&["title", "status"]);
    let value: serde_json::Value = serde_json::from_str(&outcome.render(&output, false)).unwrap();
    assert_eq!(
        value,
        serde_json::json!({
            "bug": {"title": "curl crashes on \"quoted\" URLs"},
            "bug_tasks": {"total_size": 1, "start": 0, "entries": [
                {"title": "Bug #42 in curl: \"crash\"", "status": "New"},
            ]},
            "attachments": {"total_size": 0, "start": 0, "entries": []},
            "lpcli": {"attachment_download_urls": []},
        })
    );
}

#[tokio::test]
async fn tasks_json_is_the_launchpad_collection_and_tsv_lists_tasks() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let next = format!("{base}/bugs/42/bug_tasks?ws.start=1&ws.size=1");
    let first = task_json(&base, None, "Confirmed");
    let second = task_json(&base, Some("noble"), "Fix Released");
    let page_one = mock_get_json_when(
        &server,
        "/bugs/42/bug_tasks",
        |when| when.query_param_count(".*", ".*", 0),
        &serde_json::json!({"total_size": 2, "start": 0, "entries": [first], "next_collection_link": next}),
    )
    .await;
    let page_two = mock_get_json_when(
        &server,
        "/bugs/42/bug_tasks",
        |when| when.query_param("ws.start", "1"),
        &serde_json::json!({"total_size": 2, "start": 1, "entries": [second]}),
    )
    .await;

    let outcome = run(&server, &["lpcli", "bug", "tasks", "-b", "42"])
        .await
        .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(
        rendered,
        serde_json::json!({"total_size": 2, "start": 0, "entries": [first, second]}),
        "every page is fetched, so next_collection_link is omitted"
    );
    assert_json("bug_tasks_json", &json_output(&server, &outcome));
    assert_tsv(&server, "bug_tasks_tsv", &outcome, 2);
    page_one.assert_calls_async(1).await;
    page_two.assert_calls_async(1).await;
}

#[tokio::test]
async fn comments_json_combines_messages_and_attachments() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let messages = collection(vec![
        message_json(&base, 0, "Original\ndescription", false),
        message_json(&base, 1, "See attached\ttrace.", false),
        message_json(&base, 2, "", true),
    ]);
    let attachments = collection(vec![attachment_json(&base, 1, false)]);
    mock_get_json(&server, "/bugs/42/messages", &messages).await;
    mock_get_json(&server, "/bugs/42/attachments", &attachments).await;

    let outcome = run(&server, &["lpcli", "bug", "comments", "-b", "42"])
        .await
        .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered["messages"], messages);
    assert_eq!(rendered["attachments"], attachments);
    assert_eq!(
        rendered["lpcli"]["comment_indexes"],
        serde_json::json!([0, 1, 2]),
        "every message, deleted entries included, in collection order"
    );
    assert_json("bug_comments_json", &json_output(&server, &outcome));
    assert_tsv(&server, "bug_comments_tsv", &outcome, 3);
    let rich = render(&outcome, OutputMode::Rich, false);
    assert!(
        rich.contains("trace-1.txt") && !rich.contains("Comment #2"),
        "{rich}"
    );
}

#[tokio::test]
async fn attachments_json_keeps_resolved_urls_under_lpcli() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let attachments = collection(vec![
        attachment_json(&base, 1, true),
        attachment_json(&base, 2, false),
    ]);
    mock_get_json(&server, "/bugs/42/attachments", &attachments).await;
    let redirect = server
        .mock_async(|when, then| {
            when.method(GET).path("/bugs/42/+attachment/1/data");
            then.status(303)
                .header("location", "https://launchpadlibrarian.net/1/trace-1.txt");
        })
        .await;

    let outcome = run(&server, &["lpcli", "bug", "attachments", "-b", "42"])
        .await
        .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered["attachments"], attachments);
    assert!(
        rendered["attachments"]["entries"][0]
            .get("download_url")
            .is_none(),
        "lpcli values are never added to Launchpad entries"
    );
    assert_json("bug_attachments_json", &json_output(&server, &outcome));
    assert_tsv(&server, "bug_attachments_tsv", &outcome, 2);
    redirect.assert_calls_async(1).await;
}

#[tokio::test]
async fn attachments_empty_in_every_mode() {
    let server = MockServer::start_async().await;
    mock_get_json(&server, "/bugs/42/attachments", &collection(vec![])).await;
    let outcome = run(&server, &["lpcli", "bug", "attachments", "-b", "42"])
        .await
        .unwrap();
    assert_eq!(
        render(&outcome, OutputMode::Rich, false),
        "No attachments for bug #42.\n"
    );
    assert_eq!(
        render(&outcome, OutputMode::Tsv, false),
        "title\ttype\tdownload_url\tself_link\n"
    );
    let value: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(value["attachments"]["entries"], serde_json::json!([]));
}

#[tokio::test]
async fn subscriptions_json_is_the_launchpad_collection() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let subs = collection(vec![
        subscription_json(&base, "reporter"),
        subscription_json(&base, "ubuntu-bugs"),
    ]);
    mock_get_json(&server, "/bugs/42/subscriptions", &subs).await;

    let outcome = run(&server, &["lpcli", "bug", "subscriptions", "-b", "42"])
        .await
        .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered, subs);
    assert_json("bug_subscriptions_json", &json_output(&server, &outcome));
    assert_tsv(&server, "bug_subscriptions_tsv", &outcome, 2);
}

#[tokio::test]
async fn watches_json_reports_linked_tasks_under_lpcli() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let watches = collection(vec![
        watch_json(&base, 7, "1150409"),
        watch_json(&base, 8, "1150410"),
    ]);
    let mut linked = task_json(&base, None, "Confirmed");
    // A beta-namespace link still matches the watch by ID.
    linked["bug_watch_link"] = "https://api.launchpad.net/beta/bugs/42/+watch/7".into();
    let tasks = collection(vec![linked, task_json(&base, Some("noble"), "New")]);
    mock_get_json(&server, "/bugs/42/bug_watches", &watches).await;
    mock_get_json(&server, "/bugs/42/bug_tasks", &tasks).await;

    let outcome = run(&server, &["lpcli", "bug", "watches", "-b", "42"])
        .await
        .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered["bug_watches"], watches);
    assert_eq!(rendered["bug_tasks"], tasks);
    assert_eq!(
        rendered["lpcli"]["linked_bug_tasks"][1]["bug_task_links"],
        serde_json::json!([]),
        "an orphaned watch has no linked tasks"
    );
    assert_json("bug_watches_json", &json_output(&server, &outcome));
    assert_tsv(&server, "bug_watches_tsv", &outcome, 2);
    let rich = render(&outcome, OutputMode::Rich, false);
    assert!(
        rich.contains("orphan") && rich.contains("curl (Ubuntu)"),
        "{rich}"
    );
}

#[tokio::test]
async fn watches_task_failure_propagates_instead_of_reporting_orphans() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    mock_get_json(
        &server,
        "/bugs/42/bug_watches",
        &collection(vec![watch_json(&base, 7, "1")]),
    )
    .await;
    server
        .mock_async(|when, then| {
            when.method(GET).path("/bugs/42/bug_tasks");
            then.status(403);
        })
        .await;
    let error = run(&server, &["lpcli", "bug", "watches", "-b", "42"])
        .await
        .expect_err("a failed task read must not render orphans");
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
}

#[tokio::test]
async fn search_json_is_the_launchpad_page_through_dispatch() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let page = serde_json::json!({
        "total_size": 5,
        "start": 0,
        "entries": [task_json(&base, None, "New")],
        "next_collection_link": format!("{base}/ubuntu?ws.op=searchTasks&ws.start=1"),
    });
    mock_get_json_when(
        &server,
        "/ubuntu",
        |when| when.query_param("ws.op", "searchTasks"),
        &page,
    )
    .await;
    let outcome = run(&server, &["lpcli", "bug", "search", "--limit", "1"])
        .await
        .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered, page, "--limit keeps next_collection_link");
    assert_json("bug_search_dispatch_json", &json_output(&server, &outcome));
}

#[tokio::test]
async fn search_dispatches_repeated_and_search_only_statuses_without_duplicates() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let page = serde_json::json!({
        "total_size": 1,
        "start": 0,
        "entries": [task_json(&base, None, "Confirmed")],
    });
    let mock = mock_get_json_when(
        &server,
        "/ubuntu",
        |when| {
            when.is_true(|req| {
                req.uri().query()
                    == Some(
                        "ws.op=searchTasks&status=Confirmed&status=In+Progress&status=Incomplete+%28with+response%29&ws.size=25",
                    )
            })
        },
        &page,
    )
    .await;
    let outcome = run(
        &server,
        &[
            "lpcli",
            "bug",
            "search",
            "--status",
            "confirmed, in-progress",
            "--status",
            "Confirmed",
            "--status",
            "incomplete-with-response",
        ],
    )
    .await
    .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered, page);
    mock.assert_calls_async(1).await;
}

#[tokio::test]
async fn search_dispatches_assignee_and_maps_missing_assignee_to_not_found() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let page = serde_json::json!({
        "total_size": 1,
        "start": 0,
        "entries": [task_json(&base, None, "Triaged")],
    });
    let ok_mock = mock_get_json_when(
        &server,
        "/ubuntu",
        |when| {
            when.query_param("ws.op", "searchTasks")
                .query_param("assignee", format!("{base}/~enr0n"))
        },
        &page,
    )
    .await;
    let outcome = run(&server, &["lpcli", "bug", "search", "--assignee", "~enr0n"])
        .await
        .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered, page);
    ok_mock.assert_calls_async(1).await;

    let missing_mock = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/ubuntu")
                .query_param("ws.op", "searchTasks")
                .query_param("assignee", format!("{base}/~no-such-user"));
            then.status(400).body(format!(
                "assignee: No such object \"{base}/~no-such-user\"."
            ));
        })
        .await;
    let err = run(
        &server,
        &["lpcli", "bug", "search", "--assignee", "no-such-user"],
    )
    .await
    .unwrap_err();
    assert!(matches!(err, LpError::LocalNotFound(_)), "{err:?}");
    assert_eq!(err.exit_code(), 4);
    missing_mock.assert_calls_async(1).await;
}

#[tokio::test]
async fn remote_bug_trackers_json_through_dispatch() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let tracker = serde_json::json!({
        "self_link": format!("{base}/bugs/bugtrackers/debbugs"),
        "resource_type_link": format!("{base}/#bug_tracker"),
        "name": "debbugs",
        "title": "Debian Bug tracker",
        "bug_tracker_type": "Debbugs",
        "base_url": "https://bugs.debian.org/",
        "active": true,
    });
    mock_get_json(
        &server,
        "/bugs/bugtrackers",
        &collection(vec![tracker.clone()]),
    )
    .await;
    let outcome = run(&server, &["lpcli", "bug", "remote-bug-trackers"])
        .await
        .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered, collection(vec![tracker]));
    assert_json(
        "bug_remote_bug_trackers_dispatch_json",
        &json_output(&server, &outcome),
    );
}

// ---------------------------------------------------------------------------
// Mutations
// ---------------------------------------------------------------------------

/// Mock a PATCH of `task` that returns the task with `status`.
#[cfg(feature = "authentication")]
async fn patch_task<'a>(
    server: &'a MockServer,
    base: &str,
    series: Option<&str>,
    status: &str,
) -> Mock<'a> {
    let task = task_json(base, series, status);
    let path = task["self_link"].as_str().unwrap().replace(base, "");
    mock_support::assert_path_without_query(&path);
    server
        .mock_async(|when, then| {
            when.method(PATCH)
                .path(path.as_str())
                .json_body(serde_json::json!({"status": status}));
            then.status(200)
                .header("content-type", "application/json")
                .body(task.to_string());
        })
        .await
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn set_status_prints_updated_tasks_and_quiet_self_links() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    mock_get_json(
        &server,
        "/bugs/42/bug_tasks",
        &collection(vec![
            task_json(&base, None, "New"),
            task_json(&base, Some("noble"), "New"),
        ]),
    )
    .await;
    let patches = [
        patch_task(&server, &base, None, "Confirmed").await,
        patch_task(&server, &base, Some("noble"), "Confirmed").await,
    ];
    let argv = [
        "lpcli",
        "bug",
        "set-status",
        "-b",
        "42",
        "--all-targets",
        "--all-series",
        "-s",
        "confirmed",
    ];
    let outcome = run(&server, &argv).await.unwrap();
    assert!(outcome.error.is_none());
    assert_json("bug_set_status_json", &json_output(&server, &outcome));
    assert_eq!(
        render(&outcome, OutputMode::Json, true),
        format!("{base}/ubuntu/+source/curl/+bug/42\n{base}/ubuntu/noble/+source/curl/+bug/42\n")
    );
    assert_eq!(
        render(&outcome, OutputMode::Rich, false),
        "✓ Status updated to 'Confirmed' for 2 task(s) on bug #42.\n"
    );
    for patch in patches {
        patch.assert_calls_async(1).await;
    }
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn set_status_partial_failure_prints_both_and_exits_partial() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    mock_get_json(
        &server,
        "/bugs/42/bug_tasks",
        &collection(vec![
            task_json(&base, None, "New"),
            task_json(&base, Some("noble"), "New"),
        ]),
    )
    .await;
    patch_task(&server, &base, None, "Triaged").await;
    server
        .mock_async(|when, then| {
            when.method(PATCH)
                .path("/ubuntu/noble/+source/curl/+bug/42");
            then.status(403).body("not allowed oauth_token=abc123");
        })
        .await;
    let argv = [
        "lpcli",
        "bug",
        "set-status",
        "-b",
        "42",
        "--all-targets",
        "--all-series",
        "-s",
        "triaged",
    ];
    let outcome = run(&server, &argv).await.unwrap();

    let error = outcome
        .error
        .as_ref()
        .expect("a partial failure is an error");
    assert_eq!(error.kind(), ErrorKind::Partial);
    assert_eq!(error.exit_code(), 7);
    let message = error.to_string();
    assert!(message.contains("Updated 1 of 2"), "{message}");
    assert!(message.contains("curl (Ubuntu noble)"), "{message}");

    let json = json_output(&server, &outcome);
    assert_eq!(json["bug_tasks"]["total_size"], 1);
    assert_eq!(
        json["lpcli"]["failures"][0]["error"]["kind"],
        "permission_denied"
    );
    let failure_text = json["lpcli"]["failures"][0]["error"]["message"]
        .as_str()
        .unwrap();
    assert!(
        !failure_text.contains("abc123"),
        "secrets must be redacted: {failure_text}"
    );
    assert_json("bug_set_status_partial_json", &json);

    assert_eq!(
        render(&outcome, OutputMode::Json, true),
        format!("{base}/ubuntu/+source/curl/+bug/42\n"),
        "--quiet prints only what succeeded"
    );
    let output = Output::fixed(OutputMode::Plain, false, 100);
    assert!(
        outcome
            .render_warnings(&output)
            .contains("Failed: set_status")
    );
    let json_output = Output::fixed(OutputMode::Json, false, 100);
    assert_eq!(
        outcome.render_warnings(&json_output),
        "",
        "JSON reports failures inline"
    );
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn set_importance_total_failure_keeps_the_original_error() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    mock_get_json(
        &server,
        "/bugs/42/bug_tasks",
        &collection(vec![task_json(&base, Some("noble"), "New")]),
    )
    .await;
    server
        .mock_async(|when, then| {
            when.method(PATCH)
                .path("/ubuntu/noble/+source/curl/+bug/42");
            then.status(401);
        })
        .await;
    let argv = [
        "lpcli",
        "bug",
        "set-importance",
        "-b",
        "42",
        "-t",
        "curl",
        "--series",
        "noble",
        "-i",
        "high",
    ];
    let outcome = run(&server, &argv).await.unwrap();
    let error = outcome.error.as_ref().unwrap();
    assert_eq!(
        error.kind(),
        ErrorKind::NotAuthenticated,
        "nothing was changed"
    );
    assert_eq!(render(&outcome, OutputMode::Json, false), "");
    assert_eq!(render(&outcome, OutputMode::Json, true), "");
    let output = Output::fixed(OutputMode::Rich, false, 100);
    assert_eq!(
        outcome.render_warnings(&output),
        "",
        "the error itself reports the failure"
    );
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn add_comment_prints_the_created_message_and_quiet_self_link() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let message = message_json(&base, 3, "Thanks!", false);
    let post = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/bugs/42")
                .form_urlencoded_tuple("ws.op", "newMessage")
                .form_urlencoded_tuple("content", "Thanks!");
            then.status(201)
                .header("location", format!("{base}/bugs/42/comments/3"));
        })
        .await;
    let read_back = mock_get_json(&server, "/bugs/42/comments/3", &message).await;

    let outcome = run(
        &server,
        &["lpcli", "bug", "add-comment", "-b", "42", "-m", "Thanks!"],
    )
    .await
    .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered, message, "the read-back entry, unmodified");
    assert_json("bug_add_comment_json", &json_output(&server, &outcome));
    assert_eq!(
        render(&outcome, OutputMode::Rich, true),
        format!("{base}/bugs/42/comments/3\n")
    );
    post.assert_calls_async(1).await;
    read_back.assert_calls_async(1).await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn add_comment_without_location_is_partial() {
    let server = MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.method(POST).path("/bugs/42");
            then.status(201);
        })
        .await;
    let error = run(
        &server,
        &["lpcli", "bug", "add-comment", "-b", "42", "-m", "hi"],
    )
    .await
    .expect_err("an unconfirmed comment must not look like success");
    assert_eq!(error.exit_code(), 7, "{error}");
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn add_comment_message_file_posts_the_file_text_verbatim() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let text = "It's fixed: \"quoted\" and multi-line.\n\nSecond paragraph.\n";
    let message = message_json(&base, 3, text, false);
    let post = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/bugs/42")
                .form_urlencoded_tuple("ws.op", "newMessage")
                .form_urlencoded_tuple("content", text);
            then.status(201)
                .header("location", format!("{base}/bugs/42/comments/3"));
        })
        .await;
    let read_back = mock_get_json(&server, "/bugs/42/comments/3", &message).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("comment.txt");
    std::fs::write(&path, text).unwrap();

    let outcome = run(
        &server,
        &[
            "lpcli",
            "bug",
            "add-comment",
            "-b",
            "42",
            "--message-file",
            path.to_str().unwrap(),
        ],
    )
    .await
    .unwrap();

    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered, message, "the read-back entry, unmodified");
    assert_json(
        "bug_add_comment_message_file_json",
        &json_output(&server, &outcome),
    );
    post.assert_calls_async(1).await;
    read_back.assert_calls_async(1).await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn edit_comment_updates_in_place_and_prints_the_message() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let messages = collection(vec![
        message_json(&base, 0, "Original\ndescription", false),
        message_json(&base, 1, "It's fixed.", false),
        message_json(&base, 2, "", true),
    ]);
    let list = mock_get_json(&server, "/bugs/42/messages", &messages).await;
    let updated = message_json(&base, 1, "It is fixed.", false);
    let text = "It is fixed.\n";
    let edit = server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/bugs/42/comments/1")
                .form_urlencoded_tuple("ws.op", "editContent")
                .form_urlencoded_tuple("new_content", text);
            then.status(200);
        })
        .await;
    let read_back = mock_get_json(&server, "/bugs/42/comments/1", &updated).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("comment.txt");
    std::fs::write(&path, text).unwrap();

    let outcome = run(
        &server,
        &[
            "lpcli",
            "bug",
            "edit-comment",
            "-b",
            "42",
            "--comment-index",
            "1",
            "--message-file",
            path.to_str().unwrap(),
        ],
    )
    .await
    .unwrap();

    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered, updated, "the updated entry, unmodified");
    assert_json("bug_edit_comment_json", &json_output(&server, &outcome));
    assert_eq!(
        render(&outcome, OutputMode::Rich, true),
        format!("{base}/bugs/42/comments/1\n")
    );
    let rich = render(&outcome, OutputMode::Rich, false);
    assert!(rich.contains("Comment #1 updated on bug #42."), "{rich}");
    list.assert_calls_async(1).await;
    edit.assert_calls_async(1).await;
    read_back.assert_calls_async(1).await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn edit_comment_deleted_comment_is_refused() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let messages = collection(vec![
        message_json(&base, 0, "Original\ndescription", false),
        message_json(&base, 1, "", true),
    ]);
    let list = mock_get_json(&server, "/bugs/42/messages", &messages).await;
    let edit_never = mock_support::mock_never(&server, POST, "/bugs/42/comments/1").await;

    let error = run(
        &server,
        &[
            "lpcli",
            "bug",
            "edit-comment",
            "-b",
            "42",
            "-c",
            "1",
            "-m",
            "fixed",
        ],
    )
    .await
    .expect_err("a deleted comment cannot be edited");
    assert_eq!(error.exit_code(), 4, "{error}");
    assert!(
        error.to_string().contains("deleted and cannot be edited"),
        "{error}"
    );
    list.assert_calls_async(1).await;
    edit_never.assert_calls_async(0).await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn add_comment_allows_empty_message_with_attachment() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let attachment = serde_json::json!({
        "self_link": format!("{base}/bugs/42/+attachment/9"),
        "title": "patch.diff",
        "type": "Patch",
        "bug_link": format!("{base}/bugs/42"),
        "data_link": format!("{base}/bugs/42/+attachment/9/data"),
        "message_link": format!("{base}/bugs/42/comments/4"),
        "web_link": "https://bugs.launchpad.net/bugs/42/+attachment/9",
    });
    let post = server
        .mock_async(|when, then| {
            when.method(POST).path("/bugs/42");
            then.status(201)
                .header("location", format!("{base}/bugs/42/+attachment/9"));
        })
        .await;
    let read_back = mock_get_json(&server, "/bugs/42/+attachment/9", &attachment).await;

    let dir = tempfile::tempdir().unwrap();
    let patch_path = dir.path().join("patch.diff");
    std::fs::write(&patch_path, b"diff --git a/a b/a\n").unwrap();

    let outcome = run(
        &server,
        &[
            "lpcli",
            "bug",
            "add-comment",
            "-b",
            "42",
            "-m",
            "",
            "--attachment-file",
            patch_path.to_str().unwrap(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(
        render(&outcome, OutputMode::Rich, true),
        format!("{base}/bugs/42/+attachment/9\n")
    );
    post.assert_calls_async(1).await;
    read_back.assert_calls_async(1).await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn tag_prints_the_updated_bug_entry() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    mock_get_json(&server, "/bugs/42", &bug_json(&base, &["crash"])).await;
    let updated = bug_json(&base, &["crash", "regression"]);
    let patch = server
        .mock_async(|when, then| {
            when.method(PATCH)
                .path("/bugs/42")
                .json_body(serde_json::json!({"tags": ["crash", "regression"]}));
            then.status(200)
                .header("content-type", "application/json")
                .body(updated.to_string());
        })
        .await;
    let outcome = run(
        &server,
        &["lpcli", "bug", "tag", "-b", "42", "--add-tag", "regression"],
    )
    .await
    .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered, updated);
    assert_eq!(
        render(&outcome, OutputMode::Json, true),
        format!("{base}/bugs/42\n")
    );
    patch.assert_calls_async(1).await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn mark_duplicate_patches_the_link_and_prints_the_updated_bug() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let mut updated = bug_json(&base, &[]);
    updated["duplicate_of_link"] = serde_json::json!(format!("{base}/bugs/43"));
    let patch = server
        .mock_async(|when, then| {
            when.method(PATCH)
                .path("/bugs/42")
                .header("content-type", "application/json")
                .json_body(serde_json::json!({
                    "duplicate_of_link": format!("{base}/bugs/43"),
                }));
            then.status(200)
                .header("content-type", "application/json")
                .body(updated.to_string());
        })
        .await;

    let outcome = run(
        &server,
        &[
            "lpcli",
            "bug",
            "mark-duplicate",
            "-b",
            "42",
            "--duplicate-of",
            "43",
        ],
    )
    .await
    .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered, updated);
    assert_eq!(
        render(&outcome, OutputMode::Json, true),
        format!("{base}/bugs/42\n")
    );
    let rich = render(&outcome, OutputMode::Rich, false);
    assert!(
        rich.contains("Marked bug #42 as a duplicate of bug #43."),
        "{rich}"
    );
    assert!(
        rich.contains("https://bugs.launchpad.net/bugs/43"),
        "{rich}"
    );
    let plain = render(&outcome, OutputMode::Plain, false);
    assert!(
        plain.contains("OK: Marked bug #42 as a duplicate of bug #43."),
        "{plain}"
    );
    assert!(
        plain.contains("Duplicate of: https://bugs.launchpad.net/bugs/43\n"),
        "{plain}"
    );
    patch.assert_calls_async(1).await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn unmark_duplicate_patches_null_and_prints_the_updated_bug() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let updated = bug_json(&base, &[]);
    let patch = server
        .mock_async(|when, then| {
            when.method(PATCH)
                .path("/bugs/42")
                .header("content-type", "application/json")
                .json_body(serde_json::json!({
                    "duplicate_of_link": null,
                }));
            then.status(200)
                .header("content-type", "application/json")
                .body(updated.to_string());
        })
        .await;

    let outcome = run(&server, &["lpcli", "bug", "unmark-duplicate", "-b", "42"])
        .await
        .unwrap();
    let rendered: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(rendered, updated);
    assert_eq!(
        render(&outcome, OutputMode::Json, true),
        format!("{base}/bugs/42\n")
    );
    let rich = render(&outcome, OutputMode::Rich, false);
    assert!(
        rich.contains("Removed the duplicate marker from bug #42."),
        "{rich}"
    );
    let plain = render(&outcome, OutputMode::Plain, false);
    assert!(
        plain.contains("OK: Removed the duplicate marker from bug #42."),
        "{plain}"
    );
    patch.assert_calls_async(1).await;
}

#[cfg(feature = "authentication")]
#[test]
fn mark_duplicate_of_itself_is_a_usage_error() {
    let argv = argv("json", "mark-duplicate -b 42 --duplicate-of 42");
    let cli = Cli::try_parse_from(&argv).unwrap();
    let error = validate_cli(&cli).expect_err("a bug cannot duplicate itself");
    assert_eq!(error.exit_code(), 2, "{error}");
    assert!(error.to_string().contains("duplicate of itself"), "{error}");
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn mark_duplicate_reports_canonicalized_master_and_partial_when_link_missing() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let mut canonical = bug_json(&base, &[]);
    canonical["duplicate_of_link"] = serde_json::json!(format!("{base}/bugs/100"));
    let patch_chain = server
        .mock_async(|when, then| {
            when.method(PATCH).path("/bugs/42");
            then.status(200)
                .header("content-type", "application/json")
                .body(canonical.to_string());
        })
        .await;

    let outcome = run(
        &server,
        &[
            "lpcli",
            "bug",
            "mark-duplicate",
            "-b",
            "42",
            "--duplicate-of",
            "43",
        ],
    )
    .await
    .unwrap();
    let plain = render(&outcome, OutputMode::Plain, false);
    assert!(
        plain.contains("OK: Marked bug #42 as a duplicate of bug #100."),
        "{plain}"
    );
    assert!(
        plain.contains("Duplicate of: https://bugs.launchpad.net/bugs/100\n"),
        "{plain}"
    );
    assert!(
        plain.contains("Launchpad resolved bug #43 to canonical master bug #100."),
        "{plain}"
    );
    patch_chain.assert_calls_async(1).await;

    let bad_server = MockServer::start_async().await;
    let bad_base = bad_server.base_url();
    let missing_link = bug_json(&bad_base, &[]);
    let patch_missing = bad_server
        .mock_async(|when, then| {
            when.method(PATCH).path("/bugs/42");
            then.status(200)
                .header("content-type", "application/json")
                .body(missing_link.to_string());
        })
        .await;

    let error = run(
        &bad_server,
        &[
            "lpcli",
            "bug",
            "mark-duplicate",
            "-b",
            "42",
            "--duplicate-of",
            "43",
        ],
    )
    .await
    .expect_err("missing duplicate_of_link in 200 response must be partial");
    assert!(matches!(error, LpError::Partial(_)), "{error:?}");
    assert_eq!(error.exit_code(), 7, "{error}");
    patch_missing.assert_calls_async(1).await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn mark_and_unmark_duplicate_error_classification() {
    let cases: [(&[&str], u16, &str, ErrorKind, i32); 9] = [
        (
            &[
                "lpcli",
                "bug",
                "mark-duplicate",
                "-b",
                "42",
                "--duplicate-of",
                "43",
            ],
            401,
            "(<Bug at 0x1>, 'duplicate_of', 'launchpad.Edit')",
            ErrorKind::PermissionDenied,
            5,
        ),
        (
            &["lpcli", "bug", "unmark-duplicate", "-b", "42"],
            401,
            "Unauthorized: missing permission",
            ErrorKind::PermissionDenied,
            5,
        ),
        (
            &[
                "lpcli",
                "bug",
                "mark-duplicate",
                "-b",
                "42",
                "--duplicate-of",
                "43",
            ],
            401,
            "Expired token (abc)",
            ErrorKind::NotAuthenticated,
            3,
        ),
        (
            &["lpcli", "bug", "unmark-duplicate", "-b", "42"],
            401,
            "Unknown access token (abc).",
            ErrorKind::NotAuthenticated,
            3,
        ),
        (
            &[
                "lpcli",
                "bug",
                "mark-duplicate",
                "-b",
                "42",
                "--duplicate-of",
                "43",
            ],
            403,
            "Forbidden",
            ErrorKind::PermissionDenied,
            5,
        ),
        (
            &["lpcli", "bug", "unmark-duplicate", "-b", "42"],
            404,
            "Object not found",
            ErrorKind::NotFound,
            4,
        ),
        (
            &[
                "lpcli",
                "bug",
                "mark-duplicate",
                "-b",
                "42",
                "--duplicate-of",
                "43",
            ],
            400,
            "duplicate_of: Bug #43 does not exist or is private",
            ErrorKind::General,
            1,
        ),
        (
            &[
                "lpcli",
                "bug",
                "mark-duplicate",
                "-b",
                "42",
                "--duplicate-of",
                "43",
            ],
            200,
            "not json",
            ErrorKind::Partial,
            7,
        ),
        (
            &["lpcli", "bug", "unmark-duplicate", "-b", "42"],
            200,
            "not json",
            ErrorKind::Partial,
            7,
        ),
    ];

    for (args, status, body, expected_kind, expected_exit) in cases {
        let server = MockServer::start_async().await;
        let patch = server
            .mock_async(|when, then| {
                when.method(PATCH).path("/bugs/42");
                then.status(status).body(body);
            })
            .await;
        let error = run(&server, args).await.unwrap_err();
        assert_eq!(
            error.kind(),
            expected_kind,
            "{args:?} ({status} {body}): {error}"
        );
        assert_eq!(
            error.exit_code(),
            expected_exit,
            "{args:?} ({status} {body}): {error}"
        );
        patch.assert_calls_async(1).await;
    }
}

#[cfg(feature = "authentication")]
#[test]
fn mark_and_unmark_duplicate_reject_public_flag() {
    for args in [
        &[
            "lpcli",
            "--public",
            "bug",
            "mark-duplicate",
            "-b",
            "42",
            "--duplicate-of",
            "43",
        ][..],
        &["lpcli", "--public", "bug", "unmark-duplicate", "-b", "42"][..],
    ] {
        let cli = Cli::try_parse_from(args).unwrap();
        let error =
            validate_cli(&cli).expect_err("--public must be rejected on duplicate mutations");
        assert_eq!(error.exit_code(), 2, "{args:?}: {error}");
    }
}

#[test]
fn bug_id_from_api_link_requires_valid_bugs_path() {
    assert_eq!(
        commands::bug::bug_id_from_api_link("https://api.launchpad.net/devel/bugs/43"),
        Some(43)
    );
    assert_eq!(
        commands::bug::bug_id_from_api_link("http://127.0.0.1:8080/bugs/100/"),
        Some(100)
    );
    for invalid in [
        "https://api.launchpad.net/devel/bugs/0",
        "https://api.launchpad.net/devel/~alice/123",
        "https://api.launchpad.net/devel/ubuntu/+source/curl/+bug/42",
        "ftp://example.com/bugs/42",
        "not-a-url/bugs/42",
    ] {
        assert_eq!(
            commands::bug::bug_id_from_api_link(invalid),
            None,
            "{invalid}"
        );
    }
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn unsubscribe_has_no_entry_so_quiet_prints_nothing() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/bugs/42")
                .form_urlencoded_tuple("ws.op", "unsubscribe");
            then.status(200).body("null");
        })
        .await;
    let outcome = run(
        &server,
        &["lpcli", "bug", "unsubscribe", "-b", "42", "-n", "someone"],
    )
    .await
    .unwrap();
    assert_eq!(render(&outcome, OutputMode::Json, true), "");
    let value: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"lpcli": {
            "bug_id": 42,
            "person_link": format!("{base}/~someone"),
            "unsubscribed": true,
        }})
    );
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn add_task_partial_series_failure_reports_created_tasks() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let noble = task_json(&base, Some("noble"), "New");
    server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/bugs/42")
                .form_urlencoded_tuple("target", format!("{base}/ubuntu/noble/+source/curl"));
            then.status(201).header(
                "location",
                format!("{base}/ubuntu/noble/+source/curl/+bug/42"),
            );
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/bugs/42")
                .form_urlencoded_tuple("target", format!("{base}/ubuntu/jammy/+source/curl"));
            then.status(400)
                .body("A fix for this bug has already been requested for Jammy");
        })
        .await;
    mock_get_json(&server, "/ubuntu/noble/+source/curl/+bug/42", &noble).await;

    let argv = [
        "lpcli",
        "bug",
        "add-task",
        "-b",
        "42",
        "-p",
        "curl",
        "--many-series",
        "noble,jammy",
    ];
    let outcome = run(&server, &argv).await.unwrap();
    let error = outcome.error.as_ref().expect("one series failed");
    assert_eq!(error.exit_code(), 7);
    assert!(error.to_string().contains("Created 1 of 2"), "{error}");

    let json = json_output(&server, &outcome);
    assert_eq!(
        json["bug_tasks"]["entries"][0]["bug_target_display_name"],
        "curl (Ubuntu noble)"
    );
    assert_eq!(json["lpcli"]["failures"][0]["target"], "jammy");
    assert_json("bug_add_task_partial_json", &json);
    assert_eq!(
        render(&outcome, OutputMode::Json, true),
        format!("{base}/ubuntu/noble/+source/curl/+bug/42\n")
    );
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn delete_task_partial_failure_lists_deleted_links() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    mock_get_json(
        &server,
        "/bugs/42/bug_tasks",
        &collection(vec![
            task_json(&base, None, "New"),
            task_json(&base, Some("noble"), "New"),
        ]),
    )
    .await;
    server
        .mock_async(|when, then| {
            when.method(DELETE).path("/ubuntu/+source/curl/+bug/42");
            then.status(200);
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(DELETE)
                .path("/ubuntu/noble/+source/curl/+bug/42");
            then.status(403);
        })
        .await;
    let outcome = run(
        &server,
        &["lpcli", "bug", "delete-task", "-b", "42", "-p", "curl"],
    )
    .await
    .unwrap();
    let error = outcome.error.as_ref().unwrap();
    assert_eq!(error.exit_code(), 7);
    assert!(error.to_string().contains("Deleted 1 of 2"), "{error}");
    let json = json_output(&server, &outcome);
    assert_eq!(
        json["lpcli"]["deleted_task_links"],
        serde_json::json!(["[server]/ubuntu/+source/curl/+bug/42"])
    );
    assert_json("bug_delete_task_partial_json", &json);
    assert_eq!(
        render(&outcome, OutputMode::Json, true),
        "",
        "no entry remains"
    );
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn create_with_failed_attachment_is_partial_and_keeps_the_bug() {
    let server = MockServer::start_async().await;
    let base = server.base_url();
    let bug = bug_json(&base, &[]);
    server
        .mock_async(|when, then| {
            when.method(POST)
                .path("/bugs")
                .form_urlencoded_tuple("ws.op", "createBug");
            then.status(201)
                .header("location", format!("{base}/bugs/42"));
        })
        .await;
    mock_get_json(&server, "/bugs/42", &bug).await;
    server
        .mock_async(|when, then| {
            when.method(POST).path("/bugs/42");
            then.status(500).body("librarian unavailable");
        })
        .await;
    let argv = [
        "lpcli",
        "bug",
        "create",
        "-T",
        "title",
        "-d",
        "description",
        "-u",
        "https://example.org/log",
    ];
    let outcome = run(&server, &argv).await.unwrap();
    let error = outcome.error.as_ref().unwrap();
    assert_eq!(error.exit_code(), 7);
    assert!(error.to_string().contains("Bug #42 was created"), "{error}");
    let value: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(value["bug"], bug);
    assert!(value["attachment"].is_null());
    assert_eq!(value["lpcli"]["failures"][0]["operation"], "add_attachment");
    assert_eq!(
        render(&outcome, OutputMode::Json, true),
        format!("{base}/bugs/42\n")
    );
}

#[cfg(feature = "authentication")]
#[test]
fn total_failure_of_several_steps_lists_every_failure() {
    let failures = vec![
        BugFailure::new(
            "set_status",
            Some("a".into()),
            None,
            LpError::Api {
                status: 403,
                message: "no".into(),
            },
        ),
        BugFailure::new(
            "set_status",
            Some("b".into()),
            None,
            LpError::LocalNotFound("gone".into()),
        ),
    ];
    let json = serde_json::json!({"lpcli": {"failures": ["a", "b"]}});
    let outcome = finish_batch(
        BugOutcome::mutation(
            json.clone(),
            vec![Block::Status(
                Level::Ok,
                vec![Span::Text("Updated 0 task(s).".into())],
            )],
            Vec::new(),
        ),
        0,
        failures,
        |_| unreachable!("nothing was applied"),
    );
    assert_eq!(
        outcome.error.as_ref().unwrap().kind(),
        ErrorKind::PermissionDenied
    );
    let value: serde_json::Value =
        serde_json::from_str(&render(&outcome, OutputMode::Json, false)).unwrap();
    assert_eq!(value, json);
    assert_eq!(
        render(&outcome, OutputMode::Rich, false),
        "",
        "no misleading success line"
    );
    assert_eq!(render(&outcome, OutputMode::Json, true), "");
    let warnings = outcome.render_warnings(&Output::fixed(OutputMode::Plain, false, 100));
    assert!(
        warnings.contains("'a'") && warnings.contains("'b'"),
        "{warnings}"
    );
}

#[cfg(feature = "authentication")]
#[test]
fn quiet_links_are_terminal_safe() {
    let outcome = BugOutcome::mutation(
        serde_json::json!({}),
        Vec::new(),
        vec!["https://api.launchpad.net/devel/bugs/1\u{1b}[2J".into()],
    );
    assert_eq!(
        render(&outcome, OutputMode::Rich, true),
        "https://api.launchpad.net/devel/bugs/1\u{FFFD}[2J\n"
    );
}
