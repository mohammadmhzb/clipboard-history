//! Core of Clipboard History: history rules, privacy policy, SQLite persistence, legacy migration.
//!
//! This crate is deliberately platform neutral: it knows nothing about GNOME, D-Bus or the
//! clipboard. The GNOME extension and the daemon are thin adapters around it.

pub mod error;
pub mod ids;
pub mod migration;
pub mod model;
pub mod policy;
pub mod status;
pub mod store;

pub use error::{Error, Result};
pub use model::{
    AddRequest, AddResult, CaptureReason, Entry, Limits, Settings, Status,
};
pub use status::{read_snapshot, DbSnapshot};
pub use store::{ImportReport, OpenReport, Store};

/// Version of the D-Bus payload format. Bumped only for breaking payload changes.
pub const PROTOCOL_VERSION: u32 = 1;
