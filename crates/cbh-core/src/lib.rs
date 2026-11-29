//! Core of Clipboard History: history rules, privacy policy, SQLite persistence, legacy migration,
//! desktop-application preferences and shortcut validation.
//!
//! This crate is deliberately platform neutral: it knows nothing about GNOME, D-Bus, Slint or the
//! clipboard. The GNOME extension, the daemon and the desktop application are thin adapters around
//! it, which is what keeps one source of truth for business logic.
//!
//! The SQLite layer is behind the `sqlite` feature (enabled by default). The desktop application
//! turns it off and depends on this crate for shared types only, so it cannot reach the database
//! even by mistake.

pub mod error;
pub mod ids;
pub mod model;
pub mod policy;
pub mod shortcut;
pub mod ui;

#[cfg(feature = "sqlite")]
pub mod migration;
#[cfg(feature = "sqlite")]
pub mod status;
#[cfg(feature = "sqlite")]
pub mod store;

pub use error::{Error, Result};
pub use model::{
    AddRequest, AddResult, CaptureReason, Entry, Limits, Settings, Stats, Status,
};
pub use ui::{CloseAction, ThemePreference, UiSettings};

#[cfg(feature = "sqlite")]
pub use status::{read_snapshot, DbSnapshot};
#[cfg(feature = "sqlite")]
pub use store::{ImportReport, OpenReport, Store};

/// Version of the D-Bus payload format. Bumped only for breaking payload changes.
pub const PROTOCOL_VERSION: u32 = 1;
