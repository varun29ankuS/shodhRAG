//! Reading the books open in TallyPrime on this computer.
//!
//! Tally answers XML over HTTP on a local port. This crate knows nothing of Shodh:
//!
//! - [`request`]: every question that can be put to Tally. They are all exports; an import
//!   has no representation.
//! - [`client`]: one request at a time, bounded, to this computer only.
//! - [`xml`]: Tally's answers are not quite XML and hold other people's text; they are read
//!   row by row with limits.
//! - [`model`]: the rows as types.
//! - [`session`]: a consistent look at one company, and the short cache.
//! - [`books`]: sums, signs and ageing, in exact decimals.
//!
//! **Signs.** Tally writes a debit as a negative amount. Amounts keep that sign everywhere
//! here; [`amount::dr_cr`] writes them for people.
//!
//! The design, and which shapes come from Tally's documentation, is in
//! `docs/superpowers/specs/2026-12-24-tally-connector-design.md`.

pub mod amount;
pub mod books;
pub mod client;
pub mod date;
pub mod error;
pub mod model;
pub mod request;
pub mod session;
pub mod xml;

pub use error::TallyError;
pub use rust_decimal::Decimal;
pub use session::{Reading, Tally};

/// The port Tally's server listens on unless it was changed.
pub const DEFAULT_PORT: u16 = 9000;
