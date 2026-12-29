//! Who gets the microphone: the main window's page, while a take is open.
//!
//! The user has asked for it by pressing Shodh's own microphone, so the browser engine does
//! not ask again in the page's name ("http://tauri.localhost wants to…"). The system's own
//! say stands: macOS asks once in Shodh's name, and Windows has its privacy setting.
//!
//! WebView2 would keep each answer for the page's address, which the floating chat shares: it
//! would then get the microphone without its own handler being asked ([`crate::dock_layer`]),
//! and a "Block" pressed once in an earlier version would stand for ever. So nothing is kept.

use tauri::webview::{PermissionKind, PermissionResponse};
use tauri::{Manager, Runtime, Webview};

use crate::listen_commands::ListenState;

/// The main window's answer to a permission request (`on_permission_request`).
pub fn answer<R: Runtime>(webview: Webview<R>, kind: PermissionKind) -> PermissionResponse {
    let listening = webview
        .try_state::<ListenState>()
        .is_some_and(|state| state.takes_sound());
    decide(kind, listening)
}

/// Nothing in Shodh uses the camera. The rest is as the engine has it.
fn decide(kind: PermissionKind, listening: bool) -> PermissionResponse {
    match kind {
        PermissionKind::Microphone if listening => PermissionResponse::Allow,
        PermissionKind::Microphone | PermissionKind::Camera => PermissionResponse::Deny,
        _ => PermissionResponse::Default,
    }
}

/// Keeps no answer about the microphone from here on. Once, for the main window.
#[cfg(windows)]
pub fn keep_no_answer<R: Runtime>(webview: &Webview<R>) {
    with_webview2(webview, webview2::keep_no_answer);
}

/// Forgets what an earlier version kept for the page at `url`, which is loading.
#[cfg(windows)]
pub fn forget_answer<R: Runtime>(webview: &Webview<R>, url: &tauri::Url) {
    let origin = url.origin().ascii_serialization();
    with_webview2(webview, move |platform| {
        webview2::forget_answer(platform, &origin)
    });
}

/// `run` on the UI thread. Without it an old answer may stand, and listening still works.
#[cfg(windows)]
fn with_webview2<R: Runtime>(
    webview: &Webview<R>,
    run: impl FnOnce(&tauri::webview::PlatformWebview) -> windows_core::Result<()> + Send + 'static,
) {
    let asked = webview.with_webview(move |platform| {
        if let Err(e) = run(&platform) {
            tracing::warn!("The microphone's saved answer may stand: {e}");
        }
    });
    if let Err(e) = asked {
        tracing::warn!("The microphone's saved answer may stand: {e}");
    }
}

#[cfg(windows)]
mod webview2 {
    //! Both run on the UI thread (inside `with_webview`).

    use tauri::webview::PlatformWebview;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2PermissionRequestedEventArgs3, ICoreWebView2Profile4, ICoreWebView2_13,
        COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
        COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
    };
    use webview2_com::{PermissionRequestedEventHandler, SetPermissionStateCompletedHandler};
    use windows_core::{Interface, HSTRING};

    /// Beside the handler that answers (`super::answer`).
    pub fn keep_no_answer(webview: &PlatformWebview) -> windows_core::Result<()> {
        let unsaved = PermissionRequestedEventHandler::create(Box::new(|_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
            // SAFETY: COM calls on the event's own arguments, on the UI thread.
            unsafe {
                args.PermissionKind(&mut kind)?;
                if kind == COREWEBVIEW2_PERMISSION_KIND_MICROPHONE {
                    args.cast::<ICoreWebView2PermissionRequestedEventArgs3>()?
                        .SetSavesInProfile(false)?;
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: COM calls on the webview's own UI thread; WebView2 holds its own
        // reference to the handler.
        unsafe {
            webview
                .controller()
                .CoreWebView2()?
                .add_PermissionRequested(&unsaved, &mut token)
        }
    }

    pub fn forget_answer(webview: &PlatformWebview, origin: &str) -> windows_core::Result<()> {
        let forgotten = SetPermissionStateCompletedHandler::create(Box::new(|result| {
            if let Err(e) = result {
                tracing::warn!("The microphone's saved answer stands: {e}");
            }
            Ok(())
        }));
        // SAFETY: COM calls on the webview's own UI thread; WebView2 copies the text and
        // holds its own reference to the handler.
        unsafe {
            webview
                .controller()
                .CoreWebView2()?
                .cast::<ICoreWebView2_13>()?
                .Profile()?
                .cast::<ICoreWebView2Profile4>()?
                .SetPermissionState(
                    COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
                    &HSTRING::from(origin),
                    COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
                    &forgotten,
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_microphone_is_given_only_while_a_take_is_open() {
        let given = |kind, listening| decide(kind, listening) == PermissionResponse::Allow;
        assert!(given(PermissionKind::Microphone, true));
        assert_eq!(
            decide(PermissionKind::Microphone, false),
            PermissionResponse::Deny
        );
        for listening in [true, false] {
            assert_eq!(
                decide(PermissionKind::Camera, listening),
                PermissionResponse::Deny
            );
            for kind in [
                PermissionKind::Geolocation,
                PermissionKind::ClipboardRead,
                PermissionKind::Notifications,
                PermissionKind::Other,
            ] {
                assert!(!given(kind, listening), "{kind:?}");
            }
        }
    }
}
