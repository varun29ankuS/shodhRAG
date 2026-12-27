# Shodh beside you: implementation plan

**Goal:** Shodh comes to what it talks about, says it there, and takes the answer there, typed or spoken.
**Spec:** `docs/superpowers/specs/2026-12-27-shodh-beside-you-design.md` (approved by the user 2026-12-27).
**Prototype:** `C:/Shodh/motion-prototype/approved/beside-src-2026-12-27/{walk.js,app.js,page.html}`: how it looks and moves is settled.

## Constraints

- No local cargo build, Vite server or npm install. Local: `npm test`, `npx tsc --noEmit` in `app/`,
  `cargo fmt --all --check`, `cargo metadata --locked`. GitHub does the rest.
- Production code only: no TODO, mock, stub. No test, limit or budget is loosened. Footprint ratio stays under 1.06.
- Commits and PRs carry no attribution. Only the integrator pushes the feature branch and opens the PR.
- UI words short, in `app/src/i18n/en.ts`, by literal `tr('key')`. No physical left/right classes. ES2020 lib.
- Logic pure and tested under Node; React and canvas thin. Nothing runs at rest. Reduced motion: no walk.
- Approvals, sending, paying and deleting are answered by a click only.

## Interfaces

```ts
// lib/walk/walker.ts (task 1)
export interface Spot { x: number; y: number }           // under its feet, window px
export type Manner = 'walk' | 'appear';
export type Mood = 'idle' | 'think' | 'listen' | 'speak' | 'asks';
export interface Walker {
  go(to: Spot, manner: Manner, done: (arrived: boolean) => void): void; // a newer go ends the older with false
  keep(to: Spot): void;                                  // the page moved: stay on the spot, or bend the way
  mood(mood: Mood, level?: () => number): void;
  readonly moving: boolean;
  dispose(): void;
}
export function createWalker(frame: HTMLElement, canvas: HTMLCanvasElement, at: Spot): Walker;

// features/beside/visit.ts (task 2)
export type Arrival = 'walk' | 'appear' | 'wait';        // Rust NoticePrefs.arrival, default walk
export interface Visit { item: InboxItem; line: string; anchor: Anchor; urgent: boolean }
export type Anchor = { kind: 'item'; keys: string[]; view: ViewTab } | { kind: 'home' };
export interface Moment { now: number; view: ViewTab; typing: boolean; busy: boolean; hidden: boolean;
  lastVisitAt: number | null; sentHome: ReadonlySet<string>; arrival: Arrival }
export function nextVisit(items: readonly InboxItem[], at: Moment): Visit | null;
// features/beside/place.ts (task 2)
export function placeBubble(item: Box, bubble: { w: number; h: number }, area: Box, rtl: boolean): { feet: Spot; bubble: Box; under: boolean };
// features/inbox/useInbox.ts (task 2): items, answers and errors taken out of InboxButton, used by both
```

## Tasks

1. **The walk** (`lib/walk/`). Parts of the logo as data made once from `shodh_logo_nobackground.svg`;
   `gait.ts` (where each foot is), `path.ts` (the sweep, the hop), `walker.ts` (canvas and frames).
   Tests: a planted foot moves under 0.01 px a frame on the flat and at 60 degrees up and 50 down; the
   path starts at the spot, ends on the goal and level; it stays in the window; `go` during a walk ends the
   older with false; at rest and hidden no frame is asked for; standing, the parts drawn are the logo's own.
2. **What it says, when, where** (`features/beside/`, `features/inbox/useInbox.ts`, `NoticePrefs.arrival`,
   the setting). Tests: 15 minutes between visits, but not for an approval or a meeting under its prep time;
   nothing while typing, busy or hidden; "Not now" holds for the local day; `wait` never visits; each
   evidence kind gives its anchor; another page gives its sidebar entry; the bubble never covers the item
   and stays in the area in all four corners, narrow windows and right-to-left; an old settings file reads
   as `walk`; the Inbox behaves as before (its tests unchanged).
3. **Listening gate** (throwaway branch, GitHub only). Moonshine v2 tiny and small through `ort` in Rust, on
   recorded Indian English under an open licence: word error rate with its spread, time from end of speech
   to words, memory, size. A second set of plain English for comparison. Report with raw numbers.
4. **The bubble** (after 1 and 2). `BesideHost` replaces the closed chat button; Ctrl+J and click open it at
   the pointer; buttons are the Inbox's own answers; the box sends to the open conversation; "Open chat";
   "Keep still" on the first visit; the question for an empty Shodh.
5. **Two-way voice** (after the gate passes and 4). `crates/shodh-rag/src/listen/`, commands, hold Space,
   sends itself at the end of speech, answers aloud, one offer for both downloads; the web view's
   recognition removed everywhere; `Info.plist`, `docs/FEATURES.md`.
   **Gate fails:** the web view's microphone is still told of in `docs/FEATURES.md` and off in Local-only mode.
6. **Whole:** frames measured in the real app, pictures at three sizes in both themes, review of the whole
   branch, release notes, PR, CI, installer, try it on the laptop with the user.

## Review focus

- The item is removed, filtered out or scrolled away while Shodh is on its way: it goes home, no bubble.
- An approval is answered in the chat while its bubble is open: the bubble closes, no second answer.
- Two windows sizes in a row, or zoom, during a walk: it ends on the item.
- A list drawn in windows: the item is not in the document until scrolled to; it is offered, not scrolled to unasked.
- Space held on a button, in a list with its own Space, or in an embedded page: theirs, not ours.
