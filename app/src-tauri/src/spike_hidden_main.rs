//! Throwaway spike (screen-context plan, Task 0; never merged): does a minimised or
//! tray-hidden main window still drive another webview through the relay?
//!
//! Runs only on a separate profile and by name (`SHODH_LAUNCH_PROBE=hidden-main`). Once the
//! main window is ready it opens a visible top-level receiver window (`spike-receiver`,
//! always on top, focused, as the screen panel will be), then, for each state of main
//! (visible, minimised, hidden as `close_to_tray` hides it) and after a dwell in that state,
//! streams token events into main for [`STREAM`] at a token-like cadence. Main reduces each
//! into a real transcript and publishes the dock's real snapshot ([`spike_main_publish`]),
//! timer-free (`direct`) or once an animation frame (`raf`, today's `useDockBridge`); Rust
//! relays it to the receiver, which acknowledges it ([`spike_receiver_ack`]).
//!
//! Per run it logs one `Spike hidden-main: RESULT` line: tokens emitted, tokens whose state
//! reached the receiver (a snapshot carries every token up to its seq), the delay from the
//! moment just before Rust emitted a token to the moment Rust got the receiver's ack of a
//! snapshot holding it (an upper bound: it includes the ack's trip back), the same delay to
//! the receiver's own clock (`js_`), and the positive controls: Rust's view of main's window,
//! main's `document.visibilityState` and animation frames, the receiver's. A token not
//! acknowledged [`DRAIN`] after the last emit counts as missing. Nothing is retried.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::Value;
use tauri::{
    AppHandle, Emitter, EventTarget, LogicalPosition, LogicalSize, WebviewUrl, WebviewWindowBuilder,
};

use crate::background::MAIN_WINDOW;

pub const PROBE_NAME: &str = "hidden-main";
/// `disabled`: main's webview is built with `BackgroundThrottlingPolicy::Disabled` (lib.rs).
pub const THROTTLING_ENV: &str = "SHODH_SPIKE_THROTTLING";
pub const RECEIVER: &str = "spike-receiver";
/// Rust → main: `hello`, then the tokens.
const TOKEN_EVENT: &str = "spike-token";
/// Rust → receiver: main's snapshots.
const SNAPSHOT_EVENT: &str = "spike-snapshot";

/// How long each run streams.
const STREAM: Duration = Duration::from_secs(10);
/// How long after the last token its ack may still come.
const DRAIN: Duration = Duration::from_secs(1);
/// The gaps between tokens (ms), cycled: 30 tokens a second on average, uneven as a model's.
const CADENCE_MS: [u64; 6] = [22, 35, 28, 40, 25, 31];
/// The text of the tokens, cycled.
const WORDS: [&str; 12] = [
    "Graph ", "indexes ", "keep ", "recall ", "high ", "at ", "small ", "sizes, ", "while ",
    "IVF ", "trades ", "memory. ",
];
/// The pass condition's bound on the delay (ms).
const LIMIT_MS: f64 = 250.0;
/// Dwell in a hidden state before the first runs, and since hiding before the second
/// (past the ~5 minutes after which browsers throttle hidden pages harder).
const SHORT_DWELL: Duration = Duration::from_secs(60);
const LONG_DWELL: Duration = Duration::from_secs(330);

static STARTED: AtomicBool = AtomicBool::new(false);
static MAIN_READY: AtomicBool = AtomicBool::new(false);
static RECEIVER_READY: AtomicBool = AtomicBool::new(false);
static RUN: Mutex<Option<Run>> = Mutex::new(None);

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Direct,
    Raf,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Direct => "direct",
            Mode::Raf => "raf",
        }
    }
}

/// One run's record.
struct Run {
    id: i64,
    /// Per token (index seq - 1): when it was emitted, wall clock too, and the text length after it.
    emitted: Vec<Instant>,
    emitted_wall_ms: Vec<f64>,
    chars: Vec<u64>,
    /// Per token: Rust's ack time, and the receiver's clock at receipt (ms).
    acked: Vec<Option<Instant>>,
    acked_js_ms: Vec<Option<f64>>,
    published: u32,
    snapshots: u32,
    out_of_order: u32,
    chars_bad: u32,
    max_seq: u64,
    main_visibility: BTreeMap<String, u32>,
    main_raf: Option<(u64, u64)>,
    receiver_visibility: BTreeMap<String, u32>,
    receiver_raf: Option<(u64, u64)>,
}

impl Run {
    fn new(id: i64) -> Self {
        Run {
            id,
            emitted: Vec::new(),
            emitted_wall_ms: Vec::new(),
            chars: Vec::new(),
            acked: Vec::new(),
            acked_js_ms: Vec::new(),
            published: 0,
            snapshots: 0,
            out_of_order: 0,
            chars_bad: 0,
            max_seq: 0,
            main_visibility: BTreeMap::new(),
            main_raf: None,
            receiver_visibility: BTreeMap::new(),
            receiver_raf: None,
        }
    }
}

fn span(range: &mut Option<(u64, u64)>, ticks: u64) {
    *range = Some(match *range {
        None => (ticks, ticks),
        Some((first, last)) => (first.min(ticks), last.max(ticks)),
    });
}

fn counts(map: &BTreeMap<String, u32>) -> String {
    if map.is_empty() {
        return "none".to_string();
    }
    map.iter()
        .map(|(k, v)| format!("{k}:{v}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Nearest-rank percentile of sorted values.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = (p * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MainPublish {
    run: i64,
    seq: u64,
    visibility: String,
    raf_ticks: u64,
    main_at_ms: f64,
    snapshot: Value,
}

/// Main publishes its snapshot (granted to `main-window`); relayed to the receiver alone.
#[tauri::command]
pub async fn spike_main_publish(
    webview: tauri::Webview,
    app: AppHandle,
    publish: MainPublish,
) -> Result<(), String> {
    if webview.label() != MAIN_WINDOW {
        return Err("Only main may publish.".to_string());
    }
    if publish.seq == 0 {
        if !MAIN_READY.swap(true, Ordering::SeqCst) {
            tracing::info!(
                "Spike hidden-main: main listening visibility={} at_ms={:.0}",
                publish.visibility,
                publish.main_at_ms
            );
        }
        return Ok(());
    }
    {
        let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(run) = run.as_mut().filter(|r| r.id == publish.run) {
            run.published += 1;
            *run.main_visibility
                .entry(publish.visibility.clone())
                .or_insert(0) += 1;
            span(&mut run.main_raf, publish.raf_ticks);
        }
    }
    app.emit_to(
        EventTarget::Webview {
            label: RECEIVER.to_string(),
        },
        SNAPSHOT_EVENT,
        serde_json::json!({ "run": publish.run, "seq": publish.seq, "snapshot": publish.snapshot }),
    )
    .map_err(|e| e.to_string())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiverAck {
    run: i64,
    seq: u64,
    chars: u64,
    received_at_ms: f64,
    visibility: String,
    raf_ticks: u64,
}

/// The receiver acknowledges a snapshot (granted to `spike-receiver`).
#[tauri::command]
pub async fn spike_receiver_ack(webview: tauri::Webview, ack: ReceiverAck) -> Result<(), String> {
    let at = Instant::now();
    if webview.label() != RECEIVER {
        return Err("Only the receiver may acknowledge.".to_string());
    }
    if ack.seq == 0 {
        if !RECEIVER_READY.swap(true, Ordering::SeqCst) {
            tracing::info!(
                "Spike hidden-main: receiver listening visibility={}",
                ack.visibility
            );
        }
        return Ok(());
    }
    let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(run) = run.as_mut().filter(|r| r.id == ack.run) else {
        return Ok(());
    };
    run.snapshots += 1;
    *run.receiver_visibility.entry(ack.visibility).or_insert(0) += 1;
    span(&mut run.receiver_raf, ack.raf_ticks);
    if ack.seq < run.max_seq {
        run.out_of_order += 1;
    }
    run.max_seq = run.max_seq.max(ack.seq);
    let last = usize::try_from(ack.seq)
        .unwrap_or(usize::MAX)
        .min(run.emitted.len());
    if last == 0 {
        return Ok(());
    }
    if run.chars[last - 1] != ack.chars {
        run.chars_bad += 1;
    }
    for i in 0..last {
        if run.acked[i].is_none() {
            run.acked[i] = Some(at);
            run.acked_js_ms[i] = Some(ack.received_at_ms - run.emitted_wall_ms[i]);
        }
    }
    Ok(())
}

/// Called when the main window reports ready.
pub fn start(app: &AppHandle) {
    let named = std::env::var_os(crate::launch_probe::PROBE_ENV).as_deref()
        == Some(std::ffi::OsStr::new(PROBE_NAME));
    if !named || !crate::profile::active().is_separate() || STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tracing::info!("Spike hidden-main: start");
        match run(&app).await {
            Ok(()) => tracing::info!("Spike hidden-main: DONE"),
            Err(e) => tracing::error!("Spike hidden-main: ERROR {e}"),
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

fn to_main() -> EventTarget {
    EventTarget::Webview {
        label: MAIN_WINDOW.to_string(),
    }
}

fn window_state(window: &tauri::Window) -> String {
    format!(
        "rust_minimized={} rust_visible={}",
        window
            .is_minimized()
            .map_or_else(|e| format!("err({e})"), |v| v.to_string()),
        window
            .is_visible()
            .map_or_else(|e| format!("err({e})"), |v| v.to_string()),
    )
}

async fn run(app: &AppHandle) -> Result<(), String> {
    let throttling = std::env::var(THROTTLING_ENV).unwrap_or_else(|_| "default".to_string());
    let main = crate::background::main_window(app).ok_or("no main window")?;
    main.set_size(LogicalSize::new(1000.0, 700.0))
        .and_then(|()| main.set_position(LogicalPosition::new(0.0, 0.0)))
        .map_err(|e| format!("main could not be placed: {e}"))?;

    // Main hears the spike: hello until it answers.
    for _ in 0..600 {
        if MAIN_READY.load(Ordering::SeqCst) {
            break;
        }
        app.emit_to(
            to_main(),
            TOKEN_EVENT,
            serde_json::json!({ "kind": "hello" }),
        )
        .map_err(|e| e.to_string())?;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !MAIN_READY.load(Ordering::SeqCst) {
        return Err("main did not answer the spike's hello within 60 s".to_string());
    }

    let receiver = crate::profile::webview_defaults(WebviewWindowBuilder::new(
        app,
        RECEIVER,
        WebviewUrl::App("spike-receiver".into()),
    ))
    .title("Spike receiver")
    .inner_size(420.0, 240.0)
    .position(560.0, 380.0)
    .always_on_top(true)
    .focused(true)
    .build()
    .map_err(|e| format!("the receiver could not open: {e}"))?;
    wait_for("the receiver's first ack", 60, || {
        RECEIVER_READY.load(Ordering::SeqCst)
    })
    .await?;
    tracing::info!(
        "Spike hidden-main: setup os={} arch={} throttling={throttling}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    tokio::time::sleep(Duration::from_secs(3)).await;

    let mut id: i64 = 0;
    let mut runs = |state: &'static str, dwell: &'static str| {
        let app = app.clone();
        let main = main.clone();
        let receiver = receiver.clone();
        let throttling = throttling.clone();
        id += 2;
        let first = id - 1;
        async move {
            for (offset, mode) in [Mode::Direct, Mode::Raf].into_iter().enumerate() {
                if let Err(e) = receiver.set_focus() {
                    tracing::warn!("Spike hidden-main: receiver focus failed: {e}");
                }
                stream(
                    &app,
                    &main,
                    first + offset as i64,
                    state,
                    dwell,
                    mode,
                    &throttling,
                )
                .await?;
            }
            Ok::<(), String>(())
        }
    };

    runs("visible", "0s").await?;

    // Minimised.
    main.minimize().map_err(|e| format!("minimise: {e}"))?;
    wait_for("main minimised", 10, || {
        main.is_minimized().unwrap_or(false)
    })
    .await?;
    let hidden_at = tokio::time::Instant::now();
    tracing::info!("Spike hidden-main: main minimised {}", window_state(&main));
    tokio::time::sleep_until(hidden_at + SHORT_DWELL).await;
    runs("minimised", "60s").await?;
    tokio::time::sleep_until(hidden_at + LONG_DWELL).await;
    runs("minimised", "330s").await?;

    // Back, then hidden as close_to_tray hides it (background.rs).
    main.unminimize()
        .and_then(|()| main.show())
        .map_err(|e| format!("restore: {e}"))?;
    wait_for("main restored", 10, || {
        !main.is_minimized().unwrap_or(true) && main.is_visible().unwrap_or(false)
    })
    .await?;
    tokio::time::sleep(Duration::from_secs(5)).await;
    main.hide().map_err(|e| format!("hide: {e}"))?;
    wait_for("main hidden", 10, || !main.is_visible().unwrap_or(true)).await?;
    let hidden_at = tokio::time::Instant::now();
    tracing::info!("Spike hidden-main: main hidden {}", window_state(&main));
    tokio::time::sleep_until(hidden_at + SHORT_DWELL).await;
    runs("tray-hidden", "60s").await?;
    tokio::time::sleep_until(hidden_at + LONG_DWELL).await;
    runs("tray-hidden", "330s").await?;

    main.show().map_err(|e| format!("show: {e}"))?;
    Ok(())
}

async fn stream(
    app: &AppHandle,
    main: &tauri::Window,
    id: i64,
    state: &str,
    dwell: &str,
    mode: Mode,
    throttling: &str,
) -> Result<(), String> {
    let before = window_state(main);
    *RUN.lock().unwrap_or_else(|e| e.into_inner()) = Some(Run::new(id));
    let start = tokio::time::Instant::now();
    let mut next = start;
    let mut seq: u64 = 0;
    let mut chars: u64 = 0;
    let mut emit_errors = 0u32;
    while next.duration_since(start) < STREAM {
        tokio::time::sleep_until(next).await;
        let gap = CADENCE_MS[usize::try_from(seq).unwrap_or(0) % CADENCE_MS.len()];
        let word = WORDS[usize::try_from(seq).unwrap_or(0) % WORDS.len()];
        seq += 1;
        chars += word.chars().count() as u64;
        {
            let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(run) = run.as_mut() {
                run.emitted.push(Instant::now());
                run.emitted_wall_ms.push(now_ms());
                run.chars.push(chars);
                run.acked.push(None);
                run.acked_js_ms.push(None);
            }
        }
        if app
            .emit_to(
                to_main(),
                TOKEN_EVENT,
                serde_json::json!({ "kind": "token", "run": id, "seq": seq, "mode": mode.name(), "delta": word }),
            )
            .is_err()
        {
            emit_errors += 1;
        }
        next += Duration::from_millis(gap);
    }
    tokio::time::sleep(DRAIN).await;
    let after = window_state(main);
    let Some(run) = RUN.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return Err("the run's record is gone".to_string());
    };
    report(
        app,
        &run,
        state,
        dwell,
        mode,
        throttling,
        &before,
        &after,
        emit_errors,
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn report(
    app: &AppHandle,
    run: &Run,
    state: &str,
    dwell: &str,
    mode: Mode,
    throttling: &str,
    before: &str,
    after: &str,
    emit_errors: u32,
) {
    let emitted = run.emitted.len();
    let mut delays: Vec<f64> = Vec::new();
    let mut js: Vec<f64> = Vec::new();
    let mut csv = String::from("seq,emitted_wall_ms,delay_ms,js_delay_ms\n");
    for i in 0..emitted {
        let delay = run.acked[i].map(|a| a.duration_since(run.emitted[i]).as_secs_f64() * 1000.0);
        if let Some(d) = delay {
            delays.push(d);
        }
        if let Some(j) = run.acked_js_ms[i] {
            js.push(j);
        }
        csv.push_str(&format!(
            "{},{:.3},{},{}\n",
            i + 1,
            run.emitted_wall_ms[i],
            delay.map_or_else(String::new, |d| format!("{d:.3}")),
            run.acked_js_ms[i].map_or_else(String::new, |d| format!("{d:.3}")),
        ));
    }
    let received = delays.len();
    let over = delays.iter().filter(|d| **d >= LIMIT_MS).count();
    delays.sort_by(f64::total_cmp);
    js.sort_by(f64::total_cmp);
    let max = delays.last().copied().unwrap_or(f64::NAN);
    let verdict = if received == emitted && emitted > 0 && over == 0 {
        "PASS"
    } else {
        "FAIL"
    };
    let raf =
        |r: Option<(u64, u64)>| r.map_or_else(|| "none".to_string(), |(a, b)| (b - a).to_string());
    tracing::info!(
        "Spike hidden-main: RESULT os={} throttling={throttling} state={state} dwell={dwell} mode={} run={} emitted={emitted} received={received} missing={} published={} snapshots={} out_of_order={} chars_bad={} emit_errors={emit_errors} p50_ms={:.1} p95_ms={:.1} max_ms={:.1} over250={over} js_p50_ms={:.1} js_p95_ms={:.1} js_max_ms={:.1} main_vis={} main_raf_ticks={} receiver_vis={} receiver_raf_ticks={} before=[{before}] after=[{after}] verdict={verdict}",
        std::env::consts::OS,
        mode.name(),
        run.id,
        emitted - received,
        run.published,
        run.snapshots,
        run.out_of_order,
        run.chars_bad,
        percentile(&delays, 0.50),
        percentile(&delays, 0.95),
        max,
        percentile(&js, 0.50),
        percentile(&js, 0.95),
        js.last().copied().unwrap_or(f64::NAN),
        counts(&run.main_visibility),
        raf(run.main_raf),
        counts(&run.receiver_visibility),
        raf(run.receiver_raf),
    );
    match crate::profile::app_data_dir(app) {
        Ok(dir) => {
            let folder = dir.join("spike-hidden-main");
            let path = folder.join(format!(
                "run-{:02}-{throttling}-{state}-{dwell}-{}.csv",
                run.id,
                mode.name()
            ));
            if let Err(e) =
                std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&path, csv))
            {
                tracing::warn!("Spike hidden-main: csv not written: {e}");
            }
        }
        Err(e) => tracing::warn!("Spike hidden-main: no data dir for the csv: {e}"),
    }
}
