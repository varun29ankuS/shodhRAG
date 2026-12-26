//! Where the computer is, asked of the operating system's own location service and of nobody
//! else. Each system has its file here; what is made of the answer is in [`super::found`].

use std::time::Duration;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub(super) use self::linux::system;
#[cfg(target_os = "macos")]
pub(super) use self::macos::system;
#[cfg(windows)]
pub(super) use self::windows::system;

/// How long the user has to answer the system's question.
const QUESTION_LIMIT: Duration = Duration::from_secs(120);
/// How long the system has to find the position.
const POSITION_LIMIT: Duration = Duration::from_secs(30);

/// A position as the system gave it. It has no `Debug`, so that no log can hold one.
pub(super) struct Position {
    /// In degrees, as the longitude.
    pub latitude: f64,
    pub longitude: f64,
    /// How far off it may be, in metres; below zero it is not valid.
    pub accuracy: f64,
    /// It is, or may be, only a guess from the internet address, or no measurement at all.
    pub from_address: bool,
}

/// Whether Shodh may ask where it is, as far as the system says so without a question.
///
/// GeoClue never says so: on Linux it is always [`Access::Unasked`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(super) enum Access {
    Allowed,
    /// The user said no, or location is off.
    Refused,
    /// Asking may show the system's question.
    Unasked,
}

/// What came of a look.
pub(super) enum Look {
    At(Position),
    /// The system has no position, or no such service.
    Nowhere,
    /// The user said no, or location is off.
    Refused,
    /// The question was not answered in time.
    Unanswered,
}

/// The system's location service. Both calls may wait, so not on the UI thread.
pub(super) trait Locator {
    /// Never shows a question.
    fn access(&self) -> Access;
    /// Asks for the position; the system may ask the user first.
    fn look(&self) -> Look;
}

/// The system's settings of location; none where Shodh knows no page to open.
pub(super) fn settings_url() -> Option<&'static str> {
    if cfg!(target_os = "windows") {
        Some("ms-settings:privacy-location")
    } else if cfg!(target_os = "macos") {
        Some("x-apple.systempreferences:com.apple.preference.security?Privacy_LocationServices")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_page_is_the_systems_own() {
        match settings_url() {
            Some(url) => assert!(
                url.starts_with("ms-settings:") || url.starts_with("x-apple.systempreferences:")
            ),
            None => assert!(cfg!(target_os = "linux")),
        }
    }
}
