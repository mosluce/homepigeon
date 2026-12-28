//! What the owner of a channel allowed there beyond a single request.
//!
//! What they allowed in the channel is only in memory, so that a restart asks
//! again. Checking a grant and saving what it allows happen under one lock:
//! once [`Grants::revoke`] returned, nothing more is allowed.
//!
//! The yolo mode is a setting of an agent, which can answer in several
//! channels. The store itself checks it while it saves what that allows.

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use homepigeon_core::{
    agent::{ApprovalId, ApprovalRequest},
    channel::{ChannelId, SenderId},
};
use homepigeon_store::{AgentProfile, Grant, Store, StoreError};
use tokio::sync::{Mutex, watch};

use crate::approval::blocking;

/// For whoever shows it to the owner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Allowed {
    /// Everything in the current run.
    pub run: bool,
    /// Everything, for this much longer.
    pub hour: Option<Duration>,
    /// Everything, until it is turned off in the console.
    pub yolo: bool,
}

pub struct Grants {
    length: Duration,
    channel: ChannelId,
    state: Mutex<State>,
}

struct State {
    /// Changes when a grant has to end because someone else took over.
    owner: watch::Receiver<Option<SenderId>>,
    run: Option<Run>,
    hour: Option<Hour>,
}

/// Who works where. What was allowed for an hour does not count elsewhere.
#[derive(Clone, PartialEq, Eq)]
struct Place {
    agent: i64,
    working_dir: PathBuf,
}

struct Run {
    id: i64,
    place: Option<Place>,
    granted: bool,
    /// Requests that the owner was asked about, and that a grant can cover.
    waiting: Vec<ApprovalId>,
    /// The agent was changed since it started.
    outdated: bool,
}

/// What became of a new request.
pub enum Added {
    Allowed,
    Waiting,
    /// The run is over.
    Refused,
}

struct Hour {
    since: Since,
    place: Place,
}

/// Two clocks, because either can stand still or be set back: the first one
/// stops on some systems while the computer sleeps.
#[derive(Clone, Copy)]
struct Since {
    instant: Instant,
    time: SystemTime,
}

impl Since {
    fn now() -> Self {
        Self {
            instant: Instant::now(),
            time: SystemTime::now(),
        }
    }

    /// What is left of `length`, by the clock that got further.
    fn left(self, length: Duration, now: Self) -> Option<Duration> {
        let passed = now.instant.saturating_duration_since(self.instant);
        let passed = passed.max(now.time.duration_since(self.time).unwrap_or_default());
        length.checked_sub(passed).filter(|left| !left.is_zero())
    }
}

impl State {
    /// Forgets what does not count any more.
    fn refresh(&mut self, length: Duration) {
        if self.owner.has_changed().unwrap_or(true) {
            self.owner.mark_unchanged();
            self.revoke();
        }
        self.hour
            .take_if(|hour| hour.since.left(length, Since::now()).is_none());
    }

    fn revoke(&mut self) -> bool {
        let run = self
            .run
            .as_mut()
            .is_some_and(|run| std::mem::take(&mut run.granted));
        self.hour.take().is_some() || run
    }

    fn covers(&self, id: i64) -> Option<Grant> {
        let run = self.run.as_ref().filter(|run| run.id == id)?;
        if run.granted {
            return Some(Grant::Run);
        }
        let hour = self.hour.as_ref()?;
        (run.place.as_ref() == Some(&hour.place)).then_some(Grant::Hour)
    }

    /// Right away, so that they are not shown to the owner any more.
    async fn allow_waiting(&mut self, store: &Arc<Store>, grant: Grant) -> Result<(), StoreError> {
        let Some(run) = &self.run else {
            return Ok(());
        };
        // Those that were decided in the meantime stay as they are.
        let waiting = run.waiting.clone();
        blocking(store, move |store| {
            for id in &waiting {
                store.grant_pending(id, grant)?;
            }
            Ok(())
        })
        .await
    }
}

impl Grants {
    pub fn new(
        length: Duration,
        channel: ChannelId,
        mut owner: watch::Receiver<Option<SenderId>>,
    ) -> Self {
        owner.mark_unchanged();
        Self {
            length,
            channel,
            state: Mutex::new(State {
                owner,
                run: None,
                hour: None,
            }),
        }
    }

    pub async fn run_started(&self, id: i64, agent: Option<&AgentProfile>) {
        self.state.lock().await.run = Some(Run {
            id,
            place: agent.map(|agent| Place {
                agent: agent.id,
                working_dir: agent.working_dir.clone(),
            }),
            granted: false,
            waiting: Vec::new(),
            outdated: false,
        });
    }

    pub async fn run_ended(&self) {
        self.state.lock().await.run = None;
    }

    /// Ends the hour, if it is about this agent. Without one, it is about any.
    pub async fn forget(&self, agent: Option<i64>) {
        let concerns = |place: &Place| agent.is_none_or(|agent| agent == place.agent);
        let mut state = self.state.lock().await;
        state.hour.take_if(|hour| concerns(&hour.place));
        if let Some(run) = &mut state.run {
            run.outdated |= run.place.as_ref().is_some_and(concerns);
        }
    }

    /// Returns `false` if there was nothing to revoke.
    pub async fn revoke(&self) -> bool {
        let mut state = self.state.lock().await;
        state.refresh(self.length);
        let revoked = state.revoke();
        if revoked {
            tracing::info!("the owner wants to be asked again");
        }
        revoked
    }

    pub async fn allowed(&self, store: &Arc<Store>) -> Result<Allowed, StoreError> {
        let mut state = self.state.lock().await;
        state.refresh(self.length);
        let channel = self.channel.clone();
        let agent = blocking(store, move |store| store.channel_agent(&channel)).await?;
        Ok(Allowed {
            yolo: agent.is_some_and(|agent| agent.yolo),
            run: state.run.as_ref().is_some_and(|run| run.granted),
            hour: state
                .hour
                .as_ref()
                .and_then(|hour| hour.since.left(self.length, Since::now())),
        })
    }

    /// The yolo mode of the agent was turned on, or off. The store already
    /// knows, so this is about what waits, or what else it may do: whoever
    /// turns it off wants to be asked again.
    pub async fn yolo_changed(
        &self,
        store: &Arc<Store>,
        agent: i64,
        on: bool,
    ) -> Result<(), StoreError> {
        let mut state = self.state.lock().await;
        let place = state.run.as_ref().and_then(|run| run.place.as_ref());
        let works = place.is_some_and(|place| place.agent == agent);
        if on && works {
            state.allow_waiting(store, Grant::Yolo).await?;
        }
        if !on && (works || state.hour.as_ref().is_some_and(|h| h.place.agent == agent)) {
            state.revoke();
        }
        Ok(())
    }

    /// Allows more if `tap` decided a request of the current run. Returns
    /// whether it did.
    pub async fn grant_if(
        &self,
        store: &Arc<Store>,
        grant: Grant,
        tap: impl Future<Output = Result<bool, StoreError>>,
    ) -> Result<bool, StoreError> {
        let mut state = self.state.lock().await;
        // Before the tap, so that a change during it is noticed later.
        state.refresh(self.length);
        if !tap.await? {
            return Ok(false);
        }
        // Only requests of the run in progress can be decided.
        let Some(run) = &mut state.run else {
            return Ok(true);
        };
        let id = run.id;
        tracing::info!(run = id, ?grant, "the owner allowed more");
        let place = run.place.clone();
        match place.filter(|_| grant == Grant::Hour && !run.outdated) {
            Some(place) => {
                state.hour = Some(Hour {
                    since: Since::now(),
                    place,
                });
            }
            None => run.granted = true,
        }
        if let Some(grant) = state.covers(id) {
            state.allow_waiting(store, grant).await?;
        }
        Ok(true)
    }

    /// Saves a request, as allowed if a grant covers it.
    pub async fn add(
        &self,
        store: &Arc<Store>,
        run: i64,
        request: &ApprovalRequest,
    ) -> Result<Added, StoreError> {
        let mut state = self.state.lock().await;
        state.refresh(self.length);
        let grant = state.covers(run);
        let saved = request.clone();
        let (grant, added) = blocking(store, move |store| {
            if let Some(grant) = grant {
                return Ok((Some(grant), store.add_granted(run, &saved, grant)?));
            }
            // If it is turned on right after this, the request is still in
            // time for `yolo_changed`, which waits for the lock.
            if store.add_granted(run, &saved, Grant::Yolo)? {
                return Ok((Some(Grant::Yolo), true));
            }
            Ok((None, store.add_approval(run, &saved)?))
        })
        .await?;
        Ok(match grant {
            _ if !added => Added::Refused,
            Some(grant) => {
                tracing::info!(run, ?grant, "a request was allowed without asking");
                Added::Allowed
            }
            None => {
                if let Some(run) = state.run.as_mut().filter(|now| now.id == run) {
                    run.waiting.push(request.id.clone());
                }
                Added::Waiting
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn an_hour_ends_by_whichever_clock_gets_there_first() {
        let start = Since::now();
        let later = |instant: u64, time: i64| {
            let moved = Duration::from_secs(time.unsigned_abs());
            Since {
                instant: start.instant + Duration::from_secs(instant),
                time: if time < 0 {
                    start.time - moved
                } else {
                    start.time + moved
                },
            }
        };
        let left = |now| start.left(HOUR, now).map(|left| left.as_secs());
        assert_eq!(left(later(0, 0)), Some(3600));
        assert_eq!(left(later(3599, 3599)), Some(1));
        assert_eq!(left(later(3600, 3600)), None);
        // Asleep for two hours.
        assert_eq!(left(later(60, 7260)), None);
        // The clock was set back.
        assert_eq!(left(later(600, -86400)), Some(3000));
        assert_eq!(left(later(3600, -86400)), None);
    }
}
