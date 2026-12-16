//! Database schema and migrations.
//!
//! `MIGRATIONS[i]` takes the schema from version `i` to `i + 1`. Released migrations are never
//! edited; a change to the schema is a new entry at the end.

use crate::{Result, StoreError};
use rusqlite::Connection;

pub const MIGRATIONS: &[&str] = &[
    // 1: initial schema.
    r#"
    CREATE TABLE setting (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) STRICT;

    CREATE TABLE thread (
        thread_id        TEXT PRIMARY KEY,
        session_id       TEXT,
        cwd              TEXT,
        title            TEXT,
        origin           TEXT NOT NULL DEFAULT 'unknown',
        parent_thread_id TEXT,
        forked_from      TEXT,
        codex_home       TEXT,
        first_seen_ms    INTEGER NOT NULL,
        last_event_ms    INTEGER NOT NULL,
        paused           INTEGER NOT NULL DEFAULT 0,
        -- Turns numbered below this are never sent to a reviewer. NULL: nothing may be sent yet.
        send_from_turn   INTEGER,
        state_json       TEXT NOT NULL DEFAULT '{}',
        -- Bumped on every change the panel should notice.
        version          INTEGER NOT NULL DEFAULT 0,
        turns_seen       INTEGER NOT NULL DEFAULT 0,
        last_review_turn INTEGER NOT NULL DEFAULT 0,
        relay_notified   INTEGER NOT NULL DEFAULT 0,
        extra_json       TEXT NOT NULL DEFAULT '{}'
    ) STRICT;

    CREATE TABLE event (
        id          INTEGER PRIMARY KEY AUTOINCREMENT,
        thread_id   TEXT NOT NULL,
        name        TEXT NOT NULL,
        turn_id     TEXT,
        received_ms INTEGER NOT NULL,
        delivery    TEXT NOT NULL,
        -- Facts about the event as JSON, including the text the hook carried (the user's
        -- prompt, the assistant's last message), capped in length. Removed with the thread.
        detail      TEXT NOT NULL DEFAULT '{}'
    ) STRICT;
    CREATE INDEX event_thread ON event (thread_id, id);

    CREATE TABLE turn (
        thread_id    TEXT NOT NULL,
        turn_id      TEXT NOT NULL,
        number       INTEGER NOT NULL,
        status       TEXT NOT NULL,
        started_ms   INTEGER,
        completed_ms INTEGER,
        goal_version INTEGER NOT NULL DEFAULT 0,
        -- none | running | done | failed | skipped
        check_status TEXT NOT NULL DEFAULT 'none',
        check_error  TEXT,
        checked_ms   INTEGER,
        -- The content hash the check ran on; a turn that changed afterwards is checked again.
        fingerprint  TEXT,
        -- The merged view of the reviewers' checks of this turn (JSON).
        merged_json  TEXT,
        PRIMARY KEY (thread_id, turn_id)
    ) STRICT;
    CREATE INDEX turn_number ON turn (thread_id, number);

    -- A group of model calls that belong together: a review at a checkpoint, the independent
    -- plans for a task, a question the user asked, or an automatic relay (kept for the record).
    CREATE TABLE round (
        id           INTEGER PRIMARY KEY AUTOINCREMENT,
        thread_id    TEXT NOT NULL,
        kind         TEXT NOT NULL,
        trigger      TEXT NOT NULL,
        turn_number  INTEGER NOT NULL,
        goal_version INTEGER NOT NULL,
        -- running | done | partial | synthesis_failed | failed
        status       TEXT NOT NULL,
        summary      TEXT NOT NULL DEFAULT '',
        question     TEXT NOT NULL DEFAULT '',
        detail_json  TEXT NOT NULL DEFAULT '{}',
        created_ms   INTEGER NOT NULL,
        finished_ms  INTEGER
    ) STRICT;
    CREATE INDEX round_thread ON round (thread_id, id);

    -- Every request to a reviewer model, with its usage.
    CREATE TABLE call (
        id            INTEGER PRIMARY KEY AUTOINCREMENT,
        thread_id     TEXT NOT NULL,
        round_id      INTEGER,
        -- quick | intake | proposal | review | synthesis | compare | answer | answer_synthesis
        kind          TEXT NOT NULL,
        -- Reviewer seat (1 or 2).
        seat          INTEGER NOT NULL,
        model         TEXT NOT NULL,
        turn_number   INTEGER NOT NULL,
        goal_version  INTEGER NOT NULL,
        ok            INTEGER NOT NULL,
        error         TEXT,
        output_json   TEXT,
        created_ms    INTEGER NOT NULL,
        duration_ms   INTEGER NOT NULL DEFAULT 0,
        input_tokens  INTEGER NOT NULL DEFAULT 0,
        output_tokens INTEGER NOT NULL DEFAULT 0,
        cached_tokens INTEGER NOT NULL DEFAULT 0,
        cost_usd      REAL NOT NULL DEFAULT 0
    ) STRICT;
    CREATE INDEX call_thread ON call (thread_id, id);
    CREATE INDEX call_round ON call (round_id);
    CREATE INDEX call_created ON call (created_ms);

    -- Things that can be brought back to the assistant.
    CREATE TABLE advice (
        id           INTEGER PRIMARY KEY AUTOINCREMENT,
        thread_id    TEXT NOT NULL,
        -- next_step | rework | conclusion
        kind         TEXT NOT NULL,
        turn_number  INTEGER NOT NULL,
        goal_version INTEGER NOT NULL,
        round_id     INTEGER,
        text         TEXT NOT NULL,
        done_when    TEXT NOT NULL DEFAULT '',
        basis        TEXT NOT NULL DEFAULT '',
        -- Seats that raised it: "1", "2" or "1,2".
        seats        TEXT NOT NULL DEFAULT '',
        -- new | sent | drafted | relayed | superseded
        state        TEXT NOT NULL DEFAULT 'new',
        created_ms   INTEGER NOT NULL,
        delivered_ms INTEGER
    ) STRICT;
    CREATE INDEX advice_thread ON advice (thread_id, id);

    CREATE TABLE decision (
        id           INTEGER PRIMARY KEY AUTOINCREMENT,
        thread_id    TEXT NOT NULL,
        round_id     INTEGER,
        turn_number  INTEGER NOT NULL,
        goal_version INTEGER NOT NULL,
        -- choice | goal_change
        kind         TEXT NOT NULL DEFAULT 'choice',
        question     TEXT NOT NULL,
        options_json TEXT NOT NULL,
        recommended  INTEGER,
        why          TEXT NOT NULL DEFAULT '',
        -- pending | sent | drafted | recorded | self | superseded
        status       TEXT NOT NULL DEFAULT 'pending',
        chosen       INTEGER,
        -- unknown | followed | not_followed
        follow       TEXT NOT NULL DEFAULT 'unknown',
        created_ms   INTEGER NOT NULL,
        decided_ms   INTEGER
    ) STRICT;
    CREATE INDEX decision_thread ON decision (thread_id, id);

    -- Lines to show in the chat. `key` makes "the same thing is mentioned once" enforceable.
    CREATE TABLE notice (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        thread_id  TEXT NOT NULL,
        key        TEXT NOT NULL,
        -- The line as shown on its own.
        text       TEXT NOT NULL,
        -- The few words that stand for it when several lines are merged into one.
        short      TEXT NOT NULL DEFAULT '',
        created_ms INTEGER NOT NULL,
        shown_ms   INTEGER,
        UNIQUE (thread_id, key)
    ) STRICT;

    -- Requests waiting for a thread's worker: a manual review, a question, a retry.
    CREATE TABLE job (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        thread_id  TEXT NOT NULL,
        kind       TEXT NOT NULL,
        payload    TEXT NOT NULL DEFAULT '{}',
        -- queued | running | done | failed
        status     TEXT NOT NULL DEFAULT 'queued',
        created_ms INTEGER NOT NULL,
        updated_ms INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX job_thread ON job (thread_id, status, id);

    -- What the user agreed to and when.
    CREATE TABLE consent_log (
        id    INTEGER PRIMARY KEY AUTOINCREMENT,
        at_ms INTEGER NOT NULL,
        what  TEXT NOT NULL
    ) STRICT;
    "#,
];

/// Bring the database to the current schema version.
pub fn migrate(conn: &mut Connection) -> Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let supported = MIGRATIONS.len() as i64;
    if current > supported {
        return Err(StoreError::TooNew { found: current, supported });
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}
