//! Whether anyone can be looking at the screen: nothing is done while it is
//! locked or off. Asked only while a task runs.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use ::windows::core::{GUID, PWSTR};
use ::windows::Win32::Foundation::HANDLE;
use ::windows::Win32::System::Power::{
    PowerSettingRegisterNotification, DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, POWERBROADCAST_SETTING,
};
use ::windows::Win32::System::RemoteDesktop::{
    WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfoEx, WTSINFOEXW,
    WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
};
use ::windows::Win32::System::SystemServices::GUID_SESSION_DISPLAY_STATUS;
use ::windows::Win32::UI::WindowsAndMessaging::DEVICE_NOTIFY_CALLBACK;

/// This session's own display, a remote one too: off (0), on (1) or dimmed (2).
const DISPLAY_STATE: GUID = GUID_SESSION_DISPLAY_STATUS;
const DISPLAY_OFF: u32 = 0;
/// The system has not said yet: taken as on.
const DISPLAY_UNKNOWN: u32 = u32::MAX;

static DISPLAY: AtomicU32 = AtomicU32::new(DISPLAY_UNKNOWN);

unsafe extern "system" fn display_changed(
    _context: *const c_void,
    _kind: u32,
    setting: *const c_void,
) -> u32 {
    // SAFETY: the system passes a POWERBROADCAST_SETTING, or nothing.
    if let Some(setting) = (setting as *const POWERBROADCAST_SETTING).as_ref() {
        if setting.PowerSetting == DISPLAY_STATE && setting.DataLength >= 4 {
            let state = std::ptr::addr_of!(setting.Data).cast::<u32>();
            DISPLAY.store(state.read_unaligned(), Ordering::SeqCst);
        }
    }
    0
}

/// Asks the system, once, to say when the display goes off and on. It says how it is
/// now right away.
fn watch_display() {
    static WATCHING: OnceLock<()> = OnceLock::new();
    WATCHING.get_or_init(|| {
        // Lives as long as the program, as the registration does.
        let recipient = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(display_changed),
            Context: std::ptr::null_mut(),
        }));
        let mut registration: *mut c_void = std::ptr::null_mut();
        // SAFETY: the recipient is never freed and the out pointer is valid.
        let asked = unsafe {
            PowerSettingRegisterNotification(
                &DISPLAY_STATE,
                DEVICE_NOTIFY_CALLBACK,
                HANDLE(std::ptr::from_mut(recipient).cast()),
                &mut registration,
            )
        };
        if asked.is_err() {
            tracing::warn!(target: "shodh::desktop", code = asked.0, "the display's state is not known");
        }
    });
}

/// Whether this session is locked; `None` when the system does not say.
fn locked() -> Option<bool> {
    let mut buffer = PWSTR::null();
    let mut bytes = 0u32;
    // SAFETY: valid out pointers; the buffer is read only at the size the system gives
    // and freed once.
    unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        )
        .ok()?;
        let mut flags = None;
        if !buffer.is_null() && bytes as usize >= std::mem::size_of::<WTSINFOEXW>() {
            let info = buffer.0.cast::<WTSINFOEXW>().read_unaligned();
            if info.Level == 1 {
                flags = Some(info.Data.WTSInfoExLevel1.SessionFlags as u32);
            }
        }
        WTSFreeMemory(buffer.0.cast());
        flags.map(|flags| flags == WTS_SESSIONSTATE_LOCK)
    }
}

/// Why nobody can be watching, if so.
pub fn away() -> Option<&'static str> {
    watch_display();
    if locked() == Some(true) {
        Some("The computer is locked")
    } else if DISPLAY.load(Ordering::SeqCst) == DISPLAY_OFF {
        Some("The screen is off")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The system's own message, as it comes when the display goes off and on again.
    #[test]
    fn a_display_that_goes_off_is_noticed() {
        #[repr(C)]
        struct Message {
            setting: GUID,
            length: u32,
            state: u32,
        }
        let _one = crate::screen_context::platform::windows::tests::ONE_WINDOW
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        watch_display();
        // The system says how the display is now, on a thread of its own: once it has,
        // only this test says anything.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while DISPLAY.load(Ordering::SeqCst) == DISPLAY_UNKNOWN {
            assert!(std::time::Instant::now() < end, "the system said nothing");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let before = DISPLAY.load(Ordering::SeqCst);
        let say = |state: u32| {
            let message = Message {
                setting: DISPLAY_STATE,
                length: 4,
                state,
            };
            unsafe { display_changed(std::ptr::null(), 0, std::ptr::addr_of!(message).cast()) };
        };
        say(0);
        assert!(away().is_some(), "off");
        say(1);
        assert_ne!(away(), Some("The screen is off"));
        DISPLAY.store(before, Ordering::SeqCst);
    }
}
