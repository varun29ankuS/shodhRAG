# Daily review (8b): amendments and wire contract, 2026-12-25

Parent plan: `2026-12-11-proactive-pr8-early-assistant.md`, section 8b, its UX, tests and departures.
This file wins where they differ. The user decided on 2026-12-25 that the full proactive assistant ships in
the current release. 8a is merged.

## Amendments

1. **Migration 26.** Findings and dismissals are keyed by `subject_kind` + `subject_id`, not `task_id`, so a
   later check can cover something other than a task without editing an applied migration. Today the only
   `subject_kind` is `task` (a CHECK would freeze it, so the Rust enum is the guard).
2. **An empty review does not use up the day.** A run that finds no open tasks ends `Skipped` ("No open tasks
   yet") and posts nothing. When the first open task then appears, the review becomes due (through the engine's
   `due_now`), at most once a day beyond the 09:00 run, never once per task change. Test:
   `an_empty_review_runs_again_when_the_first_task_appears`.
3. **Start-up stays untouched.** `ensure_job` does one indexed read and at most one write. The first review
   waits until the window has mounted and the search warm-up has ended (or was not needed). Nothing of the
   review runs inside `.setup()` beyond making the job. No model is loaded for the
   checks.
4. **At risk moves to `app/src-tauri/src/task_risk.rs`**; both `agent_tools/issues.rs` and
   `agent_tools/calendar.rs` import it. The table tests move unchanged.
5. **Duplicates are titles of the same words.** The 0.90 cutoff on E5 failed on the labelled pairs: 16 of 30 near
   misses scored over it ("Reply to reviewer 2 | 3": 0.96), above some real duplicates, so no cutoff works. The
   user chose the same-words rule instead (parent plan, "Duplicates"). `duplicatesSkipped`, the title vectors and
   the 500-issue limit are gone: every project is checked, on every computer.

## Commands (JSON is camelCase)

```ts
type ReviewRule = 'overdue' | 'due_before_blocker' | 'after_target' | 'unblocked' | 'due_soon'
  | 'duplicate' | 'repeat_waiting';
type FindingState = 'open' | 'applied' | 'dismissed' | 'stale';

interface ReviewFix {
  field: 'due' | 'status' | 'duplicate';
  value: string;              // due: RFC 3339 or YYYY-MM-DD as the task stores it; status: the stored
                              // status; duplicate: the older task's id
  otherKey: string | null;    // duplicate: the older issue's key ("THE-15")
}
interface ReviewFinding {
  id: string; rule: ReviewRule; state: FindingState;
  subjectKind: 'task'; subjectId: string;
  key: string | null; title: string;      // the issue as it is now
  reason: string;                         // plain text, written by the rule
  otherId: string | null;
  fix: ReviewFix | null;                  // null: the action is Answer (repeat_waiting)
}
interface ReviewToday {
  state: 'never' | 'running' | 'done' | 'skipped' | 'failed';
  runId: string | null;
  finishedAt: string | null;              // RFC 3339 UTC
  summary: string | null;
  error: string | null;                   // one line, when failed
  findings: ReviewFinding[];              // open only, in rank order, at most 20
  total: number;                          // findings the run made
  decided: number;                        // applied + dismissed
  more: number;                           // at-risk issues beyond the 20
  nextAt: string | null;
}
```

| Command | Arguments | Returns |
|---|---|---|
| `review_today` | none | `ReviewToday` |
| `review_apply` | `{ findingId }` | `ReviewFinding` (`applied`, or `stale` with nothing written) |
| `review_unapply` | `{ findingId }` | `ReviewFinding` (`open`), old values restored |
| `review_dismiss` | `{ findingId }` | `ReviewFinding` (`dismissed`) |
| `review_undismiss` | `{ findingId }` | `ReviewFinding` (`open`) |
| `review_run_now` | none | `null`; it only makes the job due |

- `review_unapply` restores in the backend, in one call, and only while the fixed fields still hold the values
  Apply wrote; otherwise it returns an error in words and writes nothing. It is excluded from agent coverage
  like `review_dismiss`.
- Errors are strings fit to show.
- Event `review-changed`, no payload: emitted when a run starts or ends and after every command that writes.
- Inbox item: id `review`, kind `review`, link `{view: "tasks", target: {kind: "issues", view: "review"}}`,
  data `{open, total}`.
- The history's `actorRef` for an applied fix is `review:<run_id>`.

## Model help (8c): what it adds

Fields and values are only added; everything above keeps its meaning.

```ts
// Added values
type ReviewRule = /* … */ | 'model';             // the model's own suggestion: at most 3, after the 20
interface ReviewFix { field: /* … */ | 'priority' } // value: the stored priority

// Added fields, left out when there is nothing to say
interface ReviewFinding {
  words?: string;      // the model's words, shown in place of `reason` (which stays the rule's). Plain text.
}
interface ReviewToday {
  modelHelp?: {        // left out: off, or the model is answering now
    state: 'waiting' | 'done' | 'failed' | 'skipped';
    reason: 'chat' | 'local_only' | 'no_model' | 'unusable' | 'used'   // skipped
      | 'no_answer' | 'unreadable' | 'stopped' | null;                 // failed
    detail: string | null;   // the provider's words
  };
}

interface ReviewSettings {
  modelPass: boolean;        // AppSettings.review.model_pass
  model: string | null;      // the automations' model, by name; null when none can be used
  sharesChat: boolean;
  sentTo: string | null;     // who receives the titles; null: they stay on this computer
  blocked: 'local_only' | 'no_model' | 'unusable' | null;
}
```

| Command | Arguments | Returns |
|---|---|---|
| `review_settings_get` | none | `ReviewSettings` |
| `review_settings_set` | `{ modelPass }` | `ReviewSettings` |

- Both are excluded from agent coverage: the switch spends model calls and sends titles, so it is the user's.
- A run whose checks are done reads as `done` while the model is waited for or asked: `finishedAt` is when its
  suggestions were stored, and they can be acted on.
- `review-changed` is also emitted when the checks are stored and the call starts.
- Migration 27, `review_pass`: one row a local day. It is written before the call, so nothing makes a second.
