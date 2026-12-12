# Memory diagnosis: why memory does nothing for the user (2026-12-12)

Phase 1: diagnosis only, no code changed. Base: `origin/master` 99bc4488 (0.0.12 + 8a).
Evidence comes from read-only copies of the user's data folder (`shodh.db` + WAL, `app_settings.json`,
`conversations.json`, `memory_store/memories.json`, `logs/shodh.log`, 2026-11-10 → 2026-12-11) and from the code.
Requirements the user added during the work: memory must be **automatic with any sign-in, Claude Max
included**, and it must **work for questions asked from the phone**.

## Corrections to the brief

| Brief said | Evidence says |
|---|---|
| The main model was a Claude Max sign-in | **Not on this machine.** All 170 audited questions used OpenRouter (`openrouter/...` in every `question` payload). Every omp start reads `provider env ["OPENROUTER_API_KEY"]`. `models.chosen` = `openrouter / nemotron-3-super-120b-a12b:free`, `retiredSignIns.providers = []`. The hypothesis does hold **in the code** as a latent blocker (see B). |
| No "memory unavailable in time" warnings | True, but there are **15 × `WARN memory recall timed out; only core injected`** across 27 questions in the log. |
| `conversations.json` has 67 chats, none with a workspace | The live file now holds **1 conversation** (8 messages), and it has `workspaceId = folder-…-xch1vs` (Research Papers). The `.bak` written 3 s earlier has none. The audit log names ~17 conversation ids. Outside this brief, but chats may have been lost: worth its own look. |
| `memory_store/` and `recall/` might be the store | `memory_store/memories.json` is the removed legacy store (118 messages, 9 from the user, none a fact). It was imported once on Oct 7 (`learned-v1`; 6 model calls, 0 proposals). `recall/recall.db` is the **coding-session Recall feature** (`recall_search/scope/open`, `recall-settings.json` tools `["claude_code"]`), not user memory. Those three tools are not memory tools. |

**The live memory store** is the Lance table `lance_data/statements.lance`, with dynamics in `shodh.db` →
`statement_dynamics` (`memory_commands.rs:5-7`, `:404-418`). It holds 994 rows: Paper 889, Author 55, Venue 49 and
Procedure 1, all `global`. The 993 Paper/Author/Venue rows are the citation graph (source = a file path,
`research/citations/build.rs:823-836`). `memory_source_prefixes()` (`conversation://`, `settings://memory`,
`slack-memory://`, `user_memory/guard.rs:10-18`) keeps them out of recall, the core and Settings, as a prefilter
(`statements/store.rs:1448-1461`, `lance.rs:491`). So they are neither a wrong-recall source nor a crowding source.

**User memories in the store: exactly 1.** It is `mem-8d195df3`, a learned Procedure, "List-Search-Open Procedure:
1. list_sources 2. search_documents 3. open_document". It was accepted from a consolidation suggestion on Oct 13
(the only `memory_write` audit event ever). Current code would mark it stale ("Only Shodh's own lookups"). It is not
core, `use_count = 0`, and `statement_links` = 0 and `run_memories` = 0. `run_memories` is deleted only on forget
(`statements/sqlite.rs:525`), so **no memory was ever recorded as put in front of an answer.**

**What the user actually said to Shodh.** 170 questions (143 in Oct, 20 in Nov, 7 in Dec). Almost all are tests
("is this working?" ×15, "show me the calendar", "tell me about the papers"). No question contains
"remember". One contains a real decision: **2026-11-15 10:58, "Yeah do it once. Let's target 1k users for
now."** It was asked from the phone (uuid conversation id `a12778c4-…`, phone_link events that day). That
decision is the test case used below.

---

## A. Recall injection: does a run receive core and recalled memories?

**Finding.** The path is wired end to end, but on this machine it has never put anything in front of a question.
Two independent reasons:
1. The store holds no core-class memory and no recallable one.
2. Recall itself timed out on 15 of 27 questions.

**Path.**
1. `agent_send` → `inject_memories()` (default true, `app_settings.rs:332`) → `recall_for_run(memory, text,
   scope.workspace, actor)` (`agent_session_commands.rs:3217-3248`).
2. Inside `recall_for_run_until` (`memory_commands.rs:495-550`):
   - `service()` (bounded by `RECALL_TIMEOUT` = 1.5 s),
   - `core_for_run` (unbounded, no embedder),
   - `recall()` (bounded, needs the embedder).
3. → `compose_run_memories` → `RunMemories.block`.
4. → `compose_message(..., memories.block, ...)` → `with_memories` puts `<memory>…</memory>` + "Current message:" in
   front of the user text (`:3298-3309`, `memory_commands.rs:598-603`).
5. → `prompt_scoped`.
6. `track_run` + `record_injected` + the "Used N memories" chip happen only when the result is `Some` (`:3227-3244`).

**Why recall times out.**
- The embedder is a `LazyModel`: loaded on first use and dropped after 10 idle minutes (`lazy_model.rs:12`, `:107-133`).
- The recall's `embed_query` is what triggers the load (Dec 11 13:13:04 → `load_ms=40507`).
- Cold loads on this laptop (DirectML, Iris Xe) took **28–50 s**: Nov 14 42 972 ms, Nov 21 37 003 ms, Nov 25 50 020 ms,
  Dec 9 28 476 ms, Dec 11 40 507 ms. Warm loads took 1.1–3.9 s.
- Every value is above the 1.5 s budget.
- The user asks a few questions with gaps longer than 10 minutes, so the first question of nearly every sitting
  finds the embedder unloaded.

Three timeouts happened with the embedder already loaded (Nov 15 05:59:19, Nov 21 17:58:55, Nov 25 17:18:01).
Each came while the previous answer's document search and reranking were still running. That is a second cause:
contention for the embedder or the engine. It is not pinned down further, and Phase 2 must measure it.

**With the real store, would a typical question recall anything?**
- No. The core needs a Project, a Preference, a self-Person or a user-worded Note (`standing.rs:42-50`), and
  there are none.
- The one Procedure would need cosine ≥ 0.80 (`recall.rs:46`) to a question about listing, searching and opening
  documents.

**Confidence:** high (code path, `run_memories = 0`, 15 WARN lines, load timings).

## B. The learner: why `proposed=0` every day

**Finding.** Consolidation is not failing. It has nothing to work on: it acts on existing memories and episodes
(contradictions, archive, facts from episodes) and on tool sequences (`consolidate.rs:1-19`), and lookup-only
sequences are now refused. With one memory, `proposed=0` is the correct output.

The real gap is **per-turn capture, which has produced 0 proposals ever.** Every row of `memory_proposals` has
`origin = consolidate` (15 rows); none has `origin = turn`.

**Per-turn capture does run.**
1. `agent_send` → `learn.record_question(...)` when the user typed the words (`:3327-3334`; the phone sends
   `textOrigin: 'typed'`).
2. → `observe(RunFinished Completed)` → `enqueue`.
3. → 20 s debounce (`memory_learn.rs:976-1005`).
4. → `learn_from_turns` → `learn_from` (`learn/engine.rs:209-275`).

**What happens to each turn.**
1. **Prefilter `worth_learning`** (`learn/extract.rs:294`): a turn passes only if some non-question sentence has a
   first-person word or a keep word (`FIRST_PERSON` `:182-201`, `KEEP_WORDS` `:205`, `KEEP_PHRASES` `:216`).
   - "Yeah do it once. Let's target 1k users for now." **fails**, because "let's" is not in `FIRST_PERSON`. So the
     decision was **never sent to the model**.
   - A failing turn returns `Ok(report)` with `skipped = "nothing the user said was about themselves"`, and that is
     neither logged nor shown (`memory_learn.rs:1019-1036` logs only when `proposed` is non-empty).
2. **Model call.** `memory_learn_usage` shows 0–6 calls a day in October and **one call each on Nov 15 and
   Nov 28**.
   - Nov 15: 4 769 chars in, **16 chars out = `{"memories": []}`**. That call was the previous turn, "Is my
     cognitive architecture scalable to 10k concurrent users" (it passed the filter on "my"). It was learned alone,
     because the decision came 26 s later, past the debounce.
   - Nov 28: 3 920 in, 16 out. The empty output is correct for questions.
3. **No user statement to learn from.** Decisions are usually settled in the exchange ("do it once", "let's
   target…") or in the answer. The extractor is told never to extract from the assistant's reply
   (`extract.rs:331`), so a decision the user only ratifies is structurally unlearnable.

**Model selection and the subscription case (the hypothesis).**
- `AppModels::model` (`memory_learn.rs:614-645`) picks the configured `LLMMode` (`choose_model`, `:211-245`). For
  a picker provider it returns `fallback_text_model(..., Purpose::Learning)`, which is a **direct call**.
- Direct calls exclude subscriptions: `Caller::Direct => model.provider.kind() != ProviderKind::Subscription`
  (`harness/model_fallback/resolve.rs:259`; "direct calls: no subscriptions", `model_fallback.rs:729`).
- With only a Claude Max sign-in, the plan falls to automatic candidates (connected API-key providers, local
  models, free OpenRouter). If none are connected, every learning call fails with `LearnError::Model`. That error
  is logged at INFO ("learning from a conversation was skipped") and raises the "Learning memories failed"
  notification.
- Meanwhile `memory_learn_status` reports `available: true`: `model()` returns `Ok` without checking that the
  plan can reach anything (`memory_learn.rs:1246-1254`).
- Verdict: **refuted for this user's data** (OpenRouter key present, calls made). **Confirmed as a code fact:
  automatic learning is impossible on a subscription-only sign-in as built.**

**Confidence:** high for the prefilter drop, the 0 turn proposals and the direct-call exclusion; medium for the
"available: true" claim (read from code, not observed).

## C. The memory tools are never called

**Finding.** Zero calls is consistent with what the user typed. No message asked to remember, and no message
stated a lasting fact in the first person. It is not evidence of a prompt fault.

**Evidence.**
- The prompt leads with the memory rule: "call remember with the user's own words…" (`harness/profile.rs:324-327`),
  plus the `<memory>` block rule (`:384-388`). `remember` and `recall` are `Essential` (always loaded,
  `agent_tools/memory.rs:447`).
- The document rule is equally direct ("call search_documents first", `:328`), and the user's questions were about
  documents: 112 `search_documents` and 142 `open_document` calls.
- An explicit "Remember that …" never depends on the model. `memory_request` (`learn/explicit.rs:336`) saves it
  before the run (`agent_session_commands.rs:3273-3289`). So `remember` tool calls should be rare by design.
- Auto-recall does make `recall` redundant for most questions. The prompt reserves it for "what you remember about
  them" questions.
- Contributing factor: 102 tools in one session (Dec 11 `toolNames`) on free models (nemotron). Tool choice beyond
  the obvious is weak, which matters for any fix that relies on the model choosing to save something
  (`remember`, 8a `propose_items`).

**Confidence:** high that it is not the root cause. Low for how free models would behave if the user did state facts.

## D. Visibility: what the user can see today

**What exists** (Settings → Memory, `MemorySettings.tsx`; the workspace view passes `scope`):
- the "Use memories in answers" switch,
- "Always included in answers (N)" (the core) with Outdated,
- suggestions with Accept/Reject/Undo and today's learning usage and rejections,
- each memory with its text, strength, since, last used, scope, a link to "From ‘<chat>’", and Edit / Pin /
  History / Forget,
- Export JSON,
- the "Used N memories" chip under an answer, with Not relevant.

**What is missing for symptom 3.** The user cannot see:
1. **Why nothing was saved.** Skipped turns (prefilter), empty model answers and failed calls leave no trace in
   the UI. The memory list is simply empty.
2. **Whether recall ran.** When recall times out, the chip is absent, which looks the same as "nothing relevant"
   (`agent_session_commands.rs:3227-3244`). The 15 timeouts are only in the log.
3. **That learning cannot work** on a subscription-only sign-in (`available: true`, see B).
4. **A way to add a memory in Settings.** There is no "Add" command. `api.ts` has list, update, pin, forget,
   export and the suggestion commands. The empty state tells the user to ask in a chat.
5. **The source chat.** The "From ‘…’" link names "a deleted conversation" when the chat is gone, and only 1 chat
   remains in the live file.

**Confidence:** high (read from code); not screenshot-verified.

## E. Wrong recalls

**Finding.** **No evidence on this machine.**
- Nothing was ever injected (`run_memories = 0`, no chip could have shown).
- The only memory is a non-core Procedure.
- The citation-graph rows are excluded by prefilter.

**Mechanisms that would produce wrong recalls once memories exist** (from code, untested on data):
1. **Core is by class, not relevance.** Up to 20 Project, Preference, self-Person and user-worded Note memories go
   in front of **every** question in scope (`standing.rs:1-19`, `:32-37`), ordered by strength. No floor removes a
   faded or stale one. This is the likeliest "irrelevant memory in my answer" mechanism.
2. **Staleness is only marked.** The block says "may be outdated (since <date>)" (`recall.rs:52`, `:433`).
   Supersession happens only on the same identity, and contradictions only through consolidation suggestions that
   ask the user.
3. **The 0.80 cosine gate has a measured margin of ~0.04** (related 0.81–0.86, unrelated 0.70–0.77,
   `recall.rs:42-46`). A short unrelated question can cross it.
4. **Scope.** Before Dec 11 every chat was global. Phone workspace questions are global (H). So workspace-specific
   facts can surface everywhere.

**Confidence:** low that any of these caused the user's report. Ask the user for one concrete example (see
questions).

## F. Everything that fails silently

| Where | What happens | Visible? |
|---|---|---|
| `learn_from` prefilter (`engine.rs:237-246`) | Turn dropped, `skipped` set | Never logged or shown |
| `LearnState::learn` Ok with 0 proposals (`memory_learn.rs:1020-1036`) | Nothing | Not logged |
| `LearnState::learn` learner unavailable (`:1012-1017`) | Returns | `debug` (filtered out at INFO, `log_filter.rs:20`) |
| `recall_for_run` service error (`memory_commands.rs:505-508`) | Nothing injected | `debug` |
| Recall with search models missing (`:536-539`) | Nothing recalled | `debug` |
| Recall timeout (`:544-547`) | Nothing recalled | WARN in the log only; no chip, no UI. It says "only core injected" even when the core is empty |
| Recall returns 0 above the gate | Nothing recalled | Not logged (no top-similarity trace) |
| `reinforce_used` memory unavailable (`:342-347`) | Nothing reinforced | `debug` |
| `spawn_sleep` learner open failure (`memory_learn.rs:1106-1108`) | Consolidation skipped | Silent `continue` |
| `memory_learn_status` on subscription-only | Says available | Wrong |
| Phone workspace question (H) | Memory scope silently global | No |

## G. Will an 8a "Save as decision" be recalled later?

**Mostly no, and only after a click.**
- `save_memory` writes `Decision{decisionText, decisionStatus: made}` with `extractor = Llm`, in the chat's
  workspace scope (`proposal_commands.rs:306-366`).
- Decision is **not a core class** (`standing.rs:43`). A fact saved through 8a is a Note with extractor Llm, which
  is not core either (`standing.rs:147-152`).
- So both rely on recall, which needs:
  - (a) the embedder to answer within 1.5 s (it did not on 56% of questions here),
  - (b) cosine ≥ 0.80 between the later question and the model's phrasing of the decision,
  - (c) the same workspace or global scope.
- A later "what scale are we building for?" against "Target 1k concurrent users" is a paraphrase near the gate.
- It also needs the model to call `propose_items` and the user to press Save. That is not automatic.

**Confidence:** high on the classes, gate and timeout; medium on the similarity outcome (not measured).

## H. Phone

**Finding.** The phone uses the desktop's `agent_send`: `phone_link.rs:1152-1191` calls
`agent_session_commands::agent_send` with the phone's args. Core, recall and learning therefore run exactly as
on the desktop, with the same timeouts and the same prefilter. The test decision ("Let's target 1k users") was a
phone question and was dropped by the prefilter.

**Phone-only defect.**
- `mobile/src/lib/ask.ts:155` sends `scope` (and with it `workspaceId`) **only when the question carries
  passages**, such as a photo. `agent_start` receives the workspace (`:107-110`), but `agent_send` takes the
  workspace only from `SendScope.workspace_id` (`agent_session_commands.rs:1063-1076`), with no fallback to the
  session's.
- `mobile/tests/ask.test.ts:42-72` locks this in: a question in workspace `w1` is sent without `scope`.
- So a workspace question from the phone:
  - recalls only **global** memories and never sees the workspace's core,
  - files what it learns as **global** (`learned_scope(None)`),
  - searches **unscoped**, and
  - gets no workspace instructions block.

**Telegram** (`connectors/telegram.rs:1161`, `:1176`): `recall_for_run` and `file_memory_request` with workspace
`None`, and learning through `record_connector_turn` with `learned_scope(None)`
(`memory_learn.rs:936-963`). Global by design. It shares the recall timeout.

**Confidence:** high (code and test).

---

## Root causes, ranked

1. **Nothing gets saved automatically.** On this machine the store holds 1 junk memory after 2½ months.
   - Per-turn capture produced 0 proposals ever.
   - The first-person prefilter drops decisions phrased as "let's…" or ratified in passing ("Yeah do it once.
     Let's target 1k users for now." was never sent to the model).
   - The extractor may not use the answer, where decisions often live.
   - The learner's direct-call path cannot use a subscription sign-in at all (`resolve.rs:259`).
2. **Recall misses its 1.5 s budget on most first questions.** There were 15 timeouts in 27 questions. The
   lazily loaded embedder takes 28–50 s cold and is unloaded after 10 idle minutes; a second, unmeasured cause is
   contention with a running search. Even a full store would mostly not be recalled.
3. **Decisions and learned facts are recall-only.** They are not core, so they depend on cause 2 plus a 0.80
   cosine gate with a 0.04 margin. 8a saves therefore rarely come back.
4. **Everything above is silent.** Skipped turns, empty extractions, recall timeouts, "learning available" on a
   subscription-only sign-in and the phone's global scope are invisible in the UI (symptom 3).
5. **The phone drops the workspace scope** (H): wrong memory scope in both directions, and an unscoped search.

Symptom 2 (wrong recalls) has no supporting evidence here. Nothing was ever injected.

## Smallest fix for each (to be judged against "automatic, any sign-in, phone too")

| # | Change | Where | Proof (test) | What the user sees | Size |
|---|---|---|---|---|---|
| 1a | Learn from what the user *agreed to*, not only first-person statements. Drop the `worth_learning` gate for turns that follow an answer (send the user turn with the preceding answer as context), add "let's", "we'll", "go with", "decided" and "agreed" to the cue lists, and let the prompt extract a decision the user ratifies, with the user's ratifying words as evidence. Keep the daily caps. | `learn/extract.rs:182-310`, `extraction_prompt` `:324-370` | Unit: `worth_learning("Yeah do it once. Let's target 1k users for now.")` is true. Engine test with a fake model: the turn yields a Decision proposal citing "Let's target 1k users". | "Remembered · Undo" under that turn, with no "remember" typed | S–M |
| 1b | **Make the learner work with any sign-in.** When the direct plan has no reachable model, run the extraction as an omp side run on the chat's own model; side runs already accept subscriptions (`Caller::Agent`). Make `memory_learn_status.available` reflect real reachability. | `memory_learn.rs` `AppModels::model` / new side-run `LearnModel`; `memory_learn_status` | Test: a ClaudeSub-only plan → learning uses the agent path (fake session), not `LearnError::Model`. Status test: no reachable direct model and no side path → `available=false` with a reason. | Learning works on Claude Max only; Settings never claims it works when it can't | M–L |
| 2 | **Recall must be ready before the question, not given more time.** Warm the embedder in the background at `agent_start` (the user opens or continues a chat), and do not idle-unload it while an agent session is live and the store has memories. Measure the warm-contention case before changing anything there. The timeout stays as is. | `agent_session_commands.rs` (`agent_start`), `lazy_model.rs` keep-loaded hook (`keep_loaded` already exists) | Counting-loader test: after `agent_start`, the embedder is loaded before the first `agent_send`. Log check on the user's machine: WARN count goes to 0 for first questions. | "Used N memories" appears on the first question of a sitting | M |
| 3 | Make current `Decision` memories (status made) core in their scope, newest first, inside the existing 20-item / 1 500-char cap. | `standing.rs:43` + `is_core` | `core_for_run` test: a saved 8a decision is in the next run's block in the same workspace, and absent in another workspace | A decision saved in one chat shows in the next chat's "Used memories" | S |
| 4 | Make every failure visible. Log skipped and empty extractions at INFO with a reason code and record them in today's rejections, which Settings already shows. Add a "Memory not ready" line under an answer when recall timed out. Make the timeout WARN accurate ("no memories injected" when the core is empty). | `memory_learn.rs:1019-1046`, `memory_commands.rs:544`, `UsedMemoriesChip` | Tests for the reason codes; a UI test for the timed-out line | Settings → Memory says why the last turns saved nothing; answers say when memory was skipped | S–M |
| 5 | When `SendScope` has no workspace, `agent_send` takes the session's workspace (set by `agent_start`), and the phone always sends `scope.workspaceId`. | `agent_session_commands.rs:3175-3203`; `mobile/src/lib/ask.ts:155`; update `ask.test.ts:53` | Phone e2e: a workspace question recalls that workspace's core and learns into it | Phone answers in a workspace use and save that workspace's memories | S |
| 6 | "Add memory" in Settings → Memory (`memory_remember` command, `SETTINGS_SOURCE`, so it is core) | `memory_commands.rs`, `MemorySettings.tsx` | Command test; UI test | User can state a fact directly and see it in "Always included" | S |

Fixes 1a, 2 and 3 alone would have turned the Nov 15 phone decision into a memory, and put it in front of the
next question. 1b is what makes that true on a Claude Max-only setup. **Without 1b, requirement 1 ("automatic,
any sign-in") cannot be met**: the learner's current transport cannot reach a subscription.

## Not determined

- **The cause of the 3 warm-embedder timeouts** (contention with a running search, or the engine lock). It needs a
  trace; I did not run the app.
- **Real cosine scores** of decision phrasings against later questions with multilingual-e5-base. They need the
  model; nothing was run.
- **Whether Claude subscription terms allow** background extraction calls through omp (`CLAUDE_TERMS_NOTE` exists in
  `connect_commands.rs`).
- **Why `conversations.json` shrank** to one chat.
- **The UI.** It is read from code only; no screenshots.
