//! Turns the owner's messages into agent runs, one at a time in each channel.
//!
//! Every answer goes to the outbox, so none is lost if it cannot be delivered
//! right away.

mod approval;
mod delivery;
mod grants;
mod text;

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use async_trait::async_trait;
use homepigeon_core::{
    agent::{
        ApprovalId, ApprovalRequest, Confinement, Decision, Platforms, RunHost, RunRequest,
        SessionId, ToolServer,
    },
    channel::{Channel, ChannelId, InboundBody, SenderId},
};
use homepigeon_store::{
    Choice, Gatekeeper, Queueing, RunEnd, SavedSession, StartedRun, Store, StoreError, StoredEvent,
};
use tokio::sync::{Mutex, Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;

pub use crate::{
    approval::{show_input, summary, visible},
    delivery::Push,
    grants::Allowed,
    text::{agent_error, no_sandbox},
};
use crate::{delivery::Ticket, grants::Grants};

const RETRY: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub run: Duration,
    pub queue: u32,
    /// Messages older than this at startup are not run any more.
    pub waiting: Duration,
    /// How long after a message arrived its reply handle is held back for the
    /// result. LINE asks to use it within a minute.
    pub reply: Duration,
    /// How long the owner has to answer a permission request.
    pub approval: Duration,
    /// What "for an hour" means.
    pub grant: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            run: Duration::from_secs(30 * 60),
            queue: 10,
            waiting: Duration::from_secs(10 * 60),
            reply: Duration::from_secs(50),
            approval: Duration::from_secs(10 * 60),
            grant: Duration::from_secs(60 * 60),
        }
    }
}

/// Serves one channel. Several work side by side without waiting for each other,
/// because all they share is the store and the agent programs.
pub struct Broker {
    store: Arc<Store>,
    channel: Arc<dyn Channel>,
    gatekeeper: Gatekeeper,
    platforms: Arc<dyn Platforms>,
    limits: Limits,
    /// Locked while a run is being started, so `/stop` cannot miss it.
    current: Mutex<Option<Current>>,
    queued: Notify,
    /// There may be something new in the outbox.
    outbox: Arc<Notify>,
    /// Changes whenever a permission request was decided.
    decided: watch::Sender<()>,
    grants: Arc<Grants>,
}

struct Current {
    id: i64,
    since: Instant,
    stop: CancellationToken,
}

#[derive(Debug, Clone, Copy)]
enum StopReason {
    Asked,
    TimedOut,
    /// Whoever sent the message is no longer the owner.
    Disowned,
    Shutdown,
}

impl Broker {
    /// `gatekeeper` must be the one of the same channel.
    pub fn new(
        store: Arc<Store>,
        gatekeeper: Gatekeeper,
        platforms: Arc<dyn Platforms>,
        channel: Arc<dyn Channel>,
        limits: Limits,
    ) -> Self {
        Self {
            grants: Arc::new(Grants::new(
                limits.grant,
                channel.id().clone(),
                gatekeeper.owner(),
            )),
            store,
            gatekeeper,
            platforms,
            channel,
            limits,
            current: Mutex::default(),
            queued: Notify::new(),
            outbox: Arc::default(),
            decided: watch::Sender::new(()),
        }
    }

    /// Works until `shutdown`, which also stops the running agent. Fails only
    /// if the store does not work at the start.
    pub async fn run(&self, shutdown: CancellationToken) -> Result<(), StoreError> {
        let waiting = self.limits.waiting;
        let (uncertain, interrupted, expired) = self
            .in_channel(move |store, channel| {
                Ok((
                    store.release_claims(channel)?,
                    store.interrupt_running(channel, text::INTERRUPTED)?,
                    store.expire_waiting(channel, SystemTime::now(), waiting, text::EXPIRED)?,
                ))
            })
            .await?;
        if uncertain + interrupted + expired > 0 {
            tracing::info!(
                uncertain,
                interrupted,
                expired,
                "unfinished work was given up"
            );
        }
        let (tickets, receiver) = mpsc::unbounded_channel();
        let done = CancellationToken::new();
        tokio::join!(
            self.handle_events(&tickets, &shutdown),
            async {
                self.work(&shutdown).await;
                // Only now, so that the last message can still go out.
                done.cancel();
            },
            self.deliver(receiver, &done),
        );
        Ok(())
    }

    /// Decides a permission request in the name of the owner, for the local
    /// console. Returns `false` if it had already been decided, or comes
    /// from another channel.
    pub async fn decide(&self, id: ApprovalId, allow: bool) -> Result<bool, StoreError> {
        let decision = if allow {
            Decision::Allow
        } else {
            Decision::Deny
        };
        let decided = self
            .in_channel(move |store, channel| store.decide_approval(channel, &id, decision))
            .await?;
        self.decided.send_replace(());
        Ok(decided)
    }

    /// Stops a run in the name of the owner, for the local console. Returns
    /// `false` if it is not running, so that a late click stops nothing else.
    pub async fn stop(&self, run: i64) -> Result<bool, StoreError> {
        let current = self.current.lock().await;
        let Some(current) = current.as_ref().filter(|current| current.id == run) else {
            return Ok(false);
        };
        self.grants.revoke().await;
        // From here on nothing can be approved.
        self.in_channel(Store::void_approvals).await?;
        current.stop.cancel();
        self.decided.send_replace(());
        Ok(true)
    }

    /// Lets another agent answer in the channel, for the local console. The one
    /// before is stopped, and nothing else starts there until it has ended.
    pub async fn choose_agent(&self, agent: i64, consent: bool) -> Result<Choice, StoreError> {
        // Held, so that no run starts in between without being noticed.
        let current = self.current.lock().await;
        let choice = self
            .in_channel(move |store, channel| store.choose_agent(channel, agent, consent))
            .await?;
        if matches!(choice, Choice::Changed(_)) {
            self.grants.forget(None).await;
        }
        if let (Choice::Changed(_), Some(run)) = (choice, &*current) {
            let id = run.id;
            // If that is not known, stopping it is the safe side.
            if !matches!(self.db(move |store| store.is_running(id)).await, Ok(true)) {
                run.stop.cancel();
            }
            self.decided.send_replace(());
        }
        Ok(choice)
    }

    /// What the agent may do without asking.
    pub async fn allowed(&self) -> Result<Allowed, StoreError> {
        self.grants.allowed(&self.store).await
    }

    /// Call after the yolo mode of an agent was turned on or off.
    pub async fn yolo_changed(&self, agent: i64, on: bool) -> Result<(), StoreError> {
        self.grants.yolo_changed(&self.store, agent, on).await?;
        self.decided.send_replace(());
        Ok(())
    }

    /// Ends what was allowed in the channel, but not the run. Returns `false`
    /// if there was nothing to end.
    pub async fn ask_again(&self) -> bool {
        self.grants.revoke().await
    }

    /// Call after an agent was changed, for example to another directory.
    pub async fn agent_changed(&self, agent: i64) {
        self.grants.forget(Some(agent)).await;
    }

    /// Call after what an agent can see was changed. The store already ended
    /// its runs if that is less than before, and this stops what still runs.
    pub async fn scope_changed(&self, agent: i64) {
        // A run that is just starting holds this until it can be stopped.
        let current = self.current.lock().await;
        self.grants.forget(Some(agent)).await;
        if let Some(run) = &*current {
            let id = run.id;
            // If that is not known, stopping it is the safe side.
            if !matches!(self.db(move |store| store.is_running(id)).await, Ok(true)) {
                run.stop.cancel();
            }
            self.decided.send_replace(());
        }
    }

    async fn db<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Store) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || work(&store))
            .await
            .expect("the store does not panic")
    }

    /// For queries that are limited to the channel.
    async fn in_channel<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Store, &ChannelId) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let channel = self.channel.id().clone();
        self.db(move |store| work(store, &channel)).await
    }

    async fn handle_events(
        &self,
        tickets: &mpsc::UnboundedSender<Ticket>,
        shutdown: &CancellationToken,
    ) {
        while !shutdown.is_cancelled() {
            let handled = match self.in_channel(Store::next_event).await {
                Ok(Some(mut event)) => {
                    // Passed on only after the event is marked as handled, so
                    // a restart cannot use the same handle again.
                    let ticket = self.ticket(&mut event);
                    self.handle(event).await.map(|()| {
                        if let Some(ticket) = ticket {
                            let _ = tickets.send(ticket);
                        }
                    })
                }
                Ok(None) => {
                    tokio::select! {
                        () = self.gatekeeper.event_stored() => {}
                        () = shutdown.cancelled() => {}
                    }
                    continue;
                }
                Err(error) => Err(error),
            };
            if let Err(error) = handled {
                tracing::error!(%error, "an event could not be handled yet");
                pause(shutdown).await;
            }
        }
    }

    async fn handle(&self, event: StoredEvent) -> Result<(), StoreError> {
        let id = event.id;
        let answer = match event.body {
            InboundBody::Text(text) => match text.expose().trim() {
                "/stop" => {
                    let revoked = self.grants.revoke().await;
                    let current = self.current.lock().await;
                    match &*current {
                        // The run itself reports that it was stopped.
                        Some(run) => {
                            if self.db(move |store| store.stop_requested(id)).await? {
                                run.stop.cancel();
                                self.decided.send_replace(());
                            }
                            return Ok(());
                        }
                        None if revoked && !self.allowed().await?.yolo => text::ASKING_AGAIN.into(),
                        None => text::NOTHING_TO_STOP.into(),
                    }
                }
                "/status" => {
                    let since = self.current.lock().await.as_ref().map(|run| run.since);
                    let (work, agent) = self
                        .in_channel(|store, channel| {
                            Ok((store.workload(channel)?, store.channel_agent(channel)?))
                        })
                        .await?;
                    let agent = agent.as_ref().map(|agent| agent.name.as_str());
                    let allowed = self.allowed().await?;
                    text::status(since.map(|since| since.elapsed()), work, agent, allowed)
                }
                // Only a button says which request is meant. The request is
                // shown again, and the agent does not get to see this.
                word if text::DECISIONS.contains(&word)
                    && self.in_channel(Store::workload).await?.approvals > 0 =>
                {
                    return self.db(move |store| store.finish_event(id)).await.map(drop);
                }
                // This includes `/new`, which must wait for earlier messages.
                _ => {
                    let limit = self.limits.queue;
                    let queueing = self
                        .db(move |store| store.queue_run(id, limit, text::QUEUED))
                        .await?;
                    match queueing {
                        Queueing::Queued(_) => {
                            self.queued.notify_one();
                            return Ok(());
                        }
                        Queueing::AlreadyHandled => return Ok(()),
                        Queueing::Full => text::QUEUE_FULL.into(),
                    }
                }
            },
            InboundBody::Action(action) => {
                if let Some((request, decision, grant)) = approval::parse_tap(action.expose()) {
                    let tap = self.db(move |store| {
                        store.tap_approval(id, &request, decision, text::REQUEST_GONE)
                    });
                    match grant {
                        Some(grant) => self.grants.grant_if(&self.store, grant, tap).await?,
                        None => tap.await?,
                    };
                    self.decided.send_replace(());
                    return Ok(());
                }
                return match delivery::parse_show(action.expose()) {
                    Some(run) => {
                        self.db(move |store| store.show_again(id, run, text::NOTHING_TO_SHOW))
                            .await
                    }
                    None => self.db(move |store| store.finish_event(id)).await.map(drop),
                };
            }
            InboundBody::Unsupported => text::TEXT_ONLY.into(),
        };
        self.db(move |store| store.answer_event(id, &answer)).await
    }

    async fn work(&self, shutdown: &CancellationToken) {
        let mut owner = self.gatekeeper.owner();
        while !shutdown.is_cancelled() {
            // A change from here on is noticed during the run.
            owner.mark_unchanged();
            let mut current = self.current.lock().await;
            match self.in_channel(Store::start_next_run).await {
                Ok(Some(run)) => {
                    let stop = CancellationToken::new();
                    *current = Some(Current {
                        id: run.id,
                        since: Instant::now(),
                        stop: stop.clone(),
                    });
                    // Before the agent can be changed again.
                    let id = run.id;
                    self.grants.run_started(id, run.agent.as_ref()).await;
                    drop(current);
                    tracing::info!(run = id, "run started");
                    let started_over = run.agent.as_ref().and_then(|agent| {
                        let took_over = run.took_over.map(|n| text::took_over(&agent.name, n));
                        took_over.or(run.narrowed.map(|n| text::narrowed(&agent.name, n)))
                    });
                    let (end, mut message) = self.execute(run, &stop, &mut owner, shutdown).await;
                    if let Some(note) = started_over.filter(|_| end != RunEnd::Interrupted) {
                        message = format!("{note}\n\n{message}");
                    }
                    message = self.with_grants(id, end, message).await;
                    self.finish(id, end, message, shutdown).await;
                }
                Ok(None) => {
                    drop(current);
                    tokio::select! {
                        () = self.queued.notified() => {}
                        () = shutdown.cancelled() => {}
                    }
                }
                Err(error) => {
                    drop(current);
                    tracing::error!(%error, "the next run could not be started yet");
                    pause(shutdown).await;
                }
            }
        }
    }

    /// Tells the owner what was not asked, and what will not be.
    async fn with_grants(&self, run: i64, end: RunEnd, message: String) -> String {
        let granted = self.db(move |store| store.granted_in(run)).await;
        let granted = granted.unwrap_or_else(|error| {
            tracing::error!(%error, run, "the allowed requests could not be counted");
            0
        });
        let hour = match end {
            // They end with this process.
            RunEnd::Interrupted => None,
            // There would be no point in ending the hour.
            _ => match self.allowed().await {
                Ok(allowed) if !allowed.yolo => allowed.hour,
                _ => None,
            },
        };
        match text::granted(granted, hour) {
            note if note.is_empty() => message,
            note => format!("{message}\n\n{note}"),
        }
    }

    /// Saves the result and only then lets `/stop` and `/status` know, so that
    /// they never deny a run that the owner has not heard back from.
    async fn finish(&self, run: i64, end: RunEnd, message: String, shutdown: &CancellationToken) {
        let message = Arc::new(message);
        loop {
            let text = message.clone();
            match self
                .db(move |store| store.finish_run(run, end, &text))
                .await
            {
                Ok(true) => tracing::info!(run, ?end, "run ended"),
                Ok(false) => tracing::info!(run, "run ended after it was given up"),
                Err(error) => {
                    tracing::error!(%error, run, "the result could not be saved yet");
                    pause(shutdown).await;
                    if !shutdown.is_cancelled() {
                        continue;
                    }
                    // The next start reports it as interrupted.
                }
            }
            break;
        }
        self.grants.run_ended().await;
        *self.current.lock().await = None;
        self.outbox.notify_one();
    }

    async fn execute(
        &self,
        run: StartedRun,
        stop: &CancellationToken,
        owner: &mut watch::Receiver<Option<SenderId>>,
        shutdown: &CancellationToken,
    ) -> (RunEnd, String) {
        let Some(profile) = run.agent else {
            return (RunEnd::Failed, text::NO_AGENT.into());
        };
        if run.prompt.expose().trim() == "/new" {
            let cleared = self
                .db(move |store| store.clear_session(&run.channel, &run.chat))
                .await;
            return match cleared {
                Ok(()) => (RunEnd::Succeeded, text::NEW_CONVERSATION.into()),
                Err(error) => internal_error(&error),
            };
        }

        let Some(agent) = self.platforms.get(&profile.kind) else {
            tracing::error!(kind = profile.kind, "there is no such agent program");
            return (RunEnd::Failed, text::CRASHED.into());
        };
        let sandbox = profile.scope.sandbox.then(|| Confinement {
            folders: profile.scope.folders,
            hidden: Vec::new(),
        });
        let working_dir = profile.working_dir;
        if !tokio::fs::metadata(&working_dir)
            .await
            .is_ok_and(|dir| dir.is_dir())
        {
            return (RunEnd::Failed, text::WORKING_DIR_GONE.into());
        }
        let had_session = run.session.is_some();
        let resume = match run.session {
            Some(session) if session.working_dir == working_dir => Some(session.id),
            _ => None,
        };
        let moved = had_session && resume.is_none();

        let cancel = CancellationToken::new();
        let host = Arc::new(Host {
            store: self.store.clone(),
            channel: self.channel.id().clone(),
            run: run.id,
            working_dir: working_dir.clone(),
            limit: self.limits.approval,
            outbox: self.outbox.clone(),
            decided: self.decided.subscribe(),
            grants: self.grants.clone(),
            unanswered: AtomicUsize::new(0),
            stop: stop.clone(),
            cancel: cancel.clone(),
        });
        let request = RunRequest {
            prompt: run.prompt,
            working_dir,
            resume,
            sandbox,
        };
        // In a task of its own, so that a crash ends only this run.
        let mut task = tokio::spawn({
            let (cancel, host) = (cancel.clone(), host.clone());
            async move { agent.run(request, host, cancel).await }
        });
        let time_limit = tokio::time::sleep(self.limits.run);
        tokio::pin!(time_limit);
        let mut stopping = None;
        let result = loop {
            let reason = tokio::select! {
                result = &mut task => break result,
                () = stop.cancelled(), if stopping.is_none() => StopReason::Asked,
                () = &mut time_limit, if stopping.is_none() => StopReason::TimedOut,
                () = shutdown.cancelled(), if stopping.is_none() => StopReason::Shutdown,
                _ = owner.changed(), if stopping.is_none() => {
                    // It may have changed just before this run started.
                    let id = run.id;
                    match self.db(move |store| store.is_running(id)).await {
                        Ok(true) => continue,
                        Ok(false) | Err(_) => StopReason::Disowned,
                    }
                }
            };
            tracing::info!(run = run.id, ?reason, "stopping the run");
            stopping = Some(reason);
            cancel.cancel();
        };

        match (result, stopping) {
            (Ok(Ok(outcome)), _) => {
                let reply = outcome.reply.into_exposed();
                let reply = if reply.trim().is_empty() {
                    text::NO_REPLY.to_string()
                } else {
                    reply
                };
                let mut reply = if moved {
                    format!("{}\n\n{reply}", text::SETTING_CHANGED)
                } else {
                    reply
                };
                let unanswered = host.unanswered.load(Ordering::Relaxed);
                if unanswered > 0 {
                    reply = format!("{reply}\n\n{}", text::unanswered(unanswered));
                }
                (RunEnd::Succeeded, reply)
            }
            (_, Some(StopReason::TimedOut)) => (RunEnd::Failed, text::timed_out(self.limits.run)),
            (_, Some(StopReason::Shutdown)) => (RunEnd::Interrupted, text::INTERRUPTED.into()),
            (_, Some(StopReason::Asked | StopReason::Disowned)) => {
                (RunEnd::Stopped, text::STOPPED.into())
            }
            (Ok(Err(error)), None) => {
                tracing::warn!(%error, run = run.id, "the agent did not finish");
                (RunEnd::Failed, text::agent_error(&error))
            }
            (Err(crash), None) => internal_error(&crash),
        }
    }
}

fn internal_error(error: &dyn std::error::Error) -> (RunEnd, String) {
    tracing::error!(%error, "a run failed inside the broker");
    (RunEnd::Failed, text::CRASHED.into())
}

async fn pause(shutdown: &CancellationToken) {
    tokio::select! {
        () = tokio::time::sleep(RETRY) => {}
        () = shutdown.cancelled() => {}
    }
}

struct Host {
    store: Arc<Store>,
    channel: ChannelId,
    run: i64,
    working_dir: PathBuf,
    limit: Duration,
    outbox: Arc<Notify>,
    decided: watch::Receiver<()>,
    grants: Arc<Grants>,
    unanswered: AtomicUsize,
    /// The owner wants the run to end.
    stop: CancellationToken,
    /// The agent has been told to.
    cancel: CancellationToken,
}

#[async_trait]
impl RunHost for Host {
    async fn session_started(&self, session: &SessionId, missing: &[ToolServer]) {
        let (store, run, missing) = (self.store.clone(), self.run, missing.to_vec());
        let session = SavedSession {
            id: session.clone(),
            working_dir: self.working_dir.clone(),
        };
        let saved =
            tokio::task::spawn_blocking(move || store.set_run_session(run, &session, &missing));
        if !matches!(saved.await, Ok(Ok(()))) {
            tracing::error!(run, "the session could not be saved");
        }
    }

    async fn decide(&self, request: ApprovalRequest) -> Decision {
        // An agent that is being stopped gets nothing more.
        let stopping = self.stop.is_cancelled() || self.cancel.is_cancelled();
        self.ask(request, (!stopping).then_some(&*self.grants))
            .await
    }

    async fn consult(&self, request: ApprovalRequest) -> Decision {
        self.ask(request, None).await
    }
}

impl Host {
    async fn ask(&self, request: ApprovalRequest, grants: Option<&Grants>) -> Decision {
        let decision = approval::ask(self, request, grants)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, run = self.run, "the owner could not be asked");
                Decision::Deny
            });
        if decision == Decision::TimedOut {
            self.unanswered.fetch_add(1, Ordering::Relaxed);
        }
        if self.stop.is_cancelled() {
            // Otherwise the agent could finish with an answer to the refusal.
            self.cancel.cancelled().await;
        }
        decision
    }
}
