# Notices: fixed times and noticing, on one path

**Decided by the user, 2026-12-26:** the assistant has fixed-time features AND notices things by itself,
suggests automations and asks. Both, in this release. This amends the design of 2026-11-22: nudges are no longer
in the app only (section 2, section 10): a notice may also be a desktop notification, within the budget below.

**Goal:** Shodh says the few things worth saying, at fixed times and when something changes, and offers to take
over what the user keeps doing by hand.

## One path

source (the clock, or something that changed) -> candidate -> arbiter -> Inbox and Today, and a notification.

- It runs as jobs of the one engine. No second runner, no timer of its own.
- A candidate is typed: kind, subject key, evidence (ids of tasks, events, messages, files, chat messages),
  when it stops being worth saying, and typed facts from which the UI makes the words. No free text from outside
  is ever an instruction.
- The arbiter is the only thing that lets a candidate through, for both kinds of source:
  - at most 3 notices a local day interrupt (a desktop notification), counted in shodh.db, so a restart does not
    start the count again. Reminders the user set, approvals and running-late reminders do not count. Over the
    budget a notice is in the Inbox only.
  - a switch for each kind (Settings, user-only), one notice per subject, and never one past its time.
  - "No" is kept by (kind, subject key), never by wording, and is final for that key until the user undoes it.
- Code finds; a model, where there is one, may only choose among and word what code found. Everything here works
  with no model installed.

## Kinds

1. **Morning brief** (fixed time, 08:30 by default, the user sets it): today's meetings, tasks due and overdue,
   mail that waits for an answer, and the daily review's count. It is built from the same reads as Today, not a
   third list; the review keeps its own Inbox item and never notifies separately. Missed by more than 3 hours: dropped,
   not told late. Nothing to say: nothing is said.
2. **Meeting prep** (15 minutes before, the user sets it or turns it off): the related papers, notes and mail for a
   meeting, found by the existing search. Nothing related: no notice. Started already: dropped. All-day events: none.
3. **Through the day:** a meeting now overlaps a due task or another meeting; a message that asks something has
   waited 3 days. Rules only.
4. **Suggested automations:** the user asked for the same thing on at least 3 different days (the same-words rule
   already used for duplicate tasks; no embedding cutoff), or always does the same thing after the same event.
   The card: what was noticed, the evidence, the exact instruction and time, and Yes / Change / No. Yes goes
   through the existing create path; Change opens the existing editor filled in.
5. **An automation nobody reads:** its last 5 results unopened -> offer to turn it off.
6. **Reply drafted ahead** (waiting, see Order; laptop model only): kept in Shodh as a draft, never in the mailbox,
   never sent.

## Safety (not negotiable)

- An automation's instruction is free text ONLY when it is the user's own words from their own chat messages, shown
  whole on the card. Anything that comes from mail, a calendar, a file or a paper uses a fixed recipe with typed
  slots (ids, a time); no text of theirs becomes part of an instruction.
- Automations do not get `email_tools`. `only_a_chat_of_this_window_can_send_mail` and the Tally equivalent stay as
  they are. Rust reads the mail, read-only, and any model gets it in one completion with no tools.
- Laptop model only, whatever the automations' model is. The restriction is stored on the job it creates and
  enforced when that job runs. A cloud model for this is a separate switch, off.
- Mail: opt-in on the mailbox's page; polled gently; after the first refused sign-in it stops until the user acts;
  nothing is marked as read; ids, dates and the addresses below are kept, never bodies or subjects. Activity records
  each look. Update the privacy text (README, FEATURES, the page).
- A mail may only be said to wait, or be offered an answer to, when every address the answer would go to is one the
  user has written to before: the address, never the display name, read from the recipients in Sent and kept here as
  addresses only. Sent cannot be read: nothing is offered. Mail marked as a list's or automatic (List-Unsubscribe,
  List-Id, Precedence bulk/list, Auto-Submitted other than "no") and no-reply senders are left out. Step 6 goes through
  the same gate, `Notices::answerable`, again when it drafts.
- Accept, dismiss and the settings are user-only in agent-coverage.json.
- Off in Local-only mode: what needs the internet.

## Known limits to say, not hide

- Google can take hours to pass on a calendar change: never call it prompt.
- Linked calendars are only refreshed by their job when reminders are on: the brief and prep need their own refresh.
- A background model call yields to chat and never replaces the model chat has loaded.

## Order (each step tested and committed by itself)

1. Store, arbiter, Inbox kind, commands, settings, coverage. 2. Brief and meeting prep. 3. Through the day.
4. Suggested automations and the unread one. 5. Mail as a source.
6. Model step and drafted replies: **waiting, not in this release**: no laptop model passed the test. Separate
commits once one does; a reply is only ever offered to addresses the user has written to before (Safety).

UI in its own folder, `app/src/features/notices`; the Inbox first. Today and the notification service are joined after ui/motion and
ui/notifications merge.

## Tests that must exist

A quiet week gives no notice at all. The budget survives a restart and a change of day and time zone. A late brief and a
started meeting are dropped. "No" holds when the words differ. Text in a mail, an event title and a file name that
gives orders never reaches an instruction. A refused sign-in is tried once. An automation made here refuses a cloud model.
