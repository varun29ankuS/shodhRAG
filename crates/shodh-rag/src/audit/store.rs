//! SQLite storage of the audit chain.
//!
//! Durability: WAL journal with `synchronous=FULL`, so every committed event
//! survives an OS crash or power loss, not only an app crash. Audit volume is
//! a handful of rows per answer, so the extra fsync per commit is negligible.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, ErrorCode, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::write_gate::{guard_reads, may_wait_for_audit_writer, write_in_turn, WriteGate};
use super::{
    canonical_json, AuditError, AuditEventType, AuditKey, AuditQuery, AuditRecord, AuditResult,
    AuditRow, AuditStats, MonthStats, SharedConnection, UnrecordedEvents, VerifyReport,
    GENESIS_HASH, LOCAL_OWNER, SYSTEM_PRINCIPAL,
};

pub const DEFAULT_RETENTION_DAYS: u32 = 365;
pub const MIN_RETENTION_DAYS: u32 = 1;
pub const MAX_RETENTION_DAYS: u32 = 3650;

const DEFAULT_LIMIT: u32 = 200;
const MAX_LIMIT: u32 = 1_000;
const RETENTION_KEY: &str = "retention_days";
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

/// Ordered schema migrations of `shodh.db`. Never edit an applied entry; append a new one.
/// The database is shared: the audit chain (1), the dynamics of typed statements (2), the
/// generated-visuals gallery (3), learned-memory suggestions (4), research objects (5: snippet
/// images, Result extraction records and rejections), the citation graph (6: the scholarly
/// API cache, per-file scans and the build report), the model catalog cache (7) and
/// workspaces (8: workspaces, their versioned instructions and sources), the Inbox (9),
/// the learning model's rejected answers (10), forgotten suggestions (11), the statement
/// store's state (12), what happened to memories in each answer (13), evidence tables
/// (14), the evidence tables' daily call counter and fill-job state (15) and the captures
/// of their hand fills with the `model_unavailable` pause (16), and later the scheduler
/// engine (19), What's new (20), the ledger of model calls (21), the steps and
/// approvals of automations (22), the automations' cache of unchanged steps (23) and
/// notices (28) use one version sequence, so every component that opens it sees the same
/// schema.
const MIGRATIONS: &[(i64, &str)] = &[
    (
        1,
        "CREATE TABLE audit_events (
        id INTEGER PRIMARY KEY,
        ts TEXT NOT NULL,
        principal TEXT NOT NULL,
        conversation_id TEXT NULL,
        profile_id TEXT NULL,
        run_id TEXT NULL,
        event_type TEXT NOT NULL,
        payload_json TEXT NOT NULL,
        prev_hash TEXT NOT NULL,
        hash TEXT NOT NULL
    );
    CREATE INDEX audit_events_ts ON audit_events(ts);
    CREATE INDEX audit_events_type_ts ON audit_events(event_type, ts);
    CREATE INDEX audit_events_conversation ON audit_events(conversation_id);
    CREATE TABLE audit_settings (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );",
    ),
    (
        2,
        // Mutable state of statements whose content lives in LanceDB: recall strength is
        // stored at an anchor time and decayed lazily at read time, so reads never rewrite
        // rows. Links are undirected (from_id < to_id) Hebbian co-activation weights.
        "CREATE TABLE statement_dynamics (
            statement_id TEXT PRIMARY KEY,
            scope TEXT NOT NULL,
            class TEXT NOT NULL,
            strength REAL NOT NULL CHECK (strength >= 0.0 AND strength <= 1.0),
            anchor_at TEXT NOT NULL,
            importance REAL NOT NULL CHECK (importance >= 0.0 AND importance <= 1.0),
            use_count INTEGER NOT NULL DEFAULT 0,
            last_used_at TEXT NULL,
            pinned INTEGER NOT NULL DEFAULT 0,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX statement_dynamics_scope ON statement_dynamics(scope);
        CREATE TABLE statement_links (
            from_id TEXT NOT NULL,
            to_id TEXT NOT NULL,
            weight REAL NOT NULL CHECK (weight >= 0.0 AND weight <= 1.0),
            co_activations INTEGER NOT NULL DEFAULT 0,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (from_id, to_id),
            CHECK (from_id < to_id)
        );
        CREATE INDEX statement_links_to ON statement_links(to_id);",
    ),
    (
        3,
        // Visuals generated in answers (diagrams, charts, sketches, plots, simulations,
        // equations, tables), kept so they can be found, refined and reused. A refinement is
        // a new row of the same chain (`root_id`, `version`), never an edit of an earlier one;
        // title, pin, note and deletion belong to the whole chain. Captures of one answer are
        // deduplicated by content hash (`generated_visuals_origin`); the index ignores
        // deletion so a deleted visual is not captured again. `generated_visuals_fts` is an
        // external-content FTS5 index over title, note and source, kept by triggers.
        "CREATE TABLE generated_visuals (
            seq INTEGER PRIMARY KEY,
            id TEXT NOT NULL UNIQUE,
            root_id TEXT NOT NULL,
            parent_id TEXT NULL,
            version INTEGER NOT NULL CHECK (version >= 1),
            conversation_id TEXT NOT NULL,
            message_id TEXT NULL,
            thread_id TEXT NULL,
            turn_id TEXT NULL,
            kind TEXT NOT NULL CHECK (kind IN
                ('mermaid', 'chart', 'svg', 'plot', 'simulation', 'equation', 'table')),
            title TEXT NOT NULL,
            source TEXT NOT NULL,
            params_json TEXT NOT NULL DEFAULT '{}',
            content_hash TEXT NOT NULL,
            pinned INTEGER NOT NULL DEFAULT 0,
            note TEXT NOT NULL DEFAULT '',
            instruction TEXT NULL,
            created_by TEXT NOT NULL CHECK (created_by IN ('capture', 'user', 'agent')),
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            deleted_at TEXT NULL,
            UNIQUE (root_id, version)
        );
        CREATE UNIQUE INDEX generated_visuals_origin ON generated_visuals(
            conversation_id, IFNULL(message_id, ''), IFNULL(thread_id, ''), IFNULL(turn_id, ''),
            content_hash
        ) WHERE parent_id IS NULL;
        CREATE INDEX generated_visuals_root ON generated_visuals(root_id, version);
        CREATE INDEX generated_visuals_conversation ON generated_visuals(conversation_id);
        CREATE VIRTUAL TABLE generated_visuals_fts USING fts5(
            title, note, source,
            content = 'generated_visuals', content_rowid = 'seq', tokenize = 'unicode61'
        );
        CREATE TRIGGER generated_visuals_fts_insert AFTER INSERT ON generated_visuals BEGIN
            INSERT INTO generated_visuals_fts(rowid, title, note, source)
            VALUES (new.seq, new.title, new.note, new.source);
        END;
        CREATE TRIGGER generated_visuals_fts_delete AFTER DELETE ON generated_visuals BEGIN
            INSERT INTO generated_visuals_fts(generated_visuals_fts, rowid, title, note, source)
            VALUES ('delete', old.seq, old.title, old.note, old.source);
        END;
        CREATE TRIGGER generated_visuals_fts_update AFTER UPDATE OF title, note, source
        ON generated_visuals BEGIN
            INSERT INTO generated_visuals_fts(generated_visuals_fts, rowid, title, note, source)
            VALUES ('delete', old.seq, old.title, old.note, old.source);
            INSERT INTO generated_visuals_fts(rowid, title, note, source)
            VALUES (new.seq, new.title, new.note, new.source);
        END;
        CREATE TABLE visual_settings (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );",
    ),
    (
        4,
        // Learning from conversations: memories an LLM suggests from the user's turns (and
        // from consolidation), waiting for the user's decision or applied by the user's
        // automatic-learning policy. A suggestion is never edited after it is decided;
        // `fingerprint` (class + rendered text) suppresses duplicates and re-suggesting what
        // the user rejected. `memory_learn_usage` counts the learning model's calls per UTC
        // day for the cost caps; `memory_learn_state` keeps small values such as the time of
        // the last consolidation.
        "CREATE TABLE memory_proposals (
            id TEXT PRIMARY KEY,
            kind TEXT NOT NULL CHECK (kind IN
                ('remember', 'revise', 'link', 'resolve', 'archive')),
            origin TEXT NOT NULL CHECK (origin IN ('turn', 'evolve', 'consolidate')),
            status TEXT NOT NULL CHECK (status IN
                ('pending', 'accepted', 'rejected', 'learned', 'undone', 'stale', 'failed')),
            fingerprint TEXT NOT NULL,
            scope TEXT NOT NULL,
            conversation_id TEXT NULL,
            turn_id TEXT NULL,
            payload_json TEXT NOT NULL,
            confidence REAL NOT NULL CHECK (confidence >= 0.0 AND confidence <= 1.0),
            sensitive_json TEXT NOT NULL DEFAULT '[]',
            outcome_json TEXT NULL,
            error TEXT NULL,
            created_at TEXT NOT NULL,
            decided_at TEXT NULL
        );
        CREATE INDEX memory_proposals_status ON memory_proposals(status, created_at);
        CREATE INDEX memory_proposals_fingerprint ON memory_proposals(fingerprint, status);
        CREATE TABLE memory_learn_usage (
            day TEXT PRIMARY KEY,
            llm_calls INTEGER NOT NULL DEFAULT 0,
            input_chars INTEGER NOT NULL DEFAULT 0,
            output_chars INTEGER NOT NULL DEFAULT 0,
            proposals INTEGER NOT NULL DEFAULT 0,
            invalid INTEGER NOT NULL DEFAULT 0,
            refused INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE memory_learn_state (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );",
    ),
    (
        5,
        // Research objects. Snippet images are stored here, not in the LanceDB statement
        // rows: this database is encrypted when the app has a key (LanceDB is not), and
        // statement rows are appended on every edit, which would copy the bytes each
        // time. An image is content-addressed by the SHA-256 of its PNG bytes and referenced
        // from the Snippet statement as `shodh-blob:sha256:<hex>`. `result_extractions`
        // keeps the report of the last Result extraction per paper (what the comparison
        // coverage notes count); `result_rejections` remembers Results the user rejected,
        // by fingerprint, so a later extraction does not bring them back.
        "CREATE TABLE snippet_images (
            hash TEXT PRIMARY KEY CHECK (length(hash) = 64),
            png BLOB NOT NULL,
            width INTEGER NOT NULL CHECK (width > 0),
            height INTEGER NOT NULL CHECK (height > 0),
            created_at TEXT NOT NULL
        );
        CREATE TABLE result_extractions (
            file_path TEXT PRIMARY KEY,
            report_json TEXT NOT NULL,
            extracted_at TEXT NOT NULL
        );
        CREATE TABLE result_rejections (
            fingerprint TEXT PRIMARY KEY,
            file_path TEXT NOT NULL,
            rejected_at TEXT NOT NULL
        );
        CREATE INDEX result_rejections_file ON result_rejections(file_path);",
    ),
    (
        6,
        // The citation graph. `scholarly_cache` keeps OpenAlex answers (and "not found")
        // per request until `expires_at`, so a rebuild sends nothing it already asked;
        // `citation_scans` keeps each library PDF's parsed identity and references, keyed
        // by the file's size and modification time, so a rebuild parses only changed
        // files; `citation_graph_state` keeps the last build report.
        "CREATE TABLE scholarly_cache (
            key TEXT PRIMARY KEY,
            status INTEGER NOT NULL,
            body BLOB NOT NULL,
            fetched_at TEXT NOT NULL,
            expires_at TEXT NOT NULL
        );
        CREATE TABLE citation_scans (
            file_path TEXT PRIMARY KEY,
            fingerprint TEXT NOT NULL,
            scan_json TEXT NOT NULL,
            scanned_at TEXT NOT NULL
        );
        CREATE TABLE citation_graph_state (
            key TEXT PRIMARY KEY,
            value_json TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );",
    ),
    (
        7,
        // The model picker's list of models (OpenRouter's public list, parsed), so the
        // picker opens instantly and shows prices offline. Refreshed after its TTL.
        "CREATE TABLE model_catalog_cache (
            source TEXT PRIMARY KEY,
            models_json TEXT NOT NULL,
            fetched_at_ms INTEGER NOT NULL CHECK (fetched_at_ms >= 0)
        );",
    ),
    (
        8,
        // Workspaces: a named set of sources (folders, files, snippets, papers) with
        // instructions, where chats search only those sources. Instructions are versioned:
        // every edit is a new row, never an update. `workspace_state` holds one-time
        // bookkeeping (the import of conversations saved with a legacy space).
        "CREATE TABLE workspaces (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL,
            icon TEXT NOT NULL,
            color TEXT NOT NULL,
            template TEXT NOT NULL,
            pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
            archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            last_active_at TEXT NULL
        );
        CREATE TABLE workspace_instructions (
            workspace_id TEXT NOT NULL,
            version INTEGER NOT NULL CHECK (version >= 1),
            text TEXT NOT NULL,
            author TEXT NOT NULL CHECK (author IN ('user', 'agent', 'template', 'migration')),
            note TEXT NULL,
            created_at TEXT NOT NULL,
            PRIMARY KEY (workspace_id, version)
        );
        CREATE TABLE workspace_sources (
            workspace_id TEXT NOT NULL,
            kind TEXT NOT NULL CHECK (kind IN ('folder', 'file', 'snippet', 'paper')),
            ref TEXT NOT NULL,
            label TEXT NOT NULL,
            path TEXT NULL,
            added_by TEXT NOT NULL CHECK (added_by IN ('user', 'agent', 'migration')),
            added_at TEXT NOT NULL,
            PRIMARY KEY (workspace_id, kind, ref)
        );
        CREATE INDEX workspace_sources_ref ON workspace_sources(kind, ref);
        CREATE TABLE workspace_state (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );",
    ),
    (
        9,
        // The Inbox: approvals waiting on the user and background work that finished or
        // failed. `data_json` holds what an item's actions need (a session and step,
        // a task id); `link_json` what Open shows. Done and failed items are pruned after
        // their retention (see `crate::inbox`).
        "CREATE TABLE inbox_items (
            id TEXT PRIMARY KEY,
            kind TEXT NOT NULL CHECK (kind IN ('approval', 'memory', 'reminder', 'indexing',
                'tables', 'citation_graph', 'export', 'install')),
            status TEXT NOT NULL CHECK (status IN ('working', 'needs_you', 'done', 'failed')),
            title TEXT NOT NULL,
            detail TEXT NULL,
            link_json TEXT NULL,
            data_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX inbox_items_status ON inbox_items(status, updated_at);",
    ),
    (
        10,
        // Why the learning model's answers, or memories in them, were not used: one row per
        // parse failure, cut-off answer and dropped candidate, with a masked excerpt of the
        // answer (at most 2 kB) so a failure can be explained after the fact. Kept 14 days
        // (pruned on write); local only. Settings → Memory shows today's reasons.
        "CREATE TABLE memory_learn_rejections (
            id INTEGER PRIMARY KEY,
            day TEXT NOT NULL,
            turn_id TEXT NULL,
            model TEXT NOT NULL,
            code TEXT NOT NULL,
            detail TEXT NOT NULL,
            raw_excerpt TEXT NOT NULL CHECK (length(CAST(raw_excerpt AS BLOB)) <= 2048),
            created_at TEXT NOT NULL
        );
        CREATE INDEX memory_learn_rejections_day ON memory_learn_rejections(day, code);
        CREATE INDEX memory_learn_rejections_created ON memory_learn_rejections(created_at);",
    ),
    (
        11,
        // When the memory a suggestion stored or was about was forgotten. The suggestion's
        // texts are cleared then (see `user_memory::learn::inbox`); the row stays so the
        // same suggestion is not made again and "Recently learned" can say it was forgotten.
        "ALTER TABLE memory_proposals ADD COLUMN forgotten_at TEXT NULL;",
    ),
    (
        12,
        // Small values of the statement store: whether erased rows still wait for a purge
        // of the statement table's history, and which one-time cleanups ran.
        "CREATE TABLE statement_state (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );",
    ),
    (
        13,
        // What happened to a memory in one answer (run): given to it (`injected`),
        // reinforced because the answer used it (`used`), marked not relevant by the user
        // (`irrelevant`). One row per run, memory and kind, so feedback is applied once,
        // only to memories the answer was given, and a retried question reinforces a memory
        // once. Ids only, never a memory's words; a memory's rows go when it is forgotten.
        "CREATE TABLE run_memories (
            run_id TEXT NOT NULL,
            statement_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            created_at TEXT NOT NULL,
            PRIMARY KEY (run_id, statement_id, kind)
        );
        CREATE INDEX run_memories_statement ON run_memories(statement_id);",
    ),
    (
        14,
        // Evidence tables: a workspace's tables of papers (rows) × questions (columns).
        // A cell holds the answer, the verbatim quote it rests on and where it is; the
        // fill cache holds the model's raw answer per (paper content, column, model) so an
        // unchanged column of an unchanged paper never costs a second call. Deleting a
        // table, column or row removes its cells and the cache entries no other cell
        // uses; removing a paper from the library removes its rows.
        "CREATE TABLE evidence_table (
            id TEXT PRIMARY KEY,
            workspace_id TEXT NOT NULL,
            name TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX evidence_table_workspace ON evidence_table(workspace_id, created_at);
        CREATE TABLE table_column (
            id TEXT PRIMARY KEY,
            table_id TEXT NOT NULL,
            position INTEGER NOT NULL,
            question TEXT NOT NULL,
            kind TEXT NOT NULL CHECK (kind IN ('text', 'number', 'yes_no', 'choice')),
            options_json TEXT NOT NULL,
            instructions TEXT NOT NULL,
            column_key TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            revision INTEGER NOT NULL CHECK (revision >= 1)
        );
        CREATE INDEX table_column_table ON table_column(table_id, position);
        CREATE TABLE table_row (
            id TEXT PRIMARY KEY,
            table_id TEXT NOT NULL,
            position INTEGER NOT NULL,
            document_id TEXT NOT NULL,
            added_at TEXT NOT NULL,
            UNIQUE (table_id, document_id)
        );
        CREATE INDEX table_row_document ON table_row(document_id);
        CREATE TABLE table_cell (
            table_id TEXT NOT NULL,
            row_id TEXT NOT NULL,
            column_id TEXT NOT NULL,
            status TEXT NOT NULL CHECK (status IN
                ('empty', 'queued', 'verified', 'unverified', 'not_found', 'edited', 'failed')),
            value_json TEXT NULL,
            quote TEXT NULL,
            chunk_id TEXT NULL,
            page INTEGER NULL,
            bbox_json TEXT NULL,
            model TEXT NULL,
            column_revision INTEGER NULL,
            paper_hash TEXT NULL,
            filled_at TEXT NULL,
            edited_at TEXT NULL,
            error TEXT NULL,
            PRIMARY KEY (row_id, column_id)
        );
        CREATE INDEX table_cell_table ON table_cell(table_id);
        CREATE INDEX table_cell_column ON table_cell(column_id);
        CREATE INDEX table_cell_paper ON table_cell(paper_hash);
        CREATE TABLE table_fill_job (
            id TEXT PRIMARY KEY,
            table_id TEXT NOT NULL,
            created_at TEXT NOT NULL,
            state TEXT NOT NULL CHECK (state IN
                ('queued', 'running', 'paused', 'done', 'cancelled', 'failed')),
            planned_calls INTEGER NOT NULL CHECK (planned_calls >= 0),
            done_calls INTEGER NOT NULL CHECK (done_calls >= 0),
            next_attempt_at TEXT NULL,
            last_error TEXT NULL
        );
        CREATE INDEX table_fill_job_table ON table_fill_job(table_id, created_at);
        CREATE TABLE fill_cache (
            paper_hash TEXT NOT NULL,
            column_key TEXT NOT NULL,
            model TEXT NOT NULL,
            response_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            PRIMARY KEY (paper_hash, column_key, model)
        );",
    ),
    (
        15,
        // Evidence-table fill jobs. `table_calls`: the model calls tables made per UTC day
        // (the provider's daily window; the daily cap reads it; chat and agents do not
        // count here). On `table_fill_job`: the run that holds a job and its heartbeat (a
        // lease another process may take over only once it has expired), why a paused job
        // waits, a cancel asked of a running job, the backoff rung and the run of failing
        // papers that escalate pauses, and the panics of its runs. A table has at most one
        // active (queued, running or paused) job; the UPDATE only guards the index.
        "CREATE TABLE table_calls (
            utc_day TEXT PRIMARY KEY,
            calls INTEGER NOT NULL CHECK (calls >= 0)
        );
        ALTER TABLE table_fill_job ADD COLUMN run_token TEXT NULL;
        ALTER TABLE table_fill_job ADD COLUMN heartbeat_at TEXT NULL;
        ALTER TABLE table_fill_job ADD COLUMN pause_reason TEXT NULL
            CHECK (pause_reason IN
                ('daily_cap', 'quota', 'auth', 'unreachable', 'failing', 'busy'));
        ALTER TABLE table_fill_job ADD COLUMN cancel_requested INTEGER NOT NULL DEFAULT 0
            CHECK (cancel_requested IN (0, 1));
        ALTER TABLE table_fill_job ADD COLUMN backoff_step INTEGER NOT NULL DEFAULT 0
            CHECK (backoff_step >= 0);
        ALTER TABLE table_fill_job ADD COLUMN failure_streak INTEGER NOT NULL DEFAULT 0
            CHECK (failure_streak >= 0);
        ALTER TABLE table_fill_job ADD COLUMN panics INTEGER NOT NULL DEFAULT 0
            CHECK (panics >= 0);
        UPDATE table_fill_job SET state = 'cancelled'
         WHERE state IN ('queued', 'running', 'paused')
           AND rowid NOT IN (SELECT MAX(rowid) FROM table_fill_job
                              WHERE state IN ('queued', 'running', 'paused')
                              GROUP BY table_id);
        CREATE UNIQUE INDEX table_fill_job_active ON table_fill_job(table_id)
            WHERE state IN ('queued', 'running', 'paused');",
    ),
    (
        16,
        // Evidence tables. `table_fill_capture`: what each model call of a fill by hand sent
        // and received (prompt, raw reply), kept in this database (encrypted with it) so it
        // goes with its row, table, workspace or forgotten paper; a few per row. A job's
        // pause may now be `model_unavailable` (no usable model: the job waits for the
        // user). SQLite cannot change a CHECK, so `table_fill_job` is rebuilt with its rows
        // in their order and its indexes.
        "CREATE TABLE table_fill_capture (
            id TEXT PRIMARY KEY,
            table_id TEXT NOT NULL,
            row_id TEXT NOT NULL REFERENCES table_row(id) ON DELETE CASCADE,
            captured_at TEXT NOT NULL,
            capture_json TEXT NOT NULL
        );
        CREATE INDEX table_fill_capture_row ON table_fill_capture(row_id, captured_at);
        CREATE INDEX table_fill_capture_table ON table_fill_capture(table_id);
        CREATE TABLE table_fill_job_v16 (
            id TEXT PRIMARY KEY,
            table_id TEXT NOT NULL,
            created_at TEXT NOT NULL,
            state TEXT NOT NULL CHECK (state IN
                ('queued', 'running', 'paused', 'done', 'cancelled', 'failed')),
            planned_calls INTEGER NOT NULL CHECK (planned_calls >= 0),
            done_calls INTEGER NOT NULL CHECK (done_calls >= 0),
            next_attempt_at TEXT NULL,
            last_error TEXT NULL,
            run_token TEXT NULL,
            heartbeat_at TEXT NULL,
            pause_reason TEXT NULL CHECK (pause_reason IN
                ('daily_cap', 'quota', 'auth', 'unreachable', 'failing', 'busy',
                 'model_unavailable')),
            cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK (cancel_requested IN (0, 1)),
            backoff_step INTEGER NOT NULL DEFAULT 0 CHECK (backoff_step >= 0),
            failure_streak INTEGER NOT NULL DEFAULT 0 CHECK (failure_streak >= 0),
            panics INTEGER NOT NULL DEFAULT 0 CHECK (panics >= 0)
        );
        INSERT INTO table_fill_job_v16(id, table_id, created_at, state, planned_calls,
            done_calls, next_attempt_at, last_error, run_token, heartbeat_at, pause_reason,
            cancel_requested, backoff_step, failure_streak, panics)
          SELECT id, table_id, created_at, state, planned_calls, done_calls, next_attempt_at,
                 last_error, run_token, heartbeat_at, pause_reason, cancel_requested,
                 backoff_step, failure_streak, panics
            FROM table_fill_job ORDER BY rowid;
        DROP TABLE table_fill_job;
        ALTER TABLE table_fill_job_v16 RENAME TO table_fill_job;
        CREATE INDEX table_fill_job_table ON table_fill_job(table_id, created_at);
        CREATE UNIQUE INDEX table_fill_job_active ON table_fill_job(table_id)
            WHERE state IN ('queued', 'running', 'paused');",
    ),
    (
        17,
        // The Slack connector, part B. `slack_index_channel`: a Slack channel indexed into a
        // Shodh workspace and its sync checkpoint (the backfill's fixed `latest` bound and
        // the cursor of its next page, the newest message seen, a rate-limit pause; an
        // incremental poll's fixed `latest` bound, the cursor of its next page and the
        // newest message it read, while it takes more than one step; where a slim pass
        // that takes more than one step continues).
        // `slack_index_thread`: each indexed thread (one document), or a thread read with
        // nothing to index (`indexed_at` NULL, kept with its replies so the slim pass does
        // not fetch it again), and whether it must be fetched again. `slack_index_message`: which thread a message belongs to, so a
        // deletion finds its thread. `slack_memory`: memories saved from Slack (a person's
        // channel-scoped note, or the owner's, recorded with the id it has in the user's
        // memories). `slack_thread_turn`: the questions and Shodh's answers of a Slack
        // thread, for follow-ups in that thread only.
        "CREATE TABLE slack_index_channel (
            team_id TEXT NOT NULL,
            channel_id TEXT NOT NULL,
            name TEXT NOT NULL,
            workspace_id TEXT NOT NULL,
            shared INTEGER NOT NULL DEFAULT 0 CHECK (shared IN (0, 1)),
            private INTEGER NOT NULL DEFAULT 0 CHECK (private IN (0, 1)),
            window_days INTEGER NOT NULL CHECK (window_days > 0),
            state TEXT NOT NULL CHECK (state IN
                ('active', 'archived', 'removed', 'now_shared', 'error', 'forgetting')),
            backfill_latest TEXT NULL,
            backfill_cursor TEXT NULL,
            backfill_done INTEGER NOT NULL DEFAULT 0 CHECK (backfill_done IN (0, 1)),
            oldest_seen TEXT NULL,
            newest_ts TEXT NULL,
            paused_until TEXT NULL,
            error TEXT NULL,
            permalink_base TEXT NULL,
            last_sync_at TEXT NULL,
            last_poll_at TEXT NULL,
            last_slim_at TEXT NULL,
            poll_latest TEXT NULL,
            poll_cursor TEXT NULL,
            poll_newest TEXT NULL,
            slim_latest TEXT NULL,
            started_at TEXT NOT NULL,
            PRIMARY KEY (team_id, channel_id)
        );
        CREATE TABLE slack_index_thread (
            team_id TEXT NOT NULL,
            channel_id TEXT NOT NULL,
            thread_ts TEXT NOT NULL,
            latest_reply TEXT NULL,
            reply_count INTEGER NOT NULL DEFAULT 0 CHECK (reply_count >= 0),
            dirty INTEGER NOT NULL DEFAULT 0 CHECK (dirty IN (0, 1)),
            dirty_at TEXT NULL,
            indexed_at TEXT NULL,
            PRIMARY KEY (team_id, channel_id, thread_ts)
        );
        CREATE INDEX slack_index_thread_dirty ON slack_index_thread(team_id, dirty, dirty_at);
        CREATE TABLE slack_index_message (
            team_id TEXT NOT NULL,
            channel_id TEXT NOT NULL,
            ts TEXT NOT NULL,
            thread_ts TEXT NOT NULL,
            PRIMARY KEY (team_id, channel_id, ts)
        );
        CREATE INDEX slack_index_message_thread
            ON slack_index_message(team_id, channel_id, thread_ts);
        CREATE TABLE slack_memory (
            id TEXT PRIMARY KEY,
            team_id TEXT NOT NULL,
            channel_id TEXT NOT NULL,
            channel_name TEXT NOT NULL,
            author_id TEXT NOT NULL,
            author_name TEXT NOT NULL,
            text TEXT NOT NULL,
            kind TEXT NOT NULL CHECK (kind IN ('text', 'thread')),
            message_ts TEXT NOT NULL,
            permalink TEXT NULL,
            saved_at TEXT NOT NULL,
            owner INTEGER NOT NULL CHECK (owner IN (0, 1)),
            memory_id TEXT NULL
        );
        CREATE INDEX slack_memory_channel ON slack_memory(team_id, channel_id, saved_at);
        CREATE TABLE slack_thread_turn (
            team_id TEXT NOT NULL,
            channel_id TEXT NOT NULL,
            thread_key TEXT NOT NULL,
            at TEXT NOT NULL,
            question TEXT NOT NULL,
            answer TEXT NOT NULL
        );
        CREATE INDEX slack_thread_turn_thread
            ON slack_thread_turn(team_id, channel_id, thread_key, at);",
    ),
    (
        18,
        // Inbox items of connectors (`connector`: Slack's connection lost or back, a
        // channel's first backfill done or stopped, a memory saved in a channel). SQLite
        // cannot change a CHECK in place, so the table is rebuilt with its rows.
        "CREATE TABLE inbox_items_rebuilt (
            id TEXT PRIMARY KEY,
            kind TEXT NOT NULL CHECK (kind IN ('approval', 'memory', 'reminder', 'indexing',
                'tables', 'citation_graph', 'export', 'install', 'connector')),
            status TEXT NOT NULL CHECK (status IN ('working', 'needs_you', 'done', 'failed')),
            title TEXT NOT NULL,
            detail TEXT NULL,
            link_json TEXT NULL,
            data_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        INSERT INTO inbox_items_rebuilt(id, kind, status, title, detail, link_json, data_json,
                                        created_at, updated_at)
            SELECT id, kind, status, title, detail, link_json, data_json, created_at, updated_at
            FROM inbox_items;
        DROP TABLE inbox_items;
        ALTER TABLE inbox_items_rebuilt RENAME TO inbox_items;
        CREATE INDEX inbox_items_status ON inbox_items(status, updated_at);",
    ),
    (
        19,
        // The scheduler engine (`crate::engine`): its jobs (a repeating task's series, and
        // later folder watches, paper alerts, playbooks, the daily review and system jobs)
        // and their runs. A job has at most one active run (queued, running or waiting),
        // which the partial unique index enforces. Deleting a job deletes its runs in the
        // same transaction (foreign keys are not enforced in this database). The tables
        // are created only if absent, so the step can be applied again safely. The Inbox
        // is rebuilt with the kinds the engine and its later uses post: `model` (the
        // chosen model keeps failing, which version 18 left out and so refused),
        // `automation`, `whats_new` and `review`.
        "CREATE TABLE IF NOT EXISTS engine_job (
            id TEXT PRIMARY KEY,
            kind TEXT NOT NULL CHECK (kind IN ('task_repeat', 'folder_watch', 'paper_alert',
                'playbook', 'daily_review', 'system')),
            subject TEXT NOT NULL,
            title TEXT NOT NULL,
            schedule_json TEXT NULL,
            trigger_json TEXT NULL,
            input_json TEXT NOT NULL DEFAULT '{}',
            enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
            overlap TEXT NOT NULL DEFAULT 'skip' CHECK (overlap IN ('skip', 'queue_one')),
            catch_up TEXT NOT NULL DEFAULT 'once' CHECK (catch_up IN ('once', 'skip')),
            max_attempts INTEGER NOT NULL DEFAULT 3 CHECK (max_attempts BETWEEN 1 AND 5),
            next_due_at TEXT NULL,
            hold_reason TEXT NULL CHECK (hold_reason IN
                ('user', 'failing', 'model_unavailable', 'offline')),
            failure_streak INTEGER NOT NULL DEFAULT 0 CHECK (failure_streak >= 0),
            created_by TEXT NOT NULL CHECK (created_by IN ('user', 'agent', 'system')),
            provenance_json TEXT NOT NULL DEFAULT '{}',
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS engine_job_subject ON engine_job(kind, subject);
        CREATE TABLE IF NOT EXISTS engine_run (
            id TEXT PRIMARY KEY,
            job_id TEXT NOT NULL,
            trigger_kind TEXT NOT NULL CHECK (trigger_kind IN
                ('schedule', 'catch_up', 'manual', 'event', 'retry')),
            scheduled_for TEXT NULL,
            missed INTEGER NOT NULL DEFAULT 0 CHECK (missed >= 0),
            state TEXT NOT NULL CHECK (state IN ('queued', 'running', 'waiting', 'succeeded',
                'failed', 'skipped', 'cancelled')),
            wait_reason TEXT NULL CHECK (wait_reason IN ('approval', 'decision', 'yield',
                'quota', 'table_job', 'model_unavailable', 'offline', 'backoff')),
            attempt INTEGER NOT NULL DEFAULT 0 CHECK (attempt >= 0),
            next_attempt_at TEXT NULL,
            run_token TEXT NULL,
            heartbeat_at TEXT NULL,
            planned_calls INTEGER NOT NULL DEFAULT 0 CHECK (planned_calls >= 0),
            used_calls INTEGER NOT NULL DEFAULT 0 CHECK (used_calls >= 0),
            conversation_id TEXT NULL,
            summary TEXT NULL,
            error_code TEXT NULL,
            error_detail TEXT NULL,
            started_at TEXT NULL,
            ended_at TEXT NULL,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS engine_run_job ON engine_run(job_id, created_at);
        CREATE UNIQUE INDEX IF NOT EXISTS engine_run_active ON engine_run(job_id)
            WHERE state IN ('queued', 'running', 'waiting');
        CREATE TABLE inbox_items_rebuilt (
            id TEXT PRIMARY KEY,
            kind TEXT NOT NULL CHECK (kind IN ('approval', 'memory', 'reminder', 'indexing',
                'tables', 'citation_graph', 'export', 'install', 'connector', 'model',
                'automation', 'whats_new', 'review')),
            status TEXT NOT NULL CHECK (status IN ('working', 'needs_you', 'done', 'failed')),
            title TEXT NOT NULL,
            detail TEXT NULL,
            link_json TEXT NULL,
            data_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        INSERT INTO inbox_items_rebuilt(id, kind, status, title, detail, link_json, data_json,
                                        created_at, updated_at)
            SELECT id, kind, status, title, detail, link_json, data_json, created_at, updated_at
            FROM inbox_items;
        DROP TABLE inbox_items;
        ALTER TABLE inbox_items_rebuilt RENAME TO inbox_items;
        CREATE INDEX inbox_items_status ON inbox_items(status, updated_at);",
    ),
    (
        20,
        // What's new (`crate::whats_new`): files new in a watched folder and papers a
        // paper alert found, one row each, never two for one file or paper (the unique
        // `(kind, source_ref)`). `job_id` is the engine job that found the row (a folder
        // watch or a paper alert); deleting the job deletes its rows first, then the
        // job (two writes: a crash between them leaves rows of no job, which the
        // retention prunes). `posted_run_id` is the run whose Inbox item told of the row.
        // Rows are kept 90 days, dismissed ones too, so a dismissed paper is not found
        // again. Created only if absent, so the step can be applied again safely.
        "CREATE TABLE IF NOT EXISTS feed_item (
            id TEXT PRIMARY KEY,
            kind TEXT NOT NULL CHECK (kind IN ('file', 'paper')),
            source_ref TEXT NOT NULL,
            job_id TEXT NOT NULL,
            title TEXT NOT NULL,
            detail TEXT NULL,
            found_at TEXT NOT NULL,
            posted_run_id TEXT NULL,
            seen_at TEXT NULL,
            dismissed_at TEXT NULL,
            link_json TEXT NOT NULL DEFAULT '{}',
            data_json TEXT NOT NULL DEFAULT '{}'
        );
        CREATE UNIQUE INDEX IF NOT EXISTS feed_item_ref ON feed_item(kind, source_ref);
        CREATE INDEX IF NOT EXISTS feed_item_job ON feed_item(job_id, posted_run_id);
        CREATE INDEX IF NOT EXISTS feed_item_found ON feed_item(found_at);",
    ),
    (
        21,
        // One ledger of model calls (`crate::engine::ledger`): the calls each spender made
        // per UTC day (the provider's daily window) and per quota pool (the provider limit
        // the calls count against, such as OpenRouter's free models; '' when not known).
        // It replaces the evidence tables' `table_calls`, whose counts are copied in as
        // the tables' (the table cap reads them from here); chat is counted too, never
        // capped. The step can be applied again safely: the copy keeps the larger count when
        // it meets a row, and an absent `table_calls` (dropped by an earlier application) is
        // made empty first, so there is always one to copy from and drop.
        "CREATE TABLE IF NOT EXISTS table_calls (
            utc_day TEXT PRIMARY KEY,
            calls INTEGER NOT NULL CHECK (calls >= 0)
        );
        CREATE TABLE IF NOT EXISTS model_calls (
            utc_day TEXT NOT NULL,
            spender TEXT NOT NULL CHECK (spender IN ('chat', 'tables', 'automations',
                'review', 'slack', 'telegram', 'learning')),
            pool TEXT NOT NULL DEFAULT '',
            calls INTEGER NOT NULL CHECK (calls >= 0),
            PRIMARY KEY (utc_day, spender, pool)
        );
        INSERT INTO model_calls(utc_day, spender, pool, calls)
            SELECT utc_day, 'tables', '', calls FROM table_calls WHERE 1
            ON CONFLICT(utc_day, spender, pool) DO UPDATE
                SET calls = MAX(calls, excluded.calls);
        DROP TABLE table_calls;",
    ),
    (
        22,
        // Automations (`crate::engine`'s playbook runs): each run's steps in order, with
        // what each was given, what it gave and the model calls it made; and the changes
        // a run's agent asked to make, kept for the user's OK (one approval per run, one
        // entry per change in `writes_json`). Deleting a job deletes its runs' steps and
        // approvals in the same transaction (foreign keys are not enforced in this
        // database). Created only if absent, so the step can be applied again safely.
        "CREATE TABLE IF NOT EXISTS engine_step (
            run_id TEXT NOT NULL,
            idx INTEGER NOT NULL CHECK (idx >= 0),
            kind TEXT NOT NULL CHECK (kind IN ('input', 'agent', 'notify')),
            state TEXT NOT NULL CHECK (state IN ('running', 'done', 'failed', 'skipped')),
            input_json TEXT NOT NULL DEFAULT '{}',
            output_json TEXT NOT NULL DEFAULT '{}',
            calls INTEGER NOT NULL DEFAULT 0 CHECK (calls >= 0),
            started_at TEXT NULL,
            ended_at TEXT NULL,
            PRIMARY KEY (run_id, idx)
        );
        CREATE TABLE IF NOT EXISTS engine_approval (
            id TEXT PRIMARY KEY,
            job_id TEXT NOT NULL,
            run_id TEXT NOT NULL,
            title TEXT NOT NULL,
            writes_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            expires_at TEXT NOT NULL,
            decision TEXT NULL CHECK (decision IN ('approved', 'denied', 'expired', 'partly')),
            decided_at TEXT NULL,
            result_json TEXT NOT NULL DEFAULT '{}'
        );
        CREATE INDEX IF NOT EXISTS engine_approval_run ON engine_approval(run_id);
        CREATE INDEX IF NOT EXISTS engine_approval_open ON engine_approval(decision)
            WHERE decision IS NULL;",
    ),
    (
        23,
        // What an automation's step gave for inputs it has seen (`crate::engine::cache`):
        // a run whose step has the same inputs again takes this instead of calling the
        // model. One row per job and input key; rows go with their job, and after 90
        // days. Created only if absent, so the step can be applied again safely.
        "CREATE TABLE IF NOT EXISTS engine_cache (
            job_id TEXT NOT NULL,
            input_key TEXT NOT NULL,
            output_json TEXT NOT NULL,
            created_at TEXT NOT NULL,
            PRIMARY KEY (job_id, input_key)
        );",
    ),
    (
        24,
        // Tasks and projects (`app/src-tauri/src/task_db.rs`), moved from
        // `calendar_data.json`: a task keeps its id and is numbered under its workspace's
        // issue key (`THE-12`). Statuses keep the words the phone reads (`pending` is Todo,
        // `completed` is Done). Labels are shared and coloured; a task's labels keep their
        // order. Every change of a task is recorded with who made it (`task_change`).
        // Created only if absent, so the step can be applied again safely.
        "CREATE TABLE IF NOT EXISTS task_issue_key (
            workspace_id TEXT PRIMARY KEY,
            issue_key TEXT NOT NULL UNIQUE
        );
        CREATE TABLE IF NOT EXISTS issue_counter (
            issue_key TEXT PRIMARY KEY,
            next INTEGER NOT NULL CHECK (next >= 1)
        );
        CREATE TABLE IF NOT EXISTS task_project (
            id TEXT PRIMARY KEY,
            workspace_id TEXT NOT NULL,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'backlog' CHECK (status IN
                ('backlog', 'planned', 'in_progress', 'paused', 'completed', 'canceled')),
            lead_kind TEXT NULL CHECK (lead_kind IN ('me', 'person', 'shodh')),
            lead_ref TEXT NULL,
            target_date TEXT NULL,
            position INTEGER NOT NULL DEFAULT 0,
            archived_at TEXT NULL,
            provenance_json TEXT NOT NULL DEFAULT '{}',
            created_by TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            UNIQUE (workspace_id, name)
        );
        CREATE TABLE IF NOT EXISTS task (
            id TEXT PRIMARY KEY,
            issue_key TEXT NOT NULL,
            number INTEGER NOT NULL CHECK (number >= 1),
            position INTEGER NOT NULL,
            title TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            -- Checked by the app's model, not here: a value written by an older version
            -- keeps its place and its meaning.
            status TEXT NOT NULL,
            priority TEXT NOT NULL,
            due TEXT NULL,
            reminder TEXT NULL,
            reminder_fired_at TEXT NULL,
            snoozed_until TEXT NULL,
            owner_kind TEXT NOT NULL DEFAULT 'me' CHECK (owner_kind IN ('me', 'person', 'shodh')),
            owner_ref TEXT NULL,
            workspace_id TEXT NULL,
            project_id TEXT NULL,
            project_name TEXT NULL,
            parent_id TEXT NULL,
            subtasks_json TEXT NOT NULL DEFAULT '[]',
            source TEXT NOT NULL,
            source_ref TEXT NULL,
            provenance_json TEXT NOT NULL DEFAULT '{}',
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            completed_at TEXT NULL,
            UNIQUE (issue_key, number)
        );
        CREATE INDEX IF NOT EXISTS task_workspace ON task (workspace_id, project_id);
        CREATE INDEX IF NOT EXISTS task_parent ON task (parent_id);
        CREATE TABLE IF NOT EXISTS task_label_def (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL UNIQUE,
            color TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS task_label (
            task_id TEXT NOT NULL,
            label_id TEXT NOT NULL,
            position INTEGER NOT NULL,
            PRIMARY KEY (task_id, label_id)
        );
        CREATE TABLE IF NOT EXISTS task_link (
            task_id TEXT NOT NULL,
            kind TEXT NOT NULL CHECK (kind IN ('blocks', 'relates', 'duplicate_of', 'person',
                'document', 'decision', 'workspace', 'conversation')),
            target TEXT NOT NULL,
            created_at TEXT NOT NULL,
            created_by TEXT NOT NULL,
            PRIMARY KEY (task_id, kind, target)
        );
        CREATE TABLE IF NOT EXISTS task_change (
            id INTEGER PRIMARY KEY,
            task_id TEXT NOT NULL,
            at TEXT NOT NULL,
            actor TEXT NOT NULL CHECK (actor IN
                ('user', 'agent', 'phone', 'automation', 'import', 'system')),
            actor_ref TEXT NULL,
            field TEXT NOT NULL,
            before_json TEXT NULL,
            after_json TEXT NULL,
            reason TEXT NULL
        );
        CREATE INDEX IF NOT EXISTS task_change_task ON task_change (task_id, id);",
    ),
    (
        25,
        // Shodh's suggestions under an answer (`propose_items`, the app's `proposals.rs`):
        // what the user did with each one, saved (as a task or a memory, `saved_ref`) or
        // dismissed. A suggestion with no row is still open. One row per suggestion: its
        // run, its step and its place in the step. Rows go with their conversation.
        // Created only if absent, so the step can be applied again safely.
        "CREATE TABLE IF NOT EXISTS chat_proposal (
            run_id TEXT NOT NULL,
            step_id TEXT NOT NULL,
            idx INTEGER NOT NULL CHECK (idx BETWEEN 0 AND 4),
            conversation_id TEXT NOT NULL,
            message_id TEXT NOT NULL,
            kind TEXT NOT NULL CHECK (kind IN ('task', 'decision', 'fact')),
            state TEXT NOT NULL CHECK (state IN ('saved', 'dismissed')),
            saved_ref TEXT NULL,
            decided_at TEXT NOT NULL,
            PRIMARY KEY (run_id, step_id, idx)
        );
        CREATE INDEX IF NOT EXISTS chat_proposal_conversation ON chat_proposal (conversation_id);",
    ),
    (
        26,
        // The daily review (the app's `review` module): what each run found and what the
        // user set aside.
        //
        // `review_run` is written with a run's findings, in one transaction, so a run taken
        // up again after a crash finds its own row and adds nothing. A finding is about a
        // subject (`subject_kind`, today always `task`; the Rust enum is the guard).
        // `value_key` hashes the facts that fired its rule: when they change the finding is
        // stale, and a dismissal, keyed on the same facts, lapses. `before_json` holds the
        // values an applied fix replaced, for Undo. Rows go with their engine run.
        // Created only if absent, so the step can be applied again safely.
        "CREATE TABLE IF NOT EXISTS review_run (
            run_id TEXT PRIMARY KEY,
            cause TEXT NOT NULL CHECK (cause IN ('schedule', 'first', 'first_task', 'user')),
            empty INTEGER NOT NULL CHECK (empty IN (0, 1)),
            more INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS review_run_created ON review_run (created_at);
        CREATE TABLE IF NOT EXISTS review_finding (
            id TEXT PRIMARY KEY,
            run_id TEXT NOT NULL,
            rule TEXT NOT NULL,
            subject_kind TEXT NOT NULL,
            subject_id TEXT NOT NULL,
            other_id TEXT NULL,
            value_key TEXT NOT NULL,
            fix_json TEXT NULL,
            before_json TEXT NULL,
            reason TEXT NOT NULL,
            rank INTEGER NOT NULL,
            state TEXT NOT NULL CHECK (state IN
                ('open', 'applied', 'dismissed', 'stale', 'superseded')),
            decided_at TEXT NULL,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS review_finding_run ON review_finding (run_id, state);
        CREATE TABLE IF NOT EXISTS review_dismissal (
            rule TEXT NOT NULL,
            subject_kind TEXT NOT NULL,
            subject_id TEXT NOT NULL,
            value_key TEXT NOT NULL,
            dismissed_at TEXT NOT NULL,
            until TEXT NOT NULL,
            PRIMARY KEY (rule, subject_kind, subject_id, value_key)
        );",
    ),
    (
        27,
        // The daily review's model help: at most one row a day on this computer
        // (`local_day`, YYYY-MM-DD) and at most one call in it. The row is written before
        // the call, so whatever happens to the call the day has no second one; a row
        // without a call (`skipped`) may be replaced the same day. `reason` is why it was
        // skipped or failed, `detail` the provider's words, `reply` the start of an answer
        // that could not be read. The JSON columns name findings by rule, task and facts,
        // so another review of the day has the same help.
        // Created only if absent, so the step can be applied again safely.
        "CREATE TABLE IF NOT EXISTS review_pass (
            run_id TEXT PRIMARY KEY,
            local_day TEXT NOT NULL UNIQUE,
            state TEXT NOT NULL CHECK (state IN ('done', 'failed', 'skipped')),
            calls INTEGER NOT NULL CHECK (calls IN (0, 1)),
            reason TEXT NULL,
            detail TEXT NULL,
            reply TEXT NULL,
            reasoning TEXT NULL,
            ranking_json TEXT NULL,
            words_json TEXT NULL,
            added_json TEXT NULL,
            created_at TEXT NOT NULL
        );",
    ),
    (
        28,
        // Notices: what Shodh says by itself. `notice` has one row for each thing said
        // (a kind and its subject), however often it is found again. `facts_json` and
        // `evidence_json` are typed values the UI makes words from. `interrupted_at` and
        // `interrupted_day` (the local date then) are set when it was also a desktop
        // notification: the day's budget is counted from them. A `quiet` row was there
        // before Shodh began to look, and is never shown. `notice_no` keeps the user's No
        // by kind and subject, apart from the notices, which are pruned. `notice_look`
        // says when each source was last looked at. `notice_written_to` has the addresses the
        // user has sent mail to, as looked up in the mailbox (named by a hash) for a letter
        // that waits: addresses only. The kinds are checked by the app, so a new one needs
        // no rebuilt table.
        // Created only if absent, so the step can be applied again safely.
        "CREATE TABLE IF NOT EXISTS notice (
            id TEXT PRIMARY KEY,
            kind TEXT NOT NULL,
            subject_key TEXT NOT NULL,
            state TEXT NOT NULL CHECK (state IN
                ('open', 'accepted', 'dismissed', 'quiet')),
            facts_json TEXT NULL,
            evidence_json TEXT NOT NULL,
            expires_at TEXT NOT NULL,
            interrupted_at TEXT NULL,
            interrupted_day TEXT NULL,
            created_at TEXT NOT NULL,
            decided_at TEXT NULL,
            UNIQUE (kind, subject_key),
            CHECK (state = 'quiet' OR facts_json IS NOT NULL),
            CHECK ((interrupted_at IS NULL) = (interrupted_day IS NULL))
        );
        CREATE INDEX IF NOT EXISTS notice_state ON notice (state, expires_at);
        CREATE TABLE IF NOT EXISTS notice_no (
            kind TEXT NOT NULL,
            subject_key TEXT NOT NULL,
            said_at TEXT NOT NULL,
            PRIMARY KEY (kind, subject_key)
        );
        CREATE TABLE IF NOT EXISTS notice_look (
            source TEXT PRIMARY KEY,
            looked_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS notice_written_to (
            mailbox TEXT NOT NULL,
            address TEXT NOT NULL,
            PRIMARY KEY (mailbox, address)
        );",
    ),
];

fn latest_schema_version() -> i64 {
    MIGRATIONS.last().map(|(v, _)| *v).unwrap_or(0)
}

/// `ts` format: RFC 3339, UTC, milliseconds, `Z`. Fixed width, so string
/// order is time order.
fn format_ts(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The chained hash of one row.
#[allow(clippy::too_many_arguments)]
fn row_hash(
    prev_hash: &str,
    id: i64,
    ts: &str,
    principal: &str,
    conversation_id: Option<&str>,
    profile_id: Option<&str>,
    run_id: Option<&str>,
    event_type: &str,
    payload_json: &str,
) -> String {
    let row = json!({
        "id": id,
        "ts": ts,
        "principal": principal,
        "conversation_id": conversation_id,
        "profile_id": profile_id,
        "run_id": run_id,
        "event_type": event_type,
        "payload_json": payload_json,
    });
    let mut hasher = Sha256::new();
    hasher.update(prev_hash.as_bytes());
    hasher.update(canonical_json(&row).as_bytes());
    hex::encode(hasher.finalize())
}

fn is_not_a_database(error: &rusqlite::Error) -> bool {
    matches!(error, rusqlite::Error::SqliteFailure(e, _) if e.code == ErrorCode::NotADatabase)
}

fn has_plaintext_header(path: &Path) -> AuditResult<bool> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let mut header = [0u8; 16];
    let mut read = 0;
    while read < header.len() {
        let n = file.read(&mut header[read..])?;
        if n == 0 {
            return Ok(false);
        }
        read += n;
    }
    Ok(&header == SQLITE_HEADER)
}

/// Open one connection, apply the key and connection settings. Returns the
/// connection and whether SQLCipher encryption is active.
fn open_connection(path: &Path, key: Option<&AuditKey>) -> AuditResult<(Connection, bool)> {
    if key.is_some() && has_plaintext_header(path)? {
        return Err(AuditError::PlaintextDatabase);
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let mut encrypted = false;
    if let Some(key) = key {
        // Raw-key syntax: hex digits only, so the statement cannot be injected.
        conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", key.to_hex()))?;
        let version: Option<String> = conn
            .query_row("PRAGMA cipher_version", [], |r| r.get(0))
            .optional()?;
        if version.as_deref().is_none_or(|v| v.trim().is_empty()) {
            return Err(AuditError::EncryptionUnavailable);
        }
        encrypted = true;
    }
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    })
    .map_err(|e| {
        if is_not_a_database(&e) {
            AuditError::Undecryptable
        } else {
            AuditError::Sqlite(e)
        }
    })?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        tracing::warn!(target: "shodh::audit", journal_mode = %mode, "audit database is not in WAL mode");
    }
    conn.execute_batch("PRAGMA synchronous = FULL;")?;
    Ok((conn, encrypted))
}

/// Apply pending migrations in one transaction during the database's write turn.
/// `IMMEDIATE` takes the write lock before the version is read, so two components opening
/// the database at once (in this process or another) cannot both apply the same migration.
fn migrate(conn: &Connection, gate: &WriteGate) -> AuditResult<()> {
    write_in_turn(conn, gate, apply_migrations)
}

fn apply_migrations(tx: &rusqlite::Transaction<'_>) -> AuditResult<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_version (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL
        );",
    )?;
    let current: i64 = tx.query_row(
        "SELECT IFNULL(MAX(version), 0) FROM schema_version",
        [],
        |r| r.get(0),
    )?;
    let supported = latest_schema_version();
    if current > supported {
        return Err(AuditError::SchemaTooNew {
            found: current,
            supported,
        });
    }
    for (version, sql) in MIGRATIONS.iter().filter(|(v, _)| *v > current) {
        tx.execute_batch(sql)?;
        tx.execute(
            "INSERT INTO schema_version(version, applied_at) VALUES (?1, ?2)",
            params![version, format_ts(Utc::now())],
        )?;
    }
    Ok(())
}

/// Open `shodh.db` for a component other than the audit log (statement dynamics, the
/// inboxes, research and evidence tables, visuals, workspaces, the model catalog cache):
/// the same key and connection settings, with every migration applied. Its writes take
/// the database's in-process write turn ([`SharedConnection::write`]), shared with the
/// audit writer and every other shared connection to the same file; the busy timeout
/// only has to cover other processes.
pub fn open_shared_connection(
    path: &Path,
    key: Option<&AuditKey>,
) -> AuditResult<SharedConnection> {
    let (conn, _) = open_connection(path, key)?;
    let gate = WriteGate::for_database(path);
    migrate(&conn, &gate)?;
    Ok(SharedConnection::new(conn, gate)?)
}

fn read_retention(conn: &Connection) -> AuditResult<u32> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM audit_settings WHERE key = ?1",
            [RETENTION_KEY],
            |r| r.get(0),
        )
        .optional()?;
    Ok(value
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|d| (MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(d))
        .unwrap_or(DEFAULT_RETENTION_DAYS))
}

fn check_retention(days: u32) -> AuditResult<()> {
    if (MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&days) {
        Ok(())
    } else {
        Err(AuditError::InvalidRetention {
            min: MIN_RETENTION_DAYS,
            max: MAX_RETENTION_DAYS,
            got: days,
        })
    }
}

type Reply<T> = mpsc::Sender<AuditResult<T>>;

enum WriterMsg {
    Append(AuditRecord, Option<Reply<i64>>),
    Retention {
        days: u32,
        now: DateTime<Utc>,
        reply: Reply<u64>,
    },
    SetRetention {
        days: u32,
        reply: Reply<()>,
    },
}

/// Queued events the writer failed to record, shared by the log and its writer thread.
#[derive(Default)]
struct UnrecordedTally(Mutex<Option<UnrecordedEvents>>);

impl UnrecordedTally {
    fn note(&self, error: &AuditError) {
        let mut unrecorded = lock(&self.0);
        let count = unrecorded.as_ref().map_or(0, |u| u.count) + 1;
        *unrecorded = Some(UnrecordedEvents {
            count,
            last_error: error.to_string(),
        });
    }

    fn get(&self) -> Option<UnrecordedEvents> {
        lock(&self.0).clone()
    }
}

/// The single writer: owns the write connection and the chain head. Each write takes the
/// database's in-process write turn.
struct Writer {
    conn: Connection,
    gate: Arc<WriteGate>,
    head_id: i64,
    head_hash: String,
}

impl Writer {
    fn new(conn: Connection, gate: Arc<WriteGate>) -> AuditResult<Self> {
        guard_reads(&conn)?;
        let head: Option<(i64, String)> = conn
            .query_row(
                "SELECT id, hash FROM audit_events ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (head_id, head_hash) = head.unwrap_or((0, GENESIS_HASH.to_string()));
        Ok(Self {
            conn,
            gate,
            head_id,
            head_hash,
        })
    }

    /// Insert `record` after (`head_id`, `head_hash`) inside `tx`. Returns the
    /// new head.
    fn insert(
        tx: &rusqlite::Transaction<'_>,
        head_id: i64,
        head_hash: &str,
        record: &AuditRecord,
        ts: DateTime<Utc>,
    ) -> AuditResult<(i64, String)> {
        let id = head_id + 1;
        let ts = format_ts(ts);
        let payload_json = canonical_json(&record.payload);
        let event_type = record.event_type.as_str();
        let hash = row_hash(
            head_hash,
            id,
            &ts,
            &record.principal,
            record.conversation_id.as_deref(),
            record.profile_id.as_deref(),
            record.run_id.as_deref(),
            event_type,
            &payload_json,
        );
        tx.execute(
            "INSERT INTO audit_events (id, ts, principal, conversation_id, profile_id, run_id, \
             event_type, payload_json, prev_hash, hash) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                id,
                ts,
                record.principal,
                record.conversation_id,
                record.profile_id,
                record.run_id,
                event_type,
                payload_json,
                head_hash,
                hash
            ],
        )?;
        Ok((id, hash))
    }

    fn append(&mut self, record: &AuditRecord) -> AuditResult<i64> {
        let (id, hash) = write_in_turn(&self.conn, &self.gate, |tx| {
            Self::insert(tx, self.head_id, &self.head_hash, record, Utc::now())
        })?;
        self.head_id = id;
        self.head_hash = hash;
        Ok(id)
    }

    fn set_retention(&mut self, days: u32) -> AuditResult<()> {
        check_retention(days)?;
        let (id, hash) = write_in_turn(&self.conn, &self.gate, |tx| {
            let old = read_retention(tx)?;
            tx.execute(
                "INSERT INTO audit_settings(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![RETENTION_KEY, days.to_string()],
            )?;
            let record = AuditRecord::new(
                AuditEventType::SettingsChange,
                json!({"setting": "audit_retention_days", "old": old, "new": days}),
            )
            .principal(LOCAL_OWNER);
            Self::insert(tx, self.head_id, &self.head_hash, &record, Utc::now())
        })?;
        self.head_id = id;
        self.head_hash = hash;
        Ok(())
    }

    /// Delete the oldest events, up to the first one that is still inside the
    /// `days` window before `now`, and append a checkpoint, atomically.
    /// Returns rows deleted.
    ///
    /// Only the contiguous prefix of the chain (by id) whose `ts` is before the
    /// cutoff goes. Timestamps come from the wall clock at append time and are
    /// not monotonic in id: after the clock is set back, a newer event can
    /// carry an older `ts` than its predecessors. Deleting by `ts` alone would
    /// then remove events that are still inside the window; stopping at the
    /// first in-window row keeps them, and the checkpoint names the last row
    /// actually deleted. A row at the cutoff itself is inside the window.
    ///
    /// The other way round, an event written while the clock ran ahead
    /// carries a future `ts`: it and every event after it are kept until that
    /// `ts` falls out of the window, so retention deletes nothing past it
    /// until then. Kept too long, never deleted early.
    fn retention(&mut self, days: u32, now: DateTime<Utc>) -> AuditResult<u64> {
        check_retention(days)?;
        let cutoff = now - chrono::Duration::days(i64::from(days));
        let cutoff_ts = format_ts(cutoff);
        let trimmed = write_in_turn(&self.conn, &self.gate, |tx| {
            let last: Option<i64> = tx.query_row(
                "SELECT MAX(id) FROM audit_events WHERE id < COALESCE( \
                 (SELECT MIN(id) FROM audit_events WHERE ts >= ?1), \
                 (SELECT MAX(id) FROM audit_events) + 1)",
                [&cutoff_ts],
                |r| r.get(0),
            )?;
            let Some(last_id) = last else {
                return Ok::<_, AuditError>(None);
            };
            let last_hash: String = tx.query_row(
                "SELECT hash FROM audit_events WHERE id = ?1",
                [last_id],
                |r| r.get(0),
            )?;
            let deleted = tx.execute("DELETE FROM audit_events WHERE id <= ?1", [last_id])?;
            let record = AuditRecord::new(
                AuditEventType::RetentionCheckpoint,
                json!({
                    "retention_days": days,
                    "cutoff": cutoff_ts,
                    "deleted": deleted,
                    "last_deleted_id": last_id,
                    "last_deleted_hash": last_hash,
                }),
            )
            .principal(SYSTEM_PRINCIPAL);
            let head = Self::insert(tx, self.head_id, &self.head_hash, &record, now)?;
            Ok(Some((deleted, head)))
        })?;
        let Some((deleted, (id, hash))) = trimmed else {
            return Ok(0);
        };
        self.head_id = id;
        self.head_hash = hash;
        Ok(u64::try_from(deleted).unwrap_or(u64::MAX))
    }

    /// Append a queued event, one no caller waits for ([`AuditLog::submit`]). A failure
    /// has nobody to return to: it is logged and counted in [`AuditLog::unrecorded`], so
    /// the event is not lost silently.
    fn append_queued(&mut self, record: &AuditRecord, unrecorded: &UnrecordedTally) {
        if let Err(e) = self.append(record) {
            tracing::error!(target: "shodh::audit", event_type = %record.event_type, error = %e, "audit event was not recorded");
            unrecorded.note(&e);
        }
    }

    fn run(mut self, inbox: mpsc::Receiver<WriterMsg>, unrecorded: &UnrecordedTally) {
        for msg in inbox {
            match msg {
                WriterMsg::Append(record, Some(reply)) => {
                    let _ = reply.send(self.append(&record));
                }
                WriterMsg::Append(record, None) => self.append_queued(&record, unrecorded),
                WriterMsg::Retention { days, now, reply } => {
                    let _ = reply.send(self.retention(days, now));
                }
                WriterMsg::SetRetention { days, reply } => {
                    let _ = reply.send(self.set_retention(days));
                }
            }
        }
    }
}

/// Row ordering for reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    NewestFirst,
    OldestFirst,
}

/// SQL `WHERE` clause and parameters for a query.
fn filter_sql(q: &AuditQuery) -> (String, Vec<SqlValue>) {
    let mut clauses: Vec<String> = Vec::new();
    let mut params: Vec<SqlValue> = Vec::new();
    if !q.types.is_empty() {
        let marks = vec!["?"; q.types.len()].join(",");
        clauses.push(format!("event_type IN ({marks})"));
        params.extend(
            q.types
                .iter()
                .map(|t| SqlValue::Text(t.as_str().to_string())),
        );
    }
    if let Some(from) = q.from {
        clauses.push("ts >= ?".to_string());
        params.push(SqlValue::Text(format_ts(from)));
    }
    if let Some(to) = q.to {
        clauses.push("ts <= ?".to_string());
        params.push(SqlValue::Text(format_ts(to)));
    }
    if let Some(conversation) = q
        .conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        clauses.push("conversation_id = ?".to_string());
        params.push(SqlValue::Text(conversation.to_string()));
    }
    if let Some(tool) = q.tool.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        clauses.push("json_extract(payload_json, '$.tool') = ?".to_string());
        params.push(SqlValue::Text(tool.to_string()));
    }
    if let Some(text) = q.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        let escaped = text
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        clauses.push(
            "(payload_json LIKE ? ESCAPE '\\' OR event_type LIKE ? ESCAPE '\\' \
             OR principal LIKE ? ESCAPE '\\')"
                .to_string(),
        );
        for _ in 0..3 {
            params.push(SqlValue::Text(pattern.clone()));
        }
    }
    let sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    (sql, params)
}

const ROW_COLUMNS: &str = "id, ts, principal, conversation_id, profile_id, run_id, event_type, \
                           payload_json, prev_hash, hash";

/// A row exactly as stored.
struct RawRow {
    id: i64,
    ts: String,
    principal: String,
    conversation_id: Option<String>,
    profile_id: Option<String>,
    run_id: Option<String>,
    event_type: String,
    payload_json: String,
    prev_hash: String,
    hash: String,
}

impl RawRow {
    fn from_sql(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: r.get(0)?,
            ts: r.get(1)?,
            principal: r.get(2)?,
            conversation_id: r.get(3)?,
            profile_id: r.get(4)?,
            run_id: r.get(5)?,
            event_type: r.get(6)?,
            payload_json: r.get(7)?,
            prev_hash: r.get(8)?,
            hash: r.get(9)?,
        })
    }

    fn computed_hash(&self) -> String {
        row_hash(
            &self.prev_hash,
            self.id,
            &self.ts,
            &self.principal,
            self.conversation_id.as_deref(),
            self.profile_id.as_deref(),
            self.run_id.as_deref(),
            &self.event_type,
            &self.payload_json,
        )
    }

    fn into_row(self) -> AuditRow {
        let payload = serde_json::from_str(&self.payload_json)
            .unwrap_or_else(|_| Value::String(self.payload_json.clone()));
        AuditRow {
            id: self.id,
            ts: self.ts,
            principal: self.principal,
            conversation_id: self.conversation_id,
            profile_id: self.profile_id,
            run_id: self.run_id,
            event_type: self.event_type,
            payload,
            prev_hash: self.prev_hash,
            hash: self.hash,
        }
    }
}

/// The audit log: one writer thread, one read connection.
pub struct AuditLog {
    path: PathBuf,
    encrypted: bool,
    writer: Mutex<Option<mpsc::Sender<WriterMsg>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    unrecorded: Arc<UnrecordedTally>,
    reader: Mutex<Connection>,
}

impl std::fmt::Debug for AuditLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditLog")
            .field("path", &self.path)
            .field("encrypted", &self.encrypted)
            .finish()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl AuditLog {
    /// Open (or create) the log at `path`, run migrations and start the
    /// writer. With `key`, the database is opened with SQLCipher; a build
    /// without SQLCipher fails with [`AuditError::EncryptionUnavailable`]
    /// rather than silently writing plaintext.
    pub fn open(path: impl AsRef<Path>, key: Option<&AuditKey>) -> AuditResult<Self> {
        let path = path.as_ref().to_path_buf();
        let (write_conn, encrypted) = open_connection(&path, key)?;
        let gate = WriteGate::for_database(&path);
        migrate(&write_conn, &gate)?;
        let (reader, _) = open_connection(&path, key)?;
        reader.execute_batch("PRAGMA query_only = 1;")?;
        let writer = Writer::new(write_conn, gate)?;
        let (tx, rx) = mpsc::channel();
        let unrecorded = Arc::new(UnrecordedTally::default());
        let thread = std::thread::Builder::new()
            .name("shodh-audit-writer".to_string())
            .spawn({
                let unrecorded = Arc::clone(&unrecorded);
                move || writer.run(rx, &unrecorded)
            })?;
        Ok(Self {
            path,
            encrypted,
            writer: Mutex::new(Some(tx)),
            thread: Mutex::new(Some(thread)),
            unrecorded,
            reader: Mutex::new(reader),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// SQLCipher encryption was confirmed when the database was opened.
    pub fn is_encrypted(&self) -> bool {
        self.encrypted
    }

    fn send(&self, msg: WriterMsg) -> AuditResult<()> {
        lock(&self.writer)
            .as_ref()
            .ok_or(AuditError::WriterStopped)?
            .send(msg)
            .map_err(|_| AuditError::WriterStopped)
    }

    /// Send `make`'s message to the writer and wait for its answer. Refused while this
    /// thread holds a write turn or a read of a shared connection: the writer needs a turn
    /// on the same database to answer, so the wait might never end.
    fn request<T>(&self, make: impl FnOnce(Reply<T>) -> WriterMsg) -> AuditResult<T> {
        may_wait_for_audit_writer()?;
        let (reply, response) = mpsc::channel();
        self.send(make(reply))?;
        response.recv().map_err(|_| AuditError::WriterStopped)?
    }

    /// Append and wait until the event is committed. Returns its id. Blocks:
    /// call from a blocking context.
    pub fn append(&self, record: AuditRecord) -> AuditResult<i64> {
        self.request(|reply| WriterMsg::Append(record, Some(reply)))
    }

    /// Queue an event without waiting. Write failures are logged by the writer
    /// and counted in [`unrecorded`](Self::unrecorded). Safe on async and UI
    /// threads.
    pub fn submit(&self, record: AuditRecord) {
        let event_type = record.event_type;
        if let Err(e) = self.send(WriterMsg::Append(record, None)) {
            tracing::error!(target: "shodh::audit", %event_type, error = %e, "audit event was not queued");
        }
    }

    /// Queued events ([`submit`](Self::submit)) the writer could not record since
    /// the log was opened, with the latest error; `None` when every one was.
    pub fn unrecorded(&self) -> Option<UnrecordedEvents> {
        self.unrecorded.get()
    }

    /// Delete events older than `days` and record a checkpoint. Returns the
    /// number of events deleted (no checkpoint when nothing was deleted).
    pub fn apply_retention(&self, days: u32) -> AuditResult<u64> {
        self.apply_retention_at(days, Utc::now())
    }

    /// [`apply_retention`](Self::apply_retention) as of `now`.
    pub fn apply_retention_at(&self, days: u32, now: DateTime<Utc>) -> AuditResult<u64> {
        self.request(|reply| WriterMsg::Retention { days, now, reply })
    }

    pub fn retention_days(&self) -> AuditResult<u32> {
        read_retention(&lock(&self.reader))
    }

    /// Persist the retention period; the change itself is audited.
    pub fn set_retention_days(&self, days: u32) -> AuditResult<()> {
        check_retention(days)?;
        self.request(|reply| WriterMsg::SetRetention { days, reply })
    }

    fn for_each_row(
        &self,
        q: &AuditQuery,
        order: Order,
        paginate: bool,
        mut f: impl FnMut(RawRow) -> AuditResult<()>,
    ) -> AuditResult<()> {
        let (filter, mut params) = filter_sql(q);
        let direction = match order {
            Order::NewestFirst => "DESC",
            Order::OldestFirst => "ASC",
        };
        let mut sql =
            format!("SELECT {ROW_COLUMNS} FROM audit_events{filter} ORDER BY id {direction}");
        if paginate {
            let limit = q.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
            sql.push_str(" LIMIT ? OFFSET ?");
            params.push(SqlValue::Integer(i64::from(limit)));
            params.push(SqlValue::Integer(i64::from(q.offset)));
        } else if let Some(limit) = q.limit {
            sql.push_str(" LIMIT ?");
            params.push(SqlValue::Integer(i64::from(limit.max(1))));
        }
        let conn = lock(&self.reader);
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(params))?;
        while let Some(row) = rows.next()? {
            f(RawRow::from_sql(row)?)?;
        }
        Ok(())
    }

    /// Matching events, newest first, paginated by `limit`/`offset`.
    pub fn query(&self, q: &AuditQuery) -> AuditResult<Vec<AuditRow>> {
        let mut out = Vec::new();
        self.for_each_row(q, Order::NewestFirst, true, |row| {
            out.push(row.into_row());
            Ok(())
        })?;
        Ok(out)
    }

    /// The event with id `id`, if it is in the log.
    pub fn entry(&self, id: i64) -> AuditResult<Option<AuditRow>> {
        let conn = lock(&self.reader);
        let mut stmt = conn.prepare(&format!(
            "SELECT {ROW_COLUMNS} FROM audit_events WHERE id = ?"
        ))?;
        let mut rows = stmt.query([id])?;
        match rows.next()? {
            Some(row) => Ok(Some(RawRow::from_sql(row)?.into_row())),
            None => Ok(None),
        }
    }

    /// Number of events matching `q` (ignores `limit`/`offset`).
    pub fn count(&self, q: &AuditQuery) -> AuditResult<u64> {
        let (filter, params) = filter_sql(q);
        let conn = lock(&self.reader);
        let n: i64 = conn.query_row(
            &format!("SELECT count(*) FROM audit_events{filter}"),
            params_from_iter(params),
            |r| r.get(0),
        )?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// Recompute the whole chain.
    pub fn verify(&self) -> AuditResult<VerifyReport> {
        let conn = lock(&self.reader);
        let tx = conn.unchecked_transaction()?;
        // Retention anchors the first surviving row on the newest checkpoint.
        let anchor: Option<(i64, String)> = tx
            .query_row(
                "SELECT payload_json FROM audit_events WHERE event_type = ?1 \
                 ORDER BY id DESC LIMIT 1",
                [AuditEventType::RetentionCheckpoint.as_str()],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|payload| serde_json::from_str::<Value>(&payload).ok())
            .and_then(|p| {
                Some((
                    p.get("last_deleted_id")?.as_i64()?,
                    p.get("last_deleted_hash")?.as_str()?.to_string(),
                ))
            });

        let mut stmt = tx.prepare(&format!(
            "SELECT {ROW_COLUMNS} FROM audit_events ORDER BY id ASC"
        ))?;
        let mut rows = stmt.query([])?;
        let mut checked = 0u64;
        let mut previous: Option<(i64, String)> = None;
        let fail = |checked: u64, id: i64, reason: String| VerifyReport {
            ok: false,
            checked,
            first_bad_id: Some(id),
            reason: Some(reason),
        };
        while let Some(row) = rows.next()? {
            let row = RawRow::from_sql(row)?;
            checked += 1;
            match &previous {
                None => {
                    let from_start = row.id == 1 && row.prev_hash == GENESIS_HASH;
                    let from_checkpoint = anchor.as_ref().is_some_and(|(last_id, last_hash)| {
                        row.id == last_id + 1 && &row.prev_hash == last_hash
                    });
                    if !from_start && !from_checkpoint {
                        return Ok(fail(
                            checked,
                            row.id,
                            format!(
                                "Event #{} does not continue from the start of the log or from the last retention checkpoint",
                                row.id
                            ),
                        ));
                    }
                }
                Some((prev_id, prev_hash)) => {
                    if row.id != prev_id + 1 {
                        let missing = if row.id == prev_id + 2 {
                            format!("#{}", prev_id + 1)
                        } else {
                            format!("#{}–#{}", prev_id + 1, row.id - 1)
                        };
                        return Ok(fail(
                            checked,
                            row.id,
                            format!("Event {missing} is missing before event #{}", row.id),
                        ));
                    }
                    if &row.prev_hash != prev_hash {
                        return Ok(fail(
                            checked,
                            row.id,
                            format!("Event #{} does not link to event #{prev_id}", row.id),
                        ));
                    }
                }
            }
            if row.computed_hash() != row.hash {
                return Ok(fail(
                    checked,
                    row.id,
                    format!("Event #{} was changed after it was written", row.id),
                ));
            }
            previous = Some((row.id, row.hash));
        }
        Ok(VerifyReport {
            ok: true,
            checked,
            first_bad_id: None,
            reason: None,
        })
    }

    /// Write matching events (oldest first, all pages) as JSON Lines. The file
    /// is replaced atomically. Returns the number of events written.
    pub fn export_jsonl(&self, path: &Path, q: &AuditQuery) -> AuditResult<u64> {
        self.export_with(path, |out| {
            let mut count = 0u64;
            self.for_each_row(q, Order::OldestFirst, false, |row| {
                serde_json::to_writer(&mut *out, &row.into_row())?;
                out.write_all(b"\n")?;
                count += 1;
                Ok(())
            })?;
            Ok(count)
        })
    }

    /// Write matching events (oldest first, all pages) as CSV with the raw
    /// stored columns, so the export can be re-verified. Returns the count.
    pub fn export_csv(&self, path: &Path, q: &AuditQuery) -> AuditResult<u64> {
        self.export_with(path, |out| {
            let mut writer = csv::Writer::from_writer(out);
            writer.write_record([
                "id",
                "ts",
                "principal",
                "conversation_id",
                "profile_id",
                "run_id",
                "event_type",
                "payload_json",
                "prev_hash",
                "hash",
            ])?;
            let mut count = 0u64;
            self.for_each_row(q, Order::OldestFirst, false, |row| {
                writer.write_record([
                    row.id.to_string().as_str(),
                    &row.ts,
                    &row.principal,
                    row.conversation_id.as_deref().unwrap_or(""),
                    row.profile_id.as_deref().unwrap_or(""),
                    row.run_id.as_deref().unwrap_or(""),
                    &row.event_type,
                    &row.payload_json,
                    &row.prev_hash,
                    &row.hash,
                ])?;
                count += 1;
                Ok(())
            })?;
            writer.flush()?;
            Ok(count)
        })
    }

    fn export_with(
        &self,
        path: &Path,
        write: impl FnOnce(&mut BufWriter<File>) -> AuditResult<u64>,
    ) -> AuditResult<u64> {
        let mut partial = path.as_os_str().to_owned();
        partial.push(".partial");
        let partial = PathBuf::from(partial);
        let result = (|| {
            let mut out = BufWriter::new(File::create(&partial)?);
            let count = write(&mut out)?;
            let file = out
                .into_inner()
                .map_err(|e| AuditError::Io(e.into_error()))?;
            file.sync_all()?;
            Ok(count)
        })();
        match result {
            Ok(count) => {
                std::fs::rename(&partial, path)?;
                Ok(count)
            }
            Err(e) => {
                let _ = std::fs::remove_file(&partial);
                Err(e)
            }
        }
    }

    /// Counts for the Usage & Audit page. `month_start`/`month_end` bound the
    /// current calendar month (the caller picks the time zone).
    pub fn stats(
        &self,
        month_start: DateTime<Utc>,
        month_end: DateTime<Utc>,
    ) -> AuditResult<AuditStats> {
        let retention_days = self.retention_days()?;
        let conn = lock(&self.reader);
        let tx = conn.unchecked_transaction()?;
        let mut by_type = BTreeMap::new();
        let mut total = 0u64;
        {
            let mut stmt =
                tx.prepare("SELECT event_type, count(*) FROM audit_events GROUP BY event_type")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let n = u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0);
                total += n;
                by_type.insert(row.get::<_, String>(0)?, n);
            }
        }
        let (oldest, newest): (Option<String>, Option<String>) =
            tx.query_row("SELECT MIN(ts), MAX(ts) FROM audit_events", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        let start = format_ts(month_start);
        let end = format_ts(month_end);
        let count_type = |t: AuditEventType| -> AuditResult<u64> {
            let n: i64 = tx.query_row(
                "SELECT count(*) FROM audit_events WHERE event_type = ?1 AND ts >= ?2 AND ts < ?3",
                params![t.as_str(), start, end],
                |r| r.get(0),
            )?;
            Ok(u64::try_from(n).unwrap_or(0))
        };
        let questions = count_type(AuditEventType::Question)?;
        let tool_calls = count_type(AuditEventType::ToolCall)?;
        let approvals = count_type(AuditEventType::Approval)?;
        let (input, output, cost): (i64, i64, f64) = tx.query_row(
            "SELECT IFNULL(SUM(json_extract(payload_json, '$.tokens_in')), 0), \
                    IFNULL(SUM(json_extract(payload_json, '$.tokens_out')), 0), \
                    IFNULL(SUM(json_extract(payload_json, '$.cost_usd')), 0.0) \
             FROM audit_events WHERE event_type = ?1 AND ts >= ?2 AND ts < ?3 \
               AND json_extract(payload_json, '$.cloud') = 1",
            params![AuditEventType::Answer.as_str(), start, end],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        Ok(AuditStats {
            total,
            by_type,
            oldest,
            newest,
            month: MonthStats {
                questions,
                tool_calls,
                approvals,
                cloud_input_tokens: u64::try_from(input).unwrap_or(0),
                cloud_output_tokens: u64::try_from(output).unwrap_or(0),
                cloud_cost_usd: cost,
            },
            retention_days,
            encrypted: self.encrypted,
            unrecorded: self.unrecorded.get(),
        })
    }
}

impl Drop for AuditLog {
    /// Close the queue and wait for queued events to be committed.
    fn drop(&mut self) {
        lock(&self.writer).take();
        if let Some(thread) = lock(&self.thread).take() {
            if thread.join().is_err() {
                tracing::error!(target: "shodh::audit", "audit writer thread panicked");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::payload;
    use crate::llm::{ApiProvider, LLMMode};

    fn temp_log() -> (tempfile::TempDir, AuditLog) {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::open(dir.path().join("shodh.db"), None).unwrap();
        (dir, log)
    }

    fn raw(dir: &tempfile::TempDir) -> Connection {
        Connection::open(dir.path().join("shodh.db")).unwrap()
    }

    /// A writer over `dir`'s database on a plain connection, with the database's gate.
    fn raw_writer(dir: &tempfile::TempDir) -> Writer {
        let gate = WriteGate::for_database(&dir.path().join("shodh.db"));
        Writer::new(raw(dir), gate).unwrap()
    }

    fn question(n: usize) -> AuditRecord {
        AuditRecord::new(
            AuditEventType::Question,
            json!({"text": format!("question {n}"), "model": "anthropic/claude"}),
        )
        .conversation(if n.is_multiple_of(2) {
            "conv-even"
        } else {
            "conv-odd"
        })
        .profile("assistant")
        .run(format!("run-{n}"))
    }

    fn fill(log: &AuditLog, n: usize) {
        for i in 1..=n {
            assert_eq!(log.append(question(i)).unwrap(), i as i64);
        }
    }

    #[test]
    fn appended_events_form_a_verifiable_chain() {
        let (_dir, log) = temp_log();
        fill(&log, 5);
        let report = log.verify().unwrap();
        assert!(report.ok, "{report:?}");
        assert_eq!(report.checked, 5);
        let rows = log.query(&AuditQuery::default()).unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].id, 5, "newest first");
        assert_eq!(rows[4].prev_hash, GENESIS_HASH);
        for pair in rows.windows(2) {
            assert_eq!(pair[1].hash, pair[0].prev_hash);
        }
        assert_eq!(rows[0].payload["text"], "question 5");
        assert_eq!(rows[0].principal, LOCAL_OWNER);
    }

    #[test]
    fn submitted_events_are_committed_before_drop_returns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shodh.db");
        {
            let log = AuditLog::open(&path, None).unwrap();
            for i in 1..=3 {
                log.submit(question(i));
            }
        }
        let log = AuditLog::open(&path, None).unwrap();
        assert_eq!(log.count(&AuditQuery::default()).unwrap(), 3);
        // The chain continues across reopen.
        assert_eq!(log.append(question(4)).unwrap(), 4);
        assert!(log.verify().unwrap().ok);
    }

    /// A writer over `dir`'s migrated database whose busy timeout is `busy`, and a second
    /// connection holding the database's write lock without the gate, as a connection of
    /// another process does while it commits.
    fn writer_behind_a_held_write_lock(
        dir: &tempfile::TempDir,
        busy: Duration,
    ) -> (Writer, Connection) {
        drop(AuditLog::open(dir.path().join("shodh.db"), None).unwrap());
        let conn = raw(dir);
        conn.busy_timeout(busy).unwrap();
        let gate = WriteGate::for_database(&dir.path().join("shodh.db"));
        let writer = Writer::new(conn, gate).unwrap();
        let holder = raw(dir);
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();
        (writer, holder)
    }

    #[test]
    fn a_queued_event_that_finds_the_database_busy_is_counted_with_its_error() {
        let dir = tempfile::tempdir().unwrap();
        let (writer, holder) = writer_behind_a_held_write_lock(&dir, Duration::from_millis(50));
        // The writer thread as `AuditLog` runs it: two submitted events while another
        // connection holds the write lock, a waited-for one while it is still held, and one
        // after it is released.
        let unrecorded = Arc::new(UnrecordedTally::default());
        let (inbox, rx) = mpsc::channel();
        let thread = std::thread::spawn({
            let unrecorded = Arc::clone(&unrecorded);
            move || writer.run(rx, &unrecorded)
        });
        inbox.send(WriterMsg::Append(question(1), None)).unwrap();
        inbox.send(WriterMsg::Append(question(2), None)).unwrap();
        let (reply, response) = mpsc::channel();
        inbox
            .send(WriterMsg::Append(question(3), Some(reply.clone())))
            .unwrap();
        // The waited-for append fails busy too, and goes back to its caller uncounted.
        let error = response.recv().unwrap().unwrap_err();
        assert!(
            matches!(&error, AuditError::Sqlite(e) if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)),
            "{error}"
        );
        let counted = unrecorded.get().unwrap();
        assert_eq!(counted.count, 2);
        assert_eq!(counted.last_error, error.to_string());

        holder.execute_batch("COMMIT").unwrap();
        inbox
            .send(WriterMsg::Append(question(4), Some(reply)))
            .unwrap();
        assert_eq!(response.recv().unwrap().unwrap(), 1);
        drop(inbox);
        thread.join().unwrap();
        assert_eq!(unrecorded.get().unwrap().count, 2);
    }

    #[test]
    fn modified_row_is_detected_at_that_row() {
        let (dir, log) = temp_log();
        fill(&log, 5);
        raw(&dir)
            .execute(
                "UPDATE audit_events SET payload_json = '{\"text\":\"edited\"}' WHERE id = 3",
                [],
            )
            .unwrap();
        let report = log.verify().unwrap();
        assert!(!report.ok);
        assert_eq!(report.first_bad_id, Some(3));
        assert!(report.reason.unwrap().contains("changed"));
    }

    #[test]
    fn modified_row_with_recomputed_hash_breaks_the_next_link() {
        let (dir, log) = temp_log();
        fill(&log, 5);
        let conn = raw(&dir);
        let mut row = conn
            .query_row(
                &format!("SELECT {ROW_COLUMNS} FROM audit_events WHERE id = 3"),
                [],
                RawRow::from_sql,
            )
            .unwrap();
        row.principal = "intruder".into();
        let forged = row.computed_hash();
        conn.execute(
            "UPDATE audit_events SET principal = 'intruder', hash = ?1 WHERE id = 3",
            [&forged],
        )
        .unwrap();
        let report = log.verify().unwrap();
        assert_eq!(report.first_bad_id, Some(4));
        assert!(report.reason.unwrap().contains("does not link"));
    }

    #[test]
    fn deleted_row_reports_the_first_surviving_row_after_the_gap() {
        let (dir, log) = temp_log();
        fill(&log, 5);
        raw(&dir)
            .execute("DELETE FROM audit_events WHERE id = 3", [])
            .unwrap();
        let report = log.verify().unwrap();
        assert!(!report.ok);
        assert_eq!(report.first_bad_id, Some(4));
        assert!(report.reason.unwrap().contains("#3 is missing"));
    }

    #[test]
    fn deleted_first_row_without_checkpoint_is_detected() {
        let (dir, log) = temp_log();
        fill(&log, 3);
        raw(&dir)
            .execute("DELETE FROM audit_events WHERE id = 1", [])
            .unwrap();
        assert_eq!(log.verify().unwrap().first_bad_id, Some(2));
    }

    #[test]
    fn reordered_rows_are_detected() {
        let (dir, log) = temp_log();
        fill(&log, 5);
        let conn = raw(&dir);
        // Swap rows 2 and 3 by exchanging their ids.
        conn.execute_batch(
            "UPDATE audit_events SET id = -2 WHERE id = 2;
             UPDATE audit_events SET id = 2 WHERE id = 3;
             UPDATE audit_events SET id = 3 WHERE id = -2;",
        )
        .unwrap();
        let report = log.verify().unwrap();
        assert!(!report.ok);
        assert_eq!(report.first_bad_id, Some(2));
    }

    #[test]
    fn retention_checkpoint_keeps_the_chain_verifiable() {
        let (_dir, log) = temp_log();
        fill(&log, 4);
        // Nothing is older than 30 days yet: no rows deleted, no checkpoint.
        assert_eq!(log.apply_retention(30).unwrap(), 0);
        assert_eq!(log.count(&AuditQuery::default()).unwrap(), 4);

        // Forty days on, every event is older than the 30-day window.
        let later = Utc::now() + chrono::Duration::days(40);
        assert_eq!(log.apply_retention_at(30, later).unwrap(), 4);
        let rows = log.query(&AuditQuery::default()).unwrap();
        assert_eq!(rows.len(), 1);
        let checkpoint = &rows[0];
        assert_eq!(checkpoint.event_type, "retention_checkpoint");
        assert_eq!(checkpoint.id, 5);
        assert_eq!(checkpoint.payload["last_deleted_id"], 4);
        assert_eq!(checkpoint.payload["deleted"], 4);
        assert_eq!(
            checkpoint.payload["last_deleted_hash"].as_str(),
            Some(checkpoint.prev_hash.as_str())
        );
        assert_eq!(checkpoint.principal, SYSTEM_PRINCIPAL);

        fill_more(&log, 2);
        let report = log.verify().unwrap();
        assert!(report.ok, "{report:?}");
        assert_eq!(report.checked, 3);
    }

    /// Append `record` through `writer` as if the wall clock read `ts`.
    fn append_at(writer: &mut Writer, record: &AuditRecord, ts: DateTime<Utc>) -> i64 {
        let (id, hash) = write_in_turn(&writer.conn, &writer.gate, |tx| {
            Writer::insert(tx, writer.head_id, &writer.head_hash, record, ts)
        })
        .unwrap();
        writer.head_id = id;
        writer.head_hash = hash;
        id
    }

    #[test]
    fn retention_after_a_backwards_clock_jump_keeps_in_window_events() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shodh.db");
        drop(AuditLog::open(&path, None).unwrap());
        let now = Utc::now();
        let day = chrono::Duration::days(1);
        let mut writer = raw_writer(&dir);
        // Two old events, one recent one, then the clock is set back 39 days
        // for event 4, then it is corrected for event 5.
        let stamps = [
            now - day * 40,
            now - day * 35,
            now - day,
            now - day * 38,
            now,
        ];
        for (i, ts) in stamps.iter().enumerate() {
            assert_eq!(append_at(&mut writer, &question(i + 1), *ts), i as i64 + 1);
        }

        assert_eq!(writer.retention(30, now).unwrap(), 2);
        let mut stmt = writer
            .conn
            .prepare("SELECT id FROM audit_events ORDER BY id")
            .unwrap();
        let ids: Vec<i64> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        drop(stmt);
        // Event 3 is inside the window, so it and everything after it stay,
        // including event 4 whose timestamp is older than the cutoff.
        assert_eq!(ids, vec![3, 4, 5, 6]);
        let checkpoint: String = writer
            .conn
            .query_row(
                "SELECT payload_json FROM audit_events WHERE id = 6",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let checkpoint: Value = serde_json::from_str(&checkpoint).unwrap();
        assert_eq!(checkpoint["deleted"], 2);
        assert_eq!(checkpoint["last_deleted_id"], 2);

        // The first surviving row is in the window, so a second pass deletes
        // nothing and writes no checkpoint.
        assert_eq!(writer.retention(30, now).unwrap(), 0);
        drop(writer);

        let log = AuditLog::open(&path, None).unwrap();
        let report = log.verify().unwrap();
        assert!(report.ok, "{report:?}");
        assert_eq!(report.checked, 4);

        // The skewed survivor is still covered by the chain: changing it is detected.
        raw(&dir)
            .execute(
                "UPDATE audit_events SET payload_json = '{}' WHERE id = 4",
                [],
            )
            .unwrap();
        let report = log.verify().unwrap();
        assert!(!report.ok);
        assert_eq!(report.first_bad_id, Some(4));
    }

    #[test]
    fn retention_keeps_an_event_at_the_cutoff_and_everything_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shodh.db");
        drop(AuditLog::open(&path, None).unwrap());
        let now = Utc::now();
        let day = chrono::Duration::days(1);
        let mut writer = raw_writer(&dir);
        // Out of the window, exactly at the cutoff, then back-dated again.
        for (i, ts) in [now - day * 40, now - day * 30, now - day * 38]
            .iter()
            .enumerate()
        {
            append_at(&mut writer, &question(i + 1), *ts);
        }
        assert_eq!(writer.retention(30, now).unwrap(), 1);
        let first: i64 = writer
            .conn
            .query_row("SELECT MIN(id) FROM audit_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(first, 2);
        drop(writer);
        assert!(AuditLog::open(&path, None).unwrap().verify().unwrap().ok);
    }

    fn fill_more(log: &AuditLog, n: usize) {
        for i in 0..n {
            log.append(question(100 + i)).unwrap();
        }
    }

    #[test]
    fn deleting_the_newest_checkpoint_unanchors_the_chain() {
        let (dir, log) = temp_log();
        fill(&log, 3);
        let later = Utc::now() + chrono::Duration::days(40);
        log.apply_retention_at(30, later).unwrap();
        fill_more(&log, 2);
        assert!(log.verify().unwrap().ok);
        // Deleting the checkpoint leaves the first row without an anchor.
        raw(&dir)
            .execute(
                "DELETE FROM audit_events WHERE event_type = 'retention_checkpoint'",
                [],
            )
            .unwrap();
        assert_eq!(log.verify().unwrap().first_bad_id, Some(5));
    }

    #[test]
    fn retention_bounds_are_enforced_and_changes_are_audited() {
        let (_dir, log) = temp_log();
        assert_eq!(log.retention_days().unwrap(), DEFAULT_RETENTION_DAYS);
        assert!(matches!(
            log.set_retention_days(0),
            Err(AuditError::InvalidRetention { .. })
        ));
        assert!(log.apply_retention(MAX_RETENTION_DAYS + 1).is_err());
        log.set_retention_days(90).unwrap();
        assert_eq!(log.retention_days().unwrap(), 90);
        let rows = log
            .query(&AuditQuery {
                types: vec![AuditEventType::SettingsChange],
                ..AuditQuery::default()
            })
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].payload["old"], DEFAULT_RETENTION_DAYS);
        assert_eq!(rows[0].payload["new"], 90);
        assert!(log.verify().unwrap().ok);
    }

    #[test]
    fn query_filters_by_type_time_conversation_and_text() {
        let (_dir, log) = temp_log();
        fill(&log, 6);
        log.append(AuditRecord::new(
            AuditEventType::SettingsChange,
            json!({"action": "model_switch", "provider": "anthropic"}),
        ))
        .unwrap();

        let by_type = log
            .query(&AuditQuery {
                types: vec![AuditEventType::SettingsChange],
                ..AuditQuery::default()
            })
            .unwrap();
        assert_eq!(by_type.len(), 1);

        let by_conversation = AuditQuery {
            conversation_id: Some("conv-even".into()),
            ..AuditQuery::default()
        };
        assert_eq!(log.query(&by_conversation).unwrap().len(), 3);
        assert_eq!(log.count(&by_conversation).unwrap(), 3);

        let text = log
            .query(&AuditQuery {
                text: Some("QUESTION 4".into()),
                ..AuditQuery::default()
            })
            .unwrap();
        assert_eq!(text.len(), 1);
        assert_eq!(text[0].id, 4);

        // LIKE wildcards in the search text are literal.
        let literal = AuditQuery {
            text: Some("%".into()),
            ..AuditQuery::default()
        };
        assert_eq!(log.count(&literal).unwrap(), 0);

        let future = AuditQuery {
            from: Some(Utc::now() + chrono::Duration::hours(1)),
            ..AuditQuery::default()
        };
        assert_eq!(log.count(&future).unwrap(), 0);
        let past = AuditQuery {
            to: Some(Utc::now() - chrono::Duration::hours(1)),
            ..AuditQuery::default()
        };
        assert_eq!(log.count(&past).unwrap(), 0);
        let window = AuditQuery {
            from: Some(Utc::now() - chrono::Duration::hours(1)),
            to: Some(Utc::now() + chrono::Duration::hours(1)),
            ..AuditQuery::default()
        };
        assert_eq!(log.count(&window).unwrap(), 7);

        let page = log
            .query(&AuditQuery {
                limit: Some(2),
                offset: 2,
                ..AuditQuery::default()
            })
            .unwrap();
        assert_eq!(page.iter().map(|r| r.id).collect::<Vec<_>>(), vec![5, 4]);

        log.append(AuditRecord::new(
            AuditEventType::ToolCall,
            json!({"tool": "web_search", "args": {"query": "list_tasks"}}),
        ))
        .unwrap();
        log.append(AuditRecord::new(
            AuditEventType::ToolCall,
            json!({"tool": "list_tasks", "args": {}}),
        ))
        .unwrap();
        let by_tool = AuditQuery {
            tool: Some("list_tasks".into()),
            ..AuditQuery::default()
        };
        let rows = log.query(&by_tool).unwrap();
        assert_eq!(rows.len(), 1, "matches the tool, not a mention in the args");
        assert_eq!(rows[0].payload["tool"], "list_tasks");
    }

    #[test]
    fn exports_contain_every_matching_row_oldest_first() {
        let (dir, log) = temp_log();
        fill(&log, 3);
        let query = AuditQuery {
            conversation_id: Some("conv-odd".into()),
            ..AuditQuery::default()
        };

        let jsonl = dir.path().join("audit.jsonl");
        assert_eq!(log.export_jsonl(&jsonl, &query).unwrap(), 2);
        let text = std::fs::read_to_string(&jsonl).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["id"], 1);
        assert_eq!(lines[1]["id"], 3);
        assert_eq!(lines[0]["eventType"], "question");
        assert_eq!(lines[0]["payload"]["text"], "question 1");
        assert!(lines[0]["hash"].as_str().is_some_and(|h| h.len() == 64));
        assert!(!dir.path().join("audit.jsonl.partial").exists());

        let csv_path = dir.path().join("audit.csv");
        assert_eq!(
            log.export_csv(&csv_path, &AuditQuery::default()).unwrap(),
            3
        );
        let mut reader = csv::Reader::from_path(&csv_path).unwrap();
        let headers = reader.headers().unwrap().clone();
        assert_eq!(&headers[0], "id");
        assert_eq!(&headers[7], "payload_json");
        let records: Vec<csv::StringRecord> = reader.records().map(|r| r.unwrap()).collect();
        assert_eq!(records.len(), 3);
        // The exported columns re-verify: hash = H(prev_hash || canonical(row)).
        for record in &records {
            let recomputed = row_hash(
                &record[8],
                record[0].parse().unwrap(),
                &record[1],
                &record[2],
                Some(&record[3]).filter(|s| !s.is_empty()),
                Some(&record[4]).filter(|s| !s.is_empty()),
                Some(&record[5]).filter(|s| !s.is_empty()),
                &record[6],
                &record[7],
            );
            assert_eq!(recomputed, &record[9]);
        }
    }

    #[test]
    fn stats_count_month_usage_and_cloud_cost() {
        let (_dir, log) = temp_log();
        fill(&log, 2);
        log.append(AuditRecord::new(
            AuditEventType::Answer,
            json!({"cloud": true, "tokens_in": 1200, "tokens_out": 300, "cost_usd": 0.25}),
        ))
        .unwrap();
        log.append(AuditRecord::new(
            AuditEventType::Answer,
            json!({"cloud": false, "tokens_in": 999, "tokens_out": 999, "cost_usd": 9.0}),
        ))
        .unwrap();
        let start = Utc::now() - chrono::Duration::days(1);
        let end = Utc::now() + chrono::Duration::days(1);
        let stats = log.stats(start, end).unwrap();
        assert_eq!(stats.total, 4);
        assert_eq!(stats.by_type.get("question"), Some(&2));
        assert_eq!(stats.month.questions, 2);
        assert_eq!(stats.month.cloud_input_tokens, 1200);
        assert_eq!(stats.month.cloud_output_tokens, 300);
        assert!((stats.month.cloud_cost_usd - 0.25).abs() < 1e-9);
        assert!(!stats.encrypted);
        assert_eq!(stats.retention_days, DEFAULT_RETENTION_DAYS);
        assert!(stats.oldest.is_some() && stats.newest.is_some());
    }

    #[test]
    fn migrations_are_recorded_and_idempotent() {
        let (dir, log) = temp_log();
        drop(log);
        let log = AuditLog::open(dir.path().join("shodh.db"), None).unwrap();
        let versions: i64 = raw(&dir)
            .query_row("SELECT count(*) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(versions, latest_schema_version());
        assert!(log.verify().unwrap().ok);
    }

    #[test]
    fn the_inbox_is_rebuilt_for_connector_items_with_its_rows() {
        let (dir, log) = temp_log();
        drop(log);
        // The Inbox as version 17 left it, with one item.
        raw(&dir)
            .execute_batch(
                "DROP TABLE inbox_items;
                 CREATE TABLE inbox_items (
                    id TEXT PRIMARY KEY,
                    kind TEXT NOT NULL CHECK (kind IN ('approval', 'memory', 'reminder',
                        'indexing', 'tables', 'citation_graph', 'export', 'install')),
                    status TEXT NOT NULL CHECK (status IN ('working', 'needs_you', 'done', 'failed')),
                    title TEXT NOT NULL,
                    detail TEXT NULL,
                    link_json TEXT NULL,
                    data_json TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                 );
                 CREATE INDEX inbox_items_status ON inbox_items(status, updated_at);
                 INSERT INTO inbox_items VALUES ('indexing:C:/papers', 'indexing', 'done',
                    'Papers', '12 files indexed', NULL, '{}', '2026-10-01T00:00:00.000Z',
                    '2026-10-01T00:00:00.000Z');
                 DELETE FROM schema_version WHERE version >= 18;",
            )
            .unwrap();
        assert!(raw(&dir)
            .execute(
                "INSERT INTO inbox_items VALUES ('slack:x', 'connector', 'done', 't', NULL, NULL,
                 '{}', 'c', 'u')",
                [],
            )
            .is_err());
        let shared = open_shared_connection(&dir.path().join("shodh.db"), None).unwrap();
        let conn = shared.read().unwrap();
        let kept: (String, String, Option<String>) = conn
            .query_row(
                "SELECT kind, title, detail FROM inbox_items WHERE id = 'indexing:C:/papers'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            kept,
            (
                "indexing".to_string(),
                "Papers".to_string(),
                Some("12 files indexed".to_string())
            )
        );
        drop(conn);
        raw(&dir)
            .execute(
                "INSERT INTO inbox_items VALUES ('slack:x', 'connector', 'done', 't', NULL, NULL,
                 '{}', 'c', 'u')",
                [],
            )
            .unwrap();
        let index: i64 = raw(&dir)
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'inbox_items_status'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(index, 1);
    }

    #[test]
    fn the_inbox_is_rebuilt_for_engine_items_with_its_rows() {
        let (dir, log) = temp_log();
        drop(log);
        // The Inbox as version 18 left it, with one item of every kind it allowed.
        const KINDS_18: [&str; 9] = [
            "approval",
            "memory",
            "reminder",
            "indexing",
            "tables",
            "citation_graph",
            "export",
            "install",
            "connector",
        ];
        raw(&dir)
            .execute_batch(
                "DROP TABLE inbox_items;
                 CREATE TABLE inbox_items (
                    id TEXT PRIMARY KEY,
                    kind TEXT NOT NULL CHECK (kind IN ('approval', 'memory', 'reminder',
                        'indexing', 'tables', 'citation_graph', 'export', 'install',
                        'connector')),
                    status TEXT NOT NULL CHECK (status IN ('working', 'needs_you', 'done', 'failed')),
                    title TEXT NOT NULL,
                    detail TEXT NULL,
                    link_json TEXT NULL,
                    data_json TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                 );
                 CREATE INDEX inbox_items_status ON inbox_items(status, updated_at);
                 DELETE FROM schema_version WHERE version >= 19;",
            )
            .unwrap();
        let mut before = Vec::new();
        for (i, kind) in KINDS_18.iter().enumerate() {
            let row = (
                format!("{kind}:{i}"),
                kind.to_string(),
                if i % 2 == 0 { "done" } else { "needs_you" }.to_string(),
                format!("Item {i}"),
                (i % 3 != 0).then(|| format!("detail {i}")),
                (i % 2 == 0).then(|| format!("{{\"view\":\"v{i}\"}}")),
                format!("{{\"n\":{i}}}"),
                format!("2026-11-0{}T00:00:00.000Z", i % 9 + 1),
                format!("2026-11-1{}T00:00:00.000Z", i % 9),
            );
            raw(&dir)
                .execute(
                    "INSERT INTO inbox_items VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    rusqlite::params![
                        row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, row.8
                    ],
                )
                .unwrap();
            before.push(row);
        }
        assert!(
            raw(&dir)
                .execute(
                    "INSERT INTO inbox_items VALUES ('model:x', 'model', 'failed', 't', NULL,
                     NULL, '{}', 'c', 'u')",
                    [],
                )
                .is_err(),
            "version 18 refused model items"
        );
        let shared = open_shared_connection(&dir.path().join("shodh.db"), None).unwrap();
        let conn = shared.read().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, kind, status, title, detail, link_json, data_json, created_at,
                        updated_at FROM inbox_items ORDER BY id",
            )
            .unwrap();
        type Row18 = (
            String,
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            String,
            String,
            String,
        );
        let after: Vec<Row18> = stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        drop(stmt);
        drop(conn);
        before.sort();
        assert_eq!(after, before, "every Inbox row is kept, field for field");
        for kind in ["model", "automation", "whats_new", "review"] {
            raw(&dir)
                .execute(
                    "INSERT INTO inbox_items VALUES (?1, ?2, 'needs_you', 't', NULL, NULL, '{}',
                     'c', 'u')",
                    rusqlite::params![format!("{kind}:new"), kind],
                )
                .unwrap();
        }
        assert!(raw(&dir)
            .execute(
                "INSERT INTO inbox_items VALUES ('x:1', 'feed', 'done', 't', NULL, NULL, '{}',
                 'c', 'u')",
                [],
            )
            .is_err());
        let index: i64 = raw(&dir)
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'inbox_items_status'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(index, 1);
    }

    #[test]
    fn migration_20_adds_the_feed_and_keeps_every_earlier_table() {
        let (dir, log) = temp_log();
        drop(log);
        // As version 19 left it, with an Inbox row and an engine job.
        raw(&dir)
            .execute_batch(
                "DROP TABLE feed_item;
                 DELETE FROM schema_version WHERE version >= 20;
                 INSERT INTO inbox_items VALUES ('whats_new:1', 'whats_new', 'done', 't', NULL,
                     NULL, '{}', 'c', 'u');
                 INSERT INTO engine_job (id, kind, subject, title, created_by, created_at,
                     updated_at)
                     VALUES ('j1', 'folder_watch', 's1', 'Research', 'system', 'c', 'u');",
            )
            .unwrap();
        drop(AuditLog::open(dir.path().join("shodh.db"), None).unwrap());
        let conn = raw(&dir);
        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(count("inbox_items"), 1);
        assert_eq!(count("engine_job"), 1);
        let insert = |id: &str, kind: &str, source_ref: &str| {
            conn.execute(
                "INSERT INTO feed_item (id, kind, source_ref, job_id, title, found_at)
                 VALUES (?1, ?2, ?3, 'j1', 't', 'f')",
                rusqlite::params![id, kind, source_ref],
            )
        };
        insert("a", "file", "c:/r/a.pdf").unwrap();
        insert("b", "paper", "c:/r/a.pdf").unwrap();
        assert!(
            insert("c", "file", "c:/r/a.pdf").is_err(),
            "one row per file"
        );
        assert!(
            insert("d", "note", "x").is_err(),
            "an unknown kind is refused"
        );
    }

    /// The database back at version 20, with the tables' call counter holding `rows`.
    fn back_to_version_20(dir: &tempfile::TempDir, rows: &[(&str, i64)]) {
        let conn = raw(dir);
        conn.execute_batch(
            "DROP TABLE IF EXISTS table_calls;
             DELETE FROM schema_version WHERE version >= 21;
             CREATE TABLE table_calls (
                 utc_day TEXT PRIMARY KEY,
                 calls INTEGER NOT NULL CHECK (calls >= 0)
             );",
        )
        .unwrap();
        for (day, calls) in rows {
            conn.execute(
                "INSERT INTO table_calls(utc_day, calls) VALUES (?1, ?2)",
                rusqlite::params![day, calls],
            )
            .unwrap();
        }
    }

    fn ledger_rows(dir: &tempfile::TempDir) -> Vec<(String, String, String, i64)> {
        raw(dir)
            .prepare("SELECT utc_day, spender, pool, calls FROM model_calls ORDER BY utc_day")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn migration_21_moves_the_table_counts_into_the_ledger() {
        let (dir, log) = temp_log();
        drop(log);
        raw(&dir).execute_batch("DROP TABLE model_calls;").unwrap();
        back_to_version_20(&dir, &[("2026-11-24", 7), ("2026-11-25", 3)]);
        drop(AuditLog::open(dir.path().join("shodh.db"), None).unwrap());
        let tables =
            |day: &str, calls: i64| (day.to_string(), "tables".to_string(), String::new(), calls);
        assert_eq!(
            ledger_rows(&dir),
            vec![tables("2026-11-24", 7), tables("2026-11-25", 3)]
        );
        let old: i64 = raw(&dir)
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'table_calls'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old, 0, "the old counter is dropped");
        let insert = |spender: &str| {
            raw(&dir).execute(
                "INSERT INTO model_calls(utc_day, spender, pool, calls)
                 VALUES ('2026-11-25', ?1, 'openrouter:free', 1)",
                rusqlite::params![spender],
            )
        };
        insert("chat").unwrap();
        assert!(insert("chat").is_err(), "one row per day, spender and pool");
        assert!(insert("cron").is_err(), "an unknown spender is refused");
    }

    #[test]
    fn reapplying_migration_21_keeps_the_larger_count() {
        let (dir, log) = temp_log();
        drop(log);
        raw(&dir)
            .execute(
                "INSERT INTO model_calls(utc_day, spender, pool, calls)
                 VALUES ('2026-11-24', 'tables', '', 9), ('2026-11-25', 'tables', '', 2)",
                [],
            )
            .unwrap();
        back_to_version_20(&dir, &[("2026-11-24", 4), ("2026-11-25", 5)]);
        drop(AuditLog::open(dir.path().join("shodh.db"), None).unwrap());
        let calls: Vec<i64> = ledger_rows(&dir).into_iter().map(|r| r.3).collect();
        assert_eq!(calls, vec![9, 5]);
    }

    #[test]
    fn migration_22_adds_steps_and_approvals_and_reapplies_safely() {
        let (dir, log) = temp_log();
        drop(log);
        let conn = raw(&dir);
        conn.execute(
            "INSERT INTO engine_step (run_id, idx, kind, state) VALUES ('r1', 0, 'agent', 'done')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO engine_approval (id, job_id, run_id, title, writes_json, created_at,
                 expires_at)
             VALUES ('a1', 'j1', 'r1', 'Add 3 tasks', '[]', 'c', 'e')",
            [],
        )
        .unwrap();
        assert!(
            conn.execute(
                "INSERT INTO engine_step (run_id, idx, kind, state) VALUES ('r1', 1, 'cron', 'done')",
                [],
            )
            .is_err(),
            "an unknown step kind is refused"
        );
        assert!(
            conn.execute(
                "UPDATE engine_approval SET decision = 'maybe' WHERE id = 'a1'",
                [],
            )
            .is_err(),
            "an unknown decision is refused"
        );
        conn.execute_batch("DELETE FROM schema_version WHERE version >= 22;")
            .unwrap();
        drop(conn);
        drop(AuditLog::open(dir.path().join("shodh.db"), None).unwrap());
        let conn = raw(&dir);
        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(count("engine_step"), 1, "re-applied, the rows stay");
        assert_eq!(count("engine_approval"), 1);
    }

    #[test]
    fn migration_23_adds_the_step_cache_and_reapplies_safely() {
        let (dir, log) = temp_log();
        drop(log);
        let conn = raw(&dir);
        let insert = |key: &str| {
            conn.execute(
                "INSERT INTO engine_cache (job_id, input_key, output_json, created_at)
                 VALUES ('j1', ?1, '{}', 'c')",
                rusqlite::params![key],
            )
        };
        insert("k1").unwrap();
        assert!(insert("k1").is_err(), "one row per job and input key");
        insert("k2").unwrap();
        conn.execute_batch("DELETE FROM schema_version WHERE version >= 23;")
            .unwrap();
        drop(conn);
        drop(AuditLog::open(dir.path().join("shodh.db"), None).unwrap());
        let rows: i64 = raw(&dir)
            .query_row("SELECT count(*) FROM engine_cache", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 2, "re-applied, the rows stay");
    }

    #[test]
    fn migration_25_keeps_one_row_per_suggestion_and_reapplies_safely() {
        let (dir, log) = temp_log();
        drop(log);
        let conn = raw(&dir);
        let insert = |idx: i64, state: &str| {
            conn.execute(
                "INSERT INTO chat_proposal (run_id, step_id, idx, conversation_id, message_id,
                     kind, state, saved_ref, decided_at)
                 VALUES ('r1', 's1', ?1, 'c1', 'm1', 'task', ?2, NULL, 'd')",
                rusqlite::params![idx, state],
            )
        };
        insert(0, "saved").unwrap();
        assert!(insert(0, "dismissed").is_err(), "one row per suggestion");
        assert!(
            insert(5, "saved").is_err(),
            "at most five suggestions a step"
        );
        assert!(
            insert(1, "open").is_err(),
            "only saved or dismissed is stored"
        );
        insert(1, "dismissed").unwrap();
        conn.execute_batch("DELETE FROM schema_version WHERE version >= 25;")
            .unwrap();
        drop(conn);
        drop(AuditLog::open(dir.path().join("shodh.db"), None).unwrap());
        let rows: i64 = raw(&dir)
            .query_row("SELECT count(*) FROM chat_proposal", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 2, "re-applied, the rows stay");
    }

    #[test]
    fn migration_28_applies_twice_safely() {
        let (dir, log) = temp_log();
        drop(log);
        let conn = raw(&dir);
        let notice = |id: &str, subject: &str, state: &str, facts: Option<&str>| {
            conn.execute(
                "INSERT INTO notice (id, kind, subject_key, state, facts_json, evidence_json,
                     expires_at, created_at)
                 VALUES (?1, 'clash', ?2, ?3, ?4, '[]', 'e', 'c')",
                rusqlite::params![id, subject, state, facts],
            )
        };
        notice("n1", "a", "open", Some("{}")).unwrap();
        assert!(
            notice("n2", "a", "open", Some("{}")).is_err(),
            "one a subject"
        );
        assert!(notice("n2", "b", "later", Some("{}")).is_err(), "a state");
        assert!(notice("n2", "b", "open", None).is_err(), "facts to show");
        notice("n2", "b", "quiet", None).unwrap();
        assert!(
            conn.execute("UPDATE notice SET interrupted_at = 'x'", [])
                .is_err(),
            "an interruption has its day"
        );
        conn.execute_batch(
            "INSERT INTO notice_no (kind, subject_key, said_at) VALUES ('clash', 'c', 's');
             INSERT INTO notice_look (source, looked_at) VALUES ('clash', 'l');
             INSERT INTO notice_written_to (mailbox, address) VALUES ('m', 'a');
             DELETE FROM schema_version WHERE version >= 28;",
        )
        .unwrap();
        drop(conn);
        drop(AuditLog::open(dir.path().join("shodh.db"), None).unwrap());
        let conn = raw(&dir);
        for (table, wanted) in [
            ("notice", 2),
            ("notice_no", 1),
            ("notice_look", 1),
            ("notice_written_to", 1),
        ] {
            let rows: i64 = conn
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(rows, wanted, "{table}: re-applied, the rows stay");
        }
    }

    #[test]
    fn migration_27_applies_twice_safely() {
        let (dir, log) = temp_log();
        drop(log);
        let conn = raw(&dir);
        let pass = |run: &str, day: &str, state: &str, calls: i64| {
            conn.execute(
                "INSERT INTO review_pass (run_id, local_day, state, calls, created_at)
                 VALUES (?1, ?2, ?3, ?4, 'c')",
                rusqlite::params![run, day, state, calls],
            )
        };
        pass("r1", "2026-12-11", "done", 1).unwrap();
        assert!(pass("r2", "2026-12-11", "done", 1).is_err(), "one a day");
        assert!(pass("r1", "2026-12-12", "done", 1).is_err(), "one a run");
        assert!(pass("r2", "2026-12-12", "later", 1).is_err(), "a state");
        assert!(pass("r2", "2026-12-12", "done", 2).is_err(), "one call");
        conn.execute_batch("DELETE FROM schema_version WHERE version >= 27;")
            .unwrap();
        drop(conn);
        drop(AuditLog::open(dir.path().join("shodh.db"), None).unwrap());
        let rows: i64 = raw(&dir)
            .query_row("SELECT count(*) FROM review_pass", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1, "re-applied, the row stays");
    }

    #[test]
    fn migration_26_applies_twice_safely() {
        let (dir, log) = temp_log();
        drop(log);
        let conn = raw(&dir);
        let finding = |id: &str, state: &str| {
            conn.execute(
                "INSERT INTO review_finding (id, run_id, rule, subject_kind, subject_id,
                     value_key, reason, rank, state, created_at)
                 VALUES (?1, 'r1', 'overdue', 'task', 't1', 'k', 'Overdue', 0, ?2, 'c')",
                rusqlite::params![id, state],
            )
        };
        finding("f1", "open").unwrap();
        assert!(finding("f1", "open").is_err(), "one row per finding");
        assert!(finding("f2", "later").is_err(), "an unknown state");
        let dismissal = || {
            conn.execute(
                "INSERT INTO review_dismissal (rule, subject_kind, subject_id, value_key,
                     dismissed_at, until)
                 VALUES ('overdue', 'task', 't1', 'k', 'd', 'u')",
                [],
            )
        };
        dismissal().unwrap();
        assert!(dismissal().is_err(), "one dismissal per rule and facts");
        conn.execute(
            "INSERT INTO review_run (run_id, cause, empty, created_at)
             VALUES ('r1', 'schedule', 0, 'c')",
            [],
        )
        .unwrap();
        conn.execute_batch("DELETE FROM schema_version WHERE version >= 26;")
            .unwrap();
        drop(conn);
        drop(AuditLog::open(dir.path().join("shodh.db"), None).unwrap());
        let conn = raw(&dir);
        for table in ["review_run", "review_finding", "review_dismissal"] {
            let rows: i64 = conn
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(rows, 1, "{table}: re-applied, the rows stay");
        }
    }

    #[test]
    fn the_index_refuses_a_second_active_run() {
        let (dir, log) = temp_log();
        drop(log);
        let conn = raw(&dir);
        conn.execute(
            "INSERT INTO engine_job (id, kind, subject, title, created_by, created_at, updated_at)
             VALUES ('j1', 'task_repeat', 't1', 'Submit timesheet', 'user', 'c', 'u')",
            [],
        )
        .unwrap();
        let run = |id: &str, state: &str| {
            conn.execute(
                "INSERT INTO engine_run (id, job_id, trigger_kind, state, created_at)
                 VALUES (?1, 'j1', 'schedule', ?2, 'c')",
                rusqlite::params![id, state],
            )
        };
        run("r1", "succeeded").unwrap();
        run("r2", "waiting").unwrap();
        for active in ["queued", "running", "waiting"] {
            assert!(run(&format!("r-{active}"), active).is_err(), "{active}");
        }
        run("r3", "succeeded").unwrap();
        run("r4", "skipped").unwrap();
        assert!(conn
            .execute(
                "INSERT INTO engine_job (id, kind, subject, title, created_by, created_at,
                                         updated_at)
                 VALUES ('j2', 'cron', 't', 't', 'user', 'c', 'u')",
                [],
            )
            .is_err());
    }

    #[test]
    fn a_version_1_database_migrates_to_statement_tables_with_its_chain_intact() {
        let (dir, log) = temp_log();
        fill(&log, 3);
        drop(log);
        // Reduce the database to exactly what a version-1 app left behind.
        raw(&dir)
            .execute_batch(
                "DROP TABLE statement_dynamics;
                 DROP TABLE statement_links;
                 DROP TABLE generated_visuals_fts;
                 DROP TABLE generated_visuals;
                 DROP TABLE visual_settings;
                 DROP TABLE memory_proposals;
                 DROP TABLE memory_learn_usage;
                 DROP TABLE memory_learn_state;
                 DROP TABLE snippet_images;
                 DROP TABLE result_extractions;
                 DROP TABLE result_rejections;
                 DROP TABLE scholarly_cache;
                 DROP TABLE citation_scans;
                 DROP TABLE citation_graph_state;
                 DROP TABLE model_catalog_cache;
                 DROP TABLE workspaces;
                 DROP TABLE workspace_instructions;
                 DROP TABLE workspace_sources;
                 DROP TABLE workspace_state;
                 DROP TABLE inbox_items;
                 DROP TABLE memory_learn_rejections;
                 DROP TABLE statement_state;
                 DROP TABLE run_memories;
                 DROP TABLE evidence_table;
                 DROP TABLE table_column;
                 DROP TABLE table_row;
                 DROP TABLE table_cell;
                 DROP TABLE table_fill_job;
                 DROP TABLE fill_cache;
                 DROP TABLE model_calls;
                 DROP TABLE table_fill_capture;
                 DROP TABLE slack_index_channel;
                 DROP TABLE slack_index_thread;
                 DROP TABLE slack_index_message;
                 DROP TABLE slack_memory;
                 DROP TABLE slack_thread_turn;
                 DELETE FROM schema_version WHERE version > 1;",
            )
            .unwrap();
        let path = dir.path().join("shodh.db");
        // The statement store may open the database before the audit log does.
        let shared = open_shared_connection(&path, None).unwrap();
        let version: i64 = shared
            .read()
            .unwrap()
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, latest_schema_version());
        let tables: i64 = shared
            .read()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table'                  AND name IN ('statement_dynamics', 'statement_links')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 2);
        let learning: i64 = shared
            .read()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table'
                 AND name IN ('memory_proposals', 'memory_learn_usage', 'memory_learn_state',
                              'memory_learn_rejections')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(learning, 4);
        let research: i64 = shared
            .read()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table'
                 AND name IN ('snippet_images', 'result_extractions', 'result_rejections')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(research, 3);
        let citations: i64 = shared
            .read()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table'
                 AND name IN ('scholarly_cache', 'citation_scans', 'citation_graph_state')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(citations, 3);
        let workspaces: i64 = shared
            .read()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table'
                 AND name IN ('workspaces', 'workspace_instructions', 'workspace_sources',
                              'workspace_state')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(workspaces, 4);
        // Opening again (the audit log after the statement store) applies nothing twice.
        let log = AuditLog::open(&path, None).unwrap();
        let versions: i64 = raw(&dir)
            .query_row("SELECT count(*) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(versions, latest_schema_version());
        let report = log.verify().unwrap();
        assert!(report.ok, "{report:?}");
        assert_eq!(report.checked, 3);
        // Links are stored once per unordered pair.
        let reversed = shared.write(|tx| {
            tx.execute(
                "INSERT INTO statement_links(from_id, to_id, weight, updated_at) VALUES ('b', 'a', 0.5, 'x')",
                [],
            )
        });
        assert!(
            matches!(&reversed, Err(e) if e.sqlite_error_code() == Some(ErrorCode::ConstraintViolation)),
            "{reversed:?}"
        );
    }

    #[test]
    fn a_key_without_sqlcipher_is_refused_not_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let result = AuditLog::open(dir.path().join("shodh.db"), Some(&AuditKey::generate()));
        if crate::audit::encryption_compiled() {
            assert!(result.unwrap().is_encrypted());
        } else {
            assert!(matches!(result, Err(AuditError::EncryptionUnavailable)));
        }
    }

    #[test]
    fn settings_change_payload_never_contains_the_key() {
        let (dir, log) = temp_log();
        const SENTINEL: &str = "sk-ant-SENTINEL-0123456789abcdef";
        let mode = LLMMode::External {
            provider: ApiProvider::Anthropic,
            api_key: SENTINEL.to_string(),
            model: "claude-x".to_string(),
        };
        log.append(AuditRecord::new(
            AuditEventType::SettingsChange,
            payload::model_switch(&mode),
        ))
        .unwrap();
        log.append(AuditRecord::new(
            AuditEventType::SettingsChange,
            payload::api_key_change("anthropic", payload::KeyAction::Set),
        ))
        .unwrap();
        // The main file and the WAL hold every byte written so far.
        let mut dump = Vec::new();
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            dump.extend(std::fs::read(entry.unwrap().path()).unwrap());
        }
        let rows = log.query(&AuditQuery::default()).unwrap();
        let serialised = serde_json::to_string(&rows).unwrap();
        assert!(!serialised.contains(SENTINEL));
        assert!(!String::from_utf8_lossy(&dump).contains(SENTINEL));
        assert_eq!(rows[1].payload["provider"], "anthropic");
        assert_eq!(rows[1].payload["model"], "claude-x");
        assert_eq!(rows[0].payload["action"], "api_key_set");
    }
}
