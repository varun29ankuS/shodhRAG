# Shodh beside you: design

Release: 0.0.13. Prototype approved 2026-12-27 (`C:\Shodh\motion-prototype\approved`).

## Why

Today everything has to be asked for, or found under the bell. Shodh should come to what it
talks about, say one short thing there, and take the answer there, typed or spoken.

## What the user gets

1. **One elephant.** It replaces the closed chat button, on every page but Ask, at home in the
   corner. While it works it says so in a few words beside it; unread answers are counted there.
2. **It comes by itself.** For something worth saying it walks to the item, stops, and opens a
   small bubble: one line, one or two buttons, a box to type in, a microphone.
3. **It is there when called.** Ctrl+J or a click opens the same bubble at the mouse at once.
   "Open chat" in it opens the whole conversation, as now. Long answers offer that by themselves.
4. **Talking goes both ways.** Hold Space or press the microphone, speak, stop: it sends itself.
   Spoken to, Shodh answers aloud. Speaking or a key stops it.
5. **An empty Shodh still has something to say**: which folder do you work in?

## Rules

- **What it says** comes from the notices and approvals there are today (`notices/`, `inbox_list`),
  with their words, their answers and their switches. No new kind of notice, no model call.
- **It never changes the page.** An item on another page: it stands at that page's name in the
  sidebar and offers "Show me".
- **It waits** while the user types, talks, drags, has a dialog or menu open, reads a document full
  size, or an answer is being spoken. Window hidden: the desktop notification does it, as now.
- **Not a pest.** One thing at a time. At most one visit in 15 minutes, but for a meeting about to
  start or an approval. "Not now" sends it home for the day on that subject; the item stays in the
  Inbox.
- **It never takes the focus** when it comes by itself, and never covers the item, the pointer or the
  focused field. The elephant never stands on a control. Its open bubble may lie over other rows, like
  any menu, where it hides least. Item gone or scrolled away: it goes home.
- **A voice approves nothing.** Sending, paying, deleting and approvals need a click, whatever was said.
- **Reduced motion:** no walk, it is just there. Screen readers hear the line (`lib/announcer`).
- At rest it draws nothing: no frame loop, no timer. The walk loads after first paint; the
  footprint budget stays as it is.

## Settings: "When Shodh has something"

| Choice | What happens |
|---|---|
| **Walk over** | It walks to the item and opens its bubble |
| **Just appear** | The bubble opens at the item with the still logo; nothing moves across the page |
| **Wait for me** | It stays in the corner with a count; the bubble opens when called |

The first visit has "Keep still" in its bubble, which chooses "Just appear": nobody has to look for the
setting. The choice changes only how it arrives, never what it can do. Default proposed: Walk over.

## Smooth

Measured in the real app, on a page with a long list, with an answer being written: 99 in 100 frames of
a walk on time at 60 a second. Where a computer cannot hold that, or saves battery, it just appears
instead of walking badly.

## Changed from the prototype

Typing anywhere does not open the box: on Tasks, C, J, K, X, E and others are shortcuts. Ctrl+J does.
Space is held only where nothing has the focus; a short press still scrolls.

## Listening

Today the microphone uses the web view's own speech recognition. Microsoft documents on-device
recognition only for Edge Canary and Dev, so the sound must be taken to go to a cloud service.
Nothing says so, and Local-only mode does not stop it. That is a fault of its own.

| Way | For | Against |
|---|---|---|
| **A. Moonshine v2 on this computer** (chosen) | Private, works offline and in Local-only mode, same on each system; MIT; runs on the `ort` already in the app | A download: about 47 MB (tiny) or 360 MB (small, one community export); Indian English not measured |
| B. Keep the web view's | Nothing to download | Sound leaves the computer; none on Linux |
| C. Whisper on candle | Many languages | A second model runtime in the app; hears whole sentences, not as they are spoken |

A replaces the present microphone everywhere; B is removed, not kept as a silent fallback.

**Gate, before the rest of listening is built:** tiny and small are measured on GitHub on recorded
Indian English under an open licence: word error rate, time from the end of speech to the words,
memory. If neither is good enough to act on, listening stays out of 0.0.13 and the numbers go to the
user. What was heard is always shown, and can be corrected before anything is done that matters.

The voice (65 MB) and listening are offered once, together, by Shodh itself, with the size, the
first time the user presses the microphone. Nothing is downloaded unasked.

Sound is kept in memory only, never written or logged. The microphone is open only while Space is
held or the listening mark shows. macOS needs its microphone reason in `Info.plist`.

## Pieces

1. `lib/walk/`: the elephant and its path from the prototype, as pure modules with tests (feet stay
   put, the path ends level, nothing at rest), and the canvas that draws it.
2. `components/shell/Beside*`: the one closed form, taking over from the closed button in `AskBody`
   and `askMotion`; the corner still comes from `dockPlacement`.
3. `features/beside/`: which thing to say and when (pure, tested), where it is (`data-agent-item`,
   which tasks, files, automations and settings already carry; calendar events are checked), the bubble.
4. `crates/shodh-rag/src/listen/` and commands: the model behind a trait, pinned files, loaded on use.
5. `docs/FEATURES.md`: the microphone and the voice in the data table. Release notes.

Order: the listening gate and 1 to 3 side by side; then 4; then voice in the bubble; then a build to try.

## Not in this release

Over other apps' windows, wake word, Hindi, suggestions made by a model.
