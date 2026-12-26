//! Whether this desktop shows tray icons.
//!
//! Windows and macOS always do. On Linux the icon is handed to a "status
//! notifier" host over D-Bus, and creating it succeeds whether or not there
//! is one: GNOME has none without an extension, so a window hidden to the
//! tray there would be gone. The host is asked for each time, since an
//! extension or a panel can come and go while Shodh runs.

/// Whether a tray icon is shown now.
#[cfg(not(target_os = "linux"))]
pub fn present() -> bool {
    true
}

/// Whether a tray icon is shown now. No session bus, no watcher, no
/// registered host and no answer within [`linux::ANSWER_LIMIT`] all read as
/// "no", which only means that closing the window quits.
#[cfg(target_os = "linux")]
pub fn present() -> bool {
    linux::answer_within(linux::ANSWER_LIMIT, linux::host_registered)
}

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::mpsc;
    use std::time::Duration;

    /// The window's close waits for this at most.
    pub const ANSWER_LIMIT: Duration = Duration::from_millis(500);

    const WATCHER: &str = "org.kde.StatusNotifierWatcher";
    const WATCHER_PATH: &str = "/StatusNotifierWatcher";

    /// Runs `ask` on a thread of its own and takes its answer, or `false`
    /// when none came within `limit`.
    pub fn answer_within(limit: Duration, ask: fn() -> zbus::Result<bool>) -> bool {
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("tray-host".to_string())
            .spawn(move || {
                // Nobody listens any more after the limit.
                let _ = tx.send(ask());
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "could not look for a tray");
            return false;
        }
        match rx.recv_timeout(limit) {
            Ok(Ok(registered)) => registered,
            Ok(Err(e)) => {
                tracing::debug!(error = %e, "no tray on this desktop");
                false
            }
            Err(e) => {
                tracing::warn!(error = %e, "the desktop did not say whether it has a tray");
                false
            }
        }
    }

    /// The watcher's `IsStatusNotifierHostRegistered` property.
    pub fn host_registered() -> zbus::Result<bool> {
        let bus = zbus::blocking::Connection::session()?;
        let watcher = zbus::blocking::Proxy::new(&bus, WATCHER, WATCHER_PATH, WATCHER)?;
        watcher.get_property("IsStatusNotifierHostRegistered")
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_a_yes_in_time_counts_as_a_tray() {
            let long = Duration::from_secs(5);
            assert!(answer_within(long, || Ok(true)));
            assert!(!answer_within(long, || Ok(false)));
            assert!(!answer_within(long, || Err(zbus::Error::InvalidReply)));
            assert!(!answer_within(Duration::from_millis(20), || {
                std::thread::sleep(Duration::from_millis(400));
                Ok(true)
            }));
        }
    }
}
