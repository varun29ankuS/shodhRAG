//! The Tally connector: what the assistant can read of the books open in TallyPrime.
//!
//! `shodh_tally` speaks to Tally and does the arithmetic; this module is the assistant's
//! side of it: the tools ([`tools`]) and what they need from the app ([`TallyHost`]). The
//! design is in `docs/superpowers/specs/2026-12-24-tally-connector-design.md`.

use async_trait::async_trait;
use chrono::NaiveDate;
use shodh_tally::{Tally, TallyError};

pub mod tools;

pub use shodh_tally;

/// A company the person lets Shodh read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Allowed {
    /// Tally's own id of it ([`shodh_tally::model::Company::id`]).
    pub id: String,
    /// Its name when it was chosen.
    pub name: String,
}

/// The connected Tally, as one call sees it.
#[derive(Clone)]
pub struct Access {
    pub tally: Tally,
    /// Never empty.
    pub companies: Vec<Allowed>,
}

/// What the tools need from the app.
#[async_trait]
pub trait TallyHost: Send + Sync {
    /// Tally now; `Err` with what to tell the model when it is not connected. Read afresh
    /// for every call.
    async fn access(&self) -> Result<Access, String>;
    /// The connector's page shows the last problem, and that it is over.
    fn outcome(&self, result: Result<(), &TallyError>);
    /// Today, for a question that names no date.
    fn today(&self) -> NaiveDate {
        chrono::Local::now().date_naive()
    }
}
