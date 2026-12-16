# Plan: Complete `httpmock` Migration and Recorded-Fixture Replay

- **Date:** 2026-12-15
- **Status:** Complete (2026-12-15): all five phases implemented and verified
  in both `--all-features` and `--no-default-features` configurations, with
  `mockito` removed from `Cargo.toml` and `Cargo.lock` and review follow-ups
  (strict URL/path validation, no-redirect recording, shared `?`-in-path guards
  with repo-wide enforcement, and multi-page recorded replay for
  `/launchpad/series` via `launchpad_series_page1/2.json`) complete. See
  **Not Verified Here** below for host/PR-merge items.
- **Issue:** [#77 — Improve test mocking frameworks](https://github.com/canonical/lpcli/issues/77)
- **Prior work:** PR [#88](https://github.com/canonical/lpcli/pull/88) (merged 2026-11-26) added `httpmock 0.9.0` (`default-features = false`), created `tests/support/mod.rs`, recorded 3 fixtures under `tests/fixtures/raw_read_domains/`, and migrated `tests/raw_read_domains.rs`.
- **Baseline:** lpcli 0.6.1
- **Scope:** `Cargo.toml`, `Cargo.lock`, `tests/support/mod.rs`, `tests/fixtures/`, remaining integration tests in `tests/`, inline `#[cfg(test)]` modules in `src/`, CLI unit and snapshot tests in `src/bin/lpcli/`, `README.md`, `AGENTS.md`, and `CHANGELOG.md`.

## Goals

1. Complete the migration of all HTTP-mocked tests from `mockito` to `httpmock` across integration tests (`tests/`), library unit tests (`src/`), and CLI unit/snapshot tests (`src/bin/lpcli/`).
2. Remove `mockito` from `[dev-dependencies]` in `Cargo.toml` and `Cargo.lock` so the project maintains a single HTTP mock server stack with a clean `cargo audit`.
3. Improve `tests/support/mod.rs` so recorded Launchpad fixtures support origin rebasing (enabling multi-page and linked-resource replay under `ensure_same_api_origin`), race-free parallel recording, and shared integration-test mock helpers.
4. Selectively expand recorded anonymous Launchpad JSON fixtures under `tests/fixtures/` for real-shape public read fidelity across key domains (bugs, bug trackers, Git) without introducing live network dependencies in normal/CI test runs or storing any credentials.
5. Deduplicate CLI mock helpers across `src/bin/lpcli/tests/` while keeping all existing `insta` snapshots byte-for-byte unchanged (`INSTA_UPDATE=no`).
6. Close out issue #77 with updated documentation and full verification across both `--all-features` and `--no-default-features`.

## Non-goals

- Enabling `httpmock`'s `record` feature (it pulls in `serde_yaml` -> `unsafe-libyaml`, which triggers `RUSTSEC-2024-0449` and fails `cargo audit`, and generates noisy YAML with volatile headers).
- Switching `LaunchpadClient` to `reqwest-middleware` / `reqwest-vcr` (avoids altering production library types purely for tests).
- Recording authenticated responses, mutations, error responses, or synthetic edge cases (those require accounts/side effects or crafted server failures and remain inline `httpmock` mocks).
- Rewriting or regenerating existing `insta` snapshots during the mock-framework migration.

## Decisions

| # | Question | Decision |
|---|---|---|
| **D1** | Mock server crate & feature set | Standardize on `httpmock = { version = "0.9.0", default-features = false }` across all test targets and drop `mockito = "1"` once all 27 remaining files are migrated. Keeping `default-features = false` avoids `serde_yaml`/`unsafe-libyaml` and keeps `cargo audit` clean; cookie header tests in `src/hardware_tokens.rs` work via raw `.header(...)` / `.header_missing("cookie")` matchers without `httpmock`'s `cookies` feature. |
| **D2** | Record-and-replay boundary | Record **only public, anonymous GET** responses from `https://api.launchpad.net/devel` into `tests/fixtures/<suite>/<name>.json` via `LPCLI_RECORD_FIXTURES=1`. Keep mutations, OAuth/hardware-token flows, retry/error classification, cross-origin security checks, and crafted pagination edge cases as inline `httpmock` mocks. |
| **D3** | Fixture rebasing & re-record resilience | Add recursive JSON origin rebasing (`https://api.launchpad.net/devel` -> `server.base_url()`) to `Fixture` in `tests/support/mod.rs` so recorded multi-page responses (`next_collection_link`) and linked objects (`self_link`, `*_collection_link`) satisfy `ensure_same_api_origin`. Recorded tests compare `lpcli`'s decoded/raw output against the loaded fixture and assert structural invariants (nulls, unmodelled fields, expected link presence) rather than volatile live values. |
| **D4** | Parallel recording safety | Deduplicate and serialize fixture recording per destination path within a test process and write atomically (temp file in the same directory + rename) so parallel `#[tokio::test]` tasks running with `LPCLI_RECORD_FIXTURES=1` never corrupt shared fixtures or issue redundant live Launchpad requests. |
| **D5** | Low-level HTTP wire-framing tests | Keep raw `tokio::net::TcpListener` responders for protocol framing outside `httpmock`'s abstraction: non-ASCII `Retry-After` bytes (`tests/retry_and_error_handling.rs`), truncated `Content-Length` (`tests/download_progress.rs`), and the `Transfer-Encoding: chunked` case in `tests/download_progress.rs` (replacing `mockito`'s `with_chunked_body`). |
| **D6** | Shared mock helpers & snapshot invariance | Keep `tests/support/mod.rs` for integration tests (with targeted `#[allow(dead_code)]` since each `tests/*.rs` binary compiles `mod support;` independently). Consolidate duplicated CLI mock helpers (`mock_read_client`, `rebase`, `stable`, `mock_get`, call-count assertions) in `src/bin/lpcli/tests.rs` (or a submodule under `src/bin/lpcli/tests/`) and delete `isolated_mock_server()` (unneeded because `MockServer::start_async()` always starts a dedicated server). Existing `insta` snapshots must remain untouched (`INSTA_UPDATE=no`). |

## Current State Audit

`tests/raw_read_domains.rs` (13 tests, 3 recorded fixtures) is already on `httpmock`. **27 Rust files** (~600 `.mock(` call sites) still depend on `mockito`:

### Integration tests (`tests/` — 8 files, 204 mocks)

| File | Mocks | Auth feature | Notable patterns / fixture opportunities |
|---|---:|---|---|
| `tests/raw_bug_library.rs` | 48 | mixed | Public raw bug/collection reads (good recorded-fixture candidates); mutations & `Partial` stay inline |
| `tests/raw_mutation_domains.rs` | 39 | `authentication` | Public Git repo/refs/merge-proposal raw reads (optional recorded-fixture candidates); mutations & `Partial` stay inline |
| `tests/bug_watch_remote.rs` | 67 | mixed | **8 `.mock("GET", "/bugs/bugtrackers?...")` calls with embedded `?` query strings** that must be split into `.path(...)` + `.query_param(...)`; tracker lookup is a good recorded-fixture candidate |
| `tests/retry_and_error_handling.rs` | 25 | mixed | **Sequential 429 -> 200/201 mocks** (needs `.up_to_n_times(1)`), `mock.remove_async()` in loops (`delete_async`), existing raw `TcpListener` test for non-ASCII headers |
| `tests/created_location_flows.rs` | 11 | `authentication` | POST 201 `Location` follow-up flows; inline mocks |
| `tests/bug_tags.rs` | 5 | `authentication` | PATCH mutations; inline mocks |
| `tests/download_progress.rs` | 5 | unconditional | **1 `with_chunked_body` call** -> replace with raw `TcpListener` (same pattern as existing truncated-download test in this file) |
| `tests/bug_description.rs` | 4 | `authentication` | PATCH JSON & `PartialJson` body matchers; inline mocks |

### Library inline unit tests (`src/` — 8 files, 145 mocks)

| File | Mocks | Notable patterns |
|---|---:|---|
| `src/client.rs` | 49 | OAuth `Authorization` regex matcher (`token_header`), sequential retry/401-reauth mocks (`.up_to_n_times`), `#[cfg(feature = "authentication")]` gating |
| `src/hardware_tokens.rs` | 36 | **3 `with_body_from_request` closures** -> `then.respond_with(...)`; **2 `Matcher::Regex("^/devel/?$")` paths** -> `.path_matches(...)`; `cookie`/`set-cookie` header matchers; sequential mocks |
| `src/packages.rs` | 25 | Repeated-status query regex (`status=Published&status=Superseded&status=Pending`), cross-origin `expect(0)` checks, mixed public/auth tests |
| `src/git.rs` | 12 | `ws.op` + `target` query matchers, `expect(0)` local-validation guard |
| `src/snaps.rs` | 12 | Sequential mocks on `/+snaps` and `/~jdoe/+snap/my-snap` inside loops (need `.up_to_n_times(1)` or `.delete_async()`) |
| `src/status.rs` | 6 | Sequential `/` mocks (`root_cross`, `root_creds`) and `expect(0)` cross-origin guards |
| `src/download.rs` | 3 | `authorization` header-missing checks, binary download responses |
| `src/bugs.rs` | 2 | Sequential 400 mocks on `/ubuntu` (needs `.up_to_n_times(1)` or `.delete_async()`) |

### CLI unit & snapshot tests (`src/bin/lpcli/` — 11 files, 251 mocks)

| File | Mocks | Notable patterns |
|---|---:|---|
| `src/bin/lpcli/tests.rs` | 25 | Shared `isolated_mock_server()` (remove) & `mock_read_client()` (update to `&MockServer`); 2 `expect_at_most(1)` cancellation checks |
| `src/bin/lpcli/tests/phase1_builds.rs` | 38 | Sequential pre-retry GET / post-retry readback GET on same path (`.up_to_n_times(1)`), `expect(0)` safety checks |
| `src/bin/lpcli/tests/phase1_webhook_snap_token.rs` | 38 | Mixed read/mutation snapshots across webhook, snap, and access-token commands |
| `src/bin/lpcli/tests/phase1_bug.rs` | 31 | Ordered/repeated status query regex (`^ws\.op=searchTasks&status=...`), JSON & form-urlencoded mutation bodies |
| `src/bin/lpcli/tests/phase2_accessibility.rs` | 24 | Plain-mode bug read/mutation/partial-failure tests |
| `src/bin/lpcli/tests/phase1_read_domains.rs` | 22 | 5 `expect_at_least(...)` checks, duplicated `rebase`/`stable`/`mock_get` helpers |
| `src/bin/lpcli/tests/phase1_queue.rs` | 18 | Queue search/info/download/accept/reject tests, duplicated `rebase`/`stable` helpers |
| `src/bin/lpcli/tests/phase1_git.rs` | 17 | 1 `expect_at_least(1)` check, duplicated `rebase`/`stable` helpers |
| `src/bin/lpcli/tests/phase4_hardening.rs` | 17 | Cross-domain snapshots, duplicated `rebase`/`mock_get` helpers |
| `src/bin/lpcli/tests/phase1_identity.rs` | 16 | Auth & hardware-token CLI snapshots (gated under `authentication`) |
| `src/bin/lpcli/tests/phase3_visual_polish.rs` | 5 | Rich-mode bug snapshots and 303 redirect helper |

## `mockito` -> `httpmock 0.9.0` Translation Rules

Verified against `httpmock 0.9.0` (`default-features = false`):

| `mockito` pattern | `httpmock 0.9.0` equivalent | Notes |
|---|---|---|
| `let mut server = mockito::Server::new_async().await;` | `let server = MockServer::start_async().await;` | `MockServer` takes `&self` (no `&mut` needed in helpers) |
| `isolated_mock_server().await` | `MockServer::start_async().await` | Every `MockServer` is already dedicated/isolated |
| `server.url()` | `server.base_url()` | |
| `.mock("GET", "/path?a=1&b=2")` | `when.method(GET).path("/path").query_param("a", "1").query_param("b", "2")` | **Critical:** `httpmock`'s `path()` does NOT parse `?query` |
| `.mock("GET", Matcher::Regex(r))` | `when.method(GET).path_matches(r)` | |
| `.mock("GET", Matcher::Any)` | `when.method(GET)` | |
| `.match_query(Matcher::Missing)` | `.query_param_count(".*", ".*", 0)` | Matches PR #88 convention |
| `.match_query(Matcher::Any)` | *(omit query matcher)* | Default in `httpmock` |
| `.match_query(Matcher::UrlEncoded(k, v))` | `.query_param(k, v)` | Chain multiple calls for `Matcher::AllOf` |
| `.match_query(Matcher::Exact("ws.op=foo"))` | `.query_param("ws.op", "foo").query_param_count(".*", ".*", 1)` | Or `.is_true(\|req\| ...)` for raw query string |
| `.match_query(Matcher::Regex(r))` (ordered/repeated params) | `.is_true(\|req\| ...)` checking `req.uri().query()` (or chained `.query_param` + `.query_param_count` when order is immaterial) | Preserves exact ordering/deduplication assertions in `phase1_bug.rs` and `src/packages.rs` |
| `.match_header(k, v)` | `.header(k, v)` | |
| `.match_header(k, Matcher::Missing)` | `.header_missing(k)` | |
| `.match_header(k, Matcher::Regex(r))` | `.header_matches(k, r)` | Or `.header_includes(k, s)` for literal substrings |
| `.match_body(Matcher::Json(v))` / `JsonString(s)` | `.json_body(v)` | |
| `.match_body(Matcher::PartialJson(v))` | `.json_body_includes(v.to_string())` | |
| `.match_body(Matcher::UrlEncoded(k, v))` | `.form_urlencoded_tuple(k, v)` | Chain multiple calls for `Matcher::AllOf` |
| `.match_body("exact")` / `Matcher::Regex(r)` | `.body("exact")` / `.body_matches(r)` | |
| `.with_body_from_request(f)` | `then.respond_with(move \|req: &HttpMockRequest\| HttpMockResponse::builder()...)` | Used in `src/hardware_tokens.rs` |
| `.with_chunked_body(...)` | Raw `tokio::net::TcpListener` sending `Transfer-Encoding: chunked` | Used once in `tests/download_progress.rs` |
| Sequential mocks on same route (implicit in `mockito` via default `.expect(1)`) | Add `.up_to_n_times(n)` on `then`, OR call `mock.delete_async().await` before registering the next mock | **Critical:** `httpmock` mocks stay active forever unless bounded by `up_to_n_times(n)` or deleted |
| Overlapping mock precedence (`mockito` prefers unexhausted mocks, else newest) | Register specific mocks **before** broader fallbacks, and register intentional catch-all `"never"` guards **before** mocks they must intercept | **Critical:** `httpmock` always selects the earliest-registered non-exhausted matching mock |
| Unmatched request status (`mockito` returns HTTP 501) | **Every test expecting `LpError::NotFound` must assert its mock's call count** | **Critical:** `httpmock` returns HTTP 404 for unmatched requests, which `lpcli` maps to `LpError::NotFound` — an unmatched mock could otherwise pass falsely |
| `.expect(n)` + `.assert_async().await` | `mock.assert_calls_async(n).await` | Works for `n = 0` as well (`expect(0)` -> `assert_calls_async(0)`) |
| `.expect_at_least(n)` | `assert!(mock.calls_async().await >= n)` | Wrap in small helper where repeated |
| `.expect_at_most(n)` | `assert!(mock.calls_async().await <= n)` | Wrap in small helper where repeated |
| `mock.remove_async().await` | `mock.delete_async().await` | |

## Target Design for `tests/support/mod.rs` and Fixtures

### Enhancements to `tests/support/mod.rs`

1. **Origin rebasing:**
   - `pub fn rebase_json(value: Value, base: &str) -> Value` replacing `https://api.launchpad.net/devel` in all JSON string values with `base`.
   - `Fixture::json_rebased(&self, base: &str) -> Value`.
   - `Fixture::serve_rebased<'a>(&self, server: &'a MockServer, path: &str, when: impl FnOnce(When) -> When) -> Mock<'a>` serving `self.json_rebased(&server.base_url())`.
2. **Multi-page recorded fixture helper (when needed):**
   - `Fixture::load_or_record_url(name: &str, url_or_path: &str) -> Self` accepting either a relative API path (`/bugs/1`) or a full `LIVE_API` URL (such as a recorded `next_collection_link` from page 1, validated to start with `LIVE_API` so recording can never fetch an untrusted host).
3. **Race-free, deduplicated recording:**
   - Track recorded fixture paths in an in-process `Mutex<HashSet<PathBuf>>` so two tests sharing a fixture under `LPCLI_RECORD_FIXTURES=1` only fetch it once per test binary run.
   - Write to a sibling temporary file and atomically rename into place so interrupted or concurrent writes never leave truncated JSON.
4. **Shared integration-test mock helpers (with `#[allow(dead_code)]`):**
   - Small helpers (`mock_json`, `mock_created`, `mock_never`, `assert_all`) so integration test files don't repeat boilerplate.
5. **Unit tests inside `tests/support/mod.rs`:**
   - Cover `rebase_json` (nested objects/arrays, leaves non-Launchpad URLs and non-string values intact), `LIVE_API` prefix validation for `load_or_record_url`, and `records_fixtures` env-var parsing.

### Planned Recorded Fixture Additions (`tests/fixtures/`)

All fixtures are fetched anonymously from public, long-lived Launchpad objects and checked for structural invariants rather than brittle live values:

- `tests/fixtures/raw_read_domains/` *(5 files)*: `team_launchpad.json`, `project_launchpad.json`, `hello_noble_sources_page.json`, plus `launchpad_series_page1.json` and `launchpad_series_page2.json` (`GET /launchpad/series?ws.size=5` + `next_collection_link`, exercising `load_or_record_url` + `serve_rebased`; assumes `launchpad` has 6–10 series on re-record).
- `tests/fixtures/raw_bug_library/` *(1 file)*:
  - `bug_1.json` (`GET /bugs/1` — the historic Bug #1, guaranteed public and rich in nulls/unmodelled fields) for `get_bug_raw_returns_exact_launchpad_entry`.
- `tests/fixtures/bug_watch_remote/` *(1 file)*:
  - `tracker_debbugs.json` (`GET /bugs/bugtrackers?ws.op=getByName&name=debbugs`) for `get_bug_tracker_by_name_returns_tracker`.
- `tests/fixtures/raw_mutation_domains/` *(1 file)*:
  - `git_repo_launchpad.json` (`GET /~launchpad/launchpad/+git/launchpad`) for `git_repository_raw_preserves_launchpad_entry`.

## Implementation Phases

Each phase is sized for an independent, bisectable PR that passes the full CI matrix in both `--all-features` and `--no-default-features` modes with `INSTA_UPDATE=no`.

### Phase 1: Strengthen `tests/support/mod.rs` *(Complete — 2026-12-15)*
1. Add `rebase_json`, `Fixture::json_rebased`, `Fixture::serve_rebased`, `Fixture::load_or_record_url` (with `LIVE_API` prefix guard), deduplicated atomic recording, and common `httpmock` helpers (`mock_json`, `mock_created`, `mock_never`, `assert_all`) with appropriate `#[allow(dead_code)]`.
2. Add unit tests in `tests/support/mod.rs` for rebasing, URL validation, and env-var parsing.
3. Update `tests/raw_read_domains.rs` if any shared helpers reduce duplication without altering behavior.
4. Verify `--all-features` and `--no-default-features` test suites pass cleanly.

### Phase 2: Migrate Remaining Integration Tests (`tests/`) & Expand Recorded Fixtures *(Complete — 2026-12-15)*
1. **2a — Raw read/bug/mutation suites:**
   - Migrate `tests/raw_bug_library.rs` (48 mocks) to `httpmock`; record `tests/fixtures/raw_bug_library/` fixtures for real-shape public bug reads; keep mutations and `LpError::Partial` inline.
   - Migrate `tests/raw_mutation_domains.rs` (39 mocks) to `httpmock` (recording a public Git repository fixture for the raw read-fidelity test if stable; keeping mutations and `Partial` inline).
2. **2b — Remaining 6 integration test files:**
   - Migrate `tests/bug_watch_remote.rs` (67 mocks), splitting all 8 embedded `?query` paths into `.path(...)` + `.query_param(...)`, and replaying `tests/fixtures/bug_watch_remote/tracker_debbugs.json` for `get_bug_tracker_by_name_returns_tracker`.
   - Migrate `tests/bug_description.rs` (4), `tests/bug_tags.rs` (5), and `tests/created_location_flows.rs` (11).
   - Migrate `tests/retry_and_error_handling.rs` (25), applying `.up_to_n_times(1)` to sequential 429 -> 200/201 mocks and `delete_async()` inside loops; keep the existing raw `TcpListener` non-ASCII `Retry-After` test.
   - Migrate `tests/download_progress.rs` (5), replacing `with_chunked_body` with a concise `TcpListener` responder serving `Transfer-Encoding: chunked`.
3. Update file-header doc comments in `tests/*.rs` to replace `(mockito)` references.
4. Verify `tests/` compiles and passes under both `--all-features` and `--no-default-features`, and confirm zero `mockito` references remain under `tests/`.

### Phase 3: Migrate Library Inline Unit Tests (`src/`) *(Complete — 2026-12-15)*
1. Migrate smaller library modules: `src/bugs.rs` (2), `src/download.rs` (3), `src/status.rs` (6), `src/git.rs` (12), `src/snaps.rs` (12) — using `.up_to_n_times(1)` or `.delete_async()` for sequential mocks on shared paths.
2. Migrate `src/packages.rs` (25) — preserving exact repeated-status query verification and `authentication` feature gates.
3. Migrate `src/client.rs` (49) — updating `token_header` helper to `header_matches`, auditing every sequential retry/re-auth mock for `.up_to_n_times(...)`, and preserving `authentication` feature gates.
4. Migrate `src/hardware_tokens.rs` (36) — translating the 3 `with_body_from_request` mocks to `then.respond_with(...)`, the 2 regex path mocks to `.path_matches(...)`, cookie headers to `.header(...)`/`.header_missing("cookie")`, and sequential mocks to `.up_to_n_times(...)`.
5. Verify zero `mockito` references remain under `src/` (excluding `src/bin/lpcli/`) and run full library checks in both feature modes.

### Phase 4: Migrate CLI Unit & Snapshot Tests (`src/bin/lpcli/`) *(Complete — 2026-12-15)*
1. Consolidate shared CLI mock helpers (in `src/bin/lpcli/tests.rs` or `src/bin/lpcli/tests/mock_support.rs`):
   - Switch `mock_read_client` from `&mockito::Server` to `&httpmock::MockServer` (both `#[cfg(feature = "authentication")]` and `#[cfg(not(feature = "authentication"))]`).
   - Remove `isolated_mock_server()`.
   - Provide shared `rebase`, `stable`, `mock_get` (enforcing `assert!(!path.contains('?'))`), `mock_never`, `mock_never_any`, `assert_calls_at_least`, and `assert_calls_at_most` helpers to remove copy-paste across the phase test files.
2. Migrate `src/bin/lpcli/tests.rs` (25) and the 10 snapshot test files in three clean batches:
   - **Batch A:** `phase1_bug.rs` (31), `phase2_accessibility.rs` (24), `phase3_visual_polish.rs` (5).
   - **Batch B:** `phase1_builds.rs` (38), `phase1_read_domains.rs` (22), `phase1_queue.rs` (18).
   - **Batch C:** `phase1_git.rs` (17), `phase1_identity.rs` (16), `phase1_webhook_snap_token.rs` (38), `phase4_hardening.rs` (17).
3. Verify `INSTA_UPDATE=no cargo test` passes with **zero** snapshot diffs in both `--all-features` and `--no-default-features`.

### Phase 5: Remove `mockito`, Update Docs, Verify Offline Replay & Close #77 *(Complete — 2026-12-15)*
1. Remove `mockito = "1"` from `[dev-dependencies]` in `Cargo.toml` and regenerate `Cargo.lock` so `mockito` and any exclusive transitive dependencies are dropped.
2. Confirm `git grep mockito` returns no matches in `Cargo.toml`, `Cargo.lock`, `src/`, or `tests/`.
3. Update documentation:
   - `README.md`: document `httpmock`, `tests/fixtures/` layout, and `LPCLI_RECORD_FIXTURES=1` usage (anonymous public GETs only, review diffs before committing).
   - `AGENTS.md`: note `httpmock` and recorded-fixture conventions in the Validation section.
   - `CHANGELOG.md`: add an entry under `## [Unreleased]` summarizing completion of the `httpmock` migration and recorded-fixture replay (referencing #77).
4. Run the full verification checklist below (including `cargo audit`, offline replay check, and a live `LPCLI_RECORD_FIXTURES=1` dry-run to confirm every fixture refreshes cleanly).
5. Move this plan to `plans/completed/` and close issue #77.

## Risks & Mitigations

| Risk | Impact | Mitigation |
|---|---|---|
| **Unbounded `httpmock` mocks shadowing sequential mocks** | Unlike `mockito` (whose default `.expect(1)` auto-exhausts), an `httpmock` mock without `.up_to_n_times(n)` keeps matching forever, and `httpmock` always picks the earliest-registered matching mock. | Explicitly audit every test registering >= 2 mocks for the same `(method, path)`, add `.up_to_n_times(n)` or `.delete_async().await`, and order specific/guard mocks before broader ones. |
| **Unmatched requests returning 404 instead of 501** | `httpmock` returns HTTP 404 for unmatched requests (unlike `mockito`'s 501), which `lpcli` maps to `LpError::NotFound`, so a broken mock in a not-found test could pass by accident. | Require every test expecting `LpError::NotFound` to assert its mock's call count (`assert_async()` / `assert_calls_async(n)`). |
| **Embedded `?query` strings in `when.path(...)`** | `httpmock`'s `path()` matches path only; passing `/bugs/bugtrackers?ws.op=...` silently never matches and returns 404. | Enforce `assert!(!path.contains('?'))` inside shared helpers in `tests/support/mod.rs`, `src/test_support.rs`, and the Phase 4 CLI test helpers (plus `mock_json_get` in `tests/bug_watch_remote.rs`), and verify with `git grep` that no `.path("...?")` exists. |
| **Snapshot drift during CLI migration** | Accidental changes to mocked JSON payloads or URL redaction could alter `insta` snapshots. | Run all Phase 4 tests with `INSTA_UPDATE=no` and keep mocked JSON payloads identical to existing tests. |
| **Dead-code warnings in `tests/support/mod.rs`** | Cargo compiles `mod support;` separately for each integration test binary, flagging unused methods under `-D warnings`. | Annotate shared helper items in `tests/support/mod.rs` with `#[allow(dead_code)]` and verify `cargo clippy --all-targets -- -D warnings` in both feature modes. |
| **Parallel test races when `LPCLI_RECORD_FIXTURES=1`** | Concurrent tests writing the same fixture file could corrupt JSON. | Deduplicate per path in-process and use temp-file + atomic rename (D4). |
| **Live Launchpad schema/data churn on re-record** | Re-recording a fixture against a volatile bug/project could break hard-coded assertions. | Choose stable, historic public objects (`~launchpad`, `launchpad`, `/bugs/1`, `debbugs`), compare output against the loaded fixture JSON rather than hard-coded live values, and assert only structural invariants. |
| **Feature-gate regressions (`--no-default-features`)** | Moving helpers or imports could accidentally depend on `authentication`-gated types. | Run both `--all-features` and `--no-default-features` clippy/doc/build/test commands after every phase. |

## Verification Checklist

Run after each phase and before closing #77:

```sh
# Formatting, lint, docs, build, tests, and doctests (--all-features)
cargo fmt -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --all-features
cargo build --locked --all-targets --all-features
INSTA_UPDATE=no cargo test --locked --all-targets --all-features
cargo test --locked --doc

# Anonymous-only checks (--no-default-features)
cargo clippy --locked --no-default-features --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --no-default-features
cargo build --locked --no-default-features --all-targets
INSTA_UPDATE=no cargo test --locked --no-default-features --all-targets
cargo test --locked --no-default-features --doc

# Security audit & dependency hygiene (after Phase 5)
cargo audit
git grep -n mockito -- Cargo.toml Cargo.lock src/ tests/

# Offline replay check (no external network access; bring loopback up inside the namespace)
unshare -rn sh -c 'ip link set lo up && cargo test --locked --test raw_read_domains --test raw_bug_library --test bug_watch_remote --test raw_mutation_domains'

# Optional live fixture refresh verification (review diff before committing)
LPCLI_RECORD_FIXTURES=1 cargo test --test raw_read_domains --test raw_bug_library --test bug_watch_remote --test raw_mutation_domains
```

### Verification Record

- **Verified (2026-12-15):**
  - Full `cargo fmt -- --check`, `cargo clippy`, `RUSTDOCFLAGS="-D warnings" cargo doc`, `cargo build`, `INSTA_UPDATE=no cargo test`, and `cargo test --doc` in both `--all-features` and `--no-default-features`.
  - `cargo audit --deny warnings` (0 vulnerabilities, 357 crates), `cargo metadata --locked`, `cargo tree --locked --target all`, CI `--no-default-features` dependency guards, and ASCII filename check.
  - End-to-end live `LPCLI_RECORD_FIXTURES=1` dry-run across `raw_read_domains`, `raw_bug_library`, `bug_watch_remote`, and `raw_mutation_domains`.
- **Not Verified Here:**
  - `unshare -rn sh -c 'ip link set lo up && ...'` offline network-namespace check: the dev container does not include `ip` (`iproute2`) to bring `lo` up inside a fresh network namespace; run on a host with `iproute2` or in CI.
  - Closing GitHub issue #77: pending PR merge.
