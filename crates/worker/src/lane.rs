//! One conversation is worked on by one task at a time.
//!
//! Whatever happens to a conversation (a hook event, a request from the panel) only says "look at
//! it again". The task that looks works from what is written down: the events, the host's
//! history, the queued requests. So an event that arrives twice, late or not at all changes
//! nothing about the outcome, and a worker that was stopped in the middle picks up where the
//! records say it was.

use crate::app::{App, lock};
use crate::{steps, sync};
use collab_core::util::now_ms;
use std::sync::Arc;
use std::time::Duration;

/// How often a running turn is read again while a panel is open on it.
const WATCH_EVERY: Duration = Duration::from_secs(3);
/// A panel that has not asked for this long is no longer looking.
const WATCHED_FOR_MS: i64 = 20_000;
/// The host writes a turn down a moment after its hook fires.
const RETRY_AFTER: Duration = Duration::from_millis(700);
const MAX_RETRIES: u32 = 6;
const NAP: Duration = Duration::from_millis(100);

/// What a look at a conversation ended with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Next {
    Done,
    /// The history does not show yet what an event announced.
    Retry,
    /// A turn is running: look again in a while if somebody is watching.
    Watch,
}

impl App {
    /// Something happened in a conversation: look at it, or look again when the look that is
    /// under way is over.
    pub fn kick(&self, thread_id: &str) {
        let Some(app) = self.shared() else { return };
        {
            let mut lanes = lock(&self.lanes);
            if !lanes.running.insert(thread_id.to_string()) {
                lanes.again.insert(thread_id.to_string());
                return;
            }
        }
        let lane = Lane { app, thread_id: thread_id.to_string() };
        tokio::spawn(lane.drive());
    }

    /// A panel asked about this conversation just now.
    pub(crate) fn note_watched(&self, thread_id: &str) {
        let now = now_ms();
        let mut watched = lock(&self.watched);
        watched.retain(|_, at| now - *at < 10 * WATCHED_FOR_MS);
        watched.insert(thread_id.to_string(), now);
    }

    /// A panel is looking at a conversation whose turn is still running. The host fires no hook
    /// while a turn runs, so nothing else would bring the conversation back into view.
    pub(crate) fn follow_running(&self, thread_id: &str) {
        if self.busy_with(thread_id) {
            return;
        }
        if matches!(self.store.thread(thread_id), Ok(Some(thread)) if thread.extra.active_turn.is_some()) {
            self.kick(thread_id);
        }
    }

    fn is_watched(&self, thread_id: &str) -> bool {
        lock(&self.watched).get(thread_id).is_some_and(|at| now_ms() - *at < WATCHED_FOR_MS)
    }

    pub(crate) fn busy_with(&self, thread_id: &str) -> bool {
        lock(&self.lanes).running.contains(thread_id)
    }

    pub(crate) fn asked_again(&self, thread_id: &str) -> bool {
        lock(&self.lanes).again.contains(thread_id)
    }

    /// Wait until no conversation is being worked on.
    #[cfg(test)]
    pub(crate) async fn settle(&self) {
        loop {
            if lock(&self.lanes).running.is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

struct Lane {
    app: Arc<App>,
    thread_id: String,
}

impl Drop for Lane {
    // Also when the task ends in a panic: the conversation must not stay locked.
    fn drop(&mut self) {
        let mut lanes = lock(&self.app.lanes);
        lanes.running.remove(&self.thread_id);
        lanes.again.remove(&self.thread_id);
    }
}

impl Lane {
    async fn drive(self) {
        let (app, thread_id) = (&*self.app, self.thread_id.as_str());
        let mut retries = 0;
        loop {
            lock(&app.lanes).again.remove(thread_id);
            if app.shutting_down() {
                return;
            }
            let next = look(app, thread_id, retries >= MAX_RETRIES).await;
            app.touch();
            let wait = match next {
                Next::Done => None,
                Next::Retry => {
                    retries += 1;
                    Some(RETRY_AFTER)
                }
                Next::Watch if app.is_watched(thread_id) => Some(WATCH_EVERY),
                Next::Watch => None,
            };
            if next != Next::Retry {
                retries = 0;
            }
            if let Some(wait) = wait {
                self.nap(wait).await;
                continue;
            }
            // Leave only if nothing asked for another look in the meantime. The check and the
            // removal happen under one lock, so a kick cannot fall between them.
            let mut lanes = lock(&app.lanes);
            if !lanes.again.contains(thread_id) {
                lanes.running.remove(thread_id);
                return;
            }
        }
    }

    /// Sleep, but not past a new event.
    async fn nap(&self, wait: Duration) {
        let until = tokio::time::Instant::now() + wait;
        while tokio::time::Instant::now() < until && !self.app.asked_again(&self.thread_id) && !self.app.shutting_down() {
            tokio::time::sleep(NAP).await;
        }
    }
}

/// One look: bring the records up to date, do what the conversation calls for, then what the
/// user asked for through the panel.
async fn look(app: &App, thread_id: &str, last_try: bool) -> Next {
    let prepared = sync::prepare(app, thread_id, last_try).await;
    let mut next = Next::Done;
    let mut ctx = match prepared {
        sync::Prepared::Ready(ctx) => Some(ctx),
        sync::Prepared::Retry => return Next::Retry,
        sync::Prepared::Idle(scope) => {
            if scope == sync::Scope::Paused {
                next = watch_or_done(app, thread_id);
            }
            None
        }
    };
    if let Some(ctx) = ctx.as_mut() {
        steps::automatic(app, ctx).await;
        next = watch_or_done(app, thread_id);
    }
    // Requests from the panel are answered even when nothing may be done about them, so that
    // the panel does not wait forever.
    loop {
        // A click after an edit belongs to the next look. Only defer on a fresh
        // kick: a database error alone must never keep restarting the lane.
        if app.asked_again(thread_id)
            && let Some(ctx) = ctx.as_deref_mut()
        {
            ctx.refresh(app);
            let Ok(Some(job)) = app.store.next_job(thread_id) else { break };
            // A request that names its message is done as soon as this snapshot has it. Put off
            // until after the next turn, it would take the place of what was found about that one.
            // Any other request needs the newest message, and all of them need its answer.
            let about = job.payload["turn_id"].as_str().map(str::to_string);
            let about = about.or_else(|| app.store.events(thread_id, 1).ok()?.pop()?.turn_id);
            if ctx.outdated() || about.is_some_and(|id| ctx.snapshot.turn_number(&id).is_none()) || ctx.lock_current(app, ctx.turn_count()).await.is_none() {
                break;
            }
        }
        // The user has said since this look began that nothing of what is there now is to be sent.
        // What was asked for before that is still finished, as long as every turn it is about was
        // begun by then. Anything else is for the next look, which starts from the new limit.
        if let Some(ctx) = ctx.as_deref_mut() {
            ctx.refresh(app);
            if ctx.kept_back() {
                let Ok(Some(job)) = app.store.next_job(thread_id) else { break };
                if ctx.begun < ctx.turn_count() || job.created_ms >= ctx.thread.extra.sent_from_ms() {
                    app.kick(thread_id);
                    break;
                }
            }
        }
        let job = match app.store.take_job(thread_id, now_ms()) {
            Ok(Some(job)) => job,
            Ok(None) => break,
            Err(e) => {
                collab_platform::error!("the request queue could not be read: {e}");
                break;
            }
        };
        if app.shutting_down() {
            // It goes back to the queue on the next start.
            break;
        }
        let ok = steps::requested(app, ctx.as_deref_mut(), &job).await;
        if let Err(e) = app.store.finish_job(job.id, ok, now_ms()) {
            collab_platform::error!("a request could not be closed: {e}");
        }
        app.touch();
    }
    next
}

fn watch_or_done(app: &App, thread_id: &str) -> Next {
    match app.store.thread(thread_id) {
        Ok(Some(thread)) if thread.extra.active_turn.is_some() => Next::Watch,
        _ => Next::Done,
    }
}
