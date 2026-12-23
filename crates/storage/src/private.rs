//! What may never be sent, and the clearing of records, which must not lose that.
//!
//! The rule is a moment per conversation: a turn that began before it is not sent. Resuming after a
//! pause, clearing the records, no longer excluding a directory and "supervise from here on" all
//! move the moment to now, and nothing moves it back. It does not depend on what the history shows
//! at that time: a turn that turns up later still began before it.

use crate::Result;
use crate::store::{Store, THREAD_COLUMNS, ThreadExtra, ThreadRow, thread_from_row};
use collab_core::settings::Settings;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};

/// Everything that is kept about a conversation, besides its own row.
const RECORDS: [&str; 8] = ["event", "turn", "round", "call", "advice", "decision", "notice", "job"];

/// The hook that says a message was sent.
const PROMPT: &str = "UserPromptSubmit";

impl ThreadExtra {
    /// Turns that began before this moment are not sent. 0: there is no such limit.
    pub fn sent_from_ms(&self) -> i64 {
        self.private_until_ms.max(self.excluded_until_ms)
    }
}

impl ThreadRow {
    /// Whether it is in an excluded directory, or may be: its directory was never learned.
    pub fn may_be_excluded(&self, settings: &Settings) -> bool {
        match self.cwd.as_deref() {
            Some(cwd) => settings.is_excluded(cwd),
            None => self.send_from_turn.is_none() && !settings.excluded_dirs.is_empty(),
        }
    }

    /// Whether the conversation holds, or may hold, something that is not to be sent.
    pub fn is_limited(&self, settings: &Settings) -> bool {
        self.paused || self.extra.sent_from_ms() > 0 || self.may_be_excluded(settings)
    }
}

/// The first moment after everything that has been said by now. A message can carry the same
/// millisecond as the click that follows it.
fn after_all_said(conn: &Connection, thread_id: &str, now_ms: i64) -> Result<i64> {
    let newest: Option<i64> =
        conn.query_row("SELECT MAX(received_ms) FROM event WHERE thread_id = ?1 AND name = ?2", params![thread_id, PROMPT], |r| r.get(0))?;
    Ok(newest.map_or(now_ms, |at| now_ms.max(at + 1)))
}

impl Store {
    /// Nothing that is in the conversation by now is sent. `agreed`: the user said that it is
    /// supervised from here on, also if it began before they agreed to that in general.
    pub fn keep_private(&self, thread_id: &str, now_ms: i64, agreed: bool) -> Result<()> {
        let until = after_all_said(&self.conn(), thread_id, now_ms)?;
        self.update_extra(thread_id, |extra| {
            extra.private_until_ms = extra.private_until_ms.max(until);
            extra.agreed |= agreed;
        })?;
        Ok(())
    }

    /// Whether the user has paused a conversation, also when its records were cleared since.
    /// `None`: nothing is on record about it.
    pub fn is_paused(&self, thread_id: &str) -> Result<Option<bool>> {
        let sql = "SELECT paused FROM thread WHERE thread_id = ?1 UNION ALL SELECT paused FROM held_back WHERE thread_id = ?1";
        Ok(self.conn().query_row(sql, [thread_id], |r| r.get(0)).optional()?)
    }

    pub fn set_paused(&self, thread_id: &str, paused: bool) -> Result<()> {
        let conn = self.conn();
        conn.execute("UPDATE thread SET paused = ?2, version = version + 1 WHERE thread_id = ?1", params![thread_id, paused])?;
        conn.execute("UPDATE held_back SET paused = ?2 WHERE thread_id = ?1", params![thread_id, paused])?;
        Ok(())
    }

    /// Supervise a paused conversation again, without what was said until now. The two belong in
    /// one step: a look in between would take the pause for ordinary talk.
    pub fn resume(&self, thread_id: &str, now_ms: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let until = after_all_said(&tx, thread_id, now_ms)?;
        tx.execute(
            "UPDATE thread SET paused = 0, version = version + 1,
                    extra_json = json_set(extra_json, '$.private_until_ms', MAX(COALESCE(extra_json ->> 'private_until_ms', 0), ?2))
             WHERE thread_id = ?1",
            params![thread_id, until],
        )?;
        tx.execute("UPDATE held_back SET paused = 0, until_ms = MAX(until_ms, ?2) WHERE thread_id = ?1", params![thread_id, until])?;
        tx.commit()?;
        Ok(())
    }

    /// When the message that began each turn was sent, as far as the hooks told.
    pub fn prompt_times(&self, thread_id: &str) -> Result<HashMap<String, i64>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT turn_id, MIN(received_ms) FROM event WHERE thread_id = ?1 AND name = ?2 AND turn_id != '' GROUP BY turn_id")?;
        let rows = stmt.query_map(params![thread_id, PROMPT], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The turns there were events about.
    pub fn told_turns(&self, thread_id: &str) -> Result<HashSet<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT DISTINCT turn_id FROM event WHERE thread_id = ?1 AND turn_id != ''")?;
        let rows = stmt.query_map([thread_id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The moment before which a conversation holds something that is not to be sent, also when its
    /// records were cleared. 0: it holds nothing of the kind. `None`: it is not on record, or was
    /// never looked at.
    pub fn private_until(&self, thread_id: &str, settings: &Settings) -> Result<Option<i64>> {
        let Some(row) = self.thread(thread_id)? else {
            return Ok(self.conn().query_row("SELECT until_ms FROM held_back WHERE thread_id = ?1", [thread_id], |r| r.get(0)).optional()?);
        };
        if row.is_limited(settings) {
            return Ok(Some(after_all_said(&self.conn(), thread_id, row.extra.sent_from_ms().max(1))?));
        }
        Ok(row.send_from_turn.map(|_| 0))
    }

    /// Whether any conversation on record, or cleared, holds something that is not to be sent.
    pub fn anything_private(&self, settings: &Settings) -> Result<bool> {
        let cleared: bool = self.conn().query_row("SELECT EXISTS (SELECT 1 FROM held_back)", [], |r| r.get(0))?;
        Ok(cleared || !self.threads_where(|row| row.is_limited(settings))?.is_empty())
    }

    /// The conversations for which `wanted` holds.
    pub fn threads_where(&self, wanted: impl Fn(&ThreadRow) -> bool) -> Result<Vec<ThreadRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("SELECT {THREAD_COLUMNS} FROM thread"))?;
        let rows = stmt.query_map([], thread_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows.into_iter().filter(|row| wanted(row)).collect())
    }

    /// A conversation whose records were cleared goes on: what holds for it holds again.
    pub(crate) fn take_up_again(conn: &Connection, thread_id: &str) -> Result<()> {
        conn.execute(
            "UPDATE thread SET paused = held_back.paused,
                    extra_json = json_set(extra_json, '$.private_until_ms', held_back.until_ms, '$.agreed', json(iif(held_back.agreed, 'true', 'false')))
             FROM held_back WHERE held_back.thread_id = thread.thread_id AND thread.thread_id = ?1",
            [thread_id],
        )?;
        conn.execute("DELETE FROM held_back WHERE thread_id = ?1", [thread_id])?;
        Ok(())
    }

    /// Delete everything derived for one thread. The thread row stays (so events keep being
    /// attributed) but loses its task state; supervision continues from the next turn.
    pub fn clear_thread(&self, thread_id: &str, now_ms: i64) -> Result<()> {
        let Some(thread) = self.thread(thread_id)? else { return Ok(()) };
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let until = after_all_said(&tx, thread_id, now_ms)?;
        let extra = ThreadExtra {
            private_until_ms: thread.extra.private_until_ms.max(until),
            excluded_until_ms: thread.extra.excluded_until_ms,
            consent_needed: thread.extra.consent_needed,
            agreed: thread.extra.agreed,
            ..Default::default()
        };
        for table in RECORDS {
            tx.execute(&format!("DELETE FROM {table} WHERE thread_id = ?1"), [thread_id])?;
        }
        tx.execute(
            "UPDATE thread SET state_json = '{}', extra_json = ?2, last_review_turn = 0, relay_notified = 0, version = version + 1,
                    send_from_turn = CASE WHEN send_from_turn IS NULL THEN NULL ELSE turns_seen + 1 END
             WHERE thread_id = ?1",
            params![thread_id, serde_json::to_string(&extra)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Delete all review records, task states and decisions. Settings stay.
    pub fn clear_all(&self, now_ms: i64) -> Result<()> {
        self.forget_threads(None, now_ms).map(|_| ())
    }

    /// Delete records of threads that had no event since `cutoff_ms`. Returns how many threads.
    pub fn purge_idle_threads(&self, cutoff_ms: i64, now_ms: i64) -> Result<usize> {
        self.forget_threads(Some(cutoff_ms), now_ms)
    }

    /// Of a conversation that holds something not to be sent, its id, whether it is paused, whether
    /// it is supervised at all and the moment stay in `held_back`. Without them it would look new,
    /// and all of it would be sent.
    fn forget_threads(&self, cutoff_ms: Option<i64>, now_ms: i64) -> Result<usize> {
        let settings = self.settings()?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let gone = {
            let mut stmt = tx.prepare(&format!("SELECT {THREAD_COLUMNS} FROM thread WHERE last_event_ms < COALESCE(?1, last_event_ms + 1)"))?;
            stmt.query_map([cutoff_ms], thread_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for thread in gone.iter().filter(|thread| thread.is_limited(&settings)) {
            let until = after_all_said(&tx, &thread.thread_id, now_ms)?.max(thread.extra.sent_from_ms());
            let agreed = thread.extra.agreed || thread.send_from_turn.is_some();
            tx.execute(
                "INSERT OR REPLACE INTO held_back (thread_id, paused, agreed, until_ms) VALUES (?1, ?2, ?3, ?4)",
                params![thread.thread_id, thread.paused, agreed, until],
            )?;
        }
        for table in RECORDS.into_iter().chain(["thread"]) {
            match cutoff_ms {
                // Also what has no thread any more: an answer can come in after the first clearing.
                None => tx.execute(&format!("DELETE FROM {table}"), [])?,
                Some(cutoff) => {
                    tx.execute(&format!("DELETE FROM {table} WHERE thread_id IN (SELECT thread_id FROM thread WHERE last_event_ms < ?1)"), [cutoff])?
                }
            };
        }
        tx.commit()?;
        Ok(gone.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ThreadSeed;
    use serde_json::json;

    fn store() -> Store {
        let store = Store::open_in_memory().unwrap();
        store.touch_thread(&ThreadSeed { thread_id: "t", now_ms: 1, ..Default::default() }).unwrap();
        store
    }

    fn moment(store: &Store) -> i64 {
        store.touch_thread(&ThreadSeed { thread_id: "t", now_ms: 1, ..Default::default() }).unwrap().0.extra.private_until_ms
    }

    #[test]
    fn the_moment_only_moves_forward() {
        let store = store();
        store.keep_private("t", 1000, false).unwrap();
        store.keep_private("t", 10, false).unwrap();
        assert_eq!(moment(&store), 1000);
        store.resume("t", 10).unwrap();
        assert_eq!(moment(&store), 1000);
        store.clear_thread("t", 10).unwrap();
        assert_eq!(moment(&store), 1000);
        store.clear_all(10).unwrap();
        store.resume("t", 10).unwrap();
        assert_eq!(moment(&store), 1000);
        store.clear_all(10).unwrap();
        store.resume("t", 2000).unwrap();
        assert_eq!(moment(&store), 2000);
        assert_eq!(store.conn().query_row("SELECT COUNT(*) FROM held_back", [], |r| r.get::<_, i64>(0)).unwrap(), 0, "it is back in its row");
    }

    #[test]
    fn what_was_said_in_the_very_millisecond_counts() {
        type End = fn(&Store) -> Result<()>;
        let ends: [End; 4] = [|s| s.keep_private("t", 100, false), |s| s.resume("t", 100), |s| s.clear_thread("t", 100), |s| s.clear_all(100)];
        for (n, end) in ends.into_iter().enumerate() {
            let store = store();
            store.keep_private("t", 50, false).unwrap();
            store.add_event("t", PROMPT, Some("a"), 100, "", &json!({})).unwrap();
            end(&store).unwrap();
            assert_eq!(moment(&store), 101, "{n}");
        }
    }

    #[test]
    fn what_is_known_about_a_conversation() {
        let store = store();
        let mut settings = Settings::default();
        assert_eq!((store.private_until("t", &settings).unwrap(), store.anything_private(&settings).unwrap()), (None, false));
        store.set_send_from_turn("t", Some(1)).unwrap();
        assert_eq!((store.private_until("t", &settings).unwrap(), store.anything_private(&settings).unwrap()), (Some(0), false));
        store.touch_thread(&ThreadSeed { thread_id: "t", cwd: Some("/work/private"), now_ms: 2, ..Default::default() }).unwrap();
        settings.excluded_dirs = vec!["/work/private".into()];
        assert_eq!((store.private_until("t", &settings).unwrap(), store.anything_private(&settings).unwrap()), (Some(1), true));
        store.save_settings(&settings).unwrap();
        store.clear_all(100).unwrap();
        assert_eq!((store.private_until("t", &Settings::default()).unwrap(), store.anything_private(&Settings::default()).unwrap()), (Some(100), true));
        assert_eq!((store.is_paused("t").unwrap(), store.is_paused("other").unwrap()), (Some(false), None));
    }

    /// A message that is added to a running turn has the turn's id too.
    #[test]
    fn a_turn_began_with_its_first_message() {
        let store = store();
        for at in [10, 30] {
            store.add_event("t", PROMPT, Some("a"), at, "", &json!({})).unwrap();
        }
        assert_eq!(store.prompt_times("t").unwrap()["a"], 10);
    }
}
