# Changelog

All notable changes to lpcli are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and lpcli follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html) as
applied by [Cargo](https://doc.rust-lang.org/cargo/reference/semver.html). While
lpcli is below 1.0, Cargo treats a change in the minor version (for example,
0.4 to 0.5) as an incompatible release, which may contain breaking changes.

## [Unreleased]

## [0.6.2] - 2026-12-15

### Changed

- Clarified `lpcli queue search` documentation in `SKILL.md` and `README.md`:
  `--status` is required (listing all five values and noting there is no
  all-statuses or multi-value form), `--series` defaults to the current
  development series, `--limit` defaults to `30`, `queue search` has no
  `--arch` filter, and added an "Is a package queued?" workflow (#111).
- Updated `serde_json` from `1.0.154` to `1.0.157` in `Cargo.lock` (#112).

### Internal

- Completed migration of all library, CLI, and integration HTTP tests from
  `mockito` to `httpmock` (`default-features = false`) and removed `mockito`
  from dev-dependencies (#77).
- Expanded `tests/support/mod.rs` with recursive Launchpad origin rebasing,
  redirect-disabled anonymous fixture recording (`LPCLI_RECORD_FIXTURES=1`),
  deduplicated atomic fixture writes, and recorded anonymous fixtures under
  `tests/fixtures/` for bugs, bug trackers, Git repositories, and multi-page
  project series pagination; added shared mock guards in `src/test_support.rs`,
  `src/bin/lpcli/tests/mock_support.rs`, and `tests/support_selftest.rs`.

## [0.6.1] - 2026-12-04

### Added

- Default-on `authentication` Cargo feature, plus unconditional
  `LaunchpadClient::anonymous()` and `Default` implementations. Building with
  `default-features = false` (`--no-default-features`) omits the OAuth, OS
  keyring, and USB FIDO2 hardware-token dependency stacks and gates
  authenticated/mutation APIs out at compile time while retaining public
  Launchpad read APIs (including public webhook reads) and an anonymous-only
  `lpcli` CLI (`status`, `schema`, `skills`, and public read subcommands).
  In such builds, HTTP 401 errors carry a hint explaining that the resource
  needs an authentication-enabled build instead of suggesting `lpcli login`.
- `--public` is accepted by `lpcli webhook list` and `lpcli webhook deliveries`.
  Without it, both commands still authenticate as before.
- `download::MilestoneProgress` to adapt per-chunk download callbacks for
  `LaunchpadClient::download_to_file_with_progress` and
  `LaunchpadClient::download_public_to_file_with_progress` into fixed
  byte-interval progress reports, with final completion reporting via
  `MilestoneProgress::finish`.
- `LaunchpadClient::download_to_file_with_progress` now accepts `FnMut`
  callbacks (backwards-compatible with `Fn`), matching
  `download_public_to_file_with_progress`.

### Fixed

- Windows builds of the `lpcli` binary now reserve a 4 MiB stack via `build.rs`
  (`/STACK:4194304` on MSVC, `-Wl,--stack,4194304` on GNU), preventing
  `STATUS_STACK_OVERFLOW` during Clap CLI construction in Windows debug builds.
- Made `Retry-After` boundary tests and CLI download snapshot path redaction
  portable across Linux, macOS, and Windows.

## [0.6.0] - 2026-12-03

### Added

- `lpcli snap completed-builds` (`--limit`, default 30) and
  `lpcli snap show --last-build` to inspect recent completed snap recipe builds,
  plus `--project` across `snap show`, `snap builds`, `snap completed-builds`,
  and `snap request-builds` with automatic project-scope resolution when a
  recipe lives at `/~owner/project/+snap/name`. The library adds `SnapRef`,
  `SnapBuild::date_built`, `SnapBuild::arch_tag`, `get_snap_completed_builds`,
  `get_snap_completed_builds_raw`, `get_snap_completed_builds_for_url_raw`, and
  `resolve_snap_url`.
- `lpcli bug search --assignee USERNAME` filters by assignee. The Launchpad
  username may be given with or without the leading `~` (or as a same-origin
  API person URL); the library's `BugSearchParams::assignee` now validates the
  assignee locally and maps unknown assignees to `LpError::LocalNotFound`.
- `lpcli bug search --status` is repeatable and accepts a comma-separated
  list (trimming whitespace around commas), so one search can match several
  statuses (for example every open one). Each value is checked
  case-insensitively against all 15 Launchpad search statuses (including
  Launchpad display spellings and `incomplete-with-response` /
  `incomplete-without-response`) before the request, so a typo is a usage
  error (exit code 2) instead of a Launchpad 400. The library adds
  `BugSearchParams::statuses`, sent as one repeated `status` parameter per
  value.
- `lpcli bug edit-comment` (and library helpers `edit_bug_comment`,
  `edit_bug_comment_raw`) to replace one of your own comment's text in place,
  keeping the previous text as a message revision.
- `--message-file PATH` for `lpcli bug add-comment` and
  `lpcli bug edit-comment`, mutually exclusive with `--message`; `-` reads
  standard input.
- A trailing `comment_index` column in `lpcli bug comments --format tsv` and
  `lpcli.comment_indexes` in its JSON output, giving each message's index (in
  collection order, deleted messages included) for `delete-comment` and
  `edit-comment`.
- `LaunchpadClient::ensure_same_api_origin` is now public and also rejects
  URLs with embedded userinfo credentials. `AuthStatus::hardware_error` (and
  optional `lpcli.authentication.error` in `lpcli status --format json`)
  surfaces hardware-grant load failures directly.

### Changed

- Updated the minimum supported Rust version (`rust-version`) from `1.97` to
  `1.97.1`.
- **Breaking library API changes**:
  - `snaps::get_snap`, `get_snap_raw`, `get_snap_pending_builds`,
    `get_snap_pending_builds_raw`, `request_snap_builds`, and
    `request_snap_builds_raw` now accept `&SnapRef` instead of separate `owner`
    and `name` strings so project-scoped recipes can be addressed explicitly or
    resolved automatically.
  - `SnapBuild` adds `date_built` and `arch_tag` fields; `BugSearchParams` adds
    `statuses`; `AuthStatus` adds `hardware_error`.
  - `BugTaskStatus` adds `Deferred` and `DoesNotExist` variants.
- Removed the unused `anyhow` dependency.

### Fixed

- `lpcli bug set-status` and `lpcli bug add-task` now accept all 13 writable
  Launchpad bug task statuses, adding `incomplete`, `deferred`, and
  `does-not-exist` to the ten that were previously selectable.
- `--status` on `lpcli bug set-status` and `lpcli bug add-task` is now matched
  case-insensitively and also accepts Launchpad's display spelling, so
  `in-progress`, `In-Progress`, and `In Progress` are equivalents.
- API 404 errors now inspect the Launchpad response body and explain when a
  path is a web-UI page (for example `~person/+git`) rather than a REST API
  resource, or when an existing API object has no such part. Genuinely
  absent objects still report `Not found: The requested resource does not
  exist on Launchpad.` No additional request is made.
- `lpcli --fields` now traverses Launchpad collection pages that carry
  `resource_type_link` (such as `snap completed-builds` and
  `snap show --last-build`) instead of stripping the page to `{}`.
- `lpcli status` and hardware-token account lookups now validate `me_link` and
  `self_link` against the configured API origin, preserve hardware-grant load
  errors instead of falling back to classic credentials, and redact secrets
  from `ServerStatus::error` and `AuthStatus::hardware_error`.

## [0.5.2] - 2026-11-25

### Added

- `lpcli package builds` (and library helpers `get_source_builds`,
  `get_source_builds_raw`, `source_has_active_binaries`, and `SourceBuild`) to
  list one row per architecture with the build ID, source version, series,
  build state, binaries-published flag, finish time, duration, and build log
  URL for a PPA (`--owner`/`--ppa` or `--ppa OWNER/NAME`) or the primary archive
  (`--series`). Filters include `--name`, `--version`, repeatable `--arch`,
  repeatable `--state`, `--exclude-state`, and `--pocket`; sources with no
  builds yet show `No builds yet`. `SourceSearchParams::statuses` adds repeated
  `status` filters, used to exclude deleted and obsolete publications.
- `lpcli package build show`, `lpcli package build logs`, and
  `lpcli package build retry` (alongside library helpers `get_ppa_build_records`,
  `get_ppa_build_records_raw`, `get_build`, `get_build_raw`, `get_ppa_build`,
  `get_ppa_build_raw`, `get_primary_build`, `get_primary_build_raw`,
  `retry_build`, `retry_build_raw`, `BuildRecordSearchParams`,
  `LaunchpadClient::download_public_to_file_with_progress`, and
  `download::download_named_public_files_with_progress`) to inspect build
  records, download build and upload logs without sending credentials, preview
  bulk retries with `--dry-run`, confirm bulk retries interactively (or skip with
  `--yes`), require an explicit `--state` on bulk retries, and preserve
  existing logs (`--save-logs`) before calling Launchpad's `retry` operation.

## [0.5.1] - 2026-11-20

### Added

- `client::DEFAULT_MAX_RETRY_AFTER` (5 minutes) and
  `LaunchpadClient::with_max_retry_after` to bound retry delays per attempt:
  when an HTTP `429` `Retry-After` exceeds the configured limit,
  `send_with_retry` stops retrying immediately and returns `LpError::RateLimit`
  with the server's `retry_after_secs`, and exponential backoff sleeps are
  clamped to `max_retry_after`. Passing `None` disables the cap.
- `lpcli bug mark-duplicate` and `lpcli bug unmark-duplicate` (and library
  helpers `mark_bug_as_duplicate`, `mark_bug_as_duplicate_raw`,
  `unmark_bug_as_duplicate`, `unmark_bug_as_duplicate_raw`) to mark a bug as a
  duplicate of another bug or remove the marker. `bug show` now displays
  `Duplicate of` and `Duplicates` when Launchpad reports them.
- A `Maintainer` column (from Launchpad's `package_maintainer_link`) to
  `lpcli package search` and `lpcli package ppa-sources` output (adding a
  trailing `maintainer` column to `--format tsv`), and
  `SourcePackagePublishingHistory::package_maintainer_link` in the library.
- `lpcli package changelog` (and library helpers `get_source_changelog_url`,
  `fetch_source_changelog`, `search_ppa_sources_raw`, `ChangelogEntry`,
  `parse_debian_changelog`, and `slice_debian_changelog`) to view a source
  package's Debian changelog for a distribution series or `--ppa OWNER/NAME`
  in `rich`, `plain`, or `json` format. Defaults to the latest 5 entries with
  `--limit <N>` (minimum 1) and mutually exclusive `--full`, while fetching
  changelog text unauthenticated across trusted Launchpad/Librarian hosts.
- `git list --target` to enumerate the Git repositories of a project,
  distribution source package, or `~person`/`~team`, including personal
  forks.
- Complete snapshot coverage across `schema`, structured errors, remaining `git`,
  `queue`, and domain TSV list outputs, representative `plain` and `rich`
  reports across all command domains, and `bug`/`queue`/`package` partial
  failures, verified by an automated snapshot accessibility and redaction audit.
- Accessibility guarantees and manual Orca/BRLTTY release checklist alongside a
  `0.4.x` migration guide in `README.md`.
- A global `--no-pager` option and automatic `$PAGER` support for `rich` and
  `plain` output when stdout is a non-dumb terminal, `$PAGER` is non-empty and
  not `cat` (and not running under `sudo`), and the rendered output exceeds the
  terminal height (`$LINES`, detected terminal rows, or `24` lines by default).
- A global `--progress auto|plain|rich|none` option and non-redrawing download
  progress reporting on stderr (`plain` mode emits a start line, occasional
  milestones, per-file results, and a summary; `--progress none` disables
  progress output).

### Changed

- Expanded `plain` sanitization (`clean_plain`, `download` progress messages,
  and `assert_plain_invariants`) to also strip bullet (`●`), info (`ℹ`), and
  dingbat/symbol ranges while normalizing `–` and `—` to `-`.
- Documented `--no-pager` and `--progress none` in `SKILL.md`.
- Ported every remaining command (all `bug` subcommands, `queue`, `webhook`,
  `snap`, `access-token`, `hardware-token issue --print`, and `skills`) through
  the output layer (`Output`), removing direct `println!` calls from command
  handlers and replacing `colored` overrides with `anstyle`.
- Applied a consistent four-color ANSI palette in `rich` mode for status,
  importance/priority, tag, and person/team values when color is enabled, and
  normalized Launchpad usernames and timestamps across views.
- Polished `rich` output with heading underlines scaled to display width
  (capped at terminal width), lightweight borderless tables
  (`UTF8_LIGHT_TABLE`/`ASCII_LIGHT_TABLE`) with leading result counts before
  tables and comment threads, `"none"` for missing values instead of `"—"`, and
  local-timezone timestamps with relative hints (such as `(2 days ago)`) in
  `rich` mode while keeping `plain` and `tsv` deterministic UTC.
- Unified `git comments` and `question messages` onto `Block::Comments`
  (width-aware cards in `rich` and labeled records with leading counts in
  `plain`).
- Routed `package download` and `queue download` announcement banners to stderr
  without paging (`Output::write_stderr_report`), and sanitized interactive
  `login` and `hardware-token` stderr notices via `Output::write_stderr_line`.
- Accessible `plain` output across all `bug` commands (`show`, `tasks`,
  `comments`, `subscriptions`, `attachments`, `watches`, and mutations), with
  leading result counts, labeled `Field: value` records, explicit `Series:`
  fields instead of indentation, `Attachment:` labels instead of emoji,
  `OK:`/`Warning:`/`Error:` word prefixes instead of symbols, and ASCII
  sanitization for external text in `plain` mode.
- Clearer assistive-technology wording in the security-key selection prompt
  (`Choose a ... (enter a number from 1 to N): `) and grant-secret prompt
  (`Enter grant secret (oauth_token_secret): `).

### Fixed

- `git default` now handles `null` API responses as exit-code-4 not-found
  errors when a target has no default Git repository configured (with a hint
  to try `ubuntu/+source/<pkg>` for source packages), maps invalid bare
  distribution/series targets to usage errors (exit 2) and missing targets to
  not-found errors (exit 4), rejects empty, repository-path, and `~person`
  targets locally, and updates help and docs to show project and
  `ubuntu/+source/<pkg>` targets instead of bare distribution names.
- `git list-person-repos` queried `~person/+git`, which is a web-UI page
  that does not exist on the API host, and failed for every name. It now
  uses the root `/+git` collection's `getRepositories` operation with a
  `~owner` target, so person and team listings work.

## [0.5.0] - 2026-11-17

This is a SemVer-incompatible release that implements Phases 0 and 1 of
[`plans/completed/improve_user_interface_2026-11-16.md`](plans/completed/improve_user_interface_2026-11-16.md).
The JSON output contract is documented in
[`docs/json-output.md`](docs/json-output.md).

### Added

- A global `--format` option with four output modes: `rich` (the default),
  `plain` (accessible labeled records with ASCII punctuation, no color, and
  no box drawing), `json`, and `tsv` (one record per line).
- The `LPCLI_FORMAT` environment variable and the `display.format` and
  `display.accessible` settings in `config.toml`. `display.accessible = true`,
  or `TERM=dumb`, makes `plain` the default.
- A global `--color auto|always|never` option. `auto` follows `CLICOLOR_FORCE`,
  `NO_COLOR`, and `TERM=dumb`, and decides separately for stdout and stderr.
- `--format json` for every read and mutation command, and for `status`,
  `schema`, `login`, `logout`, and the `hardware-token` commands. `skills` is
  the only command without JSON output. JSON follows the Launchpad web API's
  own representation: entries are passed through unchanged, and lists use
  Launchpad's collection shape, `total_size`, `start`, and `entries`.
  Commands that combine several requests print an lpcli-defined object whose
  members are unmodified Launchpad entries or collections, with values
  computed by lpcli under an `lpcli` member.
- `--format tsv` for list commands, `status`, and `hardware-token keys`.
- A versioned JSON output contract, documented in `docs/json-output.md`, and
  `lpcli schema`, which reports the contract version (currently 1).
- Structured JSON errors on stderr in JSON mode:
  `{"error": {"kind", "message", "hint", "http_status"}}`. Error output never
  contains credentials, grant secrets, PINs, or assertions.
- `--fields NAME,...`, which keeps only the named Launchpad attributes in each
  JSON entry. It requires JSON output.
- `--quiet`, which makes a mutation print only the `self_link` of each
  resulting entry. It is a usage error on commands that are not mutations.
- `--no-input`, which makes prompts fail instead of waiting for input. It is
  enabled automatically when stdin is not a terminal. Security-key touch
  notices are still written to stderr.
- `hardware-token register` prints the registered key's Launchpad entry in
  JSON, and `hardware-token issue` prints an lpcli-defined summary of the
  issued grant and the resulting login, without any secret.
- Library: `client::Raw`, which pairs a typed value with the exact JSON
  Launchpad returned, and `_raw` counterparts of the read and mutation
  functions in `bugs`, `people`, `packages`, `projects`, `cves`, `git`,
  `specifications`, `questions`, `translations`, `webhooks`, `snaps`,
  `queue`, `access_tokens`, and `hardware_tokens` (for example
  `bugs::get_bug_raw`, `bugs::set_bug_status_raw`, and
  `hardware_tokens::register_hardware_key_raw`). `LaunchpadClient` gains
  `get_raw`, `get_url_raw`, and `get_created_raw`, and `Collection` gains
  `fetch_all_raw` and `fetch_page_raw`.
- Library: `error::ErrorKind`, and `LpError::kind`, `LpError::exit_code`,
  `LpError::http_status`, and `LpError::hint`, which classify errors for exit
  codes and structured errors.
- Library: the `LpError::Usage`, `LpError::Partial`, and
  `LpError::LocalNotFound` variants. Raw mutations that Launchpad has already
  applied, but whose result cannot be confirmed, return `LpError::Partial`
  with recovery guidance. `LocalNotFound` reports a missing match without
  claiming that Launchpad returned HTTP 404.
- Library: `hardware_key::NonInteractiveConsole`, which fails instead of
  prompting but still reports security-key touches on stderr.

### Changed

- **Breaking (library):** date and time fields now use `jiff` instead of the
  unmaintained `chrono` crate. Launchpad timestamps are `jiff::Timestamp`,
  milestone target dates are `jiff::civil::Date`, and
  `IssueGrantRequest::date_expires` is a `jiff::Timestamp`. CLI date output
  and accepted `--expires` formats are unchanged. `lpcli::time` provides
  strict RFC 3339 timestamp parsing that preserves the previous accepted
  grammar.
- `status`, `bug search`, and `bug remote-bug-trackers` count results in
  words, such as `2 bugs found.`, instead of `2 bug(s) found.`.
- Colored output on stdout now also turns off when stdout is not a terminal,
  `NO_COLOR` is set, or `TERM=dumb`, for every command.
- **Breaking:** commands exit with a code that identifies the kind of failure,
  instead of always exiting with 1:

  | Code | Meaning |
  |---:|---|
  | 0 | Success |
  | 1 | General error |
  | 2 | Usage or validation error |
  | 3 | Not authenticated |
  | 4 | Not found |
  | 5 | Permission denied |
  | 6 | Network failure, timeout, or rate limiting |
  | 7 | Partial success |

  Scripts that check for exit code 1 specifically should check for a non-zero
  exit code instead, or handle the specific codes above. The mapping is listed
  in `docs/json-output.md`.
- **Breaking:** operations that only partly succeed exit with code 7 instead
  of 0. This includes downloads where some files fail, bug changes to several
  targets or series where only some succeed, mutations that Launchpad applied
  but whose result could not be read back, and `logout` or
  `hardware-token revoke` that could not remove every local copy. The output
  lists what succeeded and what failed before the error.
- **Breaking:** when stdin is not a terminal, prompting is disabled as if
  `--no-input` were given. Classic `login` and `hardware-token register` then
  fail with exit code 2 before contacting Launchpad, and security-key PIN
  prompts fail instead of reading from stdin. Run them from a terminal, and
  pass a grant secret to `login --hardware-token --grant-token` through
  `LPCLI_HARDWARE_GRANT_SECRET`.
- **Behavior change:** the classic `login` authorization URL and
  instructions are written to stderr instead of stdout, so stdout carries only
  the result.
- **Breaking (library):** `auth::login` writes its prompt to stderr and
  returns `LpError::Usage` when stdin reaches end-of-file; `auth::login` and
  `auth::logout` no longer print a success message, so callers report the
  result themselves.
- **Breaking (library):** some typed functions now return the new error
  variants: `bugs::delete_bug_comment` reports a partially applied deletion as
  `LpError::Partial`, and a zero `bugs::search_bug_trackers` limit is an
  `LpError::Usage`. Successful mutations with a missing, malformed, or
  untrusted `Location` now return `LpError::Partial`. Local misses, such as a
  named bug tracker lookup returning `null`, return `LpError::LocalNotFound`.
  Exhaustive `match` expressions on `LpError` must handle `Usage`, `Partial`,
  and `LocalNotFound`.

### Removed

- **Breaking:** the `--json` option of `bug remote-bug-trackers` has been
  removed. Use `--format json` instead. Passing `--json` now fails with an
  "unexpected argument" usage error.

  The JSON output has also changed from a bare array, sorted by tracker name,
  to Launchpad's collection shape, in the order Launchpad returns the entries:

  | | Before (0.4.x) | After (0.5.0) |
  |---|---|---|
  | Option of `bug remote-bug-trackers` | `--json` | `--format json` |
  | Output | `[{"name": "debbugs", ...}]` | `{"total_size": 1, "start": 0, "entries": [{"name": "debbugs", ...}]}` |
  | Reading names with `jq` | `jq '.[].name'` | `jq '.entries[].name'` |

  Entries now carry every field Launchpad returns, not only the seven fields
  the old output selected. When `--limit` stops a search early, `total_size`
  is omitted because the true number of matches is unknown. To keep sorting
  by name, use `jq '.entries | sort_by(.name)'`.

## [0.4.0] - 2026-11-16

### Added

- `bug link-remote --github "OWNER/REPO#N"`, which links a bug task to a
  GitHub issue or pull request. lpcli finds or registers the repository's bug
  tracker, reuses a matching bug watch, and checks the resulting watch URL
  before it links the task.
- `bug tracker create`, which registers a remote bug tracker.
- `--json` output for `bug remote-bug-trackers`. This option is removed in
  0.5.0; see "0.5.0".
- A "Linked Tasks" column in `bug watches`.
- `bug set-description`, which edits a bug's description from
  `--description` or `--description-file` (`-` reads standard input).
- PPA targeting for the upload-queue commands, using `--ppa OWNER/NAME` or
  `--archive ppa:OWNER/NAME`.
- `--public`, which reads public data only, without loading credentials or
  prompting for a security key, and `--authenticated`, which requires
  credentials.
- A configurable output width, set with `[display] width` in `config.toml`.
- A cache for hardware-bound access tokens shared between invocations, set
  with `[authentication] hardware_token_cache_seconds`, and
  `hardware-token clear-cache`.
- `lpcli skills` (alias `lpcli skill`), which prints the agent skill
  documentation embedded in the binary.

### Changed

- **Breaking:** the minimum supported Rust version is now 1.97.
- **Behavior change:** reads that may include private data use
  authentication by default. Some public distribution reads, such as Ubuntu
  package searches, remain anonymous by default.
- **Behavior change:** `bug link-remote` and `bug unlink-remote` no longer
  choose a task automatically when no `--target`, `--package`, `--series`, or
  `--task-url` is given and the bug has more than one task.
- Upload-queue status values are now accepted in any letter case.
- `Retry-After` headers are honored in both the delay-in-seconds and
  HTTP-date forms.
- Long table cells wrap instead of being truncated. Very narrow output uses a
  stacked `Field: value` layout.
- Cache coordination now locates the user's home directory through a safe
  system lookup.

### Security

- Created-resource `Location` headers are fetched only when they are on the
  configured Launchpad API origin, so credentials are never sent to another
  host.
- Bug task URLs and explicit bug tracker URLs used for remote linking must be
  on the configured API origin.
- Failures after a bug watch or bug tracker was created report what may
  already exist on Launchpad, and how to check it.

## [0.3.2] - 2026-11-09

### Added

- `hardware-token register --classic`, which registers a new security key
  using the existing classic OAuth session.

### Changed

- The prompts shown when registering an additional security key separate
  authentication and registration more clearly.

### Security

- Security-key prompt responses are limited in length.
- Registering a hardware key requires an interactive terminal; piped or
  redirected input is rejected before any prompt.

## [0.3.1] - 2026-10-30

### Changed

- Updated dependencies.

## [0.3.0] - 2026-10-28

### Added

- Hardware-bound API tokens backed by USB FIDO2 security keys, through the
  `hardware-token` commands (`keys`, `register`, `revoke-key`, `issue`,
  `show`, and `revoke`) and `login --hardware-token`.
- `logout --classic` and `logout --hardware-token`, which remove only the
  selected type of credentials.

## [0.2.0] - 2026-10-25

First tagged release.

[Unreleased]: https://github.com/canonical/lpcli/compare/v0.6.2...HEAD
[0.6.2]: https://github.com/canonical/lpcli/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/canonical/lpcli/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/canonical/lpcli/compare/v0.5.2...v0.6.0
[0.5.2]: https://github.com/canonical/lpcli/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/canonical/lpcli/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/canonical/lpcli/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/canonical/lpcli/compare/v0.3.2...v0.4.0
[0.3.2]: https://github.com/canonical/lpcli/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/canonical/lpcli/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/canonical/lpcli/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/canonical/lpcli/releases/tag/v0.2.0
