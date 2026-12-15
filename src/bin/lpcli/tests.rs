//! Unit tests for the `lpcli` binary: CLI argument parsing and helper
//! functions used by the command handlers.

use super::*;

const SNAPSHOT_DOWNLOAD_DIR: &str = "[output dir]/out";

fn redact_download_dir(text: &str, output_dir: &std::path::Path) -> String {
    text.replace(output_dir.to_string_lossy().as_ref(), SNAPSHOT_DOWNLOAD_DIR)
}

#[cfg(feature = "authentication")]
mod documentation_examples {
    use super::*;

    /// Collect logical shell lines and inline commands with their Markdown source lines.
    fn candidates(markdown: &str) -> Vec<(usize, String)> {
        let mut examples = Vec::new();
        let mut fence: Option<(&str, bool)> = None;
        let mut pending = String::new();
        let mut start_line = 0;

        for (index, line) in markdown.lines().enumerate() {
            let line_number = index + 1;
            let trimmed = line.trim_start();
            if let Some((delimiter, shell)) = fence {
                if trimmed.starts_with(delimiter) {
                    if !pending.is_empty() {
                        examples.push((start_line, std::mem::take(&mut pending)));
                    }
                    fence = None;
                } else if shell && (!trimmed.is_empty() || !pending.is_empty()) {
                    if pending.is_empty() {
                        start_line = line_number;
                    } else {
                        // Join explicit continuations before tokenizing: shlex otherwise emits
                        // an empty argument for a standalone backslash-newline. Keep a trailing
                        // backslash until another line arrives so dangling ones remain errors.
                        pending.pop();
                    }
                    pending.push_str(line);
                    // shlex distinguishes continuations from escaped backslashes and comments.
                    if !(line.ends_with('\\') && shlex::split(&pending).is_none()) {
                        examples.push((start_line, std::mem::take(&mut pending)));
                    }
                }
                continue;
            }

            if let Some(delimiter) = ["```", "~~~"]
                .into_iter()
                .find(|delimiter| trimmed.starts_with(delimiter))
            {
                let language = trimmed[delimiter.len()..].split_whitespace().next();
                fence = Some((delimiter, matches!(language, Some("bash" | "sh"))));
                continue;
            }

            for inline in line.split('`').skip(1).step_by(2) {
                let inline = inline.trim();
                // A bare `lpcli` in prose names the program/consumer, not a command example.
                if inline
                    .strip_prefix("lpcli")
                    .is_some_and(|rest| rest.starts_with(char::is_whitespace))
                {
                    examples.push((line_number, inline.to_owned()));
                }
            }
        }
        if !pending.is_empty() {
            examples.push((start_line, pending));
        }
        examples
    }

    // shlex parses words, not redirection operators. Check placeholder spelling in the
    // source, since tokenization removes the quotes/escapes that make angle brackets literal.
    fn has_unquoted_placeholder(command: &str) -> bool {
        let mut quote = None;
        let mut word_start = true;
        let mut chars = command.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' if quote != Some('\'') => {
                    chars.next();
                    word_start = false;
                }
                '\'' | '"' if quote.is_none() => {
                    quote = Some(ch);
                    word_start = false;
                }
                '\'' | '"' if quote == Some(ch) => quote = None,
                '#' if quote.is_none() && word_start => {
                    for ch in chars.by_ref() {
                        if ch == '\n' {
                            break;
                        }
                    }
                    word_start = true;
                }
                '<' if quote.is_none() => {
                    if chars
                        .clone()
                        .take_while(|ch| !ch.is_whitespace() && !matches!(ch, '\'' | '"' | '\\'))
                        .any(|ch| ch == '>')
                    {
                        return true;
                    }
                    word_start = false;
                }
                _ if quote.is_none() => word_start = ch.is_whitespace(),
                _ => {}
            }
        }
        false
    }

    fn command_args(command: &str) -> Result<Option<Vec<String>>, &'static str> {
        let mut words =
            shlex::split(command).ok_or("invalid shell quoting or dangling backslash")?;
        let start = if words.first().is_some_and(|word| word == "lpcli") {
            Some(0)
        } else {
            // Support the documented `cat ... | lpcli ...` form, not arbitrary shell scripts.
            // Check command boundaries rather than treating any argument named lpcli as a command.
            words
                .windows(2)
                .position(|pair| pair[0] == "|" && pair[1] == "lpcli")
                .map(|pipe| pipe + 1)
        };
        if start.is_some() && has_unquoted_placeholder(command) {
            return Err(
                "unquoted <...> placeholder is shell redirection, not a CLI argument; use a concrete value or quote literal text",
            );
        }
        Ok(start.map(|start| words.drain(start..).collect()))
    }

    fn validation_failures(document: &str, markdown: &str) -> (usize, Vec<String>) {
        let mut count = 0;
        let mut failures = Vec::new();
        for (line, command) in candidates(markdown) {
            let args = match command_args(&command) {
                Ok(Some(args)) => args,
                Ok(None) => continue,
                Err(error) => {
                    count += 1;
                    failures.push(format!("{document}:{line}: {}\n  {error}", command.trim()));
                    continue;
                }
            };
            count += 1;
            if let Err(error) = Cli::try_parse_from(&args).and_then(|cli| validate_cli(&cli))
                && !matches!(
                    error.kind(),
                    clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
                )
            {
                failures.push(format!("{document}:{line}: {}\n  {error}", command.trim()));
            }
        }
        (count, failures)
    }

    #[test]
    fn documented_cli_examples_parse_and_validate() {
        let mut total = 0;
        let mut failures = Vec::new();
        for (document, markdown) in [
            ("README.md", include_str!("../../../README.md")),
            ("AGENTS.md", include_str!("../../../AGENTS.md")),
            ("SKILL.md", include_str!("../../../SKILL.md")),
        ] {
            let (count, errors) = validation_failures(document, markdown);
            total += count;
            failures.extend(errors);
            eprintln!("{document}: checked {count} lpcli command examples");
        }
        assert!(total > 0, "no documented lpcli command examples found");
        assert!(
            failures.is_empty(),
            "{} of {total} documented lpcli examples failed:\n\n{}",
            failures.len(),
            failures.join("\n\n")
        );
    }

    /// `--json` was removed in 0.5.0; documentation may explain the change in
    /// prose and tables, but no runnable example may use it.
    #[test]
    fn documented_examples_never_use_the_removed_json_flag() {
        for (document, markdown) in [
            ("README.md", include_str!("../../../README.md")),
            ("AGENTS.md", include_str!("../../../AGENTS.md")),
            ("SKILL.md", include_str!("../../../SKILL.md")),
        ] {
            for (line, command) in candidates(markdown) {
                if let Ok(Some(args)) = command_args(&command) {
                    assert!(
                        !args.iter().any(|arg| arg == "--json"),
                        "{document}:{line}: runnable example uses --json: {command}"
                    );
                }
            }
        }
    }

    #[test]
    fn skill_doc_does_not_recommend_credential_extraction_or_self_install() {
        let skill = include_str!("../../../SKILL.md");
        assert!(
            !skill.contains("credentials.toml"),
            "SKILL.md must not instruct agents to read credentials.toml"
        );
        let tips = skill
            .split("## Tips for Agents")
            .nth(1)
            .expect("SKILL.md must contain Tips for Agents section");
        assert!(
            !tips.contains("cargo install"),
            "SKILL.md Tips for Agents must not instruct agents to run cargo install"
        );
    }

    #[test]
    fn extracts_shell_fences_and_inline_commands_only() {
        let markdown = "Use `lpcli --help` and `lpcli --version`; `lpcli` names the program.\n\
                        ```bash\n\
                        lpcli login\n\
                        cargo build --release\n\
                        ```\n\
                        ~~~sh\n\
                        lpcli status\n\
                        ~~~\n\
                        ```rust\n\
                        `lpcli not-a-command`\n\
                        ```\n\
                        ```\n\
                        lpcli <COMMAND> [OPTIONS]\n\
                        ```\n\
                        Ignore `lpcli-helper --help` and `echo lpcli --help`.\n";
        let examples: Vec<_> = candidates(markdown)
            .into_iter()
            .filter_map(|(line, command)| command_args(&command).unwrap().map(|args| (line, args)))
            .collect();
        assert_eq!(
            examples,
            vec![
                (1, vec!["lpcli".to_owned(), "--help".to_owned()]),
                (1, vec!["lpcli".to_owned(), "--version".to_owned()]),
                (3, vec!["lpcli".to_owned(), "login".to_owned()]),
                (7, vec!["lpcli".to_owned(), "status".to_owned()]),
            ]
        );
    }

    #[test]
    fn shell_quotes_and_comments_preserve_argument_contents() {
        let command =
            r#"lpcli bug comment --bug-id 123456 --message "A \"quote\", # and | lpcli" # ignored"#;
        assert_eq!(
            command_args(command).unwrap().unwrap(),
            [
                "lpcli",
                "bug",
                "comment",
                "--bug-id",
                "123456",
                "--message",
                "A \"quote\", # and | lpcli"
            ]
        );
        let command = "lpcli bug comment --bug-id 123456 --message 'literal # | and \\ slash'";
        assert_eq!(
            command_args(command).unwrap().unwrap().last().unwrap(),
            "literal # | and \\ slash"
        );
        assert!(command_args("# lpcli not-a-command").unwrap().is_none());
        assert_eq!(
            command_args("lpcli bug comment --bug-id 1 --message ''")
                .unwrap()
                .unwrap()
                .last()
                .unwrap(),
            ""
        );
    }

    #[test]
    fn unquoted_placeholders_fail_but_literal_brackets_and_comments_are_allowed() {
        for command in [
            "lpcli person show --name <person>",
            "lpcli login --hardware-token --account <you> --grant-token <oauth_token>",
        ] {
            // These string arguments pass clap, but are not argv in a shell invocation.
            let cli = Cli::try_parse_from(shlex::split(command).unwrap()).unwrap();
            validate_cli(&cli).unwrap();
            let (count, failures) = validation_failures("placeholder.md", &format!("`{command}`"));
            assert_eq!(count, 1);
            assert_eq!(failures.len(), 1);
            assert!(failures[0].starts_with("placeholder.md:1:"));
            assert!(failures[0].contains("unquoted <...> placeholder"));
        }
        for command in [
            "lpcli person show --name '<person>'",
            "lpcli person show --name \"<person>\"",
            r"lpcli person show --name \<person\>",
            "lpcli person show --name person#tag # <placeholder>",
            r#"lpcli person show --name "A \"quote\" and <literal>""#,
        ] {
            let (count, failures) = validation_failures("literal.md", &format!("`{command}`"));
            assert_eq!(count, 1);
            assert!(failures.is_empty(), "{}", failures.join("\n"));
        }
    }

    #[test]
    fn continuations_use_shell_unescaping_and_keep_start_lines() {
        let markdown = "```bash\n\
                        # This comment does not continue \\\n\
                        lpcli hardware-token register \\\n\
                            \"My Yubi\\\n\
                        Key\" # trailing comment \\\n\
                        lpcli status\n\
                        lpcli bug comment --bug-id 1 --message backslash\\\\\n\
                        lpcli logout\n\
                        ```";
        let examples: Vec<_> = candidates(markdown)
            .into_iter()
            .filter_map(|(line, command)| command_args(&command).unwrap().map(|args| (line, args)))
            .collect();
        assert_eq!(examples.len(), 4);
        assert_eq!(examples[0].0, 3);
        assert_eq!(
            examples[0].1,
            ["lpcli", "hardware-token", "register", "My YubiKey"]
        );
        assert_eq!(
            examples[1],
            (6, vec!["lpcli".to_owned(), "status".to_owned()])
        );
        assert_eq!(examples[2].1.last().unwrap(), "backslash\\");
        assert_eq!(examples[3].0, 8);
        let (_, failures) = validation_failures("dangling.md", "```sh\nlpcli status \\\n```");
        assert_eq!(failures.len(), 1);
        assert!(failures[0].contains("dangling backslash"));
    }

    #[test]
    fn input_pipe_extracts_lpcli_but_not_upstream_arguments() {
        let command = "cat 'description with spaces.txt' | lpcli bug set-description \\\n    --bug-id 123456 --description-file - # stdin";
        let examples = candidates(&format!("```sh\n{command}\n```"));
        assert_eq!(examples.len(), 1);
        assert_eq!(examples[0].0, 2);
        assert_eq!(
            command_args(&examples[0].1).unwrap().unwrap(),
            [
                "lpcli",
                "bug",
                "set-description",
                "--bug-id",
                "123456",
                "--description-file",
                "-"
            ]
        );
        let (count, failures) = validation_failures("pipe.md", &format!("```sh\n{command}\n```"));
        assert_eq!(count, 1);
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        assert!(command_args("echo lpcli --help").unwrap().is_none());
        assert!(command_args("cat lpcli | cat").unwrap().is_none());
    }

    #[test]
    fn validation_aggregates_parse_shell_and_semantic_errors() {
        let markdown = "```sh\n\
                        lpcli not-a-command\n\
                        lpcli bug show\n\
                        lpcli package series --series not-a-series\n\
                        lpcli --public login\n\
                        lpcli bug comment --bug-id 1 --message 'unclosed\n\
                        lpcli status\n\
                        ```\n\
                        Finally, `lpcli --version`.";
        let (count, failures) = validation_failures("examples.md", markdown);
        assert_eq!(count, 7);
        assert_eq!(failures.len(), 5, "{}", failures.join("\n"));
        for (failure, line) in failures.iter().zip(2..=6) {
            assert!(
                failure.starts_with(&format!("examples.md:{line}:")),
                "{failure}"
            );
        }
        assert!(failures[2].contains("not-a-series"));
        assert!(failures[3].contains("--public"));
        assert!(failures[4].contains("invalid shell quoting"));
    }

    #[test]
    fn only_help_and_version_error_kinds_count_as_success() {
        let markdown = "```bash\n\
                        lpcli --help\n\
                        lpcli --version\n\
                        lpcli bug --help\n\
                        lpcli help bug\n\
                        lpcli\n\
                        lpcli bug\n\
                        lpcli not-a-command --help\n\
                        ```";
        let (count, failures) = validation_failures("help.md", markdown);
        assert_eq!(count, 7);
        assert_eq!(failures.len(), 3, "{}", failures.join("\n"));
        for (failure, line) in failures.iter().zip(6..=8) {
            assert!(
                failure.starts_with(&format!("help.md:{line}:")),
                "{failure}"
            );
        }
    }
}

#[cfg(feature = "authentication")]
#[test]
fn cli_hardware_clear_cache_parses_without_credentials_or_token_arguments() {
    for args in [
        vec!["lpcli", "hardware-token", "clear-cache"],
        vec!["lpcli", "--authenticated", "hardware-token", "clear-cache"],
    ] {
        let cli = Cli::try_parse_from(args).unwrap();
        assert!(matches!(
            cli.command,
            Command::HardwareToken(HardwareTokenCommand::ClearCache)
        ));
        validate_cli(&cli).unwrap();
    }
    assert!(
        Cli::try_parse_from([
            "lpcli",
            "hardware-token",
            "clear-cache",
            "--token",
            "secret"
        ])
        .is_err()
    );
}

#[cfg(feature = "authentication")]
#[test]
fn cli_hardware_clear_cache_help_distinguishes_clearing_from_revoking() {
    let help = Cli::try_parse_from(["lpcli", "hardware-token", "clear-cache", "--help"])
        .unwrap_err()
        .to_string();
    let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(help.contains("without deleting the grant or revoking anything"));
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn clear_cache_dispatch_skips_malformed_config_and_propagates_clear_failure() {
    use lpcli::error::LpError;
    for clear_fails in [false, true] {
        let cli = Cli::try_parse_from(["lpcli", "hardware-token", "clear-cache"]).unwrap();
        validate_cli(&cli).unwrap();
        let config_reads = std::cell::Cell::new(0);
        let clears = std::cell::Cell::new(0);
        let env = output::Environment::default();
        let mut output = initial_error_output(&cli, &env, (false, false));
        let result = run_command(
            cli,
            || {
                config_reads.set(config_reads.get() + 1);
                Err(LpError::Config("malformed config".into()))
            },
            || {
                clears.set(clears.get() + 1);
                if clear_fails {
                    Err(LpError::HardwareToken("cache unavailable".into()))
                } else {
                    Ok(())
                }
            },
            &mut output,
            &env,
            (false, false),
        )
        .await;
        assert_eq!(config_reads.get(), 0);
        assert_eq!(clears.get(), 1);
        if clear_fails {
            assert!(matches!(result, Err(LpError::HardwareToken(_))));
        } else {
            result.unwrap();
        }
    }
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn other_commands_still_require_valid_config_before_dispatch() {
    let cli = Cli::try_parse_from(["lpcli", "hardware-token", "show"]).unwrap();
    validate_cli(&cli).unwrap();
    let env = output::Environment::default();
    let mut output = initial_error_output(&cli, &env, (false, false));
    let result = run_command(
        cli,
        || Err(lpcli::error::LpError::Config("malformed config".into())),
        || panic!("only clear-cache bypasses configuration"),
        &mut output,
        &env,
        (false, false),
    )
    .await;
    assert!(matches!(result, Err(lpcli::error::LpError::Config(_))));
}

mod runtime_errors {
    use super::*;

    fn cli(args: &[&str]) -> Cli {
        let cli = Cli::try_parse_from(args).unwrap();
        validate_cli(&cli).unwrap();
        cli
    }

    #[test]
    fn secret_redaction_handles_json_form_encoded_and_multiple_authorization_headers() {
        let message = concat!(
            "body: {\"oauth_token_secret\": \"json-secret\", ",
            "\"oauth_token\":\"json-token\"}; ",
            "oauth_signature=signature-secret&refresh_token: 'refresh-secret'\n",
            "Authorization: OAuth oauth_token=header-token\n",
            "authorization: Bearer second-header-token"
        );
        let redacted = output::redact_secrets(message);
        for secret in [
            "json-secret",
            "json-token",
            "signature-secret",
            "refresh-secret",
            "header-token",
            "second-header-token",
        ] {
            assert!(!redacted.contains(secret), "{secret} leaked in: {redacted}");
        }
        assert_eq!(redacted.matches("Authorization: [redacted]").count(), 2);
        assert!(redacted.contains("\"oauth_token_secret\": \"[redacted]\""));
    }

    #[test]
    fn plain_errors_follow_flag_env_config_and_accessibility_even_with_forced_color() {
        for source in ["flag", "env", "config", "accessible", "dumb"] {
            let args = if source == "flag" {
                vec!["lpcli", "--format", "plain", "--color", "always", "status"]
            } else {
                vec!["lpcli", "--color", "always", "status"]
            };
            let cli = cli(&args);
            let env = output::Environment {
                format: (source == "env").then(|| "plain".into()),
                clicolor_force: Some("1".into()),
                term: (source == "dumb").then(|| "dumb".into()),
                ..Default::default()
            };
            let mut settings = config::AppConfig::default();
            settings.display.format = (source == "config").then_some(OutputMode::Plain);
            settings.display.accessible = source == "accessible";
            let output = resolve_command_output(&cli, &settings, &env, (true, true)).unwrap();
            assert_eq!(
                output.render_error_message("request failed"),
                "Error: request failed\n",
                "{source}"
            );
            output::tests::assert_plain_invariants(&output.render_error_message("request failed"));
        }
    }

    #[test]
    fn runtime_errors_use_stderr_color_and_remain_text_in_structured_modes() {
        for mode in ["rich", "json", "tsv"] {
            let cli = cli(&["lpcli", "--format", mode, "status"]);
            let env = output::Environment::default();
            for (stdout_terminal, stderr_terminal) in [(true, false), (false, true)] {
                let output = resolve_command_output(
                    &cli,
                    &config::AppConfig::default(),
                    &env,
                    (stdout_terminal, stderr_terminal),
                )
                .unwrap();
                let rendered = output.render_error_message("request failed");
                assert_eq!(rendered.contains('\u{1b}'), stderr_terminal, "{mode}");
                assert!(rendered.ends_with(" request failed\n"));
                assert!(serde_json::from_str::<serde_json::Value>(&rendered).is_err());
            }
        }
    }

    #[test]
    fn pre_config_errors_ignore_invalid_env_without_losing_plain_flag_or_dumb_terminal() {
        for flag in [false, true] {
            let args = if flag {
                vec!["lpcli", "--format", "plain", "--color", "always", "status"]
            } else {
                vec!["lpcli", "--color", "always", "status"]
            };
            let cli = cli(&args);
            let env = output::Environment {
                format: Some("invalid".into()),
                term: Some("dumb".into()),
                ..Default::default()
            };
            let output = initial_error_output(&cli, &env, (true, true));
            assert_eq!(
                output.render_error_message("bad config"),
                "Error: bad config\n"
            );
        }
    }

    #[tokio::test]
    async fn config_errors_preserve_flag_and_env_plain_and_load_once() {
        for flag in [false, true] {
            let args = if flag {
                vec!["lpcli", "--format", "plain", "--color", "always", "status"]
            } else {
                vec!["lpcli", "--color", "always", "status"]
            };
            let cli = cli(&args);
            let env = output::Environment {
                format: Some("plain".into()),
                ..Default::default()
            };
            let mut output = initial_error_output(&cli, &env, (true, true));
            let reads = std::cell::Cell::new(0);
            let err = run_command(
                cli,
                || {
                    reads.set(reads.get() + 1);
                    Err(lpcli::error::LpError::Config("bad config".into()))
                },
                || panic!("status must not clear cache"),
                &mut output,
                &env,
                (true, true),
            )
            .await
            .unwrap_err();
            assert_eq!(reads.get(), 1);
            let rendered = output.render_error(&err);
            assert!(rendered.starts_with("Error: "));
            assert!(rendered.contains("bad config"));
            output::tests::assert_plain_invariants(&rendered);
        }
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn dispatch_errors_preserve_resolved_config_plain_and_accessibility() {
        for accessible in [false, true] {
            let mut cli = cli(&["lpcli", "--color", "always", "login", "--hardware-token"]);
            // Exercise a deterministic handler failure before reading secrets,
            // credentials, or hardware; clap normally rejects this combination.
            let Command::Login(args) = &mut cli.command else {
                panic!("expected login command");
            };
            args.grant_token = Some("test-grant".into());
            args.account = None;
            let env = output::Environment::default();
            let mut output = initial_error_output(&cli, &env, (true, true));
            assert_eq!(output.mode(), OutputMode::Rich);
            let reads = std::cell::Cell::new(0);
            let err = run_command(
                cli,
                || {
                    reads.set(reads.get() + 1);
                    let mut settings = config::AppConfig::default();
                    settings.display.format = (!accessible).then_some(OutputMode::Plain);
                    settings.display.accessible = accessible;
                    Ok(settings)
                },
                || panic!("login must not clear cache"),
                &mut output,
                &env,
                (true, true),
            )
            .await
            .unwrap_err();
            assert_eq!(reads.get(), 1);
            assert!(matches!(err, lpcli::error::LpError::HardwareToken(_)));
            let rendered = output.render_error(&err);
            assert!(rendered.starts_with("Error: "));
            assert!(rendered.contains("--account is required"));
            output::tests::assert_plain_invariants(&rendered);
        }
    }

    #[cfg(feature = "authentication")]
    #[tokio::test]
    async fn clear_cache_errors_preserve_plain_and_bypass_invalid_env_and_config() {
        let cli = cli(&[
            "lpcli",
            "--format",
            "plain",
            "--color",
            "always",
            "hardware-token",
            "clear-cache",
        ]);
        let env = output::Environment {
            format: Some("invalid".into()),
            ..Default::default()
        };
        let mut output = initial_error_output(&cli, &env, (true, true));
        let err = run_command(
            cli,
            || panic!("clear-cache must not load config"),
            || {
                Err(lpcli::error::LpError::HardwareToken(
                    "cache unavailable".into(),
                ))
            },
            &mut output,
            &env,
            (true, true),
        )
        .await
        .unwrap_err();
        let rendered = output.render_error(&err);
        assert!(rendered.starts_with("Error: "));
        assert!(rendered.contains("cache unavailable"));
        output::tests::assert_plain_invariants(&rendered);
    }
}

#[cfg(feature = "authentication")]
#[test]
fn expiry_parser_accepts_dates_and_rfc3339_offsets_as_instants() {
    for (input, expected) in [
        ("2026-12-31", "2026-12-31T00:00:00Z"),
        ("2026-12-31T12:00:00Z", "2026-12-31T12:00:00Z"),
        ("2026-12-31T14:00:00+02:00", "2026-12-31T12:00:00Z"),
    ] {
        assert_eq!(
            parse_expiry(input).unwrap().to_string(),
            expected,
            "{input}"
        );
    }
    for invalid in [
        "2026-02-30",
        "2026-12-31T12:00:00",
        "2026-12-31T12:00-04",
        "2026-12-31T12:00:00-04:00[America/New_York]",
        "31/12/2026",
        "",
    ] {
        let error = parse_expiry(invalid).unwrap_err();
        assert!(
            error.contains("YYYY-MM-DD or RFC 3339"),
            "{invalid}: {error}"
        );
    }
}

#[test]
fn launchpad_timestamps_deserialize_and_keep_cli_display_formats() {
    let task: bugs::BugTask = serde_json::from_value(serde_json::json!({
        "date_created": "2026-01-02T03:04:05.678901+00:00",
    }))
    .unwrap();
    let date = task.date_created.unwrap();
    assert_eq!(date.strftime("%Y-%m-%d").to_string(), "2026-01-02");
    assert_eq!(
        date.strftime("%Y-%m-%d %H:%M UTC").to_string(),
        "2026-01-02 03:04 UTC"
    );

    let milestone: projects::Milestone = serde_json::from_value(serde_json::json!({
        "name": "1.0",
        "date_targeted": "2026-12-31",
    }))
    .unwrap();
    assert_eq!(milestone.date_targeted.unwrap().to_string(), "2026-12-31");
}

#[test]
fn hardware_cache_config_is_converted_without_overriding_zero() {
    assert_eq!(
        hardware_token_cache_timeout(&config::AppConfig::default()),
        std::time::Duration::from_secs(300)
    );
    for seconds in [0, 1, 600, 86_400] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        std::fs::write(
            &path,
            format!("[authentication]\nhardware_token_cache_seconds = {seconds}\n"),
        )
        .unwrap();
        let settings = config::load_from(&path).unwrap();
        assert_eq!(
            hardware_token_cache_timeout(&settings),
            std::time::Duration::from_secs(seconds)
        );
    }
}

fn parsed_read_policy(args: &[&str]) -> ReadAuthPolicy {
    let cli = Cli::try_parse_from(args).unwrap();
    read_auth_policy(&cli.command, cli_authenticated(&cli), cli.public)
}

#[cfg(feature = "authentication")]
#[test]
fn direct_reads_use_auth_by_default_and_support_explicit_public() {
    for args in [
        vec!["bug", "show", "--bug-id", "59"],
        vec!["bug", "comments", "--bug-id", "59"],
        vec!["bug", "tasks", "--bug-id", "59"],
        vec!["bug", "attachments", "--bug-id", "59"],
        vec!["bug", "watches", "--bug-id", "59"],
        vec!["person", "show", "--name", "ubuntu"],
        vec!["package", "ppa", "--owner", "ubuntu", "--ppa", "test"],
        vec!["project", "show", "--name", "ubuntu"],
        vec!["cve", "show", "--sequence", "2026-1234"],
        vec!["git", "show", "--path", "~ubuntu/test/+git/test"],
        vec!["git", "default", "--target", "ubuntu"],
        vec!["spec", "show", "--target", "ubuntu", "--name", "test"],
        vec!["question", "show", "--question-id", "59"],
        vec!["snap", "show", "--owner", "ubuntu", "--name", "test"],
        // Webhook reads were authenticated-only before the `authentication`
        // feature; they must still authenticate unless --public is explicit.
        vec!["webhook", "list", "--target", "launchpad"],
        vec![
            "webhook",
            "deliveries",
            "--webhook-url",
            "https://api.launchpad.net/devel/launchpad/+webhook/1",
        ],
    ] {
        let mut full = vec!["lpcli"];
        full.extend(args);
        assert_eq!(
            parsed_read_policy(&full),
            ReadAuthPolicy::Authenticated,
            "{full:?}"
        );
        let mut public = full.clone();
        public.push("--public");
        assert_eq!(parsed_read_policy(&public), ReadAuthPolicy::Anonymous);
        full.push("--authenticated");
        assert_eq!(
            parsed_read_policy(&full),
            ReadAuthPolicy::Authenticated,
            "{full:?}"
        );
    }
}

#[cfg(feature = "authentication")]
#[test]
fn private_inclusive_collections_and_identity_require_auth() {
    for args in [
        vec!["bug", "search", "--target", "ubuntu"],
        vec!["bug", "subscriptions", "--bug-id", "59"],
        vec!["person", "bugs", "--name", "ubuntu"],
        vec!["person", "ppas", "--name", "ubuntu"],
        vec!["person", "members", "--team", "ubuntu"],
        vec!["person", "search", "--query", "ubuntu"],
        vec!["person", "owned-teams", "--name", "ubuntu"],
        vec![
            "package",
            "ppa-sources",
            "--owner",
            "ubuntu",
            "--ppa",
            "test",
        ],
        vec!["package", "builds", "--owner", "ubuntu", "--ppa", "test"],
        vec!["project", "search", "--query", "test"],
        vec!["project", "list-series", "--project", "test"],
        vec!["git", "list-person-repos", "--name", "ubuntu"],
        vec!["git", "list", "--target", "launchpad"],
        vec!["git", "refs", "--path", "~ubuntu/test/+git/test"],
        vec!["git", "proposals", "--path", "~ubuntu/test/+git/test"],
        vec![
            "git",
            "comments",
            "--path",
            "~ubuntu/test/+git/test",
            "--id",
            "59",
        ],
        vec!["snap", "find", "--owner", "ubuntu"],
        vec!["snap", "builds", "--owner", "ubuntu", "--name", "test"],
        vec!["spec", "list", "--target", "test"],
        vec!["question", "search", "--target", "ubuntu"],
        vec!["webhook", "list", "--target", "ubuntu"],
        vec!["status"],
        vec!["hardware-token", "keys"],
        vec!["access-token", "list", "--project", "test"],
    ] {
        let mut full = vec!["lpcli"];
        full.extend(args);
        assert_eq!(
            parsed_read_policy(&full),
            ReadAuthPolicy::Authenticated,
            "{full:?}"
        );
    }
}

#[cfg(feature = "authentication")]
#[test]
fn mutations_never_use_anonymous_fallback() {
    for args in [
        vec!["bug", "add-comment", "--bug-id", "59", "--message", "test"],
        vec![
            "bug",
            "edit-comment",
            "--bug-id",
            "59",
            "--comment-index",
            "1",
            "--message",
            "test",
        ],
        vec![
            "bug",
            "delete-comment",
            "--bug-id",
            "59",
            "--comment-index",
            "1",
        ],
        vec!["bug", "subscribe", "--bug-id", "59", "--name", "ubuntu"],
        vec!["bug", "tag", "--bug-id", "59", "--add-tag", "test"],
        vec!["queue", "accept", "--name", "test", "--arch", "source"],
        vec!["queue", "reject", "--name", "test", "--arch", "source"],
        vec![
            "snap",
            "request-builds",
            "--owner",
            "ubuntu",
            "--name",
            "test",
        ],
        vec![
            "webhook",
            "ping",
            "--webhook-url",
            "https://api.launchpad.net/devel/test",
        ],
    ] {
        let mut full = vec!["lpcli"];
        full.extend(args);
        assert_eq!(
            parsed_read_policy(&full),
            ReadAuthPolicy::Authenticated,
            "{full:?}"
        );
    }
}

#[cfg(feature = "authentication")]
#[test]
fn public_distribution_reads_do_not_require_auth() {
    for args in [
        vec!["queue", "search", "--status", "New"],
        vec![
            "queue", "info", "--name", "test", "--arch", "source", "--status", "New",
        ],
        vec![
            "queue", "download", "--name", "test", "--arch", "source", "--status", "New",
        ],
        vec!["package", "list-series"],
        vec!["package", "search", "--series", "resolute"],
        vec!["package", "builds", "--series", "resolute"],
        vec!["bug", "remote-bug-trackers"],
    ] {
        let mut full = vec!["lpcli"];
        full.extend(args);
        assert_eq!(
            parsed_read_policy(&full),
            ReadAuthPolicy::Anonymous,
            "{full:?}"
        );
        full.insert(1, "--authenticated");
        assert_eq!(parsed_read_policy(&full), ReadAuthPolicy::Authenticated);
    }
}

#[cfg(feature = "authentication")]
fn mock_read_client(server: &httpmock::MockServer, signed: bool) -> LaunchpadClient {
    if signed {
        LaunchpadClient::new(Some(auth::Credentials::new(
            "lpcli",
            "test-token",
            "secret",
        )))
        .with_base_url(server.base_url())
    } else {
        LaunchpadClient::anonymous().with_base_url(server.base_url())
    }
}

#[cfg(not(feature = "authentication"))]
fn mock_read_client(server: &httpmock::MockServer, _signed: bool) -> LaunchpadClient {
    LaunchpadClient::anonymous().with_base_url(server.base_url())
}

#[cfg(feature = "authentication")]
#[test]
fn public_mode_conflicts_with_auth_and_rejects_mutations_and_identity() {
    assert!(
        Cli::try_parse_from([
            "lpcli",
            "--public",
            "--authenticated",
            "bug",
            "show",
            "--bug-id",
            "59"
        ])
        .is_err()
    );
    for args in [
        vec!["status"],
        vec!["hardware-token", "keys"],
        vec!["hardware-token", "clear-cache"],
        vec!["bug", "add-comment", "--bug-id", "59", "--message", "test"],
        vec!["queue", "accept", "--name", "test", "--arch", "source"],
    ] {
        let mut full = vec!["lpcli", "--public"];
        full.extend(args);
        let cli = Cli::try_parse_from(full).unwrap();
        assert!(validate_cli(&cli).is_err());
        assert_eq!(
            read_auth_policy(&cli.command, false, true),
            ReadAuthPolicy::Authenticated
        );
    }
    let cli = Cli::try_parse_from(["lpcli", "--public", "bug", "search"]).unwrap();
    assert!(validate_cli(&cli).is_ok());
    assert_eq!(
        parsed_read_policy(&[
            "lpcli",
            "queue",
            "search",
            "--status",
            "New",
            "--archive",
            "~owner/+archive/private"
        ]),
        ReadAuthPolicy::Authenticated
    );
    assert_eq!(
        parsed_read_policy(&[
            "lpcli",
            "queue",
            "search",
            "--status",
            "New",
            "--archive",
            "primary"
        ]),
        ReadAuthPolicy::Anonymous
    );
    for archive_args in [
        vec!["--ppa", "owner/test"],
        vec!["--archive", "ppa:owner/test"],
        vec!["--archive", "~owner/+archive/ubuntu/test"],
    ] {
        let mut args = vec!["lpcli", "queue", "search", "--status", "New"];
        args.extend(archive_args);
        assert_eq!(
            parsed_read_policy(&args),
            ReadAuthPolicy::Authenticated,
            "{args:?}"
        );
    }
    for args in [
        vec![
            "lpcli",
            "queue",
            "info",
            "--name",
            "test",
            "--arch",
            "source",
            "--status",
            "New",
            "--ppa",
            "owner/test",
        ],
        vec![
            "lpcli",
            "queue",
            "download",
            "--name",
            "test",
            "--arch",
            "source",
            "--status",
            "New",
            "--ppa",
            "owner/test",
        ],
        vec![
            "lpcli",
            "queue",
            "info",
            "--name",
            "test",
            "--arch",
            "source",
            "--status",
            "New",
            "--archive",
            "ppa:owner/test",
        ],
    ] {
        assert_eq!(
            parsed_read_policy(&args),
            ReadAuthPolicy::Authenticated,
            "{args:?}"
        );
    }
    for args in [
        vec![
            "lpcli", "queue", "search", "--distro", "Ubuntu", "--status", "New",
        ],
        vec![
            "lpcli",
            "queue",
            "search",
            "--status",
            "New",
            "--archive",
            "/ubuntu/+archive/primary/",
        ],
        vec![
            "lpcli",
            "queue",
            "search",
            "--status",
            "New",
            "--archive",
            "https://api.launchpad.net/devel/ubuntu/+archive/primary/",
        ],
        vec![
            "lpcli", "queue", "info", "--distro", "Ubuntu", "--name", "test", "--arch", "source",
            "--status", "New",
        ],
    ] {
        assert_eq!(
            parsed_read_policy(&args),
            ReadAuthPolicy::Anonymous,
            "{args:?}"
        );
    }
    assert_eq!(
        parsed_read_policy(&[
            "lpcli",
            "--public",
            "queue",
            "search",
            "--status",
            "New",
            "--ppa",
            "owner/test",
        ]),
        ReadAuthPolicy::Anonymous,
        "--public explicitly opts into anonymous reads, even for PPAs"
    );
}

#[cfg(feature = "authentication")]
#[test]
fn private_direct_reads_never_downgrade_missing_or_failed_credentials() {
    use lpcli::error::LpError;
    for authenticated in [false, true] {
        let mut args = vec!["lpcli", "bug", "show", "--bug-id", "59"];
        if authenticated {
            args.push("--authenticated");
        }
        let policy = parsed_read_policy(&args);
        assert!(matches!(
            read_client_with_auth(policy, || Err(LpError::NotAuthenticated)),
            Err(LpError::NotAuthenticated)
        ));
        for error in [
            LpError::HardwareKeyCancelled,
            LpError::Config("bad grant".into()),
            LpError::Keyring("unavailable".into()),
            LpError::HardwareTokenGrantRejected,
        ] {
            let expected = error.to_string();
            let result = read_client_with_auth(policy, || Err(error));
            assert_eq!(result.err().unwrap().to_string(), expected);
        }
    }
    assert!(
        read_client_with_auth(ReadAuthPolicy::Anonymous, || panic!(
            "--public must not load credentials"
        ))
        .is_ok()
    );
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn private_capable_metadata_is_signed_from_the_first_request() {
    for authenticated in [false, true] {
        let mut args = vec!["lpcli", "bug", "comments", "--bug-id", "59"];
        if authenticated {
            args.push("--authenticated");
        }
        let policy = parsed_read_policy(&args);
        let server = httpmock::MockServer::start_async().await;
        let signed = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/bugs/59/messages")
                    .header_matches("authorization", r#"oauth_token="test-token""#);
                then.status(200)
                    .body(r#"{"entries":[{"content":"private"}]}"#);
            })
            .await;
        let attachments = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/bugs/59/attachments")
                    .header_matches("authorization", r#"oauth_token="test-token""#);
                then.status(200).body(r#"{"entries":[]}"#);
            })
            .await;
        let loads = std::cell::Cell::new(0);
        let client = read_client_with_auth(policy, || {
            loads.set(loads.get() + 1);
            Ok(mock_read_client(&server, true))
        })
        .unwrap();
        let read = fetch_bug_comments(&client, 59).await.unwrap();
        assert_eq!(loads.get(), 1);
        assert_eq!(read.comments[0].content.as_deref(), Some("private"));
        signed.assert_async().await;
        attachments.assert_async().await;
    }
}

#[tokio::test]
async fn public_comments_do_not_load_auth_or_retry_on_denial() {
    for status in [200u16, 401, 403, 404, 500] {
        // Each `MockServer` is dedicated, so a cancelled concurrent attachments
        // request that arrives late stays isolated to this iteration.
        let server = httpmock::MockServer::start_async().await;
        let comments = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/bugs/59/messages")
                    .header_missing("authorization");
                then.status(status)
                    .body(r#"{"entries":[{"content":"public"}]}"#);
            })
            .await;
        let attachments = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/bugs/59/attachments")
                    .header_missing("authorization");
                then.status(200).body(r#"{"entries":[]}"#);
            })
            .await;
        let client = read_client_with_auth(ReadAuthPolicy::Anonymous, || panic!("must not prompt"))
            .unwrap()
            .with_base_url(server.base_url());
        let result = fetch_bug_comments(&client, 59).await;
        assert_eq!(result.is_ok(), status == 200);
        comments.assert_async().await;
        if status == 200 {
            attachments.assert_async().await;
        } else {
            // `fetch_bug_comments` uses `tokio::try_join!`, which cancels the
            // concurrent attachments request if `get_bug_comments` errors first.
            mock_support::assert_calls_at_most(&attachments, 1).await;
        }
    }
}

#[tokio::test]
async fn failed_page_exposes_no_partial_data_and_is_not_replayed() {
    let server = httpmock::MockServer::start_async().await;
    let first = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET).path("/bugs/59/messages");
            then.status(200).body(
                serde_json::json!({
                    "entries": [{"content": "must not render"}],
                    "next_collection_link": format!("{}/next", server.base_url()),
                })
                .to_string(),
            );
        })
        .await;
    let next = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET).path("/next");
            then.status(401);
        })
        .await;
    let attachments = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/bugs/59/attachments");
            then.status(200).body(r#"{"entries":[]}"#);
        })
        .await;
    let client = mock_read_client(&server, true);
    let result = fetch_bug_comments(&client, 59).await;
    assert!(matches!(
        result,
        Err(lpcli::error::LpError::Api { status: 401, .. })
    ));
    first.assert_async().await;
    next.assert_async().await;
    mock_support::assert_calls_at_most(&attachments, 1).await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn optional_url_enrichment_is_tolerant_and_off_origin_unsigned() {
    let api = httpmock::MockServer::start_async().await;
    let files = httpmock::MockServer::start_async().await;
    let signed = mock_read_client(&api, true);
    let local = api
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/attachment")
                .header_matches("authorization", r#"oauth_token="test-token""#);
            then.status(302)
                .header("location", format!("{}/file", files.base_url()));
        })
        .await;
    let external_leaked = files
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/denied")
                .header_exists("authorization");
            then.status(500)
                .body("unexpected Authorization header sent off-origin");
        })
        .await;
    let external = files
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/denied")
                .header_missing("authorization");
            then.status(403);
        })
        .await;
    let attachments: Vec<bugs::BugAttachment> = serde_json::from_value(serde_json::json!([
        {"data_link": format!("{}/attachment", api.base_url())},
        {"data_link": format!("{}/denied", files.base_url())},
        {"data_link": "not a URL"}, {}
    ]))
    .unwrap();
    let urls = resolve_all_attachment_urls(&signed, &attachments).await;
    assert_eq!(
        urls,
        vec![
            format!("{}/file", files.base_url()),
            "—".into(),
            "—".into(),
            "—".into()
        ]
    );
    local.assert_async().await;
    external.assert_async().await;
    external_leaked.assert_calls_async(0).await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn metadata_auth_is_not_sent_to_transfers_or_redirected_hosts() {
    let api = httpmock::MockServer::start_async().await;
    let files = httpmock::MockServer::start_async().await;
    let metadata = api
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/metadata")
                .header_matches("authorization", r#"oauth_token="test-token""#);
            then.status(200).body(
                serde_json::json!([
                    format!("{}/source.dsc", api.base_url()),
                    format!("{}/direct.tar", files.base_url())
                ])
                .to_string(),
            );
        })
        .await;
    let redirect = api
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/source.dsc")
                .header_missing("authorization");
            then.status(302)
                .header("location", format!("{}/source.dsc", files.base_url()));
        })
        .await;
    let transfer = files
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/source.dsc")
                .header_missing("authorization");
            then.status(200).body("source");
        })
        .await;
    let direct = files
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/direct.tar")
                .header_missing("authorization");
            then.status(200).body("archive");
        })
        .await;
    let client = mock_read_client(&api, true);
    let urls: Vec<String> = client.get("/metadata").await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let outcomes = download_public_files(&urls, dir.path()).await.unwrap();
    assert!(
        outcomes
            .iter()
            .all(|o| matches!(o, download::DownloadOutcome::Success(_)))
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("source.dsc")).unwrap(),
        "source"
    );
    metadata.assert_async().await;
    redirect.assert_async().await;
    transfer.assert_async().await;
    direct.assert_async().await;
}

#[tokio::test]
async fn queue_info_targets_the_resolved_archive() {
    for (archive_arg, ppa, signed) in [
        (None, None, false),
        (Some("primary"), None, false),
        (
            None,
            Some(PpaRef {
                owner: "owner".into(),
                name: "test".into(),
            }),
            true,
        ),
        (Some("ppa:owner/test"), None, true),
    ] {
        let server = httpmock::MockServer::start_async().await;
        let client = mock_read_client(&server, signed);
        let archive = resolve_queue_archive(&client, "ubuntu", archive_arg, ppa.as_ref()).unwrap();
        if archive_arg.is_some_and(|value| value.starts_with("ppa:")) || ppa.is_some() {
            assert_eq!(archive.label, "~owner/test");
        } else {
            assert_eq!(archive.label, "ubuntu");
        }
        let uploads = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/ubuntu/noble")
                    .query_param("ws.op", "getPackageUploads")
                    .query_param("archive", &archive.api_url);
                then.status(200).body(r#"{"entries":[]}"#);
            })
            .await;
        let err = handle_queue_info(
            &Display::from_width(100),
            &client,
            "curl".into(),
            None,
            "New".into(),
            QueueArch::Source,
            &archive,
            "ubuntu".into(),
            Some("noble".into()),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, lpcli::error::LpError::LocalNotFound(_)));
        uploads.assert_async().await;
    }
}

#[test]
fn queue_ppa_references_parse_and_resolve() {
    let client = LaunchpadClient::anonymous().with_base_url("https://api.example.test/devel");
    let base = "https://api.example.test/devel";
    let ppa = parse_ppa_ref("my-username/my-ppa").unwrap();
    assert_eq!(ppa.label(), "~my-username/my-ppa");

    let archive = resolve_queue_archive(&client, "ubuntu", None, Some(&ppa)).unwrap();
    assert_eq!(
        archive.api_url,
        format!("{base}/~my-username/+archive/ubuntu/my-ppa")
    );
    assert_eq!(archive.label, "~my-username/my-ppa");

    for archive_arg in [
        "ppa:my-username/my-ppa",
        "~my-username/+archive/ubuntu/my-ppa",
        "https://api.example.test/devel/~my-username/+archive/ubuntu/my-ppa",
    ] {
        let archive = resolve_queue_archive(&client, "ubuntu", Some(archive_arg), None).unwrap();
        assert_eq!(
            archive.api_url,
            format!("{base}/~my-username/+archive/ubuntu/my-ppa")
        );
        assert_eq!(archive.label, "~my-username/my-ppa", "{archive_arg}");
    }

    for archive_arg in [
        None,
        Some("primary"),
        Some("ubuntu/+archive/primary"),
        Some("https://api.example.test/devel/ubuntu/+archive/primary"),
    ] {
        let archive = resolve_queue_archive(&client, "ubuntu", archive_arg, None).unwrap();
        assert_eq!(
            archive.api_url,
            format!("{base}/ubuntu/+archive/primary"),
            "{archive_arg:?}"
        );
        assert_eq!(archive.label, "ubuntu", "{archive_arg:?}");
    }

    let archive = resolve_queue_archive(&client, "ubuntu", Some("partner"), None).unwrap();
    assert_eq!(archive.api_url, format!("{base}/ubuntu/+archive/partner"));
    assert_eq!(archive.label, "ubuntu/partner");

    assert!(resolve_queue_archive(&client, "debian", None, Some(&ppa)).is_err());
    for archive_arg in [
        "ppa:my-username/my-ppa",
        "~my-username/+archive/ubuntu/my-ppa",
        "https://api.example.test/devel/~my-username/+archive/ubuntu/my-ppa",
    ] {
        assert!(
            resolve_queue_archive(&client, "debian", Some(archive_arg), None).is_err(),
            "{archive_arg}"
        );
    }
    assert!(resolve_queue_archive(&client, "ubuntu", Some("ppa:"), None).is_err());
    assert!(resolve_queue_archive(&client, "ubuntu", Some("  "), None).is_err());
}

#[test]
fn queue_ppa_reference_rejects_invalid_owner_or_name() {
    for value in [
        "owner",
        "owner/",
        "/name",
        "owner/a/b",
        "~owner/name",
        "owner name/test",
        "owner/na me",
        "owner/test?status=Done",
        "owner/test#fragment",
        "owner/test&x=1",
    ] {
        assert!(parse_ppa_ref(value).is_err(), "{value}");
    }
}

#[test]
fn queue_commands_accept_archive_and_ppa_flags() {
    let good_cases = [
        vec![
            "lpcli",
            "queue",
            "search",
            "--status",
            "New",
            "--ppa",
            "owner/test",
        ],
        vec![
            "lpcli",
            "queue",
            "download",
            "--name",
            "curl",
            "--status",
            "New",
            "--arch",
            "source",
            "--ppa",
            "owner/test",
        ],
        vec![
            "lpcli",
            "queue",
            "info",
            "--name",
            "curl",
            "--status",
            "New",
            "--arch",
            "source",
            "--ppa",
            "owner/test",
        ],
        #[cfg(feature = "authentication")]
        vec![
            "lpcli",
            "queue",
            "accept",
            "--name",
            "curl",
            "--arch",
            "source",
            "--ppa",
            "owner/test",
        ],
        #[cfg(feature = "authentication")]
        vec![
            "lpcli",
            "queue",
            "reject",
            "--name",
            "curl",
            "--arch",
            "source",
            "--ppa",
            "owner/test",
        ],
    ];
    for args in good_cases {
        Cli::try_parse_from(&args).unwrap_or_else(|error| panic!("{args:?}: {error}"));
    }

    let bad_cases = [
        vec![
            "lpcli",
            "queue",
            "search",
            "--status",
            "New",
            "--archive",
            "primary",
            "--ppa",
            "owner/test",
        ],
        vec![
            "lpcli", "queue", "search", "--status", "New", "--ppa", "owner",
        ],
        #[cfg(feature = "authentication")]
        vec![
            "lpcli",
            "queue",
            "accept",
            "--name",
            "curl",
            "--arch",
            "source",
            "--archive",
            "primary",
            "--ppa",
            "owner/test",
        ],
    ];
    for args in bad_cases {
        assert!(Cli::try_parse_from(&args).is_err(), "{args:?}");
    }
}

fn queue_upload_body(server: &httpmock::MockServer) -> String {
    serde_json::json!({
        "entries": [{
            "self_link": format!("{}/ubuntu/noble/+upload/1", server.base_url()),
            "package_name": "curl",
            "package_version": "8.5.0-2ubuntu10",
            "display_arches": "source",
            "status": "Unapproved"
        }]
    })
    .to_string()
}

#[cfg(feature = "authentication")]
fn with_queue_upload_query(
    when: httpmock::When,
    archive: &QueueArchive,
    status: &str,
) -> httpmock::When {
    when.query_param("ws.op", "getPackageUploads")
        .query_param("archive", &archive.api_url)
        .query_param("status", status)
        .query_param("name", "curl")
        .query_param("exact_match", "true")
}

#[tokio::test]
async fn queue_search_targets_ppa_archive() {
    let server = httpmock::MockServer::start_async().await;
    let client = mock_read_client(&server, true);
    let ppa = parse_ppa_ref("owner/test").unwrap();
    let archive = resolve_queue_archive(&client, "ubuntu", None, Some(&ppa)).unwrap();
    let body = queue_upload_body(&server);
    let uploads = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/ubuntu/noble")
                .query_param("ws.op", "getPackageUploads")
                .query_param("archive", &archive.api_url)
                .query_param("status", "Done")
                .query_param("name", "curl")
                .query_param("ws.size", "30");
            then.status(200).body(&body);
        })
        .await;

    handle_queue_search(
        &Display::from_width(100),
        &client,
        None,
        Some("Done".into()),
        Some("curl".into()),
        None,
        false,
        &archive,
        "ubuntu".into(),
        Some("noble".into()),
        30,
    )
    .await
    .unwrap();

    uploads.assert_async().await;
}

#[tokio::test]
async fn queue_search_reports_permission_errors_with_archive() {
    let server = httpmock::MockServer::start_async().await;
    let client = mock_read_client(&server, true);
    let ppa = parse_ppa_ref("owner/test").unwrap();
    let archive = resolve_queue_archive(&client, "ubuntu", None, Some(&ppa)).unwrap();
    let uploads = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/ubuntu/noble")
                .query_param("ws.op", "getPackageUploads")
                .query_param("archive", &archive.api_url);
            then.status(403).body("Forbidden");
        })
        .await;

    match handle_queue_search(
        &Display::from_width(100),
        &client,
        None,
        Some("Done".into()),
        None,
        None,
        false,
        &archive,
        "ubuntu".into(),
        Some("noble".into()),
        30,
    )
    .await
    .unwrap_err()
    {
        lpcli::error::LpError::Unauthorized(message) => {
            assert!(message.contains("permission to read"), "{message}");
            assert!(message.contains("~owner/test"), "{message}");
            assert!(message.contains("ubuntu/noble"), "{message}");
        }
        other => panic!("unexpected error: {other:?}"),
    }
    uploads.assert_async().await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn queue_accept_targets_ppa_archive() {
    let server = httpmock::MockServer::start_async().await;
    let client = mock_read_client(&server, true);
    let ppa = parse_ppa_ref("owner/test").unwrap();
    let archive = resolve_queue_archive(&client, "ubuntu", None, Some(&ppa)).unwrap();
    let body = queue_upload_body(&server);
    let uploads = server
        .mock_async(|when, then| {
            with_queue_upload_query(
                when.method(httpmock::Method::GET).path("/ubuntu/noble"),
                &archive,
                "Unapproved",
            );
            then.status(200).body(&body);
        })
        .await;
    let accept = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::POST)
                .path("/ubuntu/noble/+upload/1")
                .form_urlencoded_tuple("ws.op", "acceptFromQueue");
            then.status(200);
        })
        .await;

    handle_queue_accept(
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

    uploads.assert_async().await;
    accept.assert_async().await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn queue_reject_targets_ppa_archive_and_sends_comment() {
    let server = httpmock::MockServer::start_async().await;
    let client = mock_read_client(&server, true);
    let ppa = parse_ppa_ref("owner/test").unwrap();
    let archive = resolve_queue_archive(&client, "ubuntu", None, Some(&ppa)).unwrap();
    let body = queue_upload_body(&server);
    let uploads = server
        .mock_async(|when, then| {
            with_queue_upload_query(
                when.method(httpmock::Method::GET).path("/ubuntu/noble"),
                &archive,
                "Unapproved",
            );
            then.status(200).body(&body);
        })
        .await;
    let reject = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::POST)
                .path("/ubuntu/noble/+upload/1")
                .form_urlencoded_tuple("ws.op", "rejectFromQueue")
                .form_urlencoded_tuple("comment", "Needs a bug fix.");
            then.status(200);
        })
        .await;

    handle_queue_reject(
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

    uploads.assert_async().await;
    reject.assert_async().await;
}

#[cfg(feature = "authentication")]
#[tokio::test]
async fn queue_mutations_report_permission_errors_with_archive() {
    for (action, status) in [("accept", 403u16), ("reject", 401u16)] {
        let server = httpmock::MockServer::start_async().await;
        let client = mock_read_client(&server, true);
        let ppa = parse_ppa_ref("owner/test").unwrap();
        let archive = resolve_queue_archive(&client, "ubuntu", None, Some(&ppa)).unwrap();
        let body = queue_upload_body(&server);
        let uploads = server
            .mock_async(|when, then| {
                with_queue_upload_query(
                    when.method(httpmock::Method::GET).path("/ubuntu/noble"),
                    &archive,
                    "Unapproved",
                );
                then.status(200).body(&body);
            })
            .await;
        let mutation = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::POST)
                    .path("/ubuntu/noble/+upload/1");
                then.status(status).body("Forbidden");
            })
            .await;

        let result = if action == "accept" {
            handle_queue_accept(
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
        } else {
            handle_queue_reject(
                &client,
                "curl".into(),
                None,
                "Unapproved".into(),
                QueueArch::Source,
                &archive,
                None,
                "ubuntu".into(),
                Some("noble".into()),
            )
            .await
        };

        match result.unwrap_err() {
            lpcli::error::LpError::Unauthorized(message) => {
                assert!(message.contains("queue-admin permission"), "{message}");
                assert!(message.contains(action), "{message}");
                assert!(message.contains("~owner/test"), "{message}");
                assert!(message.contains("ubuntu/noble"), "{message}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
        uploads.assert_async().await;
        mutation.assert_async().await;
    }
}

#[cfg(feature = "authentication")]
#[test]
fn cli_hardware_registration_can_use_classic_credentials() {
    for classic in [false, true] {
        let mut args = vec!["lpcli", "hardware-token", "register", "Backup key"];
        if classic {
            args.push("--classic");
        }
        let cli = Cli::try_parse_from(args).unwrap();
        match cli.command {
            Command::HardwareToken(HardwareTokenCommand::Register {
                name,
                classic: parsed_classic,
            }) => {
                assert_eq!(name, "Backup key");
                assert_eq!(parsed_classic, classic);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }
}

// -----------------------------------------------------------------------
// Helpers shared by multiple tests
// -----------------------------------------------------------------------

/// Build a minimal `BugTask` whose only meaningful field is `target_link`.
#[cfg(feature = "authentication")]
fn make_task(target_link: &str) -> bugs::BugTask {
    bugs::BugTask {
        self_link: Some(format!(
            "https://api.launchpad.net/devel{target_link}/+bugtask"
        )),
        bug_link: Some("https://api.launchpad.net/devel/bugs/1".to_string()),
        title: Some("Test bug".to_string()),
        status: Some("New".to_string()),
        importance: Some("Undecided".to_string()),
        assignee_link: None,
        date_created: None,
        bug_target_display_name: None,
        target_link: Some(format!("https://api.launchpad.net/devel{target_link}")),
        bug_watch_link: None,
    }
}

/// A representative set of tasks covering several targets, series, and
/// also series-less rows (distribution-level and upstream project tasks).
#[cfg(feature = "authentication")]
fn sample_tasks() -> Vec<bugs::BugTask> {
    vec![
        // rust-alacritty: noble and jammy only
        make_task("/ubuntu/noble/+source/rust-alacritty"),
        make_task("/ubuntu/jammy/+source/rust-alacritty"),
        // rust-eza: noble, jammy, and focal
        make_task("/ubuntu/noble/+source/rust-eza"),
        make_task("/ubuntu/jammy/+source/rust-eza"),
        make_task("/ubuntu/focal/+source/rust-eza"),
        // Series-less rows — included when SeriesFilter::All is used
        make_task("/ubuntu/+source/rust-alacritty"),
        make_task("/rust-alacritty"),
    ]
}

/// Extract the target_link strings from a slice of task references so that
/// test assertions stay readable.
#[cfg(feature = "authentication")]
fn target_links<'a>(tasks: &'a [&'a bugs::BugTask]) -> Vec<&'a str> {
    tasks
        .iter()
        .filter_map(|t| t.target_link.as_deref())
        .collect()
}

// -----------------------------------------------------------------------
// parse_comma_separated
// -----------------------------------------------------------------------

#[cfg(feature = "authentication")]
#[test]
fn parse_comma_separated_single() {
    assert_eq!(parse_comma_separated("noble"), vec!["noble"]);
}

#[cfg(feature = "authentication")]
#[test]
fn parse_comma_separated_two() {
    assert_eq!(
        parse_comma_separated("noble, jammy"),
        vec!["noble", "jammy"]
    );
}

#[cfg(feature = "authentication")]
#[test]
fn parse_comma_separated_trims_whitespace() {
    assert_eq!(
        parse_comma_separated("  noble  ,  jammy  "),
        vec!["noble", "jammy"]
    );
}

#[cfg(feature = "authentication")]
#[test]
fn parse_comma_separated_ignores_empty_segments() {
    assert_eq!(
        parse_comma_separated(",noble,,jammy,"),
        vec!["noble", "jammy"]
    );
}

// -----------------------------------------------------------------------
// Ubuntu series and pocket parsing
// -----------------------------------------------------------------------

#[test]
fn validate_ubuntu_series_accepts_code_name_and_version() {
    assert!(validate_ubuntu_series("noble").is_ok());
    assert!(validate_ubuntu_series("Noble Numbat").is_ok());
    assert!(validate_ubuntu_series("24.04").is_ok());
    assert!(validate_ubuntu_series("devel").is_ok());
}

#[test]
fn validate_ubuntu_series_rejects_unknown_series() {
    let err = validate_ubuntu_series("not-a-series").unwrap_err();
    assert!(err.contains("not-a-series"), "err: {err}");
    assert!(err.contains("noble"), "err: {err}");
}

#[cfg(feature = "authentication")]
#[test]
fn validate_ubuntu_series_list_trims_and_skips_empty_entries() {
    assert!(validate_ubuntu_series_list("  noble  ,, jammy , ").is_ok());
    assert!(validate_ubuntu_series_list("Noble Numbat, 24.04").is_ok());
    assert!(validate_ubuntu_series_list("noble, not-a-series").is_err());
}

#[test]
fn pocket_parser_is_case_insensitive() {
    assert_eq!(parse_pocket("Security").unwrap(), Pocket::Security);
    assert_eq!(parse_pocket("security").unwrap(), Pocket::Security);
    assert_eq!(parse_pocket("SECURITY").unwrap(), Pocket::Security);
}

#[test]
fn pocket_parser_rejects_invalid_pocket() {
    let err = parse_pocket("testing").unwrap_err();
    assert!(err.contains("testing"), "err: {err}");
    assert!(err.contains("release"), "err: {err}");
}

#[test]
fn queue_status_parser_returns_launchpad_spelling() {
    for (input, expected) in [
        ("new", "New"),
        ("unapproved", "Unapproved"),
        ("accepted", "Accepted"),
        ("done", "Done"),
        ("rejected", "Rejected"),
        ("New", "New"),
        ("UNAPPROVED", "Unapproved"),
        (" Done ", "Done"),
    ] {
        assert_eq!(
            parse_queue_status(input).unwrap(),
            expected,
            "input: {input}"
        );
    }
}

#[test]
fn queue_status_parser_rejects_unknown_status() {
    let err = parse_queue_status("pending").unwrap_err();
    assert!(err.contains("pending"), "err: {err}");
    assert!(
        err.contains("new, unapproved, accepted, done, rejected"),
        "err: {err}"
    );
    assert!(parse_queue_status("").is_err());
}

#[test]
fn build_state_parser_accepts_canonical_names_and_aliases() {
    for (input, expected) in [
        ("success", "Successfully built"),
        ("Successfully built", "Successfully built"),
        ("successfully-built", "Successfully built"),
        ("failed", "Failed to build"),
        ("FAILED_TO_BUILD", "Failed to build"),
        ("building", "Currently building"),
        ("needs-build", "Needs building"),
        ("dep-wait", "Dependency wait"),
        ("superseded", "Build for superseded Source"),
        ("cancelled", "Cancelled build"),
    ] {
        assert_eq!(
            parse_build_state(input).unwrap(),
            expected,
            "input: {input}"
        );
    }
}

#[test]
fn build_state_parser_rejects_unknown_state() {
    let err = parse_build_state("exploded").unwrap_err();
    assert!(err.contains("exploded"), "err: {err}");
    assert!(err.contains("successfully built"), "err: {err}");
    assert!(parse_build_state("").is_err());
}

#[test]
fn build_arch_parser_normalizes_and_rejects_unknown() {
    assert_eq!(parse_build_arch("AMD64").unwrap(), "amd64");
    assert_eq!(parse_build_arch(" amd64v3 ").unwrap(), "amd64v3");
    let err = parse_build_arch("source").unwrap_err();
    assert!(err.contains("source"), "err: {err}");
    assert!(parse_build_arch("nonsense").is_err());
}

#[test]
fn package_builds_cli_validation() {
    for bad in [
        &[
            "lpcli", "package", "builds", "--series", "noble", "--limit", "0",
        ][..],
        &["lpcli", "package", "builds"][..],
        &[
            "lpcli", "package", "builds", "--owner", "jdoe", "--ppa", "ppa", "--distro", "debian",
        ][..],
        &["lpcli", "package", "builds", "--owner", " ", "--ppa", "ppa"][..],
        &["lpcli", "package", "builds", "--owner", "jdoe", "--ppa", ""][..],
    ] {
        let result = Cli::try_parse_from(bad).and_then(|cli| validate_cli(&cli));
        assert!(result.is_err(), "expected validation failure for {bad:?}");
    }

    for good in [
        &["lpcli", "package", "builds", "--series", "24.04"][..],
        &[
            "lpcli", "package", "builds", "--series", "Noble", "--limit", "1",
        ][..],
        &[
            "lpcli", "package", "builds", "--owner", "jdoe", "--ppa", "ppa", "--series", "24.04",
        ][..],
        &[
            "lpcli",
            "package",
            "builds",
            "--ppa",
            "jdoe/ppa",
            "--arch",
            "amd64",
            "--arch",
            "arm64",
            "--state",
            "failed",
            "--exclude-state",
            "dep-wait",
            "--pocket",
            "release",
        ][..],
    ] {
        let cli = Cli::try_parse_from(good).unwrap_or_else(|e| panic!("{good:?}: {e}"));
        validate_cli(&cli).unwrap_or_else(|e| panic!("{good:?}: {e}"));
    }
}

#[test]
fn resolve_ppa_args_supports_both_conventions_and_rejects_ambiguous() {
    assert_eq!(resolve_ppa_args(None, None).unwrap(), None);
    let slash = resolve_ppa_args(None, Some("jdoe/my-ppa"))
        .unwrap()
        .unwrap();
    assert_eq!(slash.label(), "~jdoe/my-ppa");
    let split = resolve_ppa_args(Some("jdoe"), Some("my-ppa"))
        .unwrap()
        .unwrap();
    assert_eq!(split, slash);

    for bad in [
        (Some("jdoe"), None),
        (None, Some("my-ppa")),
        (Some("jdoe"), Some("jdoe/my-ppa")),
        (Some("~jdoe"), Some("my-ppa")),
        (Some(""), Some("my-ppa")),
        (Some("jdoe"), Some("")),
    ] {
        assert!(resolve_ppa_args(bad.0, bad.1).is_err(), "{bad:?}");
    }
}

#[test]
fn package_build_subcommands_validation_policy_and_no_input() {
    let bad = [
        &["lpcli", "package", "build", "show"][..],
        &["lpcli", "package", "build", "show", "--build-id", "0"][..],
        &[
            "lpcli",
            "package",
            "build",
            "show",
            "--build-url",
            "ftp://example.com/build/1",
        ][..],
        &[
            "lpcli",
            "package",
            "build",
            "show",
            "--build-url",
            "https://api.launchpad.net/devel/ubuntu/noble",
        ][..],
        &[
            "lpcli",
            "package",
            "build",
            "show",
            "--build-url",
            "https://api.launchpad.net/devel/ubuntu/+archive/primary/+build/0",
        ][..],
        &[
            "lpcli",
            "package",
            "build",
            "show",
            "--build-url",
            "https://api.launchpad.net/devel/ubuntu/+archive/primary/+build/42?ws.op=cancel",
        ][..],
        &[
            "lpcli",
            "package",
            "build",
            "show",
            "--build-url",
            "https://api.launchpad.net/devel/ubuntu/+archive/primary/+build/42#frag",
        ][..],
        &[
            "lpcli",
            "package",
            "build",
            "show",
            "--build-id",
            "1",
            "--build-url",
            "https://api.launchpad.net/devel/ubuntu/+archive/primary/+build/1",
        ][..],
        &["lpcli", "package", "build", "logs"][..],
        &[
            "lpcli",
            "package",
            "build",
            "logs",
            "--build-id",
            "1",
            "--state",
            "failed",
        ][..],
        // TSV is not supported for single/logs/retry.
        &[
            "lpcli",
            "--format",
            "tsv",
            "package",
            "build",
            "show",
            "--build-id",
            "42",
        ][..],
        // Bulk retry requires explicit --state.
        #[cfg(feature = "authentication")]
        &[
            "lpcli",
            "package",
            "build",
            "retry",
            "--ppa",
            "jdoe/myppa",
            "--series",
            "noble",
        ][..],
        // Bulk retry without --yes / --dry-run rejects --no-input.
        #[cfg(feature = "authentication")]
        &[
            "lpcli",
            "--no-input",
            "package",
            "build",
            "retry",
            "--ppa",
            "jdoe/myppa",
            "--state",
            "failed",
        ][..],
        // Mutations forbid --public.
        #[cfg(feature = "authentication")]
        &[
            "lpcli",
            "--public",
            "package",
            "build",
            "retry",
            "--build-id",
            "42",
        ][..],
        // --save-logs must not be empty.
        #[cfg(feature = "authentication")]
        &[
            "lpcli",
            "package",
            "build",
            "retry",
            "--build-id",
            "42",
            "--save-logs",
            "  ",
        ][..],
    ];
    for bad in bad {
        let result = Cli::try_parse_from(bad).and_then(|cli| validate_cli(&cli));
        assert!(result.is_err(), "expected validation failure for {bad:?}");
    }

    // Credentials embedded in --build-url are rejected without echoing the secret.
    let creds_url_err = Cli::try_parse_from([
        "lpcli",
        "package",
        "build",
        "show",
        "--build-url",
        "https://user:supersecretpw@api.launchpad.net/devel/ubuntu/+archive/primary/+build/42",
    ])
    .and_then(|cli| validate_cli(&cli))
    .unwrap_err()
    .to_string();
    assert!(!creds_url_err.contains("supersecretpw"), "{creds_url_err}");

    let good = [
        &[
            "lpcli",
            "--public",
            "package",
            "build",
            "show",
            "--build-id",
            "42",
        ][..],
        &[
            "lpcli",
            "--public",
            "package",
            "build",
            "logs",
            "--ppa",
            "jdoe/myppa",
            "--state",
            "failed",
            "-O",
            "./logs",
            "--include-upload-logs",
        ][..],
        #[cfg(feature = "authentication")]
        &[
            "lpcli",
            "--no-input",
            "package",
            "build",
            "retry",
            "--build-id",
            "42",
            "--quiet",
        ][..],
        #[cfg(feature = "authentication")]
        &[
            "lpcli",
            "--no-input",
            "package",
            "build",
            "retry",
            "--ppa",
            "jdoe/myppa",
            "--state",
            "failed",
            "--dry-run",
        ][..],
        #[cfg(feature = "authentication")]
        &[
            "lpcli",
            "--no-input",
            "package",
            "build",
            "retry",
            "--ppa",
            "jdoe/myppa",
            "--state",
            "failed",
            "--save-logs",
            "./logs",
            "--yes",
            "--quiet",
        ][..],
    ];
    for good in good {
        let cli = Cli::try_parse_from(good).unwrap_or_else(|e| panic!("{good:?}: {e}"));
        validate_cli(&cli).unwrap_or_else(|e| panic!("{good:?}: {e}"));
    }

    // Auth policies: primary archive read commands default Anonymous; PPAs and build-url default Authenticated; retry always Authenticated.
    assert_eq!(
        parsed_read_policy(&["lpcli", "package", "build", "show", "--build-id", "42"]),
        ReadAuthPolicy::Anonymous
    );
    assert_eq!(
        parsed_read_policy(&["lpcli", "package", "build", "logs", "--series", "noble"]),
        ReadAuthPolicy::Anonymous
    );
    #[cfg(feature = "authentication")]
    {
        assert_eq!(
            parsed_read_policy(&[
                "lpcli",
                "package",
                "build",
                "show",
                "--build-id",
                "42",
                "--ppa",
                "jdoe/myppa"
            ]),
            ReadAuthPolicy::Authenticated
        );
        assert_eq!(
            parsed_read_policy(&["lpcli", "package", "build", "logs", "--ppa", "jdoe/myppa"]),
            ReadAuthPolicy::Authenticated
        );
        assert_eq!(
            parsed_read_policy(&["lpcli", "package", "build", "retry", "--build-id", "42"]),
            ReadAuthPolicy::Authenticated
        );
    }
}

#[test]
fn cli_queue_search_accepts_lowercase_status() {
    let cli = Cli::try_parse_from([
        "lpcli", "queue", "search", "--pocket", "proposed", "--status", "new",
    ])
    .unwrap();
    match cli.command {
        Command::Queue(QueueCommand::Search { pocket, status, .. }) => {
            assert_eq!(pocket, Some(Pocket::Proposed));
            assert_eq!(status.as_deref(), Some("New"));
        }
        other => panic!("unexpected command: {other:?}"),
    }
}

#[test]
fn cli_queue_commands_normalise_status() {
    for subcommand in ["download", "info"] {
        let cli = Cli::try_parse_from([
            "lpcli",
            "queue",
            subcommand,
            "--name",
            "curl",
            "--status",
            "unapproved",
            "--arch",
            "source",
        ])
        .unwrap();
        let status = match cli.command {
            Command::Queue(
                QueueCommand::Download { status, .. } | QueueCommand::Info { status, .. },
            ) => status,
            other => panic!("unexpected command: {other:?}"),
        };
        assert_eq!(status, "Unapproved", "subcommand: {subcommand}");
    }
    #[cfg(feature = "authentication")]
    for subcommand in ["accept", "reject"] {
        let cli = Cli::try_parse_from([
            "lpcli",
            "queue",
            subcommand,
            "--name",
            "curl",
            "--status",
            "unapproved",
            "--arch",
            "source",
        ])
        .unwrap();
        let status = match cli.command {
            Command::Queue(
                QueueCommand::Accept { status, .. } | QueueCommand::Reject { status, .. },
            ) => status,
            other => panic!("unexpected command: {other:?}"),
        };
        assert_eq!(status, "Unapproved", "subcommand: {subcommand}");
    }
}

#[cfg(feature = "authentication")]
#[test]
fn cli_queue_accept_and_reject_default_to_new() {
    for subcommand in ["accept", "reject"] {
        let cli = Cli::try_parse_from([
            "lpcli", "queue", subcommand, "--name", "curl", "--arch", "source",
        ])
        .unwrap();
        match cli.command {
            Command::Queue(
                QueueCommand::Accept { status, .. } | QueueCommand::Reject { status, .. },
            ) => assert_eq!(status, "New", "subcommand: {subcommand}"),
            other => panic!("unexpected command: {other:?}"),
        }
    }
}

#[test]
fn cli_queue_rejects_unknown_status() {
    let result = Cli::try_parse_from(["lpcli", "queue", "search", "--status", "pending"]);
    assert!(result.is_err());
}

#[test]
fn pocket_launchpad_names_are_capitalised() {
    assert_eq!(pocket_launchpad_name(Pocket::Release), "Release");
    assert_eq!(pocket_launchpad_name(Pocket::Security), "Security");
    assert_eq!(pocket_launchpad_name(Pocket::Updates), "Updates");
    assert_eq!(pocket_launchpad_name(Pocket::Proposed), "Proposed");
    assert_eq!(pocket_launchpad_name(Pocket::Backports), "Backports");
}

#[test]
fn queue_arch_parser_accepts_architectures() {
    assert_eq!(
        parse_queue_arch("amd64").unwrap(),
        QueueArch::Arch(Architecture::Amd64)
    );
    assert_eq!(
        parse_queue_arch("ARM64").unwrap(),
        QueueArch::Arch(Architecture::Arm64)
    );
    assert_eq!(
        parse_queue_arch("riscv64").unwrap(),
        QueueArch::Arch(Architecture::Riscv64)
    );
}

#[test]
fn queue_arch_parser_accepts_special_values() {
    assert_eq!(parse_queue_arch("source").unwrap(), QueueArch::Source);
    assert_eq!(parse_queue_arch("SOURCE").unwrap(), QueueArch::Source);
    assert_eq!(parse_queue_arch("all").unwrap(), QueueArch::All);
    assert_eq!(parse_queue_arch("ALL").unwrap(), QueueArch::All);
}

#[test]
fn queue_arch_parser_rejects_unknown_arch() {
    let err = parse_queue_arch("not-an-arch").unwrap_err();
    assert!(err.contains("not-an-arch"), "err: {err}");
    assert!(err.contains("amd64"), "err: {err}");
    assert!(err.contains("source"), "err: {err}");
}

#[test]
fn queue_arch_display_is_canonical() {
    assert_eq!(QueueArch::Source.to_string(), "source");
    assert_eq!(QueueArch::All.to_string(), "all");
    assert_eq!(QueueArch::Arch(Architecture::Amd64).to_string(), "amd64");
}

#[test]
fn cli_rejects_invalid_arch() {
    let result = Cli::try_parse_from([
        "lpcli",
        "queue",
        "download",
        "--name",
        "curl",
        "--status",
        "New",
        "--arch",
        "not-an-arch",
    ]);
    assert!(result.is_err());
}

#[test]
fn cli_accepts_valid_arch() {
    let cli = Cli::try_parse_from([
        "lpcli", "queue", "download", "--name", "curl", "--status", "New", "--arch", "amd64",
    ])
    .unwrap();
    match cli.command {
        Command::Queue(QueueCommand::Download { arch, .. }) => {
            assert_eq!(arch, QueueArch::Arch(Architecture::Amd64));
        }
        other => panic!("unexpected command: {other:?}"),
    }
}

#[test]
fn canonical_series_uses_short_name_for_ubuntu() {
    assert_eq!(canonical_series("ubuntu", "Noble Numbat"), "noble");
    assert_eq!(canonical_series("Ubuntu", "24.04"), "noble");
}

#[test]
fn canonical_series_preserves_non_ubuntu_series() {
    assert_eq!(canonical_series("debian", "bookworm"), "bookworm");
    assert_eq!(canonical_series("debian", "Noble Numbat"), "Noble Numbat");
}

#[cfg(feature = "authentication")]
#[test]
fn canonical_series_list_normalises_ubuntu_series() {
    assert_eq!(
        canonical_series_list("ubuntu", "  Noble  ,, jammy , "),
        "noble, jammy"
    );
    assert_eq!(
        canonical_series_list("debian", "  bookworm  ,, trixie , "),
        "  bookworm  ,, trixie , "
    );
}

#[cfg(feature = "authentication")]
#[test]
fn canonical_bug_series_normalises_ubuntu_target() {
    let (series, many) = canonical_bug_series(
        Some("ubuntu"),
        Some("Noble".to_string()),
        Some("  Noble  ,, jammy , ".to_string()),
    );
    assert_eq!(series.as_deref(), Some("noble"));
    assert_eq!(many.as_deref(), Some("noble, jammy"));
}

#[cfg(feature = "authentication")]
#[test]
fn canonical_bug_series_preserves_non_ubuntu_target() {
    let (series, many) = canonical_bug_series(
        Some("debian"),
        Some("Bookworm".to_string()),
        Some("  bookworm  ,, trixie , ".to_string()),
    );
    assert_eq!(series.as_deref(), Some("Bookworm"));
    assert_eq!(many.as_deref(), Some("  bookworm  ,, trixie , "));
}

#[test]
fn validate_series_for_distro_rejects_invalid_ubuntu_series() {
    assert!(validate_series_for_distro("ubuntu", "not-a-series").is_err());
    assert!(validate_series_for_distro("debian", "not-a-series").is_ok());
}

#[test]
fn cli_rejects_invalid_pocket() {
    let result = Cli::try_parse_from([
        "lpcli", "package", "search", "--series", "noble", "--pocket", "testing",
    ]);
    assert!(result.is_err());
}

#[test]
fn cli_accepts_case_insensitive_pocket() {
    let cli = Cli::try_parse_from([
        "lpcli", "package", "search", "--series", "noble", "--pocket", "Release",
    ])
    .unwrap();
    match cli.command {
        Command::Package(PackageCommand::Search { pocket, .. }) => {
            assert_eq!(pocket, Some(Pocket::Release));
        }
        other => panic!("unexpected command: {other:?}"),
    }
}

#[test]
fn validate_cli_rejects_invalid_ubuntu_series_for_package() {
    let cli =
        Cli::try_parse_from(["lpcli", "package", "series", "--series", "not-a-series"]).unwrap();
    assert!(validate_cli(&cli).is_err());
}

#[test]
fn validate_cli_allows_non_ubuntu_series_for_package() {
    let cli = Cli::try_parse_from([
        "lpcli", "package", "series", "--series", "bookworm", "--distro", "debian",
    ])
    .unwrap();
    assert!(validate_cli(&cli).is_ok());
}

#[test]
fn package_changelog_cli_parsing_validation_and_auth_policy() {
    // Default project/distro series lookup uses Anonymous read policy.
    let cli = Cli::try_parse_from([
        "lpcli",
        "package",
        "changelog",
        "--name",
        "unbound",
        "--series",
        "noble",
    ])
    .unwrap();
    validate_cli(&cli).unwrap();
    assert_eq!(
        parsed_read_policy(&[
            "lpcli",
            "package",
            "changelog",
            "--name",
            "unbound",
            "--series",
            "noble",
        ]),
        ReadAuthPolicy::Anonymous
    );
    #[cfg(feature = "authentication")]
    assert_eq!(
        parsed_read_policy(&[
            "lpcli",
            "package",
            "changelog",
            "--name",
            "unbound",
            "--series",
            "noble",
            "--authenticated",
        ]),
        ReadAuthPolicy::Authenticated
    );

    // Optional --limit, --full, --version, --pocket, and --ppa parse cleanly.
    let cli_limit = Cli::try_parse_from([
        "lpcli",
        "package",
        "changelog",
        "-n",
        "unbound",
        "-s",
        "noble",
        "-v",
        "1.19.2-1ubuntu3.12",
        "-p",
        "security",
        "-l",
        "3",
    ])
    .unwrap();
    validate_cli(&cli_limit).unwrap();
    assert!(matches!(
        cli_limit.command,
        Command::Package(PackageCommand::Changelog {
            limit: Some(3),
            full: false,
            pocket: Some(Pocket::Security),
            ..
        })
    ));

    let cli_full = Cli::try_parse_from([
        "lpcli",
        "package",
        "changelog",
        "--name",
        "unbound",
        "--series",
        "noble",
        "--full",
    ])
    .unwrap();
    validate_cli(&cli_full).unwrap();
    assert!(matches!(
        cli_full.command,
        Command::Package(PackageCommand::Changelog {
            limit: None,
            full: true,
            ..
        })
    ));

    // --ppa makes --series optional and requires auth by default unless --public is passed.
    let cli_ppa = Cli::try_parse_from([
        "lpcli",
        "package",
        "changelog",
        "--name",
        "firefox",
        "--ppa",
        "mozillateam/ppa",
    ])
    .unwrap();
    validate_cli(&cli_ppa).unwrap();
    #[cfg(feature = "authentication")]
    assert_eq!(
        parsed_read_policy(&[
            "lpcli",
            "package",
            "changelog",
            "--name",
            "firefox",
            "--ppa",
            "mozillateam/ppa",
        ]),
        ReadAuthPolicy::Authenticated
    );
    assert_eq!(
        parsed_read_policy(&[
            "lpcli",
            "package",
            "changelog",
            "--name",
            "firefox",
            "--ppa",
            "mozillateam/ppa",
            "--public",
        ]),
        ReadAuthPolicy::Anonymous
    );

    // Invalid combinations rejected by clap or validate_cli.
    assert!(
        Cli::try_parse_from([
            "lpcli",
            "package",
            "changelog",
            "--name",
            "unbound",
            "--series",
            "noble",
            "--limit",
            "0",
        ])
        .is_err(),
        "--limit 0 must be rejected"
    );
    assert!(
        Cli::try_parse_from([
            "lpcli",
            "package",
            "changelog",
            "--name",
            "unbound",
            "--series",
            "noble",
            "--limit",
            "3",
            "--full",
        ])
        .is_err(),
        "--limit and --full must conflict"
    );
    assert!(
        Cli::try_parse_from(["lpcli", "package", "changelog", "--name", "unbound"]).is_err(),
        "--series must be required when --ppa is omitted"
    );
    let bad_series = Cli::try_parse_from([
        "lpcli",
        "package",
        "changelog",
        "--name",
        "unbound",
        "--series",
        "not-a-series",
    ])
    .unwrap();
    assert!(validate_cli(&bad_series).is_err());

    let bad_ppa_distro = Cli::try_parse_from([
        "lpcli",
        "package",
        "changelog",
        "--name",
        "firefox",
        "--ppa",
        "mozillateam/ppa",
        "--distro",
        "debian",
    ])
    .unwrap();
    assert!(validate_cli(&bad_ppa_distro).is_err());
}

#[test]
fn validate_cli_rejects_invalid_ubuntu_series_for_queue() {
    let cli = Cli::try_parse_from([
        "lpcli",
        "queue",
        "search",
        "--status",
        "New",
        "--series",
        "not-a-series",
    ])
    .unwrap();
    assert!(validate_cli(&cli).is_err());
}

#[test]
fn validate_cli_allows_non_ubuntu_series_for_queue() {
    let cli = Cli::try_parse_from([
        "lpcli", "queue", "search", "--status", "New", "--series", "bookworm", "--distro", "debian",
    ])
    .unwrap();
    assert!(validate_cli(&cli).is_ok());
}

#[cfg(feature = "authentication")]
mod bug_task_filter_tests {
    use super::*;

    #[test]
    fn validate_cli_rejects_invalid_ubuntu_series_for_add_task() {
        let cli = Cli::try_parse_from([
            "lpcli",
            "bug",
            "add-task",
            "--bug-id",
            "1",
            "--series",
            "not-a-series",
        ])
        .unwrap();
        assert!(validate_cli(&cli).is_err());
    }

    #[test]
    fn validate_cli_allows_full_series_names_for_add_task() {
        let cli = Cli::try_parse_from([
            "lpcli",
            "bug",
            "add-task",
            "--bug-id",
            "1",
            "--series",
            "Noble Numbat",
        ])
        .unwrap();
        assert!(validate_cli(&cli).is_ok());
    }

    #[test]
    fn validate_cli_allows_non_ubuntu_series_for_add_task() {
        let cli = Cli::try_parse_from([
            "lpcli", "bug", "add-task", "--bug-id", "1", "--target", "debian", "--series",
            "bookworm",
        ])
        .unwrap();
        assert!(validate_cli(&cli).is_ok());
    }

    #[test]
    fn validate_cli_rejects_invalid_ubuntu_series_for_link_remote() {
        let cli = Cli::try_parse_from([
            "lpcli",
            "bug",
            "link-remote",
            "--bug-id",
            "1",
            "--bug-tracker",
            "debbugs",
            "--remote-bug",
            "1",
            "--target",
            "ubuntu",
            "--series",
            "not-a-series",
        ])
        .unwrap();
        assert!(validate_cli(&cli).is_err());
    }

    #[test]
    fn validate_cli_allows_full_series_names_for_link_remote() {
        let cli = Cli::try_parse_from([
            "lpcli",
            "bug",
            "link-remote",
            "--bug-id",
            "1",
            "--bug-tracker",
            "debbugs",
            "--remote-bug",
            "1",
            "--target",
            "ubuntu",
            "--series",
            "Noble Numbat",
        ])
        .unwrap();
        assert!(validate_cli(&cli).is_ok());
    }

    #[test]
    fn validate_cli_allows_non_ubuntu_series_for_link_remote() {
        let cli = Cli::try_parse_from([
            "lpcli",
            "bug",
            "link-remote",
            "--bug-id",
            "1",
            "--bug-tracker",
            "debbugs",
            "--remote-bug",
            "1",
            "--target",
            "debian",
            "--series",
            "bookworm",
        ])
        .unwrap();
        assert!(validate_cli(&cli).is_ok());
    }

    #[test]
    fn validate_cli_does_not_validate_ambiguous_bug_series() {
        // The target is a package name, so the series could belong to any
        // distribution. Validation is intentionally skipped here.
        let cli = Cli::try_parse_from([
            "lpcli",
            "bug",
            "set-status",
            "--bug-id",
            "1",
            "--target",
            "curl",
            "--series",
            "bookworm",
            "--status",
            "new",
        ])
        .unwrap();
        assert!(validate_cli(&cli).is_ok());
    }

    // -----------------------------------------------------------------------
    // TargetFilter::from_args
    // -----------------------------------------------------------------------

    #[test]
    fn target_filter_from_all_targets_flag() {
        let f = TargetFilter::from_args(None, None, true);
        assert_eq!(f, TargetFilter::All);
    }

    #[test]
    fn target_filter_from_many_targets() {
        let f = TargetFilter::from_args(None, Some("rust-alacritty, rust-eza".into()), false);
        assert_eq!(
            f,
            TargetFilter::Many(vec!["rust-alacritty".into(), "rust-eza".into()])
        );
    }

    #[test]
    fn target_filter_from_single_target() {
        let f = TargetFilter::from_args(Some("rust-alacritty".into()), None, false);
        assert_eq!(f, TargetFilter::One("rust-alacritty".into()));
    }

    // -----------------------------------------------------------------------
    // SeriesFilter::from_args
    // -----------------------------------------------------------------------

    #[test]
    fn series_filter_from_all_series_flag() {
        let f = SeriesFilter::from_args(None, None, true, false);
        assert_eq!(f, SeriesFilter::All);
    }

    #[test]
    fn series_filter_from_many_series() {
        let f = SeriesFilter::from_args(None, Some("noble, jammy".into()), false, false);
        assert_eq!(f, SeriesFilter::Many(vec!["noble".into(), "jammy".into()]));
    }

    #[test]
    fn series_filter_from_single_series() {
        let f = SeriesFilter::from_args(Some("noble".into()), None, false, false);
        assert_eq!(f, SeriesFilter::One("noble".into()));
    }

    #[test]
    fn series_filter_from_no_series_flag() {
        let f = SeriesFilter::from_args(None, None, false, true);
        assert_eq!(f, SeriesFilter::NoSeries);
    }

    // -----------------------------------------------------------------------
    // collect_matching_tasks — successful combinations
    // -----------------------------------------------------------------------

    #[test]
    fn collect_one_target_one_series() {
        let tasks = sample_tasks();
        let result = collect_matching_tasks(
            &tasks,
            1,
            &TargetFilter::One("rust-alacritty".into()),
            &SeriesFilter::One("noble".into()),
        )
        .unwrap();
        assert_eq!(result.len(), 1);
        assert!(target_links(&result)[0].contains("noble/+source/rust-alacritty"));
    }

    #[test]
    fn collect_one_target_one_series_case_insensitive() {
        let tasks = sample_tasks();
        let result = collect_matching_tasks(
            &tasks,
            1,
            &TargetFilter::One("Rust-Alacritty".into()),
            &SeriesFilter::One("Noble".into()),
        )
        .unwrap();
        assert_eq!(result.len(), 1);
    }

    #[test]
    fn collect_one_target_many_series() {
        let tasks = sample_tasks();
        let result = collect_matching_tasks(
            &tasks,
            1,
            &TargetFilter::One("rust-alacritty".into()),
            &SeriesFilter::Many(vec!["noble".into(), "jammy".into()]),
        )
        .unwrap();
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn collect_many_targets_one_series() {
        let tasks = sample_tasks();
        let result = collect_matching_tasks(
            &tasks,
            1,
            &TargetFilter::Many(vec!["rust-alacritty".into(), "rust-eza".into()]),
            &SeriesFilter::One("noble".into()),
        )
        .unwrap();
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn collect_many_targets_many_series() {
        let tasks = sample_tasks();
        // rust-alacritty × {noble, jammy} + rust-eza × {noble, jammy} = 4
        let result = collect_matching_tasks(
            &tasks,
            1,
            &TargetFilter::Many(vec!["rust-alacritty".into(), "rust-eza".into()]),
            &SeriesFilter::Many(vec!["noble".into(), "jammy".into()]),
        )
        .unwrap();
        assert_eq!(result.len(), 4);
    }

    #[test]
    fn collect_all_targets_one_series() {
        let tasks = sample_tasks();
        // noble has rust-alacritty and rust-eza → 2 tasks
        let result = collect_matching_tasks(
            &tasks,
            1,
            &TargetFilter::All,
            &SeriesFilter::One("noble".into()),
        )
        .unwrap();
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn collect_one_target_all_series() {
        let tasks = sample_tasks();
        // rust-alacritty: noble, jammy (series-specific) + ubuntu/+source (series-less)
        // + /rust-alacritty (project task, also series-less) = 4
        let result = collect_matching_tasks(
            &tasks,
            1,
            &TargetFilter::One("rust-alacritty".into()),
            &SeriesFilter::All,
        )
        .unwrap();
        assert_eq!(result.len(), 4);
        let links = target_links(&result);
        assert!(links.iter().any(|l| l.contains("noble")));
        assert!(links.iter().any(|l| l.contains("jammy")));
        assert!(
            links
                .iter()
                .any(|l| l.contains("/ubuntu/+source/rust-alacritty"))
        );
        assert!(links.iter().any(|l| l.ends_with("/rust-alacritty")));
    }

    #[test]
    fn collect_all_targets_many_series() {
        let tasks = sample_tasks();
        // noble + jammy: rust-alacritty × 2 + rust-eza × 2 = 4
        let result = collect_matching_tasks(
            &tasks,
            1,
            &TargetFilter::All,
            &SeriesFilter::Many(vec!["noble".into(), "jammy".into()]),
        )
        .unwrap();
        assert_eq!(result.len(), 4);
    }

    #[test]
    fn collect_all_targets_all_series() {
        let tasks = sample_tasks();
        // Series-specific: noble/alacritty, jammy/alacritty, noble/eza, jammy/eza, focal/eza = 5
        // Series-less: ubuntu/+source/rust-alacritty, /rust-alacritty = 2
        // Total = 7
        let result =
            collect_matching_tasks(&tasks, 1, &TargetFilter::All, &SeriesFilter::All).unwrap();
        assert_eq!(result.len(), 7);
    }

    #[test]
    fn collect_many_targets_all_series() {
        let tasks = sample_tasks();
        // rust-eza: noble, jammy, focal = 3 (no series-less row)
        // rust-alacritty: noble, jammy = 2 + ubuntu/+source (series-less) + /rust-alacritty = 4
        // Total = 7
        let result = collect_matching_tasks(
            &tasks,
            1,
            &TargetFilter::Many(vec!["rust-alacritty".into(), "rust-eza".into()]),
            &SeriesFilter::All,
        )
        .unwrap();
        assert_eq!(result.len(), 7);
    }

    // -----------------------------------------------------------------------
    // collect_matching_tasks — error cases
    // -----------------------------------------------------------------------

    #[test]
    fn collect_invalid_single_target_returns_error() {
        let tasks = sample_tasks();
        let err = collect_matching_tasks(
            &tasks,
            42,
            &TargetFilter::One("nonexistent-pkg".into()),
            &SeriesFilter::One("noble".into()),
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("nonexistent-pkg"), "msg: {msg}");
        assert!(msg.contains("42"), "msg: {msg}");
        assert!(
            msg.contains("rust-alacritty") || msg.contains("rust-eza"),
            "msg: {msg}"
        );
    }

    #[test]
    fn collect_invalid_one_of_many_targets_returns_error() {
        let tasks = sample_tasks();
        let err = collect_matching_tasks(
            &tasks,
            42,
            &TargetFilter::Many(vec!["rust-alacritty".into(), "ghost-pkg".into()]),
            &SeriesFilter::One("noble".into()),
        )
        .unwrap_err();
        let msg = err.to_string();
        // The missing target must be named in the error.
        assert!(msg.contains("ghost-pkg"), "msg: {msg}");
        // The valid targets must appear in the 'Available targets' list.
        assert!(msg.contains("rust-alacritty"), "msg: {msg}");
    }

    #[test]
    fn collect_all_of_many_targets_invalid_returns_error() {
        let tasks = sample_tasks();
        let err = collect_matching_tasks(
            &tasks,
            42,
            &TargetFilter::Many(vec!["ghost-a".into(), "ghost-b".into()]),
            &SeriesFilter::One("noble".into()),
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("ghost-a") && msg.contains("ghost-b"),
            "msg: {msg}"
        );
    }

    #[test]
    fn collect_invalid_single_series_returns_error() {
        let tasks = sample_tasks();
        let err = collect_matching_tasks(
            &tasks,
            42,
            &TargetFilter::One("rust-alacritty".into()),
            &SeriesFilter::One("groovy".into()),
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("groovy"), "msg: {msg}");
        assert!(msg.contains("noble") || msg.contains("jammy"), "msg: {msg}");
    }

    #[test]
    fn collect_invalid_one_of_many_series_returns_error() {
        let tasks = sample_tasks();
        let err = collect_matching_tasks(
            &tasks,
            42,
            &TargetFilter::One("rust-alacritty".into()),
            &SeriesFilter::Many(vec!["noble".into(), "eoan".into()]),
        )
        .unwrap_err();
        let msg = err.to_string();
        // The missing series must be named in the error.
        assert!(msg.contains("eoan"), "msg: {msg}");
        // The valid series must appear in the 'Available series' list.
        assert!(msg.contains("noble"), "msg: {msg}");
    }

    #[test]
    fn collect_valid_target_and_series_but_no_intersection_returns_error() {
        // rust-alacritty has no focal task; rust-eza has focal.
        let tasks = sample_tasks();
        let err = collect_matching_tasks(
            &tasks,
            42,
            &TargetFilter::One("rust-alacritty".into()),
            &SeriesFilter::One("focal".into()),
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("No tasks found"), "msg: {msg}");
    }

    #[test]
    fn collect_one_target_no_series() {
        let tasks = sample_tasks();
        // rust-alacritty series-less rows: /ubuntu/+source/rust-alacritty, /rust-alacritty = 2
        let result = collect_matching_tasks(
            &tasks,
            1,
            &TargetFilter::One("rust-alacritty".into()),
            &SeriesFilter::NoSeries,
        )
        .unwrap();
        assert_eq!(result.len(), 2);
        for link in target_links(&result) {
            assert!(
                !link.contains("/noble/") && !link.contains("/jammy/") && !link.contains("/focal/"),
                "expected no series in link: {link}"
            );
        }
    }

    #[test]
    fn collect_all_targets_no_series() {
        let tasks = sample_tasks();
        // Only series-less tasks in sample_tasks: /ubuntu/+source/rust-alacritty, /rust-alacritty = 2
        let result =
            collect_matching_tasks(&tasks, 1, &TargetFilter::All, &SeriesFilter::NoSeries).unwrap();
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn collect_series_less_tasks_included_by_all_series() {
        // SeriesFilter::All includes both series-specific and series-less tasks.
        let tasks = vec![
            make_task("/ubuntu/+source/rust-alacritty"),
            make_task("/rust-alacritty"),
            make_task("/ubuntu/noble/+source/rust-alacritty"),
        ];
        let result =
            collect_matching_tasks(&tasks, 1, &TargetFilter::All, &SeriesFilter::All).unwrap();
        assert_eq!(result.len(), 3);
        let links = target_links(&result);
        assert!(links.iter().any(|l| l.contains("noble")));
        assert!(
            links
                .iter()
                .any(|l| l.contains("/ubuntu/+source/rust-alacritty"))
        );
        assert!(links.iter().any(|l| l.ends_with("/rust-alacritty")));
    }

    #[test]
    fn collect_empty_tasks_list_returns_error() {
        let tasks: Vec<bugs::BugTask> = vec![];
        let err = collect_matching_tasks(
            &tasks,
            1,
            &TargetFilter::One("rust-alacritty".into()),
            &SeriesFilter::One("noble".into()),
        )
        .unwrap_err();
        // With no tasks the target validation fires first.
        assert!(err.to_string().contains("rust-alacritty"));
    }
}

// -----------------------------------------------------------------------
// build_table (pre-existing)
// -----------------------------------------------------------------------

#[test]
fn build_table_smoke() {
    let display = Display::from_width(100);
    let table = build_table(&display, vec!["Col A", "Col B"]);
    let rendered = table.to_string();
    assert!(rendered.contains("Col A"));
    assert!(rendered.contains("Col B"));
}

#[test]
fn cli_rejects_removed_width_option() {
    for args in [
        vec!["lpcli", "--width", "150", "status"],
        vec!["lpcli", "status", "--width", "150"],
        vec!["lpcli", "bug", "search", "--width", "150"],
        vec!["lpcli", "--width=150", "status"],
    ] {
        let err = Cli::try_parse_from(&args).unwrap_err();
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::UnknownArgument,
            "{args:?}"
        );
        assert!(err.to_string().contains("--width"), "{args:?}: {err}");
    }
}

#[test]
fn cli_help_does_not_list_width_option() {
    for args in [
        vec!["lpcli", "--help"],
        vec!["lpcli", "status", "--help"],
        vec!["lpcli", "bug", "search", "--help"],
    ] {
        let help = Cli::try_parse_from(&args).unwrap_err();
        assert_eq!(help.kind(), clap::error::ErrorKind::DisplayHelp, "{args:?}");
        assert!(!help.to_string().contains("--width"), "{args:?}: {help}");
    }
}

// -----------------------------------------------------------------------
// parse_tags_from_vec
// -----------------------------------------------------------------------

#[cfg(feature = "authentication")]
mod bug_tag_and_create_tests {
    use super::*;

    #[test]
    fn parse_tags_from_vec_space_separated() {
        let args = vec!["homestar".into(), "cheat".into(), "strongbad".into()];
        assert_eq!(
            parse_tags_from_vec(&args),
            vec!["homestar", "cheat", "strongbad"]
        );
    }

    #[test]
    fn parse_tags_from_vec_single_comma_separated_string() {
        let args = vec!["homestar, cheat, strongbad".into()];
        assert_eq!(
            parse_tags_from_vec(&args),
            vec!["homestar", "cheat", "strongbad"]
        );
    }

    #[test]
    fn parse_tags_from_vec_shell_split_trailing_commas() {
        // Simulates what the shell hands to the process when the user types:
        //   --add-many-tags homestar, cheat, strongbad
        let args = vec!["homestar,".into(), "cheat,".into(), "strongbad".into()];
        assert_eq!(
            parse_tags_from_vec(&args),
            vec!["homestar", "cheat", "strongbad"]
        );
    }

    #[test]
    fn parse_tags_from_vec_filters_empty_segments() {
        let args = vec![",,,".into(), "  ".into(), "  java  ".into()];
        assert_eq!(parse_tags_from_vec(&args), vec!["java"]);
    }

    // -----------------------------------------------------------------------
    // apply_tag_removals
    // -----------------------------------------------------------------------

    #[test]
    fn apply_tag_removals_single_tag() {
        let current = vec!["apple".into(), "banana".into(), "pear".into()];
        let result = apply_tag_removals(current, Some("pear".into()), None, false);
        assert_eq!(result, vec!["apple", "banana"]);
    }

    #[test]
    fn apply_tag_removals_many_tags_space_separated() {
        let current = vec!["lettuce".into(), "tomato".into(), "cucumber".into()];
        let result = apply_tag_removals(
            current,
            None,
            Some(vec!["lettuce".into(), "tomato".into()]),
            false,
        );
        assert_eq!(result, vec!["cucumber"]);
    }

    #[test]
    fn apply_tag_removals_many_tags_comma_separated_string() {
        let current = vec!["lettuce".into(), "tomato".into(), "cucumber".into()];
        let result = apply_tag_removals(current, None, Some(vec!["lettuce, tomato".into()]), false);
        assert_eq!(result, vec!["cucumber"]);
    }

    #[test]
    fn apply_tag_removals_all_tags() {
        let current = vec!["spam".into(), "eggs".into(), "sausage".into()];
        let result = apply_tag_removals(current, None, None, true);
        assert!(result.is_empty());
    }

    #[test]
    fn apply_tag_removals_all_tags_ignores_other_flags() {
        // remove_all_tags takes precedence over the specific remove flags.
        let current = vec!["spam".into(), "eggs".into()];
        let result = apply_tag_removals(
            current,
            Some("spam".into()),
            Some(vec!["eggs".into()]),
            true,
        );
        assert!(result.is_empty());
    }

    #[test]
    fn apply_tag_removals_no_flags_returns_unchanged() {
        let current = vec!["alpha".into(), "beta".into()];
        let result = apply_tag_removals(current.clone(), None, None, false);
        assert_eq!(result, current);
    }

    #[test]
    fn apply_tag_removals_case_insensitive() {
        let current = vec!["Apple".into(), "Banana".into()];
        let result = apply_tag_removals(current, Some("APPLE".into()), None, false);
        assert_eq!(result, vec!["Banana"]);
    }

    #[test]
    fn apply_tag_removals_nonexistent_tag_leaves_list_unchanged() {
        let current = vec!["alpha".into(), "beta".into()];
        let result = apply_tag_removals(current.clone(), Some("gamma".into()), None, false);
        assert_eq!(result, current);
    }

    // -----------------------------------------------------------------------
    // apply_tag_additions
    // -----------------------------------------------------------------------

    #[test]
    fn apply_tag_additions_single_tag() {
        let current = vec!["existing".into()];
        let result = apply_tag_additions(current, Some("java".into()), None);
        assert_eq!(result, vec!["existing", "java"]);
    }

    #[test]
    fn apply_tag_additions_many_tags_space_separated() {
        let current: Vec<String> = vec![];
        let result = apply_tag_additions(
            current,
            None,
            Some(vec!["homestar".into(), "cheat".into(), "strongbad".into()]),
        );
        assert_eq!(result, vec!["homestar", "cheat", "strongbad"]);
    }

    #[test]
    fn apply_tag_additions_many_tags_comma_separated_string() {
        let current: Vec<String> = vec![];
        let result = apply_tag_additions(
            current,
            None,
            Some(vec!["homestar, cheat, strongbad".into()]),
        );
        assert_eq!(result, vec!["homestar", "cheat", "strongbad"]);
    }

    #[test]
    fn apply_tag_additions_no_flags_returns_unchanged() {
        let current = vec!["alpha".into(), "beta".into()];
        let result = apply_tag_additions(current.clone(), None, None);
        assert_eq!(result, current);
    }

    #[test]
    fn apply_tag_additions_skips_duplicates() {
        let current = vec!["java".into(), "python".into()];
        let result = apply_tag_additions(current, Some("java".into()), None);
        // "java" must not appear twice.
        assert_eq!(result, vec!["java", "python"]);
    }

    #[test]
    fn apply_tag_additions_case_insensitive_duplicate_check() {
        let current = vec!["Java".into()];
        let result = apply_tag_additions(current, Some("JAVA".into()), None);
        // Case-insensitive match: "JAVA" is already present as "Java".
        assert_eq!(result, vec!["Java"]);
    }

    // -----------------------------------------------------------------------
    // remove + add combined
    // -----------------------------------------------------------------------

    #[test]
    fn remove_all_then_add_many() {
        // Bug has: baseball, football, basketball
        // --remove-all-tags --add-many-tags "cricket, badminton"
        let current = vec!["baseball".into(), "football".into(), "basketball".into()];
        let after_remove = apply_tag_removals(current, None, None, true);
        let final_tags =
            apply_tag_additions(after_remove, None, Some(vec!["cricket, badminton".into()]));
        assert_eq!(final_tags, vec!["cricket", "badminton"]);
    }

    #[test]
    fn remove_one_then_add_one() {
        let current = vec!["apple".into(), "banana".into(), "pear".into()];
        let after_remove = apply_tag_removals(current, Some("pear".into()), None, false);
        let final_tags = apply_tag_additions(after_remove, Some("mango".into()), None);
        assert_eq!(final_tags, vec!["apple", "banana", "mango"]);
    }

    #[test]
    fn remove_many_then_add_single() {
        let current = vec!["lettuce".into(), "tomato".into(), "cucumber".into()];
        let after_remove = apply_tag_removals(
            current,
            None,
            Some(vec!["lettuce".into(), "tomato".into()]),
            false,
        );
        let final_tags = apply_tag_additions(after_remove, Some("spinach".into()), None);
        assert_eq!(final_tags, vec!["cucumber", "spinach"]);
    }

    // -----------------------------------------------------------------------
    // CLI argument parsing — Tag subcommand
    // -----------------------------------------------------------------------

    /// Helper: parse a `BugCommand::Tag` from CLI tokens and return the variant.
    fn parse_tag_cmd(args: &[&str]) -> BugCommand {
        let full: Vec<&str> = std::iter::once("lpcli")
            .chain(std::iter::once("bug"))
            .chain(std::iter::once("tag"))
            .chain(args.iter().copied())
            .collect();
        let cli = Cli::try_parse_from(full).expect("CLI parsing failed");
        match cli.command {
            Command::Bug(cmd) => cmd,
            _ => panic!("Expected Bug command"),
        }
    }

    #[test]
    fn cli_tag_add_tag_single() {
        let cmd = parse_tag_cmd(&["--bug-id", "42", "--add-tag", "java"]);
        let BugCommand::Tag {
            bug_id,
            add_tag,
            add_many_tags,
            remove_tag,
            remove_many_tags,
            remove_all_tags,
        } = cmd
        else {
            panic!("Expected Tag variant");
        };
        assert_eq!(bug_id, 42);
        assert_eq!(add_tag, Some("java".to_string()));
        assert!(add_many_tags.is_none());
        assert!(remove_tag.is_none());
        assert!(remove_many_tags.is_none());
        assert!(!remove_all_tags);
    }

    #[test]
    fn cli_tag_add_many_tags_space_separated() {
        let cmd = parse_tag_cmd(&[
            "--bug-id",
            "42",
            "--add-many-tags",
            "homestar",
            "cheat",
            "strongbad",
        ]);
        let BugCommand::Tag { add_many_tags, .. } = cmd else {
            panic!()
        };
        let tags = parse_tags_from_vec(&add_many_tags.unwrap());
        assert_eq!(tags, vec!["homestar", "cheat", "strongbad"]);
    }

    #[test]
    fn cli_tag_add_many_tags_comma_separated() {
        let cmd = parse_tag_cmd(&[
            "--bug-id",
            "42",
            "--add-many-tags",
            "homestar, cheat, strongbad",
        ]);
        let BugCommand::Tag { add_many_tags, .. } = cmd else {
            panic!()
        };
        let tags = parse_tags_from_vec(&add_many_tags.unwrap());
        assert_eq!(tags, vec!["homestar", "cheat", "strongbad"]);
    }

    #[test]
    fn cli_tag_remove_tag_single() {
        let cmd = parse_tag_cmd(&["--bug-id", "99", "--remove-tag", "pear"]);
        let BugCommand::Tag {
            remove_tag,
            remove_all_tags,
            ..
        } = cmd
        else {
            panic!()
        };
        assert_eq!(remove_tag, Some("pear".to_string()));
        assert!(!remove_all_tags);
    }

    #[test]
    fn cli_tag_remove_many_tags() {
        let cmd = parse_tag_cmd(&["--bug-id", "99", "--remove-many-tags", "lettuce", "tomato"]);
        let BugCommand::Tag {
            remove_many_tags, ..
        } = cmd
        else {
            panic!()
        };
        let tags = parse_tags_from_vec(&remove_many_tags.unwrap());
        assert_eq!(tags, vec!["lettuce", "tomato"]);
    }

    #[test]
    fn cli_tag_remove_all_tags() {
        let cmd = parse_tag_cmd(&["--bug-id", "7", "--remove-all-tags"]);
        let BugCommand::Tag {
            remove_all_tags,
            remove_tag,
            remove_many_tags,
            ..
        } = cmd
        else {
            panic!()
        };
        assert!(remove_all_tags);
        assert!(remove_tag.is_none());
        assert!(remove_many_tags.is_none());
    }

    #[test]
    fn cli_tag_remove_all_and_add_many() {
        let cmd = parse_tag_cmd(&[
            "--bug-id",
            "1",
            "--remove-all-tags",
            "--add-many-tags",
            "cricket",
            "badminton",
        ]);
        let BugCommand::Tag {
            remove_all_tags,
            add_many_tags,
            add_tag,
            ..
        } = cmd
        else {
            panic!()
        };
        assert!(remove_all_tags);
        assert!(add_tag.is_none());
        let tags = parse_tags_from_vec(&add_many_tags.unwrap());
        assert_eq!(tags, vec!["cricket", "badminton"]);
    }

    #[test]
    fn cli_tag_add_tag_and_remove_tag_together() {
        let cmd = parse_tag_cmd(&["--bug-id", "1", "--remove-tag", "old", "--add-tag", "new"]);
        let BugCommand::Tag {
            remove_tag,
            add_tag,
            ..
        } = cmd
        else {
            panic!()
        };
        assert_eq!(remove_tag, Some("old".to_string()));
        assert_eq!(add_tag, Some("new".to_string()));
    }

    #[test]
    fn cli_tag_add_tag_and_add_many_tags_mutually_exclusive() {
        let full = [
            "lpcli",
            "bug",
            "tag",
            "--bug-id",
            "1",
            "--add-tag",
            "java",
            "--add-many-tags",
            "python",
        ];
        assert!(
            Cli::try_parse_from(full).is_err(),
            "--add-tag and --add-many-tags must be mutually exclusive"
        );
    }

    #[test]
    fn cli_tag_remove_tag_and_remove_many_tags_mutually_exclusive() {
        let full = [
            "lpcli",
            "bug",
            "tag",
            "--bug-id",
            "1",
            "--remove-tag",
            "apple",
            "--remove-many-tags",
            "banana",
        ];
        assert!(
            Cli::try_parse_from(full).is_err(),
            "--remove-tag and --remove-many-tags must be mutually exclusive"
        );
    }

    #[test]
    fn cli_tag_remove_tag_and_remove_all_tags_mutually_exclusive() {
        let full = [
            "lpcli",
            "bug",
            "tag",
            "--bug-id",
            "1",
            "--remove-tag",
            "apple",
            "--remove-all-tags",
        ];
        assert!(
            Cli::try_parse_from(full).is_err(),
            "--remove-tag and --remove-all-tags must be mutually exclusive"
        );
    }

    #[test]
    fn cli_tag_remove_many_tags_and_remove_all_tags_mutually_exclusive() {
        let full = [
            "lpcli",
            "bug",
            "tag",
            "--bug-id",
            "1",
            "--remove-many-tags",
            "apple",
            "--remove-all-tags",
        ];
        assert!(
            Cli::try_parse_from(full).is_err(),
            "--remove-many-tags and --remove-all-tags must be mutually exclusive"
        );
    }

    // -----------------------------------------------------------------------
    // CLI argument parsing — Create subcommand
    // -----------------------------------------------------------------------

    /// Helper: parse a `BugCommand::Create` from CLI tokens and return the variant.
    fn parse_create_cmd(args: &[&str]) -> BugCommand {
        let full: Vec<&str> = std::iter::once("lpcli")
            .chain(std::iter::once("bug"))
            .chain(std::iter::once("create"))
            .chain(args.iter().copied())
            .collect();
        let cli = Cli::try_parse_from(full).expect("CLI parsing failed");
        match cli.command {
            Command::Bug(cmd) => cmd,
            _ => panic!("Expected Bug command"),
        }
    }

    #[test]
    fn cli_create_bug_basic() {
        let cmd = parse_create_cmd(&[
            "--target",
            "ubuntu",
            "--package",
            "curl",
            "--title",
            "crash on boot",
            "--description",
            "detailed description",
        ]);
        let BugCommand::Create {
            target,
            package,
            title,
            description,
            attachment_file,
            attachment_url,
            attachment_description,
            attachment_type,
        } = cmd
        else {
            panic!("Expected Create variant");
        };
        assert_eq!(target, "ubuntu");
        assert_eq!(package, Some("curl".to_string()));
        assert_eq!(title, "crash on boot");
        assert_eq!(description, "detailed description");
        assert!(attachment_file.is_none());
        assert!(attachment_url.is_none());
        assert!(attachment_description.is_none());
        assert!(attachment_type.is_none());
    }

    #[test]
    fn cli_create_bug_with_attachment_file() {
        let cmd = parse_create_cmd(&[
            "-t",
            "launchpad",
            "-T",
            "new bug",
            "-d",
            "some issue",
            "-f",
            "/tmp/patch.diff",
            "--attachment-description",
            "fix for crash",
            "-a",
            "Patch",
        ]);
        let BugCommand::Create {
            target,
            package,
            title,
            description,
            attachment_file,
            attachment_url,
            attachment_description,
            attachment_type,
        } = cmd
        else {
            panic!("Expected Create variant");
        };
        assert_eq!(target, "launchpad");
        assert!(package.is_none());
        assert_eq!(title, "new bug");
        assert_eq!(description, "some issue");
        assert_eq!(attachment_file, Some("/tmp/patch.diff".to_string()));
        assert!(attachment_url.is_none());
        assert_eq!(attachment_description, Some("fix for crash".to_string()));
        assert_eq!(attachment_type, Some("Patch".to_string()));
    }

    #[test]
    fn cli_create_bug_with_attachment_url() {
        let cmd = parse_create_cmd(&[
            "-T",
            "new bug",
            "-d",
            "some issue",
            "-u",
            "https://example.com/log.txt",
        ]);
        let BugCommand::Create {
            target,
            package,
            title,
            description,
            attachment_file,
            attachment_url,
            attachment_description,
            attachment_type,
        } = cmd
        else {
            panic!("Expected Create variant");
        };
        assert_eq!(target, "ubuntu"); // default value
        assert!(package.is_none());
        assert_eq!(title, "new bug");
        assert_eq!(description, "some issue");
        assert!(attachment_file.is_none());
        assert_eq!(
            attachment_url,
            Some("https://example.com/log.txt".to_string())
        );
        assert!(attachment_description.is_none());
        assert!(attachment_type.is_none());
    }
}

#[test]
fn format_size_standalone_bytes() {
    assert_eq!(format_size(0), "0 B");
    assert_eq!(format_size(512), "512 B");
    assert_eq!(format_size(1023), "1023 B");
}

#[test]
fn format_size_binary_prefixes() {
    assert_eq!(format_size(1_024), "1.0 KiB");
    assert_eq!(format_size(1_536), "1.5 KiB");
    assert_eq!(format_size(1_048_576), "1.0 MiB");
    assert_eq!(format_size(1_073_741_824), "1.0 GiB");
}

// -----------------------------------------------------------------------
// CLI argument parsing — AddTask with remote bug tracker
//
// Bug IDs (42) and remote bug IDs (12345) are arbitrary fake values used
// only to exercise argument parsing; no API calls are made in these tests.
// -----------------------------------------------------------------------

#[cfg(feature = "authentication")]
#[test]
fn cli_add_task_with_remote_bug_and_tracker() {
    let full = [
        "lpcli",
        "bug",
        "add-task",
        "--bug-id",
        "42",
        "--target",
        "debian",
        "--package",
        "arctica-greeter",
        "--bug-tracker",
        "debbugs",
        "--remote-bug",
        "12345",
    ];
    let cli = Cli::try_parse_from(full).expect("CLI parsing failed");
    let Command::Bug(BugCommand::AddTask {
        bug_id,
        target,
        package,
        bug_tracker,
        remote_bug,
        ..
    }) = cli.command
    else {
        panic!("Expected AddTask");
    };
    assert_eq!(bug_id, 42);
    assert_eq!(target, "debian");
    assert_eq!(package.as_deref(), Some("arctica-greeter"));
    assert_eq!(bug_tracker.as_deref(), Some("debbugs"));
    assert_eq!(remote_bug.as_deref(), Some("12345"));
}

#[cfg(feature = "authentication")]
#[test]
fn cli_link_remote_full() {
    let full = [
        "lpcli",
        "bug",
        "link-remote",
        "--bug-id",
        "42",
        "--target",
        "debian",
        "--package",
        "arctica-greeter",
        "--bug-tracker",
        "debbugs",
        "--remote-bug",
        "12345",
    ];
    let cli = Cli::try_parse_from(full).expect("CLI parsing failed");
    let Command::Bug(BugCommand::LinkRemote {
        bug_id,
        target,
        package,
        bug_tracker,
        remote_bug,
        github,
        series,
        task_url,
    }) = cli.command
    else {
        panic!("Expected LinkRemote");
    };
    assert_eq!(bug_id, 42);
    assert_eq!(target.as_deref(), Some("debian"));
    assert_eq!(package.as_deref(), Some("arctica-greeter"));
    assert_eq!(bug_tracker.as_deref(), Some("debbugs"));
    assert_eq!(remote_bug.as_deref(), Some("12345"));
    assert!(github.is_none(), "explicit form must not set --github");
    assert!(series.is_none());
    assert!(task_url.is_none());
}

#[cfg(feature = "authentication")]
#[test]
fn cli_link_remote_aliases() {
    for alias in &["link-remote", "link-task"] {
        let full = [
            "lpcli",
            "bug",
            alias,
            "--bug-id",
            "42",
            "--tracker",
            "debbugs",
            "--remote",
            "12345",
        ];
        let cli = Cli::try_parse_from(full).expect("CLI parsing failed for alias");
        let Command::Bug(BugCommand::LinkRemote {
            bug_id,
            bug_tracker,
            remote_bug,
            github,
            ..
        }) = cli.command
        else {
            panic!("Expected LinkRemote for alias {alias}");
        };
        assert_eq!(bug_id, 42, "alias {alias}");
        assert_eq!(bug_tracker.as_deref(), Some("debbugs"));
        assert_eq!(remote_bug.as_deref(), Some("12345"));
        assert!(github.is_none(), "explicit form must not set --github");
    }
}

#[cfg(feature = "authentication")]
#[test]
fn cli_unlink_remote() {
    let full = [
        "lpcli",
        "bug",
        "unlink-remote",
        "--bug-id",
        "42",
        "--target",
        "debian",
    ];
    let cli = Cli::try_parse_from(full).expect("CLI parsing failed");
    let Command::Bug(BugCommand::UnlinkRemote { bug_id, target, .. }) = cli.command else {
        panic!("Expected UnlinkRemote");
    };
    assert_eq!(bug_id, 42);
    assert_eq!(target.as_deref(), Some("debian"));
}

#[test]
fn cli_watches() {
    let full = ["lpcli", "bug", "watches", "--bug-id", "42"];
    let cli = Cli::try_parse_from(full).expect("CLI parsing failed");
    let Command::Bug(BugCommand::Watches { bug_id }) = cli.command else {
        panic!("Expected Watches");
    };
    assert_eq!(bug_id, 42);
}

#[test]
fn cli_remote_bug_trackers_filters_and_limits() {
    let cli = Cli::try_parse_from([
        "lpcli",
        "bug",
        "remote-bug-trackers",
        "--limit",
        "2",
        "--search",
        "DebÜG",
    ])
    .expect("CLI parsing failed");
    let Command::Bug(BugCommand::RemoteBugTrackers { limit, search, .. }) = cli.command else {
        panic!("Expected RemoteBugTrackers");
    };
    assert_eq!(limit, Some(2));
    assert_eq!(search.as_deref(), Some("DebÜG"));
}

#[test]
fn cli_remote_bug_trackers_accepts_short_options() {
    let cli = Cli::try_parse_from([
        "lpcli",
        "bug",
        "remote-bug-trackers",
        "-l",
        "3",
        "-s",
        "debian",
    ])
    .expect("CLI parsing failed");
    let Command::Bug(BugCommand::RemoteBugTrackers { limit, search, .. }) = cli.command else {
        panic!("Expected RemoteBugTrackers");
    };
    assert_eq!(limit, Some(3));
    assert_eq!(search.as_deref(), Some("debian"));
}

#[test]
fn cli_remote_bug_trackers_rejects_zero_limit() {
    let result = Cli::try_parse_from(["lpcli", "bug", "remote-bug-trackers", "--limit", "0"]);
    assert!(result.is_err(), "the limit must be positive");
}

#[cfg(feature = "authentication")]
#[test]
fn remote_link_failures_include_all_targets_and_missing_self_link() {
    let failures = vec![
        remote_link_failure("noble", "debbugs", "1150409", "Launchpad API error 500"),
        remote_link_failure("jammy", "debbugs", "1150409", "new task has no self_link"),
    ];
    let err = remote_link_failure_error(42, &failures)
        .expect("remote-link failures should become a command error");
    let message = err.to_string();

    assert!(message.contains("bug #42"));
    assert!(message.contains("task creation may already have succeeded"));
    assert!(message.contains("series 'noble'"));
    assert!(message.contains("series 'jammy'"));
    assert!(message.contains("new task has no self_link"));
}

#[cfg(feature = "authentication")]
#[test]
fn no_remote_link_failures_preserve_success() {
    assert!(remote_link_failure_error(42, &[]).is_none());
}

// -----------------------------------------------------------------------
// find_task_to_link unit tests
// -----------------------------------------------------------------------

fn make_test_task(
    self_link: &str,
    target_link: &str,
    display_name: &str,
    watch_link: Option<&str>,
) -> bugs::BugTask {
    bugs::BugTask {
        self_link: Some(self_link.to_string()),
        bug_link: Some("https://api.launchpad.net/devel/bugs/42".to_string()),
        title: Some("Test bug".to_string()),
        status: Some("New".to_string()),
        importance: Some("Undecided".to_string()),
        assignee_link: None,
        date_created: None,
        bug_target_display_name: Some(display_name.to_string()),
        target_link: Some(target_link.to_string()),
        bug_watch_link: watch_link.map(|w| w.to_string()),
    }
}

#[cfg(feature = "authentication")]
mod find_task_to_link_tests {
    use super::*;

    #[test]
    fn find_task_to_link_by_task_url() {
        let t1 = make_test_task(
            "https://api.launchpad.net/devel/ubuntu/+source/curl/+bug/42",
            "https://api.launchpad.net/devel/ubuntu/+source/curl",
            "curl (Ubuntu)",
            None,
        );
        let t2 = make_test_task(
            "https://api.launchpad.net/devel/debian/+source/curl/+bug/42",
            "https://api.launchpad.net/devel/debian/+source/curl",
            "curl (Debian)",
            None,
        );
        let tasks = vec![t1, t2];
        let selector = TaskLinkSelector {
            task_url: Some(
                "https://api.launchpad.net/devel/debian/+source/curl/+bug/42".to_string(),
            ),
            ..Default::default()
        };
        let found = find_task_to_link(&tasks, 42, &selector).expect("Should find task by url");

        assert_eq!(
            found.self_link.as_deref(),
            Some("https://api.launchpad.net/devel/debian/+source/curl/+bug/42")
        );
    }

    #[test]
    fn find_task_to_link_by_target_and_distro() {
        let t1 = make_test_task(
            "https://api.launchpad.net/devel/ubuntu/+source/curl/+bug/42",
            "https://api.launchpad.net/devel/ubuntu/+source/curl",
            "curl (Ubuntu)",
            None,
        );
        let t2 = make_test_task(
            "https://api.launchpad.net/devel/debian/+source/curl/+bug/42",
            "https://api.launchpad.net/devel/debian/+source/curl",
            "curl (Debian)",
            None,
        );
        let tasks = vec![t1, t2];
        let selector = TaskLinkSelector {
            target: Some("debian".to_string()),
            ..Default::default()
        };
        let found = find_task_to_link(&tasks, 42, &selector).expect("Should find debian task");

        assert_eq!(
            found.bug_target_display_name.as_deref(),
            Some("curl (Debian)")
        );
    }

    #[test]
    fn find_task_to_link_prefers_series_less() {
        let t1 = make_test_task(
            "https://api.launchpad.net/devel/ubuntu/+source/curl/+bug/42",
            "https://api.launchpad.net/devel/ubuntu/+source/curl",
            "curl (Ubuntu)",
            None,
        );
        let t2 = make_test_task(
            "https://api.launchpad.net/devel/ubuntu/noble/+source/curl/+bug/42",
            "https://api.launchpad.net/devel/ubuntu/noble/+source/curl",
            "curl (Ubuntu Noble)",
            None,
        );
        let tasks = vec![t1, t2];
        let selector = TaskLinkSelector {
            target: Some("curl".to_string()),
            ..Default::default()
        };
        let found =
            find_task_to_link(&tasks, 42, &selector).expect("Should prefer series-less task");

        assert_eq!(
            found.bug_target_display_name.as_deref(),
            Some("curl (Ubuntu)")
        );
    }

    #[test]
    fn find_task_to_link_with_series() {
        let t1 = make_test_task(
            "https://api.launchpad.net/devel/ubuntu/+source/curl/+bug/42",
            "https://api.launchpad.net/devel/ubuntu/+source/curl",
            "curl (Ubuntu)",
            None,
        );
        let t2 = make_test_task(
            "https://api.launchpad.net/devel/ubuntu/noble/+source/curl/+bug/42",
            "https://api.launchpad.net/devel/ubuntu/noble/+source/curl",
            "curl (Ubuntu Noble)",
            None,
        );
        let tasks = vec![t1, t2];
        let selector = TaskLinkSelector {
            target: Some("curl".to_string()),
            series: Some("noble".to_string()),
            ..Default::default()
        };
        let found = find_task_to_link(&tasks, 42, &selector).expect("Should match noble series");

        assert_eq!(
            found.bug_target_display_name.as_deref(),
            Some("curl (Ubuntu Noble)")
        );
    }

    #[test]
    fn find_task_to_link_ambiguous_fails() {
        let t1 = make_test_task(
            "https://api.launchpad.net/devel/ubuntu/+source/curl/+bug/42",
            "https://api.launchpad.net/devel/ubuntu/+source/curl",
            "curl (Ubuntu)",
            None,
        );
        let t2 = make_test_task(
            "https://api.launchpad.net/devel/debian/+source/curl/+bug/42",
            "https://api.launchpad.net/devel/debian/+source/curl",
            "curl (Debian)",
            None,
        );
        let tasks = vec![t1, t2];
        let selector = TaskLinkSelector {
            package: Some("curl".to_string()),
            ..Default::default()
        };
        let res = find_task_to_link(&tasks, 42, &selector);
        assert!(res.is_err());
    }

    #[test]
    fn find_task_to_link_not_found_fails() {
        let t1 = make_test_task(
            "https://api.launchpad.net/devel/ubuntu/+source/curl/+bug/42",
            "https://api.launchpad.net/devel/ubuntu/+source/curl",
            "curl (Ubuntu)",
            None,
        );
        let tasks = vec![t1];
        let selector = TaskLinkSelector {
            target: Some("debian".to_string()),
            ..Default::default()
        };
        let res = find_task_to_link(&tasks, 42, &selector);
        assert!(res.is_err());
    }
}
// Remote bug linking / tracker registration — test additions. Compact argv
// strings are split on ASCII whitespace; values with embedded whitespace
// (title/summary/name, bad-whitespace refs) keep explicit argv form.

#[cfg(feature = "authentication")]
use TrackerType::{Debbugs, Github, Gitlab, GoogleCode};

const WATCH_LINKED_URL: &str = "https://api.launchpad.net/devel/bugs/2174521/+watch/167246";

#[cfg(feature = "authentication")]
#[rustfmt::skip]
#[test]
fn cli_link_remote_github_shorthand_and_explicit_pair_parse() {
    // The shorthand targets tasks with the same selectors as the explicit
    // form (-t/-p, and the -u task-url form); the paired explicit form
    // keeps working unchanged now that both arguments are optional.
    let parse = |argv: &str| Cli::try_parse_from(argv.split_ascii_whitespace()).expect("CLI parsing failed");
    let cli = parse("lpcli bug link-remote -b 42 -t ubuntu -p apport --github canonical/apport#658");
    let Command::Bug(BugCommand::LinkRemote { bug_id, target, package, github, bug_tracker, remote_bug, .. }) = cli.command else { panic!("Expected LinkRemote") };
    assert_eq!(bug_id, 42);
    assert_eq!(target.as_deref(), Some("ubuntu"));
    assert_eq!(package.as_deref(), Some("apport"));
    let github = github.expect("--github must parse into owner/repo/number");
    assert_eq!((github.owner(), github.repo(), github.number()), ("canonical", "apport", 658));
    assert!(bug_tracker.is_none() && remote_bug.is_none());
    let task_url = "https://api.launchpad.net/devel/ubuntu/+source/apport/+bug/42";
    let cli = parse("lpcli bug link-remote -b 42 -u https://api.launchpad.net/devel/ubuntu/+source/apport/+bug/42 --github canonical/apport#658");
    let Command::Bug(BugCommand::LinkRemote { task_url: parsed_url, target, github, .. }) = cli.command else { panic!("Expected LinkRemote") };
    assert_eq!(parsed_url.as_deref(), Some(task_url));
    assert!(target.is_none(), "the task-url form needs no -t target");
    assert_eq!(github.expect("--github must parse").number(), 658);
    let cli = parse("lpcli bug link-remote -b 42 -g debbugs -r 1150409");
    let Command::Bug(BugCommand::LinkRemote { bug_tracker, remote_bug, github, .. }) = cli.command else { panic!("Expected LinkRemote") };
    assert_eq!(bug_tracker.as_deref(), Some("debbugs"));
    assert_eq!(remote_bug.as_deref(), Some("1150409"));
    assert!(github.is_none());
}

#[cfg(feature = "authentication")]
#[test]
fn cli_link_remote_github_group_conflicts() {
    // --github and the --bug-tracker/--remote-bug pair are mutually
    // exclusive, each pair member requires the other, and with neither
    // there is nothing to link to.
    let rejected = [
        (
            "--github canonical/apport#658 --bug-tracker debbugs",
            "--github mutex --bug-tracker",
        ),
        (
            "--github canonical/apport#658 --remote-bug 658",
            "--github mutex --remote-bug",
        ),
        (
            "--github canonical/apport#658 -g debbugs -r 1",
            "--github mutex explicit pair",
        ),
        (
            "--bug-tracker debbugs",
            "--bug-tracker requires --remote-bug",
        ),
        ("--remote-bug 658", "--remote-bug requires --bug-tracker"),
        ("", "--github or --bug-tracker is required"),
    ];
    for (extra, reason) in rejected {
        let argv = format!("lpcli bug link-remote -b 42 {extra}");
        assert!(
            Cli::try_parse_from(argv.split_ascii_whitespace()).is_err(),
            "link-remote '{extra}' must be rejected ({reason})"
        );
    }
}

#[cfg(feature = "authentication")]
#[rustfmt::skip]
#[test]
fn cli_link_remote_github_ref_grammar() {
    // CLI-only strictness on top of the library parser (which tolerates
    // surrounding whitespace and accepts github.com URLs for programmatic
    // use): whitespace and URLs are rejected outright at the value parser.
    for reference in [
        "canonical/apport#0", "canonical/apport", "canonical#658",
        "canonical/apport#six", "canonical/apport #658", "canonical/apport#658 ",
    ] {
        assert!(parse_github_ref(reference).is_err(), "GitHub ref '{reference}' must be rejected");
    }
    let url_error = parse_github_ref("https://github.com/canonical/apport/issues/658")
        .expect_err("full URLs are rejected");
    assert!(url_error.contains("not a URL"), "URL rejection must name the expected form: {url_error}");
    // Owner/repo are canonicalised to lower case by the library's
    // GitHubBugRef; leading zeros collapse to the canonical decimal.
    let parsed = parse_github_ref("Canonical/Apport#007").expect("must parse");
    assert_eq!((parsed.owner(), parsed.repo(), parsed.number()), ("canonical", "apport", 7));
}

mod output_layer {
    //! Phase 0 of the output-layer plan: `--format`, `--color`, the removal
    //! of `--json`, and the pilot commands in every output mode.

    use super::*;
    use crate::output::tests::{assert_plain_invariants, assert_tsv_invariants};

    const MODES: [OutputMode; 4] = [
        OutputMode::Rich,
        OutputMode::Plain,
        OutputMode::Json,
        OutputMode::Tsv,
    ];

    fn render(report: &Report, mode: OutputMode) -> String {
        Output::fixed(mode, false, 100).render(report)
    }

    /// Check the per-mode invariants and snapshot every mode.
    fn assert_all_modes(name: &str, report: &Report, records: usize) {
        for mode in MODES {
            let rendered = render(report, mode);
            match mode {
                OutputMode::Plain => assert_plain_invariants(&rendered),
                OutputMode::Tsv => assert_tsv_invariants(&rendered, records),
                OutputMode::Json => {
                    let value: serde_json::Value =
                        serde_json::from_str(&rendered).expect("json output must always parse");
                    assert_eq!(value, report.json);
                }
                OutputMode::Rich => assert!(!rendered.contains('\u{1b}')),
            }
            insta::assert_snapshot!(format!("{name}_{}", mode.name()), rendered);
        }
    }

    // -- Parsing -----------------------------------------------------------

    #[test]
    fn json_flag_is_rejected_as_an_unknown_argument() {
        for argv in [
            &["lpcli", "bug", "remote-bug-trackers", "--json"][..],
            &[
                "lpcli",
                "bug",
                "remote-bug-trackers",
                "--search",
                "github",
                "--json",
            ],
            &["lpcli", "--json", "bug", "remote-bug-trackers"],
            &["lpcli", "bug", "search", "--json"],
            &["lpcli", "status", "--json"],
        ] {
            let error = Cli::try_parse_from(argv).expect_err("--json must be rejected");
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::UnknownArgument,
                "{argv:?}"
            );
            assert_eq!(error.exit_code(), 2, "{argv:?}");
        }
    }

    #[test]
    fn help_never_mentions_the_json_flag() {
        for argv in [
            &["lpcli", "--help"][..],
            &["lpcli", "bug", "--help"],
            &["lpcli", "bug", "remote-bug-trackers", "--help"],
            &["lpcli", "bug", "remote-bug-trackers", "-h"],
            &["lpcli", "bug", "search", "--help"],
            &["lpcli", "status", "--help"],
        ] {
            let help = Cli::try_parse_from(argv).unwrap_err().to_string();
            assert!(
                !help.contains("--json"),
                "{argv:?} help mentions --json:\n{help}"
            );
            assert!(help.contains("--format"), "{argv:?} help omits --format");
        }
        let help = Cli::try_parse_from(["lpcli", "bug", "remote-bug-trackers", "--help"])
            .unwrap_err()
            .to_string();
        assert!(help.contains("--format json"), "{help}");
    }

    #[test]
    fn format_and_color_are_long_only_global_options() {
        let cli = Cli::try_parse_from(["lpcli", "--format", "json", "bug", "search"]).unwrap();
        assert_eq!(
            (cli.format, cli.color),
            (Some(OutputMode::Json), ColorChoice::Auto)
        );
        let cli = Cli::try_parse_from([
            "lpcli",
            "bug",
            "remote-bug-trackers",
            "--format",
            "tsv",
            "--color",
            "never",
        ])
        .unwrap();
        assert_eq!(
            (cli.format, cli.color),
            (Some(OutputMode::Tsv), ColorChoice::Never)
        );
        for mode in MODES {
            let cli = Cli::try_parse_from(["lpcli", "status", "--format", mode.name()]).unwrap();
            assert_eq!(cli.format, Some(mode));
            validate_cli(&cli).unwrap();
        }
        for (argv, kind) in [
            (
                &["lpcli", "--format", "xml", "status"][..],
                clap::error::ErrorKind::InvalidValue,
            ),
            (
                &["lpcli", "--color", "sometimes", "status"],
                clap::error::ErrorKind::InvalidValue,
            ),
            (
                &["lpcli", "-f", "json", "status"],
                clap::error::ErrorKind::UnknownArgument,
            ),
        ] {
            assert_eq!(
                Cli::try_parse_from(argv).unwrap_err().kind(),
                kind,
                "{argv:?}"
            );
        }
    }

    #[test]
    fn structured_formats_are_usage_errors_for_unported_commands() {
        let unsupported = [
            ("json", &["lpcli", "--format", "json", "skills"][..]),
            ("tsv", &["lpcli", "--format", "tsv", "skills"][..]),
            (
                "tsv",
                &["lpcli", "--format", "tsv", "bug", "show", "--bug-id", "1"][..],
            ),
            (
                "tsv",
                &["lpcli", "--format", "tsv", "package", "distro"][..],
            ),
            #[cfg(feature = "authentication")]
            (
                "tsv",
                &["lpcli", "--format", "tsv", "hardware-token", "clear-cache"][..],
            ),
        ];
        for (format, argv) in unsupported {
            let cli = Cli::try_parse_from(argv).unwrap();
            let error = validate_cli(&cli).unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
            assert_eq!(error.exit_code(), 2);
            let message = error.to_string();
            assert!(message.contains(&format!("--format {format}")), "{message}");
            assert!(message.contains("rich or --format plain"), "{message}");
        }
        for format in ["rich", "plain"] {
            let cli = Cli::try_parse_from(["lpcli", "--format", format, "bug", "show", "-b", "1"])
                .unwrap();
            validate_cli(&cli).unwrap();
        }
        let supported = [
            &["lpcli", "--format", "json", "status"][..],
            &["lpcli", "--format", "json", "bug", "show", "-b", "1"][..],
            &["lpcli", "--format", "json", "package", "list-series"][..],
            &["lpcli", "--format", "tsv", "bug", "search"][..],
            &[
                "lpcli",
                "--public",
                "--format",
                "json",
                "bug",
                "remote-bug-trackers",
            ][..],
            #[cfg(feature = "authentication")]
            &["lpcli", "--format", "json", "hardware-token", "clear-cache"][..],
        ];
        for argv in supported {
            validate_cli(&Cli::try_parse_from(argv).unwrap()).unwrap();
        }
    }

    // -- bug remote-bug-trackers ---------------------------------------------

    /// A Launchpad `bug_tracker` entry, including fields lpcli does not model.
    fn tracker_json(name: &str, title: &str, tracker_type: &str) -> serde_json::Value {
        serde_json::json!({
            "self_link": format!("https://api.launchpad.net/devel/bugs/bugtrackers/{name}"),
            "web_link": format!("https://bugs.launchpad.net/bugs/bugtrackers/{name}"),
            "resource_type_link": "https://api.launchpad.net/devel/#bug_tracker",
            "http_etag": "\"a1b2c3-d4e5f6\"",
            "name": name,
            "title": title,
            "summary": null,
            "bug_tracker_type": tracker_type,
            "base_url": format!("https://{name}.example.org/"),
            "base_url_aliases": [],
            "contact_details": null,
            "active": true,
            "has_lp_plugin": null,
            "owner_link": "https://api.launchpad.net/devel/~registry",
            "registered_by_link": "https://api.launchpad.net/devel/~registry",
            "watches_collection_link": format!(
                "https://api.launchpad.net/devel/bugs/bugtrackers/{name}/watches"
            ),
        })
    }

    fn tracker_search(entries: Vec<serde_json::Value>, complete: bool) -> bugs::BugTrackerSearch {
        bugs::BugTrackerSearch {
            trackers: entries
                .into_iter()
                .map(|entry| Raw::from_value(entry).unwrap())
                .collect(),
            complete,
        }
    }

    fn sample_trackers() -> Vec<serde_json::Value> {
        vec![
            tracker_json("debbugs", "Debian Bug tracker", "Debbugs"),
            tracker_json(
                "auto-github-canonical-apport",
                "GitHub canonical/apport\tissues",
                "GitHub Issues",
            ),
        ]
    }

    #[test]
    fn remote_bug_trackers_render_in_every_mode() {
        let report = remote_bug_trackers_report(&tracker_search(sample_trackers(), true), false);
        assert_all_modes("remote_bug_trackers", &report, 2);
    }

    #[test]
    fn remote_bug_trackers_json_is_launchpad_collection_in_launchpad_order() {
        let entries = sample_trackers();
        let report = remote_bug_trackers_report(&tracker_search(entries.clone(), true), false);
        assert_eq!(
            report.json,
            serde_json::json!({"total_size": 2, "start": 0, "entries": entries}),
            "entries must be the unmodified Launchpad representations, unsorted"
        );
    }

    #[test]
    fn remote_bug_trackers_limited_search_omits_unknown_totals() {
        let report = remote_bug_trackers_report(&tracker_search(sample_trackers(), false), true);
        let json = report.json.as_object().unwrap();
        assert!(
            !json.contains_key("total_size"),
            "the true total is unknown"
        );
        assert!(
            !json.contains_key("next_collection_link"),
            "an unfiltered continuation link would be wrong"
        );
        assert_eq!(json["start"], 0);
        assert_eq!(json["entries"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn remote_bug_trackers_empty_results() {
        for (searched, message) in [
            (false, "No remote bug trackers found.\n"),
            (true, "No remote bug trackers matched the search.\n"),
        ] {
            let report = remote_bug_trackers_report(&tracker_search(vec![], true), searched);
            assert_eq!(render(&report, OutputMode::Rich), message);
            assert_eq!(render(&report, OutputMode::Plain), message);
            assert_eq!(
                render(&report, OutputMode::Json),
                "{\n  \"entries\": [],\n  \"start\": 0,\n  \"total_size\": 0\n}\n"
            );
            assert_eq!(
                render(&report, OutputMode::Tsv),
                "name\ttitle\tbug_tracker_type\tbase_url\n"
            );
        }
    }

    #[tokio::test]
    async fn remote_bug_trackers_json_matches_launchpad_through_mock_server() {
        let server = httpmock::MockServer::start_async().await;
        let next = format!(
            "{}/bugs/bugtrackers?ws.size=100&memo=100&ws.start=100",
            server.base_url()
        );
        let first = tracker_json("github-one", "GitHub one", "GitHub Issues");
        let skipped = tracker_json("debbugs", "Debian Bug tracker", "Debbugs");
        let second = tracker_json("github-two", "GitHub two", "GitHub Issues");
        let page_one = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/bugs/bugtrackers")
                    .query_param("ws.size", "100")
                    .query_param_count(".*", ".*", 1)
                    .header_missing("authorization");
                then.status(200).body(
                    serde_json::json!({
                        "total_size": 300,
                        "start": 0,
                        "entries": [first, skipped],
                        "next_collection_link": next,
                    })
                    .to_string(),
                );
            })
            .await;
        let page_two = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/bugs/bugtrackers")
                    .query_param("memo", "100");
                then.status(200).body(
                    serde_json::json!({
                        "total_size": 300,
                        "start": 100,
                        "entries": [second, tracker_json("github-three", "GitHub three", "GitHub Issues")],
                        "next_collection_link": format!("{}/bugs/bugtrackers?ws.start=200", server.base_url()),
                    })
                    .to_string(),
                );
            })
            .await;

        let client = mock_read_client(&server, false);
        let found = bugs::search_bug_trackers_raw(&client, Some("github"), Some(2))
            .await
            .unwrap();
        assert!(!found.complete);
        let report = remote_bug_trackers_report(&found, true);
        assert_eq!(
            report.json,
            serde_json::json!({"start": 0, "entries": [first, second]})
        );
        page_one.assert_async().await;
        page_two.assert_async().await;
    }

    // -- bug search ----------------------------------------------------------

    /// A Launchpad `bug_task` entry, including fields lpcli does not model.
    fn bug_task_json(id: u64, title: &str, status: &str) -> serde_json::Value {
        serde_json::json!({
            "self_link": format!("https://api.launchpad.net/devel/ubuntu/+source/curl/+bug/{id}"),
            "web_link": format!("https://bugs.launchpad.net/ubuntu/+source/curl/+bug/{id}"),
            "resource_type_link": "https://api.launchpad.net/devel/#bug_task",
            "http_etag": "\"0123-4567\"",
            "bug_link": format!("https://api.launchpad.net/devel/bugs/{id}"),
            "title": title,
            "status": status,
            "importance": "Undecided",
            "assignee_link": null,
            "bug_target_display_name": "curl (Ubuntu)",
            "bug_target_name": "curl (Ubuntu)",
            "target_link": "https://api.launchpad.net/devel/ubuntu/+source/curl",
            "bug_watch_link": null,
            "milestone_link": null,
            "date_created": "2026-01-02T03:04:05.678901+00:00",
            "date_fix_released": null,
            "is_complete": false,
        })
    }

    fn search_page(value: serde_json::Value) -> Raw<Collection<bugs::BugTask>> {
        Raw::from_value(value).unwrap()
    }

    #[test]
    fn bug_search_renders_in_every_mode() {
        let page = search_page(serde_json::json!({
            "total_size": 3,
            "start": 0,
            "entries": [
                bug_task_json(2_000_001, "curl crashes on\nmultiline \"titles\"", "New"),
                bug_task_json(2_000_002, "Fix released", "Fix Released"),
            ],
            "next_collection_link":
                "https://api.launchpad.net/devel/ubuntu/+source/curl?ws.op=searchTasks&ws.size=2&memo=2&ws.start=2",
        }));
        assert_all_modes("bug_search", &bug_search_report(&page), 2);
    }

    #[test]
    fn bug_search_json_is_the_unmodified_launchpad_page() {
        let raw = serde_json::json!({
            "total_size_link": "https://api.launchpad.net/devel/ubuntu?ws.op=searchTasks&ws.show=total_size",
            "start": 0,
            "entries": [bug_task_json(1, "One", "New")],
            "next_collection_link": "https://api.launchpad.net/devel/ubuntu?ws.op=searchTasks&ws.start=1",
        });
        let report = bug_search_report(&search_page(raw.clone()));
        assert_eq!(report.json, raw);
        assert!(report.json.get("total_size").is_none(), "no invented count");
    }

    #[test]
    fn bug_search_empty_and_missing_values() {
        let report = bug_search_report(&search_page(
            serde_json::json!({"total_size": 0, "start": 0, "entries": []}),
        ));
        assert_eq!(render(&report, OutputMode::Plain), "No bugs found.\n");
        assert_eq!(
            render(&report, OutputMode::Tsv),
            "id\ttitle\tstatus\tbug_target_display_name\n"
        );

        let report = bug_search_report(&search_page(serde_json::json!({
            "start": 0,
            "entries": [{"bug_link": null, "title": "Sparse", "status": null}],
        })));
        let plain = render(&report, OutputMode::Plain);
        assert_eq!(
            plain,
            "1 bug found.\n\nID: none\nTitle: Sparse\nStatus: none\nTarget: none\n"
        );
        assert_eq!(
            render(&report, OutputMode::Tsv).lines().nth(1),
            Some("\tSparse\t\t")
        );
    }

    #[tokio::test]
    async fn bug_search_through_mock_server_with_redactions() {
        let server = httpmock::MockServer::start_async().await;
        let base = server.base_url();
        let rebase = |mut value: serde_json::Value| {
            for key in ["self_link", "bug_link", "target_link"] {
                let link = value[key]
                    .as_str()
                    .unwrap()
                    .replace("https://api.launchpad.net/devel", &base);
                value[key] = link.into();
            }
            value
        };
        let body = serde_json::json!({
            "total_size": 7,
            "start": 0,
            "entries": [rebase(bug_task_json(42, "Mocked", "Triaged"))],
            "next_collection_link": format!("{base}/ubuntu/+source/curl?ws.op=searchTasks&ws.size=1&memo=1&ws.start=1"),
        });
        let search = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/ubuntu/+source/curl")
                    .query_param("ws.op", "searchTasks")
                    .query_param("ws.size", "1");
                then.status(200).body(body.to_string());
            })
            .await;

        let client = mock_read_client(&server, false);
        let params = BugSearchParams {
            package_name: Some("curl"),
            limit: Some(1),
            ..Default::default()
        };
        let page = bugs::search_bugs_raw(&client, "ubuntu", &params)
            .await
            .unwrap();
        let report = bug_search_report(&page);
        assert_eq!(
            report.json, body,
            "JSON output must match the Launchpad body exactly"
        );
        insta::assert_json_snapshot!("bug_search_mock_server", report.json, {
            ".next_collection_link" => "[server url]",
            ".entries[].self_link" => "[server url]",
            ".entries[].bug_link" => "[server url]",
            ".entries[].target_link" => "[server url]",
            ".entries[].date_created" => "[timestamp]",
        });
        search.assert_async().await;
    }

    // -- status --------------------------------------------------------------

    #[cfg(feature = "authentication")]
    fn online() -> status::ServerStatus {
        status::ServerStatus {
            reachable: true,
            http_status: Some(200),
            resource_type_link: Some("https://api.launchpad.net/devel/#service-root".into()),
            error: None,
        }
    }

    #[cfg(feature = "authentication")]
    fn offline() -> status::ServerStatus {
        status::ServerStatus {
            reachable: false,
            http_status: Some(503),
            resource_type_link: None,
            error: Some("HTTP 503: Service Unavailable".into()),
        }
    }

    #[cfg(feature = "authentication")]
    fn auth(
        logged_in: bool,
        username: Option<&str>,
        hardware_account: Option<&str>,
    ) -> status::AuthStatus {
        status::AuthStatus {
            logged_in,
            username: username.map(str::to_string),
            hardware_account: hardware_account.map(str::to_string),
            hardware_error: None,
        }
    }

    #[cfg(feature = "authentication")]
    #[test]
    fn status_renders_in_every_mode() {
        for (name, server, auth) in [
            ("status_oauth", online(), auth(true, Some("~someone"), None)),
            (
                "status_hardware",
                online(),
                auth(true, None, Some("someone")),
            ),
            ("status_unverified", offline(), auth(true, None, None)),
            ("status_logged_out", offline(), auth(false, None, None)),
        ] {
            assert_all_modes(name, &status_report(&server, &auth), 1);
        }
    }

    #[cfg(feature = "authentication")]
    #[test]
    fn status_json_is_lpcli_defined_and_never_contains_credentials() {
        let report = status_report(&online(), &auth(true, Some("~someone"), None));
        assert_eq!(
            report.json,
            serde_json::json!({"lpcli": {
                "authentication": {"credentials": "oauth", "account": "someone", "verified": true},
                "server": {
                    "reachable": true,
                    "http_status": 200,
                    "resource_type_link": "https://api.launchpad.net/devel/#service-root",
                    "error": null,
                },
            }})
        );
        for (server, auth) in [
            (online(), auth(true, None, Some("someone"))),
            (offline(), auth(false, None, None)),
        ] {
            let text = render(&status_report(&server, &auth), OutputMode::Json).to_lowercase();
            for secret in [
                "secret",
                "oauth_token",
                "oauth_signature",
                "consumer_key",
                "assertion",
                "\"pin\"",
            ] {
                assert!(
                    !text.contains(secret),
                    "status JSON mentions {secret}: {text}"
                );
            }
        }
    }

    #[cfg(feature = "authentication")]
    #[test]
    fn status_reports_hardware_grant_load_error_without_classic_fallback() {
        let auth = status::AuthStatus {
            logged_in: false,
            username: None,
            hardware_account: None,
            hardware_error: Some("Corrupt hardware grant JSON".into()),
        };
        let report = status_report(&online(), &auth);
        assert_eq!(
            report.json["lpcli"]["authentication"],
            serde_json::json!({
                "credentials": "hardware_token",
                "account": null,
                "verified": false,
                "error": "Corrupt hardware grant JSON",
            })
        );
        let plain = render(&report, OutputMode::Plain);
        assert!(
            plain.contains("Hardware-bound grant could not be loaded."),
            "{plain}"
        );
        assert!(
            plain.contains("Reason: Corrupt hardware grant JSON"),
            "{plain}"
        );
        let rich = render(&report, OutputMode::Rich);
        assert!(
            rich.contains("Hardware-bound grant could not be loaded."),
            "{rich}"
        );
    }
}

#[rustfmt::skip]
#[test]
fn bug_task_display_name_prefers_display_name_then_target_link_then_self_link() {
    // Sparse task fixture (absent optional fields deserialise as `None`):
    // the display name falls back display_name -> target_link -> self_link
    // -> a stable placeholder.
    let mut task: bugs::BugTask = serde_json::from_value(serde_json::json!({
        "self_link": "https://api.launchpad.net/devel/ubuntu/+source/curl/+bug/42",
        "target_link": "https://api.launchpad.net/devel/ubuntu/+source/curl",
        "bug_target_display_name": "curl (Ubuntu)",
    })).expect("task fixture must deserialise");
    assert_eq!(bug_task_display_name(&task), "curl (Ubuntu)");
    task.bug_target_display_name = None;
    assert_eq!(bug_task_display_name(&task), "https://api.launchpad.net/devel/ubuntu/+source/curl", "falls back to target_link");
    task.target_link = None;
    assert_eq!(bug_task_display_name(&task), "https://api.launchpad.net/devel/ubuntu/+source/curl/+bug/42", "falls back to self_link");
    task.self_link = None;
    assert_eq!(bug_task_display_name(&task), "unknown task", "all-absent fields fall back to a stable placeholder");
}

#[cfg(feature = "authentication")]
mod tracker_create_tests {
    use super::*;

    #[rustfmt::skip]
    #[test]
    fn cli_bug_tracker_create_parses_options() {
    // Without --type parsing succeeds and leaves the type unset (inference
    // happens in validate_cli/resolve_tracker_create); the optional metadata
    // parses as given (whitespace values keep explicit argv); required
    // arguments and unknown values fail at parse time.
    let parse = |argv: &str| Cli::try_parse_from(argv.split_ascii_whitespace()).expect("CLI parsing failed");
    let Command::Bug(BugCommand::Tracker { command: TrackerCommand::Create { base_url, tracker_type, name, title, summary } }) = parse("lpcli bug tracker create --base-url https://github.com/canonical/apport/issues").command else { panic!("Expected Tracker Create") };
    assert_eq!(base_url, "https://github.com/canonical/apport/issues");
    assert!(tracker_type.is_none() && name.is_none() && title.is_none() && summary.is_none());
    let cli = Cli::try_parse_from([
        "lpcli", "bug", "tracker", "create", "--base-url", "https://bugs.debian.org/",
        "--type", "debbugs", "--name", "debbugs", "--title", "Debian Bug tracker",
        "--summary", "Debian's bug tracking system",
    ]).expect("CLI parsing failed");
    let Command::Bug(BugCommand::Tracker { command: TrackerCommand::Create { base_url, tracker_type, name, title, summary } }) = cli.command else { panic!("Expected Tracker Create") };
    assert_eq!(base_url, "https://bugs.debian.org/");
    assert_eq!(tracker_type, Some(Debbugs));
    assert_eq!(
        (name.as_deref(), title.as_deref(), summary.as_deref()),
        (Some("debbugs"), Some("Debian Bug tracker"), Some("Debian's bug tracking system"))
    );
    for argv in [
        "lpcli bug tracker create",
        "lpcli bug tracker",
        "lpcli bug tracker create --base-url https://example.org/issues --type google-plus",
    ] {
        assert!(Cli::try_parse_from(argv.split_ascii_whitespace()).is_err(), "'{argv}' must be rejected at parse time");
    }
}

    #[rustfmt::skip]
#[test]
fn cli_bug_tracker_create_type_aliases_map_to_launchpad_strings() {
    // Every CLI alias parses to the expected enum variant whose
    // launchpad_name is the literal human string ensureBugTracker expects;
    // GitHub shares the library constant. The argv prefix is shared; only
    // the alias rows vary.
    let argv_prefix = ["lpcli", "bug", "tracker", "create", "--base-url", "https://example.org/issues", "--type"];
    let cases = [
        ("github", Github, "GitHub Issues"),
        ("gh", Github, "GitHub Issues"),
        ("gitlab", Gitlab, "GitLab Issues"),
        ("gl", Gitlab, "GitLab Issues"),
        ("bugzilla", TrackerType::Bugzilla, "Bugzilla"),
        ("debbugs", Debbugs, "Debbugs"),
        ("trac", TrackerType::Trac, "Trac"),
        ("google-code", GoogleCode, "Google Code"),
        ("googlecode", GoogleCode, "Google Code"),
        ("roundup", TrackerType::Roundup, "Roundup"),
        ("sourceforge", TrackerType::Sourceforge, "SourceForge or SourceForge derivative"),
        ("mantis", TrackerType::Mantis, "Mantis"),
        ("rt", TrackerType::Rt, "Request Tracker (RT)"),
        ("request-tracker", TrackerType::Rt, "Request Tracker (RT)"),
        ("savane", TrackerType::Savane, "Savane"),
        ("php-project", TrackerType::PhpProject, "PHP Project Bugtracker"),
        ("phpproject", TrackerType::PhpProject, "PHP Project Bugtracker"),
        ("email", TrackerType::Email, "Email Address"),
    ];
    for (value, expected, launchpad_name) in cases {
        let cli = Cli::try_parse_from(argv_prefix.iter().copied().chain(std::iter::once(value)))
            .unwrap_or_else(|e| panic!("--type {value} must parse: {e}"));
        let Command::Bug(BugCommand::Tracker { command: TrackerCommand::Create { tracker_type, .. } }) = cli.command else { panic!("Expected Tracker Create for --type {value}") };
        assert_eq!(tracker_type, Some(expected), "--type {value}");
        assert_eq!(tracker_type.unwrap().launchpad_name(), launchpad_name, "--type {value}");
    }
    assert_eq!(TrackerType::Github.launchpad_name(), bugs::BUG_TRACKER_TYPE_GITHUB);
}

    #[rustfmt::skip]
#[test]
fn resolve_tracker_create_inference_and_name_rules() {
    // A canonical GitHub issues URL (owner/repo case-insensitive) infers
    // "GitHub Issues" with no name — Launchpad owns the auto-github- name;
    // non-GitHub URLs use the requested type; the name is only sent when
    // given.
    let debian = "https://bugs.debian.org/";
    for (base_url, tracker_type, name, expected) in [
        ("https://github.com/canonical/apport/issues", None, None, ("GitHub Issues", None)),
        ("https://github.com/Canonical/Apport/issues", None, None, ("GitHub Issues", None)),
        (debian, Some(Debbugs), Some("debbugs"), ("Debbugs", Some("debbugs"))),
        (debian, Some(Debbugs), None, ("Debbugs", None)),
    ] {
        let resolved = resolve_tracker_create(base_url, tracker_type, name)
            .unwrap_or_else(|e| panic!("{base_url} with {tracker_type:?} must resolve: {e}"));
        assert_eq!((resolved.bug_tracker_type, resolved.name.as_deref()), expected);
        assert_eq!(resolved.base_url, base_url);
    }
    let message = resolve_tracker_create(debian, None, None)
        .expect_err("non-GitHub base URLs require an explicit --type");
    assert!(
        message.contains("cannot infer --type") && message.contains("bugs.debian.org"),
        "error must name the cause and the offending URL: {message}"
    );
    for name in ["", "   ", "two words", "slash/name"] {
        assert!(
            resolve_tracker_create(debian, Some(Debbugs), Some(name)).is_err(),
            "tracker name '{name}' must be rejected"
        );
    }
    // The same rules run through validate_cli, i.e. before authentication
    // or any network access. (The invalid-name argv keeps its explicit
    // form: the value contains whitespace.)
    for (command, expected_ok, fragment) in [
        ("lpcli bug tracker create --base-url https://github.com/canonical/apport/issues", true, ""),
        ("lpcli bug tracker create --base-url https://gitlab.gnome.org/GNOME/mutter/issues --type gitlab", true, ""),
        ("lpcli bug tracker create --base-url https://bugs.debian.org/", false, "cannot infer --type"),
        ("lpcli bug tracker create --base-url https://github.com/canonical/apport --type github", false, "canonical GitHub repository issues base URL"),
        ("lpcli bug tracker create --base-url https://github.com/ --type google-code", false, "github-issues"),
    ] {
        let cli = Cli::try_parse_from(command.split_ascii_whitespace()).expect("the configuration must parse");
        let result = validate_cli(&cli);
        assert_eq!(result.is_ok(), expected_ok, "tracker create '{command}'");
        if let Err(error) = result {
            assert!(error.to_string().contains(fragment), "unexpected error: {error}");
        }
    }
    let cli = Cli::try_parse_from([
        "lpcli", "bug", "tracker", "create", "--base-url", "https://bugs.debian.org/",
        "--type", "debbugs", "--name", "two words",
    ]).expect("the configuration must parse");
    assert!(validate_cli(&cli).is_err(), "invalid names must fail validation");
}

    #[rustfmt::skip]
#[test]
fn resolve_tracker_create_github_host_rules() {
    // --type github requires the canonical issues form; another type on a
    // github.com URL recreates the 'github-issues' (Google Code) trap; both
    // paths refuse non-canonical github.com URLs, before any network.
    for base_url in [
        "https://github.com/canonical/apport",
        "https://github.com/canonical/apport/pulls",
        "https://github.com/canonical/apport/issues/658",
        "https://github.com/canonical/apport/issues/extra",
    ] {
        let message = resolve_tracker_create(base_url, Some(Github), None)
            .expect_err("--type github must require the canonical /issues form");
        assert!(
            message.contains("canonical GitHub repository issues base URL"),
            "error must document the required shape for '{base_url}': {message}"
        );
    }
    let message = resolve_tracker_create("https://github.com/", Some(GoogleCode), None)
        .expect_err("github.com base URL must use --type github");
    assert!(message.contains("github-issues"), "must mention the trap: {message}");
    for base_url in [
        "http://github.com/canonical/apport/issues",
        "https://user@github.com/canonical/apport/issues",
        "https://user:pass@github.com/canonical/apport/issues",
        "https://github.com:8443/canonical/apport/issues",
        "https://github.com:443/canonical/apport/issues",
        "https://github.com:/canonical/apport/issues",
        "https:github.com/canonical/apport/issues",
        "https://github.com//canonical/apport/issues",
    ] {
        let inferred = resolve_tracker_create(base_url, None, None)
            .expect_err("inference must refuse a non-canonical GitHub URL");
        assert!(inferred.contains("cannot infer --type"), "for '{base_url}': {inferred}");
        let explicit = resolve_tracker_create(base_url, Some(Github), None)
            .expect_err("--type github must refuse a non-canonical GitHub URL");
        assert!(
            explicit.contains("canonical GitHub repository issues base URL"),
            "for '{base_url}': {explicit}"
        );
    }
}

    #[rustfmt::skip]
#[test]
fn tracker_create_base_url_rejections_and_self_hosted_ports() {
    // Malformed base URLs (including embedded credentials) are rejected by
    // the clap value parser, before authentication or any network access.
    for base_url in [
        "not-a-url",
        "github.com/canonical/apport/issues",
        "ftp://bugs.debian.org/",
        "https://github.com/canonical/apport/issues?shard=1",
        "https://bugs.debian.org/#fragment",
        "",
        "https://user:pass@bugs.example.org/trac/proj",
        "https://user@bugs.example.org/trac/proj",
        "https://:pass@bugs.example.org/trac/proj",
    ] {
        let argv = format!("lpcli bug tracker create --base-url {base_url}");
        assert!(Cli::try_parse_from(argv.split_ascii_whitespace()).is_err(), "--base-url '{base_url}' must be rejected at parse time");
    }
    // Custom ports are legitimate for self-hosted trackers (only github.com
    // URLs are restricted to the canonical shape) and keep their exact value.
    for base_url in ["https://bugs.example.com:8443/trac/proj", "http://localhost:8080/bugs/"] {
        assert_eq!(parse_tracker_base_url(base_url).ok().as_deref(), Some(base_url), "self-hosted '{base_url}' must stay accepted unchanged");
        let argv = format!("lpcli bug tracker create --base-url {base_url}");
        assert!(Cli::try_parse_from(argv.split_ascii_whitespace()).is_ok(), "self-hosted '{base_url}' must parse for tracker create");
    }
    // Non-canonical github.com URLs parse but must fail validate_cli for
    // both inference and explicit --type github (custom ports and repeated
    // path segments included).
    for extra in ["", "--type github"] {
        for base_url in [
            "https://github.com:8443/canonical/apport/issues",
            "https://github.com//canonical/apport/issues",
            "http://github.com/canonical/apport/issues",
        ] {
            let argv = format!("lpcli bug tracker create --base-url {base_url} {extra}");
            let cli = Cli::try_parse_from(argv.split_ascii_whitespace()).expect("the URL shape must still parse");
            assert!(validate_cli(&cli).is_err(), "tracker create with '{base_url}' (extra '{extra}') must fail validation");
        }
    }
}

    #[rustfmt::skip]
#[test]
fn format_ensure_tracker_result_prints_returned_identity_and_state() {
    // The printed identity comes from the returned entry, not the request,
    // and the created/reused state is visible.
    let tracker = bugs::BugTracker {
        name: Some("auto-github-canonical-apport".to_string()),
        bug_tracker_type: Some("GitLab Issues".to_string()),
        base_url: Some("https://gitlab.gnome.org/GNOME/mutter/issues".to_string()),
        ..Default::default()
    };
    let joined = format_ensure_tracker_result(&tracker, false).join("\n");
    assert!(
        joined.contains("auto-github-canonical-apport")
            && joined.contains("reused (already existed)")
            && joined.contains("GitLab Issues")
            && joined.contains("https://gitlab.gnome.org/GNOME/mutter/issues"),
        "the returned identity and state must be printed: {joined}"
    );
    assert!(
        format_ensure_tracker_result(&tracker, true).join("\n").contains("created"),
        "a newly registered tracker must be reported as created"
    );
}

    #[rustfmt::skip]
#[test]
fn format_ensure_tracker_result_survives_missing_fields() {
    let lines = format_ensure_tracker_result(&bugs::BugTracker::default(), true);
    assert!(lines.join("\n").contains("(unknown name)"), "a nameless returned tracker must still produce readable output");
}

    #[rustfmt::skip]
    #[test]
    fn watch_url_line_prints_url_and_stays_visible_when_missing() {
        // The final watch URL is printed unconditionally for both link forms: a
        // missing URL must stay visible rather than be silently skipped.
        let watch = bugs::BugWatch { url: Some("https://github.com/canonical/apport/issues/658".to_string()), ..Default::default() };
        assert_eq!(watch_url_line(&watch), "  URL: https://github.com/canonical/apport/issues/658");
        assert!(watch_url_line(&bugs::BugWatch::default()).contains("no watch URL"), "a missing watch URL must stay visible");
    }
}

#[rustfmt::skip]
#[test]
fn watch_linked_tasks_cell_visibility() {
    // Tasks are grouped by the final path segment of bug_watch_link (so a
    // beta-namespace link still matches); unlinked tasks are ignored; names
    // are joined; unknown-id watches are orphans (also with no tasks); a
    // watch without a usable ID is "unknown".
    let task = |display: Option<&str>, watch_link: Option<&str>| {
        let mut t = make_test_task(
            "https://api.launchpad.net/devel/ubuntu/noble/+source/curl/+bug/42",
            "https://api.launchpad.net/devel/ubuntu/noble/+source/curl",
            "curl (Ubuntu Noble)",
            watch_link,
        );
        if let Some(display) = display {
            t.bug_target_display_name = Some(display.to_string());
        }
        t
    };
    let links = collect_watch_task_links(&[
        task(None, Some(WATCH_LINKED_URL)),
        task(Some("curl (via beta)"), Some("https://api.launchpad.net/beta/bugs/2174521/+watch/167246")),
        task(None, None),
    ]);
    assert_eq!(links.len(), 1, "tasks without a watch link are ignored");
    assert_eq!(links["167246"].len(), 2);
    let cell = watch_linked_tasks_cell(Some("167246"), &links);
    assert!(cell.contains("curl (Ubuntu Noble)") && cell.contains("curl (via beta)"), "linked names listed: {cell}");
    assert!(cell.contains(", "), "multiple tasks are joined with ', '");
    assert_eq!(watch_linked_tasks_cell(Some("167245"), &links), "orphan");
    assert_eq!(watch_linked_tasks_cell(Some("167245"), &collect_watch_task_links(&[])), "orphan");
    assert_eq!(watch_linked_tasks_cell(None, &links), "unknown");
}

#[rustfmt::skip]
#[test]
fn cli_bug_watches_and_tasks_short_bug_id_flags() {
    // -b 2174521 (space-separated) for watches and -b2174521 (attached
    // value) for tasks parse identically to the long --bug-id form.
    let Command::Bug(BugCommand::Watches { bug_id }) = Cli::try_parse_from("lpcli bug watches -b 2174521".split_ascii_whitespace()).expect("CLI parsing failed").command else { panic!("Expected Watches") };
    assert_eq!(bug_id, 2174521);
    let Command::Bug(BugCommand::Tasks { bug_id }) = Cli::try_parse_from("lpcli bug tasks -b2174521".split_ascii_whitespace()).expect("CLI parsing failed").command else { panic!("Expected Tasks") };
    assert_eq!(bug_id, 2174521);
}

// -----------------------------------------------------------------------
// bug search
// -----------------------------------------------------------------------

/// `bug search --assignee` (or `-a`) is carried through to the search
/// parameters, with or without the leading `~`, or as an API person URL.
#[test]
fn cli_bug_search_accepts_assignee() {
    let long = Cli::try_parse_from(["lpcli", "bug", "search", "--assignee", "enr0n"]).unwrap();
    validate_cli(&long).unwrap();
    let Command::Bug(BugCommand::Search { assignee, .. }) = long.command else {
        panic!("expected search");
    };
    assert_eq!(assignee.as_deref(), Some("enr0n"));

    let short = Cli::try_parse_from(["lpcli", "bug", "search", "-a", "~enr0n"]).unwrap();
    validate_cli(&short).unwrap();
    let Command::Bug(BugCommand::Search { assignee, .. }) = short.command else {
        panic!("expected search");
    };
    assert_eq!(assignee.as_deref(), Some("~enr0n"));

    let url_cli = Cli::try_parse_from([
        "lpcli",
        "bug",
        "search",
        "--assignee",
        "https://api.launchpad.net/devel/~enr0n",
    ])
    .unwrap();
    validate_cli(&url_cli).unwrap();

    let unfiltered = Cli::try_parse_from(["lpcli", "bug", "search"]).unwrap();
    validate_cli(&unfiltered).unwrap();
    let Command::Bug(BugCommand::Search { assignee, .. }) = unfiltered.command else {
        panic!("expected search");
    };
    assert!(assignee.is_none());
}

/// `bug search --status` is repeatable, accepts comma-separated lists with
/// optional whitespace around commas, matches case-insensitively with
/// Launchpad display spellings, and accepts the two search-only filters.
#[test]
fn cli_bug_search_accepts_repeated_and_comma_separated_statuses() {
    fn display(statuses: &[BugSearchStatus]) -> Vec<String> {
        statuses.iter().map(ToString::to_string).collect()
    }

    let repeated = Cli::try_parse_from([
        "lpcli",
        "bug",
        "search",
        "--status",
        "confirmed",
        "--status",
        "in-progress",
    ])
    .unwrap();
    let Command::Bug(BugCommand::Search { status, .. }) = repeated.command else {
        panic!("expected search");
    };
    assert_eq!(display(&status), ["Confirmed", "In Progress"]);

    let comma_with_spaces = Cli::try_parse_from([
        "lpcli",
        "bug",
        "search",
        "--status",
        "new, confirmed, In Progress, Won't Fix",
    ])
    .unwrap();
    let Command::Bug(BugCommand::Search { status, .. }) = comma_with_spaces.command else {
        panic!("expected search");
    };
    assert_eq!(
        display(&status),
        ["New", "Confirmed", "In Progress", "Won't Fix"]
    );

    let all_15 = [
        ("new", "New"),
        ("incomplete", "Incomplete"),
        ("opinion", "Opinion"),
        ("invalid", "Invalid"),
        ("wont-fix", "Won't Fix"),
        ("expired", "Expired"),
        ("confirmed", "Confirmed"),
        ("triaged", "Triaged"),
        ("in-progress", "In Progress"),
        ("deferred", "Deferred"),
        ("fix-committed", "Fix Committed"),
        ("fix-released", "Fix Released"),
        ("does-not-exist", "Does Not Exist"),
        ("incomplete-with-response", "Incomplete (with response)"),
        ("Incomplete (with response)", "Incomplete (with response)"),
        (
            "incomplete-without-response",
            "Incomplete (without response)",
        ),
        (
            "Incomplete (without response)",
            "Incomplete (without response)",
        ),
    ];
    for (input, expected) in all_15 {
        let parsed = Cli::try_parse_from(["lpcli", "bug", "search", "--status", input])
            .unwrap_or_else(|e| {
                panic!("'{input}' must parse for bug search: {e}");
            });
        let Command::Bug(BugCommand::Search { status, .. }) = parsed.command else {
            panic!("expected search");
        };
        assert_eq!(display(&status), [expected], "input '{input}'");
    }

    let unfiltered = Cli::try_parse_from(["lpcli", "bug", "search"]).unwrap();
    let Command::Bug(BugCommand::Search { status, .. }) = unfiltered.command else {
        panic!("expected search");
    };
    assert!(status.is_empty());
}

/// An unknown or empty search status is a usage error (exit code 2), not a
/// Launchpad 400.
#[test]
fn cli_bug_search_rejects_unknown_status() {
    for invalid in [
        "In-Progressing",
        "unknown",
        "Unknown",
        "",
        "   ",
        "confirmed,",
    ] {
        let error =
            Cli::try_parse_from(["lpcli", "bug", "search", "--status", invalid]).unwrap_err();
        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::InvalidValue,
            "input '{invalid}'"
        );
        assert_eq!(error.exit_code(), 2, "input '{invalid}'");
    }
}

// -----------------------------------------------------------------------
// bug status vocabulary
// -----------------------------------------------------------------------

#[cfg(feature = "authentication")]
mod bug_status_vocabulary_tests {
    use super::*;

    /// Every documented spelling of a status selects the same variant, and the
    /// display form sent to Launchpad is unchanged.
    #[test]
    fn cli_bug_status_accepts_kebab_and_launchpad_spellings() {
        let cases: &[(&[&str], BugTaskStatus, &str)] = &[
            (
                &["incomplete", "Incomplete", "INCOMPLETE"],
                BugTaskStatus::Incomplete,
                "Incomplete",
            ),
            (
                &[
                    "in-progress",
                    "In-Progress",
                    "IN-PROGRESS",
                    "in progress",
                    "In Progress",
                ],
                BugTaskStatus::InProgress,
                "In Progress",
            ),
            (
                &["deferred", "Deferred", "DEFERRED"],
                BugTaskStatus::Deferred,
                "Deferred",
            ),
            (
                &[
                    "fix-committed",
                    "Fix-Committed",
                    "fix committed",
                    "Fix Committed",
                ],
                BugTaskStatus::FixCommitted,
                "Fix Committed",
            ),
            (
                &["wont-fix", "Wont-Fix", "won't fix", "Won't Fix", "WONT FIX"],
                BugTaskStatus::WontFix,
                "Won't Fix",
            ),
            (
                &["fix released", "Fix Released"],
                BugTaskStatus::FixReleased,
                "Fix Released",
            ),
            (
                &["does-not-exist", "does not exist", "Does Not Exist"],
                BugTaskStatus::DoesNotExist,
                "Does Not Exist",
            ),
        ];
        for &(spellings, expected, display) in cases {
            for spelling in spellings {
                let cli = Cli::try_parse_from([
                    "lpcli",
                    "bug",
                    "set-status",
                    "--bug-id",
                    "1",
                    "--target",
                    "curl",
                    "--series",
                    "noble",
                    "--status",
                    spelling,
                ])
                .unwrap_or_else(|error| panic!("'{spelling}' must parse for set-status: {error}"));
                let Command::Bug(BugCommand::SetStatus { status, .. }) = cli.command else {
                    panic!("expected set-status");
                };
                assert_eq!(status, expected, "spelling '{spelling}'");
                assert_eq!(status.to_string(), display, "spelling '{spelling}'");
                assert_eq!(bugs::BugTaskStatus::from(status).to_string(), display);

                let add_cli = Cli::try_parse_from([
                    "lpcli", "bug", "add-task", "--bug-id", "1", "--status", spelling,
                ])
                .unwrap_or_else(|error| panic!("'{spelling}' must parse for add-task: {error}"));
                let Command::Bug(BugCommand::AddTask {
                    status: Some(status),
                    ..
                }) = add_cli.command
                else {
                    panic!("expected add-task with status");
                };
                assert_eq!(status, expected, "add-task spelling '{spelling}'");
            }
        }
        assert!(crate::output::status_style("Does Not Exist").is_some());
    }

    /// Every writable `bug_task` status Launchpad defines accepts its kebab-case
    /// spelling and maps to the exact Launchpad API string.
    #[test]
    fn cli_bug_status_accepts_every_launchpad_status() {
        let launchpad = [
            ("new", BugTaskStatus::New, "New"),
            ("incomplete", BugTaskStatus::Incomplete, "Incomplete"),
            ("opinion", BugTaskStatus::Opinion, "Opinion"),
            ("invalid", BugTaskStatus::Invalid, "Invalid"),
            ("wont-fix", BugTaskStatus::WontFix, "Won't Fix"),
            ("expired", BugTaskStatus::Expired, "Expired"),
            ("confirmed", BugTaskStatus::Confirmed, "Confirmed"),
            ("triaged", BugTaskStatus::Triaged, "Triaged"),
            ("in-progress", BugTaskStatus::InProgress, "In Progress"),
            ("deferred", BugTaskStatus::Deferred, "Deferred"),
            (
                "fix-committed",
                BugTaskStatus::FixCommitted,
                "Fix Committed",
            ),
            ("fix-released", BugTaskStatus::FixReleased, "Fix Released"),
            (
                "does-not-exist",
                BugTaskStatus::DoesNotExist,
                "Does Not Exist",
            ),
        ];
        for (name, expected, display) in launchpad {
            let cli = Cli::try_parse_from([
                "lpcli", "bug", "add-task", "--bug-id", "1", "--status", name,
            ])
            .unwrap_or_else(|error| panic!("'{name}' must parse: {error}"));
            let Command::Bug(BugCommand::AddTask { status, .. }) = cli.command else {
                panic!("expected add-task");
            };
            let parsed = status.unwrap_or_else(|| panic!("'{name}' must select a status"));
            assert_eq!(parsed, expected, "'{name}'");
            assert_eq!(parsed.to_string(), display, "'{name}'");
            assert_eq!(
                bugs::BugTaskStatus::from(parsed).to_string(),
                display,
                "'{name}'"
            );
        }
    }

    /// Search-only filters and read-only `Unknown` must be rejected locally as
    /// usage errors (exit code 2) rather than triggering HTTP 400 or partial
    /// mutations on `bug add-task` / `bug set-status`.
    #[test]
    fn cli_bug_status_rejects_search_only_and_unwritable_statuses() {
        for invalid in [
            "incomplete-with-response",
            "Incomplete (with response)",
            "incomplete-without-response",
            "Incomplete (without response)",
            "unknown",
            "Unknown",
        ] {
            let set_err = Cli::try_parse_from([
                "lpcli",
                "bug",
                "set-status",
                "--bug-id",
                "1",
                "--target",
                "curl",
                "--series",
                "noble",
                "--status",
                invalid,
            ])
            .unwrap_err();
            assert_eq!(
                set_err.kind(),
                clap::error::ErrorKind::InvalidValue,
                "set-status {invalid}"
            );
            assert_eq!(set_err.exit_code(), 2, "set-status {invalid}");

            let add_err = Cli::try_parse_from([
                "lpcli", "bug", "add-task", "--bug-id", "1", "--status", invalid,
            ])
            .unwrap_err();
            assert_eq!(
                add_err.kind(),
                clap::error::ErrorKind::InvalidValue,
                "add-task {invalid}"
            );
            assert_eq!(add_err.exit_code(), 2, "add-task {invalid}");
        }
    }

    /// An unknown status is a usage error (exit code 2), not a Launchpad 400.
    #[test]
    fn cli_bug_status_rejects_unknown_spelling() {
        let error = Cli::try_parse_from([
            "lpcli",
            "bug",
            "set-status",
            "--bug-id",
            "1",
            "--target",
            "curl",
            "--series",
            "noble",
            "--status",
            "In-Progressing",
        ])
        .unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::InvalidValue);
    }
}

#[test]
fn cli_bug_search_rejects_invalid_assignee() {
    for bad in [
        "",
        "   ",
        "~",
        "~~enr0n",
        ".",
        "..",
        "a/b",
        "https://launchpad.net/~enr0n",
        "https://user:secretpw@api.launchpad.net/devel/~enr0n",
        "https://evil.example/devel/~enr0n",
        "https://api.launchpad.net/devel/~enr0n?x=1",
        "https://api.launchpad.net/devel/bugs/1",
    ] {
        let cli = Cli::try_parse_from(["lpcli", "bug", "search", "--assignee", bad]).unwrap();
        let err = validate_cli(&cli).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::InvalidValue, "{bad:?}");
        assert_eq!(err.exit_code(), 2, "{bad:?}");
        let msg = err.to_string();
        assert!(!msg.contains("secretpw"), "{msg}");
    }
}

#[cfg(feature = "authentication")]
mod bug_text_input_and_link_selector_tests {
    use super::*;

    #[rustfmt::skip]
    #[test]
    fn find_task_to_link_without_selector_auto_links_single_task() {
    // Current intended selection semantics for BOTH link forms: with no
    // selector at all, a single remaining task is auto-selected; multiple
    // candidates are refused rather than guessed between. (Sparse task
    // fixture: absent optional fields deserialise as `None`.)
    let task = |display: &str, target: &str| -> bugs::BugTask {
        serde_json::from_value(serde_json::json!({
            "self_link": format!("https://api.launchpad.net/devel{target}/+bug/2174521"),
            "bug_link": "https://api.launchpad.net/devel/bugs/2174521",
            "bug_target_display_name": display,
            "target_link": format!("https://api.launchpad.net/devel{target}"),
        }))
        .expect("task fixture must deserialise")
    };
    let single = vec![task("apport (Ubuntu)", "/ubuntu/+source/apport")];
    let found = find_task_to_link(&single, 2174521, &TaskLinkSelector::default())
        .expect("a single task must be auto-selected when no selector is given");
    assert_eq!(found.bug_target_display_name.as_deref(), Some("apport (Ubuntu)"));
    let tasks = vec![
        task("apport (Ubuntu)", "/ubuntu/+source/apport"),
        task("apport (Debian)", "/debian/+source/apport"),
    ];
    match find_task_to_link(&tasks, 2174521, &TaskLinkSelector::default()) {
        Err(lpcli::error::LpError::Other(msg)) => {
            assert!(msg.contains("Multiple matching tasks"), "unexpected message: {msg}");
        }
        other => panic!("Expected the ambiguous-selection error, got {other:?}"),
    }
    // Regression test: a sole series-less task must not be guessed when no
    // selector was given (here Debian would previously have been chosen).
    let mixed = vec![
        task("apport (Debian)", "/debian/+source/apport"),
        task("apport (Ubuntu Noble)", "/ubuntu/noble/+source/apport"),
    ];
    match find_task_to_link(&mixed, 2174521, &TaskLinkSelector::default()) {
        Err(lpcli::error::LpError::Other(msg)) => {
            for expected in ["Multiple matching tasks", "apport (Debian)", "apport (Ubuntu Noble)", "No task was selected or modified", "--task-url"] {
                assert!(msg.contains(expected), "missing '{expected}' in: {msg}");
            }
        }
        other => panic!("Expected the ambiguous-selection error, got {other:?}"),
    }
    // An explicit target keeps the documented series-less preference.
    let selected = TaskLinkSelector { target: Some("apport".to_string()), ..Default::default() };
    let found = find_task_to_link(&mixed, 2174521, &selected).expect("the target narrows the candidates");
    assert_eq!(found.bug_target_display_name.as_deref(), Some("apport (Debian)"));
}

    // -----------------------------------------------------------------------
    // bug set-description
    // -----------------------------------------------------------------------

    /// `bug set-description --description` parses the bug id and description text.
    #[test]
    fn cli_bug_set_description_accepts_description_text() {
        let cli = Cli::try_parse_from([
            "lpcli",
            "bug",
            "set-description",
            "--bug-id",
            "2174396",
            "--description",
            "Crash when unlocking the session.",
        ])
        .unwrap();
        match cli.command {
            Command::Bug(BugCommand::SetDescription {
                bug_id,
                description,
                description_file,
            }) => {
                assert_eq!(bug_id, 2174396);
                assert_eq!(
                    description.as_deref(),
                    Some("Crash when unlocking the session.")
                );
                assert!(description_file.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    /// `bug set-description --description-file` parses the file path.
    #[test]
    fn cli_bug_set_description_accepts_description_file() {
        let cli = Cli::try_parse_from([
            "lpcli",
            "bug",
            "set-description",
            "-b",
            "42",
            "--description-file",
            "/tmp/description.txt",
        ])
        .unwrap();
        match cli.command {
            Command::Bug(BugCommand::SetDescription {
                bug_id,
                description,
                description_file,
            }) => {
                assert_eq!(bug_id, 42);
                assert!(description.is_none());
                assert_eq!(description_file.as_deref(), Some("/tmp/description.txt"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    /// `-` is accepted as the `--description-file` value (meaning stdin).
    #[test]
    fn cli_bug_set_description_accepts_stdin_marker() {
        let cli = Cli::try_parse_from([
            "lpcli",
            "bug",
            "set-description",
            "-b",
            "42",
            "--description-file",
            "-",
        ])
        .unwrap();
        match cli.command {
            Command::Bug(BugCommand::SetDescription {
                description_file, ..
            }) => {
                assert_eq!(description_file.as_deref(), Some("-"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    /// Omitting both `--description` and `--description-file` is an error.
    #[test]
    fn cli_bug_set_description_requires_description_or_file() {
        let err =
            Cli::try_parse_from(["lpcli", "bug", "set-description", "--bug-id", "42"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
    }

    /// `--message-file -` is accepted by `add-comment` and `edit-comment`, and each
    /// command requires exactly one of `--message` and `--message-file`.
    #[test]
    fn cli_bug_comment_text_sources_require_exactly_one() {
        let add = Cli::try_parse_from([
            "lpcli",
            "bug",
            "add-comment",
            "-b",
            "42",
            "--message-file",
            "-",
        ])
        .unwrap();
        let Command::Bug(BugCommand::AddComment {
            message,
            message_file,
            ..
        }) = add.command
        else {
            panic!("expected add-comment");
        };
        assert!(message.is_none());
        assert_eq!(message_file.as_deref(), Some("-"));

        let edit = Cli::try_parse_from([
            "lpcli",
            "bug",
            "edit-comment",
            "-b",
            "42",
            "-c",
            "1",
            "--message-file",
            "-",
        ])
        .unwrap();
        let Command::Bug(BugCommand::EditComment {
            message,
            message_file,
            ..
        }) = edit.command
        else {
            panic!("expected edit-comment");
        };
        assert!(message.is_none());
        assert_eq!(message_file.as_deref(), Some("-"));

        for argv in [
            vec!["lpcli", "bug", "add-comment", "-b", "42"],
            vec!["lpcli", "bug", "edit-comment", "-b", "42", "-c", "1"],
        ] {
            let err = Cli::try_parse_from(&argv).unwrap_err();
            assert_eq!(
                err.kind(),
                clap::error::ErrorKind::MissingRequiredArgument,
                "{argv:?}"
            );
        }
        for argv in [
            vec![
                "lpcli",
                "bug",
                "add-comment",
                "-b",
                "42",
                "-m",
                "text",
                "--message-file",
                "comment.txt",
            ],
            vec![
                "lpcli",
                "bug",
                "edit-comment",
                "-b",
                "42",
                "-c",
                "1",
                "-m",
                "text",
                "--message-file",
                "comment.txt",
            ],
        ] {
            let err = Cli::try_parse_from(&argv).unwrap_err();
            assert_eq!(
                err.kind(),
                clap::error::ErrorKind::ArgumentConflict,
                "{argv:?}"
            );
        }
    }

    /// Passing both `--description` and `--description-file` is an error.
    #[test]
    fn cli_bug_set_description_rejects_description_and_file_together() {
        let err = Cli::try_parse_from([
            "lpcli",
            "bug",
            "set-description",
            "--bug-id",
            "42",
            "--description",
            "text",
            "--description-file",
            "/tmp/description.txt",
        ])
        .unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    /// `read_text_file` reads the file contents verbatim, including newlines and
    /// unicode text.
    #[test]
    fn read_text_file_reads_file_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("description.txt");
        std::fs::write(&path, "line one\nline two ✓\n").unwrap();

        let text = read_text_file(path.to_str().unwrap(), "description")
            .expect("reading the file should succeed");
        assert_eq!(text, "line one\nline two ✓\n");
    }

    /// `read_text_file` reports a helpful error naming the path for a missing file
    /// (mirroring the attachment-reader error pattern).
    #[test]
    fn read_text_file_missing_file_is_an_error() {
        let err = read_text_file("/nonexistent/description.txt", "description").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("Failed to read description file '/nonexistent/description.txt'"),
            "msg: {msg}"
        );
    }

    /// `resolve_new_description` returns the text given via `--description`.
    #[test]
    fn resolve_new_description_accepts_text() {
        let text = resolve_new_description(Some("Updated description.".into()), None)
            .expect("text should be accepted");
        assert_eq!(text, "Updated description.");
    }

    /// `resolve_new_description` reads the file given via `--description-file`.
    #[test]
    fn resolve_new_description_reads_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("description.txt");
        std::fs::write(&path, "description from a file").unwrap();

        let text = resolve_new_description(None, Some(path.to_str().unwrap()))
            .expect("file input should be accepted");
        assert_eq!(text, "description from a file");
    }

    /// `resolve_new_description` rejects an empty `--description` value.
    #[test]
    fn resolve_new_description_rejects_empty_text() {
        let err = resolve_new_description(Some(String::new()), None).unwrap_err();
        assert!(err.to_string().contains("must not be empty"), "msg: {err}");
        assert_eq!(err.exit_code(), 2, "{err}");
    }

    /// `resolve_new_description` rejects a whitespace-only `--description` value.
    #[test]
    fn resolve_new_description_rejects_whitespace_only_text() {
        let err = resolve_new_description(Some("  \n\t".into()), None).unwrap_err();
        assert!(err.to_string().contains("must not be empty"), "msg: {err}");
        assert_eq!(err.exit_code(), 2, "{err}");
    }

    /// `resolve_new_description` rejects an empty description file, so an empty
    /// pipe or file cannot silently wipe the current description.
    #[test]
    fn resolve_new_description_rejects_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.txt");
        std::fs::write(&path, "").unwrap();

        let err = resolve_new_description(None, Some(path.to_str().unwrap())).unwrap_err();
        assert!(err.to_string().contains("must not be empty"), "msg: {err}");
        assert_eq!(err.exit_code(), 2, "{err}");
    }

    /// `resolve_new_comment` accepts inline `--message` text and reads
    /// `--message-file` verbatim, including quotes and newlines.
    #[test]
    fn resolve_new_comment_accepts_inline_and_file_text() {
        let inline = resolve_new_comment(Some("It's fixed.".into()), None)
            .expect("inline text should be accepted");
        assert_eq!(inline, "It's fixed.");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("comment.txt");
        std::fs::write(&path, "It's fixed:\n\n  cannot reproduce\n").unwrap();
        let from_file = resolve_new_comment(None, Some(path.to_str().unwrap()))
            .expect("file input should be accepted");
        assert_eq!(from_file, "It's fixed:\n\n  cannot reproduce\n");
    }

    /// `resolve_new_comment` rejects empty input, so an empty file or pipe cannot
    /// post or replace a comment with blank text.
    #[test]
    fn resolve_new_comment_rejects_empty_text_and_files() {
        let err = resolve_new_comment(Some(" \n\t".into()), None).unwrap_err();
        assert!(err.to_string().contains("must not be empty"), "msg: {err}");
        assert_eq!(err.exit_code(), 2, "{err}");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.txt");
        std::fs::write(&path, "").unwrap();
        let err = resolve_new_comment(None, Some(path.to_str().unwrap())).unwrap_err();
        assert!(err.to_string().contains("must not be empty"), "msg: {err}");
        assert_eq!(err.exit_code(), 2, "{err}");

        // Attachment-only `add-comment` permits an empty comment string.
        assert_eq!(
            resolve_new_comment_with_attachment(Some(String::new()), None, true).unwrap(),
            ""
        );
    }

    /// `resolve_new_comment` reports a missing message file by flag-appropriate
    /// name, not as a description file.
    #[test]
    fn resolve_new_comment_missing_file_names_the_comment() {
        let err = resolve_new_comment(None, Some("/nonexistent/comment.txt")).unwrap_err();
        assert!(
            err.to_string()
                .contains("Failed to read comment file '/nonexistent/comment.txt'"),
            "msg: {err}"
        );
    }

    /// A `--message-file -` source reads standard input verbatim, quotes included.
    #[test]
    fn read_text_source_stdin_dash_reads_comment() {
        use std::io::Cursor;

        let text = read_text_source("-", "comment", Cursor::new(b"It's piped.\n".to_vec()))
            .expect("stdin should be accepted");
        assert_eq!(text, "It's piped.\n");
    }
}

/// `comment_indexes` falls back to each message's collection position when
/// Launchpad sends no `index`, and includes deleted comments so later
/// positions do not shift.
#[test]
fn comment_indexes_fall_back_to_collection_position() {
    let base = "https://api.launchpad.net/devel/bugs/42";
    let entries = vec![
        serde_json::json!({"self_link": format!("{base}/comments/0")}),
        serde_json::json!({
            "self_link": format!("{base}/comments/1"),
            "date_deleted": "2026-01-04T00:00:00+00:00",
        }),
        serde_json::json!({"self_link": format!("{base}/comments/2")}),
    ];

    assert_eq!(comment_indexes(&entries), vec![0, 1, 2]);
}

/// `comment_indexes` prefers an explicit Launchpad `index` member when one is
/// present, including on a deleted comment.
#[test]
fn comment_indexes_prefer_launchpad_index() {
    let base = "https://api.launchpad.net/devel/bugs/42";
    let entries = vec![
        serde_json::json!({"self_link": format!("{base}/comments/0"), "index": 0}),
        serde_json::json!({
            "self_link": format!("{base}/comments/7"),
            "index": 7,
            "date_deleted": "2026-01-04T00:00:00+00:00",
        }),
        serde_json::json!({"self_link": format!("{base}/comments/8"), "index": 8}),
    ];

    assert_eq!(comment_indexes(&entries), vec![0, 7, 8]);
}

#[cfg(feature = "authentication")]
mod bug_bounded_input_and_prepare_tests {
    use super::*;

    /// `read_text_from_reader` reads stdin-style input verbatim.
    #[test]
    fn read_text_from_reader_reads_input() {
        use std::io::Cursor;

        let text = read_text_from_reader(Cursor::new(b"piped description\n".to_vec()))
            .expect("reading should succeed");
        assert_eq!(text, "piped description\n");
    }

    /// `read_text_from_reader` surfaces non-UTF-8 input as an I/O error.
    #[test]
    fn read_text_from_reader_rejects_non_utf8() {
        use std::io::Cursor;

        let err = read_text_from_reader(Cursor::new(vec![0xff, 0xfe, 0x41]))
            .expect_err("non-UTF-8 input should be an error");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn read_text_source_bounded_enforces_size_limit_for_files_and_stdin() {
        use std::io::Cursor;

        let err_stdin =
            read_text_source_bounded("-", "comment", Cursor::new(b"123456".to_vec()), 5)
                .unwrap_err();
        assert_eq!(err_stdin.exit_code(), 2, "{err_stdin}");
        assert!(
            err_stdin.to_string().contains("exceeds the maximum"),
            "{err_stdin}"
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.txt");
        std::fs::write(&path, "123456").unwrap();
        let err_file = read_text_source_bounded(
            path.to_str().unwrap(),
            "comment",
            Cursor::new(Vec::new()),
            5,
        )
        .unwrap_err();
        assert_eq!(err_file.exit_code(), 2, "{err_file}");
        assert!(
            err_file.to_string().contains("exceeds the maximum"),
            "{err_file}"
        );
    }

    #[tokio::test]
    async fn prepare_bug_command_enforces_no_input_tty_and_validates_before_auth() {
        let tty_err = prepare_bug_command(
            BugCommand::EditComment {
                bug_id: 42,
                comment_index: 1,
                message: None,
                message_file: Some("-".into()),
            },
            true,
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(tty_err.exit_code(), 2, "{tty_err}");

        let missing_file_err = prepare_bug_command(
            BugCommand::AddComment {
                bug_id: 42,
                message: None,
                message_file: Some("/nonexistent/comment.txt".into()),
                attachment_file: None,
                attachment_url: None,
                attachment_description: None,
                attachment_type: None,
            },
            true,
            false,
        )
        .await
        .unwrap_err();
        assert!(matches!(missing_file_err, lpcli::error::LpError::Io(_)));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ok.txt");
        std::fs::write(&path, "Resolved early\n").unwrap();
        let prepared = prepare_bug_command(
            BugCommand::EditComment {
                bug_id: 42,
                comment_index: 1,
                message: None,
                message_file: Some(path.to_str().unwrap().into()),
            },
            true,
            true,
        )
        .await
        .unwrap();
        match prepared {
            BugCommand::EditComment {
                message,
                message_file,
                ..
            } => {
                assert_eq!(message.as_deref(), Some("Resolved early\n"));
                assert!(message_file.is_none());
            }
            _ => panic!("expected EditComment"),
        }
    }
}

// skills command (embedded agent skill documentation)
// -----------------------------------------------------------------------

/// Both root help forms surface the embedded agent skills command.
#[test]
fn root_help_lists_agent_skills_command() {
    for args in [vec!["lpcli", "--help"], vec!["lpcli", "help"]] {
        let err = Cli::try_parse_from(&args).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::DisplayHelp, "{args:?}");
        let help = err
            .to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(help.contains("skills"), "{args:?}: {help}");
        assert!(
            help.contains("Agent Skills (coding agents should read this first)"),
            "{args:?}: {help}"
        );
    }
}

#[test]
fn early_error_output_tolerates_fields_until_configuration_selects_json() {
    let cli = Cli::try_parse_from(["lpcli", "--fields", "name", "status"]).unwrap();
    validate_cli(&cli).unwrap();
    let output = initial_error_output(&cli, &output::Environment::default(), (false, false));
    assert_eq!(output.mode(), OutputMode::Rich);

    let env = output::Environment::default();
    let error = resolve_command_output(&cli, &config::AppConfig::default(), &env, (false, false))
        .unwrap_err();
    assert!(error.contains("--fields requires JSON output"));

    let mut settings = config::AppConfig::default();
    settings.display.format = Some(OutputMode::Json);
    assert_eq!(
        resolve_command_output(&cli, &settings, &env, (false, false))
            .unwrap()
            .mode(),
        OutputMode::Json
    );
}

#[cfg(not(feature = "authentication"))]
mod anonymous_cli {
    use super::*;
    use crate::output::tests::{assert_plain_invariants, assert_tsv_invariants};

    #[test]
    fn public_read_commands_and_public_flag_parse_and_validate() {
        let data_reads: &[&[&str]] = &[
            &["bug", "show", "-b", "42"],
            &["bug", "search", "--target", "ubuntu"],
            &["bug", "tasks", "-b", "42"],
            &["bug", "comments", "-b", "42"],
            &["bug", "attachments", "-b", "42"],
            &["bug", "subscriptions", "-b", "42"],
            &["bug", "watches", "-b", "42"],
            &["bug", "remote-bug-trackers"],
            &["package", "search", "--series", "noble", "--name", "curl"],
            &["package", "build", "show", "--build-id", "42"],
            &["package", "build", "logs", "--series", "noble"],
            &["webhook", "list", "--target", "ubuntu"],
            &[
                "webhook",
                "deliveries",
                "--webhook-url",
                "https://api.launchpad.net/devel/ubuntu/+webhook/1",
            ],
            &["snap", "show", "--owner", "jdoe", "--name", "my-snap"],
            &["snap", "find", "--owner", "jdoe"],
            &["snap", "builds", "--owner", "jdoe", "--name", "my-snap"],
            &[
                "snap",
                "completed-builds",
                "--owner",
                "jdoe",
                "--name",
                "my-snap",
            ],
            &["queue", "search", "--status", "new"],
            &[
                "queue", "info", "--name", "curl", "--status", "new", "--arch", "source",
            ],
            &[
                "queue", "download", "--name", "curl", "--status", "new", "--arch", "source",
            ],
        ];
        for read in data_reads {
            let mut argv = vec!["lpcli"];
            argv.extend_from_slice(read);
            let cli = Cli::try_parse_from(&argv)
                .unwrap_or_else(|err| panic!("{argv:?} must parse: {err}"));
            validate_cli(&cli).unwrap_or_else(|err| panic!("{argv:?} must validate: {err}"));
            assert_eq!(parsed_read_policy(&argv), ReadAuthPolicy::Anonymous);

            let mut public_argv = vec!["lpcli", "--public"];
            public_argv.extend_from_slice(read);
            let public_cli = Cli::try_parse_from(&public_argv)
                .unwrap_or_else(|err| panic!("{public_argv:?} must parse: {err}"));
            validate_cli(&public_cli)
                .unwrap_or_else(|err| panic!("{public_argv:?} must validate: {err}"));
            assert_eq!(parsed_read_policy(&public_argv), ReadAuthPolicy::Anonymous);
        }

        for utility in [
            &["lpcli", "status"][..],
            &["lpcli", "schema"][..],
            &["lpcli", "skills"][..],
            &["lpcli", "skill"][..],
        ] {
            let cli = Cli::try_parse_from(utility)
                .unwrap_or_else(|err| panic!("{utility:?} must parse: {err}"));
            validate_cli(&cli).unwrap_or_else(|err| panic!("{utility:?} must validate: {err}"));
        }

        // `read_client` always returns an anonymous, non-hardware-bound client.
        let client = read_client(ReadAuthPolicy::Anonymous, std::time::Duration::from_secs(0))
            .expect("anonymous read_client must never fail");
        assert!(!client.is_hardware_bound());
    }

    #[test]
    fn auth_and_mutation_commands_and_flags_are_rejected_at_parse_time() {
        let rejected: &[&[&str]] = &[
            &["lpcli", "login"],
            &["lpcli", "logout"],
            &["lpcli", "hardware-token", "keys"],
            &["lpcli", "hardware-token", "clear-cache"],
            &["lpcli", "access-token", "list", "--project", "ubuntu"],
            &["lpcli", "bug", "create", "-T", "title", "-d", "desc"],
            &["lpcli", "bug", "add-comment", "-b", "1", "-m", "hi"],
            &[
                "lpcli",
                "bug",
                "tracker",
                "create",
                "--base-url",
                "https://github.com/canonical/apport/issues",
            ],
            &["lpcli", "package", "build", "retry", "--build-id", "1"],
            &[
                "lpcli",
                "webhook",
                "create",
                "--target",
                "ubuntu",
                "--delivery-url",
                "https://example.com/hook",
                "--event-types",
                "git:push:0.1",
            ],
            &[
                "lpcli",
                "webhook",
                "ping",
                "--webhook-url",
                "https://api.launchpad.net/devel/ubuntu/+webhook/1",
            ],
            &[
                "lpcli",
                "webhook",
                "delete",
                "--webhook-url",
                "https://api.launchpad.net/devel/ubuntu/+webhook/1",
            ],
            &[
                "lpcli",
                "snap",
                "request-builds",
                "--owner",
                "jdoe",
                "--name",
                "my-snap",
            ],
            &["lpcli", "queue", "accept", "-n", "curl", "-a", "source"],
            &["lpcli", "queue", "reject", "-n", "curl", "-a", "source"],
            &["lpcli", "--authenticated", "bug", "show", "-b", "1"],
            &["lpcli", "--quiet", "bug", "show", "-b", "1"],
        ];
        for argv in rejected {
            let err = Cli::try_parse_from(*argv)
                .expect_err(&format!("{argv:?} must be rejected at parse time"));
            assert_eq!(err.exit_code(), 2, "{argv:?}: {err}");
        }

        let help = Cli::try_parse_from(["lpcli", "--help"])
            .unwrap_err()
            .to_string();
        for omitted in [
            "login",
            "logout",
            "hardware-token",
            "access-token",
            "--authenticated",
            "--quiet",
        ] {
            assert!(
                !help.contains(omitted),
                "anonymous root help must not list {omitted:?}:\n{help}"
            );
        }
    }

    #[test]
    fn anonymous_status_report_matches_json_contract_v1_and_all_output_modes() {
        let online = status::ServerStatus {
            reachable: true,
            http_status: Some(200),
            resource_type_link: Some("https://api.launchpad.net/devel/#service-root".into()),
            error: None,
        };
        let offline = status::ServerStatus {
            reachable: false,
            http_status: Some(503),
            resource_type_link: None,
            error: Some("HTTP 503: Service Unavailable".into()),
        };

        for server in [&online, &offline] {
            let report = anonymous_status_report(server);
            let rendered_json = Output::fixed(OutputMode::Json, false, 100).render(&report);
            let parsed: serde_json::Value = serde_json::from_str(&rendered_json).unwrap();
            assert_eq!(parsed, report.json);
            assert_eq!(
                parsed,
                serde_json::json!({
                    "lpcli": {
                        "authentication": {
                            "credentials": "none",
                            "account": null,
                            "verified": false,
                        },
                        "server": {
                            "reachable": server.reachable,
                            "http_status": server.http_status,
                            "resource_type_link": server.resource_type_link,
                            "error": server.error,
                        },
                    }
                })
            );

            let tsv = Output::fixed(OutputMode::Tsv, false, 100).render(&report);
            assert_tsv_invariants(&tsv, 1);
            let mut lines = tsv.lines();
            assert_eq!(
                lines.next(),
                Some(
                    "credentials\taccount\tverified\treachable\thttp_status\tresource_type_link\terror"
                )
            );
            let row = lines.next().unwrap();
            assert!(row.starts_with(&format!("none\t\tfalse\t{}\t", server.reachable)));

            let plain = Output::fixed(OutputMode::Plain, false, 100).render(&report);
            assert_plain_invariants(&plain);
            assert!(plain.contains("Authentication\n"), "{plain}");
            assert!(
                plain.contains(
                    "Built without the `authentication` feature (anonymous public reads only)."
                ),
                "{plain}"
            );
            assert!(plain.contains("Launchpad API Server\n"), "{plain}");

            let rich = Output::fixed(OutputMode::Rich, false, 100).render(&report);
            assert!(!rich.contains('\u{1b}'), "{rich}");
            assert!(rich.contains("Authentication"), "{rich}");
            assert!(
                rich.contains(
                    "Built without the `authentication` feature (anonymous public reads only)."
                ),
                "{rich}"
            );
            assert!(rich.contains("Launchpad API Server"), "{rich}");
        }
    }
}

#[path = "tests/mock_support.rs"]
mod mock_support;
#[path = "tests/phase1_bug.rs"]
mod phase1_bug;
#[path = "tests/phase1_builds.rs"]
mod phase1_builds;
#[path = "tests/phase1_git.rs"]
mod phase1_git;
#[cfg(feature = "authentication")]
#[path = "tests/phase1_identity.rs"]
mod phase1_identity;
#[path = "tests/phase1_queue.rs"]
mod phase1_queue;
#[path = "tests/phase1_read_domains.rs"]
mod phase1_read_domains;
#[path = "tests/phase1_webhook_snap_token.rs"]
mod phase1_webhook_snap_token;
#[path = "tests/phase2_accessibility.rs"]
mod phase2_accessibility;
#[path = "tests/phase3_visual_polish.rs"]
mod phase3_visual_polish;
#[path = "tests/phase4_hardening.rs"]
mod phase4_hardening;
