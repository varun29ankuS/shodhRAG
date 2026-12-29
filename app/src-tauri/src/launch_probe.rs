//! The launch test's check of the embedded preview, in the binary testers get.
//!
//! It runs only when both are true: `SHODH_LAUNCH_PROBE=embedded-preview`, and
//! the instance is a separate profile (`SHODH_DATA_DIR` names its own folder),
//! so a user's normal profile and real data never run it ([`probe_requested`]).
//! Once the main window is ready it:
//! 1. makes a sample creation (a solid red page) in that profile;
//! 2. embeds its preview through the same code as `creation_preview_embed`,
//!    places it with a fixed rectangle, and publishes a chat snapshot so the
//!    floating chat draws over the page's bottom-right corner;
//! 3. checks, on Windows and macOS, which webview is under four points: where
//!    the chat covers the page (the chat), just left of the chat's box (the
//!    page: the chat's webview is only as large as its box), the page alone
//!    (the page) and above it (the app); and logs the screen points, which
//!    the launch job reads the screen's pixels at;
//! 4. waits for the job to say it took its screenshot, then reports the pane
//!    gone, as leaving Artifacts does, and checks both layers hid; then turns
//!    library sharing on, asks for the library as another app does, through
//!    this same program, and turns it off ([`library_bridge`]);
//! 5. then, through the main window's own frontend ([`creator_finish`]): a
//!    Creator build's moves as the assistant sends them (the page opening in
//!    Artifacts, then the design check Creator runs before finishing, a real
//!    one of the sample page). The page must come back and stay shown, with
//!    no pane opened over it. Then the user opens the check's findings: they
//!    dock beside the page, which narrows and stays on top where it is, and
//!    the job reads the pixels of both;
//! 6. last, and only when `SHODH_LAUNCH_PROBE_TOUR=views` is set too
//!    ([`views_tour`]): every view of the app, in each theme, opened by the
//!    main window's frontend, each waiting for the job's screenshot of it.
//!    The pictures are for people to review. What is checked is the text: the
//!    window measures every text it draws in each view ([`launch_probe_text_fit`]),
//!    and one that is cut off or spills out of its box fails the probe, after
//!    the last picture, with every such text logged; so does a sidebar that shows
//!    fewer than [`MIN_CHAT_ROWS`] chats whole. After the views, a scene: Ask with
//!    a sample conversation open and the sidebar folded ([`TOUR_SCENES`]), for the
//!    reading column, its wide blocks and the question rail.
//!
//! Each fact is one `Launch probe:` log line, then `Launch probe: PASS` or
//! `Launch probe: FAIL <what>`.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use shodh_rag::harness::events::NavigationTarget;
use tauri::{AppHandle, Emitter, Listener, LogicalPosition, LogicalSize, Manager};

use crate::conversation_commands::{ConversationMessage, ConversationStore, TurnWrite};
use crate::creations::preview_embed::{self, CssRect, Placement, Visibility};
use crate::creations::preview_window::{Place, PREVIEW_EVENT};
use crate::creations::CreationStore;
use crate::profile::Profile;

/// The variable naming the probe to run.
pub const PROBE_ENV: &str = "SHODH_LAUNCH_PROBE";
/// The one probe there is.
pub const EMBEDDED_PREVIEW: &str = "embedded-preview";
/// The file the launch job writes into the profile's folder once it has its
/// screenshot; the probe then hides the layers.
pub const CAPTURED_FILE: &str = "launch-probe-captured";

/// The sample page: solid red, so the job can tell it from the app and the chat.
const PAGE: &str = include_str!("../tests/fixtures/launch_probe.html");

/// The main window's size during the probe (logical), small enough for a
/// runner's screen, so every point is on it.
const WINDOW: (f64, f64) = (1000.0, 700.0);
/// The pane's rectangle the probe reports (CSS pixels of the main page).
const PANE: CssRect = CssRect {
    x: 40.0,
    y: 120.0,
    width: 640.0,
    height: 420.0,
};

static STARTED: AtomicBool = AtomicBool::new(false);
static LOADED: AtomicBool = AtomicBool::new(false);

/// The main window's measure of the text in one view of the tour.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TextFit {
    view: String,
    theme: String,
    /// The page's size when it was measured (CSS pixels).
    width: u32,
    height: u32,
    /// How many texts do not fit.
    count: u32,
    /// One line for each (the first [`MAX_CLIPPED_LINES`]).
    clipped: Vec<String>,
    /// The sidebar's chat rows.
    chats: ChatRoom,
}

/// The chat rows the sidebar draws, and how many of them are whole on screen
/// (`features/launch/chatRoom.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
pub struct ChatRoom {
    pub listed: u32,
    pub whole: u32,
}

/// The fewest chat rows the sidebar must show whole in each view of the app,
/// or all of them when fewer are listed: a short window keeps room for the chats.
pub const MIN_CHAT_ROWS: u32 = 3;

/// Whether the sidebar's chats have room: at least one is listed, and the first
/// [`MIN_CHAT_ROWS`] (or all, when fewer) are whole on screen.
pub fn chats_have_room(chats: ChatRoom) -> bool {
    chats.listed > 0 && chats.whole >= MIN_CHAT_ROWS.min(chats.listed)
}

/// The measures the window has reported, in the order it reported them.
static TEXT_FITS: Mutex<Vec<TextFit>> = Mutex::new(Vec::new());
/// The most lines kept of one view's measure, and the most of one line
/// (`features/launch/textFit.ts` sends no more).
const MAX_CLIPPED_LINES: usize = 60;
const MAX_CLIPPED_LINE_CHARS: usize = 400;

/// The main window's answer to the tour's `measure`: the text of the view it
/// shows that does not fit its box, and the sidebar's chat rows
/// (`features/launch/chatRoom.ts`). Kept only while the probe runs; any other
/// instance drops it.
#[tauri::command]
pub fn launch_probe_text_fit(
    view: String,
    theme: String,
    width: u32,
    height: u32,
    count: u32,
    clipped: Vec<String>,
    chats: ChatRoom,
) {
    if !STARTED.load(Ordering::SeqCst) {
        return;
    }
    let toured = TOUR_VIEWS.contains(&view.as_str()) || TOUR_SCENES.contains(&view.as_str());
    let known = toured && TOUR_THEMES.contains(&theme.as_str());
    if !known {
        return;
    }
    let clipped = clipped
        .into_iter()
        .take(MAX_CLIPPED_LINES)
        .map(|line| line.chars().take(MAX_CLIPPED_LINE_CHARS).collect())
        .collect();
    TEXT_FITS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(TextFit {
            view,
            theme,
            width,
            height,
            count,
            clipped,
            chats,
        });
}

/// The measure the window reported of `view` in `theme`, once it has.
fn text_fit_of(view: &str, theme: &str) -> Option<TextFit> {
    TEXT_FITS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .rev()
        .find(|fit| fit.view == view && fit.theme == theme)
        .cloned()
}

/// Whether this instance runs the probe: by name, and only on a separate profile.
pub fn probe_requested(env_value: Option<&OsStr>, profile: &Profile) -> bool {
    profile.is_separate() && env_value == Some(OsStr::new(EMBEDDED_PREVIEW))
}

/// Whether this app was started as the probe: work that starts by itself stays out of its
/// scenes.
pub fn requested() -> bool {
    probe_requested(
        std::env::var_os(PROBE_ENV).as_deref(),
        crate::profile::active(),
    )
}

/// Called when the main window reports ready.
pub fn start(app: &AppHandle) {
    if !requested() || STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tracing::info!("Launch probe: start");
        match run(&app).await {
            Ok(()) => tracing::info!("Launch probe: PASS"),
            Err(e) => tracing::error!("Launch probe: FAIL {e}"),
        }
    });
}

async fn wait_for(what: &str, seconds: u64, done: impl Fn() -> bool) -> Result<(), String> {
    for _ in 0..(seconds * 10) {
        if done() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(format!("{what} did not happen within {seconds} s"))
}

/// A chat snapshot as the main window publishes one (`lib/dockProtocol.ts`):
/// the open panel of a conversation with nothing in it yet.
fn snapshot() -> serde_json::Value {
    serde_json::json!({
        "v": 1,
        "conversationId": null,
        "title": "Launch probe",
        "lastUser": null,
        "transcript": null,
        "trimmed": false,
        "runtime": {
            "status": null,
            "statusError": null,
            "installed": null,
            "installing": false,
            "progress": null,
            "installError": null,
            "installOffline": false,
            "justInstalled": null,
            "installedAt": null
        },
        "isStreaming": false,
        "busyElsewhere": false,
        "sideRunLabel": null,
        "readOnlyConnector": null,
        "draft": "",
        "dictating": "idle",
        "voiceSupported": false,
        "converses": false,
        "conversation": null,
        "speaking": false,
        "saying": false,
        "open": true,
        "unread": 0,
        "theme": "dark",
        "work": "research",
        "permission": "ask",
        "codeAvailable": false,
        "model": { "label": "Launch probe", "ready": false, "dot": "grey", "choices": [] },
        "sendKey": "enter"
    })
}

/// The points checked, in logical pixels of the main window's content area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Points {
    /// Where the chat covers the page.
    pub overlap: (f64, f64),
    /// Just left of the chat's box, on the page.
    pub outside: (f64, f64),
    /// On the page alone.
    pub preview: (f64, f64),
    /// Above the page, on the app.
    pub main: (f64, f64),
}

/// The points for a page at `preview` and the chat at `dock`, or why they cannot
/// be chosen (the chat does not cover the page's corner, or leaves no room
/// beside it).
pub fn points(preview: CssRect, dock: CssRect) -> Result<Points, String> {
    let right = (preview.x + preview.width).min(dock.x + dock.width);
    let bottom = (preview.y + preview.height).min(dock.y + dock.height);
    let left = preview.x.max(dock.x);
    let top = preview.y.max(dock.y);
    if right - left < 30.0 || bottom - top < 60.0 {
        return Err(format!(
            "the chat {dock:?} does not cover the page {preview:?} enough to check"
        ));
    }
    // Low in the overlap, clear of a system dialog in the screen's middle.
    let y = bottom - 40.0;
    let outside = (dock.x - 4.0, y);
    if outside.0 <= preview.x + 4.0 {
        return Err("no page is left of the chat's box".to_string());
    }
    Ok(Points {
        overlap: (right - 20.0, y),
        outside,
        preview: (preview.x + 160.0, preview.y + 130.0),
        main: (preview.x + 260.0, (preview.y - 40.0).max(1.0)),
    })
}

async fn run(app: &AppHandle) -> Result<(), String> {
    let window = crate::background::main_window(app).ok_or_else(|| "no main window".to_string())?;
    window
        .set_size(LogicalSize::new(WINDOW.0, WINDOW.1))
        .and_then(|()| window.set_position(LogicalPosition::new(0.0, 0.0)))
        .map_err(|e| format!("the main window could not be placed: {e}"))?;

    // A real creation in the profile's folder, served through the preview scheme.
    let data_dir = crate::profile::app_data_dir(app).map_err(|e| format!("data dir: {e}"))?;
    let root = crate::creation_commands::root(app).map_err(|e| format!("creations root: {e}"))?;
    let store = CreationStore::in_dir(&data_dir);
    let creation = store
        .prepare(
            &root,
            "launch-probe",
            "Launch probe",
            &chrono::Utc::now().to_rfc3339(),
        )
        .map_err(|e| format!("the sample creation: {e}"))?;
    std::fs::write(Path::new(&creation.folder).join("index.html"), PAGE)
        .map_err(|e| format!("the sample page: {e}"))?;

    let main = crate::background::main_webview(app).ok_or("no main webview")?;
    main.listen(PREVIEW_EVENT, |event| {
        if event.payload().contains("\"loaded\"") {
            LOADED.store(true, Ordering::SeqCst);
        }
    });
    // What the chat shows, sent first: the dock page asks for it when it is up.
    crate::dock_layer::relay_snapshot(app, crate::background::MAIN_WINDOW, snapshot())?;
    let info = crate::creation_commands::show_preview(
        app,
        &creation.id,
        None,
        false,
        true,
        Place::Embedded,
    )
    .await
    .map_err(|e| format!("embedding: {e:?}"))?;
    let label = info.label;
    preview_embed::place(
        app,
        &label,
        Placement {
            rect: Some(PANE),
            covered: false,
            right_inset: 0.0,
        },
    )?;
    let (current, visibility) = preview_embed::current();
    let shown =
        current.as_deref() == Some(label.as_str()) && matches!(visibility, Visibility::Shown(_));
    tracing::info!("Launch probe: preview embedded label={label} shown={shown}");
    let Visibility::Shown(preview) = visibility else {
        return Err("the placed preview is not shown".to_string());
    };

    wait_for("the page's first load", 30, || {
        LOADED.load(Ordering::SeqCst)
    })
    .await
    .map_err(|e| {
        let known = crate::creations::preview_window::has_loaded(&label);
        format!("{e} (its load was heard: {known})")
    })?;
    wait_for("the chat's first size report", 30, crate::dock_layer::sized).await?;
    // The size report moved the chat; let both paint.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let dock = crate::dock_layer::shown_at().ok_or("the chat is not up over the page")?;
    tracing::info!("Launch probe: page at {preview:?}, chat at {dock:?}");
    let at = points(preview, dock)?;

    let hits = hit_test(app, &window, &label, at).await?;
    tracing::info!(
        "Launch probe: hit-test overlap={} outside={} preview={} main={}",
        hits[0],
        hits[1],
        hits[2],
        hits[3]
    );

    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let inner = window.inner_position().map_err(|e| e.to_string())?;
    let screen = |p: (f64, f64)| {
        (
            inner.x + (p.0 * scale).round() as i32,
            inner.y + (p.1 * scale).round() as i32,
        )
    };
    tracing::info!(
        "Launch probe: screen points overlap={:?} outside={:?} preview={:?} main={:?} scale={scale}",
        screen(at.overlap),
        screen(at.outside),
        screen(at.preview),
        screen(at.main)
    );
    let expected = ["dock", "preview", "preview", "main"];
    if hits != expected {
        return Err(format!(
            "under the overlap, beside the chat, on the page and above it: {hits:?}, expected {expected:?}"
        ));
    }

    // The job takes its screenshot, then says so.
    let captured: PathBuf = data_dir.join(CAPTURED_FILE);
    wait_for("the launch job's screenshot", 90, || captured.exists()).await?;

    // Leaving Artifacts: the pane reports itself gone.
    preview_embed::place(
        app,
        &label,
        Placement {
            rect: None,
            covered: true,
            right_inset: 0.0,
        },
    )?;
    let hidden = matches!(preview_embed::current().1, Visibility::Hidden);
    let dock_hidden = crate::dock_layer::shown_at().is_none();
    tracing::info!("Launch probe: preview hidden={hidden} chat hidden={dock_hidden}");
    if !hidden || !dock_hidden {
        return Err("a layer stayed up after the pane went".to_string());
    }

    library_bridge(app, &data_dir).await?;

    creator_finish(app, &window, &data_dir, &creation).await?;

    if tour_requested(std::env::var_os(TOUR_ENV).as_deref()) {
        views_tour(app, &data_dir).await?;
    }
    Ok(())
}

/// The variable asking the probe to end with the views tour.
pub const TOUR_ENV: &str = "SHODH_LAUNCH_PROBE_TOUR";
/// The one tour there is.
pub const TOUR_VIEWS_NAME: &str = "views";
/// Every view of the app, in the sidebar's order (`app/src/lib/viewTabs.ts`,
/// which `app/tests/launchTour.test.ts` keeps this equal to).
pub const TOUR_VIEWS: &[&str] = &[
    "ask",
    "artifacts",
    "library",
    "workspaces",
    "connectors",
    "tasks",
    "automations",
    "activity",
    "settings",
];
/// After the views, scenes of one view each, with the sidebar folded so the
/// reading column has room on the runner's small screen
/// (`features/launch/LaunchProbeHost.tsx`): `conversation` is Ask with the sample
/// conversation open ([`SAMPLE_CONVERSATION_ID`]), for the column, its wide blocks
/// and the question rail; each `run-*` is the sample agent run ([`SAMPLE_RUN`]) at
/// one of its states, for the run view: its plan, its progress, the answer Shodh closed
/// during (stopped, with Continue), its summary. `build-card` is the build offer under an
/// answer in Ask. `settings-background` is Settings at its Background part (when scheduled
/// work runs), `settings-review` Settings at its Daily review part, with the model's help on
/// ([`set_sample_help`], for that scene only), `settings-personality` Settings at its
/// Personality part, filled in ([`set_sample_personality`]), and `settings-screen` Settings at its Screen part (the screen shortcut, off
/// as on a new profile). `settings-control` is Settings at its Desktop control part, on with
/// two apps always allowed ([`set_sample_control`], for that scene only), and
/// `control-working` a chat while Shodh works in an app. The `own-api-*` scenes are Settings → Model's "Your own API" cards: an own
/// server connected over plain http with its models ([`OWN_API_CONNECTED_SCENE`], seeded for
/// that scene only), Sarvam's setup, and an http address with a host name refused.
/// `sign-in-antigravity` is the subscription sign-ins with Google Antigravity's row, and
/// `sign-in-antigravity-warning` the warning its "Sign in" shows before any sign-in opens
/// (the tour never continues past it). The `built-in-model*` scenes ([`BUILT_IN_SCENES`]) are
/// the built-in model's card at each step: offered, downloading, starting, ready and failed,
/// from a sample status, so nothing is downloaded. `inbox-sign-in-removed` is the Inbox open on the notice
/// the launch posted: the launch job starts the profile with a settings file as 0.0.11 left it
/// for a person answering with GitHub Copilot, so the real move off the removed sign-in runs.
/// The [`LIBRARY_SHARING_SCENES`] are Settings' Library sharing card.
/// `code-map` is a Code conversation of the sample project
/// ([`CODE_CONVERSATION_ID`]) with its code map's details open, which say when the nightly
/// refresh last ran. `task-sheet` is the sample task opened ([`SAMPLE_TASK_ID`]). The issue
/// scenes ([`ISSUE_SCENES`]) are Tasks' issue views on the sample issues
/// ([`write_sample_issues`]): My issues grouped by priority with a filter chip, the board,
/// an issue's page, the projects list, a project's page, the status popover `S` opens, the
/// command palette's issue commands, the workspace's issue key, and Shodh's issues empty.
/// `chat-suggestions` is the suggestion conversation ([`SUGGEST_CONVERSATION_ID`]) at its
/// last answer's cards: a task saved, a decision, and a fact from a document;
/// `chat-suggestion-edit` is the earlier answer's task card in its edit row, as Edit opens
/// it; `issue-provenance` is the saved task's page, which says it was suggested in chat
/// and names the passage it cited ([`write_sample_suggestions`]). The daily review's scenes
/// ([`set_sample_review`]) are its strip in My issues with a row of each rule a sample issue
/// can fire, the same with a model's help, the strip with nothing to suggest, the Inbox on its item, and the History of an
/// issue it changed ([`REVIEWED_ISSUE_ID`]). `inbox-brief` is the Inbox on a sample morning
/// brief with a line under its counts ([`crate::notices::sample`]). The `TODAY_SCENES` are a
/// new chat with its Today block: rows from the sample issues, suggestions, a stopped answer
/// ([`write_sample_stopped`]) and new files ([`set_sample_files`]); then the offer of a new
/// install, to watch a folder. The email scenes
/// ([`EMAIL_SCENES`] and [`EMAIL_SEND_SCENE`]) are the Gmail page and the prompt before a
/// message is sent, from samples ([`sample_email`]).
pub const TOUR_SCENES: &[&str] = &[
    "conversation",
    "run-plan",
    "run-progress",
    "run-stopped",
    "run-summary",
    "build-card",
    "control-working",
    "settings-background",
    "settings-review",
    "settings-personality",
    "settings-screen",
    "settings-control",
    "own-api-connected",
    "own-api-sarvam",
    "own-api-refused",
    "sign-in-antigravity",
    "sign-in-antigravity-warning",
    "built-in-model",
    "built-in-model-downloading",
    "built-in-model-starting",
    "built-in-model-preparing",
    "built-in-model-ready",
    "built-in-model-failed",
    "inbox-sign-in-removed",
    "library-sharing",
    "library-sharing-connect",
    "code-map",
    "task-sheet",
    "issues-my",
    "issues-board",
    "issue-page",
    "projects-list",
    "project-page",
    "issue-status-popover",
    "issues-palette",
    "workspace-issue-key",
    "issues-shodh-empty",
    "chat-suggestions",
    "chat-suggestion-edit",
    "issue-provenance",
    "review-strip",
    "review-strip-model",
    "review-empty",
    "inbox-review",
    "issue-history-review",
    "inbox-brief",
    "today-block",
    "today-empty",
    "email-setup",
    "email-refused",
    "email-connected",
    "email-tiles",
    "email-send",
    "connector-calendar-setup",
    "connector-calendar",
    "connector-calendar-error",
    "connector-zotero-setup",
    "connector-zotero",
    "connector-zotero-error",
    "tally-setup",
    "tally-refused",
    "tally-connected",
    "tally-tiles",
];
/// The connector scenes: a connector's page set up, linked and in trouble, from a sample
/// status (`connectors::samples`), so no account is needed.
pub const CONNECTOR_SCENES: &[&str] = &[
    "connector-calendar-setup",
    "connector-calendar",
    "connector-calendar-error",
    "connector-zotero-setup",
    "connector-zotero",
    "connector-zotero-error",
];
/// The start screen's scenes: a new chat, with the sidebar shown.
#[cfg(test)]
pub const TODAY_SCENES: &[&str] = &["today-block", "today-empty"];
/// The chat whose answer Shodh closed during, which `today-block` offers to continue.
const STOPPED_CONVERSATION_ID: &str = "launch-probe-stopped";
const STOPPED_TITLE: &str = "Vector DB comparison";
/// The `build-card` scene's conversation: a request to build a page, answered in Ask,
/// under which the app offers to build it in Creator (finding K).
pub const BUILD_CONVERSATION_ID: &str = "launch-probe-build";
/// The `task-sheet` scene's task, with its id and History.
pub const SAMPLE_TASK_ID: &str = "launch-probe-task";
/// The sample project of the `code-map` scene: a workspace whose one folder is a small
/// project the tour writes into the profile, and a Code conversation in it.
pub const CODE_WORKSPACE_ID: &str = "ws-launch-probe-code";
pub const CODE_CONVERSATION_ID: &str = "launch-probe-code-conversation";
/// The issue scenes: Tasks' issue views, with the sidebar shown.
pub const ISSUE_SCENES: &[&str] = &[
    "issues-my",
    "issues-board",
    "issue-page",
    "projects-list",
    "project-page",
    "issue-status-popover",
    "issues-palette",
    "workspace-issue-key",
    "issues-shodh-empty",
    "issue-provenance",
    "review-strip",
    "review-strip-model",
    "review-empty",
    "issue-history-review",
];
/// The suggestion scenes' conversation: two answers with Shodh's suggestions under them.
pub const SUGGEST_CONVERSATION_ID: &str = "launch-probe-suggest";
/// The suggestion scenes: Ask on [`SUGGEST_CONVERSATION_ID`].
pub const SUGGEST_SCENES: &[&str] = &["chat-suggestions", "chat-suggestion-edit"];
/// The suggestion the tour saves, as the user's Save saves it: the last answer's task.
const SAMPLE_SUGGESTION: (&str, &str, &str, u32) =
    ("launch-probe-suggest-a2", "run-suggest-2", "suggest-1", 0);
/// The `issue-provenance` scene's task: [`SAMPLE_SUGGESTION`] saved
/// (`proposal_commands::proposal_task_id`; `features/launch/LaunchProbeHost.tsx` opens it).
pub const SAMPLE_SUGGESTED_TASK_ID: &str = "prop-28b6958f37239847";
/// The tour's scenes besides the issue scenes that show no conversation.
const SCENES_WITHOUT_CONVERSATION: &[&str] = &[
    "settings-background",
    "settings-review",
    "settings-personality",
    "settings-screen",
    "settings-control",
    "own-api-connected",
    "own-api-sarvam",
    "own-api-refused",
    "sign-in-antigravity",
    "sign-in-antigravity-warning",
    "built-in-model",
    "built-in-model-downloading",
    "built-in-model-starting",
    "built-in-model-preparing",
    "built-in-model-ready",
    "built-in-model-failed",
    "inbox-sign-in-removed",
    "library-sharing",
    "library-sharing-connect",
    "task-sheet",
    "inbox-review",
    "inbox-brief",
    "today-block",
    "today-empty",
];
/// Settings → Tools & connections at its Library sharing card: on, with the sample project
/// shared and an app that connected; then with how to connect Claude Code. Sharing is on
/// while each is shown, and only then ([`set_sample_sharing`]).
pub const LIBRARY_SHARING_SCENES: &[&str] = &["library-sharing", "library-sharing-connect"];
/// The built-in model scenes: Settings → Model at the card, in each of its states
/// (`builtin_model_commands::sample_status`).
pub const BUILT_IN_SCENES: &[&str] = &[
    "built-in-model",
    "built-in-model-downloading",
    "built-in-model-starting",
    "built-in-model-preparing",
    "built-in-model-ready",
    "built-in-model-failed",
];
/// The scene that shows an own server connected: its endpoint is in the settings while
/// that scene is shown, and only then ([`set_sample_endpoint`]).
pub const OWN_API_CONNECTED_SCENE: &str = "own-api-connected";

/// The email scenes in Connectors, from a sample mailbox ([`sample_email`]): the Gmail page
/// at its app password step, at a refused sign-in and connected, then the tiles.
pub const EMAIL_SCENES: &[&str] = &[
    "email-setup",
    "email-refused",
    "email-connected",
    "email-tiles",
];
/// Ask on the sample conversation with the prompt that shows a message before it is sent.
pub const EMAIL_SEND_SCENE: &str = "email-send";

/// What an email scene shows, as the page and the prompt get it. Nothing signs in anywhere.
fn sample_email(view: &str) -> Option<serde_json::Value> {
    use serde_json::json;
    let server = |host: &str, port: u16| json!({ "host": host, "port": port, "security": "tls" });
    let (imap, smtp) = (server("imap.gmail.com", 993), server("smtp.gmail.com", 465));
    let person = |name: &str, address: &str, new: bool| json!({ "name": name, "address": address, "isNew": new, "misleading": false });
    if view == EMAIL_SEND_SCENE {
        return Some(json!({ "approval": {
            "label": "Send an email",
            "tier": "destructive",
            "decision": "pending",
            "preview": {
                "review_token": "launch-probe",
                "email": {
                    "action": "send",
                    "from": { "name": "Asha Rao", "address": "asha@example.com" },
                    "to": [person("Ravi Kumar", "ravi@example.com", false)],
                    "cc": [person("", "accounts@example.org", true)],
                    "bcc": [person("Meera", "meera@example.com", true)],
                    "subject": "Re: Recall numbers for the review",
                    "text": "Hi Ravi,\n\nThe table is attached. Recall stays above 0.97 up to a million vectors.\n\nThanks,\nAsha",
                    "files": [{ "name": "recall-table.pdf", "size": 184_320 }],
                    "answers": "Ravi Kumar <ravi@example.com>",
                    "maybeSent": false,
                }
            }
        }}));
    }
    if !EMAIL_SCENES.contains(&view) {
        return None;
    }
    let connected = matches!(view, "email-connected" | "email-tiles");
    let shown = |value: serde_json::Value| connected.then_some(value);
    let status = json!({
        "state": if connected { "connected" } else { "not_connected" },
        "address": shown(json!("asha@example.com")),
        "name": shown(json!("Asha Rao")),
        "provider": shown(json!("Gmail")),
        "gmail": connected,
        "imap": shown(imap.clone()),
        "smtp": shown(smtp.clone()),
        "user": shown(json!("asha@example.com")),
        "connectedAt": shown(json!("2026-12-01T09:00:00Z")),
        "problem": null,
        "appPasswordPage": shown(json!("https://myaccount.google.com/apppasswords")),
        "twoStepPage": shown(json!("https://myaccount.google.com/signinoptions/twosv")),
        "drafts": 0,
    });
    let typed = |host: &str, port: &str| json!({ "host": host, "port": port, "security": "tls" });
    let wizard = (!connected).then(|| {
        let refused = view == "email-refused";
        json!({
            "step": if refused { 3 } else { 2 },
            "address": "asha@example.com",
            "name": "Asha Rao",
            "found": {
                "kind": "found",
                "provider": "google",
                "providerName": "Gmail",
                "imap": imap,
                "smtp": smtp,
                "user": "asha@example.com",
                "appPasswordPage": "https://myaccount.google.com/apppasswords",
                "twoStepPage": "https://myaccount.google.com/signinoptions/twosv",
            },
            "user": "asha@example.com",
            "imap": typed("imap.gmail.com", "993"),
            "smtp": typed("smtp.gmail.com", "465"),
            "error": refused.then(|| json!({ "code": "wrong_password", "message": "" })),
        })
    });
    Some(json!({ "status": status, "wizard": wizard }))
}

/// The Tally scenes in Connectors, from a sample ([`sample_tally`]): the page at its setup,
/// when nothing answered, and connected, then the tiles.
pub const TALLY_SCENES: &[&str] = &[
    "tally-setup",
    "tally-refused",
    "tally-connected",
    "tally-tiles",
];

/// What a Tally scene shows, as the page gets it. No Tally is looked for.
fn sample_tally(view: &str) -> Option<serde_json::Value> {
    use serde_json::json;
    if !TALLY_SCENES.contains(&view) {
        return None;
    }
    let connected = matches!(view, "tally-connected" | "tally-tiles");
    let companies = json!([
        { "id": "sample-1", "name": "Example Traders" },
        { "id": "sample-2", "name": "Example Exports" },
    ]);
    Some(json!({
        "status": {
            "state": if connected { "connected" } else { "not_connected" },
            "port": 9000,
            "companies": if connected { companies } else { json!([]) },
            "education": false,
            "connectedAt": connected.then_some("2026-12-01T09:00:00Z"),
            "problem": null,
        },
        "problem": (view == "tally-refused").then(|| json!({ "code": "not_running", "message": "" })),
    }))
}

/// Whether a scene shows no conversation: it then shows the sidebar as its view does, so
/// the chat check holds there too.
fn without_conversation(view: &str) -> bool {
    SCENES_WITHOUT_CONVERSATION.contains(&view)
        || ISSUE_SCENES.contains(&view)
        || EMAIL_SCENES.contains(&view)
        || CONNECTOR_SCENES.contains(&view)
        || TALLY_SCENES.contains(&view)
}
/// The sample issues' parent: the issue page's issue, with a sub-issue, a blocker and a
/// History (`features/launch/LaunchProbeHost.tsx` opens it).
pub const SAMPLE_ISSUE_ID: &str = "launch-probe-issue-01";
/// The `issue-history-review` scene's issue: the daily review moved its due date, and its
/// History says so (`features/launch/LaunchProbeHost.tsx` opens it).
pub const REVIEWED_ISSUE_ID: &str = "launch-probe-issue-reviewed";
/// The sample project the project page scene opens, by its name.
pub const SAMPLE_PROJECT_NAME: &str = "Baselines";

/// One sample issue: its id, title, status, priority, a person it is for (none: you), its
/// project, its due date in days from today, its labels and its parent.
struct SampleIssue {
    id: &'static str,
    title: &'static str,
    status: &'static str,
    priority: &'static str,
    person: Option<&'static str>,
    project: Option<&'static str>,
    due_in: Option<i64>,
    labels: &'static [&'static str],
    parent: Option<&'static str>,
}

const fn issue(
    id: &'static str,
    title: &'static str,
    status: &'static str,
    priority: &'static str,
    project: Option<&'static str>,
    due_in: Option<i64>,
) -> SampleIssue {
    SampleIssue {
        id,
        title,
        status,
        priority,
        person: None,
        project,
        due_in,
        labels: &[],
        parent: None,
    }
}

/// The issue scenes' sample: issues of the sample project's workspace, across the
/// statuses, priorities and owners (you and a person; none is Shodh's, so Shodh's issues
/// stand empty), in two projects and none, one a sub-issue, some blocked. The last four are
/// for the daily review: one due before its blocker, one whose blocker is done, one that
/// says what another says, and one the review changed.
const SAMPLE_ISSUES: &[SampleIssue] = &[
    SampleIssue {
        labels: &["experiments"],
        ..issue(
            SAMPLE_ISSUE_ID,
            "Run baselines on 1M vectors",
            "in_progress",
            "high",
            Some("Baselines"),
            Some(2),
        )
    },
    SampleIssue {
        labels: &["data"],
        ..issue(
            "launch-probe-issue-02",
            "Clean the SIFT dataset",
            "pending",
            "urgent",
            Some("Baselines"),
            Some(-1),
        )
    },
    SampleIssue {
        parent: Some(SAMPLE_ISSUE_ID),
        ..issue(
            "launch-probe-issue-03",
            "Pick HNSW parameters",
            "pending",
            "medium",
            Some("Baselines"),
            Some(1),
        )
    },
    SampleIssue {
        person: Some("Asha"),
        ..issue(
            "launch-probe-issue-04",
            "Plot recall against latency",
            "backlog",
            "low",
            Some("Baselines"),
            Some(9),
        )
    },
    SampleIssue {
        labels: &["writing"],
        ..issue(
            "launch-probe-issue-05",
            "Write the method section",
            "in_progress",
            "medium",
            Some("Related work"),
            Some(5),
        )
    },
    SampleIssue {
        labels: &["reading"],
        ..issue(
            "launch-probe-issue-06",
            "Read the DiskANN paper",
            "completed",
            "none",
            Some("Related work"),
            Some(-3),
        )
    },
    SampleIssue {
        person: Some("Asha"),
        ..issue(
            "launch-probe-issue-07",
            "Summarise IVF-PQ results",
            "pending",
            "high",
            Some("Related work"),
            Some(3),
        )
    },
    SampleIssue {
        labels: &["writing"],
        ..issue(
            "launch-probe-issue-08",
            "Draft related work",
            "backlog",
            "none",
            Some("Related work"),
            None,
        )
    },
    issue(
        "launch-probe-issue-09",
        "Book the GPU node",
        "pending",
        "urgent",
        None,
        Some(0),
    ),
    issue(
        "launch-probe-issue-10",
        "Check the reviewer comments",
        "canceled",
        "low",
        None,
        Some(-2),
    ),
    SampleIssue {
        labels: &["experiments"],
        ..issue(
            "launch-probe-issue-11",
            "Compare quantisation error",
            "pending",
            "medium",
            Some("Baselines"),
            Some(4),
        )
    },
    issue(
        "launch-probe-issue-12",
        "Send the draft to Asha",
        "pending",
        "high",
        None,
        Some(6),
    ),
    issue(
        SAMPLE_LATE_ID,
        "Answer Asha's comments",
        "pending",
        "medium",
        None,
        Some(5),
    ),
    issue(
        SAMPLE_FREE_ID,
        "Summarise DiskANN in one page",
        "backlog",
        "low",
        None,
        None,
    ),
    issue(
        "launch-probe-issue-again",
        "Compare the quantisation error",
        "pending",
        "none",
        Some("Baselines"),
        None,
    ),
    issue(
        REVIEWED_ISSUE_ID,
        "Order the second disk",
        "pending",
        "low",
        None,
        Some(-2),
    ),
];
/// Due before the draft it waits on ("Send the draft to Asha").
const SAMPLE_LATE_ID: &str = "launch-probe-issue-late";
/// Waits on nothing any more: the paper it needed is read.
const SAMPLE_FREE_ID: &str = "launch-probe-issue-free";
/// The issue the parent waits on.
const SAMPLE_BLOCKER_ID: &str = "launch-probe-issue-02";
/// Both themes, each view in each.
pub const TOUR_THEMES: &[&str] = &["dark", "light"];
/// The sample conversations the tour writes before its first view, so the
/// sidebar lists a few chats as a user's does. The first is the scene's: three
/// questions, the last answered with a table and code.
pub const SAMPLE_CONVERSATION_ID: &str = "launch-probe-conversation";
const SAMPLE_CONVERSATIONS: &str =
    include_str!("../tests/fixtures/launch_probe_conversations.json");

/// One sample conversation, as the fixture writes it.
#[derive(Debug, serde::Deserialize)]
struct SampleConversation {
    id: String,
    messages: Vec<ConversationMessage>,
}

/// The sample conversations, in the fixture's order.
fn sample_conversations() -> Result<Vec<SampleConversation>, String> {
    serde_json::from_str(SAMPLE_CONVERSATIONS).map_err(|e| format!("the sample conversations: {e}"))
}

/// The sample agent run: a question, and its answer's transcript as the run
/// builds it (a seed and the reducer's actions, as `app/tests/fixtures/transcripts`
/// write them). Each `run-*` scene shows the answer after the first actions of
/// its stage, through the Ask view's own reducer.
const SAMPLE_RUN: &str = include_str!("../tests/fixtures/launch_probe_run.json");

/// The sample run, as the fixture writes it.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SampleRun {
    /// The conversation it is in.
    id: String,
    question: ConversationMessage,
    answer_id: String,
    seed: serde_json::Value,
    actions: Vec<serde_json::Value>,
    stages: Vec<RunStage>,
}

/// One state of the run: its scene, how many actions lead to it, whether the run
/// view is opened there as a click opens it (a finished run's is closed), and whether
/// Shodh closed there (the answer is shown as the app restores it: stopped, with
/// Continue).
#[derive(Debug, serde::Deserialize)]
struct RunStage {
    scene: String,
    actions: usize,
    #[serde(default)]
    open: bool,
    #[serde(default)]
    closed: bool,
}

fn sample_run() -> Result<SampleRun, String> {
    serde_json::from_str(SAMPLE_RUN).map_err(|e| format!("the sample run: {e}"))
}

/// What the window is sent for a `run-*` scene: the answer to set and the
/// transcript to reduce, or null for any other view.
fn run_scene(run: &SampleRun, view: &str) -> Result<serde_json::Value, String> {
    let Some(stage) = run.stages.iter().find(|stage| stage.scene == view) else {
        return Ok(serde_json::Value::Null);
    };
    let actions = run
        .actions
        .get(..stage.actions)
        .ok_or_else(|| format!("the {view} stage needs more actions than the run has"))?;
    Ok(serde_json::json!({
        "answerId": run.answer_id,
        "seed": run.seed,
        "actions": actions,
        "open": stage.open,
        "closed": stage.closed,
    }))
}
/// How long a view is given to load its code and its first data and paint,
/// before the job is told to take its picture. The picture is for people to
/// review; nothing is read from it.
const TOUR_SETTLE: Duration = Duration::from_millis(2500);

/// Whether the probe ends with the views tour: only by name.
pub fn tour_requested(env_value: Option<&OsStr>) -> bool {
    env_value == Some(OsStr::new(TOUR_VIEWS_NAME))
}

/// The file the launch job writes once it has its screenshot of `view` in `theme`.
pub fn view_captured_file(view: &str, theme: &str) -> String {
    format!("launch-probe-captured-view-{view}-{theme}")
}

/// The conversation a scene opens: the code map's sample project's, the build offer's,
/// the sample run's, the sample conversation, or none (`settings-background`, `settings-screen`).
fn scene_conversation<'a>(
    view: &str,
    run: &'a SampleRun,
    run_state: &serde_json::Value,
) -> Option<&'a str> {
    if without_conversation(view) {
        None
    } else if view == "code-map" {
        Some(CODE_CONVERSATION_ID)
    } else if view == "build-card" {
        Some(BUILD_CONVERSATION_ID)
    } else if SUGGEST_SCENES.contains(&view) {
        Some(SUGGEST_CONVERSATION_ID)
    } else if run_state.is_null() {
        Some(SAMPLE_CONVERSATION_ID)
    } else {
        Some(run.id.as_str())
    }
}

/// The last 02:00 (local) at or before `now`: when the sample project's map was last
/// refreshed at night, as the `code-map` scene shows.
fn last_night(now: chrono::DateTime<chrono::Local>) -> Option<chrono::DateTime<chrono::Utc>> {
    let (hour, minute) = crate::system_jobs::NIGHTLY_AT;
    let at = chrono::NaiveTime::from_hms_opt(hour, minute, 0)?;
    let today = crate::reminders::resolve_local(&chrono::Local, now.date_naive().and_time(at))?;
    if today <= now.with_timezone(&chrono::Utc) {
        return Some(today);
    }
    let yesterday = now.date_naive().pred_opt()?;
    crate::reminders::resolve_local(&chrono::Local, yesterday.and_time(at))
}

/// Writes the `code-map` scene's sample project: a small project folder in the profile,
/// a workspace whose one folder it is, and a Code conversation in it; and records the
/// nightly refresh at the last 02:00, as one that ran at night would.
async fn write_code_scene(app: &AppHandle, data_dir: &Path) -> Result<(), String> {
    use crate::workspace_commands::WorkspaceState;
    use shodh_rag::workspaces::{NewSource, NewWorkspace, SourceKind, WorkspaceAuthor};

    let folder = data_dir.join("launch-probe-project");
    let src = folder.join("src");
    std::fs::create_dir_all(&src).map_err(|e| format!("the sample project: {e}"))?;
    std::fs::write(
        src.join("lib.rs"),
        "//! Recall of a vector index.

/// The share of the true neighbours found.
pub fn recall(found: usize, wanted: usize) -> f64 {
    found as f64 / wanted.max(1) as f64
}
",
    )
    .map_err(|e| format!("the sample project: {e}"))?;
    let path = folder.to_string_lossy().into_owned();
    let workspaces = app.state::<WorkspaceState>().inner().clone();
    let made = workspaces
        .run(move |s| {
            if s.list(true)?.iter().any(|w| w.id == CODE_WORKSPACE_ID) {
                return Ok(());
            }
            let new = NewWorkspace {
                name: "Sample project".to_string(),
                description: String::new(),
                template: None,
                icon: None,
                color: None,
                instructions: None,
            };
            let source = NewSource {
                kind: SourceKind::Folder,
                reference: "launch-probe-project".to_string(),
                label: "launch-probe-project".to_string(),
                path: Some(path),
            };
            s.create_with_sources(CODE_WORKSPACE_ID, &new, &[source], WorkspaceAuthor::User)
                .map(|_| ())
        })
        .await;
    made.map_err(|e| format!("the sample project's workspace: {}", e.message))?;
    crate::workspace_commands::broadcast_change(app, Some(CODE_WORKSPACE_ID));

    let store = ConversationStore::in_dir(data_dir);
    let message = |id: &str, role: &str, content: &str| ConversationMessage {
        id: id.to_string(),
        role: role.to_string(),
        content: content.to_string(),
        timestamp: "2026-11-27T10:00:00.000Z".to_string(),
        artifacts: None,
        search_results: None,
        metadata: None,
        run: None,
        transcript: None,
    };
    let writes = vec![
        TurnWrite::Whole(message(
            "launch-probe-code-q1",
            "user",
            "Where is recall computed?",
        )),
        TurnWrite::Whole(message(
            "launch-probe-code-a1",
            "assistant",
            "In `src/lib.rs`: `recall` divides the neighbours found by those wanted.",
        )),
    ];
    store
        .write_turns(CODE_CONVERSATION_ID, writes, &[], true)?
        .ok_or_else(|| "the sample project's conversation was not saved".to_string())?;
    store.update(|conversations| {
        let record = conversations
            .iter_mut()
            .find(|c| c.id == CODE_CONVERSATION_ID)
            .ok_or_else(|| "the sample project's conversation is gone".to_string())?;
        record.title = "Where is recall computed?".to_string();
        record.workspace_id = Some(CODE_WORKSPACE_ID.to_string());
        record.mode = Some(crate::conversation_commands::ConversationMode::Code);
        Ok(())
    })?;
    crate::conversation_commands::emit_changed(app, CODE_CONVERSATION_ID);

    let night = last_night(chrono::Local::now())
        .ok_or_else(|| "the last 02:00 could not be told".to_string())?;
    app.state::<crate::code_map_commands::CodeMapState>()
        .ran_nightly(night);
    Ok(())
}

/// Writes the `task-sheet` scene's task, as the user makes and changes one, so its sheet
/// shows its id and History. Written once, before the first view, so it keeps one id in
/// both themes (ids are never given twice).
fn write_sample_task(data_dir: &Path) -> Result<(), String> {
    use crate::calendar_store::{CalendarStore, NewTask, TaskPatch};
    let store = CalendarStore::in_dir(data_dir);
    let (_, made) = store
        .update(|d| {
            d.insert_task_if_absent(
                SAMPLE_TASK_ID,
                NewTask {
                    title: "Compare recall at 1M vectors".to_string(),
                    description: Some("HNSW against IVF, same hardware.".to_string()),
                    due_date: Some("2026-12-04".to_string()),
                    tags: Some(vec!["experiments".to_string()]),
                    ..NewTask::default()
                },
                &["HNSW".to_string(), "IVF".to_string()],
            )
        })
        .map_err(|e| format!("the sample task: {e}"))?;
    if made {
        store
            .update(|d| {
                d.patch_task(
                    SAMPLE_TASK_ID,
                    &TaskPatch {
                        status: Some("in_progress".to_string()),
                        priority: Some("high".to_string()),
                        ..TaskPatch::default()
                    },
                )
            })
            .map_err(|e| format!("the sample task: {e}"))?;
    }
    Ok(())
}

/// Writes the issue scenes' sample issues and projects, as the user makes and changes them,
/// so the issue page has a sub-issue, a blocker and a History, and the projects their status,
/// lead and target date. Written once, before the first view, so the ids are the same in both
/// themes (ids are never given twice).
fn write_sample_issues(data_dir: &Path) -> Result<(), String> {
    use crate::calendar_store::{CalendarStore, NewTask, Owner, OwnerKind, TaskPatch};
    use crate::task_db::{Actor, ProjectPatch};
    let store = CalendarStore::in_dir(data_dir);
    let today = chrono::Local::now().date_naive();
    let day = |offset: i64| {
        (today + chrono::TimeDelta::days(offset))
            .format("%Y-%m-%d")
            .to_string()
    };
    let mut made_any = false;
    for sample in SAMPLE_ISSUES {
        let (_, made) = store
            .update(|d| {
                d.insert_task_if_absent(
                    sample.id,
                    NewTask {
                        title: sample.title.to_string(),
                        due_date: sample.due_in.map(day),
                        priority: Some(sample.priority.to_string()),
                        tags: Some(sample.labels.iter().map(|l| l.to_string()).collect()),
                        project: sample.project.map(str::to_string),
                        workspace_id: Some(CODE_WORKSPACE_ID.to_string()),
                        ..NewTask::default()
                    },
                    &[],
                )
            })
            .map_err(|e| format!("the sample issues: {e}"))?;
        if !made {
            continue;
        }
        made_any = true;
        store
            .update(|d| {
                d.patch_task(
                    sample.id,
                    &TaskPatch {
                        status: Some(sample.status.to_string()),
                        owner: sample.person.map(|name| Owner {
                            kind: OwnerKind::Person,
                            reference: Some(name.to_string()),
                        }),
                        parent_id: sample.parent.map(|p| Some(p.to_string())),
                        ..TaskPatch::default()
                    },
                )
            })
            .map_err(|e| format!("the sample issues: {e}"))?;
    }
    if !made_any {
        return Ok(());
    }
    let db = store
        .task_db()
        .cloned()
        .ok_or_else(|| "the sample issues need the app database".to_string())?;
    for (blocker, blocked) in [
        (SAMPLE_BLOCKER_ID, SAMPLE_ISSUE_ID),
        ("launch-probe-issue-12", SAMPLE_LATE_ID),
        ("launch-probe-issue-06", SAMPLE_FREE_ID),
    ] {
        db.link(blocker, "blocks", blocked, &Actor::user())?;
    }
    // Changed as Apply in the review's strip changes it.
    let overdue = format!(
        "Overdue since {}",
        (today - chrono::TimeDelta::days(2)).format("%a %-d %b")
    );
    store
        .update_as(
            &Actor::user_from_review("launch-probe").because(overdue),
            |d| {
                d.patch_task(
                    REVIEWED_ISSUE_ID,
                    &TaskPatch {
                        due_date: Some(Some(day(8))),
                        ..TaskPatch::default()
                    },
                )
            },
        )
        .map_err(|e| format!("the sample issues: {e}"))?;
    for project in db.projects(Some(CODE_WORKSPACE_ID))? {
        let patch = if project.name == SAMPLE_PROJECT_NAME {
            ProjectPatch {
                status: Some("in_progress".to_string()),
                lead: Some(Some(Owner::default())),
                target_date: Some(Some(day(7))),
                description: Some("Recall and latency of HNSW and IVF at 1M vectors.".to_string()),
                ..ProjectPatch::default()
            }
        } else {
            ProjectPatch {
                status: Some("planned".to_string()),
                lead: Some(Some(Owner {
                    kind: OwnerKind::Person,
                    reference: Some("Asha".to_string()),
                })),
                target_date: Some(Some(day(21))),
                ..ProjectPatch::default()
            }
        };
        db.update_project(&project.id, &patch, &Actor::user())?;
    }
    Ok(())
}

/// Saves the suggestion scenes' task as the user's Save saves it (the last answer's first
/// card), so its card says it was saved and its page says where it came from. Written once,
/// before the first view; a second save finds the same task.
fn write_sample_suggestions(data_dir: &Path) -> Result<(), String> {
    use crate::calendar_store::CalendarStore;
    use crate::conversation_commands::ConversationStore;
    use crate::proposal_commands::{find_item, save_task};
    use crate::task_db::ProposalRow;
    let (message_id, run_id, step_id, idx) = SAMPLE_SUGGESTION;
    let item = find_item(
        &ConversationStore::in_dir(data_dir),
        SUGGEST_CONVERSATION_ID,
        message_id,
        step_id,
        idx,
    )
    .map_err(|e| format!("the sample suggestion: {e}"))?;
    let store = CalendarStore::in_dir(data_dir);
    let task = save_task(&store, &item, None).map_err(|e| format!("the sample suggestion: {e}"))?;
    let db = store
        .task_db()
        .cloned()
        .ok_or_else(|| "the sample suggestion needs the app database".to_string())?;
    db.decide_proposal(&ProposalRow {
        run_id: run_id.to_string(),
        step_id: step_id.to_string(),
        idx,
        conversation_id: SUGGEST_CONVERSATION_ID.to_string(),
        message_id: message_id.to_string(),
        kind: item.kind,
        state: "saved".to_string(),
        saved_ref: Some(task.id),
        decided_at: chrono::Utc::now().to_rfc3339(),
    })?;
    Ok(())
}

/// Writes the sample conversations and the sample run's into the profile, as a
/// window saves one, and tells the windows, which list them.
fn write_sample_conversations(
    app: &AppHandle,
    data_dir: &Path,
    run: &SampleRun,
) -> Result<(), String> {
    let store = ConversationStore::in_dir(data_dir);
    let answer = ConversationMessage {
        id: run.answer_id.clone(),
        role: "assistant".to_string(),
        content: String::new(),
        timestamp: run.question.timestamp.clone(),
        artifacts: None,
        search_results: None,
        metadata: None,
        run: None,
        transcript: Some(run.seed.clone()),
    };
    let run_conversation = SampleConversation {
        id: run.id.clone(),
        messages: vec![run.question.clone(), answer],
    };
    for sample in sample_conversations()?
        .into_iter()
        .chain([run_conversation])
    {
        let writes = sample.messages.into_iter().map(TurnWrite::Whole).collect();
        store
            .write_turns(&sample.id, writes, &[], true)?
            .ok_or_else(|| format!("the sample conversation {} was not saved", sample.id))?;
        crate::conversation_commands::emit_changed(app, &sample.id);
    }
    Ok(())
}

/// The chat of [`STOPPED_CONVERSATION_ID`]: a question, and an answer stored as the app
/// stores one it closed during.
fn stopped_messages() -> Vec<ConversationMessage> {
    let message = |id: &str, role: &str, content: &str, transcript: Option<serde_json::Value>| {
        ConversationMessage {
            id: format!("{STOPPED_CONVERSATION_ID}-{id}"),
            role: role.to_string(),
            content: content.to_string(),
            timestamp: "2026-11-26T11:00:00.000Z".to_string(),
            artifacts: None,
            search_results: None,
            metadata: None,
            run: None,
            transcript,
        }
    };
    let answer = "The three stores differ most in how they keep the index";
    let transcript = serde_json::json!({
        "runId": "run-probe-stopped",
        "sessionId": null,
        "model": null,
        "warning": null,
        "status": "aborted",
        "stoppedByClose": true,
        "startedAtMs": 1_764_154_800_000_u64,
        "durationMs": 4000,
        "error": null,
        "errorCode": null,
        "blocks": [{ "kind": "text", "id": "b1", "text": answer }],
        "steps": {},
        "plan": null,
        "usage": null,
        "passages": [],
        "groundings": [],
        "interimIds": [],
        "agentMode": "ask",
    });
    vec![
        message(
            "q",
            "user",
            "Compare the vector databases in my papers.",
            None,
        ),
        message("a", "assistant", answer, Some(transcript)),
    ]
}

/// Writes the chat `today-block` offers to continue, with its title.
fn write_sample_stopped(app: &AppHandle, data_dir: &Path) -> Result<(), String> {
    let store = ConversationStore::in_dir(data_dir);
    let writes = stopped_messages().into_iter().map(TurnWrite::Whole);
    store
        .write_turns(STOPPED_CONVERSATION_ID, writes.collect(), &[], true)?
        .ok_or("the sample stopped chat was not saved")?;
    store.update(|conversations| {
        let chat = conversations
            .iter_mut()
            .find(|c| c.id == STOPPED_CONVERSATION_ID)
            .ok_or("the sample stopped chat was not found")?;
        chat.title = STOPPED_TITLE.to_string();
        Ok(())
    })?;
    crate::conversation_commands::emit_changed(app, STOPPED_CONVERSATION_ID);
    Ok(())
}

/// Puts four new files of a sample folder in What's new (`on`), as a sync that found them
/// does, or takes the folder away again, with its files.
async fn set_sample_files(app: &AppHandle, data_dir: &Path, on: bool) -> Result<(), String> {
    const SOURCE_ID: &str = "launch-probe-papers";
    let whats_new = crate::engine_commands::whats_new_for_command(app).await?;
    let folder = data_dir.join("launch-probe-files").join("Papers");
    if !on {
        whats_new.source_removed(SOURCE_ID).await?;
        return std::fs::remove_dir_all(&folder).map_err(|e| format!("the sample files: {e}"));
    }
    std::fs::create_dir_all(&folder).map_err(|e| format!("the sample files: {e}"))?;
    let mut added = Vec::new();
    for name in ["hnsw.txt", "ivf-pq.txt", "diskann.txt", "scann.txt"] {
        let path = folder.join(name);
        std::fs::write(&path, "A sample file.\n").map_err(|e| format!("the sample files: {e}"))?;
        added.push(path.to_string_lossy().into_owned());
    }
    whats_new
        .files_added(SOURCE_ID, &folder.to_string_lossy(), &added, 0)
        .await?;
    Ok(())
}

/// The views tour: each view of the app in each theme, opened by the main
/// window's own frontend as a click in the sidebar opens it, one after the
/// other, then each scene, each waiting for the launch job's screenshot. It
/// runs after every check of the probe, so it changes none of them.
async fn views_tour(app: &AppHandle, data_dir: &Path) -> Result<(), String> {
    let to_main = || tauri::EventTarget::Webview {
        label: crate::background::MAIN_WINDOW.to_string(),
    };
    let run = sample_run()?;
    write_sample_conversations(app, data_dir, &run)?;
    write_sample_stopped(app, data_dir)?;
    // The sample project stays for the whole tour: a user's sidebar almost always has a
    // workspace, so every view's chat check runs with a workspace group in it.
    write_code_scene(app, data_dir).await?;
    write_sample_task(data_dir)?;
    write_sample_issues(data_dir)?;
    write_sample_suggestions(data_dir)?;
    let mut clipped_total: u32 = 0;
    let mut chats_short: u32 = 0;
    for theme in TOUR_THEMES {
        for view in TOUR_VIEWS.iter().chain(TOUR_SCENES.iter()) {
            let scene = TOUR_SCENES.contains(view);
            let run_state = run_scene(&run, view)?;
            let seeded = *view == OWN_API_CONNECTED_SCENE;
            if seeded {
                set_sample_endpoint(app, data_dir, true)?;
            }
            let sharing = LIBRARY_SHARING_SCENES.contains(view);
            if sharing {
                set_sample_sharing(app, data_dir, true)?;
                wait_for("library sharing to start", 30, || {
                    crate::library_share::is_listening(app)
                })
                .await?;
            }
            let new_files = *view == "today-block";
            if new_files {
                set_sample_files(app, data_dir, true).await?;
            }
            set_sample_control(app, data_dir, view, true)?;
            set_sample_help(app, data_dir, view, true)?;
            set_sample_review(app, data_dir, view, true).await?;
            set_sample_personality(app, data_dir, view, true).await?;
            let conversation = if scene {
                scene_conversation(view, &run, &run_state)
            } else {
                None
            };
            let built_in = crate::builtin_model_commands::sample_status(view);
            let connectors = crate::connectors::samples::statuses(view);
            app.emit_to(
                to_main(),
                LAUNCH_PROBE_EVENT,
                serde_json::json!({ "kind": "show", "view": view, "theme": theme, "conversation": conversation, "run": run_state, "builtIn": built_in, "email": sample_email(view), "connectors": connectors, "tally": sample_tally(view) }),
            )
            .map_err(|e| format!("the {view} view could not be asked for: {e}"))?;
            tokio::time::sleep(TOUR_SETTLE).await;
            // The text of the view as it now stands, measured by the window itself.
            app.emit_to(
                to_main(),
                LAUNCH_PROBE_EVENT,
                serde_json::json!({ "kind": "measure", "view": view, "theme": theme }),
            )
            .map_err(|e| format!("the {view} view could not be asked for its measure: {e}"))?;
            wait_for("the window's measure of a view's text", 30, || {
                text_fit_of(view, theme).is_some()
            })
            .await?;
            let fit = text_fit_of(view, theme)
                .ok_or_else(|| format!("the measure of {view} in {theme} was lost"))?;
            for line in &fit.clipped {
                tracing::error!("Launch probe: clipped {view} {theme} {line}");
            }
            tracing::info!(
                "Launch probe: view {view} in {theme} text page={}x{} clipped={}",
                fit.width,
                fit.height,
                fit.count
            );
            clipped_total = clipped_total.saturating_add(fit.count);
            tracing::info!(
                "Launch probe: view {view} in {theme} chats whole={} listed={}",
                fit.chats.whole,
                fit.chats.listed
            );
            // A conversation scene folds the sidebar; every view of the app shows it, with its
            // chats, and so does every scene without a conversation.
            let sidebar = !scene || without_conversation(view);
            if sidebar && !chats_have_room(fit.chats) {
                tracing::error!(
                    "Launch probe: chats cut {view} {theme} whole={} listed={} (at least {MIN_CHAT_ROWS} must show whole)",
                    fit.chats.whole,
                    fit.chats.listed
                );
                chats_short = chats_short.saturating_add(1);
            }
            tracing::info!("Launch probe: view {view} in {theme} shown");
            let captured = data_dir.join(view_captured_file(view, theme));
            wait_for("the launch job's screenshot of a view", 60, || {
                captured.exists()
            })
            .await?;
            if seeded {
                set_sample_endpoint(app, data_dir, false)?;
            }
            if sharing {
                set_sample_sharing(app, data_dir, false)?;
                wait_for("library sharing to stop", 30, || {
                    !crate::library_share::is_listening(app)
                })
                .await?;
            }
            if new_files {
                set_sample_files(app, data_dir, false).await?;
            }
            set_sample_control(app, data_dir, view, false)?;
            set_sample_help(app, data_dir, view, false)?;
            set_sample_review(app, data_dir, view, false).await?;
            set_sample_personality(app, data_dir, view, false).await?;
        }
    }
    tracing::info!(
        "Launch probe: views tour done views={} scenes={} themes={} clipped={clipped_total} chats_short={chats_short}",
        TOUR_VIEWS.len(),
        TOUR_SCENES.len(),
        TOUR_THEMES.len()
    );
    // After the last picture, so a failure still leaves every view to look at.
    if clipped_total > 0 {
        return Err(format!(
            "{clipped_total} texts are cut off or spill out of their boxes in the views tour (each is a \"Launch probe: clipped\" line)"
        ));
    }
    if chats_short > 0 {
        return Err(format!(
            "in {chats_short} views the sidebar shows too few chats whole (each is a \"Launch probe: chats cut\" line)"
        ));
    }
    Ok(())
}

/// Shows (`on`) what the two desktop control scenes are of, or takes it away again; no
/// other scene has any, nor has a system without desktop control. Nothing is controlled:
/// the settings are changed as a person's answer changes them, and the chat is told of a
/// step as a task tells it.
fn set_sample_control(
    app: &AppHandle,
    data_dir: &Path,
    view: &str,
    on: bool,
) -> Result<(), String> {
    use crate::app_settings::{AllowedApp, ControlMode, DesktopControlPrefs};
    use crate::desktop_control::session::{ControlState, Phase};

    if !crate::desktop_control::SUPPORTED {
        return Ok(());
    }

    match view {
        "settings-control" => {
            let prefs = if on {
                let allowed = |name: &str, key: &str| AllowedApp {
                    key: key.to_string(),
                    name: name.to_string(),
                };
                DesktopControlPrefs {
                    enabled: true,
                    mode: ControlMode::Ask,
                    allowed_apps: vec![
                        allowed("Notepad", "c:\\windows\\notepad.exe"),
                        allowed("Calculator", "c:\\windows\\calc.exe"),
                    ],
                }
            } else {
                DesktopControlPrefs::default()
            };
            let (saved, ()) = crate::app_settings::SettingsStore::in_dir(data_dir)
                .update(|s| {
                    s.desktop_control = prefs;
                    Ok(())
                })
                .map_err(|e| format!("the sample desktop control: {e}"))?;
            crate::app_settings::broadcast(app, &saved);
        }
        "control-working" => {
            let state = ControlState {
                conversation_id: SAMPLE_CONVERSATION_ID.to_string(),
                app: "Notepad".to_string(),
                step: "Typing in “Text editor”".to_string(),
                mode: ControlMode::Ask,
                always: false,
                phase: if on { Phase::Working } else { Phase::Ended },
            };
            app.emit(crate::desktop_control::tools::STATE_EVENT, &state)
                .map_err(|e| format!("the sample desktop control: {e}"))?;
        }
        _ => {}
    }
    Ok(())
}

/// Puts the sample own server in the settings (`on`), or takes it out again: an
/// OpenAI-compatible server on the private network, over plain http, with no key and three
/// listed models, as `connect_endpoint` saves one. Nothing is asked of the address; the
/// settings change is broadcast, as a connect broadcasts it.
fn set_sample_endpoint(app: &AppHandle, data_dir: &Path, on: bool) -> Result<(), String> {
    use shodh_rag::harness::endpoint::{Endpoint, EndpointModel};
    use shodh_rag::harness::model_catalog::ProviderId;

    let (saved, ()) = crate::app_settings::SettingsStore::in_dir(data_dir)
        .update(|s| {
            let mut prefs = std::mem::take(&mut s.models).sanitized();
            if on {
                let mut endpoint = Endpoint::new(
                    ProviderId::Custom,
                    "http://192.168.1.20:8000/v1".to_string(),
                    Some("Lab vLLM".to_string()),
                    false,
                );
                endpoint.models = vec![
                    EndpointModel {
                        context: Some(131_072),
                        ..EndpointModel::by_id("qwen3-32b")
                    },
                    EndpointModel {
                        context: Some(32_768),
                        ..EndpointModel::by_id("llama-3.3-70b-instruct")
                    },
                    EndpointModel::by_id("mistral-small-3.2"),
                ];
                endpoint.listed_at_ms = Some(
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
                        .unwrap_or(0),
                );
                prefs.set_endpoint(endpoint);
            } else {
                prefs.remove_endpoint(ProviderId::Custom);
            }
            s.models = prefs.sanitized();
            Ok(())
        })
        .map_err(|e| format!("the sample own server: {e}"))?;
    crate::app_settings::broadcast(app, &saved);
    Ok(())
}

/// Runs the daily review over the sample issues before a scene that shows one (`on`), and
/// forgets it after, so every other view stands as before a first review. The strip's
/// scene has the review's suggestions, `review-strip-model` a model's words and suggestion
/// too (written as an answer is kept; none is asked), `review-empty` a review with none, and
/// `inbox-review` the item in the Inbox.
async fn set_sample_review(
    app: &AppHandle,
    data_dir: &Path,
    view: &str,
    on: bool,
) -> Result<(), String> {
    use crate::review::{sample, REVIEW_CHANGED_EVENT};
    if !REVIEW_SCENES.contains(&view) {
        return Ok(());
    }
    // Opens the engine when the loop has not yet.
    crate::engine_commands::review(app).await?;
    let engine = crate::engine_commands::store_if_open(app)
        .ok_or("the sample review needs the app database")?;
    let (dir, nothing) = (data_dir.to_path_buf(), view == "review-empty");
    let helped = view == "review-strip-model";
    let told = tokio::task::spawn_blocking(move || {
        if on {
            let told = sample::run(&engine, &dir, nothing)?;
            if helped {
                sample::add_help(&engine, &dir, &SAMPLE_HELP)?;
            }
            Ok(told)
        } else {
            sample::forget(&engine, &dir).map(|()| None)
        }
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("the sample review: {e}"))?;
    if view == "inbox-review" {
        match told {
            Some(item) => crate::inbox_commands::post(app, item).await,
            None if on => return Err("the sample review suggests nothing".to_string()),
            None => crate::inbox_commands::resolve(app, crate::review::ITEM.to_string()).await,
        }
    }
    app.emit(REVIEW_CHANGED_EVENT, ())
        .map_err(|e| format!("the sample review: {e}"))
}

/// The scenes a sample review stands behind.
const REVIEW_SCENES: &[&str] = &[
    "review-strip",
    "review-strip-model",
    "review-empty",
    "inbox-review",
];
/// What the `review-strip-model` scene's model said of the sample review.
const SAMPLE_HELP: crate::review::sample::SampleHelp<'static> = crate::review::sample::SampleHelp {
    words: (
        SAMPLE_BLOCKER_ID,
        "The baselines wait on this, and it is a day late",
    ),
    start: (
        "launch-probe-issue-08",
        "Nothing blocks it: a good one to start",
    ),
};

/// Turns the review's model help on for the `settings-review` scene (`on`), with the sample
/// own server's model as the automations', or puts both back. The review's lane stays shut in
/// a probe, so nothing is ever asked of the address.
fn set_sample_help(app: &AppHandle, data_dir: &Path, view: &str, on: bool) -> Result<(), String> {
    use shodh_rag::harness::model_catalog::{ModelRef, ProviderId};
    if view != "settings-review" {
        return Ok(());
    }
    set_sample_endpoint(app, data_dir, on)?;
    let (saved, ()) = crate::app_settings::SettingsStore::in_dir(data_dir)
        .update(|s| {
            s.review.model_pass = on;
            s.automations.model =
                on.then(|| ModelRef::new(ProviderId::Custom, "qwen3-32b".to_string()));
            Ok(())
        })
        .map_err(|e| format!("the sample model help: {e}"))?;
    crate::app_settings::broadcast(app, &saved);
    Ok(())
}

/// Fills in the Personality part of Settings for its scene (`on`), and puts the sample brief in
/// the Inbox for its own; or takes either away again.
async fn set_sample_personality(
    app: &AppHandle,
    data_dir: &Path,
    view: &str,
    on: bool,
) -> Result<(), String> {
    use crate::app_settings::{PersonalityLevel, PersonalityPrefs};
    match view {
        "inbox-brief" => crate::notices::sample::set(app, on)
            .await
            .map_err(|e| format!("the sample brief: {e}")),
        "settings-personality" => {
            let prefs = if on {
                PersonalityPrefs::new(PersonalityLevel::Playful, "Asha", "Chennai")
            } else {
                PersonalityPrefs::default()
            };
            let (saved, ()) = crate::app_settings::SettingsStore::in_dir(data_dir)
                .update(|s| {
                    s.personality = prefs;
                    Ok(())
                })
                .map_err(|e| format!("the sample personality: {e}"))?;
            crate::app_settings::broadcast(app, &saved);
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Shares the sample project's workspace with other apps (`on`), or nothing again. The
/// change is broadcast as the card's switch broadcasts it, so the app listens, or stops.
fn set_sample_sharing(app: &AppHandle, data_dir: &Path, on: bool) -> Result<(), String> {
    let (saved, ()) = crate::app_settings::SettingsStore::in_dir(data_dir)
        .update(|s| {
            s.library_sharing.enabled = on;
            s.library_sharing.workspaces = if on {
                vec![CODE_WORKSPACE_ID.to_string()]
            } else {
                Vec::new()
            };
            Ok(())
        })
        .map_err(|e| format!("the sample library sharing: {e}"))?;
    crate::app_settings::broadcast(app, &saved);
    Ok(())
}

/// Library sharing in the installed app: the switch opens the channel, the installed
/// program answers as another app's bridge ([`bridge_answers`]), the request is in the
/// Activity log with that app's name, and off closes the channel.
async fn library_bridge(app: &AppHandle, data_dir: &Path) -> Result<(), String> {
    use shodh_rag::audit::{AuditEventType, AuditQuery};

    if crate::library_share::is_listening(app) {
        return Err("the library was shared before anyone turned it on".to_string());
    }
    set_sample_sharing(app, data_dir, true)?;
    wait_for("library sharing to start", 30, || {
        crate::library_share::is_listening(app)
    })
    .await?;
    bridge_answers().await?;
    let log = app
        .state::<crate::audit_commands::AuditState>()
        .log()
        .ok_or("the audit log is not open")?;
    wait_for("the other app's request in the Activity log", 10, || {
        let asked = log.query(&AuditQuery {
            types: vec![AuditEventType::LibraryRequest],
            ..AuditQuery::default()
        });
        asked.is_ok_and(|rows| {
            rows.iter().any(|row| {
                row.principal == "app:claude-code"
                    && row.payload["client"] == "claude-code"
                    && row.payload["tool"] == "list_documents"
                    && row.payload["outcome"] == "refused"
            })
        })
    })
    .await?;
    set_sample_sharing(app, data_dir, false)?;
    wait_for("library sharing to stop", 30, || {
        !crate::library_share::is_listening(app)
    })
    .await?;
    tracing::info!("Launch probe: library sharing answered another app and recorded it");
    Ok(())
}

/// Starts this very program as another app starts its bridge, and asks it for the shared
/// documents: the installed program, which has no console on Windows, must speak MCP on its
/// pipes and reach the running app. No workspace exists yet, so the answer that proves both
/// is the app's own "No workspace is shared".
async fn bridge_answers() -> Result<(), String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let failed = |what: &str, e: std::io::Error| format!("the library bridge {what}: {e}");
    let exe = std::env::current_exe().map_err(|e| failed("has no program", e))?;
    let mut child = tokio::process::Command::new(exe)
        .arg(shodh_rag::library_mcp::BRIDGE_ARG)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| failed("did not start", e))?;
    let (Some(mut input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
        return Err("the library bridge has no pipes".to_string());
    };
    let mut lines = BufReader::new(output).lines();
    let talk = async {
        let mut answer = serde_json::Value::Null;
        for message in [
            serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-11-25", "capabilities": {},
                "clientInfo": { "name": "claude-code", "version": "1" } } }),
            serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                "name": "list_documents", "arguments": {} } }),
        ] {
            input
                .write_all(format!("{message}\n").as_bytes())
                .await
                .map_err(|e| failed("does not read", e))?;
            input
                .flush()
                .await
                .map_err(|e| failed("does not read", e))?;
            let line = lines
                .next_line()
                .await
                .map_err(|e| failed("does not answer", e))?
                .ok_or("the library bridge ended without an answer")?;
            answer = serde_json::from_str(&line)
                .map_err(|e| format!("the library bridge said something else ({e}): {line}"))?;
        }
        Ok::<_, String>(answer)
    };
    let answer = tokio::time::timeout(Duration::from_secs(30), talk)
        .await
        .map_err(|_| "the library bridge did not answer within 30 s".to_string())??;
    let text = answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    if !text.contains("No workspace is shared") {
        return Err(format!("the library bridge did not reach Shodh: {answer}"));
    }
    drop(input);
    let status = tokio::time::timeout(Duration::from_secs(30), child.wait())
        .await
        .map_err(|_| "the library bridge did not end with its input".to_string())?
        .map_err(|e| failed("ended badly", e))?;
    if !status.success() {
        return Err(format!("the library bridge ended with {status}"));
    }
    Ok(())
}

/// The event main's frontend acts on for the probe (`features/launch/LaunchProbeHost`).
/// Only Rust can send it: no webview may emit events.
pub const LAUNCH_PROBE_EVENT: &str = "launch-probe";
/// The file the launch job writes once it has its screenshot of the Creator finish.
pub const CREATOR_CAPTURED_FILE: &str = "launch-probe-captured-creator";

/// How long the page must stay shown after the Creator finish's moves, in
/// tenths of a second: the old design_check pane opened within milliseconds.
const STAYS_SHOWN_TENTHS: u32 = 30;

/// A `navigated` event as the assistant's run sends it (`AgentEvent::Navigated`).
fn navigated(
    view: &str,
    target: &NavigationTarget,
    label: &str,
) -> Result<serde_json::Value, String> {
    Ok(serde_json::json!({
        "view": view,
        "focus": null,
        "target": serde_json::to_value(target).map_err(|e| e.to_string())?,
        "label": label,
    }))
}

/// A point on the page clear of the floating chat over it (`dock`): near the
/// page's top left, or in the strip of the page above the chat when it
/// reaches up there.
pub fn page_point(page: CssRect, dock: Option<CssRect>) -> Result<(f64, f64), String> {
    let inside = |p: (f64, f64), r: CssRect| {
        p.0 >= r.x && p.0 <= r.x + r.width && p.1 >= r.y && p.1 <= r.y + r.height
    };
    let corner = (page.x + 20.0, page.y + 20.0);
    let Some(dock) = dock.filter(|d| inside(corner, *d)) else {
        return Ok(corner);
    };
    // The strip of the page above the chat, at its middle.
    let strip = dock.y - page.y;
    if strip >= 8.0 {
        Ok((corner.0, page.y + strip / 2.0))
    } else {
        Err(format!(
            "the chat {dock:?} leaves no strip of the page {page:?} to check"
        ))
    }
}

/// The embedded page now: its rectangle while shown.
fn shown_now(label: &str) -> Option<CssRect> {
    match preview_embed::current() {
        (Some(current), Visibility::Shown(rect)) if current == label => Some(rect),
        _ => None,
    }
}

/// The probe's second part, through main's own frontend: a Creator build's
/// moves as the assistant makes them (the page opens in Artifacts once its
/// folder has index.html; then design_check, as Creator runs it before
/// finish_creation), then the user opening the check's findings. The page
/// must stay shown throughout: the check is the header's badge, and its
/// findings dock beside the page, which narrows, never covered (where
/// PR #198's page stayed hidden after every Creator build).
async fn creator_finish(
    app: &AppHandle,
    window: &tauri::Window,
    data_dir: &Path,
    creation: &crate::creations::Creation,
) -> Result<(), String> {
    use crate::design_check_commands::{keep_and_announce, run_detached, Scope, Subject};
    let label = preview_embed::current()
        .0
        .ok_or("no embedded preview to show again")?;
    let subject = Subject {
        root: PathBuf::from(&creation.folder),
        scope: Scope::Path(".".into()),
        workspace_id: None,
        creation_id: Some(creation.id.clone()),
        label: creation.title.clone(),
    };
    let check = run_detached(subject, Some(creation.conversation_id.clone()), true).await?;
    keep_and_announce(app, &check);
    let shown = crate::agent_tools::design_check::shown_for(&check);
    let open = NavigationTarget::Artifact {
        artifact_id: creation.id.clone(),
        version: None,
        pane: None,
    };
    let to_main = || tauri::EventTarget::Webview {
        label: crate::background::MAIN_WINDOW.to_string(),
    };
    app.emit_to(
        to_main(),
        LAUNCH_PROBE_EVENT,
        serde_json::json!({
            "kind": "follow",
            "navigations": [
                navigated("artifacts", &open, &creation.title)?,
                navigated(shown.view, &shown.target, &shown.label)?,
            ],
        }),
    )
    .map_err(|e| format!("the Creator finish could not reach main: {e}"))?;

    // Main shows the page in Artifacts, then keeps it shown: nothing covers it.
    wait_for("the page in Artifacts after the Creator finish", 30, || {
        shown_now(&label).is_some()
    })
    .await?;
    for _ in 0..STAYS_SHOWN_TENTHS {
        if shown_now(&label).is_none() {
            return Err(
                "the page hid after the design check: something of the app's covers it".to_string(),
            );
        }
        if crate::dock_layer::right_inset() > 0.0 {
            return Err("the assistant's design check of a creation opened a pane".to_string());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let page = shown_now(&label).ok_or("the page hid after the design check")?;
    let at_page = page_point(page, crate::dock_layer::shown_at())?;
    let hits = hit_test(
        app,
        window,
        &label,
        Points {
            overlap: at_page,
            outside: at_page,
            preview: at_page,
            main: at_page,
        },
    )
    .await?;
    tracing::info!(
        "Launch probe: creator finish page at {page:?} hit-test={}",
        hits[0]
    );
    if hits[0] != "preview" {
        return Err(format!(
            "after the Creator finish the page is not on top at {at_page:?}: {}",
            hits[0]
        ));
    }

    // The user opens the findings from the badge: they dock beside the page.
    app.emit_to(
        to_main(),
        LAUNCH_PROBE_EVENT,
        serde_json::json!({ "kind": "openDesign", "checkId": check.id }),
    )
    .map_err(|e| format!("the findings could not be opened: {e}"))?;
    wait_for("the findings docked beside the page", 30, || {
        crate::dock_layer::right_inset() > 0.0 && shown_now(&label).is_some()
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let page = shown_now(&label).ok_or("the page hid when the findings opened beside it")?;
    let inset = crate::dock_layer::right_inset();
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let width = window
        .inner_size()
        .map_err(|e| e.to_string())?
        .to_logical::<f64>(scale)
        .width;
    if page.x + page.width > width - inset + 1.0 {
        return Err(format!(
            "the page {page:?} runs under the findings pane ({inset} wide)"
        ));
    }
    let at_page = page_point(page, crate::dock_layer::shown_at())?;
    let at_pane = (width - inset / 2.0, page.y + 20.0);
    let hits = hit_test(
        app,
        window,
        &label,
        Points {
            overlap: at_page,
            outside: at_pane,
            preview: at_page,
            main: at_pane,
        },
    )
    .await?;
    tracing::info!(
        "Launch probe: creator design docked page at {page:?} pane={inset} hit-test page={} pane={}",
        hits[0],
        hits[1]
    );
    if hits[0] != "preview" || hits[1] != "main" {
        return Err(format!(
            "with the findings open: page={} pane={}, expected preview and main",
            hits[0], hits[1]
        ));
    }
    let inner = window.inner_position().map_err(|e| e.to_string())?;
    let screen = |p: (f64, f64)| {
        (
            inner.x + (p.0 * scale).round() as i32,
            inner.y + (p.1 * scale).round() as i32,
        )
    };
    tracing::info!(
        "Launch probe: creator screen points preview={:?} pane={:?}",
        screen(at_page),
        screen(at_pane)
    );
    let captured: PathBuf = data_dir.join(CREATOR_CAPTURED_FILE);
    wait_for(
        "the launch job's screenshot of the Creator finish",
        90,
        || captured.exists(),
    )
    .await?;
    tracing::info!("Launch probe: creator finish shown=true docked=true");
    Ok(())
}

/// Which webview is under each point (overlap, outside, preview, main):
/// `dock`, `preview`, `main` or what else it is.
#[cfg(windows)]
async fn hit_test(
    app: &AppHandle,
    window: &tauri::Window,
    label: &str,
    at: Points,
) -> Result<[String; 4], String> {
    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::UI::WindowsAndMessaging::{ChildWindowFromPointEx, CWP_SKIPINVISIBLE};

    /// The webview's container window.
    async fn container(webview: &tauri::Webview) -> Result<usize, String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        webview
            .with_webview(move |platform| {
                let mut parent = Default::default();
                // SAFETY: a COM call on the webview's own UI thread (with_webview).
                let result = unsafe { platform.controller().ParentWindow(&mut parent) };
                let _ = tx.send(
                    result
                        .map(|()| parent.0 as usize)
                        .map_err(|e| e.to_string()),
                );
            })
            .map_err(|e| e.to_string())?;
        tokio::time::timeout(Duration::from_secs(10), rx)
            .await
            .map_err(|_| "no answer from the webview".to_string())?
            .map_err(|e| e.to_string())?
    }

    let webview = |name: &str| app.get_webview(name).ok_or(format!("no {name} webview"));
    let main = container(&webview(crate::background::MAIN_WINDOW)?).await?;
    let preview = container(&webview(label)?).await?;
    let dock = container(&webview(crate::dock_layer::DOCK_WEBVIEW)?).await?;
    let top = window.hwnd().map_err(|e| e.to_string())?;
    let top = HWND(top.0 as *mut core::ffi::c_void);
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let name = |hwnd: usize| match hwnd {
        h if h == dock => "dock".to_string(),
        h if h == preview => "preview".to_string(),
        h if h == main => "main".to_string(),
        other => format!("other({other:#x})"),
    };
    let hit = |p: (f64, f64)| {
        let point = POINT {
            x: (p.0 * scale).round() as i32,
            y: (p.1 * scale).round() as i32,
        };
        // SAFETY: a plain Win32 query on this app's own top-level window.
        let child = unsafe { ChildWindowFromPointEx(top, point, CWP_SKIPINVISIBLE) };
        name(child.0 as usize)
    };
    Ok([
        hit(at.overlap),
        hit(at.outside),
        hit(at.preview),
        hit(at.main),
    ])
}

/// Which webview is under each point (overlap, outside, preview, main), by
/// AppKit's own hit test on the window's content view: the view it returns is
/// inside one webview's WKWebView.
#[cfg(target_os = "macos")]
async fn hit_test(
    app: &AppHandle,
    window: &tauri::Window,
    label: &str,
    at: Points,
) -> Result<[String; 4], String> {
    use std::ffi::{c_char, c_void};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NsPoint {
        x: f64,
        y: f64,
    }

    #[link(name = "objc", kind = "dylib")]
    extern "C" {
        fn sel_registerName(name: *const c_char) -> *const c_void;
        fn objc_msgSend();
    }

    /// The WKWebView of `webview`, as an address.
    async fn view_of(webview: &tauri::Webview) -> Result<usize, String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        webview
            .with_webview(move |platform| {
                let _ = tx.send(platform.inner() as usize);
            })
            .map_err(|e| e.to_string())?;
        tokio::time::timeout(Duration::from_secs(10), rx)
            .await
            .map_err(|_| "no answer from the webview".to_string())?
            .map_err(|e| e.to_string())
    }

    let webview = |name: &str| app.get_webview(name).ok_or(format!("no {name} webview"));
    let main = view_of(&webview(crate::background::MAIN_WINDOW)?).await?;
    let preview = view_of(&webview(label)?).await?;
    let dock = view_of(&webview(crate::dock_layer::DOCK_WEBVIEW)?).await?;
    let content = window.ns_view().map_err(|e| e.to_string())? as usize;
    let height = {
        let scale = window.scale_factor().map_err(|e| e.to_string())?;
        window
            .inner_size()
            .map_err(|e| e.to_string())?
            .to_logical::<f64>(scale)
            .height
    };
    let points = [at.overlap, at.outside, at.preview, at.main];
    let (tx, rx) = tokio::sync::oneshot::channel();
    window
        .run_on_main_thread(move || {
            // SAFETY: Objective-C messages to the window's own content view and
            // the views AppKit returns, on the main thread; each selector's
            // signature is cast exactly (hitTest: takes an NSPoint, superview
            // takes nothing; both return an object or nil).
            let found = unsafe {
                let hit_test: extern "C" fn(*mut c_void, *const c_void, NsPoint) -> *mut c_void =
                    std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
                let superview: extern "C" fn(*mut c_void, *const c_void) -> *mut c_void =
                    std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
                let hit_sel = sel_registerName(c"hitTest:".as_ptr());
                let super_sel = sel_registerName(c"superview".as_ptr());
                points.map(|(x, y)| {
                    // The content view is not flipped: its origin is the bottom left.
                    let mut view = hit_test(
                        content as *mut c_void,
                        hit_sel,
                        NsPoint { x, y: height - y },
                    );
                    while !view.is_null() {
                        let address = view as usize;
                        if address == dock {
                            return "dock".to_string();
                        }
                        if address == preview {
                            return "preview".to_string();
                        }
                        if address == main {
                            return "main".to_string();
                        }
                        view = superview(view, super_sel);
                    }
                    "nothing".to_string()
                })
            };
            let _ = tx.send(found);
        })
        .map_err(|e| e.to_string())?;
    tokio::time::timeout(Duration::from_secs(10), rx)
        .await
        .map_err(|_| "no answer from the main thread".to_string())?
        .map_err(|e| e.to_string())
}

#[cfg(not(any(windows, target_os = "macos")))]
async fn hit_test(
    _app: &AppHandle,
    _window: &tauri::Window,
    _label: &str,
    _at: Points,
) -> Result<[String; 4], String> {
    Err("the hit test runs on Windows and macOS only".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn absolute(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(name)
    }

    #[test]
    fn the_probe_runs_only_on_a_separate_profile_and_by_name() {
        let separate = Profile::from_env_value(Some(absolute("shodh-probe").as_os_str())).unwrap();
        let normal = Profile::from_env_value(None).unwrap();
        let name = Some(OsStr::new("embedded-preview"));
        assert!(probe_requested(name, &separate));
        assert!(!probe_requested(name, &normal));
        assert!(!probe_requested(Some(OsStr::new("1")), &separate));
        assert!(!probe_requested(Some(OsStr::new("")), &separate));
        assert!(!probe_requested(None, &separate));
        assert!(!probe_requested(None, &normal));
    }

    #[test]
    fn the_views_tour_runs_only_by_name_and_names_each_picture() {
        assert!(tour_requested(Some(OsStr::new("views"))));
        assert!(!tour_requested(Some(OsStr::new("1"))));
        assert!(!tour_requested(Some(OsStr::new(""))));
        assert!(!tour_requested(None));
        assert_eq!(
            view_captured_file("library", "dark"),
            "launch-probe-captured-view-library-dark"
        );
        // Every view and scene once, and each picture's file is its own.
        let mut files: Vec<String> = TOUR_THEMES
            .iter()
            .flat_map(|theme| {
                TOUR_VIEWS
                    .iter()
                    .chain(TOUR_SCENES.iter())
                    .map(move |view| view_captured_file(view, theme))
            })
            .collect();
        let count = files.len();
        files.sort();
        files.dedup();
        assert_eq!(files.len(), count);
        assert_eq!(count, 144, "9 views and 63 scenes, in 2 themes");
        // Each email scene has its sample, and no other view has one.
        for scene in EMAIL_SCENES.iter().chain([&EMAIL_SEND_SCENE]) {
            assert!(sample_email(scene).is_some() && TOUR_SCENES.contains(scene));
            assert_eq!(without_conversation(scene), *scene != EMAIL_SEND_SCENE);
        }
        assert!(sample_email("connectors").is_none());
        for scene in CONNECTOR_SCENES {
            assert!(without_conversation(scene) && TOUR_SCENES.contains(scene));
            assert!(crate::connectors::samples::statuses(scene).is_some());
        }
        assert!(crate::connectors::samples::statuses("connectors").is_none());
        // Each Tally scene has its sample, and no other view has one.
        for scene in TALLY_SCENES {
            assert!(sample_tally(scene).is_some() && TOUR_SCENES.contains(scene));
            assert!(without_conversation(scene));
        }
        assert!(sample_tally("connectors").is_none());
        // Each built-in model scene has its sample, shows no conversation, and is toured.
        for scene in BUILT_IN_SCENES {
            assert!(without_conversation(scene) && TOUR_SCENES.contains(scene));
            assert!(crate::builtin_model_commands::sample_status(scene).is_some());
        }
        assert!(crate::builtin_model_commands::sample_status("settings").is_none());
        // A scene is not a view of the app.
        assert!(TOUR_SCENES.iter().all(|scene| !TOUR_VIEWS.contains(scene)));
    }

    #[test]
    fn the_sidebar_must_show_the_first_chats_whole() {
        let room = |listed, whole| chats_have_room(ChatRoom { listed, whole });
        assert!(room(12, 3));
        assert!(room(12, 9));
        assert!(!room(12, 2));
        // Fewer listed than the least: every one of them.
        assert!(room(2, 2));
        assert!(!room(2, 1));
        // None listed is no room shown, not room enough.
        assert!(!room(0, 0));
    }

    #[test]
    fn the_sample_run_has_a_stage_for_each_run_scene() {
        let run = sample_run().expect("the sample run parses");
        let scenes: Vec<&str> = run
            .stages
            .iter()
            .map(|stage| stage.scene.as_str())
            .collect();
        let run_scenes: Vec<&str> = TOUR_SCENES
            .iter()
            .copied()
            .filter(|scene| scene.starts_with("run-"))
            .collect();
        assert_eq!(scenes, run_scenes);
        // Each stage goes further into the run, the last to its end, opened.
        let counts: Vec<usize> = run.stages.iter().map(|stage| stage.actions).collect();
        assert!(counts.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(counts.last().copied(), Some(run.actions.len()));
        assert!(run.stages.last().is_some_and(|stage| stage.open));
        // Its own conversation, apart from the column's.
        assert_ne!(run.id, SAMPLE_CONVERSATION_ID);
        assert_eq!(run.question.role, "user");
        // A run scene is sent its slice; any other view nothing.
        let progress = run_scene(&run, "run-progress").expect("the progress stage");
        assert_eq!(progress["answerId"], run.answer_id.as_str());
        assert_eq!(
            progress["actions"].as_array().map(Vec::len),
            Some(run.stages[1].actions)
        );
        assert!(run_scene(&run, "conversation")
            .expect("not a run")
            .is_null());
        assert!(run_scene(&run, "library").expect("not a run").is_null());
    }

    #[test]
    fn the_sample_conversations_fill_the_sidebar_and_the_scene() {
        let samples = sample_conversations().expect("the sample conversations parse");
        // As many chats as the sidebar must show whole.
        assert!(samples.len() >= MIN_CHAT_ROWS as usize);
        // The scene's comes first: three questions, its last answer a table and code.
        let scene = &samples[0];
        assert_eq!(scene.id, SAMPLE_CONVERSATION_ID);
        let questions = scene.messages.iter().filter(|m| m.role == "user").count();
        assert!(questions >= 3, "{questions} questions");
        let last = scene.messages.last().expect("an answer last");
        assert_eq!(last.role, "assistant");
        assert!(last.content.contains("\n|---|"));
        assert!(last.content.contains("```rust"));
        // The build-card scene's: a request to build a page, answered in Ask.
        let build = samples
            .iter()
            .find(|s| s.id == BUILD_CONVERSATION_ID)
            .expect("the build request");
        assert!(build
            .messages
            .first()
            .is_some_and(|m| m.role == "user" && m.content.starts_with("Build me")));
        // Every conversation and message is its own.
        let mut ids: Vec<&str> = samples.iter().map(|s| s.id.as_str()).collect();
        let mut message_ids: Vec<&str> = samples
            .iter()
            .flat_map(|s| s.messages.iter().map(|m| m.id.as_str()))
            .collect();
        let (conversations, messages) = (ids.len(), message_ids.len());
        ids.sort_unstable();
        ids.dedup();
        message_ids.sort_unstable();
        message_ids.dedup();
        assert_eq!(ids.len(), conversations);
        assert_eq!(message_ids.len(), messages);
    }

    #[test]
    fn the_creator_finish_checks_the_page_clear_of_the_chat() {
        let page = CssRect {
            x: 280.,
            y: 150.,
            width: 250.,
            height: 530.,
        };
        // No chat, or a chat away from the corner: near the page's top left.
        assert_eq!(page_point(page, None), Ok((300., 170.)));
        // The open chat left of a 450 px docked pane in the probe's window
        // spans the narrowed page: the point goes just above it.
        let dock = crate::dock_layer::dock_bounds_beside(
            (380., 470.),
            WINDOW,
            crate::dock_layer::DOCK_EDGE,
            450.,
        );
        let high = CssRect { y: 200., ..page };
        assert_eq!(
            page_point(high, Some(dock)),
            Ok((300., 200. + (dock.y - 200.) / 2.))
        );
        // A chat over the whole page leaves nothing to check: said, not guessed.
        let low = CssRect {
            y: dock.y + 10.,
            ..page
        };
        assert!(page_point(low, Some(dock)).is_err());
    }

    #[test]
    fn the_points_fall_where_the_job_reads_them() {
        let page = PANE;
        // The open chat at the bottom right of the probe's window (dock_layer::dock_bounds).
        let dock =
            crate::dock_layer::dock_bounds((380., 470.), WINDOW, crate::dock_layer::DOCK_EDGE);
        let at = points(page, dock).expect("the chat covers the page's corner");
        let inside = |p: (f64, f64), r: CssRect| {
            p.0 > r.x && p.0 < r.x + r.width && p.1 > r.y && p.1 < r.y + r.height
        };
        assert!(inside(at.overlap, page) && inside(at.overlap, dock));
        // Just outside the chat's box, still on the page: the click goes to the page.
        assert!(inside(at.outside, page) && !inside(at.outside, dock));
        assert!(dock.x - at.outside.0 <= 4.0);
        assert!(inside(at.preview, page) && !inside(at.preview, dock));
        assert!(!inside(at.main, page) && !inside(at.main, dock));
        // A chat away from the page cannot be checked.
        let away = CssRect {
            x: 900.,
            y: 600.,
            width: 80.,
            height: 40.,
        };
        assert!(points(page, away).is_err());
    }

    #[test]
    fn the_sample_issues_have_a_parent_a_blocker_and_no_shodh_issue() {
        let ids: Vec<&str> = SAMPLE_ISSUES.iter().map(|i| i.id).collect();
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), ids.len(), "one id each");
        assert!(SAMPLE_ISSUES.len() >= 12);
        assert!(ids.contains(&SAMPLE_ISSUE_ID) && ids.contains(&SAMPLE_BLOCKER_ID));
        // The sub-issue comes after its parent, which is stored first.
        let child = SAMPLE_ISSUES
            .iter()
            .position(|i| i.parent == Some(SAMPLE_ISSUE_ID))
            .expect("a sub-issue");
        assert!(child > 0 && SAMPLE_ISSUES[0].id == SAMPLE_ISSUE_ID);
        // Every status, both owners but Shodh, two projects and none.
        for status in crate::calendar_store::STATUSES {
            assert!(SAMPLE_ISSUES.iter().any(|i| i.status == status), "{status}");
        }
        assert!(SAMPLE_ISSUES.iter().any(|i| i.person.is_some()));
        assert!(SAMPLE_ISSUES.iter().any(|i| i.person.is_none()));
        assert!(SAMPLE_ISSUES
            .iter()
            .any(|i| i.project == Some(SAMPLE_PROJECT_NAME)));
        assert!(SAMPLE_ISSUES.iter().any(|i| i.project.is_none()));
        // Each issue scene shows no conversation, and is a scene of the tour.
        for scene in ISSUE_SCENES {
            assert!(without_conversation(scene) && TOUR_SCENES.contains(scene));
        }
    }

    #[tokio::test]
    async fn the_review_scenes_have_a_review_and_an_issue_it_changed() {
        use crate::review::sample;
        use shodh_rag::engine::store::EngineStore;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shodh.db");
        let db = std::sync::Arc::new(crate::task_db::TaskDb::open(&path, None).unwrap());
        crate::task_db::use_database(dir.path(), db.clone());
        let engine = EngineStore::open(&path, None).unwrap();
        write_sample_issues(dir.path()).unwrap();
        for scene in REVIEW_SCENES.iter().chain(&["issue-history-review"]) {
            assert!(without_conversation(scene) && TOUR_SCENES.contains(scene));
        }

        let item = sample::run(&engine, dir.path(), false)
            .unwrap()
            .expect("suggestions");
        assert_eq!(item.id, crate::review::ITEM);
        assert_eq!(item.status, shodh_rag::inbox::InboxStatus::NeedsYou);
        let detail = item.detail.unwrap();
        for rule in [
            "overdue",
            "due before a blocker",
            "after the target",
            "unblocked",
            "due soon",
            "duplicate",
        ] {
            assert!(detail.contains(rule), "{rule}: {detail}");
        }
        // The model's scene words a finding, and suggests about an issue without one.
        sample::add_help(&engine, dir.path(), &SAMPLE_HELP).unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        let of = |task: &str| -> Vec<String> {
            conn.prepare("SELECT rule FROM review_finding WHERE subject_id = ?1 AND state = 'open'")
                .unwrap()
                .query_map([task], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        assert_eq!(of(SAMPLE_HELP.words.0), ["overdue"]);
        assert_eq!(of(SAMPLE_HELP.start.0), ["model"]);
        let nothing = sample::run(&engine, dir.path(), true).unwrap();
        assert!(nothing.is_none());
        sample::forget(&engine, dir.path()).unwrap();
        assert!(engine
            .runs(crate::review::REVIEW_JOB, 10)
            .unwrap()
            .is_empty());

        let changed = db.history(REVIEWED_ISSUE_ID).unwrap().pop().unwrap();
        assert_eq!(changed.actor, "user");
        assert_eq!(changed.actor_ref.as_deref(), Some("review:launch-probe"));
        assert_eq!(changed.field, "due");
    }

    #[test]
    fn the_today_scenes_show_a_new_chat_and_a_chat_to_continue() {
        for scene in TODAY_SCENES {
            assert!(without_conversation(scene) && TOUR_SCENES.contains(scene));
        }
        // The stopped chat's answer is one the app itself takes for closed during.
        let messages = stopped_messages();
        assert_eq!(messages.first().map(|m| m.role.as_str()), Some("user"));
        let answer = messages.last().and_then(|m| m.transcript.as_ref());
        assert!(answer.is_some_and(crate::agent_transcript::stopped_by_close));
        let samples = sample_conversations().unwrap();
        assert!(samples.iter().all(|c| c.id != STOPPED_CONVERSATION_ID));
    }

    #[test]
    fn the_suggestion_scenes_save_a_real_suggestion_and_open_its_task() {
        use crate::conversation_commands::{ConversationStore, TurnWrite};
        let (message_id, run_id, step_id, idx) = SAMPLE_SUGGESTION;
        assert_eq!(
            crate::proposal_commands::proposal_task_id(run_id, step_id, idx),
            SAMPLE_SUGGESTED_TASK_ID,
            "the page the issue-provenance scene opens is the saved suggestion's"
        );
        for scene in SUGGEST_SCENES {
            assert!(TOUR_SCENES.contains(scene) && !without_conversation(scene));
        }
        // The fixture's suggestion is found as Save finds it.
        let dir = tempfile::tempdir().unwrap();
        let store = ConversationStore::in_dir(dir.path());
        let sample = sample_conversations()
            .unwrap()
            .into_iter()
            .find(|c| c.id == SUGGEST_CONVERSATION_ID)
            .expect("the suggestion conversation");
        store
            .write_turns(
                &sample.id,
                sample.messages.into_iter().map(TurnWrite::Whole).collect(),
                &[],
                true,
            )
            .unwrap();
        let item = crate::proposal_commands::find_item(
            &store,
            SUGGEST_CONVERSATION_ID,
            message_id,
            step_id,
            idx,
        )
        .unwrap();
        assert_eq!(item.kind, "task");
        assert_eq!(item.run_id, run_id);
        assert_eq!(item.citations.len(), 1);
    }
}
