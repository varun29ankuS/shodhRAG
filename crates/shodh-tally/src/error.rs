//! What can go wrong, each with one thing to do about it.

use chrono::NaiveDate;

use crate::date::shown;

/// Why there is no answer. The words never hold anything Tally wrote.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TallyError {
    /// Nothing listens on the port: Tally is closed, its server is off, or it uses another
    /// port. From outside the three look the same.
    #[error("Nothing answers where Tally should be. Tally may be closed, its server may be off, or it uses another port.")]
    NotRunning,
    /// Something else listens there.
    #[error("Another program uses this port, not Tally.")]
    OtherProgram,
    /// Tally.ERP 9 or older.
    #[error("This is an older Tally. The connector needs TallyPrime.")]
    TooOld,
    /// Tally runs with no company open.
    #[error("No company is open in Tally.")]
    NoCompany,
    /// The company is not among the open ones; it may be closed or wait for its password.
    #[error("That company is not open in Tally. It may be closed or waiting for its password.")]
    CompanyClosed,
    /// Tally does not answer in time.
    #[error(
        "Tally is busy or shows a message that waits for an answer. Try again when it is free."
    )]
    Busy,
    /// The answer passed the size limit.
    #[error("Tally's answer is too large. Ask for a shorter period.")]
    TooLarge,
    /// The answer could not be read as Tally's.
    #[error("Tally's answer could not be read ({0}).")]
    BrokenAnswer(&'static str),
    /// Tally answered with an error of its own.
    #[error("Tally refused this request.")]
    Refused,
    /// In education mode (or an unknown mode) Tally ignores such a date without saying so.
    #[error("Tally in education mode takes only the 1st, 2nd or 31st of a month as a period's first and last day, not {}. Nearest that work: {}.", shown(*asked), near(nearest))]
    DateNotTaken {
        /// The date asked for.
        asked: NaiveDate,
        /// The nearest ones before and after it.
        nearest: Vec<NaiveDate>,
    },
    /// Tally answered for another date than asked.
    #[error("Tally answered as of {} instead of the date asked for, so its figures were not used.", shown(*used))]
    PeriodNotApplied {
        /// The date Tally used.
        used: NaiveDate,
    },
    /// Entries were made while the books were read, twice in a row.
    #[error("The books changed while Shodh was reading them. Try again in a moment.")]
    BooksMoved,
    /// What was asked cannot be asked.
    #[error("{0}")]
    BadRequest(String),
}

fn near(dates: &[NaiveDate]) -> String {
    dates
        .iter()
        .map(|d| shown(*d))
        .collect::<Vec<_>>()
        .join(" or ")
}

impl TallyError {
    /// A word for the app's page and the audit log.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotRunning => "not_running",
            Self::OtherProgram => "other_program",
            Self::TooOld => "too_old",
            Self::NoCompany => "no_company",
            Self::CompanyClosed => "company_closed",
            Self::Busy => "busy",
            Self::TooLarge => "too_large",
            Self::BrokenAnswer(_) => "broken_answer",
            Self::Refused => "refused",
            Self::DateNotTaken { .. } => "date_not_taken",
            Self::PeriodNotApplied { .. } => "period_not_applied",
            Self::BooksMoved => "books_moved",
            Self::BadRequest(_) => "bad_request",
        }
    }

    /// Whether it is about the connection, so the connector's page should show it, and not
    /// about one question.
    pub fn is_connection(&self) -> bool {
        matches!(
            self,
            Self::NotRunning
                | Self::OtherProgram
                | Self::TooOld
                | Self::NoCompany
                | Self::CompanyClosed
                | Self::Busy
                | Self::BrokenAnswer(_)
        )
    }
}
