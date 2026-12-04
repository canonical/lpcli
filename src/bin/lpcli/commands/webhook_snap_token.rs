//! Webhook, snap and access-token command handlers.
//!
//! Every read prints Launchpad's JSON unchanged in `json` mode, and every
//! list also supports `tsv`. Mutations that create a Launchpad entry print
//! that entry; `delete`, `revoke`, and `issue` have no entry to print, so they
//! print an lpcli-defined object under `lpcli`.

use crate::*;

// ---------------------------------------------------------------------------
// Results
// ---------------------------------------------------------------------------

/// What a webhook, snap, or access-token command writes to stdout.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CommandResult {
    /// A read, printed in the selected output mode.
    Read(Report),
    /// A mutation, printed in the selected output mode, or with `--quiet` as
    /// just `quiet`: the resulting entry's `self_link`, the issued secret,
    /// or nothing.
    #[cfg(feature = "authentication")]
    Mutation {
        report: Report,
        quiet: Option<String>,
        sensitive: bool,
    },
}

impl CommandResult {
    /// The text written to stdout.
    #[cfg(any(test, feature = "authentication"))]
    pub(crate) fn render(&self, output: &Output, quiet: bool) -> String {
        #[cfg(not(feature = "authentication"))]
        let _ = quiet;
        match self {
            #[cfg(feature = "authentication")]
            Self::Mutation { quiet: line, .. } if quiet => line
                .as_deref()
                .map(|line| format!("{}\n", terminal_safe(line)))
                .unwrap_or_default(),
            Self::Read(report) => output.render(report),
            #[cfg(feature = "authentication")]
            Self::Mutation { report, .. } => output.render(report),
        }
    }

    pub(crate) fn print(&self, output: &Output, quiet: bool) -> lpcli::error::Result<()> {
        #[cfg(not(feature = "authentication"))]
        let _ = quiet;
        match self {
            #[cfg(feature = "authentication")]
            Self::Mutation {
                sensitive: true, ..
            } if quiet => output
                .write_raw(&self.render(output, true))
                .map_err(|err| {
                    lpcli::error::LpError::Partial(format!(
                        "Launchpad issued an access token, but writing the secret to stdout failed: {err}."
                    ))
                }),
            #[cfg(feature = "authentication")]
            Self::Mutation {
                report,
                sensitive: true,
                ..
            } => output.write_raw(&output.render(report)).map_err(|err| {
                lpcli::error::LpError::Partial(format!(
                    "Launchpad issued an access token, but writing the secret to stdout failed: {err}."
                ))
            }),
            #[cfg(feature = "authentication")]
            Self::Mutation { .. } if quiet => output.write_raw(&self.render(output, true)),
            Self::Read(report) => output.print(report),
            #[cfg(feature = "authentication")]
            Self::Mutation { report, .. } => output.print(report),
        }
    }
}

/// Replace control characters so a Launchpad value printed on its own line
/// cannot inject terminal escape sequences or split the line.
#[cfg(feature = "authentication")]
fn terminal_safe(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '\u{FFFD}' } else { c })
        .collect()
}

fn column(label: &'static str, key: &'static str) -> Column {
    Column::new(label, key)
}

fn list_report(
    noun: Noun,
    empty: &str,
    hint: Option<&str>,
    columns: Vec<Column>,
    rows: Vec<Vec<Option<String>>>,
    raw: &serde_json::Value,
) -> CommandResult {
    CommandResult::Read(Report {
        blocks: vec![Block::List {
            noun,
            empty: empty.into(),
            hint: hint.map(str::to_string),
        }],
        json: raw.clone(),
        records: Records { columns, rows },
    })
}

/// A mutation whose result is a Launchpad entry: JSON is the entry
/// unchanged, and `--quiet` prints its `self_link`.
#[cfg(feature = "authentication")]
fn entry_mutation<T>(entry: &Raw<T>, blocks: Vec<Block>) -> CommandResult {
    CommandResult::Mutation {
        quiet: entry
            .raw
            .get("self_link")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        report: Report {
            blocks,
            ..Report::json(entry.raw.clone())
        },
        sensitive: false,
    }
}

/// A mutation without a Launchpad entry: JSON is an lpcli-defined object and
/// `--quiet` prints nothing.
#[cfg(feature = "authentication")]
fn lpcli_mutation(blocks: Vec<Block>, lpcli: serde_json::Value) -> CommandResult {
    CommandResult::Mutation {
        quiet: None,
        report: Report {
            blocks,
            ..Report::json(serde_json::json!({ "lpcli": lpcli }))
        },
        sensitive: false,
    }
}

#[cfg(feature = "authentication")]
fn ok(text: &str) -> Block {
    Block::Status(Level::Ok, vec![Span::Text(text.into())])
}

// ---------------------------------------------------------------------------
// Webhook handlers
// ---------------------------------------------------------------------------

pub(crate) async fn handle_webhook(
    cmd: WebhookCommand,
    output: &Output,
    quiet: bool,
    policy: ReadAuthPolicy,
    cache_timeout: std::time::Duration,
) -> lpcli::error::Result<()> {
    let client = read_client(policy, cache_timeout)?;
    webhook_result(&client, cmd).await?.print(output, quiet)
}

pub(crate) async fn webhook_result(
    client: &LaunchpadClient,
    cmd: WebhookCommand,
) -> lpcli::error::Result<CommandResult> {
    Ok(match cmd {
        WebhookCommand::List { target } => {
            webhooks_report(&webhooks::list_target_webhooks_raw(client, &target).await?)
        }

        #[cfg(feature = "authentication")]
        WebhookCommand::Create {
            target,
            delivery_url,
            event_types,
            inactive,
            secret,
        } => {
            let types: Vec<&str> = event_types.split(',').map(str::trim).collect();
            let hook = webhooks::create_webhook_raw(
                client,
                &target,
                &delivery_url,
                &types,
                !inactive,
                secret.as_deref(),
            )
            .await?;
            webhook_created_report(&hook)
        }

        #[cfg(feature = "authentication")]
        WebhookCommand::Delete { webhook_url } => {
            webhooks::delete_webhook(client, &webhook_url).await?;
            webhook_deleted_report(&webhook_url)
        }

        #[cfg(feature = "authentication")]
        WebhookCommand::Ping { webhook_url } => {
            webhook_pinged_report(&webhooks::ping_webhook_raw(client, &webhook_url).await?)
        }

        WebhookCommand::Deliveries { webhook_url } => {
            deliveries_report(&webhooks::list_deliveries_raw(client, &webhook_url).await?)
        }
    })
}

fn webhooks_report(hooks: &Raw<Vec<webhooks::Webhook>>) -> CommandResult {
    let rows = hooks
        .value
        .iter()
        .map(|hook| {
            vec![
                hook.delivery_url.clone(),
                hook.active.map(|active| active.to_string()),
                hook.event_types.as_ref().map(|types| types.join(", ")),
                hook.date_created.map(|ts| ts.to_string()),
                hook.self_link.clone(),
            ]
        })
        .collect();
    list_report(
        Noun {
            singular: "webhook",
            plural: "webhooks",
        },
        "No webhooks found.",
        Some("Use the Webhook URL value with --webhook-url."),
        vec![
            column("Delivery URL", "delivery_url"),
            column("Active", "active"),
            column("Events", "event_types"),
            Column::date("Created", "date_created"),
            column("Webhook URL", "self_link"),
        ],
        rows,
        &hooks.raw,
    )
}

fn deliveries_report(deliveries: &Raw<Vec<webhooks::WebhookDelivery>>) -> CommandResult {
    let rows = deliveries
        .value
        .iter()
        .map(|delivery| {
            vec![
                delivery.date_sent.map(|ts| ts.to_string()),
                delivery.successful.map(|successful| successful.to_string()),
                delivery.response_status_code.map(|code| code.to_string()),
                delivery.pending.map(|pending| pending.to_string()),
            ]
        })
        .collect();
    list_report(
        Noun {
            singular: "delivery",
            plural: "deliveries",
        },
        "No deliveries found.",
        None,
        vec![
            Column::datetime("Sent", "date_sent"),
            column("Successful", "successful"),
            column("Status Code", "response_status_code"),
            column("Pending", "pending"),
        ],
        rows,
        &deliveries.raw,
    )
}

#[cfg(feature = "authentication")]
fn webhook_created_report(hook: &Raw<webhooks::Webhook>) -> CommandResult {
    let mut blocks = vec![ok("Webhook created.")];
    if let Some(link) = &hook.value.self_link {
        blocks.push(Block::Field("Webhook URL", link.clone()));
    }
    entry_mutation(hook, blocks)
}

#[cfg(feature = "authentication")]
fn webhook_pinged_report(delivery: &Raw<webhooks::WebhookDelivery>) -> CommandResult {
    let mut blocks = vec![ok("Test delivery sent.")];
    if let Some(status) = delivery.value.response_status_code {
        blocks.push(Block::Field("Response status", status.to_string()));
    }
    if let Some(successful) = delivery.value.successful {
        blocks.push(Block::Field("Successful", successful.to_string()));
    }
    entry_mutation(delivery, blocks)
}

#[cfg(feature = "authentication")]
pub(crate) fn webhook_deleted_report(webhook_url: &str) -> CommandResult {
    lpcli_mutation(
        vec![
            ok("Webhook deleted."),
            Block::Field("Webhook URL", webhook_url.into()),
        ],
        serde_json::json!({"deleted": true, "webhook_link": webhook_url}),
    )
}

// ---------------------------------------------------------------------------
// Snap handlers
// ---------------------------------------------------------------------------

pub(crate) async fn handle_snap(
    cmd: SnapCommand,
    output: &Output,
    quiet: bool,
    policy: ReadAuthPolicy,
    cache_timeout: std::time::Duration,
) -> lpcli::error::Result<()> {
    let client = read_client(policy, cache_timeout)?;
    snap_result(&client, cmd).await?.print(output, quiet)
}

pub(crate) async fn snap_result(
    client: &LaunchpadClient,
    cmd: SnapCommand,
) -> lpcli::error::Result<CommandResult> {
    Ok(match cmd {
        SnapCommand::Show {
            owner,
            name,
            project,
            last_build,
        } => {
            let snap = snaps::SnapRef {
                owner: &owner,
                project: project.as_deref(),
                name: &name,
            };
            let recipe = snaps::get_snap_raw(client, &snap).await?;
            if last_build {
                let builds = match recipe.value.self_link.as_deref() {
                    Some(self_link) => {
                        snaps::get_snap_completed_builds_for_url_raw(client, self_link, 1).await?
                    }
                    None => snaps::get_snap_completed_builds_raw(client, &snap, 1).await?,
                };
                snap_with_last_build_report(&recipe, &builds, &name)
            } else {
                snap_report(&recipe, &name)
            }
        }

        SnapCommand::Find { owner } => {
            snaps_report(&snaps::find_snaps_by_owner_raw(client, &owner).await?)
        }

        SnapCommand::Builds {
            owner,
            name,
            project,
        } => {
            let snap = snaps::SnapRef {
                owner: &owner,
                project: project.as_deref(),
                name: &name,
            };
            snap_builds_report(&snaps::get_snap_pending_builds_raw(client, &snap).await?)
        }

        SnapCommand::CompletedBuilds {
            owner,
            name,
            project,
            limit,
        } => {
            let snap = snaps::SnapRef {
                owner: &owner,
                project: project.as_deref(),
                name: &name,
            };
            snap_completed_builds_report(
                &snaps::get_snap_completed_builds_raw(client, &snap, limit).await?,
            )
        }

        #[cfg(feature = "authentication")]
        SnapCommand::RequestBuilds {
            owner,
            name,
            project,
            pocket,
            distro,
        } => {
            let snap = snaps::SnapRef {
                owner: &owner,
                project: project.as_deref(),
                name: &name,
            };
            let archive_url = client.url(&format!("/{distro}/+archive/primary"));
            let request = snaps::request_snap_builds_raw(
                client,
                &snap,
                &archive_url,
                pocket_launchpad_name(pocket),
            )
            .await?;
            snap_builds_requested_report(&request)
        }
    })
}

fn snap_report(snap: &Raw<snaps::Snap>, requested_name: &str) -> CommandResult {
    CommandResult::Read(Report {
        blocks: snap_blocks(&snap.value, requested_name),
        ..Report::json(snap.raw.clone())
    })
}

/// The recipe fields shared by `snap show` with and without `--last-build`.
fn snap_blocks(value: &snaps::Snap, requested_name: &str) -> Vec<Block> {
    let mut blocks = vec![Block::Heading(
        value.name.as_deref().unwrap_or(requested_name).into(),
    )];
    if let Some(description) = &value.description {
        blocks.push(Block::Note(vec![Span::Text(description.clone())]));
    }
    let fields = [
        ("Store name", value.store_name.clone()),
        ("Private", value.private.map(|private| private.to_string())),
        (
            "Auto-upload",
            value.store_upload.map(|upload| upload.to_string()),
        ),
        ("Git URL", value.git_repository_url.clone()),
        ("Git path", value.git_path.clone()),
        ("URL", value.web_link.clone()),
    ];
    blocks.extend(
        fields
            .into_iter()
            .filter_map(|(label, value)| value.map(|value| Block::Field(label, value))),
    );
    blocks
}

/// `snap show --last-build`: the recipe plus the most recent completed build,
/// so one command answers "when did this recipe last build, and did it work?".
fn snap_with_last_build_report(
    snap: &Raw<snaps::Snap>,
    builds: &Raw<Collection<snaps::SnapBuild>>,
    requested_name: &str,
) -> CommandResult {
    let mut blocks = snap_blocks(&snap.value, requested_name);
    blocks.push(last_build_field(builds));
    CommandResult::Read(Report {
        blocks,
        ..Report::json(serde_json::json!({
            "snap": snap.raw.clone(),
            "completed_builds": builds.raw.clone(),
        }))
    })
}

/// A one-line summary of the newest completed build, e.g.
/// `2024-03-06 16:44 (Successfully built, upload Uploaded)`, or `none` when
/// the recipe has no completed builds yet.
fn last_build_field(builds: &Raw<Collection<snaps::SnapBuild>>) -> Block {
    let Some(build) = builds.value.entries.first() else {
        return Block::Field("Last build", "none".to_string());
    };
    let mut details = Vec::new();
    if let Some(state) = &build.buildstate {
        details.push(state.clone());
    }
    if let Some(status) = &build.store_upload_status {
        details.push(format!("upload {status}"));
    }
    let built = build
        .date_built
        .map(|date_built| format_timestamp_str(&date_built.to_string()))
        .unwrap_or_else(|| "unknown".to_string());
    let text = if details.is_empty() {
        built
    } else {
        format!("{built} ({})", details.join(", "))
    };
    Block::Field("Last build", text)
}

fn snaps_report(snaps: &Raw<Vec<snaps::Snap>>) -> CommandResult {
    let rows = snaps
        .value
        .iter()
        .map(|snap| {
            vec![
                snap.name.clone(),
                snap.store_name.clone(),
                snap.private.map(|private| private.to_string()),
            ]
        })
        .collect();
    list_report(
        Noun {
            singular: "snap recipe",
            plural: "snap recipes",
        },
        "No snap recipes found.",
        None,
        vec![
            column("Name", "name"),
            column("Store Name", "store_name"),
            column("Private", "private"),
        ],
        rows,
        &snaps.raw,
    )
}

fn snap_builds_report(builds: &Raw<Vec<snaps::SnapBuild>>) -> CommandResult {
    let rows = builds
        .value
        .iter()
        .map(|build| {
            vec![
                build.title.clone(),
                build.pocket.clone(),
                build.score.map(|score| score.to_string()),
                build.store_upload_status.clone(),
            ]
        })
        .collect();
    list_report(
        Noun {
            singular: "pending build",
            plural: "pending builds",
        },
        "No pending builds found.",
        None,
        vec![
            column("Title", "title"),
            column("Pocket", "pocket"),
            column("Score", "score"),
            column("Upload Status", "store_upload_status"),
        ],
        rows,
        &builds.raw,
    )
}

fn snap_completed_builds_report(builds: &Raw<Collection<snaps::SnapBuild>>) -> CommandResult {
    let rows = builds
        .value
        .entries
        .iter()
        .map(|build| {
            vec![
                build.date_built.map(|date_built| date_built.to_string()),
                build.arch_tag.clone(),
                build.buildstate.clone(),
                build.store_upload_status.clone(),
                build.title.clone(),
            ]
        })
        .collect();
    let hint = builds
        .value
        .next_collection_link
        .as_ref()
        .map(|_| "More builds match; raise --limit to see them.");
    list_report(
        Noun {
            singular: "completed build",
            plural: "completed builds",
        },
        "No completed builds found.",
        hint,
        vec![
            Column::datetime("Date built", "datebuilt"),
            column("Arch", "arch_tag"),
            column("State", "buildstate"),
            column("Upload status", "store_upload_status"),
            column("Title", "title"),
        ],
        rows,
        &builds.raw,
    )
}

#[cfg(feature = "authentication")]
fn snap_builds_requested_report(request: &Raw<snaps::SnapBuildRequest>) -> CommandResult {
    let mut blocks = vec![ok("Build request submitted.")];
    if let Some(status) = &request.value.status {
        blocks.push(Block::Field("Status", status.clone()));
    }
    if let Some(link) = &request.value.self_link {
        blocks.push(Block::Field("Request URL", link.clone()));
    }
    entry_mutation(request, blocks)
}

// ---------------------------------------------------------------------------
// AccessToken handlers
// ---------------------------------------------------------------------------

#[cfg(feature = "authentication")]
pub(crate) async fn handle_access_token(
    cmd: AccessTokenCommand,
    output: &Output,
    quiet: bool,
    cache_timeout: std::time::Duration,
) -> lpcli::error::Result<()> {
    let client = authenticated_client(cache_timeout)?;
    access_token_result(&client, cmd)
        .await?
        .print(output, quiet)
}

#[cfg(feature = "authentication")]
pub(crate) async fn access_token_result(
    client: &LaunchpadClient,
    cmd: AccessTokenCommand,
) -> lpcli::error::Result<CommandResult> {
    Ok(match cmd {
        AccessTokenCommand::Issue {
            project,
            description,
            scopes,
        } => {
            let scope_list: Vec<&str> = scopes.split(',').map(str::trim).collect();
            let secret = access_tokens::issue_project_access_token(
                client,
                &project,
                &description,
                &scope_list,
            )
            .await?;
            access_token_issued_report(secret)
        }

        AccessTokenCommand::IssueGit {
            repo,
            description,
            scopes,
        } => {
            let scope_list: Vec<&str> = scopes.split(',').map(str::trim).collect();
            let secret =
                access_tokens::issue_git_access_token(client, &repo, &description, &scope_list)
                    .await?;
            access_token_issued_report(secret)
        }

        AccessTokenCommand::List { project } => access_tokens_report(
            &access_tokens::list_project_access_tokens_raw(client, &project).await?,
        ),

        AccessTokenCommand::ListGit { repo } => {
            access_tokens_report(&access_tokens::list_git_access_tokens_raw(client, &repo).await?)
        }

        AccessTokenCommand::Revoke { token_url } => {
            access_tokens::revoke_access_token(client, &token_url).await?;
            lpcli_mutation(
                vec![
                    ok("Access token revoked."),
                    Block::Field("Token URL", token_url.clone()),
                ],
                serde_json::json!({"revoked": true, "access_token_link": token_url}),
            )
        }
    })
}

/// Launchpad returns only the plaintext secret, which is the whole result:
/// JSON wraps it in an lpcli-defined object, and `--quiet` still prints it,
/// because there is no `self_link` and the secret cannot be read again.
#[cfg(feature = "authentication")]
pub(crate) fn access_token_issued_report(secret: String) -> CommandResult {
    CommandResult::Mutation {
        report: Report {
            blocks: vec![
                ok("Access token issued."),
                Block::Status(
                    Level::Warning,
                    vec![Span::Text(
                        "Save this secret; it will not be shown again.".into(),
                    )],
                ),
                Block::Field("Secret", secret.clone()),
            ],
            ..Report::json(serde_json::json!({"lpcli": {"secret": secret}}))
        },
        quiet: Some(secret),
        sensitive: true,
    }
}

#[cfg(feature = "authentication")]
fn access_tokens_report(tokens: &Raw<Vec<access_tokens::AccessToken>>) -> CommandResult {
    let rows = tokens
        .value
        .iter()
        .map(|token| {
            vec![
                token.description.clone(),
                token.scopes.as_ref().map(|scopes| scopes.join(", ")),
                token.date_created.map(|ts| ts.to_string()),
                token.date_last_used.map(|ts| ts.to_string()),
                token.self_link.clone(),
            ]
        })
        .collect();
    list_report(
        Noun {
            singular: "access token",
            plural: "access tokens",
        },
        "No access tokens found.",
        Some("Use the Token URL value with --token-url."),
        vec![
            column("Description", "description"),
            column("Scopes", "scopes"),
            Column::date("Created", "date_created"),
            Column::date("Last Used", "date_last_used"),
            column("Token URL", "self_link"),
        ],
        rows,
        &tokens.raw,
    )
}

// ---------------------------------------------------------------------------
// Structured output support
// ---------------------------------------------------------------------------

/// Every webhook, snap, and access-token command has JSON output.
pub(crate) fn webhook_snap_token_supports_json(command: &Command) -> bool {
    match command {
        Command::Webhook(_) | Command::Snap(_) => true,
        #[cfg(feature = "authentication")]
        Command::AccessToken(_) => true,
        _ => false,
    }
}

/// The list commands have one-record-per-line TSV output.
pub(crate) fn webhook_snap_token_supports_tsv(command: &Command) -> bool {
    match command {
        Command::Webhook(WebhookCommand::List { .. } | WebhookCommand::Deliveries { .. })
        | Command::Snap(
            SnapCommand::Find { .. }
            | SnapCommand::Builds { .. }
            | SnapCommand::CompletedBuilds { .. },
        ) => true,
        #[cfg(feature = "authentication")]
        Command::AccessToken(
            AccessTokenCommand::List { .. } | AccessTokenCommand::ListGit { .. },
        ) => true,
        _ => false,
    }
}
