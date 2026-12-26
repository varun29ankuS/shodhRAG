//! Windows: toasts with buttons, whose clicks reach Shodh from the banner and
//! from the notification centre.
//!
//! Windows tells a desktop program about a click through a COM class the
//! program registers ("toast activator"). The in-process `Activated` event is
//! not used: it is not raised for clicks in the notification centre. As
//! Microsoft's own library does (WindowsCommunityToolkit,
//! `ToastNotificationManagerCompat`), Shodh writes two keys under
//! `HKCU\Software\Classes` each time it starts, which also covers copies that
//! were installed before this existed:
//! - `CLSID\{…}\LocalServer32`: the program that has the class;
//! - `AppUserModelId\<identifier>`: the class of the app's toasts
//!   (`CustomActivator`), its name and its icon. The identifier is the one
//!   the installer gives the Start menu shortcut.
//!
//! The uninstaller removes both (`windows/installer-hooks.nsh`).
//!
//! Toasts are taken back when Shodh quits. One that a crash left starts Shodh
//! when it is clicked (through `LocalServer32`), which then does not know it
//! any more and opens the Inbox; the next start removes them all.

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use tauri::utils::platform::bundle_type;
use tauri::AppHandle;
use windows_registry::CURRENT_USER;
use windows_toast::core::{implement, Interface, Ref, Result, BOOL, GUID, HSTRING, PCWSTR};
use windows_toast::Data::Xml::Dom::XmlDocument;
use windows_toast::Win32::Foundation::{CLASS_E_NOAGGREGATION, E_POINTER};
use windows_toast::Win32::System::Com::{
    CoInitializeEx, CoRegisterClassObject, IClassFactory, IClassFactory_Impl, CLSCTX_LOCAL_SERVER,
    COINIT_MULTITHREADED, REGCLS_MULTIPLEUSE,
};
use windows_toast::Win32::UI::Notifications::{
    INotificationActivationCallback, INotificationActivationCallback_Impl,
    NOTIFICATION_USER_INPUT_DATA,
};
use windows_toast::UI::Notifications::{
    NotificationSetting, ToastNotification, ToastNotificationManager,
};

use super::toast_xml::{toast_xml, ACTIVATOR};
use super::{Allowed, Deliver, Toast};

/// [`ACTIVATOR`] as COM takes it.
const CLASS: GUID = GUID::from_u128(0x6f1c2a7e_9b54_4e0b_a3d7_58c0e4b1d92a);

/// All of Shodh's toasts are in one group, so a start can remove them at once.
const GROUP: &str = "shodh";

/// Longest wait for COM to take the class.
const REGISTER_WAIT: Duration = Duration::from_secs(10);

/// The app's icon, which Windows reads from a file.
const ICON: &[u8] = include_bytes!("../../icons/128x128.png");
const ICON_FILE: &str = "notification-icon.png";

/// Whether an installer put this program here. One run from a build folder
/// writes nothing to the registry and keeps the plain notifications.
pub fn installed() -> bool {
    bundle_type().is_some()
        || std::env::current_exe().is_ok_and(|exe| exe.with_file_name("uninstall.exe").is_file())
}

/// Shodh's toasts, under the app's identity.
pub struct Toasts {
    app_id: HSTRING,
}

impl Toasts {
    /// Registers the class and the identity, and removes what a run that
    /// crashed left. An error means clicks cannot reach Shodh.
    pub fn start(app: &AppHandle) -> std::result::Result<Self, String> {
        serve_clicks(app.clone())?;
        let id = &app.config().identifier;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let icon = crate::profile::app_data_dir(app)
            .ok()
            .map(|dir| dir.join(ICON_FILE))
            .filter(|icon| match std::fs::write(icon, ICON) {
                Ok(()) => true,
                Err(e) => {
                    tracing::debug!(target: "shodh::notify", error = %e, "the notifications' icon was not written");
                    false
                }
            });
        write_identity(id, &exe, icon.as_deref()).map_err(|e| e.to_string())?;
        let toasts = Self {
            app_id: HSTRING::from(id.as_str()),
        };
        if let Err(e) = toasts.clear() {
            tracing::debug!(target: "shodh::notify", error = %e, "older notifications were not removed");
        }
        Ok(toasts)
    }

    fn clear(&self) -> Result<()> {
        ToastNotificationManager::History()?.RemoveGroupWithId(&HSTRING::from(GROUP), &self.app_id)
    }

    fn try_show(&self, toast: &Toast<'_>) -> Result<()> {
        let content = XmlDocument::new()?;
        content.LoadXml(&HSTRING::from(toast_xml(toast)))?;
        let shown = ToastNotification::CreateToastNotification(&content)?;
        // The same tag and group replace the toast shown.
        shown.SetTag(&HSTRING::from(toast.key))?;
        shown.SetGroup(&HSTRING::from(GROUP))?;
        // After a restart of the computer no program knows it any more.
        shown.SetExpiresOnReboot(true)?;
        ToastNotificationManager::CreateToastNotifierWithId(&self.app_id)?.Show(&shown)
    }
}

impl Deliver for Toasts {
    fn show(&self, toast: &Toast<'_>) -> std::result::Result<(), String> {
        self.try_show(toast).map_err(|e| e.to_string())
    }

    fn buttons(&self) -> bool {
        true
    }

    fn withdraw(&self, keys: &[String]) {
        let history = match ToastNotificationManager::History() {
            Ok(history) => history,
            Err(e) => {
                tracing::debug!(target: "shodh::notify", error = %e, "notifications were not taken back");
                return;
            }
        };
        for key in keys {
            // One the user dismissed is not there any more: an error, and as wanted.
            if let Err(e) = history.RemoveGroupedTagWithId(
                &HSTRING::from(key.as_str()),
                &HSTRING::from(GROUP),
                &self.app_id,
            ) {
                tracing::debug!(target: "shodh::notify", error = %e, "a notification was not taken back");
            }
        }
    }

    fn allowed(&self) -> Allowed {
        let setting = ToastNotificationManager::CreateToastNotifierWithId(&self.app_id)
            .and_then(|notifier| notifier.Setting());
        match setting {
            Ok(NotificationSetting::Enabled) => Allowed::On,
            Ok(_) => Allowed::Off,
            Err(e) => {
                tracing::debug!(target: "shodh::notify", error = %e, "Windows did not say whether notifications are on");
                Allowed::Unknown
            }
        }
    }
}

/// Writes the class and the identity for the current user.
fn write_identity(id: &str, exe: &Path, icon: Option<&Path>) -> Result<()> {
    CURRENT_USER
        .create(format!(
            "Software\\Classes\\CLSID\\{{{ACTIVATOR}}}\\LocalServer32"
        ))?
        .set_string("", format!("\"{}\"", exe.display()))?;
    let identity = CURRENT_USER.create(format!("Software\\Classes\\AppUserModelId\\{id}"))?;
    identity.set_string("DisplayName", "Shodh")?;
    if let Some(icon) = icon {
        identity.set_string("IconUri", icon.display().to_string())?;
    }
    identity.set_string("CustomActivator", format!("{{{ACTIVATOR}}}"))
}

/// Registers the class on a thread of its own, which lives as long as Shodh:
/// the registration belongs to its apartment.
fn serve_clicks(app: AppHandle) -> std::result::Result<(), String> {
    let (tell, told) = mpsc::channel();
    std::thread::Builder::new()
        .name("notification-clicks".to_string())
        .spawn(move || {
            let registered = register(app);
            let failed = registered.is_err();
            // The waiter may have given up; the class then serves all the same.
            let _ = tell.send(registered);
            if failed {
                return;
            }
            loop {
                std::thread::park();
            }
        })
        .map_err(|e| e.to_string())?;
    told.recv_timeout(REGISTER_WAIT)
        .map_err(|_| "Windows did not register the class for clicks in time".to_string())?
        .map_err(|e| e.to_string())
}

fn register(app: AppHandle) -> Result<()> {
    let factory: IClassFactory = Factory { app }.into();
    // SAFETY: this thread is new, so its apartment is not chosen yet, and it
    // stays alive with the registration (see `serve_clicks`).
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        CoRegisterClassObject(&CLASS, &factory, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE)?;
    }
    Ok(())
}

/// Makes a [`Clicks`] for Windows.
#[implement(IClassFactory)]
struct Factory {
    app: AppHandle,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<'_, windows_toast::core::IUnknown>,
        iid: *const GUID,
        object: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        if iid.is_null() || object.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: not null, and COM gives a place for one pointer.
        unsafe { *object = core::ptr::null_mut() };
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let clicks: INotificationActivationCallback = Clicks {
            app: self.app.clone(),
        }
        .into();
        // SAFETY: both pointers were checked and are COM's for this call.
        unsafe { clicks.query(iid, object).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        // Shodh runs as long as the user wants it to, not as long as COM does.
        Ok(())
    }
}

/// Takes the clicks, on a thread of COM's.
#[implement(INotificationActivationCallback)]
struct Clicks {
    app: AppHandle,
}

impl INotificationActivationCallback_Impl for Clicks_Impl {
    fn Activate(
        &self,
        _app_id: &PCWSTR,
        arguments: &PCWSTR,
        _inputs: *const NOTIFICATION_USER_INPUT_DATA,
        _count: u32,
    ) -> Result<()> {
        if arguments.is_null() {
            return Ok(());
        }
        // SAFETY: not null, and a nul-terminated string of the caller's for this call.
        let text = unsafe { arguments.to_string() }.unwrap_or_default();
        super::pressed(&self.app, &text);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_class_is_the_one_in_the_registry() {
        assert_eq!(format!("{CLASS:?}"), ACTIVATOR);
    }

    /// Windows reads what Shodh writes: the content parses.
    #[test]
    fn windows_reads_the_toast() {
        let content = XmlDocument::new().unwrap();
        let xml = toast_xml(&Toast {
            key: "0123456789abcdef",
            title: "R&D \"plan\" \u{1f4c5}",
            body: "<b>\u{0}\u{1} it's due",
            actions: &[super::super::Action::Done, super::super::Action::Snooze],
        });
        content.LoadXml(&HSTRING::from(xml)).unwrap();
    }
}
