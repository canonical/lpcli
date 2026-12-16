//! # lpcli – Launchpad CLI library
//!
//! `lpcli` is an async Rust library that provides idiomatic, type-safe wrappers
//! around the [Launchpad.net REST API](https://api.launchpad.net/devel.html).
//!
//! ## Modules
//!
//! | Module | Description |
//! |--------|-------------|
//! | `access_tokens` | Personal access token issuance, listing, and revocation *(requires `authentication`)* |
//! | `auth` | OAuth 1.0a authentication and credential management *(requires `authentication`)* |
//! | [`bugs`] | Bug tracking operations |
//! | [`client`] | Low-level HTTP client for the Launchpad API |
//! | [`cves`] | CVE lookup and bug-CVE links |
//! | [`download`] | Authenticated and public file download utilities |
//! | [`error`] | Error types (`LpError`, `ErrorKind`, `Result`) |
//! | [`git`] | Git repositories, refs, merge proposals, and review comments |
//! | `hardware_key` | USB FIDO2 security-key (CTAP2) support *(requires `authentication`)* |
//! | `hardware_tokens` | Hardware-bound OAuth tokens backed by a FIDO2 security key *(requires `authentication`)* |
//! | [`packages`] | Source packages, PPAs, builds, changelogs, and distribution series |
//! | [`people`] | Person and team queries |
//! | [`projects`] | Project, series, release, and milestone queries |
//! | [`questions`] | Answers / support questions and messages |
//! | [`queue`] | Primary archive and PPA package upload queues |
//! | [`snaps`] | Snap recipes and pending/completed builds |
//! | [`specifications`] | Blueprints / specifications |
//! | [`status`] | Server connectivity and local authentication status checks |
//! | [`time`] | Timestamp formatting and parsing helpers |
//! | [`translations`] | Translation import queues and templates |
//! | [`webhooks`] | Webhook management and delivery logs |
//!
//! The default `authentication` feature provides the `auth`, `hardware_tokens`,
//! `hardware_key`, and `access_tokens` modules, as well as authenticated and
//! mutation APIs across the library and CLI. Consumers who only access public
//! Launchpad data can disable default features (`default-features = false`) to
//! omit the OAuth, keyring, and hardware-token dependencies while retaining
//! public read APIs and an anonymous-only `lpcli` CLI.
//!
//! ## Quick start
//!
//! ```no_run
//! use lpcli::{bugs, client::LaunchpadClient};
//!
//! #[tokio::main]
//! async fn main() -> lpcli::error::Result<()> {
//!     let lp = LaunchpadClient::anonymous();
//!     let bug = bugs::get_bug(&lp, 1).await?;
//!     println!("Bug #{}: {}", bug.id, bug.title);
//!     Ok(())
//! }
//! ```

#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
pub mod access_tokens;
#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
pub mod auth;
pub mod bugs;
pub mod client;
pub mod cves;
pub mod download;
pub mod error;
pub mod git;
#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
pub mod hardware_key;
#[cfg(feature = "authentication")]
#[cfg_attr(docsrs, doc(cfg(feature = "authentication")))]
pub mod hardware_tokens;
pub mod packages;
pub mod people;
pub mod projects;
pub mod questions;
pub mod queue;
pub mod snaps;
pub mod specifications;
pub mod status;
#[cfg(test)]
pub(crate) mod test_support;
pub mod time;
pub mod translations;
pub mod webhooks;
