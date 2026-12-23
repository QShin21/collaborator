//! Typed access to the database.

use crate::Result;
use crate::schema;
use collab_core::review::{DecisionOption, Seat};
use collab_core::settings::Settings;
use collab_core::state::TaskState;
use collab_core::transcript::{ThreadOrigin, TurnStatus};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// String values of the status-like columns, in one place.
pub mod s {
    pub const CHECK_NONE: &str = "none";
    pub const CHECK_RUNNING: &str = "running";
    pub const CHECK_DONE: &str = "done";
    pub const CHECK_FAILED: &str = "failed";
    pub const CHECK_SKIPPED: &str = "skipped";

    pub const ROUND_RUNNING: &str = "running";
    pub const ROUND_DONE: &str = "done";
    /// Only some reviewers answered.
    pub const ROUND_PARTIAL: &str = "partial";
    /// The reviewers answered but their opinions could not be merged.
    pub const ROUND_SYNTHESIS_FAILED: &str = "synthesis_failed";
    pub const ROUND_FAILED: &str = "failed";

    pub const ROUND_KIND_REVIEW: &str = "review";
    pub const ROUND_KIND_PROPOSAL: &str = "proposal";
    pub const ROUND_KIND_ASK: &str = "ask";
    pub const ROUND_KIND_RELAY: &str = "relay";
    pub const ROUND_KIND_GATE: &str = "gate";
    pub const ROUND_KIND_COMPARE: &str = "compare";

    pub const ADVICE_NEXT_STEP: &str = "next_step";
    pub const ADVICE_REWORK: &str = "rework";
    pub const ADVICE_CONCLUSION: &str = "conclusion";

    pub const ADVICE_NEW: &str = "new";
    pub const ADVICE_SENT: &str = "sent";
    pub const ADVICE_DRAFTED: &str = "drafted";
    pub const ADVICE_RELAYED: &str = "relayed";
    pub const ADVICE_SUPERSEDED: &str = "superseded";

    pub const DECISION_CHOICE: &str = "choice";
    pub const DECISION_GOAL_CHANGE: &str = "goal_change";

    pub const DECISION_PENDING: &str = "pending";
    pub const DECISION_SENT: &str = "sent";
    pub const DECISION_DRAFTED: &str = "drafted";
    pub const DECISION_RECORDED: &str = "recorded";
    pub const DECISION_SELF: &str = "self";
    pub const DECISION_SUPERSEDED: &str = "superseded";

    pub const FOLLOW_UNKNOWN: &str = "unknown";
    pub const FOLLOW_FOLLOWED: &str = "followed";
    pub const FOLLOW_NOT_FOLLOWED: &str = "not_followed";

    pub const JOB_QUEUED: &str = "queued";
    pub const JOB_RUNNING: &str = "running";
    pub const JOB_DONE: &str = "done";
    pub const JOB_FAILED: &str = "failed";
}

pub struct Store {
    conn: Mutex<Connection>,
}

/// Per-thread facts that do not deserve a column of their own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ThreadExtra {
    /// When the automatic gate sent the assistant back to work (Unix ms), newest last.
    #[serde(default)]
    pub gate_blocks_ms: Vec<i64>,
    /// The user turn in which the gate last blocked; it blocks at most once per user turn.
    #[serde(default)]
    pub gate_last_turn: Option<String>,
    /// What the gate is doing right now, for the "正在进行" line: `waiting`, `timed_out`, `blocked`.
    #[serde(default)]
    pub gate_phase: Option<String>,
    #[serde(default)]
    pub gate_since_ms: Option<i64>,
    /// The turn (1-based) in which the goal last changed, when it changed after the first turn.
    #[serde(default)]
    pub goal_changed_turn: Option<u32>,
    /// The latest automatic relay, for the line under "建议下一步".
    #[serde(default)]
    pub last_relay_round: Option<i64>,
    /// The host reports this conversation as coordinated in the cloud.
    #[serde(default)]
    pub cloud: bool,
    /// The newest user message has been looked at for "is this a new task" up to this turn id.
    #[serde(default)]
    pub intake_done_turn: Option<String>,
    /// History could not be read on the last attempt; the reason, for the panel.
    #[serde(default)]
    pub history_error: Option<String>,
    /// Turn id of the turn currently running, as far as events tell.
    #[serde(default)]
    pub active_turn: Option<String>,
    /// A short description of what the assistant is doing in the running turn.
    #[serde(default)]
    pub now_doing: Option<String>,
    #[serde(default)]
    pub active_since_ms: Option<i64>,
    /// The host's own record of the conversation (a JSONL file), read when the history service
    /// cannot be used.
    #[serde(default)]
    pub transcript_path: Option<String>,
    /// The model the host uses in this conversation, as last reported.
    #[serde(default)]
    pub model: Option<String>,
    /// The language the user writes in (`zh` or `en`), as of the last check. What is passed back
    /// to the assistant is worded in it.
    #[serde(default)]
    pub lang: Option<String>,
    /// Why nothing was checked the last time a check was due: `budget_daily`, `budget_thread`.
    #[serde(default)]
    pub held_back: Option<String>,
    /// What the worker itself is doing for this conversation right now, for the status line:
    /// `checking:7`, `reviewing:7`, `planning:3`, `comparing:4`, `answering`.
    #[serde(default)]
    pub working_on: Option<String>,
    /// The conversation has turns from before the user agreed to send anything, and the user has
    /// not said to supervise it from here on.
    #[serde(default)]
    pub consent_needed: bool,
    /// The user has said so since.
    #[serde(default)]
    pub agreed: bool,
    /// Turns that began before this moment are never sent: what was said during a pause, and what
    /// was there when the user cleared the records or agreed to supervision from then on.
    #[serde(default)]
    pub private_until_ms: i64,
    /// The same for what was said in the directory it is in, while that is excluded. The user can
    /// ask for that part to be looked at after all.
    #[serde(default)]
    pub excluded_until_ms: i64,
    /// The turn whose direction verdict was last attached for the assistant.
    #[serde(default)]
    pub relayed_check_turn: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThreadRow {
    pub thread_id: String,
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub title: Option<String>,
    pub origin: ThreadOrigin,
    pub parent_thread_id: Option<String>,
    pub forked_from: Option<String>,
    pub codex_home: Option<String>,
    pub first_seen_ms: i64,
    pub last_event_ms: i64,
    pub paused: bool,
    pub send_from_turn: Option<u32>,
    pub state: TaskState,
    pub version: i64,
    pub turns_seen: u32,
    pub last_review_turn: u32,
    pub relay_notified: bool,
    pub extra: ThreadExtra,
}

/// What is known about a thread when an event for it arrives.
#[derive(Debug, Clone, Default)]
pub struct ThreadSeed<'a> {
    pub thread_id: &'a str,
    pub session_id: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub codex_home: Option<&'a str>,
    pub now_ms: i64,
}

/// What the host says about a thread, learned by reading its history.
#[derive(Debug, Clone, Default)]
pub struct ThreadMeta<'a> {
    pub title: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub origin: ThreadOrigin,
    pub parent_thread_id: Option<&'a str>,
    pub forked_from: Option<&'a str>,
    /// How many turns the conversation has now. `None` when the history was not read. A
    /// conversation the user rolled back has fewer turns than before.
    pub turns_seen: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EventRow {
    pub id: i64,
    pub thread_id: String,
    pub name: String,
    pub turn_id: Option<String>,
    pub received_ms: i64,
    pub delivery: String,
    pub detail: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TurnRow {
    pub thread_id: String,
    pub turn_id: String,
    pub number: u32,
    pub status: TurnStatus,
    pub started_ms: Option<i64>,
    pub completed_ms: Option<i64>,
    /// The last completed check owns this version even while a retry is running or failed.
    pub goal_version: u32,
    pub check_status: String,
    pub check_error: Option<String>,
    pub checked_ms: Option<i64>,
    pub fingerprint: Option<String>,
    pub merged: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoundRow {
    pub id: i64,
    pub thread_id: String,
    pub kind: String,
    pub trigger: String,
    pub turn_number: u32,
    pub goal_version: u32,
    pub status: String,
    pub summary: String,
    pub question: String,
    pub detail: Value,
    pub created_ms: i64,
    pub finished_ms: Option<i64>,
}

impl RoundRow {
    pub fn superseded(&self) -> bool {
        self.detail["superseded"] == true
    }

    /// A recheck only replaces a review once it has actually answered for a newer goal.
    pub fn applies_to(&self, turn: &TurnRow) -> bool {
        !self.superseded() && self.thread_id == turn.thread_id && self.turn_number == turn.number && turn.goal_version <= self.goal_version
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewCall<'a> {
    pub thread_id: &'a str,
    pub round_id: Option<i64>,
    pub kind: &'a str,
    pub seat: Seat,
    pub model: &'a str,
    pub turn_number: u32,
    pub goal_version: u32,
    pub ok: bool,
    pub error: Option<&'a str>,
    pub output: Option<&'a Value>,
    pub created_ms: i64,
    pub duration_ms: i64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CallRow {
    pub id: i64,
    pub thread_id: String,
    pub round_id: Option<i64>,
    pub kind: String,
    pub seat: Seat,
    pub model: String,
    pub turn_number: u32,
    pub goal_version: u32,
    pub ok: bool,
    pub error: Option<String>,
    pub output: Option<Value>,
    pub created_ms: i64,
    pub duration_ms: i64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewAdvice<'a> {
    pub thread_id: &'a str,
    pub kind: &'a str,
    pub turn_number: u32,
    pub goal_version: u32,
    pub round_id: Option<i64>,
    pub text: &'a str,
    pub done_when: &'a str,
    pub basis: &'a str,
    pub seats: &'a [Seat],
    pub created_ms: i64,
    /// What was found about a later turn stands in its place. It is kept for the case that an
    /// edit discards that turn.
    pub superseded: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AdviceRow {
    pub id: i64,
    pub thread_id: String,
    pub kind: String,
    pub turn_number: u32,
    pub goal_version: u32,
    pub round_id: Option<i64>,
    pub text: String,
    pub done_when: String,
    pub basis: String,
    pub seats: Vec<Seat>,
    pub state: String,
    pub created_ms: i64,
    pub delivered_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewDecision<'a> {
    pub thread_id: &'a str,
    pub round_id: Option<i64>,
    pub turn_number: u32,
    pub goal_version: u32,
    pub kind: &'a str,
    pub question: &'a str,
    pub options: &'a [DecisionOption],
    pub recommended: Option<usize>,
    pub why: &'a str,
    pub created_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DecisionRow {
    pub id: i64,
    pub thread_id: String,
    pub round_id: Option<i64>,
    pub turn_number: u32,
    pub goal_version: u32,
    pub kind: String,
    pub question: String,
    pub options: Vec<DecisionOption>,
    pub recommended: Option<usize>,
    pub why: String,
    pub status: String,
    pub chosen: Option<usize>,
    pub follow: String,
    pub created_ms: i64,
    pub decided_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobRow {
    pub id: i64,
    pub thread_id: String,
    pub kind: String,
    pub payload: Value,
    pub status: String,
    pub created_ms: i64,
}

/// A line for the chat, with the short form used when several are merged into one.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Notice {
    pub text: String,
    pub short: String,
}

impl Notice {
    pub fn new(text: impl Into<String>, short: impl Into<String>) -> Notice {
        Notice { text: text.into(), short: short.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SeatUsage {
    pub seat: Seat,
    pub tokens: u64,
    pub cost_usd: f64,
    pub calls: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ThreadSummary {
    pub thread_id: String,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub last_event_ms: i64,
    pub cost_usd: f64,
    pub paused: bool,
}

fn origin_str(o: ThreadOrigin) -> &'static str {
    match o {
        ThreadOrigin::Interactive => "interactive",
        ThreadOrigin::SubAgent => "sub_agent",
        ThreadOrigin::Exec => "exec",
        ThreadOrigin::Unknown => "unknown",
    }
}

fn parse_origin(s: &str) -> ThreadOrigin {
    match s {
        "interactive" => ThreadOrigin::Interactive,
        "sub_agent" => ThreadOrigin::SubAgent,
        "exec" => ThreadOrigin::Exec,
        _ => ThreadOrigin::Unknown,
    }
}

fn turn_status_str(s: TurnStatus) -> &'static str {
    match s {
        TurnStatus::InProgress => "in_progress",
        TurnStatus::Completed => "completed",
        TurnStatus::Interrupted => "interrupted",
        TurnStatus::Failed => "failed",
    }
}

fn parse_turn_status(s: &str) -> TurnStatus {
    match s {
        "in_progress" => TurnStatus::InProgress,
        "interrupted" => TurnStatus::Interrupted,
        "failed" => TurnStatus::Failed,
        _ => TurnStatus::Completed,
    }
}

fn seats_str(seats: &[Seat]) -> String {
    let mut sorted: Vec<Seat> = seats.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    sorted.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(",")
}

fn parse_seats(s: &str) -> Vec<Seat> {
    s.split(',').filter_map(|p| p.trim().parse().ok()).collect()
}

fn json_or_default<T: DeserializeOwned + Default>(text: &str) -> T {
    serde_json::from_str(text).unwrap_or_default()
}

pub(crate) const THREAD_COLUMNS: &str = "thread_id, session_id, cwd, title, origin, parent_thread_id, forked_from, codex_home, first_seen_ms, \
     last_event_ms, paused, send_from_turn, state_json, version, turns_seen, last_review_turn, relay_notified, extra_json";

pub(crate) fn thread_from_row(r: &Row<'_>) -> rusqlite::Result<ThreadRow> {
    Ok(ThreadRow {
        thread_id: r.get(0)?,
        session_id: r.get(1)?,
        cwd: r.get(2)?,
        title: r.get(3)?,
        origin: parse_origin(&r.get::<_, String>(4)?),
        parent_thread_id: r.get(5)?,
        forked_from: r.get(6)?,
        codex_home: r.get(7)?,
        first_seen_ms: r.get(8)?,
        last_event_ms: r.get(9)?,
        paused: r.get::<_, i64>(10)? != 0,
        send_from_turn: r.get::<_, Option<i64>>(11)?.map(|n| n as u32),
        state: json_or_default(&r.get::<_, String>(12)?),
        version: r.get(13)?,
        turns_seen: r.get::<_, i64>(14)? as u32,
        last_review_turn: r.get::<_, i64>(15)? as u32,
        relay_notified: r.get::<_, i64>(16)? != 0,
        extra: json_or_default(&r.get::<_, String>(17)?),
    })
}

const TURN_COLUMNS: &str =
    "thread_id, turn_id, number, status, started_ms, completed_ms, goal_version, check_status, check_error, checked_ms, fingerprint, merged_json";

fn turn_from_row(r: &Row<'_>) -> rusqlite::Result<TurnRow> {
    Ok(TurnRow {
        thread_id: r.get(0)?,
        turn_id: r.get(1)?,
        number: r.get::<_, i64>(2)? as u32,
        status: parse_turn_status(&r.get::<_, String>(3)?),
        started_ms: r.get(4)?,
        completed_ms: r.get(5)?,
        goal_version: r.get::<_, i64>(6)? as u32,
        check_status: r.get(7)?,
        check_error: r.get(8)?,
        checked_ms: r.get(9)?,
        fingerprint: r.get(10)?,
        merged: r.get::<_, Option<String>>(11)?.and_then(|t| serde_json::from_str(&t).ok()),
    })
}

const ROUND_COLUMNS: &str = "id, thread_id, kind, trigger, turn_number, goal_version, status, summary, question, detail_json, created_ms, finished_ms";

fn round_from_row(r: &Row<'_>) -> rusqlite::Result<RoundRow> {
    Ok(RoundRow {
        id: r.get(0)?,
        thread_id: r.get(1)?,
        kind: r.get(2)?,
        trigger: r.get(3)?,
        turn_number: r.get::<_, i64>(4)? as u32,
        goal_version: r.get::<_, i64>(5)? as u32,
        status: r.get(6)?,
        summary: r.get(7)?,
        question: r.get(8)?,
        detail: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or(Value::Null),
        created_ms: r.get(10)?,
        finished_ms: r.get(11)?,
    })
}

const CALL_COLUMNS: &str = "id, thread_id, round_id, kind, seat, model, turn_number, goal_version, ok, error, output_json, created_ms, duration_ms, \
     input_tokens, output_tokens, cached_tokens, cost_usd";

fn call_from_row(r: &Row<'_>) -> rusqlite::Result<CallRow> {
    Ok(CallRow {
        id: r.get(0)?,
        thread_id: r.get(1)?,
        round_id: r.get(2)?,
        kind: r.get(3)?,
        seat: r.get::<_, i64>(4)? as Seat,
        model: r.get(5)?,
        turn_number: r.get::<_, i64>(6)? as u32,
        goal_version: r.get::<_, i64>(7)? as u32,
        ok: r.get::<_, i64>(8)? != 0,
        error: r.get(9)?,
        output: r.get::<_, Option<String>>(10)?.and_then(|t| serde_json::from_str(&t).ok()),
        created_ms: r.get(11)?,
        duration_ms: r.get(12)?,
        input_tokens: r.get::<_, i64>(13)? as u64,
        output_tokens: r.get::<_, i64>(14)? as u64,
        cached_tokens: r.get::<_, i64>(15)? as u64,
        cost_usd: r.get(16)?,
    })
}

const ADVICE_COLUMNS: &str = "id, thread_id, kind, turn_number, goal_version, round_id, text, done_when, basis, seats, state, created_ms, delivered_ms";

fn advice_from_row(r: &Row<'_>) -> rusqlite::Result<AdviceRow> {
    Ok(AdviceRow {
        id: r.get(0)?,
        thread_id: r.get(1)?,
        kind: r.get(2)?,
        turn_number: r.get::<_, i64>(3)? as u32,
        goal_version: r.get::<_, i64>(4)? as u32,
        round_id: r.get(5)?,
        text: r.get(6)?,
        done_when: r.get(7)?,
        basis: r.get(8)?,
        seats: parse_seats(&r.get::<_, String>(9)?),
        state: r.get(10)?,
        created_ms: r.get(11)?,
        delivered_ms: r.get(12)?,
    })
}

const DECISION_COLUMNS: &str =
    "id, thread_id, round_id, turn_number, goal_version, kind, question, options_json, recommended, why, status, chosen, follow, created_ms, decided_ms";

fn decision_from_row(r: &Row<'_>) -> rusqlite::Result<DecisionRow> {
    Ok(DecisionRow {
        id: r.get(0)?,
        thread_id: r.get(1)?,
        round_id: r.get(2)?,
        turn_number: r.get::<_, i64>(3)? as u32,
        goal_version: r.get::<_, i64>(4)? as u32,
        kind: r.get(5)?,
        question: r.get(6)?,
        options: json_or_default(&r.get::<_, String>(7)?),
        recommended: r.get::<_, Option<i64>>(8)?.map(|n| n as usize),
        why: r.get(9)?,
        status: r.get(10)?,
        chosen: r.get::<_, Option<i64>>(11)?.map(|n| n as usize),
        follow: r.get(12)?,
        created_ms: r.get(13)?,
        decided_ms: r.get(14)?,
    })
}

impl Store {
    /// Open (creating if needed) the database at `path` and bring its schema up to date.
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        Self::prepare(conn, true)
    }

    pub fn open_in_memory() -> Result<Store> {
        Self::prepare(Connection::open_in_memory()?, false)
    }

    fn prepare(mut conn: Connection, on_disk: bool) -> Result<Store> {
        conn.busy_timeout(Duration::from_secs(5))?;
        if on_disk {
            // WAL lets `doctor` and the key window read while the worker writes.
            conn.pragma_update(None, "journal_mode", "WAL")?;
            conn.pragma_update(None, "synchronous", "NORMAL")?;
        }
        schema::migrate(&mut conn)?;
        Ok(Store { conn: Mutex::new(conn) })
    }

    pub(crate) fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn schema_version(&self) -> Result<i64> {
        Ok(self.conn().query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    // ---- settings and small values ---------------------------------------------------------

    pub fn get_value<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let text: Option<String> = self.conn().query_row("SELECT value FROM setting WHERE key = ?1", [key], |r| r.get(0)).optional()?;
        Ok(match text {
            Some(t) => Some(serde_json::from_str(&t)?),
            None => None,
        })
    }

    pub fn set_value<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        let text = serde_json::to_string(value)?;
        self.conn().execute("INSERT INTO setting (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value", params![key, text])?;
        Ok(())
    }

    pub fn settings(&self) -> Result<Settings> {
        Ok(self.get_value::<Settings>("settings")?.unwrap_or_default())
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        self.set_value("settings", settings)
    }

    pub fn log_consent(&self, at_ms: i64, what: &str) -> Result<()> {
        self.conn().execute("INSERT INTO consent_log (at_ms, what) VALUES (?1, ?2)", params![at_ms, what])?;
        Ok(())
    }

    // ---- threads ---------------------------------------------------------------------------

    /// Register a thread on its first event, or refresh what an event tells about it.
    /// Returns the row and whether it was created by this call.
    pub fn touch_thread(&self, seed: &ThreadSeed<'_>) -> Result<(ThreadRow, bool)> {
        let mut conn = self.conn();
        let conn = conn.transaction()?;
        let created = conn.execute(
            "INSERT INTO thread (thread_id, session_id, cwd, codex_home, first_seen_ms, last_event_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT (thread_id) DO NOTHING",
            params![seed.thread_id, seed.session_id, seed.cwd, seed.codex_home, seed.now_ms],
        )? == 1;
        if created {
            Self::take_up_again(&conn, seed.thread_id)?;
        } else {
            conn.execute(
                "UPDATE thread SET last_event_ms = MAX(last_event_ms, ?2), session_id = COALESCE(?3, session_id), cwd = COALESCE(?4, cwd),
                        codex_home = COALESCE(?5, codex_home)
                 WHERE thread_id = ?1",
                params![seed.thread_id, seed.now_ms, seed.session_id, seed.cwd, seed.codex_home],
            )?;
        }
        let row = conn.query_row(&format!("SELECT {THREAD_COLUMNS} FROM thread WHERE thread_id = ?1"), [seed.thread_id], thread_from_row)?;
        conn.commit()?;
        Ok((row, created))
    }

    pub fn thread(&self, thread_id: &str) -> Result<Option<ThreadRow>> {
        Ok(self.conn().query_row(&format!("SELECT {THREAD_COLUMNS} FROM thread WHERE thread_id = ?1"), [thread_id], thread_from_row).optional()?)
    }

    pub fn set_thread_meta(&self, thread_id: &str, meta: &ThreadMeta<'_>) -> Result<()> {
        self.conn().execute(
            "UPDATE thread SET title = COALESCE(?2, title), cwd = COALESCE(?3, cwd), origin = ?4, parent_thread_id = COALESCE(?5, parent_thread_id),
                    forked_from = COALESCE(?6, forked_from), turns_seen = COALESCE(?7, turns_seen)
             WHERE thread_id = ?1",
            params![thread_id, meta.title, meta.cwd, origin_str(meta.origin), meta.parent_thread_id, meta.forked_from, meta.turns_seen],
        )?;
        Ok(())
    }

    /// Set the first turn that may be sent to reviewers. `None` forbids sending anything.
    pub fn set_send_from_turn(&self, thread_id: &str, turn: Option<u32>) -> Result<()> {
        self.conn().execute("UPDATE thread SET send_from_turn = ?2, version = version + 1 WHERE thread_id = ?1", params![thread_id, turn])?;
        Ok(())
    }

    pub fn save_state(&self, thread_id: &str, state: &TaskState) -> Result<()> {
        let text = serde_json::to_string(state)?;
        self.conn().execute("UPDATE thread SET state_json = ?2, version = version + 1 WHERE thread_id = ?1", params![thread_id, text])?;
        Ok(())
    }

    pub fn save_extra(&self, thread_id: &str, extra: &ThreadExtra) -> Result<()> {
        let text = serde_json::to_string(extra)?;
        self.conn().execute("UPDATE thread SET extra_json = ?2, version = version + 1 WHERE thread_id = ?1", params![thread_id, text])?;
        Ok(())
    }

    /// Change a thread's facts in one step. Events, the panel and the thread's worker all write
    /// them; read-then-write in two steps would let one overwrite another. Returns the facts as
    /// they are afterwards, `None` for an unknown thread.
    pub fn update_extra(&self, thread_id: &str, change: impl FnOnce(&mut ThreadExtra)) -> Result<Option<ThreadExtra>> {
        let conn = self.conn();
        let Some(text) = conn.query_row("SELECT extra_json FROM thread WHERE thread_id = ?1", [thread_id], |r| r.get::<_, String>(0)).optional()? else {
            return Ok(None);
        };
        let before: ThreadExtra = serde_json::from_str(&text).unwrap_or_default();
        let mut after = before.clone();
        change(&mut after);
        if after != before {
            conn.execute("UPDATE thread SET extra_json = ?2, version = version + 1 WHERE thread_id = ?1", params![thread_id, serde_json::to_string(&after)?])?;
        }
        Ok(Some(after))
    }

    /// Change a thread's task state in one step, for the same reason. The closure's result is
    /// handed back with the state as it is afterwards.
    pub fn update_state<R>(&self, thread_id: &str, change: impl FnOnce(&mut TaskState) -> R) -> Result<Option<(TaskState, R)>> {
        let conn = self.conn();
        let Some(text) = conn.query_row("SELECT state_json FROM thread WHERE thread_id = ?1", [thread_id], |r| r.get::<_, String>(0)).optional()? else {
            return Ok(None);
        };
        let before: TaskState = serde_json::from_str(&text).unwrap_or_default();
        let mut after = before.clone();
        let result = change(&mut after);
        if after != before {
            conn.execute("UPDATE thread SET state_json = ?2, version = version + 1 WHERE thread_id = ?1", params![thread_id, serde_json::to_string(&after)?])?;
        }
        Ok(Some((after, result)))
    }

    pub fn set_last_review_turn(&self, thread_id: &str, turn: u32) -> Result<()> {
        self.conn().execute("UPDATE thread SET last_review_turn = ?2 WHERE thread_id = ?1", params![thread_id, turn])?;
        Ok(())
    }

    pub fn set_relay_notified(&self, thread_id: &str) -> Result<()> {
        self.conn().execute("UPDATE thread SET relay_notified = 1 WHERE thread_id = ?1", [thread_id])?;
        Ok(())
    }

    /// Tell the panel that something about this thread changed.
    pub fn bump(&self, thread_id: &str) -> Result<()> {
        self.conn().execute("UPDATE thread SET version = version + 1 WHERE thread_id = ?1", [thread_id])?;
        Ok(())
    }

    pub fn thread_version(&self, thread_id: &str) -> Result<i64> {
        Ok(self.conn().query_row("SELECT version FROM thread WHERE thread_id = ?1", [thread_id], |r| r.get(0)).optional()?.unwrap_or(-1))
    }

    pub fn thread_count(&self) -> Result<u64> {
        Ok(self.conn().query_row("SELECT COUNT(*) FROM thread", [], |r| r.get::<_, i64>(0))? as u64)
    }

    /// Threads with a parent are sub-agents and never listed.
    pub fn recent_threads(&self, limit: u32) -> Result<Vec<ThreadSummary>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT t.thread_id, t.title, t.cwd, t.last_event_ms, t.paused, COALESCE((SELECT SUM(cost_usd) FROM call c WHERE c.thread_id = t.thread_id), 0)
             FROM thread t WHERE t.parent_thread_id IS NULL AND t.origin != 'sub_agent' ORDER BY t.last_event_ms DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit], |r| {
            Ok(ThreadSummary {
                thread_id: r.get(0)?,
                title: r.get(1)?,
                cwd: r.get(2)?,
                last_event_ms: r.get(3)?,
                paused: r.get::<_, i64>(4)? != 0,
                cost_usd: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Thread ids that had an event at or after `since_ms`.
    pub fn threads_active_since(&self, since_ms: i64) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT thread_id FROM thread WHERE last_event_ms >= ?1 ORDER BY last_event_ms DESC")?;
        let rows = stmt.query_map([since_ms], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ---- events ----------------------------------------------------------------------------

    pub fn add_event(&self, thread_id: &str, name: &str, turn_id: Option<&str>, received_ms: i64, delivery: &str, detail: &Value) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO event (thread_id, name, turn_id, received_ms, delivery, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![thread_id, name, turn_id, received_ms, delivery, detail.to_string()],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn events(&self, thread_id: &str, limit: u32) -> Result<Vec<EventRow>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT id, thread_id, name, turn_id, received_ms, delivery, detail FROM event WHERE thread_id = ?1 ORDER BY id DESC LIMIT ?2")?;
        let rows = stmt.query_map(params![thread_id, limit], |r| {
            Ok(EventRow {
                id: r.get(0)?,
                thread_id: r.get(1)?,
                name: r.get(2)?,
                turn_id: r.get(3)?,
                received_ms: r.get(4)?,
                delivery: r.get(5)?,
                detail: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or(Value::Null),
            })
        })?;
        let mut events = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        events.reverse();
        Ok(events)
    }

    pub fn last_event_ms(&self) -> Result<Option<i64>> {
        Ok(self.conn().query_row("SELECT MAX(received_ms) FROM event", [], |r| r.get(0))?)
    }

    pub fn was_compacted(&self, thread_id: &str, turn_id: &str) -> Result<bool> {
        Ok(self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM event WHERE thread_id = ?1 AND turn_id = ?2 AND name = 'PostCompact')",
            params![thread_id, turn_id],
            |r| r.get(0),
        )?)
    }

    pub fn event_count(&self, thread_id: &str) -> Result<u64> {
        Ok(self.conn().query_row("SELECT COUNT(*) FROM event WHERE thread_id = ?1", [thread_id], |r| r.get::<_, i64>(0))? as u64)
    }

    // ---- turns -----------------------------------------------------------------------------

    /// Record a turn seen in the history. An existing row keeps its check result.
    pub fn upsert_turn(
        &self,
        thread_id: &str,
        turn_id: &str,
        number: u32,
        status: TurnStatus,
        started_ms: Option<i64>,
        completed_ms: Option<i64>,
    ) -> Result<()> {
        let mut conn = self.conn();
        let values = params![thread_id, turn_id, number, turn_status_str(status), started_ms, completed_ms];
        let updated = conn
            .prepare_cached(
                "UPDATE turn SET number = ?3, status = ?4, started_ms = COALESCE(?5, started_ms), completed_ms = COALESCE(?6, completed_ms)
             WHERE thread_id = ?1 AND turn_id = ?2",
            )?
            .execute(values)?;
        if updated != 0 {
            return Ok(());
        }
        // The replacement can be visible before the next full history read removes its
        // predecessor. Host timestamps are optional and too coarse to order these edits.
        let tx = conn.transaction()?;
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM turn WHERE thread_id = ?1 AND number = ?2)", params![thread_id, number], |r| r.get(0))? {
            Self::withdraw_relays(&tx, thread_id, number, &[turn_id], 0)?;
            Self::retire_from(&tx, thread_id, number)?;
        }
        tx.execute("INSERT INTO turn (thread_id, turn_id, number, status, started_ms, completed_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", values)?;
        tx.commit()?;
        Ok(())
    }

    pub fn turn(&self, thread_id: &str, turn_id: &str) -> Result<Option<TurnRow>> {
        Ok(self
            .conn()
            .query_row(&format!("SELECT {TURN_COLUMNS} FROM turn WHERE thread_id = ?1 AND turn_id = ?2"), params![thread_id, turn_id], turn_from_row)
            .optional()?)
    }

    /// For an edited turn the last row of its number is the one `turn_by_number` would return.
    pub fn turns(&self, thread_id: &str) -> Result<Vec<TurnRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("SELECT {TURN_COLUMNS} FROM turn WHERE thread_id = ?1 ORDER BY number, rowid"))?;
        let rows = stmt.query_map([thread_id], turn_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn turn_by_number(&self, thread_id: &str, number: u32) -> Result<Option<TurnRow>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {TURN_COLUMNS} FROM turn WHERE thread_id = ?1 AND number = ?2 ORDER BY rowid DESC LIMIT 1"),
                params![thread_id, number],
                turn_from_row,
            )
            .optional()?)
    }

    /// The host drops attached context along with the message that carried it, so what a relay
    /// said is due again once that message is gone. The number of a relay can be a guess made
    /// while the history was slow: it never says which turns are gone.
    /// `shown`: how many turns a history without that message already has.
    fn withdraw_relays(conn: &Connection, thread_id: &str, first: u32, keep: &[&str], shown: usize) -> Result<()> {
        let gone = {
            let mut stmt = conn.prepare_cached(
                "SELECT id FROM round WHERE thread_id = ?1 AND kind = 'relay' AND detail_json ->> 'superseded' IS NOT 1
                 AND (turn_number >= ?2 OR (detail_json ->> 'turn_id' IS NOT NULL AND turn_number <= ?4))
                 AND COALESCE(detail_json ->> 'turn_id', '') NOT IN (SELECT value FROM json_each(?3))
                 AND COALESCE(detail_json ->> 'turn_id', '') != (SELECT COALESCE(extra_json ->> 'active_turn', '-') FROM thread WHERE thread_id = ?1)",
            )?;
            let rows = stmt.query_map(params![thread_id, first, serde_json::to_string(keep)?, shown as i64], |r| r.get::<_, i64>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if gone.is_empty() {
            return Ok(());
        }
        let gone = serde_json::to_string(&gone)?;
        conn.execute(
            // Not what has been replaced since, nor (0.5.0 retired nothing) what was said about a
            // message that had itself been edited: its turn began after the advice. A later turn
            // replaces what was said about an earlier one, whichever answer came in last. A review
            // that was merged again, or a turn that was checked again, replaced its own.
            "UPDATE advice SET state = 'new', delivered_ms = NULL WHERE thread_id = ?1 AND state = 'relayed' AND turn_number < ?3 AND id IN (
                 SELECT a.value FROM round r, json_each(r.detail_json, '$.advice_ids') a WHERE r.id IN (SELECT value FROM json_each(?2)))
             AND NOT EXISTS (
                 SELECT 1 FROM round b WHERE b.thread_id = ?1 AND b.kind = 'review' AND b.turn_number < ?3
                     AND ((b.goal_version, b.turn_number, b.finished_ms) > (advice.goal_version, advice.turn_number, advice.created_ms)
                         OR ((b.goal_version, b.turn_number, b.finished_ms) = (advice.goal_version, advice.turn_number, advice.created_ms)
                             AND b.id IS NOT advice.round_id))
                     AND b.status IN ('done', 'partial', 'synthesis_failed') AND b.detail_json ->> 'superseded' IS NOT 1)
             AND NOT (kind = 'next_step' AND EXISTS (
                 SELECT 1 FROM turn c WHERE c.thread_id = ?1 AND c.number < ?3 AND c.check_status = 'done'
                     AND (c.goal_version, c.number, c.checked_ms) > (advice.goal_version, advice.turn_number, advice.created_ms)))
             AND NOT EXISTS (
                 SELECT 1 FROM turn t WHERE t.thread_id = ?1 AND t.number = advice.turn_number AND t.started_ms > advice.created_ms)",
            params![thread_id, gone, first],
        )?;
        // The rest has been replaced, but it is no longer in the conversation either: it is due
        // again when a later edit discards what replaced it.
        conn.execute(
            "UPDATE advice SET state = 'superseded', delivered_ms = NULL WHERE thread_id = ?1 AND state = 'relayed' AND turn_number < ?3 AND id IN (
                 SELECT a.value FROM round r, json_each(r.detail_json, '$.advice_ids') a WHERE r.id IN (SELECT value FROM json_each(?2)))",
            params![thread_id, gone, first],
        )?;
        conn.execute(
            "UPDATE round SET detail_json = json_set(detail_json, '$.superseded', json('true')) WHERE id IN (SELECT value FROM json_each(?1))",
            [&gone],
        )?;
        conn.execute(
            "UPDATE thread SET version = version + 1, extra_json = json_set(extra_json,
                '$.relayed_check_turn', COALESCE((SELECT MIN(COALESCE(thread.extra_json ->> 'relayed_check_turn', 0),
                        MAX(MIN(COALESCE(detail_json ->> 'check_turn', turn_number - 1)) - 1, 0))
                    FROM round WHERE id IN (SELECT value FROM json_each(?2)) AND detail_json ->> 'check_turn' IS NOT 0),
                    extra_json ->> 'relayed_check_turn', 0),
                '$.last_relay_round', (SELECT MAX(id) FROM round WHERE thread_id = ?1 AND kind = 'relay'
                    AND status = 'done' AND detail_json ->> 'superseded' IS NOT 1))
             WHERE thread_id = ?1",
            params![thread_id, gone],
        )?;
        Ok(())
    }

    /// Retire the discarded branch in the same transaction as the edit. Keep the review
    /// records and costs for inspection, and leave every choice the user already made alone.
    fn retire_from(conn: &Connection, thread_id: &str, first: u32) -> Result<()> {
        conn.execute(
            "UPDATE round SET detail_json = json_set(detail_json, '$.superseded', json('true'))
             WHERE thread_id = ?1 AND turn_number >= ?2 AND kind IN ('review', 'compare', 'proposal')",
            params![thread_id, first],
        )?;
        // What a review of a kept turn said, never sent because a discarded turn had replaced it.
        conn.execute(
            "UPDATE advice SET state = 'new' WHERE thread_id = ?1 AND state = 'superseded' AND delivered_ms IS NULL AND turn_number BETWEEN ?2 - 2 AND ?2 - 1
             AND goal_version = (SELECT COALESCE(state_json ->> '$.goal.version', 0) FROM thread WHERE thread_id = ?1)
             AND EXISTS (SELECT 1 FROM round r WHERE r.id = advice.round_id AND r.detail_json ->> 'superseded' IS NOT 1)
             AND NOT EXISTS (
                 SELECT 1 FROM round b WHERE b.thread_id = ?1 AND b.kind = 'review' AND b.turn_number < ?2
                     AND ((b.goal_version, b.turn_number, b.finished_ms) > (advice.goal_version, advice.turn_number, advice.created_ms)
                         OR ((b.goal_version, b.turn_number, b.finished_ms) = (advice.goal_version, advice.turn_number, advice.created_ms)
                             AND b.id IS NOT advice.round_id))
                     AND b.status IN ('done', 'partial', 'synthesis_failed') AND b.detail_json ->> 'superseded' IS NOT 1)
             AND NOT (kind = 'next_step' AND EXISTS (
                 SELECT 1 FROM turn c WHERE c.thread_id = ?1 AND c.number < ?2 AND c.check_status = 'done'
                     AND (c.goal_version, c.number, c.checked_ms) > (advice.goal_version, advice.turn_number, advice.created_ms)))
             AND NOT EXISTS (
                 SELECT 1 FROM turn t WHERE t.thread_id = ?1 AND t.number = advice.turn_number AND t.started_ms > advice.created_ms)",
            params![thread_id, first],
        )?;
        conn.execute("UPDATE advice SET state = 'superseded' WHERE thread_id = ?1 AND turn_number >= ?2 AND state != 'superseded'", params![thread_id, first])?;
        conn.execute("UPDATE decision SET status = 'superseded' WHERE thread_id = ?1 AND turn_number >= ?2 AND status = 'pending'", params![thread_id, first])?;
        // Clear per-turn notice keys as well, so they neither announce a discarded
        // question nor suppress a new warning on the same number.
        conn.execute(
            "DELETE FROM notice WHERE thread_id = ?1 AND key IN (
                 SELECT 'direction:' || number FROM turn WHERE thread_id = ?1 AND number >= ?2
                 UNION ALL SELECT 'decision:goal:' || number FROM turn WHERE thread_id = ?1 AND number >= ?2
                 UNION ALL SELECT 'decision:turn:' || number FROM turn WHERE thread_id = ?1 AND number >= ?2
                 UNION ALL SELECT 'decision:round:' || id FROM round WHERE thread_id = ?1 AND turn_number >= ?2
             )",
            params![thread_id, first],
        )?;
        conn.execute(
            "UPDATE thread SET version = version + 1,
                last_review_turn = COALESCE((SELECT MAX(turn_number) FROM round WHERE thread_id = ?1 AND kind IN ('review', 'compare')
                    AND turn_number < ?2 AND status IN ('done', 'partial', 'synthesis_failed') AND detail_json ->> 'superseded' IS NOT 1), 0)
             WHERE thread_id = ?1",
            params![thread_id, first],
        )?;
        Ok(())
    }

    /// Forget turns the history no longer has (a conversation that was rolled back).
    pub fn drop_turns_except(&self, thread_id: &str, keep: &[&str]) -> Result<usize> {
        let mut conn = self.conn();
        let known = {
            let mut stmt = conn.prepare("SELECT turn_id, number FROM turn WHERE thread_id = ?1 ORDER BY number, rowid")?;
            let rows = stmt.query_map([thread_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let kept: std::collections::HashSet<_> = keep.iter().copied().collect();
        let removed: Vec<_> = known.iter().filter(|(id, _)| !kept.contains(id.as_str())).collect();
        // Dropping a shadowed row must not retire results already made for its replacement.
        let first = known.chunk_by(|a, b| a.1 == b.1).filter_map(|edits| edits.last()).find(|(id, _)| !kept.contains(id.as_str())).map(|(_, number)| *number);
        let tx = conn.transaction()?;
        // A busy lane may never have recorded the message that carried a relay. A history that has
        // the newest message is complete, so the guessed number of a relay does not matter then.
        let newest: Option<String> = tx
            .query_row("SELECT turn_id FROM event WHERE thread_id = ?1 AND name = 'UserPromptSubmit' ORDER BY id DESC LIMIT 1", [thread_id], |r| r.get(0))
            .optional()?
            .flatten();
        let shown = if newest.is_some_and(|id| kept.contains(id.as_str())) { u32::MAX as usize } else { keep.len() };
        Self::withdraw_relays(&tx, thread_id, first.unwrap_or(u32::MAX), keep, shown)?;
        if let Some(first) = first {
            Self::retire_from(&tx, thread_id, first)?;
        }
        // 0.5.0 kept the number of a turn that had been rolled back since. No check could pass that.
        tx.execute(
            "UPDATE thread SET extra_json = json_set(extra_json, '$.relayed_check_turn', ?2) WHERE thread_id = ?1 AND extra_json ->> 'relayed_check_turn' > ?2",
            params![thread_id, keep.len() as i64],
        )?;
        // It dropped nothing but the rows of such turns. What was found about them would outrank what
        // is found about the turns that get their numbers next. A question the user has settled, and
        // opened again to change the answer, stays.
        let mut left = tx.execute(
            "UPDATE round SET detail_json = json_set(detail_json, '$.superseded', json('true'))
             WHERE thread_id = ?1 AND turn_number > ?2 AND kind IN ('review', 'compare', 'proposal') AND detail_json ->> 'superseded' IS NOT 1",
            params![thread_id, keep.len() as i64],
        )?;
        left += tx.execute(
            "UPDATE advice SET state = 'superseded' WHERE thread_id = ?1 AND turn_number > ?2 AND state != 'superseded'",
            params![thread_id, keep.len() as i64],
        )?;
        left += tx.execute(
            "UPDATE decision SET status = 'superseded' WHERE thread_id = ?1 AND turn_number > ?2 AND status = 'pending' AND decided_ms IS NULL",
            params![thread_id, keep.len() as i64],
        )?;
        if left > 0 {
            tx.execute("UPDATE thread SET version = version + 1 WHERE thread_id = ?1", [thread_id])?;
        }
        for (turn_id, _) in &removed {
            tx.execute("DELETE FROM turn WHERE thread_id = ?1 AND turn_id = ?2", params![thread_id, turn_id])?;
        }
        tx.commit()?;
        Ok(removed.len())
    }

    /// A check of an earlier edit no longer stands, even if its replacement failed.
    pub fn last_checked_turn(&self, thread_id: &str) -> Result<Option<TurnRow>> {
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {TURN_COLUMNS} FROM turn t WHERE thread_id = ?1 AND check_status = 'done'
                     AND NOT EXISTS (SELECT 1 FROM turn newer WHERE newer.thread_id = t.thread_id AND newer.number = t.number AND newer.rowid > t.rowid)
                     ORDER BY number DESC LIMIT 1"
                ),
                [thread_id],
                turn_from_row,
            )
            .optional()?)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_turn_check(
        &self,
        thread_id: &str,
        turn_id: &str,
        status: &str,
        error: Option<&str>,
        fingerprint: Option<&str>,
        merged: Option<&Value>,
        goal_version: u32,
        now_ms: i64,
    ) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "UPDATE turn SET check_status = ?3, check_error = ?4, fingerprint = COALESCE(?5, fingerprint), merged_json = COALESCE(?6, merged_json),
                    goal_version = CASE WHEN ?3 = 'done' THEN ?7 ELSE goal_version END, checked_ms = ?8
             WHERE thread_id = ?1 AND turn_id = ?2",
            params![thread_id, turn_id, status, error, fingerprint, merged.map(|m| m.to_string()), goal_version, now_ms],
        )?;
        conn.execute("UPDATE thread SET version = version + 1 WHERE thread_id = ?1", [thread_id])?;
        Ok(())
    }

    /// Only a failure on the latest turn can be retried after a credential change.
    pub fn latest_failed_checks(&self) -> Result<Vec<TurnRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TURN_COLUMNS} FROM turn t WHERE check_status = 'failed'
             AND number = (SELECT MAX(number) FROM turn WHERE thread_id = t.thread_id)"
        ))?;
        let rows = stmt.query_map([], turn_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Turns that were passed over for the given reason are due for a check again.
    pub fn requeue_skipped_turns(&self, thread_id: &str, reason: &str) -> Result<usize> {
        let conn = self.conn();
        let changed = conn.execute(
            "UPDATE turn SET check_status = 'none', check_error = NULL WHERE thread_id = ?1 AND check_status = 'skipped' AND check_error = ?2",
            params![thread_id, reason],
        )?;
        if changed > 0 {
            conn.execute("UPDATE thread SET version = version + 1 WHERE thread_id = ?1", [thread_id])?;
        }
        Ok(changed)
    }

    // ---- rounds and calls ------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn add_round(&self, thread_id: &str, kind: &str, trigger: &str, turn_number: u32, goal_version: u32, question: &str, now_ms: i64) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO round (thread_id, kind, trigger, turn_number, goal_version, status, question, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, 'running', ?6, ?7)",
            params![thread_id, kind, trigger, turn_number, goal_version, question, now_ms],
        )?;
        let id = conn.last_insert_rowid();
        conn.execute("UPDATE thread SET version = version + 1 WHERE thread_id = ?1", [thread_id])?;
        Ok(id)
    }

    /// A queued review can start after intake or a restart. Bind it to the input the
    /// models will see, unless the request itself belongs to a discarded branch.
    pub fn start_queued_review(&self, thread_id: &str, id: i64, turn: u32, goal_version: u32) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE round SET turn_number = ?3, goal_version = ?4, status = 'running', finished_ms = NULL
             WHERE thread_id = ?1 AND id = ?2 AND kind = 'review' AND detail_json ->> 'superseded' IS NOT 1",
            params![thread_id, id, turn, goal_version],
        )? != 0)
    }

    pub fn finish_round(&self, round_id: i64, status: &str, summary: &str, detail: &Value, now_ms: i64) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "UPDATE round SET status = ?2, summary = ?3,
                 detail_json = CASE WHEN detail_json ->> 'superseded' THEN json_set(?4, '$.superseded', json('true')) ELSE ?4 END,
                 finished_ms = ?5 WHERE id = ?1",
            params![round_id, status, summary, detail.to_string(), now_ms],
        )?;
        conn.execute("UPDATE thread SET version = version + 1 WHERE thread_id = (SELECT thread_id FROM round WHERE id = ?1)", [round_id])?;
        Ok(())
    }

    pub fn round(&self, round_id: i64) -> Result<Option<RoundRow>> {
        Ok(self.conn().query_row(&format!("SELECT {ROUND_COLUMNS} FROM round WHERE id = ?1"), [round_id], round_from_row).optional()?)
    }

    /// Rounds of a thread, newest first. `before_id` pages backwards.
    pub fn rounds(&self, thread_id: &str, kinds: &[&str], before_id: Option<i64>, limit: u32) -> Result<Vec<RoundRow>> {
        self.round_page(thread_id, kinds, before_id, limit, false)
    }

    /// Discarded rounds remain in the record but must not crowd live reviews out of a page.
    pub fn current_rounds(&self, thread_id: &str, kinds: &[&str], limit: u32) -> Result<Vec<RoundRow>> {
        self.round_page(thread_id, kinds, None, limit, true)
    }

    fn round_page(&self, thread_id: &str, kinds: &[&str], before_id: Option<i64>, limit: u32, current: bool) -> Result<Vec<RoundRow>> {
        let conn = self.conn();
        let kind_list = kinds.iter().map(|k| format!("'{}'", k.replace('\'', ""))).collect::<Vec<_>>().join(",");
        let filter = if current { "AND detail_json ->> 'superseded' IS NOT 1" } else { "" };
        let sql = format!("SELECT {ROUND_COLUMNS} FROM round WHERE thread_id = ?1 AND kind IN ({kind_list}) AND id < ?2 {filter} ORDER BY id DESC LIMIT ?3");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![thread_id, before_id.unwrap_or(i64::MAX), limit], round_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn round_count(&self, thread_id: &str, kinds: &[&str]) -> Result<u64> {
        let kind_list = kinds.iter().map(|k| format!("'{}'", k.replace('\'', ""))).collect::<Vec<_>>().join(",");
        let sql = format!("SELECT COUNT(*) FROM round WHERE thread_id = ?1 AND kind IN ({kind_list})");
        Ok(self.conn().query_row(&sql, [thread_id], |r| r.get::<_, i64>(0))? as u64)
    }

    /// Rounds that were running when the worker stopped can never finish; mark them failed.
    pub fn fail_unfinished_rounds(&self, now_ms: i64) -> Result<usize> {
        Ok(self.conn().execute("UPDATE round SET status = 'failed', finished_ms = ?1 WHERE status = 'running'", [now_ms])?)
    }

    pub fn add_call(&self, call: &NewCall<'_>) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO call (thread_id, round_id, kind, seat, model, turn_number, goal_version, ok, error, output_json, created_ms, duration_ms,
                               input_tokens, output_tokens, cached_tokens, cost_usd)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                call.thread_id,
                call.round_id,
                call.kind,
                call.seat,
                call.model,
                call.turn_number,
                call.goal_version,
                call.ok as i64,
                call.error,
                call.output.map(|o| o.to_string()),
                call.created_ms,
                call.duration_ms,
                call.input_tokens as i64,
                call.output_tokens as i64,
                call.cached_tokens as i64,
                call.cost_usd
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn calls_for_round(&self, round_id: i64) -> Result<Vec<CallRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("SELECT {CALL_COLUMNS} FROM call WHERE round_id = ?1 ORDER BY id"))?;
        let rows = stmt.query_map([round_id], call_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The per-turn checks of one turn (not tied to a round), one per seat, latest attempt each.
    pub fn quick_calls_for_turn(&self, thread_id: &str, turn_number: u32) -> Result<Vec<CallRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {CALL_COLUMNS} FROM call WHERE thread_id = ?1 AND turn_number = ?2 AND kind = 'quick'
               AND id IN (SELECT MAX(id) FROM call WHERE thread_id = ?1 AND turn_number = ?2 AND kind = 'quick' GROUP BY seat)
             ORDER BY seat"
        ))?;
        let rows = stmt.query_map(params![thread_id, turn_number], call_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// When a reviewer model was last asked about this thread.
    pub fn last_call_ms(&self, thread_id: &str) -> Result<Option<i64>> {
        Ok(self.conn().query_row("SELECT MAX(created_ms) FROM call WHERE thread_id = ?1", [thread_id], |r| r.get(0))?)
    }

    // ---- usage -----------------------------------------------------------------------------

    /// Estimated spend of all calls made at or after `since_ms`.
    pub fn spend_since(&self, since_ms: i64) -> Result<f64> {
        Ok(self.conn().query_row("SELECT COALESCE(SUM(cost_usd), 0) FROM call WHERE created_ms >= ?1", [since_ms], |r| r.get(0))?)
    }

    pub fn spend_thread(&self, thread_id: &str) -> Result<f64> {
        Ok(self.conn().query_row("SELECT COALESCE(SUM(cost_usd), 0) FROM call WHERE thread_id = ?1", [thread_id], |r| r.get(0))?)
    }

    pub fn usage_by_seat(&self, thread_id: &str) -> Result<Vec<SeatUsage>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT seat, COALESCE(SUM(input_tokens + output_tokens), 0), COALESCE(SUM(cost_usd), 0), COUNT(*) FROM call WHERE thread_id = ?1 GROUP BY seat ORDER BY seat",
        )?;
        let rows = stmt.query_map([thread_id], |r| {
            Ok(SeatUsage { seat: r.get::<_, i64>(0)? as Seat, tokens: r.get::<_, i64>(1)? as u64, cost_usd: r.get(2)?, calls: r.get::<_, i64>(3)? as u64 })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ---- advice ----------------------------------------------------------------------------

    pub fn add_advice(&self, a: &NewAdvice<'_>) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO advice (thread_id, kind, turn_number, goal_version, round_id, text, done_when, basis, seats, created_ms, state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                a.thread_id,
                a.kind,
                a.turn_number,
                a.goal_version,
                a.round_id,
                a.text,
                a.done_when,
                a.basis,
                seats_str(a.seats),
                a.created_ms,
                if a.superseded { s::ADVICE_SUPERSEDED } else { s::ADVICE_NEW }
            ],
        )?;
        let id = conn.last_insert_rowid();
        conn.execute("UPDATE thread SET version = version + 1 WHERE thread_id = ?1", [a.thread_id])?;
        Ok(id)
    }

    pub fn advice(&self, id: i64) -> Result<Option<AdviceRow>> {
        Ok(self.conn().query_row(&format!("SELECT {ADVICE_COLUMNS} FROM advice WHERE id = ?1"), [id], advice_from_row).optional()?)
    }

    /// A later review retires the earlier conclusion for delivery. After a rollback
    /// the earlier verdict can stand again, without making it new advice. The review of an
    /// earlier turn can come in last: the later turn still counts.
    pub fn last_conclusion(&self, thread_id: &str) -> Result<Option<AdviceRow>> {
        let sql = format!(
            "SELECT {ADVICE_COLUMNS} FROM advice a WHERE thread_id = ?1 AND kind = 'conclusion'
             AND EXISTS (SELECT 1 FROM round r WHERE r.id = a.round_id AND r.detail_json ->> 'superseded' IS NOT 1)
             ORDER BY goal_version DESC, turn_number DESC, id DESC LIMIT 1"
        );
        Ok(self.conn().query_row(&sql, [thread_id], advice_from_row).optional()?)
    }

    /// Advice of a thread that has not been superseded, oldest first.
    pub fn live_advice(&self, thread_id: &str) -> Result<Vec<AdviceRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("SELECT {ADVICE_COLUMNS} FROM advice WHERE thread_id = ?1 AND state != 'superseded' ORDER BY id"))?;
        let rows = stmt.query_map([thread_id], advice_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn set_advice_state(&self, id: i64, state: &str, now_ms: i64) -> Result<()> {
        let conn = self.conn();
        conn.execute("UPDATE advice SET state = ?2, delivered_ms = ?3 WHERE id = ?1 AND state != 'superseded'", params![id, state, now_ms])?;
        conn.execute("UPDATE thread SET version = version + 1 WHERE thread_id = (SELECT thread_id FROM advice WHERE id = ?1)", [id])?;
        Ok(())
    }

    /// Retire undelivered advice of the given kinds, typically because a newer check replaced it.
    pub fn supersede_advice(&self, thread_id: &str, kinds: &[&str]) -> Result<usize> {
        let kind_list = kinds.iter().map(|k| format!("'{}'", k.replace('\'', ""))).collect::<Vec<_>>().join(",");
        let sql = format!("UPDATE advice SET state = 'superseded' WHERE thread_id = ?1 AND state = 'new' AND kind IN ({kind_list})");
        Ok(self.conn().execute(&sql, [thread_id])?)
    }

    // ---- decisions -------------------------------------------------------------------------

    pub fn add_decision(&self, d: &NewDecision<'_>) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO decision (thread_id, round_id, turn_number, goal_version, kind, question, options_json, recommended, why, created_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                d.thread_id,
                d.round_id,
                d.turn_number,
                d.goal_version,
                d.kind,
                d.question,
                serde_json::to_string(d.options)?,
                d.recommended.map(|n| n as i64),
                d.why,
                d.created_ms
            ],
        )?;
        let id = conn.last_insert_rowid();
        conn.execute("UPDATE thread SET version = version + 1 WHERE thread_id = ?1", [d.thread_id])?;
        Ok(id)
    }

    pub fn decision(&self, id: i64) -> Result<Option<DecisionRow>> {
        Ok(self.conn().query_row(&format!("SELECT {DECISION_COLUMNS} FROM decision WHERE id = ?1"), [id], decision_from_row).optional()?)
    }

    /// Decisions of a thread that are still relevant, oldest first.
    pub fn live_decisions(&self, thread_id: &str) -> Result<Vec<DecisionRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("SELECT {DECISION_COLUMNS} FROM decision WHERE thread_id = ?1 AND status != 'superseded' ORDER BY id"))?;
        let rows = stmt.query_map([thread_id], decision_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn set_decision(&self, id: i64, status: &str, chosen: Option<usize>, now_ms: i64) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "UPDATE decision SET status = ?2, chosen = ?3, decided_ms = ?4 WHERE id = ?1 AND status != 'superseded'",
            params![id, status, chosen.map(|n| n as i64), now_ms],
        )?;
        conn.execute("UPDATE thread SET version = version + 1 WHERE thread_id = (SELECT thread_id FROM decision WHERE id = ?1)", [id])?;
        Ok(())
    }

    pub fn set_decision_follow(&self, id: i64, follow: &str) -> Result<()> {
        let conn = self.conn();
        conn.execute("UPDATE decision SET follow = ?2 WHERE id = ?1", params![id, follow])?;
        conn.execute("UPDATE thread SET version = version + 1 WHERE thread_id = (SELECT thread_id FROM decision WHERE id = ?1)", [id])?;
        Ok(())
    }

    /// Retire what was said for an earlier goal and never taken up: undelivered advice and
    /// unanswered questions whose goal version is below `goal_version`.
    pub fn supersede_stale(&self, thread_id: &str, goal_version: u32) -> Result<usize> {
        let conn = self.conn();
        let advice = conn
            .execute("UPDATE advice SET state = 'superseded' WHERE thread_id = ?1 AND state = 'new' AND goal_version < ?2", params![thread_id, goal_version])?;
        let decisions = conn.execute(
            "UPDATE decision SET status = 'superseded' WHERE thread_id = ?1 AND status = 'pending' AND goal_version < ?2",
            params![thread_id, goal_version],
        )?;
        if advice + decisions > 0 {
            conn.execute("UPDATE thread SET version = version + 1 WHERE thread_id = ?1", [thread_id])?;
        }
        Ok(advice + decisions)
    }

    /// Retire decisions nobody answered, typically because the goal changed.
    pub fn supersede_pending_decisions(&self, thread_id: &str) -> Result<usize> {
        Ok(self.conn().execute("UPDATE decision SET status = 'superseded' WHERE thread_id = ?1 AND status = 'pending'", [thread_id])?)
    }

    // ---- notices ---------------------------------------------------------------------------

    /// Queue a line for the chat. Returns false when a notice with this key was queued before:
    /// the same thing is mentioned once.
    pub fn add_notice(&self, thread_id: &str, key: &str, notice: &Notice, now_ms: i64) -> Result<bool> {
        let inserted = self.conn().execute(
            "INSERT INTO notice (thread_id, key, text, short, created_ms) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (thread_id, key) DO NOTHING",
            params![thread_id, key, notice.text, notice.short, now_ms],
        )?;
        Ok(inserted == 1)
    }

    /// Whether a notice with this key was ever queued for the thread.
    pub fn has_notice(&self, thread_id: &str, key: &str) -> Result<bool> {
        Ok(self.conn().query_row("SELECT EXISTS (SELECT 1 FROM notice WHERE thread_id = ?1 AND key = ?2)", params![thread_id, key], |r| r.get::<_, i64>(0))?
            != 0)
    }

    pub fn has_pending_notices(&self, thread_id: &str) -> Result<bool> {
        Ok(self.conn().query_row("SELECT EXISTS (SELECT 1 FROM notice WHERE thread_id = ?1 AND shown_ms IS NULL)", [thread_id], |r| r.get(0))?)
    }

    /// The queued lines that have not been shown, oldest first; they are marked as shown.
    pub fn take_notices(&self, thread_id: &str, now_ms: i64) -> Result<Vec<Notice>> {
        let conn = self.conn();
        let notices = {
            let mut stmt = conn.prepare("SELECT text, short FROM notice WHERE thread_id = ?1 AND shown_ms IS NULL ORDER BY id")?;
            let rows = stmt.query_map([thread_id], |r| Ok(Notice { text: r.get(0)?, short: r.get(1)? }))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if !notices.is_empty() {
            conn.execute("UPDATE notice SET shown_ms = ?2 WHERE thread_id = ?1 AND shown_ms IS NULL", params![thread_id, now_ms])?;
        }
        Ok(notices)
    }

    // ---- jobs ------------------------------------------------------------------------------

    pub fn add_job(&self, thread_id: &str, kind: &str, payload: &Value, now_ms: i64) -> Result<i64> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO job (thread_id, kind, payload, created_ms, updated_ms) VALUES (?1, ?2, ?3, ?4, ?4)",
            params![thread_id, kind, payload.to_string(), now_ms],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// The oldest queued job of a thread.
    pub fn next_job(&self, thread_id: &str) -> Result<Option<JobRow>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, thread_id, kind, payload, status, created_ms FROM job WHERE thread_id = ?1 AND status = 'queued' ORDER BY id LIMIT 1",
                [thread_id],
                |r| {
                    Ok(JobRow {
                        id: r.get(0)?,
                        thread_id: r.get(1)?,
                        kind: r.get(2)?,
                        payload: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or(Value::Null),
                        status: r.get(4)?,
                        created_ms: r.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    /// Take the oldest queued job of a thread and mark it running.
    pub fn take_job(&self, thread_id: &str, now_ms: i64) -> Result<Option<JobRow>> {
        let job = self.next_job(thread_id)?;
        if let Some(job) = &job {
            self.conn().execute("UPDATE job SET status = 'running', updated_ms = ?2 WHERE id = ?1", params![job.id, now_ms])?;
        }
        Ok(job)
    }

    pub fn finish_job(&self, id: i64, ok: bool, now_ms: i64) -> Result<()> {
        self.conn().execute("UPDATE job SET status = ?2, updated_ms = ?3 WHERE id = ?1", params![id, if ok { s::JOB_DONE } else { s::JOB_FAILED }, now_ms])?;
        Ok(())
    }

    /// Jobs that were running when the worker stopped go back to the queue. Returns their threads.
    pub fn requeue_running_jobs(&self, now_ms: i64) -> Result<Vec<String>> {
        let conn = self.conn();
        conn.execute("UPDATE job SET status = 'queued', updated_ms = ?1 WHERE status = 'running'", [now_ms])?;
        let mut stmt = conn.prepare("SELECT DISTINCT thread_id FROM job WHERE status = 'queued'")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Whether anything is waiting for the thread's worker.
    pub fn has_waiting_jobs(&self, thread_id: &str) -> Result<bool> {
        Ok(self.conn().query_row("SELECT EXISTS (SELECT 1 FROM job WHERE thread_id = ?1 AND status = 'queued')", [thread_id], |r| r.get::<_, i64>(0))? != 0)
    }

    /// Not counting one that is being worked on.
    pub fn has_waiting_job(&self, thread_id: &str, kind: &str) -> Result<bool> {
        Ok(self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM job WHERE thread_id = ?1 AND kind = ?2 AND status = 'queued')",
            params![thread_id, kind],
            |r| r.get::<_, i64>(0),
        )? != 0)
    }

    pub fn has_queued_jobs(&self, thread_id: &str, kind: &str) -> Result<bool> {
        Ok(self.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM job WHERE thread_id = ?1 AND kind = ?2 AND status IN ('queued', 'running'))",
            params![thread_id, kind],
            |r| r.get::<_, i64>(0),
        )? != 0)
    }

    /// Size of the database file in bytes, for `doctor`.
    pub fn size_bytes(&self) -> Result<u64> {
        let conn = self.conn();
        let pages: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        let page_size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        Ok((pages * page_size) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use collab_core::state::{GoalChange, Role, StateUpdate};
    use serde_json::json;

    fn seed(id: &str, now: i64) -> ThreadSeed<'_> {
        ThreadSeed { thread_id: id, session_id: Some("sess"), cwd: Some("/work"), codex_home: None, now_ms: now }
    }

    #[test]
    fn opening_twice_keeps_data_and_schema_version() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("sub").join("collaborator.db");
        {
            let store = Store::open(&path).unwrap();
            assert_eq!(store.schema_version().unwrap(), schema::MIGRATIONS.len() as i64);
            store.touch_thread(&seed("t1", 10)).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.thread_count().unwrap(), 1);
        assert!(store.size_bytes().unwrap() > 0);
    }

    /// 0.5.0 told by a turn's number where sending starts, and let a fork send what its source kept.
    #[test]
    fn what_0_5_0_kept_back_stays_back() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("c.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(schema::MIGRATIONS[0]).unwrap();
        old.pragma_update(None, "user_version", 1).unwrap();
        for (id, paused, from, extra, source) in [
            ("whole", 0, Some(1), "{}", None),
            ("later", 0, Some(4), "{\"lang\":\"zh\"}", None),
            ("known", 0, Some(2), "{}", None),
            ("resumed", 0, None, "{\"from_next_read\":true}", None),
            ("paused", 1, Some(1), "{}", None),
            ("new", 0, None, "{}", None),
            ("fork", 0, Some(1), "{}", Some("later")),
            ("fork of the fork", 0, Some(1), "{}", Some("fork")),
            ("fork of the paused", 0, Some(1), "{}", Some("paused")),
            ("resumed fork", 0, Some(3), "{}", Some("later")),
            ("fork of the whole", 0, Some(1), "{}", Some("whole")),
            ("excluded", 0, Some(1), "{}", None),
            ("fork of the excluded", 0, Some(1), "{}", Some("excluded")),
            ("its fork", 0, Some(1), "{}", Some("fork of the excluded")),
            ("its resumed fork", 0, Some(3), "{}", Some("its fork")),
        ] {
            let sql = "INSERT INTO thread (thread_id, first_seen_ms, last_event_ms, paused, send_from_turn, extra_json, forked_from, cwd) VALUES (?1, 50, 90, ?2, ?3, ?4, ?5, ?6)";
            let cwd = if id == "excluded" { "/work/private/a" } else { "/work/orders" };
            old.execute(sql, params![id, paused, from, extra, source, cwd]).unwrap();
        }
        let settings = Settings { excluded_dirs: vec!["/work/private".into()], ..Settings::default() };
        old.execute("INSERT INTO setting (key, value) VALUES ('settings', ?1)", [serde_json::to_string(&settings).unwrap()]).unwrap();
        // Something was added to the second turn while it ran.
        for (turn, number, at) in [("a", 1, 60), ("b", 2, 70), ("b", 2, 75), ("c", 3, 80)] {
            old.execute("INSERT OR IGNORE INTO turn (thread_id, turn_id, number, status) VALUES ('known', ?1, ?2, 'completed')", params![turn, number])
                .unwrap();
            let sql = "INSERT INTO event (thread_id, name, turn_id, received_ms, delivery) VALUES ('known', 'UserPromptSubmit', ?1, ?2, '')";
            old.execute(sql, params![turn, at]).unwrap();
        }
        drop(old);
        let store = Store::open(&path).unwrap();
        for (id, until) in [
            ("whole", 0),
            ("later", 91),
            ("known", 70),
            ("resumed", 91),
            ("paused", 0),
            ("new", 0),
            ("fork", 50),
            ("fork of the fork", 50),
            ("fork of the paused", 50),
            ("resumed fork", 91),
            ("fork of the whole", 0),
            ("excluded", 0),
            ("fork of the excluded", 50),
            ("its fork", 50),
            ("its resumed fork", 91),
        ] {
            let extra = store.thread(id).unwrap().unwrap().extra;
            assert_eq!((extra.sent_from_ms(), extra.agreed), (until, id == "resumed"), "{id}");
        }
        assert_eq!(store.thread("later").unwrap().unwrap().extra.lang.as_deref(), Some("zh"));
    }

    #[test]
    fn a_database_from_a_newer_version_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("c.db");
        drop(Store::open(&path).unwrap());
        Connection::open(&path).unwrap().pragma_update(None, "user_version", 999).unwrap();
        assert!(matches!(Store::open(&path), Err(crate::StoreError::TooNew { found: 999, .. })));
    }

    #[test]
    fn settings_default_then_round_trip() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.settings().unwrap(), Settings::default());
        let s = Settings { auto_gate: true, daily_budget_usd: Some(2.0), ..Settings::default() };
        store.save_settings(&s).unwrap();
        assert_eq!(store.settings().unwrap(), s);
        assert_eq!(store.get_value::<String>("missing").unwrap(), None);
    }

    #[test]
    fn touching_a_thread_creates_once_and_keeps_known_facts() {
        let store = Store::open_in_memory().unwrap();
        let (row, created) = store.touch_thread(&seed("t1", 100)).unwrap();
        assert!(created);
        assert_eq!((row.first_seen_ms, row.last_event_ms, row.version), (100, 100, 0));
        assert_eq!(row.send_from_turn, None);
        let (row, created) = store.touch_thread(&ThreadSeed { thread_id: "t1", now_ms: 250, ..Default::default() }).unwrap();
        assert!(!created);
        assert_eq!((row.first_seen_ms, row.last_event_ms), (100, 250));
        assert_eq!(row.cwd.as_deref(), Some("/work"), "a later event without cwd does not erase it");
        // An event that arrives late does not move the clock backwards.
        let (row, _) = store.touch_thread(&seed("t1", 50)).unwrap();
        assert_eq!(row.last_event_ms, 250);
    }

    #[test]
    fn state_and_extra_round_trip_and_bump_the_version() {
        let store = Store::open_in_memory().unwrap();
        store.touch_thread(&seed("t1", 1)).unwrap();
        let mut state = TaskState::default();
        state.apply(&StateUpdate { goal_change: GoalChange::None, goal_text: "目标".into(), ..Default::default() }, 1, Role::Primary);
        store.save_state("t1", &state).unwrap();
        let extra = ThreadExtra { gate_blocks_ms: vec![5], goal_changed_turn: Some(3), ..Default::default() };
        store.save_extra("t1", &extra).unwrap();
        store.set_send_from_turn("t1", Some(4)).unwrap();
        let row = store.thread("t1").unwrap().unwrap();
        assert_eq!(row.state, state);
        assert_eq!(row.extra, extra);
        assert_eq!(row.send_from_turn, Some(4));
        assert_eq!(row.version, 3);
        assert_eq!(store.thread_version("t1").unwrap(), 3);
        assert_eq!(store.thread_version("nope").unwrap(), -1);
    }

    #[test]
    fn turns_keep_their_check_when_seen_again() {
        let store = Store::open_in_memory().unwrap();
        store.touch_thread(&seed("t1", 1)).unwrap();
        store.upsert_turn("t1", "a", 1, TurnStatus::InProgress, Some(10), None).unwrap();
        store.set_turn_check("t1", "a", s::CHECK_DONE, None, Some("fp"), Some(&json!({ "verdict": "on_track" })), 1, 20).unwrap();
        store.upsert_turn("t1", "a", 1, TurnStatus::Completed, None, Some(30)).unwrap();
        let t = store.turn("t1", "a").unwrap().unwrap();
        assert_eq!(t.status, TurnStatus::Completed);
        assert_eq!((t.started_ms, t.completed_ms), (Some(10), Some(30)));
        assert_eq!(t.check_status, s::CHECK_DONE);
        assert_eq!(t.fingerprint.as_deref(), Some("fp"));
        assert_eq!(t.merged.unwrap()["verdict"], "on_track");
        store.upsert_turn("t1", "b", 2, TurnStatus::Completed, None, None).unwrap();
        assert_eq!(store.turns("t1").unwrap().iter().map(|t| t.number).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(store.last_checked_turn("t1").unwrap().unwrap().turn_id, "a");
    }

    #[test]
    fn an_unreadable_check_leaves_the_other_turns_available() {
        let store = Store::open_in_memory().unwrap();
        store.touch_thread(&seed("t1", 1)).unwrap();
        store.upsert_turn("t1", "a", 1, TurnStatus::Completed, None, None).unwrap();
        store.upsert_turn("t1", "b", 2, TurnStatus::Completed, None, None).unwrap();
        store.conn().execute("UPDATE turn SET merged_json = '{', check_status = 'done' WHERE turn_id = 'a'", []).unwrap();
        let rows = store.turns("t1").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].merged, None);
        assert_eq!(rows[1].turn_id, "b");
    }

    #[test]
    fn calls_feed_usage_and_quick_lookup_returns_the_latest_per_seat() {
        let store = Store::open_in_memory().unwrap();
        store.touch_thread(&seed("t1", 1)).unwrap();
        let call = |seat, ok, cost, at| NewCall {
            thread_id: "t1",
            kind: "quick",
            seat,
            model: "m",
            turn_number: 3,
            goal_version: 1,
            ok,
            created_ms: at,
            input_tokens: 100,
            output_tokens: 20,
            cost_usd: cost,
            ..Default::default()
        };
        store.add_call(&call(1, false, 0.0, 10)).unwrap();
        store.add_call(&call(1, true, 0.01, 20)).unwrap();
        store.add_call(&call(2, true, 0.02, 30)).unwrap();
        let quick = store.quick_calls_for_turn("t1", 3).unwrap();
        assert_eq!(quick.iter().map(|c| (c.seat, c.ok)).collect::<Vec<_>>(), [(1, true), (2, true)]);
        assert!((store.spend_thread("t1").unwrap() - 0.03).abs() < 1e-9);
        assert!((store.spend_since(25).unwrap() - 0.02).abs() < 1e-9);
        let usage = store.usage_by_seat("t1").unwrap();
        assert_eq!((usage[0].seat, usage[0].tokens, usage[0].calls), (1, 240, 2));
        assert_eq!(store.recent_threads(5).unwrap()[0].cost_usd, 0.03);
    }

    #[test]
    fn rounds_page_backwards_and_unfinished_ones_fail_on_restart() {
        let store = Store::open_in_memory().unwrap();
        store.touch_thread(&seed("t1", 1)).unwrap();
        let a = store.add_round("t1", s::ROUND_KIND_REVIEW, "plan", 2, 1, "", 10).unwrap();
        let b = store.add_round("t1", s::ROUND_KIND_ASK, "manual", 3, 1, "风险在哪？", 20).unwrap();
        let c = store.add_round("t1", s::ROUND_KIND_REVIEW, "completion", 4, 1, "", 30).unwrap();
        store.finish_round(a, s::ROUND_DONE, "方向正常", &json!({ "x": 1 }), 15).unwrap();
        let reviews = store.rounds("t1", &[s::ROUND_KIND_REVIEW], None, 10).unwrap();
        assert_eq!(reviews.iter().map(|r| r.id).collect::<Vec<_>>(), [c, a]);
        assert_eq!(store.rounds("t1", &[s::ROUND_KIND_REVIEW], Some(c), 10).unwrap()[0].id, a);
        assert_eq!(store.round_count("t1", &[s::ROUND_KIND_REVIEW, s::ROUND_KIND_ASK]).unwrap(), 3);
        assert_eq!(store.round(b).unwrap().unwrap().question, "风险在哪？");
        assert_eq!(store.fail_unfinished_rounds(99).unwrap(), 2);
        assert_eq!(store.round(a).unwrap().unwrap().status, s::ROUND_DONE);
        assert_eq!(store.round(c).unwrap().unwrap().status, s::ROUND_FAILED);
    }

    #[test]
    fn advice_states_and_superseding() {
        let store = Store::open_in_memory().unwrap();
        store.touch_thread(&seed("t1", 1)).unwrap();
        let new =
            |kind, text| NewAdvice { thread_id: "t1", kind, turn_number: 2, goal_version: 1, text, seats: &[2, 1, 2], created_ms: 5, ..Default::default() };
        let a = store.add_advice(&new(s::ADVICE_NEXT_STEP, "先写测试")).unwrap();
        let b = store.add_advice(&new(s::ADVICE_NEXT_STEP, "再跑一遍")).unwrap();
        let c = store.add_advice(&new(s::ADVICE_REWORK, "补上重试的证据")).unwrap();
        assert_eq!(store.advice(a).unwrap().unwrap().seats, [1, 2]);
        store.set_advice_state(a, s::ADVICE_SENT, 9).unwrap();
        assert_eq!(store.supersede_advice("t1", &[s::ADVICE_NEXT_STEP]).unwrap(), 1, "only undelivered advice is retired");
        let live: Vec<i64> = store.live_advice("t1").unwrap().iter().map(|x| x.id).collect();
        assert_eq!(live, [a, c]);
        assert_eq!(store.advice(b).unwrap().unwrap().state, s::ADVICE_SUPERSEDED);
    }

    /// 0.5.0 retired nothing when a message was edited. Its leftovers about the old text look
    /// just like advice that still holds, except that the turn began after they were written.
    #[test]
    fn taking_a_relay_back_leaves_what_0_5_0_kept_about_a_replaced_message() {
        for replaced in [false, true] {
            let store = Store::open_in_memory().unwrap();
            store.touch_thread(&seed("t1", 1)).unwrap();
            store.upsert_turn("t1", "first", 1, TurnStatus::Completed, Some(100), Some(110)).unwrap();
            let started = if replaced { 400 } else { 200 };
            store.upsert_turn("t1", "second", 2, TurnStatus::Completed, Some(started), Some(started + 10)).unwrap();
            store.upsert_turn("t1", "third", 3, TurnStatus::Completed, Some(500), Some(510)).unwrap();
            let advice = store
                .add_advice(&NewAdvice {
                    thread_id: "t1",
                    kind: s::ADVICE_REWORK,
                    turn_number: 2,
                    goal_version: 1,
                    text: "撤回索引",
                    seats: &[1],
                    created_ms: 250,
                    ..Default::default()
                })
                .unwrap();
            let relay = store.add_round("t1", s::ROUND_KIND_RELAY, "relay", 3, 1, "", 300).unwrap();
            store.finish_round(relay, s::ROUND_DONE, "", &json!({ "advice_ids": [advice] }), 300).unwrap();
            store.set_advice_state(advice, s::ADVICE_RELAYED, 300).unwrap();
            store.drop_turns_except("t1", &["first", "second"]).unwrap();
            let expected = if replaced { s::ADVICE_SUPERSEDED } else { s::ADVICE_NEW };
            assert_eq!(store.advice(advice).unwrap().unwrap().state, expected, "replaced {replaced}");
        }
    }

    #[test]
    fn decisions_record_choice_and_follow_up() {
        let store = Store::open_in_memory().unwrap();
        store.touch_thread(&seed("t1", 1)).unwrap();
        let options = vec![
            DecisionOption { label: "整批回滚".into(), cost: "整批重来".into() },
            DecisionOption { label: "跳过并记录".into(), cost: "数据不完整".into() },
        ];
        let id = store
            .add_decision(&NewDecision {
                thread_id: "t1",
                turn_number: 7,
                goal_version: 1,
                kind: s::DECISION_CHOICE,
                question: "失败的行怎么处理？",
                options: &options,
                recommended: Some(0),
                why: "不能丢数据",
                created_ms: 3,
                ..Default::default()
            })
            .unwrap();
        let d = store.decision(id).unwrap().unwrap();
        assert_eq!((d.status.as_str(), d.options.len(), d.recommended, d.chosen), (s::DECISION_PENDING, 2, Some(0), None));
        store.set_decision(id, s::DECISION_SENT, Some(0), 8).unwrap();
        store.set_decision_follow(id, s::FOLLOW_FOLLOWED).unwrap();
        let d = store.decision(id).unwrap().unwrap();
        assert_eq!((d.status.as_str(), d.chosen, d.follow.as_str(), d.decided_ms), (s::DECISION_SENT, Some(0), s::FOLLOW_FOLLOWED, Some(8)));
        assert_eq!(store.supersede_pending_decisions("t1").unwrap(), 0);
        assert_eq!(store.live_decisions("t1").unwrap().len(), 1);
    }

    #[test]
    fn a_notice_key_is_shown_once() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.add_notice("t1", "direction:3", &Notice::new("方向可能偏离", "偏离"), 1).unwrap());
        assert!(!store.add_notice("t1", "direction:3", &Notice::new("方向可能偏离（重复）", "偏离"), 2).unwrap());
        assert!(store.add_notice("t1", "decide:5", &Notice::new("有 1 件事需要你决定", "待决"), 3).unwrap());
        assert!(store.has_notice("t1", "decide:5").unwrap() && !store.has_notice("t1", "decide:6").unwrap());
        let taken = store.take_notices("t1", 4).unwrap();
        assert_eq!(taken.iter().map(|n| (n.text.as_str(), n.short.as_str())).collect::<Vec<_>>(), [("方向可能偏离", "偏离"), ("有 1 件事需要你决定", "待决")]);
        assert!(store.take_notices("t1", 5).unwrap().is_empty());
        assert!(!store.add_notice("t1", "direction:3", &Notice::new("x", "y"), 6).unwrap(), "a shown notice is not queued again");
        assert!(store.has_notice("t1", "direction:3").unwrap());
    }

    #[test]
    fn jobs_are_taken_in_order_and_requeued_after_a_restart() {
        let store = Store::open_in_memory().unwrap();
        let a = store.add_job("t1", "review", &json!({ "trigger": "manual" }), 1).unwrap();
        let b = store.add_job("t1", "ask", &json!({ "question": "q" }), 2).unwrap();
        assert!(store.has_queued_jobs("t1", "ask").unwrap());
        let first = store.take_job("t1", 3).unwrap().unwrap();
        assert_eq!((first.id, first.payload["trigger"].as_str()), (a, Some("manual")));
        assert_eq!(store.requeue_running_jobs(4).unwrap(), ["t1"]);
        assert_eq!(store.take_job("t1", 5).unwrap().unwrap().id, a);
        store.finish_job(a, true, 6).unwrap();
        assert_eq!(store.take_job("t1", 7).unwrap().unwrap().id, b);
        store.finish_job(b, false, 8).unwrap();
        assert_eq!(store.take_job("t1", 9).unwrap(), None);
        assert!(!store.has_queued_jobs("t1", "ask").unwrap());
    }

    #[test]
    fn clearing_one_thread_leaves_others_and_moves_the_send_boundary() {
        let store = Store::open_in_memory().unwrap();
        for id in ["t1", "t2"] {
            store.touch_thread(&seed(id, 1)).unwrap();
            store.add_event(id, "Stop", Some("a"), 2, "mcp_tool", &json!({})).unwrap();
            store.upsert_turn(id, "a", 1, TurnStatus::Completed, None, None).unwrap();
            store.add_round(id, s::ROUND_KIND_REVIEW, "plan", 1, 1, "", 3).unwrap();
        }
        store.set_send_from_turn("t1", Some(1)).unwrap();
        store.set_thread_meta("t1", &ThreadMeta { turns_seen: Some(6), ..Default::default() }).unwrap();
        store.clear_thread("t1", 50).unwrap();
        assert_eq!(store.event_count("t1").unwrap(), 0);
        assert!(store.turns("t1").unwrap().is_empty());
        let row = store.thread("t1").unwrap().unwrap();
        assert_eq!(row.send_from_turn, Some(7), "cleared turns are not sent again");
        assert_eq!(store.event_count("t2").unwrap(), 1);
        assert_eq!(store.rounds("t2", &[s::ROUND_KIND_REVIEW], None, 5).unwrap().len(), 1);
        store.clear_all(60).unwrap();
        assert_eq!(store.thread_count().unwrap(), 0);
    }

    #[test]
    fn idle_threads_are_purged_by_age() {
        let store = Store::open_in_memory().unwrap();
        store.touch_thread(&seed("old", 100)).unwrap();
        store.touch_thread(&seed("new", 900)).unwrap();
        store.add_event("old", "Stop", None, 100, "mcp_tool", &json!({})).unwrap();
        assert_eq!(store.purge_idle_threads(500, 1000).unwrap(), 1);
        assert!(store.thread("old").unwrap().is_none());
        assert_eq!(store.event_count("old").unwrap(), 0);
        assert!(store.thread("new").unwrap().is_some());
        assert_eq!(store.threads_active_since(0).unwrap(), ["new"]);
        assert_eq!(store.last_event_ms().unwrap(), None);
    }

    #[test]
    fn sub_agent_threads_are_not_listed() {
        let store = Store::open_in_memory().unwrap();
        store.touch_thread(&seed("main", 5)).unwrap();
        store.touch_thread(&seed("child", 9)).unwrap();
        store.set_thread_meta("child", &ThreadMeta { origin: ThreadOrigin::SubAgent, parent_thread_id: Some("main"), ..Default::default() }).unwrap();
        store.set_thread_meta("main", &ThreadMeta { origin: ThreadOrigin::Interactive, title: Some("导入订单"), ..Default::default() }).unwrap();
        let recent = store.recent_threads(10).unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].title.as_deref(), Some("导入订单"));
    }
}
