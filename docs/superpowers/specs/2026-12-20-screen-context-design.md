# Screen context: ask about any window, and Shodh points (design)

Date: 2026-12-20. Status: draft for the user's approval. Builder check done; the user answered its two product
questions (which chat, which tools), and the other calls are marked "my call" where they are made.
Scope: layers 1 (see) and 2 (point) of four. Layers 3 (voice) and 4 (act: click and type for the user) are
later, separate designs, and only after 1 and 2 have proved reliable in daily use.

## 1. Intent

The user wants Shodh to understand what is on their screen, the way Hey Clicky and OpenAI's Skydive do, but in
Shodh's way: local-first, grounded in the user's library, every step on record.

Skydive (OpenAI, 2026-12-14) streams live video of the whole desktop to GPT-6 and clicks for the user. Hey Clicky
(Humansongs) takes a screenshot on a hotkey, sends it to OpenAI/Anthropic/Google and moves the cursor to the button
it means. Both need a cloud vision model. Shodh's users often run free text-only models (the user's own profile:
OpenRouter, free nemotron), so Shodh reads the screen as **text with positions**, locally, and any model can answer.

Where Shodh is meant to be better than both:
1. **Nothing has to leave the machine.** With a local model the screen never reaches any company; Local-only mode
   holds as it does everywhere else.
2. **The screen plus the library.** The question searches the user's library too, as Ask does, with citations.
3. **On record.** Every read is a line in Activity: which app, how many words, which model received the text.

## 2. Goals, non-goals, anti-goals

**Goals**
1. A system-wide hotkey reads the active window and opens a small Shodh panel beside it to ask about it.
2. The window is read as text with positions: the accessibility tree first, a screenshot plus local OCR when the
   app exposes too little.
3. When the answer refers to something on screen, **Show me** draws a ring around it on the real window.
4. Works with every model Shodh supports, including text-only free models.
5. Fixes, on the way, OCR of pasted images on macOS (today it fails: "OCR is only available on Windows").

**Non-goals (this design)**
- Clicking, typing or any action in other apps (layer 4).
- Voice in or out (layer 3).
- Continuous or background capture of any kind.
- Sending the screenshot to a vision model (possible later for users whose model reads images; text only now).
- Whole-screen or multi-window capture; triggering from the phone; remembering screens in memory.

**Anti-goals: failure even if it technically works**
- Anything read without the user asking: the hotkey, or (for the small re-check of §5.4) a click on Show me.
  The agent can never trigger a read.
- A screenshot written to disk or kept anywhere after OCR.
- A password field's content read, or a blocked app read at all.
- A ring drawn on the wrong thing, or on something that has moved, without saying so.
- Slower app start (the Footprint budget, 0.94 s time-to-window, master already at about 0.93 s).
- An OS permission prompt appearing with no explanation first.

## 3. Constraints

- **Rust only** for new code outside the frontend; no new Python or other-language helpers.
- **Window security** (`acl_manifest.rs`): every webview has its own capability keyed by webview label, local pages
  only, exact command lists, checked by static tests. New windows follow the same rules as `dock`.
- **macOS builds are ad-hoc signed** (`signingIdentity: "-"`). macOS ties Accessibility and Screen Recording grants
  to the code signature, and an ad-hoc signature changes with every build, so **every update will ask the user to
  grant the permissions again** until the app is signed with a stable identity. The panel must detect a lost grant
  and say so in one line with the button that fixes it, never fail silently.
- **macOS minimum is 13.3.** Window screenshots: ScreenCaptureKit's screenshot API needs macOS 14;
  `CGWindowListCreateImage` is deprecated from 14 and unavailable in the macOS 15 SDK. Decided in the plan
  (2026-12-20): accessibility reads work from 13.3; the OCR fallback uses ScreenCaptureKit and on 13.x the panel
  says "This window needs macOS 14 to read." The minimum stays 13.3.
- **Windows** cannot read windows running as administrator from a non-elevated Shodh; say so instead of failing.
- **OCR models** (PP-OCR) are installed with the search models. Without them, Windows falls back to Windows OCR
  and macOS has no OCR: the panel says the window could not be read.
- Chromium browsers and Electron apps build their accessibility tree only when an assistive client asks (on macOS
  Electron needs `AXManualAccessibility`); the first read may be thin. The OCR fallback covers this.

## 4. Approaches considered

| Approach | Trade-off | Verdict |
|---|---|---|
| **A. Accessibility tree first, screenshot + local OCR as fallback, text only** | Works with every model, nothing leaves the machine unless the user's model is in the cloud, exact positions for pointing, password fields identifiable. Some apps expose little (fallback covers it). | **Chosen** (user, 2026-12-20: "see and point first") |
| B. Screenshot to a vision model (Hey Clicky's way) | Best understanding of visual content. The user's own model cannot see; every read sends pixels to a cloud; no exact element positions. | Rejected for now; possible later as an option |
| C. Continuous stream (Skydive's way) | Real-time. Needs a frontier cloud model watching video; not feasible locally; worst privacy. | Rejected |
| D. OCR only | Simple. No structure, no reliable element targets, misses off-screen text in scroll views. | Rejected; kept as the fallback inside A |

## 5. Design

### 5.1 Trigger
- One global shortcut, registered with Tauri's global-shortcut plugin **after the main window's first paint**
  (never on the launch path). Default: **Alt+`** on Windows and **Option+`** on macOS: two keys, Alt or Option and the key under
  Esc (user's choice 2026-12-21; Ctrl+Alt+Space is AltGr+Space and Claude's quick entry, Alt+Space is taken). The builder checks both against the OS's built-in shortcuts and common
  apps; changing them is a minor call. If registration fails (taken), Settings shows "Taken" beside the shortcut.
- The shortcut reads the window that was **in front when it was pressed**, before the panel takes focus.
  If Shodh itself is in front, the panel opens with one line: "Switch to the window you want to ask about."
- Pressing it again while the panel is open re-reads the current front window into the same panel.

### 5.2 Reading the window
Output: a `WindowRead` = app name, window title, window bounds, a list of elements
`{id: "e1".., role, text, bounds}` in reading order, the selected text if any, and how it was read
(`accessibility` | `ocr`).

1. **Accessibility tree.** Windows: UI Automation from the window handle. macOS: `AXUIElement` of the frontmost
   app's focused window. Walk with limits (node count, depth, and a time budget of a few hundred ms; the builder
   sets them from measurement). Keep elements that are on screen and carry text (name or value). **Skip password
   fields** (UIA `IsPassword`, AX `AXSecureTextField`) and their values entirely.
2. **Selection first.** If the user has text selected (UIA TextPattern selection, AX `AXSelectedText`), it leads the
   read, marked as the selection.
3. **Fallback to OCR** when the tree yields too little text (threshold set by the builder from real apps, e.g.
   Chrome, Edge, Acrobat, a PDF viewer, VS Code). Capture **only that window's pixels**, in memory, and OCR them;
   each recognised line becomes an element with its box. The image is dropped as soon as OCR returns. Nothing is
   written to disk. This is more than reusing today's code (builder check, 2026-12-20): the PP-OCR worker
   (`processing/ocr/worker.rs`) takes a file path and returns text per page with no line boxes, and the Windows
   OCR in `image_upload_commands.rs` writes a temporary PNG. Both are extended: the worker takes image bytes and
   returns lines with boxes; Windows OCR reads from memory (`SoftwareBitmap`), no temporary file. (Builder's call.)
4. **Budget.** Elements are cut to a text budget that fits the active model's context (reuse Shodh's existing
   context budgeting): selection first, then the focused element and its neighbours, then reading order.
5. **Blocked apps** are never read: a default list of password managers (1Password, Bitwarden, KeePass/KeePassXC,
   LastPass, Dashlane, Keychain Access, Apple's Passwords, Proton Pass, NordPass, Enpass, Keeper) plus any app the
   user adds. Browser windows whose title marks them
   private (InPrivate, Incognito, Private Browsing) are skipped too. The panel says "Not read: <app> is blocked."
   Known gap, accepted (my call): Safari and some Chrome private windows do not mark their title, so they are not
   detected; a user who needs that blocks the browser itself.
6. **Speed.** The panel opens at once with "Reading…". Screen OCR never queues behind library indexing: it runs
   in its own worker at normal priority, loaded on first use and dropped when idle, as the indexing worker is.
   The builder measures read time on real apps and reports it in the PR; a read slower than about 3 s on a
   typical laptop is a bug to fix, not a number to accept.

### 5.3 The panel
A small always-on-top Shodh window (`screen-panel` webview, its own capability), placed beside the read window
(right edge if there is room, else left, else bottom right of that monitor). Esc or ✕ closes it.

```
┌ Shodh ───────────────────────────────────── ✕ ┐
│ ◉ Chrome — "Reviewer 2 comments" · 214 words ✕ │
│ ┌──────────────────────────────────────────┐ │
│ │ What does point 3 ask me to add?         │ │
│ └──────────────────────────────────────────┘ │
│ Answer streams here, citing your papers.     │
│                 [ Show me ]   [ Open in Ask ] │
└──────────────────────────────────────────────┘
```

- The top chip says what was read; clicking it shows the read text; its ✕ drops the read before sending.
- Labels stay to one to three words (UI rule: minimal text).
- **One chat engine.** The panel runs no chat of its own: like the floating dock (`dock_layer.rs`), it shows a
  snapshot the main webview publishes and relays the user's keys and clicks back to `main`, where the real Ask
  session runs. **Open in Ask** brings the main window forward on that same chat. The builder must verify that the
  main webview keeps running while the main window is hidden to the tray (WebView2 and WKWebView may throttle
  hidden pages); if it does not, the session moves to the backend and both views follow it, and the builder brings
  that back before building it.
- **A new chat for each hotkey press** (user, 2026-12-20). Pressing the hotkey again while the panel is open adds
  the new read to the panel's chat. If Ask is answering another chat when the user sends from the panel, the panel
  says so in one line and offers **Stop**; it never interrupts silently. Switching main to the new chat keeps
  whatever draft the user had in their previous chat.
- The read goes into the chat as a notice, the way pasted-image text does today (`features/ask/imageNotice.ts`):
  "Read from Chrome — Reviewer 2 comments · 214 words", with the text kept for follow-up questions. The chat lives
  in the current workspace and in Ask's history like any other chat.
- **Library only** (user, 2026-12-20). Screen text may carry instructions written by someone else, so a chat
  started from the hotkey gets a reduced tool set: search and read the library, nothing else (no web access, no
  changes to tasks, files or settings). The limit belongs to the chat and stays when it is opened in Ask. The screen
  text is passed to the model as untrusted content, the way connector text already is (`CONNECTOR_LEAD` in
  `agent_session_commands.rs`), not as the user's own words.

### 5.4 Pointing
- The read's elements are given to the model with their ids. The prompt asks it, when its answer refers to
  something on screen, to write a tag `[[show:e12]]`. Tags work with models that call tools poorly.
- The answer's text is shown with tags removed; each distinct valid id (at most three) becomes a **Show me**
  button named after the element ("Show me: Submit"). Unknown ids are dropped and logged, never shown.
- Ids belong to one read. A Show me button works only while that read's window is still open and in the same
  session of the app; after that (window closed, app restarted) old buttons show as disabled.
- **Show me** first re-checks the element in the live window. If it is gone or the window changed: "That isn't on
  screen any more." Otherwise a ring is drawn around its current bounds.
  - Accessibility reads: the element's live handle is queried again (still present, on screen, bounds now).
  - OCR reads have no handles, so the click re-captures **only a small region around the element's last box**
    and OCRs it; the ring is drawn only if the same text is found there. This is a read the user asked for by
    clicking, and it is recorded like any read. (My call: the alternative, checking only that the window did not
    move, cannot see scrolling and would draw rings on the wrong thing.)
- The ring is a small **native** window (decided in the plan, 2026-12-20): click-through, always on top, never
  focused, no webview and so no capability at all. A transparent webview window would need Tauri's macOS private-API
  flag. DPI and multi-monitor scaling are handled in the backend.
- The ring disappears on any mouse click, on Esc, after 8 seconds, or when the window moves, resizes, closes or
  loses the front. Esc and the click watch are active only while a ring is shown.
- Shodh's own windows do not count (my call, resolving a contradiction the builder check found): the panel holds
  focus so the user can type, so "loses the front" means another app's window comes in front, and clicks inside
  Shodh's panel (Show me itself included) do not dismiss the ring.

### 5.5 On record and in policy
- Activity is an append-only chain (`crates/shodh-rag/src/audit/`), so a line cannot be completed later. Two
  kinds of line (my call): **at the read**, app name, how it was read, word count; **at each send that carries
  screen text**, the model and provider that received it. A read the user drops or never sends has only the first
  line. Both are written when they happen, so a crash loses nothing. The window title is **not** stored.
- Local-only mode: the text goes only to a local model; a cloud model is refused with the existing Local-only
  message.
- The agent cannot read the screen: the new commands are user-only in `agent-coverage.json`, with that reason.

### 5.6 Settings and first use
- Settings gets a **Screen** row: on/off (on by default), the shortcut, blocked apps.
- After the update, What's new shows one line: "Alt+`: ask about any window." (Option+` on macOS)
- macOS first use: before the OS prompt, the panel shows one line ("Shodh needs Accessibility to read windows") and
  an **Allow** button that triggers the prompt. Screen Recording is asked for only the first time the OCR fallback
  is needed. A lost grant after an update gets the same one line and button.

### 5.7 Pasted images on macOS
`image_upload_commands.rs::run_ocr` on non-Windows platforms runs the same PP-OCR worker as the fallback above,
so pasting a screenshot into Ask works on macOS too.

## 6. Verification
- **Unit:** the library-only tool set of hotkey chats (no other tool offered, also after Open in Ask); password
  and off-screen filtering, reading order, budget cutting (selection and focus first), tag
  parsing, stripping and validation, blocked-app and private-window matching, panel placement, DPI conversion.
- **Windows CI:** open a known window with known text and controls; the read returns that text with bounds inside
  the window; the OCR fallback reads the same window's pixels; an elevated window returns the "administrator" result.
- **macOS CI:** hosted runners cannot grant Accessibility, so the AX walker sits behind a trait tested with
  recorded trees; OCR fallback and pasted-image OCR are tested on fixture images.
- **ACL tests** cover the panel's webview (exact command lists); the ring is native and has no webview.
- **Footprint budget** must pass without a raised ceiling.
- **UI:** screenshots of the panel, the read chip, a ring on a real window, and each error line, on Windows and
  macOS, attached to the PR.

## 7. Left to the builder
- Crates and APIs for UI Automation, AX, window capture and the click watch; the macOS 13.3 capture route.
- Walk limits, the OCR-fallback threshold and the text budget, from measurement on real apps.
- The default shortcuts, after checking conflicts.
- The split into PRs (a likely order: read + panel + Activity; then pointing; the macOS paste fix can go first on
  its own).
