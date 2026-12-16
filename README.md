# lpcli

A command-line client for [Launchpad.net](https://launchpad.net), written in async Rust.

**lpcli is beta software.  Please use it with caution and report any bugs you discover.**

`lpcli` lets you interact with Launchpad from the terminal — query bugs, packages,
projects, people, Git repositories, specifications, questions, webhooks, snap recipes,
and more — without opening a browser. It also ships as a Rust library crate so other
applications can build on the same type-safe API wrappers.

## Features

- **Broad Launchpad API coverage** — bugs, packages, projects, people, CVEs, Git,
  specs (blueprints), questions, webhooks, translations, snap recipes, package
  upload queues, and access tokens.
- **OAuth 1.0a authentication** — securely log in once; credentials are stored in
  the operating system keyring (Secret Service, Keychain, or Credential Manager),
  with a plaintext file fallback when no keyring is available.
- **Hardware-bound API tokens** — optionally bind your API access to a USB FIDO2
  security key (e.g. a YubiKey), so exchanging a stored grant requires the key.
- **Output for people and programs** — coloured text and formatted tables via
  [`anstyle`](https://crates.io/crates/anstyle) and
  [`comfy-table`](https://crates.io/crates/comfy-table), an accessible `plain`
  mode for screen readers, and Launchpad-compatible JSON and TSV for scripts
  and agents (see [Output formats](#output-formats)).
- **Library crate** — all public API operations are exposed as an async Rust library
  that other crates can depend on.

## Requirements

- Ubuntu Linux (other Linux distributions may also work).
- For source builds: Rust 1.97.1 or newer and native build tools, including a C
  compiler, Make, CMake, and pkg-config. The provided development container uses
  Ubuntu 26.04 and Rust 1.97.
- HTTPS access to Launchpad; the HTTP client uses Rustls and system certificate
  verification.
- A Secret Service provider (e.g. GNOME Secret Service or KWallet) is
  recommended for secure credential storage. On Linux the credentials backend
  uses the D-Bus Secret Service API and vendors libdbus, so no system
  `libdbus-1-dev` package is required. Without a usable Secret Service, lpcli
  falls back to `~/.config/lpcli/credentials.toml`.

## Installation

### From crates.io

```bash
cargo install --locked lpcli
# Or, for an anonymous public-read-only CLI without OAuth/keyring/FIDO2 deps:
cargo install --locked --no-default-features lpcli
```

### From source

```bash
git clone https://github.com/canonical/lpcli
cd lpcli
cargo build --locked --release
# The binary is at target/release/lpcli
```

You can install it into your `$PATH`:

```bash
cargo install --locked --path .
```

## Authentication

Reads that may include private data use authentication by default. To read
only public data without loading credentials or touching a security key, use
`--public`, for example `lpcli --public bug show --bug-id 123456`. Public-only
results may omit private objects, fields, or collection entries. Some public
distribution reads work anonymously by default. Use `--authenticated` to require
credentials for these reads too, for example:

```bash
lpcli --authenticated package search --series noble --name curl
```

`--public` and `--authenticated` are mutually exclusive. `--public` is available
for data reads, while mutations and identity/security-management commands require
authentication. To perform write operations (file bugs, add comments, set statuses,
etc.) you must log in:

```bash
lpcli login
```

This starts the OAuth flow. Open the printed URL in your browser, authorise access
on Launchpad, then press Enter in the terminal. Your credentials are saved to the
operating system keyring for future use. If no keyring is available, lpcli falls back to
`~/.config/lpcli/credentials.toml`.

To verify authentication and check connectivity:

```bash
lpcli status
```

To remove both your stored classic OAuth credentials and hardware-bound grant:

```bash
lpcli logout
```

Use `lpcli logout --classic` or `lpcli logout --hardware-token` to remove only the
selected type. Logout removes local credentials and clears the persisted hardware
access-token cache when removing the grant. Revoke authorisations on Launchpad to
invalidate credentials server-side; local logout does not revoke tokens or remove
access tokens already held by running processes.

### Hardware-bound API tokens

A classic login stores a long-lived OAuth access token: anything that can read
your keyring or files can use it. A **hardware-bound** login stores a
long-lived OAuth *refresh grant* instead, bound to a USB FIDO2 security key.
Exchanging the grant for a short-lived access token requires the key, so a
stolen grant is useless on its own. This works the same way as
[launchpadlib's hardware-bound tokens](https://documentation.ubuntu.com/launchpad/user/how-to/launchpadlib/use-hardware-bound-api-tokens/).

Requirements: a USB (HID) FIDO2 security key (NFC authenticators and platform
passkeys are not supported) and read/write access to its `/dev/hidraw*` device,
which most distributions grant through their FIDO udev rules. Root is not
required. Hardware-bound tokens are currently supported on Linux only.

1. Log in classically (the *bootstrap* login), then register your key. Touch
   the key when prompted:

   ```bash
   lpcli login
   lpcli hardware-token register "My YubiKey"
   lpcli hardware-token keys            # list registered keys and their IDs
   ```

   You can also register a key on the Launchpad website.

2. Issue a grant bound to the key. lpcli logs in with it straight away (touch
   the key again) and stores it:

   ```bash
   lpcli hardware-token issue --key "My YubiKey" --permission change-anything
   ```

   Grants default to, and are limited to, 365 days (`--expires` sets an earlier
   date) and cannot be broader than the bootstrap login's permission. Use
   `--print` to output the grant as JSON for launchpadlib's
   `login_with_hardware_token` instead.

3. Remove the classic bootstrap token, which does not need your key: revoke the
   `lpcli` authorisation at `https://launchpad.net/people/+me/+oauth-tokens`, then
   run `lpcli logout --classic`. Grants use the separate `lpcli-hardware`
   consumer, so this does not affect them.

From then on, lpcli uses the stored grant by default for authenticated commands.
A successful key check mints a short-lived access token for API requests.

#### Access-token cache

By default, lpcli caches the access token for up to five minutes across
invocations, bounded by the token's Launchpad expiry. The grace period starts
with the key check and does not extend when the token is used. Set
`authentication.hardware_token_cache_seconds` in `~/.config/lpcli/config.toml`
(or the platform-equivalent configuration directory) to an integer from 0 to 86400
seconds (one day):

```toml
[authentication]
hardware_token_cache_seconds = 300
```

Set it to `0` to disable cross-invocation caching. Access tokens are cached in
the OS keyring only, with no plaintext-file fallback. On Linux, cross-process
locking and a non-secret generation marker are kept in `~/.cache/lpcli`
(resolved from the account's system passwd home directory rather than
environment overrides, falling back to `/run/user/<uid>` if home is
unavailable). If the keyring or both coordination directories are unavailable,
each invocation requires a key touch; under `sudo`, access tokens are kept in
memory only. No security-key PINs or FIDO assertions are stored in the cache.

A cached access token is an ordinary short-lived OAuth token: anyone who obtains it
can use it without the security key until Launchpad expires it, even after the local
cache grace period ends. The local grace period limits lpcli's reuse, not the token's
server-side validity.

Clear the cached access token at any time, without deleting the hardware-bound
grant:

```bash
lpcli hardware-token clear-cache
```

Clearing does not revoke issued tokens on Launchpad or remove tokens already held
by running processes. The local deadline relies on the system clock.

#### Registering an additional key

Authentication and registration use **different keys**. With a hardware-bound
login, start with the key bound to your stored grant connected:

```bash
lpcli hardware-token register "Backup key"
```

Authenticate with the original key first. At the **Registration** prompt,
connect the new key and press Enter. You may unplug the original key at that
point, or leave both connected and select the new key. Device selection is
labelled separately for authentication and registration. If the short-lived
access token needs renewal later, reconnect the original key when prompted.
A new key cannot authenticate with a grant bound to the original key; selecting
it during authentication causes "This key has no matching credential".

Alternatively, use an existing classic OAuth session even when a hardware-bound
grant is stored:

```bash
lpcli hardware-token register "Backup key" --classic
```

This loads the OAuth session from the system keyring or the legacy
`~/.config/lpcli/credentials.toml` file. Only the new key is needed. If no classic
session remains, run `lpcli login` first. There is no automatic downgrade to
classic authentication when hardware authentication fails. Registration does
not replace your stored grant or issue a grant for the new key. After using a
new classic bootstrap session, revoke its authorization and run
`lpcli logout --classic` as above.

Other useful commands:

```bash
lpcli hardware-token show            # show the stored grant's configuration (no credentials)
lpcli hardware-token revoke          # revoke the stored grant and delete it
lpcli hardware-token revoke-key 42   # revoke a registered key
lpcli logout --hardware-token        # delete the stored grant only

# Import a grant issued elsewhere (the secret is prompted for, or read from
# LPCLI_HARDWARE_GRANT_SECRET):
lpcli login --hardware-token --account my-username --grant-token "issued-oauth-token"
```

In the import example, `my-username` is your Launchpad account and
`issued-oauth-token` is the token from your issued grant.

The grant is stored in the system keyring, falling back to
`~/.config/lpcli/hardware-token.json` (owner-only) when no keyring is
available. Set `LP_HARDWARE_CREDENTIALS_FILE` to use a specific file; the format
is the same as launchpadlib's, so both tools can share it. Under `sudo`, grants
are kept in memory only unless `LP_HARDWARE_CREDENTIALS_FILE` is set.

If a security key PIN is set, lpcli asks for it when Launchpad requests user
verification. Keys with built-in verification (e.g. fingerprint) use that
instead.

## Display width

To configure the output width, create `~/.config/lpcli/config.toml` (or the
platform-equivalent configuration directory):

```toml
[display]
width = 150
```

The configured width must be an integer between 1 and 65535 columns and takes
precedence over terminal detection, including when output is redirected. If no
width is configured, lpcli uses the terminal width when stdout is a terminal,
or 100 columns when output is redirected or the width cannot be detected.

Widths include table borders and padding. Long cell text wraps instead of being
truncated; extremely narrow outputs use a stacked `Field: value` layout. A
configured width is not capped to the physical terminal width.

The `[display]` table also sets the default output format; see
[Output formats](#output-formats):

```toml
[display]
format = "plain"   # rich, plain, json, or tsv
accessible = true  # prefer plain output when no format is chosen
```

## Output formats

The global `--format` option selects one of four output modes:

| Mode | Output |
|---|---|
| `rich` | Color, Unicode tables, and headings. The default. |
| `plain` | For screen readers and braille displays: each record as `Field: value` lines with a blank line between records, the count first (for example `2 bugs found.`), ASCII punctuation, no color or box drawing, words such as `OK:`, `Warning:`, and `Error:` instead of symbols, and `none` for missing values. |
| `json` | Launchpad's own JSON representation, on stdout only. |
| `tsv` | A header row, then exactly one tab-separated line per record. Tabs, newlines, carriage returns, and backslashes inside values are written as `\t`, `\n`, `\r`, and `\\`. Other control characters and Unicode line separators are escaped as `\u{hex}` (for example, ESC becomes `\u{1b}`). |

The mode is chosen, from highest priority to lowest, by `--format`, the
`LPCLI_FORMAT` environment variable, `display.format` in `config.toml`, and
finally automatically: `plain` when `display.accessible = true` or `TERM=dumb`,
and `rich` otherwise. An invalid `LPCLI_FORMAT` value is an error.

`json` is available for every command except `skills`, which prints the
embedded `SKILL.md` as is. `tsv` is available for list commands, `status`, and
`hardware-token keys`. Passing `--format json` or `--format tsv` to a command
without that output is a usage error. When `json` or `tsv` comes from
`LPCLI_FORMAT` or `display.format` instead, such commands print a warning on
stderr and use their normal output.

```bash
lpcli --format json bug search --target ubuntu --package curl --limit 5
lpcli --format json --fields id,title,web_link bug show --bug-id 123456
lpcli bug remote-bug-trackers --search debian --format tsv
lpcli --format plain status
lpcli --format json schema
```

JSON output is a versioned public contract, described in
[`docs/json-output.md`](docs/json-output.md); `lpcli schema` reports its
version (currently 1). In `json` mode:

- Entries are exactly as Launchpad returns them, with the same field names,
  `null` values, `*_link` fields, and values.
- Lists use Launchpad's collection shape: `total_size`, `start`, and
  `entries`. `next_collection_link` is kept when `--limit` cut the results
  short, and `total_size_link` is passed through when Launchpad sends it
  instead of `total_size`.
- Locally filtered lists, such as `bug remote-bug-trackers --search` and
  `cve search --keyword`, include `total_size` only when every entry was
  checked, and never include `next_collection_link`.
- Commands that combine several requests, such as `bug show` (`bug`,
  `bug_tasks`, `attachments`), print an object whose members are unmodified
  Launchpad entries or collections. Values that lpcli works out itself go
  under an `lpcli` member. Commands with no Launchpad entry to print, such as
  `status`, `login`, and `webhook delete`, print only an `lpcli` member, for
  example
  `{"lpcli": {"authentication": {"credentials": "oauth", "account": "someone", "verified": true}, "server": {...}}}`.
  Output never contains credentials, grant secrets, PINs, or assertions.
- Mutations print the entry Launchpad returned, or read back afterwards.
- JSON is indented when stdout is a terminal and compact otherwise.

### Options for scripts and agents

| Option | Effect |
|---|---|
| `--format rich\|plain\|json\|tsv` | Select the output mode (overrides `LPCLI_FORMAT`, `display.format`, and automatic detection). |
| `--color auto\|always\|never` | Control ANSI color in `rich` stdout and stderr (`auto` honors `CLICOLOR_FORCE`, `NO_COLOR`, `TERM=dumb`, and terminal detection). |
| `--progress auto\|plain\|rich\|none` | Control download progress reporting on stderr (`plain` uses non-redrawing milestone lines; `none` suppresses progress). |
| `--no-pager` | Write human-facing output directly to stdout instead of piping long output through `$PAGER`. |
| `--fields NAME,...` | Keep only the named Launchpad attributes in each JSON entry. Collection keys such as `total_size` and the `lpcli` member are kept. Requires JSON output. |
| `--quiet` | For mutations only: print just the `self_link` of each resulting entry, one per line, or nothing when there is none. Secrets that cannot be shown again, from `access-token issue` and `hardware-token issue --print`, are still printed. |
| `--no-input` | Fail instead of prompting. Enabled automatically when stdin is not a terminal. Classic `login` and `hardware-token register` need a terminal; security-key touches cannot be skipped, so lpcli reports on stderr when it waits for one. |

```bash
lpcli --format json --quiet bug set-status --bug-id 123456 --target curl \
    --series noble --status triaged
```

In JSON mode, errors are written to stderr as
`{"error": {"kind": "not_found", "message": "...", "hint": null, "http_status": 404}}`.
Command-line usage errors are reported as text by the argument parser.

### Exit codes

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

Exit code 7 means part of the operation was applied: for example, some files
of a download were written, or a bug change succeeded for some series but not
others. The output lists what succeeded and what failed. Before 0.5.0, every
failure exited with 1 and partial failures exited with 0.

Color follows `--color auto|always|never`. With `auto`, the default,
`CLICOLOR_FORCE` set to anything other than `0` turns color on, a non-empty
`NO_COLOR` or `TERM=dumb` turns it off, and otherwise color is used only when
the stream is a terminal. stdout and stderr are decided separately. `plain`,
`json`, and `tsv` output on stdout is never colored.

Download progress on stderr follows `--progress auto|plain|rich|none`. With
`auto`, `plain` output or a non-terminal stderr reports progress as a start
line, occasional milestones, and a summary with no redrawing; `json` and `tsv`
suppress progress output; and `rich` on a terminal shows animated progress
bars. Passing `--progress none` turns progress reporting off.

Human-facing output (`rich` and `plain`) is piped through `$PAGER` when stdout
is a non-dumb terminal, `$PAGER` is set to a non-empty command other than
`cat` (when not running under `sudo`), and the rendered output exceeds the
terminal height (`$LINES`, detected terminal rows, or 24 lines by default).
Passing `--no-pager` disables paging and writes directly to stdout.

### Accessibility and screen-reader checklist

Set `display.accessible = true` in `~/.config/lpcli/config.toml` (or export
`LPCLI_FORMAT=plain` or pass `--format plain`) to make `plain` output the
default. Setting `TERM=dumb` also selects `plain` automatically and disables
download progress redrawing and color.

In `plain` mode, lpcli guarantees:

- Result counts appear before list items in words (for example `2 bugs found.`).
- Records use labeled `Field: value` lines separated by blank lines, with no
  box-drawing characters or color escapes.
- Relationships such as `Series:` and `Attachment:` are written as explicit
  fields instead of indentation or emoji.
- Status prefixes and missing values use plain words (`OK:`, `Warning:`,
  `Error:`, `none`).
- Stderr download progress emits a start line, periodic milestone lines,
  per-file outcomes, and a summary without carriage-return redraws, and choice
  prompts list items numerically (`Choose a security key (enter a number from 1 to N): `).
- External text and error messages strip ANSI escape sequences, box drawing,
  bullets (`●`), info icons (`ℹ`), dingbats, emoji, and convert em/en dashes to
  `-`.

Manual release verification checklist with Orca and BRLTTY on Ubuntu 26.04
(under `display.accessible = true`, `NO_COLOR=1`, and `TERM=dumb`):

- Run `lpcli status`, `lpcli bug show --bug-id 123456`,
  `lpcli bug tasks --bug-id 123456`, and `lpcli bug comments --bug-id 123456`
  and verify screen-reader / braille announce leading counts and `Field: value`
  lines cleanly without symbol noise or truncated cells.
- Run `lpcli package download --name curl --series noble` and verify progress
  updates read as discrete lines without cursor redraw interruptions.
- Exercise multi-key selection (`Choose a security key ...`) and runtime error
  messages (`Error: ...`) and confirm no timeouts or unclear punctuation.

### Migrating from 0.4.x

The 0.5.0 series introduces deliberate breaking changes alongside the unified
output modes and versioned JSON contract:

#### Replacing `--json`

`--json` was removed in 0.5.0 and is now rejected as an unexpected argument.
Use `--format json` instead. The JSON is now Launchpad's collection shape, in
the order Launchpad returns the trackers, instead of a bare array sorted by
name:

| | Before (0.4.x) | After (0.5.0) |
|---|---|---|
| Option of `bug remote-bug-trackers` | `--json` | `--format json` |
| Output | `[{"name": "debbugs", ...}]` | `{"total_size": 1, "start": 0, "entries": [{"name": "debbugs", ...}]}` |
| Reading names with `jq` | `jq '.[].name'` | `jq '.entries[].name'` |

Each entry now carries every field Launchpad returns, such as
`resource_type_link` and `http_etag`, not only the seven fields the old output
selected. To keep sorting by name, use `jq '.entries | sort_by(.name)'`.

#### Exit codes and partial failures

Before 0.5.0, every failure exited with `1` and partial failures exited with
`0`. Commands now return exit codes `0`..`7` as listed under
[Exit codes](#exit-codes); exit code `7` indicates partial success after writing
succeeded and failed items to stdout/stderr. Scripts checking `$? -eq 1` should
check for non-zero exit codes or handle specific codes.

#### Non-interactive stdin and prompts

When stdin is not a terminal, lpcli behaves as if `--no-input` were passed.
Interactive flows such as `lpcli login` and
`lpcli hardware-token register "My YubiKey"` fail with exit code `2` before
contacting Launchpad unless run in a terminal. Classic `login` now writes its
authorisation URL and prompt to stderr rather than stdout, and non-interactive
hardware grant import
(`lpcli login --hardware-token --account my-username --grant-token "issued-oauth-token"`)
reads the secret from `LPCLI_HARDWARE_GRANT_SECRET`.

#### Library crate (`lpcli` 0.5.0)

- Timestamp fields switched from `chrono` to `jiff::Timestamp` and
  `jiff::civil::Date`.
- `_raw` wrappers across all domain modules return `client::Raw<T>` (both the
  typed `value` and unmodified Launchpad `raw` JSON).
- `LpError` adds `Usage`, `Partial`, and `LocalNotFound`; `auth::login` and
  `auth::logout` no longer print success lines directly.

## Usage

Run `lpcli --help` for the command list and `lpcli bug --help` for a command's
subcommands. For options on an individual operation:

```bash
lpcli bug show --help
```

The examples below use illustrative accounts, resource IDs, versions, and URLs.
Replace them with your own values and ensure referenced files exist. Reads that
require authentication assume you have logged in; use `--public` for public-only
reads. Mutation examples change Launchpad data and require appropriate permissions.

---

### Bugs

For bulk task mutations, `--all-series` includes **series-less tasks** (such as
upstream or distribution-level tasks) as well as release-specific tasks for the
matching targets. Inspect `lpcli bug tasks --bug-id 123456` before applying bulk
changes.

```bash
# Show a single bug
lpcli bug show --bug-id 123456

# List all tasks (project/package assignments) for a bug
lpcli bug tasks --bug-id 123456

# Search bugs on a project
lpcli bug search --target launchpad --status "New" --limit 10

# Search bugs for a specific source package in Ubuntu
lpcli bug search --target ubuntu --package firefox --status "Confirmed"

# Search bugs by keyword
lpcli bug search --target ubuntu --keyword "kernel panic" --limit 20

# Search bugs by tag
lpcli bug search --target ubuntu --tag "regression-update" --limit 10

# Search bugs by importance
lpcli bug search --target ubuntu --importance "Critical" --limit 10

# Search bugs assigned to a person (with or without the leading "~")
lpcli bug search --target ubuntu --package systemd --assignee enr0n --limit 20

# Search across several statuses: repeat --status, or pass a comma-separated list
lpcli bug search --target ubuntu --package input-remapper \
    --status confirmed --status in-progress --limit 20

# Add a comment to a bug
lpcli bug add-comment --bug-id 123456 --message "Reproduced on noble."

# Add a comment from a file, avoiding shell quoting ('-' reads standard input)
lpcli bug add-comment --bug-id 123456 --message-file ./reply.txt
cat reply.txt | lpcli bug add-comment --bug-id 123456 --message-file -

# List all comments on a bug
lpcli bug comments --bug-id 123456

# Get comment indices for scripts: one index per entry, in collection order
# (the JSON's lpcli.comment_indexes member carries the indices)
lpcli --format json bug comments --bug-id 123456

# Edit one of your own comments in place; the old text is kept as a revision
lpcli bug edit-comment --bug-id 123456 --comment-index 3 \
    --message-file ./reply.txt

# File a new bug
lpcli bug create --target ubuntu --package curl --title "curl crashes on redirect" \
    --description "Steps to reproduce: ..."

# Change the description of a bug (requires 'launchpad.Edit' permission on the bug)
lpcli bug set-description --bug-id 123456 \
    --description "Updated description with reproduction steps."

# Change the description of a bug from a file ('-' reads standard input)
lpcli bug set-description --bug-id 123456 --description-file ./description.txt

# Change the description of a bug from a pipe
cat description.txt | lpcli bug set-description --bug-id 123456 --description-file -

# Mark a bug as a duplicate of another (requires 'launchpad.Edit' on the bug)
lpcli bug mark-duplicate --bug-id 123456 --duplicate-of 654321

# Remove a duplicate marker
lpcli bug unmark-duplicate --bug-id 123456

# Change the status of a bug task (--target is the name shown by 'lpcli bug tasks';
# status values are case-insensitive and accept kebab-case or Launchpad display
# spellings: new, incomplete, confirmed, triaged, in-progress, deferred,
# fix-committed, fix-released, invalid, wont-fix, opinion, expired, does-not-exist)
lpcli bug set-status --bug-id 123456 --target curl \
    --series noble --status in-progress

# Change status across multiple series at once
lpcli bug set-status --bug-id 123456 --target curl \
    --many-series "noble, jammy" --status fix-released

# Change status on all matching tasks, including series-less tasks
lpcli bug set-status --bug-id 123456 --target curl \
    --all-series --status fix-released

# Change status across multiple targets, including their series-less tasks
lpcli bug set-status --bug-id 123456 --many-targets "rust-alacritty, rust-eza" \
    --all-series --status fix-released

# Change status on every current task (all targets, including series-less tasks)
lpcli bug set-status --bug-id 123456 --all-targets --all-series --status fix-released

# Change status only on series-less (distribution-level or upstream) tasks
lpcli bug set-status --bug-id 123456 --target curl \
    --no-series --status fix-released

# Change the importance of a bug task
lpcli bug set-importance --bug-id 123456 --target curl \
    --series noble --importance high

# Change importance on every current task, including series-less tasks
lpcli bug set-importance --bug-id 123456 --all-targets --all-series --importance critical

# Assign a bug task to a user
lpcli bug set-assignee --bug-id 123456 --target curl \
    --series noble --name my-username

# Assign every current task, including series-less tasks
lpcli bug set-assignee --bug-id 123456 --all-targets --all-series --name my-username

# Subscribe / unsubscribe a person
lpcli bug subscribe   --bug-id 123456 --name my-username
lpcli bug unsubscribe --bug-id 123456 --name my-username

# List subscribers
lpcli bug subscriptions --bug-id 123456

# Add a bug task (targeting a new project or series)
lpcli bug add-task --bug-id 123456 --target ubuntu --package curl \
    --series noble --status new --importance undecided

# Add a bug task and link it to a remote bug (e.g. forward to Debian)
lpcli bug add-task --bug-id 2120577 --target debian --package arctica-greeter \
    --bug-tracker debbugs --remote-bug 1150409

# List the Launchpad tracker names accepted by --bug-tracker
lpcli bug remote-bug-trackers
# Search tracker metadata and cap results; -s and -l are short forms.
lpcli bug remote-bug-trackers --search debian --limit 10
# The same search as Launchpad collection JSON, for scripts
lpcli bug remote-bug-trackers --search debian --limit 10 --format json

# Link an existing bug task to a remote bug tracker
lpcli bug link-remote --bug-id 2120577 --target debian --bug-tracker debbugs --remote-bug 1150409

# List bug watches (remote bug links) for a bug
lpcli bug watches --bug-id 2120577

# Unlink a bug task from its remote bug watch
lpcli bug unlink-remote --bug-id 2120577 --target debian

# Delete a bug task
lpcli bug delete-task --bug-id 123456 --target ubuntu --package curl --series noble

# Add a tag to a bug
lpcli bug tag --bug-id 123456 --add-tag regression

# Add multiple tags
lpcli bug tag --bug-id 123456 --add-many-tags "regression, oem, sru"

# Remove a tag from a bug
lpcli bug tag --bug-id 123456 --remove-tag regression

# Remove multiple tags
lpcli bug tag --bug-id 123456 --remove-many-tags "regression, oem"

# Remove all tags from a bug
lpcli bug tag --bug-id 123456 --remove-all-tags

# Replace all tags (clear + add in one invocation)
lpcli bug tag --bug-id 123456 --remove-all-tags --add-many-tags "new-tag-1, new-tag-2"
```

---

### People

```bash
# Show a Launchpad person or team
lpcli person show --name my-username

# Search by name
lpcli person search --query "John Doe"

# List members of a team
lpcli person members --team ubuntu-security

# List bug tasks for bugs filed by a person
lpcli person bugs --name my-username

# List PPAs owned by a person
lpcli person ppas --name my-username

# List teams owned by a person
lpcli person owned-teams --name my-username
```

---

### Packages

```bash
# Show information about an Ubuntu distro series
lpcli package series --series noble

# List all Ubuntu distro series
lpcli package list-series

# Search published source packages in a series
lpcli package search --series noble --name curl
lpcli package search --series noble --pocket Security

# Show information about a distribution
lpcli package distro

# Show info about a PPA
lpcli package ppa --owner my-username --ppa my-ppa

# List source packages in a PPA
lpcli package ppa-sources --owner my-username --ppa my-ppa --name curl

# Show build results and log URLs for source packages in a PPA
lpcli package builds --owner my-username --ppa my-ppa --name mutter
lpcli package builds --ppa my-username/my-ppa --name mutter --version 50.1-0ubuntu2.8 --arch amd64
lpcli package builds --ppa my-username/my-ppa --name mutter --state failed --exclude-state dependency-wait

# Show build results in the primary archive
lpcli package builds --series resolute --name mutter --version 50.1-0ubuntu2.5

# Show full details of an individual build record
lpcli package build show --build-id 33824576
lpcli package build show --build-id 33961943 --ppa my-username/my-ppa

# Download build logs for a single build or filtered builds
lpcli package build logs --build-id 33961943 --ppa my-username/my-ppa -O ./logs
lpcli package build logs --ppa my-username/my-ppa --series noble --arch amd64 --state failed -O ./logs

# Preview or retry failed builds (bulk retries require --state and prompt unless --yes or --dry-run is set)
lpcli package build retry --build-id 33961943 --ppa my-username/my-ppa
lpcli package build retry --ppa my-username/my-ppa --series noble --arch amd64 --state failed --dry-run
lpcli package build retry --ppa my-username/my-ppa --series noble --arch amd64 --state failed --save-logs ./logs --yes

# Download source files for a published source package
lpcli package download --name curl --series noble
lpcli package download --name curl --series noble --version 8.5.0-2ubuntu10
lpcli package download --name curl --series noble --output ~/Downloads

# Show the last 5 Debian changelog entries for a source package
lpcli package changelog --name unbound --series noble
lpcli package changelog --name unbound --series noble --limit 10
lpcli package changelog --name unbound --series noble --full
lpcli package changelog --name firefox --ppa mozillateam/ppa --series noble
```

---

### Projects

```bash
# Show a project
lpcli project show --name launchpad

# Search projects
lpcli project search --query "ubuntu desktop"

# List milestones for a project
lpcli project milestones --project launchpad
lpcli project milestones --project launchpad --active   # active only

# Show a specific milestone
lpcli project show-milestone --project launchpad --name 1.0

# List all series for a project
lpcli project list-series --project launchpad

# Show a project series
lpcli project series-show --project launchpad --series trunk

# List releases in a project series
lpcli project series-releases --project launchpad --series trunk
```

---

### CVEs

```bash
# Show a CVE
lpcli cve show --sequence 2024-1234

# Search CVEs in Ubuntu (--distro defaults to ubuntu)
lpcli cve search --distro ubuntu --limit 10

# Search CVEs in Ubuntu by keyword
lpcli cve search --keyword "buffer overflow" --limit 20

# List CVEs linked to a bug
lpcli cve bug-cves --bug-id 123456
```

---

### Git Repositories

```bash
# Show a Git repository
lpcli git show --path "~my-username/launchpad/+git/myrepo"

# Show the default repository for a project
lpcli git default --target launchpad

# Show the default repository for a distribution source package
lpcli git default --target "ubuntu/+source/unbound"

# List repositories owned by a person or team
lpcli git list-person-repos --name my-username

# List repositories for a project (includes personal forks)
lpcli git list --target launchpad

# List repositories for a distribution source package
lpcli git list --target "ubuntu/+source/apt"

# List branches and tags in a repository
lpcli git refs --path "~my-username/launchpad/+git/myrepo"

# List merge proposals for a repository
lpcli git proposals --path "~my-username/launchpad/+git/myrepo"
lpcli git proposals --path "~my-username/launchpad/+git/myrepo" --status "Needs review"

# List code review comments on a merge proposal
lpcli git comments --path "~my-username/launchpad/+git/myrepo" --id 12345

# Select a preview diff when listing inline review comments
lpcli git comments --path "~my-username/launchpad/+git/myrepo" --id 12345 --diff 67890

# List code review diffs on a merge proposal
lpcli git diffs --path "~my-username/launchpad/+git/myrepo" --id 12345
```

---

### Specifications (Blueprints)

```bash
# Show a specification
lpcli spec show --target launchpad --name feature-x

# List currently valid specifications for a project
lpcli spec list --target launchpad

# List all specifications (including non-current)
lpcli spec list --target launchpad --all
```

---

### Questions (Answers / Support)

```bash
# Show a question by ID
lpcli question show --question-id 42

# Search questions on a project
lpcli question search --target ubuntu --query "nvidia driver"
lpcli question search --target ubuntu --status "Open"

# Show messages on a question
lpcli question messages --target ubuntu --question-id 42
```

---

### Webhooks

For operations on an existing webhook, use its API `self_link` as `--webhook-url`.
The URL below illustrates that format; substitute your own webhook's link.

```bash
# List webhooks for a project or Git repository
lpcli webhook list --target launchpad
lpcli webhook list --target "~my-username/launchpad/+git/myrepo"

# Create a webhook
lpcli webhook create --target launchpad \
    --delivery-url https://example.com/hook \
    --event-types "git:push:0.1,merge-proposal:0.1"

# Create an inactive webhook with a shared secret
lpcli webhook create --target launchpad \
    --delivery-url https://example.com/hook \
    --event-types "git:push:0.1" \
    --inactive \
    --secret "mysecret"

# Send a test ping to a webhook
lpcli webhook ping --webhook-url "https://api.launchpad.net/devel/launchpad/+webhook/1"

# List recent deliveries for a webhook
lpcli webhook deliveries --webhook-url "https://api.launchpad.net/devel/launchpad/+webhook/1"

# Delete a webhook
lpcli webhook delete --webhook-url "https://api.launchpad.net/devel/launchpad/+webhook/1"
```

---

### Translations

```bash
# List translation import queue entries for a distro series
lpcli translation queue --series noble

# List translation templates for a distro series
lpcli translation templates --series noble
```

---

### Snap Recipes

```bash
# Show a snap recipe
lpcli snap show --owner my-username --name my-snap

# Find snap recipes owned by a person
lpcli snap find --owner my-username

# List pending builds for a snap recipe
lpcli snap builds --owner my-username --name my-snap

# Show when a recipe last built and whether it succeeded (most recent first)
lpcli snap completed-builds --owner my-username --name my-snap --limit 5

# Show a recipe together with its last completed build
lpcli snap show --owner my-username --name my-snap --last-build

# Address a recipe that belongs to a project (~owner/project/+snap/name).
# Only needed to disambiguate: otherwise the project is resolved automatically.
lpcli snap completed-builds --owner my-team --name my-snap --project my-project

# Request new builds for a snap recipe
lpcli snap request-builds --owner my-username --name my-snap
```

---

### Package Upload Queues

When `--series` is omitted, queue commands use the distribution's current
development series. Specify it explicitly to work on a stable release.
`queue search` also requires `--status` (`new`, `unapproved`, `accepted`, `done`,
or `rejected`) and accepts one status per call, so search each status separately.
Use `--version` to disambiguate matching uploads; accepting multiple matching versions
without it fails rather than choosing one. The mutation examples below select a
specific series and version.

```bash
# Search packages in the upload queue for a distro series
lpcli queue search --status "New"
lpcli queue search --status "New" --name curl
lpcli queue search --status "Unapproved" --series noble --pocket Security

# Search with exact match on name/version
lpcli queue search --status "New" --name curl --version 8.5.0-2ubuntu10 --exact-match

# Download files from a package in the upload queue
lpcli queue download --name curl --status "New" --arch source
lpcli queue download --name curl --status "New" --arch amd64 --output ~/Downloads

# Display binary package details for a queue item
lpcli queue info --name curl --status "New" --arch amd64
lpcli queue info --name curl --version 8.5.0-2ubuntu10 --status "New" --arch source

# Accept a package from the queue (requires queue-admin permissions)
lpcli queue accept --name curl --version 8.5.0-2ubuntu10 --status "New" \
    --arch source --series noble

# Reject a package from the queue (requires queue-admin permissions)
lpcli queue reject --name curl --version 8.5.0-2ubuntu10 --status "New" \
    --arch source --series noble --comment "Needs a bug fix."
```

PPAs are archives too. Use `--ppa OWNER/NAME` or `--archive ppa:OWNER/NAME`
with any queue command to target one; the two flags are mutually exclusive and
PPAs are Ubuntu-only. Without either flag, queue commands query the
distribution's primary archive. The queried archive is shown in the search
header: the distribution name (`ubuntu`) for the primary archive, or
`~owner/name` for a PPA, e.g. `for tenacious (~my-username/my-ppa)`.
Launchpad normally auto-accepts PPA uploads, so search with `--status done` or
`--status accepted` (a newly built binary can be accepted while it waits for
publication). Accepting or rejecting a PPA upload requires queue-admin
permissions and a genuinely queued upload. PPA reads are authenticated by
default; `--public` explicitly opts into an anonymous read of a public PPA and
may omit private data.

```bash
# Search a PPA queue (resolves to ~my-username/+archive/ubuntu/my-ppa)
lpcli queue search --status done --series tenacious --name mutter \
    --ppa my-username/my-ppa
lpcli queue search --status done --series tenacious --name mutter \
    --archive ppa:my-username/my-ppa

# Download files from, or inspect, a PPA upload
lpcli queue download --name mutter --status done --arch source \
    --ppa my-username/my-ppa --series tenacious --output ~/Downloads
lpcli queue info --name mutter --status done --arch source \
    --ppa my-username/my-ppa --series tenacious

# Accept or reject a queued PPA upload (requires queue-admin permissions)
lpcli queue accept --name mutter --version 51.0-1ubuntu4 --status unapproved \
    --arch source --ppa my-username/my-ppa --series tenacious
lpcli queue reject --name mutter --version 51.0-1ubuntu4 --status unapproved \
    --arch source --ppa my-username/my-ppa --series tenacious \
    --comment "Needs a bug fix."
```

---

### Personal Access Tokens

For revocation, use the token's API `self_link` as `--token-url`; substitute your
own token's link for the illustrative URL below.

```bash
# Issue a personal access token for a project
lpcli access-token issue --project launchpad --description "CI token" \
    --scopes "repository:push,repository:build_status"

# Issue a personal access token for a Git repository
lpcli access-token issue-git --repo "~my-username/launchpad/+git/myrepo" \
    --description "Deploy key" --scopes "repository:push"

# List access tokens for a project
lpcli access-token list --project launchpad

# List access tokens for a Git repository
lpcli access-token list-git --repo "~my-username/launchpad/+git/myrepo"

# Revoke an access token
lpcli access-token revoke --token-url "https://api.launchpad.net/devel/launchpad/+access-token/1"
```

---

### Agent Skills

lpcli embeds its agent skill documentation (`SKILL.md`) in the binary at build
time, so the full agent-facing usage guide is available from the binary alone:
no network access, authentication, or Launchpad API client is required.

```bash
# Print the skill documentation (canonical command)
lpcli skills

# `skill` is a visible alias with identical output
lpcli skill
```

The output is byte-for-byte identical to the `SKILL.md` in the repository;
the command takes no flags or subcommands. To save the documentation into a
skill directory for your agent tooling (adjust the destination to whatever
skill directory your tool reads), redirect the output in your shell:

```
mkdir -p ~/.local/share/agent-skills/lpcli
lpcli skills > ~/.local/share/agent-skills/lpcli/SKILL.md
```

---

## Using lpcli as a Rust Library

Add it to your `Cargo.toml`:

```toml
[dependencies]
lpcli = "0.6"
tokio = { version = "1", features = ["full"] }
```

### Unauthenticated usage

Library and CLI users who only read public Launchpad data can opt out of the
default `authentication` feature (`default-features = false` or
`cargo build --locked --release --no-default-features`) to omit the OAuth,
keyring, and hardware-token dependencies and compile out mutation APIs while
still retaining public read wrappers and an anonymous-only `lpcli` binary.
`LaunchpadClient::anonymous()` (or `LaunchpadClient::default()`) works in either
feature configuration. The default `authentication` feature enables OAuth,
hardware-bound tokens, personal access tokens, and mutation commands/APIs.

```toml
[dependencies]
lpcli = { version = "0.6", default-features = false }
```

```rust
use lpcli::{client::LaunchpadClient, bugs};

#[tokio::main]
async fn main() -> lpcli::error::Result<()> {
    let lp = LaunchpadClient::anonymous();
    let bug = bugs::get_bug(&lp, 123456).await?;
    println!("Bug #{}: {}", bug.id, bug.title);
    Ok(())
}
```

### Authenticated usage

```rust
use lpcli::{auth, client::LaunchpadClient, packages};

#[tokio::main]
async fn main() -> lpcli::error::Result<()> {
    // Load credentials stored by `lpcli login`
    let creds = auth::load_credentials()?;
    let lp = LaunchpadClient::new(Some(creds));

    // Search for source packages in Ubuntu Noble
    let params = packages::SourceSearchParams {
        source_name: Some("curl"),
        ..Default::default()
    };
    let results = packages::search_published_sources(&lp, "ubuntu", "noble", &params).await?;
    for pkg in &results {
        println!("{} {}", pkg.source_package_name.as_deref().unwrap_or("?"),
                          pkg.source_package_version.as_deref().unwrap_or("?"));
    }
    Ok(())
}
```

### Download progress

Use `download::MilestoneProgress` to report at fixed byte intervals, such as
every 4 MiB. Pass `progress.callback()` to `download_to_file_with_progress` or
`download_public_to_file_with_progress`, then call `progress.finish(bytes)`
with the returned byte count to report any remaining progress after success.
The reporter receives the bytes written and the content length when available.

### Exact Launchpad JSON

The typed structs keep only the fields lpcli models. To get the JSON exactly as
Launchpad returned it, use the `_raw` counterpart of a function, such as
`bugs::get_bug_raw`, `bugs::search_bugs_raw`, or `bugs::set_bug_status_raw`.
These return `client::Raw<T>`, which holds the typed `value` and the unmodified
`raw` JSON. Lists use Launchpad's collection shape.

```rust
use lpcli::{bugs, client::LaunchpadClient};

#[tokio::main]
async fn main() -> lpcli::error::Result<()> {
    let lp = LaunchpadClient::anonymous();
    let bug = bugs::get_bug_raw(&lp, 123456).await?;
    println!("Bug #{}: {}", bug.value.id, bug.value.title);
    println!("{}", bug.raw["web_link"]);
    Ok(())
}
```

### Error handling

Fallible API operations use `lpcli::error::Result<T>`, which is an alias for
`std::result::Result<T, lpcli::error::LpError>`. `LpError::kind()` classifies
an error as an `error::ErrorKind`, and `LpError::exit_code()` gives the CLI
exit code for it. Meaningful variants include:

| Variant | When raised |
|---------|-------------|
| `LpError::NotAuthenticated` | No usable authentication credentials are available; run `lpcli login` |
| `LpError::NotFound` | Launchpad returned HTTP 404 for the requested resource |
| `LpError::LocalNotFound` | A successful response contained no matching result |
| `LpError::Api` | Launchpad returned a non-success HTTP status |
| `LpError::RateLimit` | Launchpad throttled the request (HTTP 429) |
| `LpError::Timeout` | The request timed out |
| `LpError::HardwareKey` | A security-key operation failed (no key, permissions, wrong PIN) |
| `LpError::HardwareTokenGrantRejected` | Launchpad rejected a hardware-bound grant |
| `LpError::Usage` | A caller-supplied value is invalid |
| `LpError::Partial` | Part of an operation was applied, or a mutation was applied but its result could not be confirmed |

### Hardware-bound usage

```rust
use std::sync::Arc;

use lpcli::{client::LaunchpadClient, hardware_key::UsbAuthenticator, hardware_tokens};

#[tokio::main]
async fn main() -> lpcli::error::Result<()> {
    // Load the grant stored by `lpcli hardware-token issue`.
    let store = hardware_tokens::GrantStore::from_env();
    let session = hardware_tokens::load_session(&store, Arc::new(UsbAuthenticator::default()))?
        .ok_or(lpcli::error::LpError::NotAuthenticated)?;
    // If no reusable cached access token is available, the first request mints one.
    // Touch the key when prompted.
    let lp = LaunchpadClient::with_hardware_token(Arc::new(session));
    let bug = lpcli::bugs::get_bug(&lp, 1).await?;
    println!("Bug #{}: {}", bug.id, bug.title);
    Ok(())
}
```

---

## Project Structure

```
build.rs            — Reserves a 4 MiB stack for Windows builds of the lpcli binary
src/
  lib.rs            — Public library crate root; exposes the API modules
  auth.rs           — OAuth 1.0a login flow and credential persistence
  hardware_tokens.rs — Hardware-bound OAuth grants, token minting and renewal
  hardware_key.rs   — USB FIDO2 security-key interface
  hardware_key/     — CTAP2, PIN/UV protocols, CBOR, and Linux hidraw transport
  client.rs         — Low-level HTTP client for the Launchpad REST API
  bugs.rs           — Bug tracking
  packages.rs       — Source packages, distro series, PPAs
  projects.rs       — Projects and milestones
  people.rs         — People and teams
  cves.rs           — CVE lookup
  git.rs            — Git repositories and merge proposals
  specifications.rs — Blueprints / specs
  questions.rs      — Answers / support questions
  webhooks.rs       — Webhook management
  translations.rs   — Translation queues and templates
  snaps.rs          — Snap recipes and builds
  queue.rs          — Package upload queue management
  download.rs       — File download utilities
  access_tokens.rs  — Personal access tokens
  status.rs         — Server status and connectivity checks
  test_support.rs   — Shared httpmock helpers for library unit tests
  time.rs           — RFC 3339 timestamp helpers
  error.rs          — LpError type

  bin/
    lpcli.rs        — CLI binary (clap argument parsing, authentication policy, dispatch)
    lpcli/
      commands/     — Command handlers and their reports, by domain
      config.rs     — Configuration loading and validation
      display.rs    — Terminal table formatting
      output.rs     — Output modes, renderers, field selection, and structured errors
      tests.rs      — CLI argument, documentation-example, and handler-helper tests
      tests/        — Command snapshot tests and shared CLI mock helpers (mock_support.rs)

docs/
  json-output.md    — The versioned JSON output contract

tests/              — Mocked HTTP integration tests, recorded Launchpad fixtures (fixtures/),
                      shared helpers (support/), and harness self-tests (support_selftest.rs)
```

---

## Contributing

Contributors must have signed the
[Canonical Contributor License Agreement (CLA)](https://canonical.com/legal/contributors)
before their pull requests can be accepted. Pull requests are checked
automatically in CI.

1. Fork the repository and create your branch from `main`.
2. Write idiomatic Rust following [the project rules](AGENTS.md) and
   [Rust conventions](rust-instructions.md).
3. Add or update inline library tests, CLI tests in `src/bin/lpcli/tests.rs`, or
   integration tests in `tests/` for changed behaviour. Use `httpmock` for
   mocked HTTP responses and isolated filesystem/subprocess fixtures for routine
   validation.
4. Integration tests for real-shape public reads replay anonymous Launchpad JSON
   responses recorded under `tests/fixtures/<suite>/<name>.json`. Refresh them
   with `LPCLI_RECORD_FIXTURES=1 cargo test --test <name>` (see
   `tests/support/mod.rs`); record only public, anonymous GET responses (never
   credentials) and review the diff before committing.
5. Run the CI-equivalent checks below and the documentation tests.
6. Open a pull request against `main`.

```bash
cargo fmt -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --all-features
cargo build --locked --all-targets --all-features
cargo test --locked --all-targets --all-features
cargo test --locked --doc
cargo clippy --locked --no-default-features --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --no-default-features
cargo build --locked --no-default-features --all-targets
cargo test --locked --no-default-features --all-targets
cargo test --locked --no-default-features --doc
```

CI also checks tracked filenames for ASCII-only names, audits dependencies
against the RustSec advisory database, and verifies that pull request authors
have signed the Canonical CLA. CLI tests parse the `lpcli` examples in this
README, `AGENTS.md`, and `SKILL.md`, including argument validation, without
executing commands or making Launchpad requests.

---

## License

Licensed under the [GNU General Public License v3.0 or later](LICENSE).

## AI / LLM Disclosure

This project was generated, revised, and checked using large language model (LLM) tools.  Claude generated most of the code, Gemini checked the implementation against the Launchpad web API and documentation, and ChatGPT provided a code review.  The code has been partially human-reviewed and is currently being tested to ensure correct operation and refine the user experience and workflows.
