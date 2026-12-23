//! Which data folder this instance uses.
//!
//! Normally Shodh keeps everything in the platform app data folder. When the
//! `SHODH_DATA_DIR` environment variable names an absolute folder, this
//! instance is a separate profile (a demo or tester profile): its data,
//! WebView storage and credential-store entries all live apart from the
//! normal profile, and it runs beside a normal instance instead of handing
//! over to it. Every app data path goes through [`app_data_dir`]; the
//! variable is read once, by [`init`].

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use sha2::{Digest, Sha256};
use tauri::webview::{WebviewBuilder, WebviewWindowBuilder};
use tauri::{Manager, Runtime};

/// Environment variable naming a separate profile's data folder.
pub const DATA_DIR_ENV: &str = "SHODH_DATA_DIR";

/// Credential-store service of the normal profile. Matches the Tauri bundle
/// identifier so the entries are easy to identify in the OS credential manager.
pub const BASE_KEYRING_SERVICE: &str = "com.shodh.rag-app";

/// The profile this instance runs as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// `None`: the normal profile in the platform app data folder.
    data_dir: Option<PathBuf>,
}

static NORMAL: Profile = Profile { data_dir: None };
static ACTIVE: OnceLock<Profile> = OnceLock::new();

impl Profile {
    /// The profile named by the value of [`DATA_DIR_ENV`]. Unset or empty is
    /// the normal profile. A relative path is an error: guessing what it is
    /// relative to could open a folder the user did not mean.
    pub fn from_env_value(value: Option<&OsStr>) -> Result<Self, String> {
        let Some(value) = value.filter(|v| !v.is_empty()) else {
            return Ok(NORMAL.clone());
        };
        let path = Path::new(value);
        if !path.is_absolute() {
            return Err(format!(
                "{DATA_DIR_ENV} must be an absolute folder path, got {}",
                path.display()
            ));
        }
        // Rebuilt from its components so `C:\demo\` and `C:\demo` are one profile.
        Ok(Self {
            data_dir: Some(path.components().collect()),
        })
    }

    /// The separate profile's data folder, or `None` for the normal profile.
    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    /// Whether this is a separate profile rather than the normal one.
    pub fn is_separate(&self) -> bool {
        self.data_dir.is_some()
    }

    /// Only the normal profile is single-instance: a separate profile must be
    /// able to run beside it (the single-instance lock is per app, not per
    /// folder, so it would hand the launch over to the normal instance).
    pub fn uses_single_instance(&self) -> bool {
        !self.is_separate()
    }

    /// The credential-store service holding this profile's secrets. The
    /// normal profile keeps the original name so existing keys stay readable;
    /// a separate profile gets its own, so it never reads the normal keys.
    pub fn keyring_service(&self) -> String {
        match self.data_dir.as_deref() {
            None => BASE_KEYRING_SERVICE.to_string(),
            Some(_) => format!(
                "{BASE_KEYRING_SERVICE}.profile-{}",
                hex::encode(self.folder_id())
            ),
        }
    }

    /// WebView storage folder of a separate profile (`None`: the platform
    /// default of the normal profile).
    pub fn webview_data_dir(&self) -> Option<PathBuf> {
        self.data_dir.as_deref().map(|dir| dir.join("webview"))
    }

    /// The part of the library-sharing channel's name that is this profile's, so a
    /// bridge reaches the Shodh of its own profile (`library_share.rs`).
    pub fn endpoint_id(&self) -> String {
        if self.is_separate() {
            hex::encode(self.folder_id())
        } else {
            "main".to_string()
        }
    }

    /// A stable 16-byte id of the profile folder.
    fn folder_id(&self) -> [u8; 16] {
        let mut id = [0u8; 16];
        if let Some(dir) = self.data_dir.as_deref() {
            let digest = Sha256::digest(dir.as_os_str().as_encoded_bytes());
            id.copy_from_slice(&digest[..16]);
        }
        id
    }
}

/// Read [`DATA_DIR_ENV`] once and fix this instance's profile. Call before
/// anything resolves a path.
pub fn init() -> Result<&'static Profile, String> {
    let profile = Profile::from_env_value(std::env::var_os(DATA_DIR_ENV).as_deref())?;
    Ok(ACTIVE.get_or_init(|| profile))
}

/// This instance's profile.
pub fn active() -> &'static Profile {
    ACTIVE.get().unwrap_or(&NORMAL)
}

/// The user's Documents folder. On Linux it is known only where `xdg-user-dirs`
/// set the user's folders up; without it, `~/Documents`, as that names it.
pub fn documents_dir<R: Runtime>(app: &impl Manager<R>) -> Result<PathBuf, String> {
    let found = app.path().document_dir();
    #[cfg(target_os = "linux")]
    let found = found.or_else(|_| app.path().home_dir().map(|home| home.join("Documents")));
    found.map_err(|e| format!("The Documents folder is unavailable ({e})"))
}

/// The folder all app data lives in: the separate profile's folder, else the
/// platform app data folder.
pub fn app_data_dir<R: Runtime, M: Manager<R>>(app: &M) -> tauri::Result<PathBuf> {
    match active().data_dir() {
        Some(dir) => Ok(dir.to_path_buf()),
        None => app.path().app_data_dir(),
    }
}

/// WebView2 browser flags of every Shodh window (Windows; ignored elsewhere).
/// All windows share one WebView2 environment, so they must all use the same
/// flags; [`webview_defaults`] applies them.
///
/// - wry's defaults, repeated because setting flags replaces them.
/// - `--disable-gpu`: pages are composited in software. The GPU process held
///   ~140 MB at idle (more than the page itself); Shodh draws text, SVG and
///   2D canvases (no WebGL), which software rendering handles.
/// - `--force-webrtc-ip-handling-policy=disable_non_proxied_udp`: WebRTC may
///   use no direct UDP. Shodh uses no WebRTC; an agent-built preview page
///   (creations/preview.rs) could otherwise reach STUN and TURN servers past
///   its CSP. The page itself also loses the WebRTC interfaces.
pub const WEBVIEW_BROWSER_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --disable-gpu \
     --force-webrtc-ip-handling-policy=disable_non_proxied_udp";

/// WebView2's own variable for extra browser flags (for example a DevTools
/// port when measuring the app).
pub const WEBVIEW_ARGS_ENV: &str = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS";

/// The flags passed to WebView2: [`WEBVIEW_BROWSER_ARGS`], then the
/// regional-format flag ([`regional_lang_flag`]) if any, then the value of
/// [`WEBVIEW_ARGS_ENV`], if any (last, so a flag given there wins). Which of
/// the app's flags and the variable WebView2 keeps differs between runtime
/// versions (154 keeps the variable, 153 the app's flags), so the app passes
/// both and every runtime starts the same browser.
pub fn webview_browser_args(env_value: Option<&OsStr>, lang_flag: Option<&str>) -> String {
    let mut args = WEBVIEW_BROWSER_ARGS.to_string();
    if let Some(flag) = lang_flag {
        args.push(' ');
        args.push_str(flag);
    }
    if let Some(extra) = env_value.map(|v| v.to_string_lossy()) {
        if !extra.trim().is_empty() {
            args.push(' ');
            args.push_str(extra.trim());
        }
    }
    args
}

/// This process's WebView2 flags, worked out once.
static BROWSER_ARGS: OnceLock<String> = OnceLock::new();

/// The value in `cell`, computed by `compute` the first time only.
fn once_args(cell: &OnceLock<String>, compute: impl FnOnce() -> String) -> &str {
    cell.get_or_init(compute)
}

/// The flags of every window of this process: [`webview_browser_args`] with
/// the regional-format flag and [`WEBVIEW_ARGS_ENV`], read on the first
/// call. wry creates a WebView2 environment per window on the shared data
/// folder, and WebView2 refuses one whose options differ from the running
/// browser's, so a regional format or variable changed while Shodh runs
/// must not reach a later window (a PDF export's).
pub(crate) fn process_browser_args() -> &'static str {
    once_args(&BROWSER_ARGS, || {
        let lang_flag =
            os_languages().and_then(|(ui, regional)| regional_lang_flag(&ui, &regional));
        webview_browser_args(
            std::env::var_os(WEBVIEW_ARGS_ENV).as_deref(),
            lang_flag.as_deref(),
        )
    })
}

/// Browser flags that let another program drive this window's page.
const DEBUGGING_FLAGS: [&str; 2] = ["--remote-debugging", "--remote-allow-origins"];

/// Whether `args` open the browser to another program.
fn opens_debugging(args: &str) -> bool {
    let args = args.to_lowercase();
    DEBUGGING_FLAGS.iter().any(|flag| args.contains(flag))
}

/// Whether another program can drive this process's windows through the browser's
/// debugging port or pipe: by a flag of this process ([`process_browser_args`], which
/// has [`WEBVIEW_ARGS_ENV`] in it), by WebView2's own debugger variables, or by the
/// flags WebView2 takes from the registry. What such a program types looks typed by
/// the person, so desktop control is not offered then. Worked out once: the browser
/// keeps the flags it started with.
pub(crate) fn remote_debugging() -> bool {
    static DEBUGGED: OnceLock<bool> = OnceLock::new();
    *DEBUGGED.get_or_init(|| {
        opens_debugging(process_browser_args())
            || [
                "WEBVIEW2_PIPE_FOR_SCRIPT_DEBUGGER",
                "WEBVIEW2_WAIT_FOR_SCRIPT_DEBUGGER",
            ]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
            || registry_browser_args()
                .iter()
                .any(|args| opens_debugging(args))
    })
}

/// The browser flags WebView2 takes from the registry for this program.
#[cfg(windows)]
fn registry_browser_args() -> Vec<String> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
    };
    let own: Vec<u16> = std::env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut found = Vec::new();
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for name in [w!("*"), PCWSTR(own.as_ptr())] {
            let mut text = [0u16; 2_048];
            let mut bytes = std::mem::size_of_val(&text) as u32;
            // SAFETY: the names are nul-terminated and outlive the call; the buffer goes
            // with its size in bytes.
            let read = unsafe {
                RegGetValueW(
                    root,
                    w!("Software\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments"),
                    name,
                    RRF_RT_REG_SZ,
                    None,
                    Some(text.as_mut_ptr().cast()),
                    Some(&mut bytes),
                )
            };
            if read.is_ok() {
                let units = (bytes as usize / 2).min(text.len());
                found.push(
                    String::from_utf16_lossy(&text[..units])
                        .trim_end_matches('\0')
                        .to_string(),
                );
            }
        }
    }
    found
}

#[cfg(not(windows))]
fn registry_browser_args() -> Vec<String> {
    Vec::new()
}

/// Whether `tag` is a plain locale name (`en`, `en-IN`, `zh-Hant-TW`): ASCII
/// letters, digits and hyphens, starting with a letter and not ending with a
/// hyphen. Anything else (an empty name, a Windows sort suffix such as
/// `de-DE_phoneb`, spaces) is never put on the command line.
fn is_locale_name(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 85
        && tag.starts_with(|c: char| c.is_ascii_alphabetic())
        && !tag.ends_with('-')
        && tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// `--lang=<regional format>` when the Windows regional format (dates,
/// numbers) is another region of the display language, e.g. `en-IN` or
/// `en-GB` under an `en-US` display.
///
/// wry sets WebView2's language to the display language
/// (`GetUserDefaultUILanguage`, wry 0.53 `src/webview2/mod.rs`), which the
/// browser gets as `--lang` and uses for `<input type="date">`, so the date
/// fields show `mm/dd/yyyy` to every user with an English display. No flag
/// when the format is in another language (`de-DE` under `en-US`): the flag
/// also sets the language of the context menus and of the
/// `Accept-Language` header, which would then stop following the display
/// language.
pub fn regional_lang_flag(ui_language: &str, regional_format: &str) -> Option<String> {
    let (ui, regional) = (ui_language.trim(), regional_format.trim());
    if !is_locale_name(ui) || !is_locale_name(regional) || ui.eq_ignore_ascii_case(regional) {
        return None;
    }
    let primary = |tag: &str| {
        tag.split('-')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    (primary(ui) == primary(regional)).then(|| format!("--lang={regional}"))
}

/// The user's display language and regional format, as Windows names them.
#[cfg(windows)]
fn os_languages() -> Option<(String, String)> {
    use windows::Win32::Globalization::{
        GetUserDefaultLocaleName, GetUserDefaultUILanguage, LCIDToLocaleName,
        LOCALE_ALLOW_NEUTRAL_NAMES,
    };
    /// `LOCALE_NAME_MAX_LENGTH` (winnls.h): the longest locale name with its NUL.
    const LOCALE_NAME_MAX_LENGTH: usize = 85;
    let mut ui = [0u16; LOCALE_NAME_MAX_LENGTH];
    let mut regional = [0u16; LOCALE_NAME_MAX_LENGTH];
    // SAFETY: the bindings pass each buffer with its length, so the calls
    // never write past it (a name that does not fit makes them return 0).
    // The display language is read the way wry reads it.
    let (ui_len, regional_len) = unsafe {
        let lcid = u32::from(GetUserDefaultUILanguage());
        (
            LCIDToLocaleName(lcid, Some(&mut ui[..]), LOCALE_ALLOW_NEUTRAL_NAMES),
            GetUserDefaultLocaleName(&mut regional[..]),
        )
    };
    // Each call returns the length including the terminating NUL, or 0 on failure.
    let text = |buffer: &[u16], len: i32| -> Option<String> {
        let len = usize::try_from(len)
            .ok()
            .filter(|&n| n > 1 && n <= buffer.len())?;
        Some(String::from_utf16_lossy(&buffer[..len - 1]))
    };
    Some((text(&ui[..], ui_len)?, text(&regional[..], regional_len)?))
}

#[cfg(not(windows))]
fn os_languages() -> Option<(String, String)> {
    None
}

/// Settings every window's WebView gets: [`webview_browser_args`], and for a
/// separate profile, storage inside its folder (Windows, Linux) or its own
/// data store (macOS 14+).
pub fn webview_defaults<'a, R: Runtime, M: Manager<R>>(
    builder: WebviewWindowBuilder<'a, R, M>,
) -> WebviewWindowBuilder<'a, R, M> {
    let builder = builder.additional_browser_args(process_browser_args());
    let profile = active();
    match profile.webview_data_dir() {
        Some(dir) => builder
            .data_directory(dir)
            .data_store_identifier(profile.folder_id()),
        None => builder,
    }
}

/// What a child webview in the main window shares with that window's own
/// webview: its browser arguments and, for a separate profile, its storage
/// folder (WebView2 runs one browser per data folder and refuses a second
/// environment on it with other arguments).
fn child_defaults_for(profile: &Profile) -> (String, Option<PathBuf>) {
    (
        process_browser_args().to_string(),
        profile.webview_data_dir(),
    )
}

/// [`webview_defaults`] for a child webview the app adds to the main window
/// (the floating chat over an embedded preview): the main window's own
/// environment, so it runs in main's browser process.
pub fn child_webview_defaults<R: Runtime>(builder: WebviewBuilder<R>) -> WebviewBuilder<R> {
    let profile = active();
    let (args, data_dir) = child_defaults_for(profile);
    let builder = builder.additional_browser_args(&args);
    match data_dir {
        Some(dir) => builder
            .data_directory(dir)
            .data_store_identifier(profile.folder_id()),
        None => builder,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    /// Desktop control is not offered to a window another program can type in.
    #[test]
    fn a_debugging_flag_is_noticed_wherever_it_stands() {
        assert!(!opens_debugging(&webview_browser_args(
            None,
            Some("--lang=en-IN")
        )));
        for flag in [
            "--remote-debugging-port=9339",
            "--Remote-Debugging-Port=0",
            "--remote-debugging-pipe",
            "--remote-allow-origins=*",
        ] {
            let args = webview_browser_args(Some(OsStr::new(flag)), None);
            assert!(opens_debugging(&args), "{flag}");
        }
    }

    #[test]
    fn webrtc_may_use_no_direct_udp_in_any_window() {
        let flags: Vec<&str> = WEBVIEW_BROWSER_ARGS.split(' ').collect();
        assert!(flags.contains(&"--force-webrtc-ip-handling-policy=disable_non_proxied_udp"));
        assert!(flags.contains(&"--disable-gpu"));
        assert!(!WEBVIEW_BROWSER_ARGS.contains(['\n', '\t']));
        assert!(!WEBVIEW_BROWSER_ARGS.contains("  "));
    }

    fn absolute(name: &str) -> PathBuf {
        std::env::temp_dir().join(name)
    }

    #[test]
    fn unset_or_empty_is_the_normal_profile() {
        for value in [None, Some(OsString::new())] {
            let profile = Profile::from_env_value(value.as_deref()).unwrap();
            assert_eq!(profile.data_dir(), None);
            assert!(!profile.is_separate());
            assert_eq!(profile.webview_data_dir(), None);
        }
    }

    #[test]
    fn absolute_folder_is_a_separate_profile() {
        let dir = absolute("shodh-demo");
        let profile = Profile::from_env_value(Some(dir.as_os_str())).unwrap();
        assert_eq!(profile.data_dir(), Some(dir.as_path()));
        assert_eq!(profile.webview_data_dir(), Some(dir.join("webview")));
    }

    #[test]
    fn relative_folder_is_rejected() {
        let err = Profile::from_env_value(Some(OsStr::new("demo-data"))).unwrap_err();
        assert!(err.contains(DATA_DIR_ENV), "{err}");
    }

    #[test]
    fn trailing_separator_names_the_same_profile() {
        let dir = absolute("shodh-demo");
        let mut with_slash = dir.as_os_str().to_owned();
        with_slash.push(std::path::MAIN_SEPARATOR_STR);
        let a = Profile::from_env_value(Some(dir.as_os_str())).unwrap();
        let b = Profile::from_env_value(Some(&with_slash)).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.keyring_service(), b.keyring_service());
    }

    #[test]
    fn normal_profile_keeps_the_original_vault_service() {
        assert_eq!(NORMAL.keyring_service(), "com.shodh.rag-app");
    }

    #[test]
    fn separate_profiles_get_their_own_vault_service() {
        let a = Profile::from_env_value(Some(absolute("shodh-demo-a").as_os_str())).unwrap();
        let b = Profile::from_env_value(Some(absolute("shodh-demo-b").as_os_str())).unwrap();
        let service_a = a.keyring_service();
        assert!(service_a.starts_with("com.shodh.rag-app.profile-"));
        assert_ne!(service_a, BASE_KEYRING_SERVICE);
        assert_ne!(service_a, b.keyring_service());
        // Stable across runs: the same folder always finds its keys again.
        assert_eq!(service_a, a.clone().keyring_service());
    }

    #[test]
    fn browser_flags_keep_the_apps_and_add_the_variables() {
        assert_eq!(webview_browser_args(None, None), WEBVIEW_BROWSER_ARGS);
        assert_eq!(
            webview_browser_args(Some(OsStr::new("  ")), None),
            WEBVIEW_BROWSER_ARGS
        );
        let args = webview_browser_args(Some(OsStr::new(" --remote-debugging-port=9339 ")), None);
        assert_eq!(
            args,
            format!("{WEBVIEW_BROWSER_ARGS} --remote-debugging-port=9339")
        );
    }

    #[test]
    fn every_window_gets_the_flags_worked_out_first() {
        let cell = OnceLock::new();
        let first = once_args(&cell, || format!("{WEBVIEW_BROWSER_ARGS} --lang=en-IN")).to_string();
        // The regional format changed while the app ran: a later window keeps the first flags.
        let later = once_args(&cell, || format!("{WEBVIEW_BROWSER_ARGS} --lang=en-GB"));
        assert_eq!(later, first);
        assert_eq!(later, format!("{WEBVIEW_BROWSER_ARGS} --lang=en-IN"));
    }

    #[test]
    fn the_regional_flag_sits_between_the_apps_flags_and_the_variables() {
        assert_eq!(
            webview_browser_args(None, Some("--lang=en-IN")),
            format!("{WEBVIEW_BROWSER_ARGS} --lang=en-IN")
        );
        assert_eq!(
            webview_browser_args(
                Some(OsStr::new("--remote-debugging-port=9339")),
                Some("--lang=en-IN")
            ),
            format!("{WEBVIEW_BROWSER_ARGS} --lang=en-IN --remote-debugging-port=9339")
        );
    }

    #[test]
    fn another_region_of_the_display_language_sets_the_date_language() {
        assert_eq!(
            regional_lang_flag("en-US", "en-IN").as_deref(),
            Some("--lang=en-IN")
        );
        assert_eq!(
            regional_lang_flag("en-US", "en-GB").as_deref(),
            Some("--lang=en-GB")
        );
        assert_eq!(
            regional_lang_flag("en", " en-AU ").as_deref(),
            Some("--lang=en-AU")
        );
        assert_eq!(
            regional_lang_flag("zh-Hans-CN", "zh-Hant-TW").as_deref(),
            Some("--lang=zh-Hant-TW")
        );
    }

    #[test]
    fn the_same_locale_or_another_language_adds_no_flag() {
        assert_eq!(regional_lang_flag("en-US", "en-US"), None);
        assert_eq!(regional_lang_flag("en-US", "EN-us"), None);
        // German formats under an English display: the menus would turn German.
        assert_eq!(regional_lang_flag("en-US", "de-DE"), None);
    }

    #[test]
    fn names_that_are_not_plain_locale_names_add_no_flag() {
        for bad in [
            "",
            "  ",
            "de-DE_phoneb",
            "en-IN --disable-gpu",
            "en-",
            "-IN",
            "en\u{0}IN",
            "1n-IN",
        ] {
            assert_eq!(regional_lang_flag("en-US", bad), None, "{bad:?}");
            assert_eq!(regional_lang_flag(bad, "en-IN"), None, "{bad:?}");
        }
    }

    #[test]
    fn only_the_normal_profile_is_single_instance() {
        assert!(NORMAL.uses_single_instance());
        let demo = Profile::from_env_value(Some(absolute("shodh-demo").as_os_str())).unwrap();
        assert!(!demo.uses_single_instance());
    }

    #[test]
    fn child_webviews_get_the_main_windows_environment() {
        // The normal profile: main's arguments and the platform's storage.
        assert_eq!(
            child_defaults_for(&NORMAL),
            (process_browser_args().to_string(), None)
        );
        // A separate profile: the same storage folder as its main window.
        let demo = Profile::from_env_value(Some(absolute("shodh-demo").as_os_str())).unwrap();
        let (args, dir) = child_defaults_for(&demo);
        assert_eq!(args, process_browser_args());
        assert_eq!(dir, demo.webview_data_dir());
        assert_eq!(dir, Some(absolute("shodh-demo").join("webview")));
    }
}
