//! The calendar connector: another calendar read through its private iCal address
//! (Google Calendar, Outlook.com, iCloud, Zoho and anything else that gives one).
//! Read-only: the only request ever made is a GET of that address.
//!
//! - [`address`]: the address. Whoever has it can read the calendar, so it is a secret.
//! - [`feed`]: fetching it, politely (ETag, Last-Modified) and safely (HTTPS, public
//!   addresses, limits), with errors that never contain the address.
//! - [`parse`]: the iCalendar text as series of events. `calcard` does the parsing: it is
//!   maintained, tolerant of real files and knows Windows zone names.
//! - [`zone`]: what a time in the file means, including zones the file defines itself.
//! - [`expand`]: which occurrences fall in a window. `rrule` steps through a rule; the rest
//!   (moved and cancelled occurrences, clock changes, limits) is here because `calcard`'s
//!   own expansion matches a moved occurrence without looking at the event's UID and
//!   shares one limit between every event of the file.
//! - [`feeds`]: the copies held on this computer, and when they are fetched again.
//! - [`agenda`]: occurrences in the reader's own local time, for the calendar and the
//!   assistant.
//!
//! Everything a feed says is outside text: the app fences it before a model sees it.

pub mod address;
pub mod agenda;
pub mod expand;
pub mod feed;
pub mod feeds;
pub mod parse;
pub mod zone;

#[cfg(test)]
mod feeds_tests;
#[cfg(test)]
mod tests;
