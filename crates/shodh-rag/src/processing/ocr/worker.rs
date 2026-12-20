//! OCR in a short-lived child process.
//!
//! The app reads scans in a child process (its own executable started with
//! [`WORKER_ARG`]) instead of in its own: PP-OCRv6's ONNX sessions and the
//! Windows.Data.Pdf / Windows OCR path run there, at below-normal priority.
//! The parent ([`OcrWorker`]) starts the child on the first scan, sends it one
//! file at a time as a JSON line ([`Request`]) and reads its replies, one JSON
//! line each ([`Reply`]): a line per page while it reads, then the text of
//! every page or the error. A child that is idle is stopped
//! ([`crate::lazy_model::IdleUnload`]), so its memory is returned to the
//! system in full; one that stops answering is killed. On Windows the child
//! is in a job object that kills it when the app exits, however it exits.
//!
//! Reads the user waits for (a window on screen, a pasted image) go to a
//! second child at normal priority ([`screen_ocr_worker`]), so they never
//! queue behind indexing: the image is sent in the request itself, never
//! written to a file, and the reply is each line with its box
//! ([`Reply::Lines`]).

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::priority::BelowNormal;
use super::{LineBox, OcrPages, OcrPriority, OcrSettings, PpOcr};

/// The argument that starts an executable as the OCR child (see the app's
/// `main`).
pub const WORKER_ARG: &str = "--ocr-worker";

/// The argument that starts the OCR child at normal priority
/// ([`OcrPriority::Normal`]); without it the child reads below normal.
pub const NORMAL_PRIORITY_ARG: &str = "--ocr-priority=normal";

/// How the child was asked to run, from its arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorkerArgs {
    pub priority: OcrPriority,
}

impl WorkerArgs {
    /// The child's settings from its arguments; arguments it does not know
    /// (the program's own, a test harness's) are ignored.
    pub fn parse<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let normal = args
            .into_iter()
            .any(|arg| arg.as_ref() == OsStr::new(NORMAL_PRIORITY_ARG));
        Self {
            priority: if normal {
                OcrPriority::Normal
            } else {
                OcrPriority::Background
            },
        }
    }
}

/// A child that read nothing for this long is stopped (its memory goes back
/// to the system); the next scan starts another.
pub const IDLE: Duration = Duration::from_secs(60);

/// Longest a page may take before the child is taken to be stuck and killed.
pub const PAGE_TIMEOUT: Duration = Duration::from_secs(300);

/// Longest the screen worker's child may take to answer one image
/// ([`screen_ocr_worker`]) before it is taken to be stuck and killed. Its
/// reads block the next pasted image or window read, so [`PAGE_TIMEOUT`]
/// (sized for a 300 dpi scan page read below normal priority) is far too
/// long. This covers the worst case of a read the user waits for: the child
/// starting cold and loading PP-OCRv6 (a few seconds; up to about ten on a
/// slow laptop with a cold disk), then reading an image of at most
/// [`super::raster::MAX_PIXELS`] at normal priority.
pub const SCREEN_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// `CreateProcess` flag: no console window for the child.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// `CreateProcess` flag: the child's process runs below normal priority.
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

/// How a child is started for `priority`: arguments after the command's own,
/// and its Windows process creation flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChildSpawn {
    extra_args: &'static [&'static str],
    #[cfg_attr(not(windows), allow(dead_code))]
    creation_flags: u32,
}

impl ChildSpawn {
    fn at(priority: OcrPriority) -> Self {
        match priority {
            OcrPriority::Background => Self {
                extra_args: &[],
                creation_flags: CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS,
            },
            OcrPriority::Normal => Self {
                extra_args: &[NORMAL_PRIORITY_ARG],
                creation_flags: CREATE_NO_WINDOW,
            },
        }
    }
}

/// Which engine the child reads with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkerEngine {
    /// PP-OCRv6 from `Request::model_dir`.
    PpOcr,
    /// Windows OCR (Windows.Data.Pdf renders PDF pages).
    System,
}

/// What kind of file the child reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Pdf,
    Image,
}

/// One file to read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub kind: FileKind,
    pub path: PathBuf,
    pub engine: WorkerEngine,
    /// The PP-OCRv6 model directory (for [`WorkerEngine::PpOcr`]).
    pub model_dir: Option<PathBuf>,
    /// Resolution PDF pages are rendered at for PP-OCRv6.
    pub dpi: u32,
    /// Resolution PDF pages are rendered at for Windows OCR (`None`: 96 dpi).
    pub system_dpi: Option<u32>,
    /// A legacy Office file to read as text instead of a scan
    /// ([`OcrWorker::read_legacy_office`]); the engine fields are unused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub office: Option<OfficeKind>,
    /// An image to read from memory (a PNG, base64): `path` and `kind` are
    /// then not read, and the reply is [`Reply::Lines`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_png: Option<String>,
}

/// A legacy Office file the child reads (`processing::formats`): office_oxide's
/// binary readers run there, so a file that makes them hang or exhaust memory
/// stops only the child.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OfficeKind {
    /// Word 97 and later (`.doc`): one page, its text.
    Doc,
    /// PowerPoint 97 and later (`.ppt`): a page per slide.
    Ppt,
}

impl OfficeKind {
    /// The application's name, as its errors say it.
    pub fn name(self) -> &'static str {
        match self {
            OfficeKind::Doc => "Word",
            OfficeKind::Ppt => "PowerPoint",
        }
    }
}

/// The child reading legacy Office files has at most this much memory (a Windows
/// job limit, or `RLIMIT_AS`/`RLIMIT_DATA` on Unix): a document of the largest size
/// read (100 MB) needs a few times that, never gigabytes.
pub const OFFICE_MEMORY_LIMIT: usize = 1024 * 1024 * 1024;

/// Set in the environment of a child started with a memory limit, which the child
/// applies to itself before it serves (Unix; on Windows its job holds the limit).
pub const MEMORY_LIMIT_ENV: &str = "SHODH_WORKER_MEMORY_LIMIT";

/// How long a legacy Office file of `bytes` may take in the child: 10 s, and a
/// second per 10 MB more. Reading one takes well under a second a megabyte.
pub fn office_time_budget(bytes: u64) -> Duration {
    Duration::from_secs(10 + bytes / (10 * 1024 * 1024))
}

/// Why the child stopped without answering.
#[derive(Debug, thiserror::Error)]
pub enum WorkerStopped {
    #[error("the OCR process did not answer for {0} s and was stopped")]
    TimedOut(u64),
    #[error("the OCR process ended while reading")]
    Ended,
}

/// One reply line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "lowercase")]
pub enum Reply {
    /// The lines read on an image sent in memory ([`Request::image_png`]),
    /// with their boxes in the pixels of that image (`width` x `height`).
    Lines {
        id: u64,
        width: u32,
        height: u32,
        lines: Vec<LineBox>,
    },
    /// Page `page` of `pages` is being read (1-based).
    Page {
        id: u64,
        page: usize,
        pages: usize,
    },
    /// The text of every page, in order (one for an image), and the pages
    /// (1-based) that could not be read, which read as empty.
    Done {
        id: u64,
        pages: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        failed_pages: Vec<usize>,
        /// Why the first failed page could not be read.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first_error: Option<String>,
    },
    Failed {
        id: u64,
        error: String,
    },
}

// ── The child ──────────────────────────────────────────────────────────────

/// Serves requests from `input` until it closes, writing replies to
/// `output`, below normal priority ([`serve_with`]).
pub fn serve(input: impl BufRead, output: impl Write) -> Result<()> {
    serve_with(WorkerArgs::default(), input, output)
}

/// Serves requests from `input` until it closes, writing replies to
/// `output`. At [`OcrPriority::Background`] the serving thread and the
/// threads ONNX Runtime starts run below normal priority; at
/// [`OcrPriority::Normal`] neither is lowered. The PP-OCRv6 model is loaded
/// on its first request and kept while the child runs.
pub fn serve_with(args: WorkerArgs, input: impl BufRead, mut output: impl Write) -> Result<()> {
    let _below_normal = (args.priority == OcrPriority::Background).then(BelowNormal::new);
    #[cfg(unix)]
    if let Some(limit) = std::env::var(MEMORY_LIMIT_ENV)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        limit_own_memory(limit);
    }
    let mut model: Option<(PathBuf, PpOcr)> = None;
    for line in input.lines() {
        let line = line.context("reading a request")?;
        if line.trim().is_empty() {
            continue;
        }
        let request: Request = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(e) => {
                write_reply(
                    &mut output,
                    &Reply::Failed {
                        id: 0,
                        error: format!("unreadable request: {e}"),
                    },
                )?;
                continue;
            }
        };
        let id = request.id;
        if let Some(png) = &request.image_png {
            let reply = match read_lines(&request, png, &mut model, args.priority) {
                Ok((width, height, lines)) => Reply::Lines {
                    id,
                    width,
                    height,
                    lines,
                },
                Err(e) => Reply::Failed {
                    id,
                    error: format!("{e:#}"),
                },
            };
            write_reply(&mut output, &reply)?;
            continue;
        }
        let result = {
            let out = std::cell::RefCell::new(&mut output);
            let on_page = |page: usize, pages: usize| {
                let mut out = out.borrow_mut();
                // A parent that stopped reading ends the child at its next read.
                let _ = write_reply(&mut **out, &Reply::Page { id, page, pages });
            };
            read(&request, &mut model, args.priority, &on_page)
        };
        let reply = match result {
            Ok(pages_read) => Reply::Done {
                id,
                pages: pages_read.texts,
                failed_pages: pages_read.failed,
                first_error: pages_read.first_error,
            },
            Err(e) => Reply::Failed {
                id,
                error: format!("{e:#}"),
            },
        };
        write_reply(&mut output, &reply)?;
    }
    Ok(())
}

/// [`serve_with`] over this process's standard input and output, at the
/// priority its arguments ask for ([`WorkerArgs`]): the OCR child's entry
/// point. Ends the process ([`end_process`]) when its input closes.
pub fn serve_stdio() -> ! {
    let args = WorkerArgs::parse(std::env::args_os().skip(1));
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let code = match serve_with(args, stdin.lock(), stdout.lock()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("OCR worker: {e:#}");
            1
        }
    };
    end_process(code)
}

/// Ends this process with `code` without running the libraries' unload
/// code (Windows: `TerminateProcess` on itself rather than `ExitProcess`).
///
/// A process that ran ONNX Runtime and then rendered with Windows.Data.Pdf
/// did not finish exiting (measured on an Intel GPU): after `main` returned,
/// one thread spun forever inside the GPU driver's user-mode Direct3D 11 DLL
/// (`igd10um64xe.dll`), and the exiting process could no longer be killed.
/// The process had also loaded Direct3D 12 and DirectML; the reverse order
/// (Windows.Data.Pdf first) exited. Ending the process without unload
/// notifications skips the code that spun.
/// Output is flushed first; nothing else of the process needs its unload code.
pub fn end_process(code: i32) -> ! {
    use std::io::Write as _;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn TerminateProcess(process: isize, exit_code: u32) -> i32;
        }
        // SAFETY: terminates this process; the pseudo handle is always valid.
        unsafe {
            TerminateProcess(GetCurrentProcess(), code as u32);
        }
    }
    std::process::exit(code)
}

fn write_reply(output: &mut impl Write, reply: &Reply) -> Result<()> {
    let mut line = serde_json::to_vec(reply)?;
    line.push(b'\n');
    output.write_all(&line)?;
    output.flush()?;
    Ok(())
}

/// The PP-OCRv6 model of `request`'s model directory, loaded at `priority`
/// unless it is the one already loaded.
fn model_for<'a>(
    request: &Request,
    model: &'a mut Option<(PathBuf, PpOcr)>,
    priority: OcrPriority,
) -> Result<&'a PpOcr> {
    let dir = request
        .model_dir
        .as_ref()
        .context("no OCR model directory was given")?;
    if model.as_ref().is_none_or(|(loaded, _)| loaded != dir) {
        *model = None;
        let settings = OcrSettings {
            priority,
            ..OcrSettings::default()
        };
        *model = Some((dir.clone(), PpOcr::load_with(dir, settings)?));
    }
    let (_, ocr) = model.as_ref().context("the OCR model is not loaded")?;
    Ok(ocr)
}

/// The lines on the image of `request` ([`Request::image_png`], given as
/// `png`): its size and each line with its box in its pixels. The image is
/// decoded in memory; nothing is written to disk.
fn read_lines(
    request: &Request,
    png: &str,
    model: &mut Option<(PathBuf, PpOcr)>,
    priority: OcrPriority,
) -> Result<(u32, u32, Vec<LineBox>)> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(png)
        .context("the image is not base64")?;
    let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .context("decoding the image")?;
    drop(bytes);
    let (width, height) = (img.width(), img.height());
    let lines = match request.engine {
        WorkerEngine::PpOcr => {
            let ocr = model_for(request, model, priority)?;
            // A huge image is read scaled down (as scans are); its boxes are
            // given back in the image's own pixels.
            let rgb = super::raster::limit_size(img.to_rgb8());
            drop(img);
            let (sx, sy) = super::scale_factors(rgb.dimensions(), (width, height));
            let mut lines = ocr.read_lines(&rgb)?;
            for line in &mut lines {
                line.bounds = line.bounds.scaled(sx, sy);
            }
            lines
        }
        WorkerEngine::System => system_lines(img.to_rgba8())?,
    };
    Ok((width, height, lines))
}

#[cfg(windows)]
fn system_lines(img: image::RgbaImage) -> Result<Vec<LineBox>> {
    crate::processing::windows_ocr::ocr_lines_rgba(img.width(), img.height(), img.as_raw())
}

#[cfg(not(windows))]
fn system_lines(_img: image::RgbaImage) -> Result<Vec<LineBox>> {
    bail!("the system OCR exists only on Windows")
}

fn read(
    request: &Request,
    model: &mut Option<(PathBuf, PpOcr)>,
    priority: OcrPriority,
    on_page: &dyn Fn(usize, usize),
) -> Result<OcrPages> {
    if let Some(office) = request.office {
        return read_legacy_office(office, &request.path);
    }
    match request.engine {
        WorkerEngine::PpOcr => {
            let ocr = model_for(request, model, priority)?;
            match request.kind {
                FileKind::Pdf => {
                    let bytes = std::fs::read(&request.path)
                        .with_context(|| format!("reading {}", request.path.display()))?;
                    super::read_pdf(ocr, &bytes, request.dpi, &request.path, on_page)
                }
                FileKind::Image => Ok(OcrPages {
                    texts: vec![super::read_image(ocr, &request.path)?],
                    ..OcrPages::default()
                }),
            }
        }
        WorkerEngine::System => read_system(request, on_page),
    }
}

/// The text of a legacy Office file, read in this (child) process: one page for a
/// `.doc`, a page per slide for a `.ppt`.
pub fn read_legacy_office(kind: OfficeKind, path: &Path) -> Result<OcrPages> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let texts = match kind {
        OfficeKind::Doc => vec![crate::processing::formats::doc_text(&bytes)?],
        OfficeKind::Ppt => crate::processing::formats::ppt_slides(&bytes)?,
    };
    Ok(OcrPages {
        texts,
        ..OcrPages::default()
    })
}

/// Caps this process's memory at `bytes`: an allocation past it fails, which ends
/// the process (the parent then reports the file).
#[cfg(unix)]
fn limit_own_memory(bytes: u64) {
    let rlimit = |bytes: u64| libc::rlimit {
        rlim_cur: bytes as libc::rlim_t,
        rlim_max: bytes as libc::rlim_t,
    };
    // SAFETY: setrlimit reads the struct passed; lowering a limit cannot fail
    // in a way that harms the process.
    unsafe {
        // Address space also counts what is only reserved (thread stacks, the
        // executable's mappings): twice the heap limit.
        #[cfg(not(target_os = "macos"))]
        libc::setrlimit(libc::RLIMIT_AS, &rlimit(bytes.saturating_mul(2)));
        libc::setrlimit(libc::RLIMIT_DATA, &rlimit(bytes));
    }
}

#[cfg(windows)]
fn read_system(request: &Request, on_page: &dyn Fn(usize, usize)) -> Result<OcrPages> {
    use crate::processing::windows_ocr;
    match request.kind {
        FileKind::Pdf => windows_ocr::ocr_pdf_pages(&request.path, request.system_dpi, on_page),
        FileKind::Image => Ok(OcrPages {
            texts: vec![windows_ocr::ocr_image(&request.path)?],
            ..OcrPages::default()
        }),
    }
}

#[cfg(not(windows))]
fn read_system(_request: &Request, _on_page: &dyn Fn(usize, usize)) -> Result<OcrPages> {
    bail!("the system OCR exists only on Windows")
}

// ── The parent ─────────────────────────────────────────────────────────────

/// How to start the child: an executable and its arguments (the app passes
/// its own executable and [`WORKER_ARG`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Environment variables set for the child (beyond this process's).
    pub env: Vec<(OsString, OsString)>,
}

impl WorkerCommand {
    /// This executable started as the OCR child.
    pub fn current_exe() -> Result<Self> {
        Ok(Self {
            program: std::env::current_exe().context("locating this executable")?,
            args: vec![WORKER_ARG.into()],
            env: Vec::new(),
        })
    }
}

/// A running child: its pipes, the reader of its replies and (Windows) the
/// job that kills it with this process.
struct Running {
    child: Child,
    stdin: Option<ChildStdin>,
    replies: Receiver<std::io::Result<String>>,
    #[cfg(windows)]
    _job: job::KillOnClose,
}

impl Running {
    /// Starts the child of `command`. At [`OcrPriority::Normal`] it is given
    /// [`NORMAL_PRIORITY_ARG`] (after the command's own arguments) and, on
    /// Windows, is not started in the below-normal priority class.
    fn start(
        command: &WorkerCommand,
        memory_limit: Option<usize>,
        priority: OcrPriority,
    ) -> Result<Self> {
        let mut cmd = Command::new(&command.program);
        cmd.args(&command.args)
            .envs(command.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let spawn = ChildSpawn::at(priority);
        cmd.args(spawn.extra_args);
        // A Unix child caps its own memory; on Windows its job does.
        if let Some(limit) = memory_limit {
            cmd.env(MEMORY_LIMIT_ENV, limit.to_string());
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(spawn.creation_flags);
        }
        let mut child = cmd
            .spawn()
            .with_context(|| format!("starting the OCR process {}", command.program.display()))?;
        #[cfg(windows)]
        let job = match job::KillOnClose::with_memory_limit(memory_limit)
            .and_then(|job| job.assign(&child).map(|()| job))
        {
            Ok(job) => job,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.context("putting the OCR process in a job"));
            }
        };
        let stdout = child
            .stdout
            .take()
            .context("the OCR process has no output")?;
        let stdin = child.stdin.take();
        let (tx, replies) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("shodh-ocr-replies".to_string())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    if tx.send(line).is_err() {
                        return;
                    }
                }
            })
            .context("starting the OCR reply reader")?;
        tracing::info!(pid = child.id(), "OCR process started");
        Ok(Self {
            child,
            stdin,
            replies,
            #[cfg(windows)]
            _job: job,
        })
    }

    fn send(&mut self, request: &Request) -> Result<()> {
        let stdin = self.stdin.as_mut().context("the OCR process was stopped")?;
        let mut line = serde_json::to_vec(request)?;
        line.push(b'\n');
        stdin.write_all(&line)?;
        stdin.flush()?;
        Ok(())
    }

    /// Ends the child: its input is closed, which ends it; one still running
    /// after a moment is killed.
    fn stop(mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
        tracing::info!("OCR process stopped");
    }

    fn kill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        tracing::warn!("OCR process killed");
    }
}

struct State {
    running: Option<Running>,
    last_used: Instant,
    next_id: u64,
}

/// The parent's handle on the OCR child: started on first use, one file at a
/// time, stopped when idle.
pub struct OcrWorker {
    command: WorkerCommand,
    model_dir: Mutex<Option<PathBuf>>,
    state: Mutex<State>,
    page_timeout: Duration,
    /// The child's memory cap ([`Self::with_memory_limit`]).
    memory_limit: Option<usize>,
    /// Whose work the child reads for ([`Self::with_priority`]).
    priority: OcrPriority,
}

/// What the child answered a request with.
enum Answer {
    Pages(OcrPages),
    Lines {
        width: u32,
        height: u32,
        lines: Vec<LineBox>,
    },
}

/// The worker for reads the user waits for (a window on screen, a pasted
/// image): a child of its own at normal priority ([`OcrPriority::Normal`]),
/// so these reads never queue behind indexing, reading with the PP-OCRv6
/// model in `model_dir`. A child silent for [`SCREEN_READ_TIMEOUT`] is
/// killed. Its child starts on the first read; stop it when idle
/// ([`crate::lazy_model::IdleUnload`], [`IDLE`]) as the indexing one is.
pub fn screen_ocr_worker(command: WorkerCommand, model_dir: Option<PathBuf>) -> Arc<OcrWorker> {
    let worker = OcrWorker::with_page_timeout(command, SCREEN_READ_TIMEOUT)
        .with_priority(OcrPriority::Normal);
    worker.set_model_dir(model_dir);
    Arc::new(worker)
}

impl std::fmt::Debug for OcrWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OcrWorker")
            .field("command", &self.command)
            .finish_non_exhaustive()
    }
}

impl OcrWorker {
    pub fn new(command: WorkerCommand) -> Self {
        Self::with_page_timeout(command, PAGE_TIMEOUT)
    }

    pub fn with_page_timeout(command: WorkerCommand, page_timeout: Duration) -> Self {
        Self {
            command,
            model_dir: Mutex::new(None),
            state: Mutex::new(State {
                running: None,
                last_used: Instant::now(),
                next_id: 1,
            }),
            page_timeout,
            memory_limit: None,
            priority: OcrPriority::Background,
        }
    }

    /// This worker's child with at most `bytes` of memory: an allocation past it
    /// ends the child, not this process.
    pub fn with_memory_limit(mut self, bytes: usize) -> Self {
        self.memory_limit = Some(bytes);
        self
    }

    /// This worker's child reading at `priority` (the process, its serving
    /// thread and its model's threads).
    pub fn with_priority(mut self, priority: OcrPriority) -> Self {
        self.priority = priority;
        self
    }

    /// Whose work this worker's child reads for.
    pub fn priority(&self) -> OcrPriority {
        self.priority
    }

    /// How the child is started.
    pub fn command(&self) -> &WorkerCommand {
        &self.command
    }

    /// Reads the legacy Office file at `path` in the child, within
    /// [`office_time_budget`]: the text of each page (one for a `.doc`, a slide
    /// each for a `.ppt`). A child that takes longer is killed, and one that ends
    /// (out of memory, a crash) is reported; either way only the child stops.
    pub fn read_legacy_office(
        &self,
        kind: OfficeKind,
        path: &Path,
    ) -> std::result::Result<Vec<String>, crate::processing::formats::LegacyOfficeError> {
        use crate::processing::formats::LegacyOfficeError;
        let name = kind.name();
        let budget = office_time_budget(std::fs::metadata(path).map_or(0, |m| m.len()));
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.last_used = Instant::now();
        let id = state.next_id;
        state.next_id += 1;
        let request = Request {
            id,
            kind: FileKind::Pdf,
            path: path.to_path_buf(),
            engine: WorkerEngine::System,
            model_dir: None,
            dpi: 0,
            system_dpi: None,
            office: Some(kind),
            image_png: None,
        };
        // A child that ended since its last file is started again once; one that
        // will not take the request then has ended, like one ending while reading.
        let mut sent = false;
        for _ in 0..2 {
            if state.running.is_none() {
                match Running::start(&self.command, self.memory_limit, self.priority) {
                    Ok(running) => state.running = Some(running),
                    Err(e) => {
                        return Err(LegacyOfficeError::Damaged(
                            name,
                            format!("the reader process could not start: {e:#}"),
                        ))
                    }
                }
            }
            if let Some(running) = state.running.as_mut() {
                if running.send(&request).is_ok() {
                    sent = true;
                    break;
                }
            }
            if let Some(running) = state.running.take() {
                running.kill();
            }
        }
        let result = if sent {
            self.await_reply(&mut state, id, &|_, _| {}, budget)
        } else {
            if let Some(running) = state.running.take() {
                running.kill();
            }
            Err(WorkerStopped::Ended.into())
        };
        state.last_used = Instant::now();
        match result {
            Ok(pages) => Ok(pages.texts),
            Err(e) => Err(match e.downcast_ref::<WorkerStopped>() {
                Some(WorkerStopped::TimedOut(_)) => LegacyOfficeError::TimedOut(name),
                Some(WorkerStopped::Ended) => LegacyOfficeError::TooMuchMemory(name),
                // The child's own error, which already says what is wrong.
                None => LegacyOfficeError::Reported(format!("{e:#}")),
            }),
        }
    }

    /// The PP-OCRv6 model directory, when the model is installed.
    pub fn model_dir(&self) -> Option<PathBuf> {
        self.model_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The model is installed in `dir` (or, with `None`, not installed).
    pub fn set_model_dir(&self, dir: Option<PathBuf>) {
        *self.model_dir.lock().unwrap_or_else(|e| e.into_inner()) = dir;
    }

    /// Whether the child is running.
    pub fn is_running(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running
            .is_some()
    }

    /// Reads the file at `path` in the child with `engine`; the text of each
    /// page in order (one for an image). `on_page` is called before each
    /// page of a PDF. A page that could not be read reads as empty
    /// ([`Self::read_pages`] says which).
    pub fn read(
        &self,
        kind: FileKind,
        path: &Path,
        engine: WorkerEngine,
        dpi: u32,
        system_dpi: Option<u32>,
        on_page: &dyn Fn(usize, usize),
    ) -> Result<Vec<String>> {
        self.read_pages(kind, path, engine, dpi, system_dpi, on_page)
            .map(|pages_read| pages_read.texts)
    }

    /// [`Self::read`], with the pages that could not be read.
    pub fn read_pages(
        &self,
        kind: FileKind,
        path: &Path,
        engine: WorkerEngine,
        dpi: u32,
        system_dpi: Option<u32>,
        on_page: &dyn Fn(usize, usize),
    ) -> Result<OcrPages> {
        let model_dir = match engine {
            WorkerEngine::PpOcr => {
                Some(self.model_dir().context("the OCR model is not installed")?)
            }
            WorkerEngine::System => None,
        };
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.last_used = Instant::now();
        let id = state.next_id;
        state.next_id += 1;
        let request = Request {
            id,
            kind,
            path: path.to_path_buf(),
            engine,
            model_dir,
            dpi,
            system_dpi,
            office: None,
            image_png: None,
        };
        self.send(&mut state, &request)?;
        let result = self.await_reply(&mut state, id, on_page, self.page_timeout);
        state.last_used = Instant::now();
        result
    }

    /// Reads the PNG image `png` in the child, from memory (nothing is
    /// written to disk), with PP-OCRv6 from [`Self::model_dir`]: the image's
    /// width and height and each line with its box in its pixels.
    pub fn read_lines(&self, png: &[u8]) -> Result<(u32, u32, Vec<LineBox>)> {
        self.read_lines_with(png, WorkerEngine::PpOcr)
    }

    /// [`Self::read_lines`] with `engine`.
    pub fn read_lines_with(
        &self,
        png: &[u8],
        engine: WorkerEngine,
    ) -> Result<(u32, u32, Vec<LineBox>)> {
        use base64::Engine as _;
        let model_dir = match engine {
            WorkerEngine::PpOcr => {
                Some(self.model_dir().context("the OCR model is not installed")?)
            }
            WorkerEngine::System => None,
        };
        let image_png = base64::engine::general_purpose::STANDARD.encode(png);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.last_used = Instant::now();
        let id = state.next_id;
        state.next_id += 1;
        let request = Request {
            id,
            kind: FileKind::Image,
            path: PathBuf::new(),
            engine,
            model_dir,
            dpi: 0,
            system_dpi: None,
            office: None,
            image_png: Some(image_png),
        };
        self.send(&mut state, &request)?;
        let result = self.await_answer(&mut state, id, &|_, _| {}, self.page_timeout);
        state.last_used = Instant::now();
        match result? {
            Answer::Lines {
                width,
                height,
                lines,
            } => Ok((width, height, lines)),
            Answer::Pages(_) => bail!("the OCR process answered an image with pages"),
        }
    }

    /// Sends `request` to the child, starting it first if it is not running;
    /// a child that exited (or whose input broke) is started again once.
    fn send(&self, state: &mut State, request: &Request) -> Result<()> {
        let mut sent = false;
        for _ in 0..2 {
            if state.running.is_none() {
                state.running = Some(Running::start(
                    &self.command,
                    self.memory_limit,
                    self.priority,
                )?);
            }
            let running = state
                .running
                .as_mut()
                .context("the OCR process is not running")?;
            match running.send(request) {
                Ok(()) => {
                    sent = true;
                    break;
                }
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "OCR process did not take a request; restarting it");
                    if let Some(running) = state.running.take() {
                        running.kill();
                    }
                }
            }
        }
        if !sent {
            bail!("the OCR process could not be started");
        }
        Ok(())
    }

    /// The pages the child read for request `id` ([`Self::await_answer`]).
    fn await_reply(
        &self,
        state: &mut State,
        id: u64,
        on_page: &dyn Fn(usize, usize),
        timeout: Duration,
    ) -> Result<OcrPages> {
        match self.await_answer(state, id, on_page, timeout)? {
            Answer::Pages(pages) => Ok(pages),
            Answer::Lines { .. } => bail!("the OCR process answered a file with lines"),
        }
    }

    /// The child's answer to request `id`: progress lines go to `on_page`; a
    /// child silent for `timeout`, or whose output breaks, is killed.
    fn await_answer(
        &self,
        state: &mut State,
        id: u64,
        on_page: &dyn Fn(usize, usize),
        timeout: Duration,
    ) -> Result<Answer> {
        loop {
            let running = state
                .running
                .as_mut()
                .context("the OCR process is not running")?;
            let line = match running.replies.recv_timeout(timeout) {
                Ok(Ok(line)) => line,
                Ok(Err(e)) => {
                    if let Some(running) = state.running.take() {
                        running.kill();
                    }
                    return Err(anyhow!("reading from the OCR process: {e}"));
                }
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(running) = state.running.take() {
                        running.kill();
                    }
                    return Err(WorkerStopped::TimedOut(timeout.as_secs()).into());
                }
                Err(RecvTimeoutError::Disconnected) => {
                    if let Some(running) = state.running.take() {
                        running.kill();
                    }
                    return Err(WorkerStopped::Ended.into());
                }
            };
            match serde_json::from_str::<Reply>(&line) {
                Ok(Reply::Page {
                    id: reply,
                    page,
                    pages,
                }) if reply == id => {
                    // The child cannot be held: a pause or a cancel stops it
                    // (it starts again with the next scan).
                    if let Err(interrupted) = super::gate::before_child_page() {
                        if let Some(running) = state.running.take() {
                            running.kill();
                        }
                        return Err(anyhow::Error::new(interrupted));
                    }
                    on_page(page, pages)
                }
                Ok(Reply::Done {
                    id: reply,
                    pages,
                    failed_pages,
                    first_error,
                }) if reply == id => {
                    return Ok(Answer::Pages(OcrPages {
                        texts: pages,
                        failed: failed_pages,
                        first_error,
                    }))
                }
                Ok(Reply::Lines {
                    id: reply,
                    width,
                    height,
                    lines,
                }) if reply == id => {
                    return Ok(Answer::Lines {
                        width,
                        height,
                        lines,
                    })
                }
                Ok(Reply::Failed { id: reply, error }) if reply == id => {
                    return Err(anyhow!(error))
                }
                // A reply to an earlier request that timed out is skipped.
                Ok(_) => {}
                Err(e) => tracing::debug!(error = %e, "unreadable OCR process line skipped"),
            }
        }
    }

    /// Stops the child now (it is started again on the next scan).
    pub fn stop(&self) {
        let running = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running
            .take();
        if let Some(running) = running {
            running.stop();
        }
    }
}

impl crate::lazy_model::IdleUnload for OcrWorker {
    /// Stops a child that read nothing for `idle`. A child that is reading
    /// holds the lock, so it is never stopped mid-file.
    fn unload_if_idle(&self, idle: Duration) -> bool {
        let Ok(mut state) = self.state.try_lock() else {
            return false;
        };
        if state.running.is_none() || state.last_used.elapsed() < idle {
            return false;
        }
        let running = state.running.take();
        drop(state);
        if let Some(running) = running {
            running.stop();
        }
        true
    }
}

impl Drop for OcrWorker {
    fn drop(&mut self) {
        let running = self
            .state
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .running
            .take();
        if let Some(running) = running {
            running.stop();
        }
    }
}

#[cfg(windows)]
mod job {
    //! A job object that kills its processes when its handle is closed: when
    //! the app exits, crashes or is killed, the OCR child goes with it.

    use anyhow::{bail, Result};
    use std::os::windows::io::AsRawHandle;

    type Handle = isize;

    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimitInformation {
        basic: BasicLimitInformation,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *const core::ffi::c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            class: i32,
            info: *const core::ffi::c_void,
            length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    pub struct KillOnClose(Handle);

    // SAFETY: a job handle may be used and closed from any thread.
    unsafe impl Send for KillOnClose {}

    impl KillOnClose {
        /// A job that kills its processes when closed and, with `memory_limit`,
        /// ends a process that commits more memory than that.
        pub fn with_memory_limit(memory_limit: Option<usize>) -> Result<Self> {
            const JOB_OBJECT_LIMIT_PROCESS_MEMORY: u32 = 0x0100;
            // SAFETY: no security attributes and no name: an anonymous job.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle == 0 {
                bail!(
                    "CreateJobObject failed: {}",
                    std::io::Error::last_os_error()
                );
            }
            let job = Self(handle);
            let info = ExtendedLimitInformation {
                basic: BasicLimitInformation {
                    limit_flags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                        | if memory_limit.is_some() {
                            JOB_OBJECT_LIMIT_PROCESS_MEMORY
                        } else {
                            0
                        },
                    ..Default::default()
                },
                process_memory_limit: memory_limit.unwrap_or(0),
                ..Default::default()
            };
            // SAFETY: `info` is a JOBOBJECT_EXTENDED_LIMIT_INFORMATION of the
            // length passed, alive for the call.
            let ok = unsafe {
                SetInformationJobObject(
                    job.0,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                    (&info as *const ExtendedLimitInformation).cast(),
                    std::mem::size_of::<ExtendedLimitInformation>() as u32,
                )
            };
            if ok == 0 {
                bail!(
                    "SetInformationJobObject failed: {}",
                    std::io::Error::last_os_error()
                );
            }
            Ok(job)
        }

        pub fn assign(&self, child: &std::process::Child) -> Result<()> {
            // SAFETY: both handles are valid for the call.
            let ok = unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as Handle) };
            if ok == 0 {
                bail!(
                    "AssignProcessToJobObject failed: {}",
                    std::io::Error::last_os_error()
                );
            }
            Ok(())
        }
    }

    impl Drop for KillOnClose {
        fn drop(&mut self) {
            // SAFETY: the handle is owned and closed once; closing it kills
            // the processes still in the job.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn the_job_limit_structure_has_the_windows_layout() {
            // JOBOBJECT_EXTENDED_LIMIT_INFORMATION is 144 bytes on 64-bit Windows.
            #[cfg(target_pointer_width = "64")]
            assert_eq!(std::mem::size_of::<super::ExtendedLimitInformation>(), 144);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_and_replies_are_json_lines() {
        let request = Request {
            id: 7,
            kind: FileKind::Pdf,
            path: PathBuf::from("C:/docs/scan.pdf"),
            engine: WorkerEngine::PpOcr,
            model_dir: Some(PathBuf::from("C:/models/pp-ocrv6")),
            dpi: 300,
            system_dpi: None,
            office: None,
            image_png: None,
        };
        let line = serde_json::to_string(&request).unwrap();
        assert!(!line.contains('\n'));
        assert!(line.contains("\"engine\":\"ppocr\""), "{line}");
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        let page = serde_json::to_string(&Reply::Page {
            id: 7,
            page: 2,
            pages: 9,
        })
        .unwrap();
        assert_eq!(page, r#"{"reply":"page","id":7,"page":2,"pages":9}"#);
        // Failed pages cross to the parent; a reply without them reads as none.
        let done = Reply::Done {
            id: 7,
            pages: vec!["one".to_string(), String::new()],
            failed_pages: vec![2],
            first_error: Some("page 2 could not be rendered".to_string()),
        };
        let line = serde_json::to_string(&done).unwrap();
        assert_eq!(serde_json::from_str::<Reply>(&line).unwrap(), done);
        assert_eq!(
            serde_json::from_str::<Reply>(r#"{"reply":"done","id":7,"pages":["one"]}"#).unwrap(),
            Reply::Done {
                id: 7,
                pages: vec!["one".to_string()],
                failed_pages: Vec::new(),
                first_error: None,
            }
        );
    }

    /// The child's loop: progress and the result of each request, an error
    /// for a request it cannot read, and the end when its input closes.
    #[test]
    fn the_ocr_worker_answers_each_request_and_ends_with_its_input() {
        let missing = Request {
            id: 1,
            kind: FileKind::Image,
            path: PathBuf::from("missing.png"),
            engine: WorkerEngine::PpOcr,
            model_dir: None,
            dpi: 300,
            system_dpi: None,
            office: None,
            image_png: None,
        };
        let input = format!("{}\nnot json\n\n", serde_json::to_string(&missing).unwrap());
        let mut output = Vec::new();
        serve(input.as_bytes(), &mut output).unwrap();
        let replies: Vec<Reply> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert!(
            matches!(&replies[0], Reply::Failed { id: 1, error } if error.contains("model directory")),
            "{replies:?}"
        );
        assert!(
            matches!(&replies[1], Reply::Failed { id: 0, error } if error.contains("unreadable request")),
            "{replies:?}"
        );
    }

    #[test]
    fn reply_lines_round_trips_as_json() {
        let lines = Reply::Lines {
            id: 9,
            width: 600,
            height: 200,
            lines: vec![LineBox {
                text: "Submit form".to_string(),
                score: 0.96875,
                bounds: crate::processing::ocr::OcrBox {
                    x: 44.5,
                    y: 43.25,
                    width: 153.0,
                    height: 25.5,
                },
            }],
        };
        let line = serde_json::to_string(&lines).unwrap();
        assert!(!line.contains('\n'));
        assert!(line.starts_with(r#"{"reply":"lines","id":9,"#), "{line}");
        assert_eq!(serde_json::from_str::<Reply>(&line).unwrap(), lines);
        // A request without an image reads as one (the indexing child's).
        let request: Request = serde_json::from_str(
            r#"{"id":1,"kind":"image","path":"a.png","engine":"ppocr","model_dir":null,"dpi":300,"system_dpi":null}"#,
        )
        .unwrap();
        assert_eq!(request.image_png, None);
        assert!(!serde_json::to_string(&request)
            .unwrap()
            .contains("image_png"));
    }

    #[test]
    fn normal_priority_arg_is_parsed() {
        assert_eq!(
            WorkerArgs::parse(["--ocr-worker", "--ocr-priority=normal"]).priority,
            OcrPriority::Normal
        );
        assert_eq!(
            WorkerArgs::parse(["--ocr-worker"]).priority,
            OcrPriority::Background
        );
        // Arguments the child does not know (a test harness's) are ignored.
        assert_eq!(
            WorkerArgs::parse(["--exact", "a::test", "--", NORMAL_PRIORITY_ARG]).priority,
            OcrPriority::Normal
        );
        assert_eq!(
            WorkerArgs::parse(Vec::<OsString>::new()),
            WorkerArgs::default()
        );
        assert_eq!(
            OcrWorker::new(cannot_start()).priority(),
            OcrPriority::Background
        );
        assert_eq!(
            screen_ocr_worker(cannot_start(), Some(PathBuf::from("models/pp-ocrv6"))).priority(),
            OcrPriority::Normal
        );
    }

    /// The screen worker's child is started at normal priority: given the
    /// argument that keeps its threads at normal, and (Windows) not in the
    /// below-normal priority class; the indexing child is started below
    /// normal. A screen read that hangs is given up long before a scan page.
    #[test]
    fn the_screen_child_is_started_at_normal_priority() {
        assert_eq!(
            ChildSpawn::at(OcrPriority::Normal),
            ChildSpawn {
                extra_args: &[NORMAL_PRIORITY_ARG],
                creation_flags: CREATE_NO_WINDOW,
            }
        );
        assert_eq!(
            ChildSpawn::at(OcrPriority::Background),
            ChildSpawn {
                extra_args: &[],
                creation_flags: CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS,
            }
        );
        assert_eq!(
            WorkerArgs::parse(ChildSpawn::at(OcrPriority::Normal).extra_args).priority,
            OcrPriority::Normal
        );
        let screen = screen_ocr_worker(cannot_start(), None);
        assert_eq!(screen.page_timeout, SCREEN_READ_TIMEOUT);
        assert_eq!(OcrWorker::new(cannot_start()).page_timeout, PAGE_TIMEOUT);
    }

    /// A command that never starts.
    fn cannot_start() -> WorkerCommand {
        WorkerCommand {
            program: PathBuf::from("this-ocr-worker-does-not-exist"),
            args: Vec::new(),
            env: Vec::new(),
        }
    }

    /// An image sent in the request is read from memory, whatever the
    /// request's path and kind say, and answered with its lines.
    #[test]
    fn request_with_image_png_ignores_path() {
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD
            .encode(crate::processing::ocr::screen_fixture::png());
        let request = |id: u64, engine: WorkerEngine| Request {
            id,
            kind: FileKind::Pdf,
            path: PathBuf::new(),
            engine,
            model_dir: None,
            dpi: 0,
            system_dpi: None,
            office: None,
            image_png: Some(png.clone()),
        };
        let input = [
            request(1, WorkerEngine::PpOcr),
            request(2, WorkerEngine::System),
        ]
        .map(|r| serde_json::to_string(&r).unwrap())
        .join("\n");
        let mut output = Vec::new();
        serve(input.as_bytes(), &mut output).unwrap();
        let replies: Vec<Reply> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(replies.len(), 2, "{replies:?}");
        // PP-OCRv6 needs its model; the empty path was never opened.
        assert!(
            matches!(&replies[0], Reply::Failed { id: 1, error } if error.contains("model directory")),
            "{replies:?}"
        );
        if cfg!(windows) {
            match &replies[1] {
                Reply::Lines {
                    id: 2,
                    width: 600,
                    height: 200,
                    lines,
                } => assert!(
                    lines.iter().any(|l| l.text.contains("Submit form")),
                    "{lines:?}"
                ),
                other => panic!("expected lines: {other:?}"),
            }
        } else {
            assert!(
                matches!(&replies[1], Reply::Failed { id: 2, error } if error.contains("only on Windows")),
                "{replies:?}"
            );
        }
    }

    /// The test binary as the screen worker's child: at normal priority, its
    /// priority argument after libtest's own (`--` ends them).
    fn screen_test_child() -> OcrWorker {
        let mut command = test_child().command().clone();
        command.args.push("--".into());
        OcrWorker::with_page_timeout(command, Duration::from_secs(120))
            .with_priority(OcrPriority::Normal)
    }

    /// The screen worker's child takes an image in memory and answers with
    /// its lines (Windows OCR here; PP-OCRv6 below, with the models).
    #[cfg(windows)]
    #[test]
    fn a_normal_priority_child_reads_an_image_from_memory() {
        let worker = screen_test_child();
        let png = crate::processing::ocr::screen_fixture::png();
        let (width, height, lines) = worker.read_lines_with(&png, WorkerEngine::System).unwrap();
        assert_eq!((width, height), (600, 200));
        assert!(
            lines.iter().any(|l| l.text.contains("Reviewer 2 comments")),
            "{lines:?}"
        );
        assert!(worker.is_running());
        worker.stop();
    }

    /// The screen worker's child reads an image from memory with PP-OCRv6:
    /// the path pasted images take on a Mac.
    #[test]
    #[cfg_attr(
        not(shodh_test_models),
        ignore = "requires SHODH_TEST_MODELS containing pp-ocrv6/"
    )]
    fn the_screen_worker_reads_lines_with_ppocr_in_the_child() {
        use crate::processing::ocr::screen_fixture;
        let root = std::env::var_os("SHODH_TEST_MODELS").expect("SHODH_TEST_MODELS");
        let worker = screen_test_child();
        assert!(
            worker.read_lines(b"not used").is_err(),
            "no model directory yet"
        );
        worker.set_model_dir(Some(super::super::model_dir(Path::new(&root))));
        let (width, height, lines) = worker.read_lines(&screen_fixture::png()).unwrap();
        assert_eq!((width, height), (600, 200));
        let img = screen_fixture::image();
        for (text, top, bottom) in screen_fixture::LINES {
            let found = lines
                .iter()
                .find(|l| l.text.contains(text))
                .unwrap_or_else(|| panic!("{text:?} not read: {lines:?}"));
            let ink = screen_fixture::ink(&img, top, bottom);
            assert!(
                screen_fixture::near(found.bounds, ink, 6.0),
                "{text:?}: box {:?}, ink {ink:?}",
                found.bounds
            );
        }
        worker.stop();
    }

    /// Set in the environment of the child the tests start: this test
    /// binary, running only [`ocr_worker_child_entry`].
    const CHILD_ENV: &str = "SHODH_TEST_OCR_WORKER_CHILD";

    /// The child's entry point when this test binary is started as the OCR
    /// child; an ordinary run passes through.
    #[test]
    fn ocr_worker_child_entry() {
        if std::env::var_os(CHILD_ENV).is_some() {
            // End libtest's "test ... " line, so replies start on their own.
            let _ = std::io::stdout().write_all(b"\n");
            serve_stdio();
        }
    }

    /// The test binary as the OCR child (libtest's own output lines are not
    /// replies and are skipped by the parent).
    fn test_child() -> OcrWorker {
        OcrWorker::with_page_timeout(
            WorkerCommand {
                program: std::env::current_exe().unwrap(),
                args: [
                    "--exact",
                    "processing::ocr::worker::tests::ocr_worker_child_entry",
                    "--nocapture",
                    "--test-threads=1",
                ]
                .iter()
                .map(OsString::from)
                .collect(),
                env: vec![(CHILD_ENV.into(), "1".into())],
            },
            Duration::from_secs(120),
        )
    }

    /// Files go to a child process, which is stopped when idle and started
    /// again for the next file.
    #[test]
    fn the_ocr_worker_reads_in_a_child_that_stops_when_idle() {
        let worker = test_child();
        let missing = Path::new("no-such-scan.png");
        let err = worker
            .read(
                FileKind::Image,
                missing,
                WorkerEngine::System,
                300,
                None,
                &|_, _| {},
            )
            .unwrap_err();
        // The child answered (it did not die or hang).
        let message = format!("{err:#}");
        assert!(!message.contains("OCR process"), "{message}");
        assert!(worker.is_running());
        use crate::lazy_model::IdleUnload;
        assert!(
            !worker.unload_if_idle(Duration::from_secs(3600)),
            "recently used"
        );
        assert!(worker.unload_if_idle(Duration::ZERO));
        assert!(!worker.is_running());
        let again = worker
            .read(
                FileKind::Image,
                missing,
                WorkerEngine::System,
                300,
                None,
                &|_, _| {},
            )
            .unwrap_err();
        assert_eq!(format!("{again:#}"), message);
        assert!(worker.is_running());
        worker.stop();
        assert!(!worker.is_running());
    }

    /// A scanned PDF read by PP-OCRv6 in the child, page by page.
    #[test]
    #[cfg_attr(
        not(shodh_test_models),
        ignore = "requires SHODH_TEST_MODELS containing pp-ocrv6/"
    )]
    fn the_ocr_worker_reads_a_scan_with_ppocr_in_the_child() {
        let root = std::env::var_os("SHODH_TEST_MODELS").expect("SHODH_TEST_MODELS");
        let worker = test_child();
        worker.set_model_dir(Some(super::super::model_dir(Path::new(&root))));
        let scan = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../shodh-eval/data/scanned/corpus/invoices/inv-2025-0164-scan.pdf");
        let seen = std::sync::Mutex::new(Vec::new());
        let pages = worker
            .read(
                FileKind::Pdf,
                &scan,
                WorkerEngine::PpOcr,
                300,
                None,
                &|page, pages| seen.lock().unwrap().push((page, pages)),
            )
            .unwrap();
        assert_eq!(seen.into_inner().unwrap(), [(1, 2), (2, 2)]);
        assert!(pages[0].contains("Invoice No: INV-2025-0164"), "{pages:?}");
        assert!(
            pages[1].contains("Total amount due: INR 4,63,740.00"),
            "{pages:?}"
        );
    }

    /// Legacy Word and PowerPoint files are read in the child, with its memory
    /// capped; what the reader says about a file comes back in its words.
    #[test]
    fn legacy_office_files_are_read_in_a_capped_child() {
        use crate::processing::formats::LegacyOfficeError;
        use crate::processing::formats_tests::fixtures;
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("lease.doc");
        std::fs::write(
            &doc,
            fixtures::word_doc("The notice period is ninety days.\r", false),
        )
        .unwrap();
        let ppt = dir.path().join("talk.ppt");
        std::fs::write(
            &ppt,
            fixtures::power_point(&["Rainfall study", "Results"], false),
        )
        .unwrap();
        let locked = dir.path().join("locked.doc");
        std::fs::write(&locked, fixtures::word_doc("Secret.\r", true)).unwrap();

        let worker = test_child().with_memory_limit(OFFICE_MEMORY_LIMIT);
        assert_eq!(
            worker.read_legacy_office(OfficeKind::Doc, &doc).unwrap(),
            vec!["The notice period is ninety days.".to_string()]
        );
        assert!(worker.is_running(), "the child stays for the next file");
        assert_eq!(
            worker.read_legacy_office(OfficeKind::Ppt, &ppt).unwrap(),
            vec!["Rainfall study".to_string(), "Results".to_string()]
        );
        let err = worker
            .read_legacy_office(OfficeKind::Doc, &locked)
            .unwrap_err();
        assert!(matches!(err, LegacyOfficeError::Reported(_)), "{err}");
        assert!(
            err.to_string().contains("protected with a password"),
            "{err}"
        );
        worker.stop();
    }

    /// A child that does not answer within the file's time budget is killed, and
    /// the file reported as taking too long; one that ends is reported too.
    #[test]
    fn a_legacy_office_child_that_stops_answering_is_killed() {
        use crate::processing::formats::LegacyOfficeError;
        // A child that reads its request and never answers: the test binary
        // running a test that does not exist prints its summary and exits, which
        // is an ended child; one that sleeps is a stuck one.
        let ended = OcrWorker::with_page_timeout(
            WorkerCommand {
                program: std::env::current_exe().unwrap(),
                args: ["--exact", "no::such::test"]
                    .iter()
                    .map(OsString::from)
                    .collect(),
                env: Vec::new(),
            },
            Duration::from_secs(60),
        );
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("x.doc");
        std::fs::write(&doc, b"x").unwrap();
        let err = ended.read_legacy_office(OfficeKind::Doc, &doc).unwrap_err();
        assert!(
            matches!(err, LegacyOfficeError::TooMuchMemory("Word")),
            "{err}"
        );
        assert!(!ended.is_running());
        // Budgets grow with the file.
        assert_eq!(office_time_budget(0), Duration::from_secs(10));
        assert_eq!(
            office_time_budget(100 * 1024 * 1024),
            Duration::from_secs(20)
        );
    }

    /// A child that does not start is an error, not a hang.
    #[test]
    fn an_ocr_worker_that_cannot_start_fails_the_read() {
        let worker = OcrWorker::new(WorkerCommand {
            program: PathBuf::from("this-ocr-worker-does-not-exist"),
            args: Vec::new(),
            env: Vec::new(),
        });
        let err = worker
            .read(
                FileKind::Image,
                Path::new("a.png"),
                WorkerEngine::System,
                300,
                None,
                &|_, _| {},
            )
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("starting the OCR process"),
            "{err:#}"
        );
        assert!(!worker.is_running());
        let err = worker
            .read(
                FileKind::Image,
                Path::new("a.png"),
                WorkerEngine::PpOcr,
                300,
                None,
                &|_, _| {},
            )
            .unwrap_err();
        assert!(format!("{err:#}").contains("not installed"), "{err:#}");
    }
}
