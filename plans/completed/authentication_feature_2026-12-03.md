# Plan: Optional `authentication` Crate Feature

- **Date:** 2026-12-03
- **Status:** Complete (2026-12-04): all four phases implemented and verified in
  both `--all-features` and `--no-default-features` configurations, including
  review follow-ups (an `authentication`-aware 401 hint, a charset-independent
  CI dependency guard with a positive self-check, and anonymous-build guidance
  in `SKILL.md` and `docs/json-output.md`).
- **Issue:** [#92 — Gate auth/keyring/hardware-token dependencies behind a cargo feature for anonymous-read-only consumers](https://github.com/canonical/lpcli/issues/92)
- **Baseline:** lpcli 0.6.0 (published)
- **Target release:** Post-0.6.0 release (additive for default-feature users)
- **Scope:** `Cargo.toml`, `src/lib.rs`, `src/client.rs`, `src/status.rs`, domain library modules, `src/bin/lpcli.rs`, `src/bin/lpcli/`, `tests/`, `.github/workflows/build-and-test.yml`, `README.md`, `AGENTS.md`, and `CHANGELOG.md`.

## Goals

1. Add a default-on Cargo feature named `authentication` (`default = ["authentication"]`) that gates OAuth authentication, OS keyring integration, USB FIDO2 hardware-token support, and authenticated/mutation APIs.
2. Allow library and CLI consumers who only need anonymous access to public Launchpad APIs to build with `default-features = false` without compiling or pulling in the authentication, keyring (notably Linux's vendored C `libdbus`), cryptography, or hardware-key dependency stacks.
3. Still build a fully functional anonymous-only `lpcli` CLI binary when `authentication` is disabled, exposing public read commands, `status`, `schema`, and `skills` for anonymous public users and AI agents.
4. Preserve full backwards compatibility for default builds (`cargo build`, `cargo install`, and downstream crates using default features) and obey Cargo's additive feature rules so feature unification across a workspace never breaks compilation.
5. Keep existing security boundaries intact when `authentication` is enabled (`--public` reads remain anonymous, hardware-grant precedence and redaction are unchanged, and no credential or mutation code is compiled when `authentication` is disabled).

## Non-goals

- Lowering the crate MSRV (`rust-version = "1.97.1"`). MSRV is package-wide in Cargo and cannot vary per feature.
- Splitting CLI presentation dependencies (`clap`, `anstyle`, `comfy-table`, `unit-prefix`, `ubuntu-info-rust`) behind a separate `cli` feature; the `lpcli` binary remains buildable with `default-features = false`.

## Decisions

| # | Question | Decision |
|---|---|---|
| **D1** | `LaunchpadClient` API when `authentication` is disabled | Add unconditional `LaunchpadClient::anonymous() -> Self` and `impl Default for LaunchpadClient` (delegating to `anonymous()`). Gate `LaunchpadClient::new(Option<Credentials>)` and `LaunchpadClient::with_hardware_token(...)` behind `#[cfg(feature = "authentication")]`. Keep `LaunchpadClient::is_hardware_bound(&self) -> bool` unconditional, returning `false` when `authentication` is disabled. |
| **D2** | API gating when `authentication` is disabled | **Compile-time read-only enforcement (Option A).** Gate `auth`, `hardware_key`, `hardware_tokens`, `access_tokens`, `status::{AuthStatus, check_auth}`, all domain mutation functions (`bugs` writes, `packages::retry_build*`, `queue::accept/reject*`, `snaps::request_snap_builds*`, `webhooks::{create_webhook*, ping_webhook*, delete_webhook}`), and `LaunchpadClient` write HTTP methods (`post*`, `patch*`, `delete*`, `get_created_raw`), plus `mime_guess` and `reqwest/{cookies,form,multipart}`. Keep public read-only webhook functions (`list_target_webhooks*`, `get_webhook_raw`, `list_deliveries*`) available without `authentication`. |
| **D3** | `LpError` variants when `authentication` is disabled | Keep all `LpError` variants (`OAuth`, `Keyring`, `NotAuthenticated`, `HardwareKey*`, `HardwareToken*`) unconditionally defined so exhaustive matches never break under Cargo feature unification and zero extra dependencies are added. |
| **D4** | CLI binary and CLI-only dependencies | Keep CLI dependencies unconditional so building with `default-features = false` still produces the `lpcli` CLI binary (with public read commands, `status`, `schema`, and `skills`) for anonymous public clients and AI agents. Accordingly, `dirs`, `toml`, and Linux `libc` (used by `src/bin/lpcli/{config,display}.rs`) stay unconditional alongside `clap`, `anstyle`, `comfy-table`, `unit-prefix`, `ubuntu-info-rust`, and `indicatif`. |
| **D5** | Target release | `0.6.0` is already published; ship this feature in a subsequent release (additive for default-feature builds). |

## Current State: Dependency & Module Audit

### Dependencies gated by `authentication`

| Dependency / feature | Target | Used by |
|---|---|---|
| `keyring-core` | all | `src/auth.rs`, `src/hardware_tokens.rs` |
| `dbus-secret-service-keyring-store` (`vendored` C libdbus) | Linux | `src/auth.rs` |
| `apple-native-keyring-store` | macOS | `src/auth.rs` |
| `windows-native-keyring-store` | Windows | `src/auth.rs` |
| `rand` | all | `src/auth.rs`, `src/hardware_tokens.rs`, `src/hardware_key/{ctaphid,pin}.rs` |
| `hex` | all | `src/auth.rs`, `src/hardware_tokens.rs` |
| `base64` | all | `src/hardware_tokens.rs` |
| `ciborium` | all | `src/hardware_key/ctap2.rs` |
| `p256` | all | `src/hardware_key/{ctap2,pin}.rs` |
| `aes`, `cbc`, `hmac`, `hkdf` | all | `src/hardware_key/pin.rs` |
| `sha2` | all | `src/hardware_tokens.rs`, `src/hardware_key/{ctap2,pin}.rs` |
| `zeroize` | all | `src/hardware_tokens.rs`, `src/hardware_key.rs`, `src/hardware_key/{ctap2,pin}.rs`, `src/bin/lpcli/commands/identity.rs` |
| `rpassword` | all | `src/hardware_key.rs`, `src/bin/lpcli/commands/identity.rs` |
| `nix` | Linux | `src/hardware_tokens.rs` |
| `mime_guess` | all | `src/bugs.rs` (`attachment_form`, write-only) |
| `reqwest` features `cookies`, `form`, `multipart` | all | `src/auth.rs`, `src/client.rs` (`post*`), `src/bugs.rs` (multipart upload) |

### Dependencies remaining unconditional

- **Public library core:** `tokio`, `reqwest` (`features = ["json", "stream"]`), `futures-util`, `serde`, `serde_json`, `thiserror`, `url`, `percent-encoding`, `jiff`, `httpdate`, `indicatif` (`src/download.rs`).
- **Anonymous CLI & config/display:** `clap`, `anstyle`, `comfy-table`, `unit-prefix`, `ubuntu-info-rust`, `dirs` (`src/bin/lpcli/config.rs`), `toml` (`src/bin/lpcli/config.rs`), `libc` (Linux `src/bin/lpcli/display.rs` `TIOCGWINSZ`).

## Target Design

### 1. `Cargo.toml` feature configuration

```toml
[features]
default = ["authentication"]
authentication = [
    "dep:rand",
    "dep:hex",
    "dep:keyring-core",
    "dep:base64",
    "dep:ciborium",
    "dep:p256",
    "dep:aes",
    "dep:cbc",
    "dep:hmac",
    "dep:hkdf",
    "dep:sha2",
    "dep:zeroize",
    "dep:rpassword",
    "dep:mime_guess",
    "dep:dbus-secret-service-keyring-store",
    "dep:nix",
    "dep:apple-native-keyring-store",
    "dep:windows-native-keyring-store",
    "reqwest/cookies",
    "reqwest/form",
    "reqwest/multipart",
]
```

- `reqwest` base entry becomes `reqwest = { version = "0.13", features = ["json", "stream"] }`.
- Target-specific optional dependencies stay in their `[target.'cfg(...)'.dependencies]` sections with `optional = true`; Cargo activates target-specific `dep:...` entries only on matching targets.
- `[[bin]] name = "lpcli"` does **not** set `required-features`, so `cargo build --no-default-features` and `cargo install --no-default-features` produce the anonymous public CLI binary.
- `tests/skills.rs` does **not** set `required-features`, so embedded `SKILL.md` output is verified in both modes.
- Mutation-only integration tests declare `required-features = ["authentication"]`:
  ```toml
  [[test]]
  name = "bug_description"
  required-features = ["authentication"]

  [[test]]
  name = "bug_tags"
  required-features = ["authentication"]

  [[test]]
  name = "created_location_flows"
  required-features = ["authentication"]

  [[test]]
  name = "raw_mutation_domains"
  required-features = ["authentication"]
  ```
- Add `docs.rs` metadata so online docs build with full feature badges:
  ```toml
  [package.metadata.docs.rs]
  all-features = true
  rustdoc-args = ["--cfg", "docsrs"]
  ```

### 2. Crate root (`src/lib.rs`)

- Enable `#![cfg_attr(docsrs, feature(doc_cfg))]` and annotate feature-gated modules with `#[cfg(feature = "authentication")]` and `#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]`:
  - `pub mod access_tokens;`
  - `pub mod auth;`
  - `pub mod hardware_key;`
  - `pub mod hardware_tokens;`
- Keep `pub mod webhooks;` unconditional (with read-only functions available without `authentication` and write functions gated inside `src/webhooks.rs`).
- Update crate-level rustdoc:
  - Avoid unconditional intra-doc links to feature-gated modules (`auth`, `hardware_key`, `hardware_tokens`, `access_tokens`) so `RUSTDOCFLAGS="-D warnings" cargo doc --no-default-features` passes with zero broken-link warnings. Use plain backticks with a `(requires feature authentication)` note in the module table (or `#[cfg_attr]` doc splits).
  - Update the Quick Start doctest to use `LaunchpadClient::anonymous()` so `cargo test --doc --no-default-features` passes, and show authenticated credential loading in `src/auth.rs` (or a `#[cfg(feature = "authentication")]` block).

### 3. HTTP client (`src/client.rs`)

```mermaid
flowchart TD
    A[LaunchpadClient] --> B[Unconditional: anonymous, Default, is_hardware_bound, with_base_url, retries, url, ensure_same_api_origin]
    A --> C[Unconditional public reads: get, get_raw, get_url, get_url_raw, get_text_url, get_public_text_url, download_to_file*, download_public_to_file*]
    A --> D[feature = authentication: new, with_hardware_token, authorize_request, hardware retry & invalidation]
    A --> E[feature = authentication: post*, patch*, delete*, post_pairs*, get_created_raw]
```

- **Struct fields:**
  - Keep `http`, `base_url`, `max_retries`, `initial_retry_delay_ms`, `max_retry_after` unconditional.
  - Gate `credentials: Option<Credentials>`, `hardware: Option<HardwareSession>`, `HardwareSession`, and `RejectedRequestCredentials` behind `#[cfg(feature = "authentication")]`.
- **Constructors & accessors:**
  - Add unconditional `pub fn anonymous() -> Self` and `impl Default for LaunchpadClient` (calling `Self::anonymous()`).
  - Keep `pub fn is_hardware_bound(&self) -> bool` unconditional, returning `self.hardware.is_some()` when `authentication` is enabled and `false` otherwise.
  - Gate `pub fn new(credentials: Option<Credentials>) -> Self` and `pub fn with_hardware_token(session: Arc<HardwareTokenSession>) -> Self` behind `#[cfg(feature = "authentication")]` (with `new` reusing `Self::anonymous()`).
- **Read request path (`get_url`, `download_to_file_with_progress`):**
  - When `authentication` is enabled: keep existing OAuth signing, hardware-token minting, same-origin signing checks, 401 token invalidation, and single-retry on rejected hardware token unchanged.
  - When `authentication` is disabled: `get_url` sends an unsigned `GET` directly through `send_with_retry` and `handle_response` with no credential lookup, signing, or hardware retry logic.
- **Write HTTP helpers (gated behind `#[cfg(feature = "authentication")]`):**
  - `post`, `post_url`, `patch_url`, `patch_url_with_value`, `post_ok`, `post_url_ok`, `post_created_location`, `post_url_created_location`, `delete_url_ok`, `post_pairs`, `post_pairs_url`, `post_pairs_ok`, `post_pairs_created_location`, `post_pairs_url_ok`, `post_pairs_url_created_location`, `post_pairs_url_raw`, `post_multipart*`, `get_created_raw`, `encode_pairs`, `handle_response_ok`, `handle_created_location`, `authorize_request`, `attach_request_credentials`, `note_unauthorized`, `hardware_token_rejected`, `is_rejected_token_message`.
- **Rustdoc & unit tests:**
  - Update the module-level doctest and intra-doc link to `hardware_tokens` so both feature modes build doc-warning-free.
  - Gate credential-signing, hardware-session, and write-method unit tests with `#[cfg(feature = "authentication")]`; keep retry, `Retry-After`, 404 classification, `ensure_same_api_origin`, and public-download tests running in both modes.

### 4. Status module (`src/status.rs`)

- Keep `ServerStatus`, `ApiRoot` (gating `me_link` under `authentication` to avoid dead-code warnings), and `check_server()` unconditional, updating `check_server()` to call `LaunchpadClient::anonymous()`.
- Gate `AuthStatus`, `MePerson`, `check_auth()`, `check_auth_with()`, `fetch_username()`, and auth-status unit tests behind `#[cfg(feature = "authentication")]`.
- Update the module doctest in `src/status.rs` to run `status::check_server().await` unconditionally and guard `check_auth()` with `#[cfg(feature = "authentication")]`.

### 5. Domain modules & downloads

- Update doctests in `src/packages.rs` (`get_ppa`) and `src/queue.rs` (`get_package_uploads`) from `LaunchpadClient::new(None)` to `LaunchpadClient::anonymous()`.
- Gate write/mutation functions and write-only helper types/functions behind `#[cfg(feature = "authentication")]`:
  - **`src/bugs.rs`:** `create_bug*`, `add_bug_comment*`, `edit_bug_comment*`, `delete_bug_comment`, `set_bug_description*`, `set_bug_tags*`, `set_bug_status*`, `set_bug_importance*`, `set_bug_assignee*`, `add_bug_task*`, `delete_bug_task`, `subscribe_to_bug`, `unsubscribe_from_bug`, `add_bug_watch*`, `set_bug_watch*`, `unset_bug_watch*`, `link_bug_task_remote*`, `ensure_bug_tracker*`, `mark_bug_as_duplicate*`, `unmark_bug_as_duplicate*`, `NewBug`, `AttachmentParams`, `LinkRemoteResult`, and the `mime_guess` attachment helper. Keep all read functions (`get_bug*`, `get_bug_tasks*`, `search_bugs*`, `get_bug_comments*`, `get_bug_attachments*`, `get_bug_subscriptions*`, `get_bug_watches*`, `get_bug_tracker*`, `search_bug_trackers*`, and domain structs/enums) unconditional.
  - **`src/packages.rs`:** Gate `retry_build` and `retry_build_raw`. Keep all source/series/distro/PPA/build-listing/changelog read functions unconditional.
  - **`src/queue.rs`:** Gate `accept_upload`, `accept_upload_raw`, `reject_upload`, `reject_upload_raw`. Keep search/upload-log/file-URL read functions unconditional.
  - **`src/snaps.rs`:** Gate `request_snap_builds`, `request_snap_builds_raw`, `request_snap_builds_location`, and `SnapBuildRequest`. Keep `SnapRef`, `resolve_snap_url`, `get_snap*`, `find_snaps_*`, `get_snap_pending_builds*`, and `get_snap_completed_builds*` unconditional.
  - **`src/webhooks.rs`:** Gate `create_webhook`, `create_webhook_raw`, `create_webhook_location`, `ping_webhook`, `ping_webhook_raw`, and `delete_webhook`. Keep `Webhook`, `WebhookDelivery`, `list_target_webhooks`, `list_target_webhooks_raw`, `get_webhook_raw`, `list_deliveries`, and `list_deliveries_raw` unconditional (per D2).
  - **`src/download.rs`:** Keep all download functions unconditional; gate only unit tests that construct `auth::Credentials`.
- Keep all read-only domain modules (`cves`, `git`, `people`, `projects`, `questions`, `specifications`, `time`, `translations`) completely unconditional.

### 6. Anonymous-capable CLI binary (`src/bin/lpcli.rs` and `src/bin/lpcli/`)

When `authentication` is disabled, `lpcli` compiles into a public, anonymous-only CLI binary:

- **Global CLI flags (`struct Cli`):**
  - Keep `--public`, `--format`, `--color`, `--progress`, `--fields`, `--no-input`, and `--no-pager` unconditional (keeping `--public` accepted as an explicit no-op so scripts and AI agents passing `--public` work identically in both builds).
  - Gate `--authenticated` and `--quiet` behind `#[cfg(feature = "authentication")]` (since neither authentication nor mutations exist in an anonymous build).
- **Commands (`enum Command` and domain subcommand enums):**
  - **Unconditional (available in anonymous builds):**
    - `status`, `schema`, `skills` (alias `skill`)
    - `bug`: `show`, `tasks`, `search`, `comments`, `attachments`, `subscriptions`, `watches`, `remote-bug-trackers`
    - `person`: `show`, `search`, `members`, `bugs`, `ppas`, `owned-teams`
    - `package`: `series`, `list-series`, `search`, `ppa`, `ppa-sources`, `builds`, `build show`, `build logs`, `distro`, `download`, `changelog`
    - `project`, `cve`, `git`, `spec`, `question`, `translation`: all subcommands
    - `webhook`: `list`, `deliveries` (per D2)
    - `snap`: `show`, `find`, `builds`, `completed-builds`
    - `queue`: `search`, `download`, `info`
  - **Gated behind `#[cfg(feature = "authentication")]`:**
    - `login`, `logout`, `hardware-token`, `access-token`
    - `bug`: `create`, `add-comment`, `edit-comment`, `delete-comment`, `set-description`, `set-status`, `set-importance`, `set-assignee`, `subscribe`, `unsubscribe`, `add-task`, `link-remote`, `unlink-remote`, `delete-task`, `tag`, `tracker`
    - `package build retry`
    - `webhook`: `create`, `ping`, `delete`
    - `snap request-builds`
    - `queue`: `accept`, `reject`
- **Client construction & auth policy (`src/bin/lpcli.rs`):**
  - Under `#[cfg(not(feature = "authentication"))]`, `read_client` always returns `Ok(LaunchpadClient::anonymous())` — no credential loading, no keyring, no prompts, no security key.
  - Under `#[cfg(not(feature = "authentication"))]`, `handle_status` calls only `status::check_server()` and renders `status_report` with `credentials: "none"`, `account: null`, `verified: false` (preserving JSON contract v1) plus a clear note in `rich`/`plain` modes that authentication is disabled in this build.
- **Command modules (`src/bin/lpcli/commands/`):**
  - Gate `mod identity;` behind `#[cfg(feature = "authentication")]` (removing the CLI's only uses of `rpassword` and `zeroize`).
  - Gate mutation handlers/outcomes inside `bug.rs`, `builds.rs`, `queue.rs`, and `webhook_snap_token.rs` behind `#[cfg(feature = "authentication")]`.
- **Configuration (`src/bin/lpcli/config.rs`):**
  - Keep `AuthenticationConfig` in `AppConfig` even when `authentication` is disabled (with `#[cfg_attr(not(feature = "authentication"), allow(dead_code))]`) because `AppConfig` uses `#[serde(deny_unknown_fields)]` — an anonymous `lpcli` binary must still load a shared `~/.config/lpcli/config.toml` that contains an `[authentication]` section without failing.
- **CLI unit & snapshot tests (`src/bin/lpcli/tests.rs`, `src/bin/lpcli/tests/`):**
  - Gate `documentation_examples` (which parses auth and mutation commands in `README.md`/`SKILL.md`), `phase1_identity`, and mutation/auth tests in `tests.rs` and per-domain snapshot test modules behind `#[cfg(feature = "authentication")]`.
  - Keep public read-domain CLI unit and snapshot tests running under both `--all-features` and `--no-default-features`.
  - Add dedicated `#[cfg(not(feature = "authentication"))]` unit tests confirming:
    - Public read commands, `--public`, `status`, `schema`, and `skills` parse and validate cleanly.
    - Auth and mutation commands (`login`, `hardware-token`, `access-token`, `bug create`, `webhook create`, `queue accept`, `snap request-builds`, `package build retry`) and `--authenticated` are rejected at parse time.
    - `lpcli status` renders valid JSON contract v1 output (`credentials: "none"`) and clean `rich`/`plain`/`tsv` output.

### 7. Integration tests (`tests/`)

- Replace `LaunchpadClient::new(None)` with `LaunchpadClient::anonymous()` in public-read integration tests (`tests/raw_read_domains.rs`, read tests in `tests/bug_watch_remote.rs`, `tests/raw_bug_library.rs`, `tests/retry_and_error_handling.rs`).
- Gate mutation-only integration tests via `required-features = ["authentication"]` in `Cargo.toml` (`bug_description`, `bug_tags`, `created_location_flows`, `raw_mutation_domains`) and gate mutation test cases in mixed files (`bug_watch_remote.rs`, `raw_bug_library.rs`, `retry_and_error_handling.rs`) with `#[cfg(feature = "authentication")]`.
- Keep `tests/skills.rs` running in both feature modes so the anonymous `lpcli` binary is subprocess-tested for `skills` / `skill` (and `--help` / `--version`).
- Add an anonymous-client integration check confirming `LaunchpadClient::anonymous()`, `LaunchpadClient::default()`, `is_hardware_bound() == false`, `status::check_server()`, and public read wrappers (including `webhooks::list_target_webhooks_raw`) work end-to-end against `mockito` under `--no-default-features`.

### 8. CI & Documentation

- **`.github/workflows/build-and-test.yml`**:
  Add `--no-default-features` steps alongside the existing `--all-features` checks:
  - `cargo clippy --locked --no-default-features --all-targets -- -D warnings`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --no-default-features`
  - `cargo build --locked --no-default-features --all-targets`
  - `INSTA_UPDATE=no cargo test --locked --no-default-features --all-targets`
  - `cargo test --locked --no-default-features --doc`
  - Dependency-tree check verifying `cargo tree --locked --no-default-features --edges normal` excludes `keyring-core`, `dbus-secret-service-keyring-store`, `p256`, `ciborium`, `rpassword`, `zeroize`, `rand`, `nix`, and `mime_guess`.
- **`README.md`**: Document building/installing with `--no-default-features` for anonymous public CLI usage and depending on `lpcli = { version = "...", default-features = false }` with `LaunchpadClient::anonymous()` for library consumers.
- **`AGENTS.md`**: Document the `authentication` feature (default-on, anonymous public CLI & library when disabled) and add the `--no-default-features` validation commands.
- **`CHANGELOG.md`**: Record the `authentication` feature, `LaunchpadClient::anonymous()` / `Default`, and anonymous-only CLI build support under `## [Unreleased]`.

## Implementation Phases

### Phase 1: Manifest, Client, Crate Root, and Status
1. Add `[features]` (`default = ["authentication"]`) and `optional = true` declarations in `Cargo.toml`; trim base `reqwest` features to `["json", "stream"]`; add `[package.metadata.docs.rs]` and `[[test]]` `required-features` for mutation-only tests.
2. Add `LaunchpadClient::anonymous()`, `Default`, and unconditional `is_hardware_bound()` in `src/client.rs`; gate credential/hardware fields, constructors, signing, and write HTTP helpers behind `authentication`.
3. Gate `access_tokens`, `auth`, `hardware_key`, `hardware_tokens` in `src/lib.rs` and `AuthStatus`/`check_auth` in `src/status.rs`; fix rustdoc intra-doc links and doctests.

### Phase 2: Domain Modules & Library Tests
1. Gate mutation functions/types in `src/bugs.rs`, `src/packages.rs`, `src/queue.rs`, `src/snaps.rs`, and `src/webhooks.rs` (keeping webhook reads unconditional).
2. Update doctests (`src/packages.rs`, `src/queue.rs`) and library/integration tests to use `LaunchpadClient::anonymous()` for public reads and gate auth/mutation tests cleanly.
3. Verify `cargo clippy/doc/test` with `--no-default-features --lib` and `--tests`.

### Phase 3: Anonymous-Capable CLI Binary
1. Gate auth/mutation CLI commands, flags (`--authenticated`, `--quiet`), `commands::identity`, and mutation handlers in `src/bin/lpcli.rs` and `src/bin/lpcli/commands/`.
2. Implement the anonymous `read_client` and anonymous `status` handler (preserving JSON contract v1 and keeping `config::AuthenticationConfig` deserializable).
3. Gate auth/mutation CLI unit and snapshot tests; add anonymous-CLI parsing and `status` tests.
4. Verify `cargo build/test --no-default-features --all-targets` (including `tests/skills.rs` against the anonymous binary).

### Phase 4: CI Matrix & Documentation
1. Update `.github/workflows/build-and-test.yml` with `--no-default-features` lint, doc, build, test, doctest, and `cargo tree` dependency checks.
2. Update `README.md`, `AGENTS.md`, and `CHANGELOG.md`.

## Risks & Mitigations

- **Cargo feature unification breakage:** Changing function arity or removing `LpError` variants when `authentication` is off would break workspaces where another crate enables `authentication`. Mitigated by D1 (`LaunchpadClient::anonymous()` is additive and `is_hardware_bound()` is unconditional) and D3 (all `LpError` variants stay unconditional).
- **Shared `config.toml` compatibility in anonymous CLI builds:** `AppConfig` uses `#[serde(deny_unknown_fields)]`, so gating `AuthenticationConfig` out would break users whose `config.toml` contains `[authentication]`. Mitigated by keeping `AuthenticationConfig` deserializable in both modes.
- **Broken rustdoc links and dead-code warnings under `--no-default-features`:** Unconditional intra-doc links to gated modules or unused helper functions trigger `-D warnings` failures. Mitigated by auditing intra-doc links and running both `cargo clippy` and `cargo doc` under `--no-default-features` in CI.
- **Cross-platform keyring dependencies:** macOS (`apple-native-keyring-store`) and Windows (`windows-native-keyring-store`) optional deps must match exact crate names in target dependency tables so `dep:...` activates cleanly on all three OS targets.

## Verification Checklist

```sh
# Full (default / all-features) checks
cargo fmt -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --all-features
cargo build --locked --all-targets --all-features
INSTA_UPDATE=no cargo test --locked --all-targets --all-features
cargo test --locked --doc

# Anonymous-only (--no-default-features) checks (library + anonymous CLI binary)
cargo clippy --locked --no-default-features --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --no-default-features
cargo build --locked --no-default-features --all-targets
INSTA_UPDATE=no cargo test --locked --no-default-features --all-targets
cargo test --locked --no-default-features --doc

# Verify auth/keyring/hardware-token crates are excluded from normal deps
cargo tree --locked --no-default-features --edges normal
```
