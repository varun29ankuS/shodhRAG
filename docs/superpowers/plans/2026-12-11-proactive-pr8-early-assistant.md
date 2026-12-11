# Proactive PR 8: the early assistant (plan, 2026-12-11)

Spec: `docs/superpowers/specs/2026-11-22-proactive-assistant-design.md` §2, §5.4–5.6, §10 (this PR), §11,
§12, §13 row 8, §14, §15 decision 5.
Builds on:
- PR 4: the ledger, chat first, `AutomationEnv`, the automations' model;
- PR 2: the Attention and Info tabs;
- PR 6: tasks in `shodh.db`, with `task_change` and `Actor`;
- PR 7a/b/c: the issue pages, `risk_of` and the issue tools.

The branch is `proactive/early-assistant`, from `origin/master` `5212639b` (0.0.12). No PR is open.

The aim: Shodh notices, proposes and explains, and the user decides with one click. Nothing is saved, changed or
spent without the user. Every change says where it came from.

## What is there today (checked in code at 5212639b)

| Spec assumes | Code has |
|---|---|
| A `daily_review` job kind | `JobKind::DailyReview` and the `engine_job` CHECK (migration 19). No handler, no job made. |
| A `review` Inbox kind | Allowed by the `inbox_items` CHECK (migration 19). Rust `InboxKind` has no `Review` variant. The frontend's `KINDS` and `FAILED_STOPS` (`features/inbox/model.ts`) don't list it. |
| A `review` ledger spender | `Spender::Review` and the `model_calls` CHECK (migration 21). Nothing records it. |
| Task provenance (turn, cited passages) | `task.provenance_json` exists (migration 24). Nothing writes or reads it: `TASK_COLS` and `store_task` leave it out, and `TodoItem` has no field for it. The agent's `create_task` sets `source: "agent"` and `source_ref`. |
| `task_change.source_json` | No such column. `actor`, `actor_ref` and `reason` exist. |
| At risk, shared | `risk_of`, `project_risk` and `Blockers` are `pub(super)` in `agent_tools/issues.rs`, ported from `model.ts`. Tested against the views' 15 and 6 cases. |
| An embedder for titles | The search model is multilingual-e5-base (768 dimensions). It is reached as `RAGEngine::embedder_handle()` (`LazyModel<E5Embeddings>`), with `embed_with_mode(.., E5Mode::Query)`. Indexed `calendar://task/*` vectors embed a composed text (title, status, priority, due, description), not the title alone. |
| One-click memory | `MemoryService::remember(content, scope, origin, actor)`. `check_write_origin` accepts `Origin::approved_in_conversation` (authority `UserApproval{step_id}`, extractor `User` or `Llm`). `Decision` needs `decisionText`. |
| Chat-first rules | `Automations::wait_before` (`automations.rs`) holds the cooldown, the yield (`YIELD_RECHECK_SECS` 30) and the free-pool reserve. It is private to playbooks. |
| A tool's card in an answer | A step's `detail` is saved with the message (`ConversationMessage.transcript`, folded by `agent_transcript.rs`). No tool renders a card from it yet. |
| Next free migration | **25** |

## Delivery: three PRs in sequence

Each goes up only when the one before it is merged and green. Each adds its own migration, as PR 1's D6 ruled.

| PR | Scope | Migration | Size (lines, with tests) |
|---|---|---|---|
| **8a. Suggestions in chat** | `propose_items`; the cards; Save as a task or a memory, with provenance; Dismiss; provenance on the issue page; tour | 25 `chat_proposal` | about 2,300 (Rust 1,350, TS 800, tour 150) |
| **8b. Daily review** | Shared at-risk module; the `daily_review` job; seven checks; title duplicates on E5; findings, Apply, Dismiss for 14 days; the Review strip; the Attention item; `task_review`; tour | 26 `review_finding`, `review_dismissal`, `review_title_vec` | about 3,000 (Rust 1,900, TS 900, tour 200) |
| **8c. Model help** | The switch in Settings → General; one call a day on the automations' model; the shared chat-first gate; the model's words and reasoning; tour | 27 `review_pass` | about 1,100 (Rust 750, TS 280, tour 70) |

Why split this way: 8a and 8b share no code path. 8a is the visible change inside chat, and 8b is a new
background job. 8c is the only part that spends calls. Keeping it apart means 8b is proven to make zero calls
before anything can make one.

## 8a: suggestions in chat

### The tool: `propose_items` (Read tier, writes nothing)

- **Where.** `app/src-tauri/src/agent_tools/proposals.rs`, registered in `agent_tools/mod.rs`, with a new
  constant `app_tools::PROPOSE_ITEMS` in `harness/profile.rs`.
  - Added to `AUTOMATION_EXCLUDED` (13 to 14): an automation's run has no one to save from its answer.
  - Not given to side-thread sessions (`agent_start` with `parent_conversation_id`, such as the issue page's
    "Ask about it"). Their turns are never written to `ConversationStore` (`conversation_turns.rs`), so Save
    could never find the item. A new `SIDE_THREAD_EXCLUDED` list in `harness/profile.rs` is applied where
    `agent_start` already gives side threads fewer tools.
  - Every other interactive session has it.
- **Arguments.** `{ items: [1..5] }`. Each item has:
  - `kind`: `task`, `decision` or `fact`;
  - `text`: 3 to 200 characters;
  - `citations`: passage numbers, at most 5;
  - for a task, optional `workspace`, `project`, `due`, `priority` and `owner` (resolved as `create_task`
    resolves them);
  - for a fact, `class` and `properties`, validated by the same `content()` the `remember` tool uses.
- **The model never supplies provenance.** The conversation, the run, the step and the date come from the
  `ToolContext` (`conversation_id(ctx)`, `ctx.run_id`, `ctx.step_id`), as the memory tools do. An argument
  named `source`, `conversation_id` or `turn_id` is refused by the schema (`additionalProperties: false`).
- **Citations are checked.** Each `[n]` must be `ctx.cited_passage(n)`. An unknown number is refused with
  `InvalidArguments`, so the model corrects it in the same turn. The detail keeps, for each passage, `n`,
  `path`, `displayPath`, `page` and `heading`. It keeps no passage text.
- **What it checks now, so Save rarely fails later:**
  - a task's workspace and project, by name, within the chat's workspace by default (`new_task_workspace`,
    `resolve_workspace` and the project rule of PR 7b);
  - its due date (`parse_moment`);
  - a fact against `memory_ontology()`.
  An unknown project is refused with the workspace's projects listed.
- **At most one call per answer.** A second call in the same run is refused: "Suggestions were already shown
  for this answer."
- **`tainted`.** It is true when `ctx.passages_issued() > 0`, as for the memory tools' `TAINT_WARNING`. It is
  stored per item.
- **What it returns.**
  - The model gets: "Shown to the user as N suggestion cards under your answer. Do not repeat them in the
    answer text."
  - `summary_for_ui`: "Suggested 2 tasks and a decision".
  - `detail`: `{ kind: "proposals", runId, items: [{ idx, kind, text, fields, citations, tainted }] }`.
  - It emits no navigation event.
- **When the model calls it** (the tool's description, in a few lines):
  - only when the conversation holds a commitment, a decision or a fact worth keeping, or the user asks what to
    do next (question 1);
  - never for content of documents or web pages alone;
  - together with its last searches, before the final answer text.
- **Calls.** It never calls a model itself. Called in the same turn as other tools, it adds no model call.
  Called alone after the answer, it adds one round. That round is counted as chat in the ledger and shown in
  today's calls. (Departure 3.)

### Save, Dismiss and their state (migration 25)

```
chat_proposal  run_id, step_id, idx CHECK (idx BETWEEN 0 AND 4), conversation_id, message_id,
               kind CHECK IN ('task','decision','fact'), state CHECK IN ('saved','dismissed'),
               saved_ref NULL (task id or memory id), decided_at,
               PRIMARY KEY (run_id, step_id, idx)
               INDEX chat_proposal_conversation ON (conversation_id)
```

- Created only if absent. Deleting a conversation (`delete_conversation`) deletes its rows.
- **Commands** (`app/src-tauri/src/proposal_commands.rs`):
  - `proposal_states(conversationId)` returns the rows, so the cards show Saved and Dismissed after a reload and
    in every window.
  - `proposal_save({conversationId, messageId, stepId, idx, edits?})`:
    - It reads the item from the **saved** conversation (`ConversationStore::get`, the message's transcript,
      the step's detail), never from the window. So the provenance is what the run recorded.
    - `edits` (title, workspace, project, due) are the user's own words, applied on top.
    - An item whose run has not been saved yet is refused: "Ready when the answer ends."
  - `proposal_dismiss(...)` and `proposal_undismiss(...)`.
- **A task.**
  - Its id is derived: `prop-` plus the first 16 hex digits of SHA-256 of `run_id/step_id/idx` (sha2 is
    already a dependency).
  - It is written with `CalendarData::insert_task_if_absent`, so a second window or a retry never makes two.
  - `source: "suggestion"`, `source_ref: "conversation:<id>"`.
  - `provenance`: `{ kind: "chat", conversationId, messageId, runId, stepId, idx, passages: [...] }`.
  - The actor is `Actor::user().because("saved from Shodh's suggestion")`.
  - Then the `chat_proposal` row is written as `saved` with the task id. A crash between the two writes is safe:
    the next Save finds the task by its id and only writes the row.
- **A decision or a fact.**
  - `MemoryService::remember` with `Origin::approved_in_conversation(conversation, run_id, step_id, version)`.
    The extractor is `Llm`: the model wrote the words, and the user approved them by clicking Save.
  - A decision is `Fact{class: "Decision", decisionText: text, decidedOn: the answer's date}`.
  - A fact uses the class and properties the tool checked.
  - The scope is the chat's workspace when it has one, else global (as `remember` picks it).
  - An equal memory reinforces, so a second Save changes nothing. A conflict is returned unsaved. The card says
    so and offers Open.
- **Provenance is kept on the task.**
  - `TodoItem` gains `provenance: Option<Value>` (`skip_serializing_if = "Option::is_none"`).
  - `NewTask` gains the same field.
  - `TASK_COLS`, the load and the insert include `provenance_json`. The `ON CONFLICT` update leaves it alone,
    so a later edit never erases where a task came from.
  - The calendar-file fallback carries the field in its JSON.
- **The issue page** (`IssuePage.tsx`, `Provenance`):
  - a `suggestion` task reads "Suggested in chat" with its passage chips (`[3] paper.pdf p. 4`, opening the
    source as citations do) and **Open chat**;
  - History's created row says "You · Created (saved from Shodh's suggestion)".

### Agent coverage (§12)

| Command | Entry |
|---|---|
| `proposal_states` | `tools: ["propose_items"]` (the assistant sees its own suggestions in its transcript) |
| `proposal_save` | excluded: "Saves what Shodh suggested; the user confirms Shodh's proposals, never Shodh. The assistant can still `create_task` or `remember` under approval." |
| `proposal_dismiss`, `proposal_undismiss` | excluded: "Which suggestions to set aside is the user's judgement." |

- No new view and no new target kind. Each command is registered in `lib.rs` and `permissions/main-window.json`,
  and named literally in `features/proposals/proposalApi.ts`.

### The phone

`savedAnswer` (`mobile/src/lib/answer.ts`) keeps text blocks only, so cards never show on the phone. Question
4 decides whether the phone gets a one-line note. Option A adds `suggestionsNote(transcript)` beside
`codeWork`, rendered as `CodeNote` is. It also adds one phone tour shot.

## 8b: the daily review

### One rule, shared

`risk_of`, `project_risk`, `Blockers`, `stored_day`, `DUE_SOON_DAYS` and `risk_words` move from
`agent_tools/issues.rs` to `app/src-tauri/src/task_risk.rs` (`pub(crate)`). `issues.rs` imports them. The 15
and 6 case table tests (`at_risk_matches_the_issue_views_table_of_cases` and the project one) move with them
unchanged, so the views, the tools and the review keep one rule.

### Data (migration 26)

```
review_finding    id PK (first 16 hex of SHA-256 of run_id/rule/task_id), run_id, rule, task_id,
                  other_id NULL (the blocker, the duplicate's original, the repeat job),
                  value_key (SHA-256 hex of the facts that fired the rule), fix_json NULL,
                  reason, rank, state CHECK IN ('open','applied','dismissed','stale','superseded'),
                  decided_at NULL, created_at
                  INDEX review_finding_run ON (run_id, state)
review_dismissal  rule, task_id, value_key, dismissed_at, until, PRIMARY KEY (rule, task_id, value_key)
review_title_vec  task_id PK, title_sha, model, dim, vector BLOB, updated_at
```

Created only if absent. Findings follow the engine's run retention: those of pruned runs are deleted with
them, in `review::prune`. Expired dismissals are deleted at each run.

### The job

- **`app/src-tauri/src/review/`:**
  - `mod.rs`: `Review`, `ReviewHandler: JobHandler`, `ensure_job`;
  - `rules.rs`: pure, with no IO;
  - `duplicates.rs`;
  - `store.rs`: the three tables;
  - `commands.rs`.
- **`ensure_job`** runs at launch. It makes job id `daily-review` if it is absent:
  - kind `DailyReview`, `Schedule::Daily { at: 09:00 }` in the computer's zone;
  - `catch_up: once`, `overlap: skip`, `max_attempts: 3`, `created_by: system`.
  - A changed schedule is put back, as `system_jobs::ensure_jobs` does.
- **Its lane.** `launch_kinds` (`engine_commands.rs`) adds `HandlerTicker(review.handler())` after automations.
  The tests' `settle` lane list gains `daily_review`. The one-clock source test
  (`scheduled_work_has_one_clock`) still passes, because there is no interval timer.
- **First run:** question 2.
- **A run:**
  1. Read the tasks (`TaskDb::load`), links (`TaskDb::links`), projects (`TaskDb::projects`) and the
     `task_repeat` jobs' active runs (`EngineStore`).
  2. Apply the rules.
  3. Drop findings with a live dismissal.
  4. Insert findings if absent (so a resumed run never makes two), and mark the previous run's open findings
     `superseded`.
  5. Post or update the one Inbox item.
  6. End `Succeeded` with a summary: "4 suggestions (2 overdue, 1 duplicate, 1 waiting on you)".
  - With no task database, the run ends `Skipped`: "Tasks are not in the database yet."
  - It makes no model call and never calls `notify`. The handler's environment has no notify method at all.

### The checks (deterministic; "today" is the computer's local date at the run)

Each check covers open tasks (not done and not canceled). A task gets **one** finding: the first rule that holds,
in this order.

| # | Rule | Fires when | Fix (field → value) | Reason (words) | `value_key` hashes |
|---|---|---|---|---|---|
| 1 | `overdue` | due day < today | due → the next weekday after today (time of day kept) | "Overdue since Tue 9 Dec" (+ "; blocks THE-5" when it blocks an open task) | due |
| 2 | `due_before_blocker` | an open blocker is due after this task (`Risk::BlockerLate`) | due → that blocker's due + 1 day | "Blocked by THE-3, due Thu 11 Dec" | due, blocker id, blocker due |
| 3 | `after_target` | in a project with a target date (not completed, canceled or archived), due after it | due → the target date | "Due after Baselines' target, Fri 5 Dec" | due, project id, target |
| 4 | `unblocked` | in Backlog, every blocker closed, the last closed within 14 days | status → Todo | "THE-3 is done; nothing blocks this now" | blocker ids |
| 5 | `due_soon` | Backlog or Todo, due within 0–2 days (`DUE_SOON_DAYS`) | status → In progress | "Due Thu, not started" | due, status |
| 6 | `duplicate` | another open task in the same project, title similarity ≥ 0.90; the card goes on the newer one, against its best match | status → Canceled, and link `duplicate_of` the older (question 3) | "Looks like THE-4 “Run baselines”" | other id |
| 7 | `repeat_waiting` | the task is the latest copy of a series whose run has waited for the user's answer ≥ 3 days (from `engine_run.created_at`, which a fold leaves as it is) | none: the one action is **Answer**, which opens the issue page, where the Repeat row asks | "Waiting on you 4 days" | run id |

- An overdue blocker of another task gets its own `overdue` card, and the blocked task's card does not repeat
  it.
- A project at risk shows through its issues' cards. "N issues at risk" is a count, not a finding.
- At most 20 findings per run, ranked by rule order then due date. The strip's footer links the rest to the
  At risk view: "6 more in At risk".

### Duplicates: titles on the installed search model

- The vectors come from the installed **multilingual-e5-base**: `RAGEngine::embedder_handle()`, then
  `LazyModel::get()` inside `spawn_blocking`, then `embed_with_mode(title, E5Mode::Query)`.
  - Both sides are embedded as queries, which is E5's form for symmetric similarity.
  - The titles are trimmed and case-folded.
  - Nothing is downloaded. When `!available()`, the check is skipped. The run summary and the strip's footer say
    "Duplicates not checked: search models not installed."
- The vectors are cached in `review_title_vec`, keyed by the task and its title's hash. Only changed titles are
  embedded again. A cached vector of another `model` or `dim` is thrown away.
- Only pairs inside one project are compared. Pairs already linked (`duplicate_of` or `relates`, either way) and
  parent/child pairs are skipped. A project with more than 500 open tasks is skipped and named in the summary.
- **The cutoff is measured, not assumed.**
  - `crates/shodh-rag/src/review_similarity.rs` holds `DUPLICATE_SIMILARITY: f32 = 0.90` and `cosine`.
  - A labelled fixture `crates/shodh-rag/src/review_similarity/fixtures/duplicate_titles.json` holds 60
    pairs: 30 duplicates (rewordings, typos, word order) and 30 near misses ("Run baselines" against "Run
    ablations", "Write intro" against "Write outro").
  - The test `the_duplicate_cutoff_separates_duplicate_titles_with_e5` needs `SHODH_TEST_MODELS`. Its name is
    added to the `Model tests (E5)` filter in **both** `ci.yml` steps (Linux and macOS), so CI runs it and it
    is not left ignored.
  - If 0.90 does not separate the fixture, we stop and bring the measured numbers to the user. We don't pick
    another number in the PR.

### Findings: Apply, Dismiss, stale

- **Apply** (`review_apply(findingId)`):
  1. Re-runs the finding's rule on the task as it is now. If its `value_key` differs, the finding becomes
     `stale`, and the row says "Changed since the review". Nothing is written.
  2. Else it writes the fix through `CalendarStore::update_as`, with a new constructor
     `Actor::user_from_review(run_id).because(reason)` in `task_db.rs`:
     - actor `user`, `actor_ref` `review:<run_id>`, `reason` the rule's words (departure 6);
     - the duplicate fix's link through `TaskDb::link` in the same call.
  3. Marks the finding `applied`.
  - The strip's Undo puts the old values back as the user's change (`applyWithUndo`'s pattern), and the finding
    returns to `open`.
- **Dismiss** (`review_dismiss(findingId)`) writes `review_dismissal(rule, task, value_key, until = now + 14
  days)` and marks the finding `dismissed`.
  - The key holds the **facts** that fired the rule, not the suggested value (departure 7). A dismissed
    "overdue since 9 Dec" stays hidden for 14 days. It comes back at once if the due date changes, because then
    it is a new fact.
  - Undo deletes the dismissal.
- **Read** (`review_today`):
  - returns the latest run (state, time, summary, skipped checks) and its open findings, each re-checked
    against the tasks;
  - those whose facts changed become `stale` and are left out;
  - it also returns the counts by rule for the Inbox detail.
- **The Inbox item.** One item, id `review`, kind `InboxKind::Review` (new in Rust, `KINDS` and `FAILED_STOPS`
  in `model.ts`):
  - "Today's review: 4 suggestions" with detail "2 overdue · 1 duplicate · 1 waiting on you", status
    `needs_you` (Attention), link `{view: "tasks", target: {kind: "issues", view: "review"}}`;
  - updated by each run, never repeated;
  - when every finding is decided, it becomes `done` ("Today's review: done") and moves to Info;
  - a run with no findings resolves it;
  - a failed run posts it `failed` ("Today's review couldn't run"). `FAILED_STOPS.review` is false, so it goes
    to Info: nothing the user owns stops.

### Tools, navigation, coverage

- **`task_review`** (Read, `app_tools::TASK_REVIEW`):
  - returns today's findings as lines ("THE-12 Data cleaning: overdue since Tue 9 Dec; suggests due Fri 12 Dec");
  - emits `NavigationTarget::Issues { view: Some("review"), .. }`, which opens Tasks with the strip expanded,
    through `followNavigation`'s gate.
  - `"review"` joins the navigation views in `navigation.ts` (`NAV_ISSUE_VIEWS = [...ISSUE_VIEWS, 'review']`)
    and the Rust check. `show_tasks`'s own `ISSUE_VIEWS` are unchanged.
  - It is listed under `navigation.targets.issues`, with an `expect_navigation` test.
  - The assistant fixes a finding with `update_task` or `link_tasks`, which ask as they always do.

| Command | Entry |
|---|---|
| `review_today` | `tool: "task_review"` |
| `review_apply` | `tools: ["update_task", "link_tasks"]` |
| `review_dismiss`, `review_undismiss` | excluded: "Which of the review's suggestions to set aside is the user's judgement." |
| `review_run_now` | excluded: "Starting the review is the user's; the assistant reads the current one with `task_review`." |

- `history.ts`: an `actorRef` that starts with `review:` reads "You, from the daily review".

## 8c: model help (off by default, spec decision 5)

- **The setting.**
  - `AppSettings.review: ReviewPrefs { model_pass: bool }`, `false` by default. A settings file without it
    reads as off.
  - `AGENT_DENIED` gains `("review", "The daily review's model help spends a model call every day; only the
    user turns it on.")`. The array goes from 32 to 33.
  - Commands: `review_settings_get` returns `{modelPass, model label, sharesChat, blocked}`, and
    `review_settings_set` sets `{modelPass}`. Both are excluded from coverage: "spending is the user's
    decision", as `tables_settings_*` are.
- **The model** is the automations' model (`AutomationEnv::run_model`), because the review is background work.
  - Local-only (`ModelBlock::LocalOnly`) and no model (`NoModel`) skip the pass. The switch shows why.
- **The chat-first gate is shared.** `Automations::wait_before` becomes
  `automations::chat_first_gate(env, run, model, planned_calls)`. Playbooks pass `AGENT_STEP_CALLS` and the
  review passes 1. The same cooldown, yield (`YIELD_RECHECK_SECS`) and free-pool reserve apply, and the same one
  "paused so your chat keeps working" item. The playbooks' tests pass unchanged.
- **Once a day:**
  - `review_pass (run_id PK, local_day UNIQUE, state CHECK IN ('done','failed','skipped'), calls,
    reasoning, ranking_json, words_json, added_json, created_at)` is migration 27;
  - the pass runs only if no row exists for the local day **and** the ledger's `Review` count for the UTC day
    is 0;
  - a rerun, a catch-up or Run now never makes a second call.
- **Order in a run.**
  1. The deterministic step runs first and posts the findings, which the strip shows at once.
  2. The pass runs next. While it waits it is `Handled::Defer`, so it never spends attempts.
  3. If the gate would defer past the review's local midnight, the run ends with "Model help skipped today:
     chat needed the calls".
- **One call:**
  - `model_fallback::complete_once(app, model, prompt, 800 tokens)`, recorded with
    `record_call(Spender::Review, pool)`;
  - a limit error holds the pool, as `draft_reply` does;
  - the prompt holds keys, titles, statuses, priorities, due dates, project names and each finding's rule and
    reason, at most 60 open tasks (no descriptions or notes).
- **The answer** is JSON, read by `read_pass(reply, findings, tasks)`:
  - `ranking`: finding ids;
  - `words`: id → 120 characters at most;
  - `added`: at most 3, each `{task key, field due|status|priority, value, reason}`. Each is checked by the
    same fix validation as the rules, and must name a task from the prompt;
  - `reasoning`: 1,500 characters at most, stored in `review_pass.reasoning`.
  - An unreadable answer keeps the rules' order and words, stores the reply's first 2 KB, and records `failed`.
    The call still counts.
- **The model's text is untrusted.** It is shown as plain text, never as Markdown or HTML. Added suggestions
  are marked "Model". Nothing applies without the user's click.

## UX (the bar: sturdy, unambiguous, few words)

Rules for every surface here:
- one obvious action per card or row;
- every state visible, nothing silent;
- a background run never moves the screen, reorders a list under the pointer, or inserts anything above what
  the user is reading;
- every string goes through `tr()`, under `chat.suggest.*`, `tasks.review.*` and `settings.review.*`.

### Suggestion cards, in an answer

They sit under the answer text and its grounding chip, before the run summary (`Transcript.tsx`), in
`features/proposals/ProposalCards.tsx`. Its model, `features/proposals/model.ts`, is pure and tested.

```
 Shodh suggests                                                       2 left
 ┌────────────────────────────────────────────────────────────────────────────┐
 │ Task      Re-run baselines with the fixed split                             │
 │           Thesis · Baselines · Due Fri 12 Dec · [3]      [Save]  Edit   ×    │
 ├────────────────────────────────────────────────────────────────────────────┤
 │ Decision  Use SIFT1M as the main benchmark                                   │
 │           ✓ Saved to memory                                       Open       │
 ├────────────────────────────────────────────────────────────────────────────┤
 │ Fact      Dataset licence: CC BY 4.0                                         │
 │           [5] · From a document                          [Save]         ×    │
 └────────────────────────────────────────────────────────────────────────────┘
```

| State | What shows |
|---|---|
| Answer still running | Cards drawn, Save disabled; tooltip "Ready when the answer ends" |
| Unsaved | **Save** (primary), Edit (tasks only), × |
| Editing (task) | Inline row: title field, workspace · project picker, due field; **Save**, Cancel; Enter saves, Esc cancels |
| Saving | Save shows a spinner and "Saving…"; the row's other buttons are disabled |
| Saved, task | "✓ Saved as THE-14" and **Open** (opens the issue; the user's click) |
| Saved, memory | "✓ Saved to memory" and **Open** (Settings → Memory at it) |
| Saved, since deleted | "Saved · since deleted", muted, no action |
| Dismissed | One muted line: "Dismissed" and **Undo** |
| Error | A line under the row: "Couldn't save: Baselines isn't a project of Thesis now." The primary becomes **Edit**. A memory conflict reads "Conflicts with a memory" with **Open**. |
| From a document | Under a decision or fact: "From a document" (tooltip: "Save only if it is right; it came from a source, not from you") |
| All decided | Header: "Shodh suggested 3 · done" |

Labels and tooltips:

| Label | Tooltip |
|---|---|
| Save (task) | Add to Tasks, linked to this chat |
| Save (decision) | Keep as a decision in memory |
| Save (fact) | Keep in memory |
| Edit | Change before saving |
| × | Dismiss |
| `[3]` | Passage 3 of this answer |
| Open | Show it |
| Undo | Bring it back |

### The Review strip, atop Tasks

It sits above the list header in My issues, Shodh's issues, All issues and a workspace's list. It is not on the
Projects list, a project page or an issue page alone. It lives in `features/issues/ReviewStrip.tsx`, with the
pure model `features/issues/review.ts`.

```
Collapsed (one row, 36 px; the default)
 ◎ Today's review · 4 suggestions · 09:00                                    Review ▾

Expanded (by the user's click; six rows, then it scrolls)
 ◎ Today's review · 4 suggestions · 09:00                                      Hide ▴
   THE-12  Data cleaning        Overdue since Tue 9 Dec     → Due Fri 12 Dec   [Apply]  ×
   THE-15  Run baselines        Blocked by THE-12, Fri 12   → Due Sat 13 Dec   [Apply]  ×
   THE-18  Run baselines again  Looks like THE-15           → Mark duplicate   [Apply]  ×
   THE-7   Weekly report        Waiting on you 4 days                          [Answer]
   6 more in At risk
```

| State | What shows |
|---|---|
| Never run | No strip. Settings → General says "First review at 09:00". |
| Checking | "◎ Checking your tasks…" with a spinner. Shown only if the strip was already on screen. |
| Suggestions | As above |
| Nothing to fix | "✓ Reviewed 09:00 · nothing to fix", muted, with × to hide it until the next review |
| Applied (row) | "✓ Due moved to Fri 12 Dec" and **Undo** for 5 s; then the row leaves and the count drops |
| Dismissed (row) | "Hidden for 14 days" and **Undo** for 5 s |
| Changed since | "Changed since the review", muted; the row leaves after 5 s |
| Duplicates not checked | Footer: "Duplicates not checked: search models not installed" |
| Couldn't run | "! Review couldn't run" and **Try again** (`review_run_now`); tooltip: the error in one line |
| All done | "✓ Today's review: done", muted |
| Model help (8c) | The model's words replace the reason; an ⓘ tooltip keeps the rule's words; added rows carry a "Model" chip (tooltip "Suggested by the model") |
| Model help waiting (8c) | Header suffix "· model help after your chat" |
| Model help failed (8c) | Header suffix "· model help failed" (tooltip: why) |

- **Nothing moves under the user.**
  - A review that finishes while Tasks is on screen inserts no strip.
  - An existing collapsed strip updates its count in place, at the same height.
  - An expanded strip shows "New review · Show" in its header. Its rows change only on that click.
  - The model's ranking reorders rows only when the strip is next opened. Its words replace the reasons in
    place.
- A row's key and title open the issue (the user's click). `J`/`K` and the issue keys are untouched: the strip is
  a separate tab stop with its own arrow keys.

Labels: Review, Hide, Apply, Answer, Undo, Try again, Show. Tooltips:
- Apply: "Make this change; Undo puts it back";
- ×: "Hide for 14 days";
- Answer: "Open the repeat's question";
- Review: "Open today's suggestions".

### The Attention item

```
 ◎ Today's review: 4 suggestions                                         [Review]
   2 overdue · 1 duplicate · 1 waiting on you · 09:00
```

- Its states:
  - `needs_you` in Attention while any finding is open;
  - "Today's review: done" in Info once all are decided;
  - "Today's review couldn't run" in Info, with **Open**;
  - no item on a day with nothing to fix.
- **Review** opens Tasks with the strip expanded (the user's click).
- The "Why is this here?" popover gains: "Suggestions from today's review."

### The settings switch (Settings → General, under Background)

```
 Daily review                                          Checks tasks at 09:00
   Model help   [ ○ ]                                  1 model call a day
                Gemini 2.5 Flash · shares chat's limit
   Last review 09:00 · 4 suggestions
```

| State | What shows |
|---|---|
| Off (default) | Switch off; the model line is hidden |
| On | Switch on; the model line and whether it shares chat's limit (the PR 4 pool tag) |
| Saving | Switch disabled with a spinner |
| Can't run | "Off while Local-only is on" or "Needs a model · Settings → Model" (a link); switch disabled |
| Error | "Couldn't save. Try again." |

- The switch's tooltip: "Ranks and words the suggestions; counted in today's calls".
- The General section's description becomes: "Which key sends, how Shodh runs when closed, and the daily
  review."

### Tour scenes (desktop: both themes, 1000x700, no clipped text, three whole chats where the sidebar shows)

Each scene is added in all four places: `launch_probe.rs` (`TOUR_SCENES`, with seeding), `LaunchProbeHost.tsx`,
`app/tests/launchTour.test.ts` (the exact list) and `release.yml`'s `$tourScenes`.

- **8a:**
  - `chat-suggestions`: a seeded conversation whose transcript has a `propose_items` step, with one unsaved
    task, one saved decision and one fact from a document;
  - `chat-suggestion-edit`: the task card in Edit;
  - `issue-provenance`: a `suggestion` task's page with "Suggested in chat", passage chips and Open chat.
- **8b:**
  - `review-strip`: expanded, with a row of each rule, on seeded issues that trip each one;
  - `review-empty`: nothing to fix;
  - `inbox-review`: the Attention tab with the item;
  - `issue-history-review`: an issue whose History shows "You, from the daily review".
- **8c:**
  - `settings-review`: model help on, with the model line;
  - `review-strip-model`: the model's words and a "Model" row.
- **Phone:** with question 4 A, `connected-answer-suggestions` in `android-screens` and `ios-screens`
  (`mobile/tests/tour.test.ts`, `ci.yml`'s shot list). With B or C there is no phone shot, because the phone
  shows none of it.

## Tests (each runs in CI; recorded model replies only)

The §13 row 8 requirements, then the rest.

| §13 requirement | Test (file) |
|---|---|
| Saved items carry turn and citations | `save_task_carries_the_conversation_turn_and_cited_passages`, `save_decision_writes_a_decision_memory_approved_in_the_conversation` (`proposal_commands.rs` tests) |
| Proposals write nothing | `propose_items_writes_nothing_and_navigates_nowhere`: tasks, memories, `chat_proposal`, the Inbox and the audit's write events are unchanged, and no `navigated` event (`agent_tools/proposals.rs` tests) |
| Review findings from fixtures | `review_rules_match_the_fixture_table`: `review/fixtures/tasks.json` with the expected findings, one case per rule and per precedence clash; `duplicates_pair_titles_within_a_project_only` (deterministic test embedder); `the_duplicate_cutoff_separates_duplicate_titles_with_e5` (E5 step) |
| 14-day dismiss | `a_dismissed_finding_stays_hidden_14_days_and_returns_on_day_15`, `a_dismissal_lapses_when_its_facts_change` |
| No desktop notification | `the_review_never_notifies` (a full run, the recording env), and `review_code_never_calls_notify` (a source test over `review/`) |
| Checks run with the pass off | `checks_run_with_model_help_off_and_record_no_call` (ledger `review` = 0) |
| Pass off by default | `model_help_is_off_by_default_and_in_an_older_settings_file` (`app_settings.rs`) |
| 1 call a day when on | `model_help_makes_one_call_a_day_through_reruns_catch_up_and_run_now` |
| Counts in the ledger | `model_help_counts_as_review_on_its_pool` |
| Yields to chat | `model_help_waits_while_the_user_is_answering`, `model_help_waits_for_a_limit_reset_and_gives_up_at_day_end`, and the playbook gate tests passing unchanged through `chat_first_gate` |
| Setting refused to the agent | `update_setting_refuses_review` (`agent_tools/settings.rs`); the coverage entries for `review_settings_*` |

- **8a, also:**
  - `the_model_cannot_supply_provenance_to_propose_items`;
  - `unknown_citations_and_unknown_projects_are_refused_with_the_valid_ones`;
  - `a_second_propose_items_in_one_answer_is_refused`;
  - `automations_are_never_given_propose_items`;
  - `side_threads_are_not_given_propose_items`;
  - `save_twice_from_two_windows_makes_one_task` (derived id);
  - `a_crash_between_the_task_and_its_row_finishes_on_the_next_save`;
  - `save_reads_the_saved_transcript_not_the_window`;
  - `save_before_the_answer_is_saved_is_refused`;
  - `a_tainted_fact_is_marked_from_a_document`;
  - `provenance_survives_an_edit_and_a_reload` (`task_db_tests.rs`);
  - the phone's golden JSON unchanged for tasks without provenance, plus one with it (`phone_link.rs`);
  - `migration_25_applies_twice_safely`;
  - frontend `tests/proposalCards.test.ts`: every state of the table above, from detail and rows;
  - `tests/taskHistory.test.ts`: the saved-from-suggestion row.
- **8b, also:**
  - the moved at-risk table tests, unchanged;
  - `apply_rechecks_and_marks_a_changed_finding_stale`;
  - `apply_records_the_user_with_the_review_run_and_reason`;
  - `the_duplicate_fix_cancels_and_links_in_one_call`;
  - `undo_restores_the_values_and_reopens_the_finding`;
  - `a_resumed_run_makes_no_second_finding`;
  - `a_new_run_supersedes_yesterdays_open_findings`;
  - `one_inbox_item_updated_never_repeated`;
  - `the_item_moves_to_info_when_all_are_decided`;
  - `no_task_database_skips_with_a_reason`;
  - `missing_search_models_skip_duplicates_and_say_so`;
  - `title_vectors_are_reused_until_the_title_changes`;
  - `the_review_job_is_made_once_daily_at_nine_and_catches_up_once`;
  - `the_review_lane_ticks_beside_the_others` (`engine_commands.rs`);
  - `task_review_lists_findings_and_opens_the_strip` (`expect_navigation`);
  - the coverage and navigation gates;
  - `migration_26_applies_twice_safely`;
  - Rust `InboxKind::Review` round trip;
  - frontend `tests/inboxModel.test.ts`: the review kind in Attention, Info and failed;
  - `tests/reviewStrip.test.ts`: every state; no rows change while expanded until Show; the count updates in
    place;
  - `tests/agentNavigation.test.ts`: the `review` view.
- **8c, also:**
  - `an_unreadable_answer_keeps_the_rules_order_and_counts_the_call`;
  - `added_suggestions_must_name_a_task_and_a_valid_fix`;
  - `the_reasoning_is_stored_with_the_run`;
  - `local_only_skips_model_help_and_says_why`;
  - `migration_27_applies_twice_safely`;
  - frontend `tests/reviewSettings.test.ts`: the switch's states.
- **Tour:** the scenes above in `launchTour.test.ts`.

## Departures from the spec

1. **Migrations 25, 26, 27, not 19.** The spec predates PRs 1–7. The inbox kind, job kind and spender already
   exist, so only the new tables are added.
2. **`propose_items` takes no `source`.** The spec's `source: {conversation_id, turn_id, citations}` would let
   the model write provenance. The host builds the conversation, run and step (the memory tools' rule). The
   model gives only citation numbers, and they are checked against the run's passages. The argument is
   `{items: [...]}`, because tools take objects.
3. **"No extra calls" holds only when the tool is called with the answer's other tools.** The harness has no
   terminal tool, so a call after the answer costs one more round. It is counted as chat and shown in today's
   calls. The tool's description asks for the cheap order.
4. **"from your message" becomes the passage chips, or nothing.** The app can't verify that a decision came
   from the user's words, so it never says so. A decision or fact drawn from a document says "From a document".
5. **Provenance lives in `task.provenance_json`, through a new optional `TodoItem.provenance`.** Nothing wrote
   that column, and `task_change` has no `source_json`. Writing it on insert only, never on update, keeps a
   task's origin across edits without a new column.
6. **Apply records the user, with the review run as reference** (`actor user`, `actor_ref review:<run>`,
   reason), not `automation`. The user clicked Apply. Recording "automation" would credit the job with a choice
   it didn't make. The run and the reason are kept, so §2's "who or what, and why" still holds. History reads
   "You, from the daily review".
7. **A dismissal keys on the facts that fired the rule**, not on the suggested value. An overdue task's
   suggested date changes every day, so keying on it would make Dismiss never hold.
8. **The checks are sharpened:**
   - "due date before a blocker's" is `Risk::BlockerLate`, one card per task;
   - an overdue blocker folds into its own `overdue` card;
   - a project at risk shows as `after_target` cards on its issues;
   - "a done blocker still linked" becomes `unblocked`: views already ignore closed blockers, so a link left in
     place is harmless, but an unblocked task still parked in Backlog is worth a nudge.
9. **Not every finding has a field fix.** The repeat-question rule's one action is **Answer** (it opens the
   question). Choosing for the user would take the user's judgement, which §3 forbids.
10. **`review_apply` maps to `update_task` and `link_tasks`**, because the duplicate fix links `duplicate_of`.
11. **Duplicates embed titles fresh, on the installed E5, and cache them.** The index holds vectors of a
    composed task text, not titles, so it cannot answer "title similarity". The 0.90 cutoff gets a labelled
    fixture, run in CI's E5 step.
12. **Model help uses the automations' model**, not chat's, so it follows the user's PR 4 choice of whose quota
    background work spends. With Local-only it is off.
13. **No checkboxes on the cards.** Each card has its own Save, which is one action per card. The spec's
    `[ ]` would add a second way to say the same thing.
14. **"Give a task to Shodh → a playbook run" (deferred from 7b) is not in PR 8.** It needs:
    - a run-succeeded → task-completed path the engine does not have (`task_completed` flows the other way);
    - a "What should Shodh do?" flow with its own estimate and approval;
    - a link from a task to a playbook that survives edits of either.
    None of that is a proposal or a review, and the user asked for the minimal first version. It becomes its own
    PR after 8c, on PR 4's playbooks. Until then, "assign to Shodh" stays a label, as 7b shipped it.

## Risks

Sorted by whether CI can catch them.

1. **When the model offers cards. No test can catch this, so it is the biggest risk.** Every test uses
   recorded replies, so how often a real model calls `propose_items` is not measured. Over-offering would put
   cards under answers that didn't need them, which is what "artifacts only when asked" forbids.
   - It is bounded by question 1's rule, once per answer, at most 5 items, the tool's description, and no
     `propose_items` in automations or side threads.
   - It shows up in real use, and in today's calls when the tool's extra round recurs.
   - If it is noisy, the fix is the description or option B of question 1, never more cards.
2. **The duplicate cutoff on multilingual-e5-base.** E5's cosines run high for short unrelated titles (the
   repo's own cutoffs are 0.75 and 0.80). The labelled fixture runs in CI's E5 step on Linux and macOS. **If it
   fails, 8b stops** until the user decides from the measured numbers.
3. **Loading E5 at 09:00.** About a gigabyte, and seconds on the CPU, if it was unloaded while idle. It runs on a
   blocking thread, the strip says "Checking…", and the check is skipped when the model is not installed.
4. **The extra round from `propose_items`.** It is counted as chat and shown. It is bounded by the tool's
   ordering hint.
5. **Model help's words are untrusted text.** They are shown as plain text, its additions are checked by the
   rules' validation, and nothing applies without a click.

## Questions for the user

1. **When does Shodh offer suggestion cards in an answer?**
   - A. **When the chat holds a commitment, a decision or a fact worth keeping, or you ask what to do next**; at
     most 5, once per answer. *(Recommended: proposals come where they help; the cap and once-per-answer bound
     the noise.)*
   - B. **Only when you ask** ("make tasks from this", "what should I save?"). *(Quietest; you will rarely see
     them unless you know to ask.)*
   - C. **After any answer with something actionable.** *(Most help; risks a card under every answer, against
     "artifacts only when asked".)*
2. **When does the first review run?**
   - A. **At the first launch after the update, then daily at 09:00.** *(Recommended: you see it the same day,
     on your real tasks.)*
   - B. **At the next 09:00.** *(Simpler; nothing shows on update day.)*
3. **What does "Mark duplicate" do?**
   - A. **Cancels the newer issue and links it as a duplicate of the older**, as Linear does. *(Recommended:
     the list gets shorter, and the link keeps the trail; Undo reverses both.)*
   - B. **Only links them**, leaving both open. *(Gentler; the duplicate stays in your lists.)*
4. **Does the phone show suggestions?**
   - A. **A one-line note under the answer: "2 suggestions · Save on computer".** *(Recommended: nothing is
     hidden, and there is no new phone UI to build; follows the Code note.)*
   - B. **Full cards with Save on the phone.** *(Saves away from the desk; needs new phone UI and bridge
     commands.)*
   - C. **Nothing on the phone.** *(Smallest; a phone question's suggestions are seen only on the computer.)*

## Decided (2026-12-11)

All A; the departures and the deferral of "give a task to Shodh → a playbook run" are accepted.

1. **Cards are offered** when the chat holds a commitment, a decision or a fact worth keeping, or the user asks
   what to do next: at most 5, once per answer.
2. **The first review runs** at the first launch after the update, then daily at 09:00.
3. **Mark duplicate** cancels the newer issue and links it as a duplicate of the older; Undo reverses both.
4. **The phone** shows a one-line note under the answer: "N suggestions · Save on computer".

8a is built first; 8b starts after 8a merges.

## As built in 8a (where it differs from the text above)

- **A task suggestion takes workspace, project, due date and priority**, not an owner: a
  suggestion is the user's to do.
- **A fact is saved as a note** in memory, with its words. A decision is a `Decision` with
  `decisionText` and `decisionStatus` "made". The model gives no class or properties.
- **The edit row changes the title, the project (one of the task's workspace's) and the due
  date.** The workspace stays the one the suggestion named.
- **The issue page names the cited passages** ("[2] splits.pdf p. 4") beside "Suggested in
  chat" and **Open chat**. The chat is where the passages open.
- **The phone's note shows in the existing answer shots** (`connected-answer`,
  `connected-answer-end`): the demo answer has two suggestions. There is no new phone shot.
- **Save, Dismiss and Undo need the app database.** Without it, Save says so. Tasks kept in
  the calendar file have no projects to check.

## Global constraints

- No local cargo or npm builds. CI's jobs verify.
- One migration per PR. Created only if absent, and nothing uses `ALTER`.
- Each command lands with:
  - its `lib.rs` registration;
  - its `permissions/main-window.json` grant;
  - its `agent-coverage.json` entry;
  - a literal frontend use.
- Mutex locks use `.unwrap_or_else(|e| e.into_inner())`.
- No test, threshold or gate is weakened. The duplicate cutoff is measured, never tuned to pass.
- Commits and PR bodies carry no AI attribution.
- Each PR's body lists its tour scenes, so the user sees them before merge.
