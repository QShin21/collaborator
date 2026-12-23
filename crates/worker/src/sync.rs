//! Bringing a conversation's records up to date with the host's history, and deciding whether
//! anything of it may be looked at.

use crate::app::{App, HostFacts, lock};
use collab_core::review::Seat;
use collab_core::settings::Settings;
use collab_core::transcript::{ThreadOrigin, ThreadSnapshot, Turn, TurnStatus};
use collab_core::util::now_ms;
use collab_storage::{ThreadMeta, ThreadRow, s};
use collab_supervision::deliver::Lang;
use collab_supervision::render;
use std::collections::HashSet;

/// The host needs a moment to write a turn down after it has said that the turn is over.
pub(crate) const LAG_MS: i64 = 5_000;

/// Whether a conversation is supervised, and if not, why not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    /// No reviewer is set up, or the user has not agreed to send anything.
    Unconfigured,
    /// The conversation's directory is one the user excluded. It is not read.
    Excluded,
    /// The host coordinates this conversation in the cloud.
    Cloud,
    /// A conversation the assistant started with itself.
    SubAgent,
    /// It has turns from before the user agreed, and the user has not said to supervise it.
    Undecided,
    Paused,
    /// Its history could not be read.
    Unreadable,
    Ready,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Unconfigured => "unconfigured",
            Scope::Excluded => "excluded",
            Scope::Cloud => "cloud",
            Scope::SubAgent => "sub_agent",
            Scope::Undecided => "undecided",
            Scope::Paused => "paused",
            Scope::Unreadable => "unreadable",
            Scope::Ready => "ready",
        }
    }
}

/// What the stored facts say, without reading anything.
pub(crate) fn stored_scope(settings: &Settings, thread: &ThreadRow) -> Scope {
    if !settings.setup_complete() {
        Scope::Unconfigured
    } else if thread.cwd.as_deref().is_some_and(|cwd| settings.is_excluded(cwd)) {
        Scope::Excluded
    } else if thread.extra.cloud {
        Scope::Cloud
    } else if thread.origin == ThreadOrigin::SubAgent || thread.parent_thread_id.is_some() {
        Scope::SubAgent
    } else if thread.send_from_turn.is_none() && thread.extra.consent_needed && !thread.extra.agreed {
        Scope::Undecided
    } else if thread.paused {
        Scope::Paused
    } else if thread.extra.history_error.is_some() {
        Scope::Unreadable
    } else {
        Scope::Ready
    }
}

/// How far back it is looked for where a fork of a fork of … came from.
const FORKS_FOLLOWED: usize = 8;

/// Everything a look at a conversation works from.
pub(crate) struct Ctx {
    pub settings: Settings,
    pub thread: ThreadRow,
    pub snapshot: ThreadSnapshot,
    /// The moment this look keeps to. When the user moves it on, no further turn is begun.
    pub sent_from_ms: i64,
    /// The newest turn this look has checked or begun to check.
    pub begun: u32,
    /// Reviewers that may be sent content now, in seat order.
    pub seats: Vec<Seat>,
    pub names: Vec<(Seat, String)>,
}

impl Ctx {
    pub fn thread_id(&self) -> &str {
        &self.thread.thread_id
    }

    pub fn send_from(&self) -> u32 {
        self.thread.send_from_turn.unwrap_or(1).max(1)
    }

    pub fn name_of(&self, seat: Seat) -> String {
        name_of(&self.names, seat)
    }

    /// Read the thread's row again: the panel may have changed it while a model was answering.
    /// This look goes on with what it was allowed to send, and never gets more.
    pub fn refresh(&mut self, app: &App) {
        if let Ok(Some(mut thread)) = app.store.thread(&self.thread.thread_id) {
            thread.send_from_turn = thread.send_from_turn.max(self.thread.send_from_turn);
            self.thread = thread;
        }
    }

    /// Whether the user has said since this look began that nothing of what is there now is sent.
    pub fn kept_back(&self) -> bool {
        self.thread.extra.sent_from_ms() > self.sent_from_ms
    }

    pub fn turn(&self, number: u32) -> Option<&Turn> {
        self.snapshot.turns.get(number.checked_sub(1)? as usize)
    }

    pub fn turn_count(&self) -> u32 {
        self.snapshot.turns.len() as u32
    }

    /// A new hook can be waiting for this lane, or already retiring old messages.
    /// Check the stored id after the host read and keep it stable through publication.
    pub async fn lock_current<'a>(&self, app: &'a App, number: u32) -> Option<std::sync::MutexGuard<'a, ()>> {
        let turn = self.turn(number)?;
        if app.asked_again(self.thread_id())
            && let Ok(settings) = app.store.settings()
            && let Ok(Some(thread)) = app.store.thread(self.thread_id())
            && matches!(stored_scope(&settings, &thread), Scope::Ready | Scope::Paused)
            && let Ok(history) = app.history.read(&thread, &app.host()).await
            // A shorter read alone is inconclusive. A changed id proves a rewrite.
            && self.snapshot.turns.iter().zip(&history.turns).take(number as usize).any(|(old, new)| old.id != new.id)
        {
            return None;
        }
        let guard = lock(&app.publication);
        let row = app.store.turn_by_number(self.thread_id(), number).ok()??;
        (row.turn_id == turn.id).then_some(guard)
    }

    /// Whether the turn is over. The host's history is not trusted for the newest turn alone:
    /// read from a second process, a running turn can look interrupted.
    pub fn finished(&self, number: u32) -> bool {
        let Some(turn) = self.turn(number) else { return false };
        if number < self.turn_count() || matches!(turn.status, TurnStatus::Completed | TurnStatus::Failed) {
            return true;
        }
        self.thread.extra.active_turn.as_deref() != Some(turn.id.as_str()) && !self.outdated()
    }

    /// Whether the newest turn ended, or began, only after this snapshot was read: its answer is
    /// not in here, and the event that said so has already asked for another look.
    pub fn outdated(&self) -> bool {
        self.snapshot.turns.last().is_some_and(|turn| {
            (turn.status == TurnStatus::InProgress || turn.items.is_empty()) && self.thread.extra.active_turn.as_deref() != Some(turn.id.as_str())
        })
    }
}

pub(crate) fn name_of(names: &[(Seat, String)], seat: Seat) -> String {
    names.iter().find(|(s, _)| *s == seat).map(|(_, name)| name.clone()).unwrap_or_else(|| format!("监督方 {seat}"))
}

pub(crate) enum Prepared {
    Ready(Box<Ctx>),
    /// The history does not show yet what the events announced.
    Retry,
    Idle(Scope),
}

/// Change the thread's facts as they are stored now (an event may have changed them since the
/// row was read) and take the result into the row.
fn save_extra(app: &App, thread: &mut ThreadRow, change: impl FnOnce(&mut collab_storage::ThreadExtra)) {
    match app.store.update_extra(&thread.thread_id, change) {
        Ok(Some(extra)) => thread.extra = extra,
        Ok(None) => {}
        Err(e) => collab_platform::error!("thread facts could not be saved: {e}"),
    }
}

fn note_meta(app: &App, thread: &mut ThreadRow, snapshot: &ThreadSnapshot, turns_seen: Option<u32>) {
    let meta = ThreadMeta {
        title: snapshot.title.as_deref().filter(|t| !t.trim().is_empty()),
        cwd: snapshot.cwd.as_deref().filter(|c| !c.is_empty()),
        origin: snapshot.origin,
        parent_thread_id: snapshot.parent_thread_id.as_deref(),
        forked_from: snapshot.forked_from.as_deref(),
        turns_seen,
    };
    if let Err(e) = app.store.set_thread_meta(&thread.thread_id, &meta) {
        collab_platform::error!("thread facts could not be saved: {e}");
    }
    if let Ok(Some(row)) = app.store.thread(&thread.thread_id) {
        *thread = row;
    }
}

/// Bring the thread's records up to date and say whether there is anything to do.
/// `last_try`: go ahead with what the history has even if it lags behind the events.
pub(crate) async fn prepare(app: &App, thread_id: &str, last_try: bool) -> Prepared {
    let (settings, mut thread) = match (app.store.settings(), app.store.thread(thread_id)) {
        (Ok(settings), Ok(Some(thread))) => (settings, thread),
        (Err(e), _) | (_, Err(e)) => {
            collab_platform::error!("database: {e}");
            return Prepared::Idle(Scope::Unreadable);
        }
        (_, Ok(None)) => return Prepared::Idle(Scope::Unreadable),
    };
    let host = app.host();
    if let scope @ (Scope::Unconfigured | Scope::Excluded | Scope::Cloud | Scope::SubAgent) = stored_scope(&settings, &thread) {
        return Prepared::Idle(scope);
    }
    // The directory decides whether the conversation may be read at all. When no event told it,
    // ask the host for it alone before asking for any content.
    if thread.cwd.is_none() && !settings.excluded_dirs.is_empty() {
        match app.history.meta(&thread, &host).await {
            Ok(meta) => {
                note_meta(app, &mut thread, &meta, None);
                if thread.cwd.as_deref().is_some_and(|cwd| settings.is_excluded(cwd)) {
                    note_excluded(app, &mut thread);
                    return Prepared::Idle(Scope::Excluded);
                }
            }
            Err(failure) => {
                collab_platform::warn!("the conversation's directory could not be learned: {} {}", failure.code, failure.message);
                save_extra(app, &mut thread, |extra| extra.history_error = Some(failure.code.clone()));
                return if last_try || !worth_retrying(&failure.code, &thread) { Prepared::Idle(Scope::Unreadable) } else { Prepared::Retry };
            }
        }
    }

    let mut snapshot = match app.history.read(&thread, &host).await {
        Ok(snapshot) => snapshot,
        Err(failure) => {
            collab_platform::warn!("history could not be read: {} {}", failure.code, failure.message);
            save_extra(app, &mut thread, |extra| extra.history_error = Some(failure.code.clone()));
            return if last_try || !worth_retrying(&failure.code, &thread) { Prepared::Idle(Scope::Unreadable) } else { Prepared::Retry };
        }
    };
    // What an event announced must have reached the history before anything is sent: a message
    // another hook stopped never becomes part of the conversation, and a turn is not judged
    // without its last words.
    if !last_try && (thread.extra.active_turn.as_deref().is_some_and(|active| snapshot.turn_number(active).is_none()) || lags_behind(app, thread_id, &snapshot))
    {
        return Prepared::Retry;
    }
    // A short prefix can be a lagging read. Give it the same retries as a missing
    // hook event unless the host already shows a replacement message.
    if !last_try
        && snapshot.turns.len() < thread.turns_seen as usize
        && snapshot.turns.last().is_none_or(|last| matches!(app.store.turn(thread_id, &last.id), Ok(Some(_))))
    {
        return Prepared::Retry;
    }
    save_extra(app, &mut thread, |extra| extra.history_error = None);
    settle_newest(app, &thread, &mut snapshot);

    note_meta(app, &mut thread, &snapshot, Some(snapshot.turns.len() as u32));
    if snapshot.origin == ThreadOrigin::SubAgent || snapshot.parent_thread_id.is_some() {
        return Prepared::Idle(Scope::SubAgent);
    }
    if thread.cwd.as_deref().is_some_and(|cwd| settings.is_excluded(cwd)) {
        // Learned only now. Nothing of what was read is kept.
        note_excluded(app, &mut thread);
        return Prepared::Idle(Scope::Excluded);
    }

    reconcile(app, &mut thread, &snapshot);
    // From here on `thread` must be the row as it was after the history had been read: what was said
    // in a pause that began and ended during the reading is in both or in neither.
    let told = app.store.told_turns(thread_id).unwrap_or_default();
    let forked = forked_at(&told, &thread, &snapshot);
    // Once it is on record that something in it is private, it does not matter what becomes of the
    // one it came from.
    let on_record = (snapshot.forked_from.is_some() && thread.extra.private_until_ms > 0).then_some(forked);
    if thread.send_from_turn.is_none()
        && let Some(until) = inherited_limit(app, &settings, &thread, &snapshot, forked, &host).await.or(on_record)
    {
        if told.is_empty() {
            // Whether the newest turn is its own or came with it shows with the next event. There is
            // nothing to look at before that. That something in it is private is on record already.
            save_extra(app, &mut thread, |extra| extra.private_until_ms = extra.private_until_ms.max(1));
            return Prepared::Idle(Scope::Ready);
        }
        save_extra(app, &mut thread, |extra| extra.private_until_ms = extra.private_until_ms.max(until));
    }
    if !decide_send_from(app, &settings, &mut thread, &snapshot) {
        return Prepared::Idle(Scope::Undecided);
    }

    // What goes back to the assistant is worded in the language the user writes in.
    let lang = match Lang::of_thread(&snapshot) {
        Lang::Zh => "zh",
        Lang::En => "en",
    };
    save_extra(app, &mut thread, |extra| extra.lang = Some(lang.to_string()));

    let ctx = Ctx {
        seats: settings.active_seats().iter().map(|s| s.seat).collect(),
        names: settings.display_names(),
        sent_from_ms: thread.extra.sent_from_ms(),
        begun: 0,
        settings,
        thread,
        snapshot,
    };
    if ctx.thread.paused {
        skip_unchecked(app, &ctx, "paused");
        return Prepared::Idle(Scope::Paused);
    }
    Prepared::Ready(Box::new(ctx))
}

/// A conversation the host has only just opened may not be on record yet, so a failed read is
/// tried again while a turn is running. A missing `codex` does not appear by waiting.
fn worth_retrying(code: &str, thread: &ThreadRow) -> bool {
    thread.extra.active_turn.is_some() && !matches!(code, "no_codex" | "spawn")
}

/// Whether a turn has just ended with words the history does not have yet.
fn lags_behind(app: &App, thread_id: &str, snapshot: &ThreadSnapshot) -> bool {
    use collab_core::text::normalize;
    use collab_core::transcript::Item;
    let events = app.store.events(thread_id, 16).unwrap_or_default();
    events.iter().enumerate().filter(|(_, event)| event.name == "Stop").any(|(at, stop)| {
        // A message that was waiting is sent the moment the turn before it ends. Its event must
        // not hide that the history has yet to show how that turn ended.
        let newest = at + 1 == events.len();
        if !newest && now_ms() - stop.received_ms > LAG_MS {
            return false;
        }
        let (Some(turn_id), Some(said)) = (stop.turn_id.as_deref(), stop.detail.get("last_assistant_message").and_then(|v| v.as_str())) else { return false };
        let wanted: String = normalize(said).chars().take(120).collect();
        if wanted.is_empty() {
            return false;
        }
        match snapshot.turns.iter().find(|turn| turn.id == turn_id) {
            Some(turn) => !turn.items.iter().any(|item| matches!(item, Item::AgentMessage { text, .. } if normalize(text).contains(&wanted))),
            // Something came after it: the turn may have been replaced.
            None => newest,
        }
    })
}

/// Say of the newest turn what is known about it from the events.
///
/// The history is read through a second process of the host, and that process reports a turn
/// which is still running, and one which has only just ended, as interrupted. Left like that, a
/// reviewer would be told that the user broke off a turn which in fact ran to its end.
fn settle_newest(app: &App, thread: &ThreadRow, snapshot: &mut ThreadSnapshot) {
    let Some(turn) = snapshot.turns.last_mut() else { return };
    if matches!(turn.status, TurnStatus::Completed | TurnStatus::Failed) {
        return;
    }
    if thread.extra.active_turn.as_deref() == Some(turn.id.as_str()) {
        turn.status = TurnStatus::InProgress;
        return;
    }
    let events = app.store.events(&thread.thread_id, 16).unwrap_or_default();
    let ended = events.iter().rev().find(|event| event.turn_id.as_deref() == Some(turn.id.as_str()) && matches!(event.name.as_str(), "Stop" | "Interrupt"));
    match ended.map(|event| event.name.as_str()) {
        Some("Stop") => turn.status = TurnStatus::Completed,
        Some(_) => turn.status = TurnStatus::Interrupted,
        // Nothing was heard of this turn (no worker was running). The history's word stands.
        None => {}
    }
}

/// Make the turn rows say what the history says.
fn reconcile(app: &App, thread: &mut ThreadRow, snapshot: &ThreadSnapshot) {
    let active = thread.extra.active_turn.clone();
    // Retire the whole discarded suffix once, before reusing any of its numbers.
    let keep: Vec<&str> = snapshot.turns.iter().map(|t| t.id.as_str()).collect();
    match app.store.drop_turns_except(&thread.thread_id, &keep) {
        Ok(0) => {}
        Ok(n) => {
            collab_platform::info!("{n} turns are no longer in the history and were forgotten");
            if let Ok(Some(row)) = app.store.thread(&thread.thread_id) {
                *thread = row;
            }
        }
        Err(e) => collab_platform::error!("turn records could not be tidied: {e}"),
    }
    for (i, turn) in snapshot.turns.iter().enumerate() {
        if let Err(e) = app.store.upsert_turn(&thread.thread_id, &turn.id, i as u32 + 1, turn.status, turn.started_at_ms, turn.completed_at_ms) {
            collab_platform::error!("a turn could not be recorded: {e}");
        }
    }
    // The history can know that a turn is over when the event that said so was lost.
    if let (Some(active), Some(turn)) = (active.as_deref(), snapshot.turns.last())
        && turn.id == active
        && matches!(turn.status, TurnStatus::Completed | TurnStatus::Failed)
    {
        save_extra(app, thread, |extra| {
            extra.active_turn = None;
            extra.active_since_ms = None;
            extra.now_doing = None;
        });
    }
    let doing = match (thread.extra.active_turn.as_deref(), snapshot.turns.last()) {
        (Some(active), Some(turn)) if turn.id == active => now_doing(turn),
        _ => None,
    };
    save_extra(app, thread, |extra| extra.now_doing = doing);
}

/// A few words on what the assistant is doing in a running turn, from the last thing it did.
fn now_doing(turn: &Turn) -> Option<String> {
    use collab_core::text::{one_line, truncate_chars};
    use collab_core::transcript::{ExecStatus, Item};
    turn.items.iter().rev().find_map(|item| match item {
        Item::Command { command, status, .. } => {
            let command = truncate_chars(&one_line(command), 60);
            Some(if *status == ExecStatus::InProgress { format!("正在运行 {command}") } else { format!("刚运行了 {command}") })
        }
        Item::FileChange { paths, .. } => Some(match paths.as_slice() {
            [] => "正在修改文件".to_string(),
            [one] => format!("正在修改 {}", truncate_chars(one, 60)),
            many => format!("正在修改 {} 个文件", many.len()),
        }),
        Item::ToolCall { tool, .. } => Some(format!("正在调用工具 {}", truncate_chars(tool, 40))),
        Item::WebSearch { query, .. } => Some(format!("正在搜索 {}", truncate_chars(&one_line(query), 40))),
        Item::SubAgent { .. } => Some("正在让子任务处理".to_string()),
        Item::Plan { .. } => Some("正在制定计划".to_string()),
        Item::AgentMessage { text, .. } if !text.trim().is_empty() => Some("正在回复".to_string()),
        _ => None,
    })
}

fn note_excluded(app: &App, thread: &mut ThreadRow) {
    save_extra(app, thread, |extra| extra.excluded_until_ms = extra.excluded_until_ms.max(now_ms()));
}

/// When a fork was made. The first that is heard of it comes from within its first turn of its own,
/// so that turn, which the host began a little earlier, must not count as made before. `told`: the
/// turns there were events about, which are never those it was made with.
fn forked_at(told: &HashSet<String>, thread: &ThreadRow, snapshot: &ThreadSnapshot) -> i64 {
    let own = snapshot.turns.iter().position(|turn| told.contains(&turn.id));
    let (inherited, own) = snapshot.turns.split_at(own.unwrap_or(snapshot.turns.len()));
    let newest = inherited.iter().filter_map(|turn| turn.started_at_ms).max().map_or(0, |at| at + 1);
    let begun = own.first().and_then(|turn| turn.started_at_ms).unwrap_or(i64::MAX);
    begun.min(thread.first_seen_ms).max(newest)
}

/// A fork has the turns of the conversation it came from, under an id of its own. When that one
/// holds something not to be sent, nothing from before the fork (`forked`) is: the moment is handed
/// back.
async fn inherited_limit(app: &App, settings: &Settings, thread: &ThreadRow, snapshot: &ThreadSnapshot, forked: i64, host: &HostFacts) -> Option<i64> {
    let mut source = snapshot.forked_from.clone();
    for _ in 0..FORKS_FOLLOWED {
        let id = source?;
        match app.store.private_until(&id, settings) {
            Ok(Some(0)) => return None,
            // The later of the two, in case the clock was set back in between.
            Ok(Some(until)) => return Some(until.max(forked)),
            Err(_) => return Some(forked),
            Ok(None) => {}
        }
        // Nothing is on record about it. It can be a fork itself.
        let row = ThreadRow { thread_id: id, extra: Default::default(), ..thread.clone() };
        source = match app.history.meta(&row, host).await {
            Ok(meta) if !meta.cwd.as_deref().is_some_and(|cwd| settings.is_excluded(cwd)) => meta.forked_from,
            // The host does not tell. What it came from can only be private if anything is.
            Err(_) if settings.excluded_dirs.is_empty() && app.store.anything_private(settings).is_ok_and(|any| !any) => return None,
            _ => return Some(forked),
        };
    }
    source.map(|_| forked)
}

/// When each turn began. A hook tells it to the millisecond, the history to the second. A message
/// added to a running turn has a hook too, and a hook can be slow: when the history knows of an
/// earlier second, that is when it began.
fn beginnings(app: &App, thread: &ThreadRow, snapshot: &ThreadSnapshot) -> Vec<Option<i64>> {
    let told = app.store.prompt_times(&thread.thread_id).unwrap_or_default();
    let began = |turn: &Turn| match (told.get(&turn.id).copied(), turn.started_at_ms) {
        (Some(told), Some(second)) if told >= second + 1000 => Some(second),
        (told, second) => told.or(second),
    };
    snapshot.turns.iter().map(began).collect()
}

/// The first turn that may be sent when nothing that began before `from_ms` may.
fn first_sendable(began: &[Option<i64>], from_ms: i64) -> u32 {
    let mut first = if from_ms > 0 { None } else { Some(1) };
    for (number, at) in (1..).zip(began) {
        match at {
            Some(at) if *at < from_ms => first = None,
            Some(_) => first = first.or(Some(number)),
            // Nobody knows when it began. It goes with the turn before it.
            None => {}
        }
    }
    first.unwrap_or(began.len() as u32 + 1)
}

/// Settle from which turn on the conversation may be sent. False: the user has to say.
fn decide_send_from(app: &App, settings: &Settings, thread: &mut ThreadRow, snapshot: &ThreadSnapshot) -> bool {
    let began = beginnings(app, thread, snapshot);
    if thread.send_from_turn.is_none() && !settings.consent.include_existing_threads {
        let agreed = settings.consent.agreed_at_ms.unwrap_or(i64::MAX);
        let earlier = began.iter().any(|at| match at {
            Some(at) => *at < agreed,
            // No time is known for the turn. It counts as from before, unless the whole
            // conversation is known to have begun after the user agreed. A fork can be younger
            // than what is in it.
            None => snapshot.forked_from.is_some() || snapshot.created_at_ms.is_none_or(|began| began < agreed),
        });
        if earlier && !thread.extra.agreed {
            save_extra(app, thread, |extra| extra.consent_needed = true);
            return false;
        }
        if earlier {
            // It is supervised, but what was said before the user agreed to that is not part of it.
            save_extra(app, thread, |extra| extra.private_until_ms = extra.private_until_ms.max(agreed));
        }
    }
    let from = first_sendable(&began, thread.extra.sent_from_ms());
    if thread.send_from_turn != Some(from) {
        if let Err(e) = app.store.set_send_from_turn(&thread.thread_id, Some(from)) {
            collab_platform::error!("the sending scope could not be saved: {e}");
            return false;
        }
        thread.send_from_turn = Some(from);
    }
    save_extra(app, thread, |extra| extra.consent_needed = false);
    true
}

/// Mark the finished turns nobody looked at as not to be looked at.
pub(crate) fn skip_unchecked(app: &App, ctx: &Ctx, why: &str) {
    let rows = app.store.turns(ctx.thread_id()).unwrap_or_default();
    for row in rows.iter().filter(|row| matches!(row.check_status.as_str(), s::CHECK_NONE | s::CHECK_RUNNING)) {
        if !ctx.finished(row.number) {
            continue;
        }
        let fingerprint = ctx.turn(row.number).map(render::fingerprint);
        if let Err(e) =
            app.store.set_turn_check(ctx.thread_id(), &row.turn_id, s::CHECK_SKIPPED, Some(why), fingerprint.as_deref(), None, row.goal_version, now_ms())
        {
            collab_platform::error!("a turn could not be marked: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::first_sendable;

    #[test]
    fn sending_starts_after_the_last_turn_from_before_the_moment() {
        assert_eq!(first_sendable(&[Some(1), Some(9), Some(2), Some(9)], 5), 4);
        assert_eq!(first_sendable(&[Some(1), Some(5)], 5), 2);
        assert_eq!(first_sendable(&[Some(1), Some(4)], 5), 3);
        // A turn nobody knows the time of goes with the one before it.
        assert_eq!(first_sendable(&[Some(1), None, Some(9)], 5), 3);
        assert_eq!(first_sendable(&[Some(1), Some(9), None], 5), 2);
        assert_eq!(first_sendable(&[None, None], 5), 3);
        assert_eq!(first_sendable(&[None, None], 0), 1);
    }
}
