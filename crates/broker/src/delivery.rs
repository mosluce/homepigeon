//! Gets the outbox to the owner without using up the message quota.
//!
//! Every event from the owner brings a handle for one free reply. Handles are
//! held back until there is something to say, but not until they expire: then
//! they are spent on a button, whose tap brings the next handle.

use std::{
    cmp::min,
    collections::HashMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use homepigeon_core::{
    agent::ApprovalId,
    channel::{Button, Channel, ChatId, InboundBody, Outbound, ReplyHandle, SendError},
    sensitive::Sensitive,
};
use homepigeon_store::{Claimed, Delivery, Owner, PendingApproval, StoreError, StoredEvent};
use tokio::{sync::mpsc, time::Instant};
use tokio_util::sync::CancellationToken;

use crate::{Broker, RETRY, approval, text};

/// The setting that allows messages that can cost quota; see [`Push`].
pub const PUSH: &str = "push";
/// Set to a time in Unix seconds when the quota was found to be used up, and
/// emptied when a push works again.
pub const PUSH_QUOTA_EXHAUSTED: &str = "push_quota_exhausted";

const SHOW: &str = "show";
/// The "working" indicator is not worth waiting longer for.
const BUSY_TIMEOUT: Duration = Duration::from_secs(3);
/// For the last messages when shutting down.
const LAST_CALL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Push {
    #[default]
    Off,
    /// Only permission requests.
    Approvals,
    ApprovalsAndResults,
}

impl Push {
    pub fn as_setting(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Approvals => "approvals",
            Self::ApprovalsAndResults => "approvals_and_results",
        }
    }

    /// Anything unknown means off, because pushes can cost money.
    pub fn from_setting(value: Option<&str>) -> Self {
        [Self::Approvals, Self::ApprovalsAndResults]
            .into_iter()
            .find(|push| Some(push.as_setting()) == value)
            .unwrap_or_default()
    }
}

/// One free reply.
pub struct Ticket {
    owner: Owner,
    chat: ChatId,
    handle: ReplyHandle,
    /// When to stop holding it back.
    due: Instant,
    arrived: Instant,
    shown_busy: bool,
    /// For questions to the broker itself, whose answer goes before requests.
    answer_first: bool,
}

/// What the delivery loop remembers.
#[derive(Default)]
struct Progress {
    /// The oldest is first.
    tickets: Vec<Ticket>,
    /// Results up to this one were pushed, or could not be.
    pushed: i64,
    /// When each pending permission request was last shown, or its push tried.
    shown: HashMap<ApprovalId, Instant>,
}

/// The run that a "show result" button asks for, if it is such a button.
pub fn parse_show(action: &str) -> Option<Option<i64>> {
    let rest = action.strip_prefix(SHOW)?;
    if rest.is_empty() {
        return Some(None);
    }
    Some(Some(rest.strip_prefix(':')?.parse().ok()?))
}

fn show_button(label: &str, run: Option<i64>) -> Button {
    let action = run.map_or(SHOW.to_string(), |run| format!("{SHOW}:{run}"));
    Button {
        label: label.into(),
        action: Sensitive::new(action),
    }
}

impl Broker {
    /// Takes the handle out of an event.
    pub(crate) fn ticket(&self, event: &mut StoredEvent) -> Option<Ticket> {
        let age = SystemTime::now()
            .duration_since(event.received_at)
            .unwrap_or_default();
        let answer_first = matches!(&event.body,
            InboundBody::Text(text) if text.expose().trim() == "/status");
        Some(Ticket {
            answer_first,
            arrived: Instant::now(),
            handle: event.reply.take()?,
            owner: Owner {
                channel: event.channel.clone(),
                sender: event.sender.clone(),
            },
            chat: event.chat.clone(),
            due: Instant::now() + self.limits.reply.saturating_sub(age),
            shown_busy: false,
        })
    }

    pub(crate) async fn deliver(
        &self,
        mut incoming: mpsc::UnboundedReceiver<Ticket>,
        done: &CancellationToken,
    ) {
        let last_call = async {
            done.cancelled().await;
            tokio::time::sleep(LAST_CALL).await;
        };
        tokio::select! {
            () = self.deliver_until(&mut incoming, done) => {}
            // What is being sent counts as uncertain at the next start.
            () = last_call => {}
        }
    }

    async fn deliver_until(
        &self,
        incoming: &mut mpsc::UnboundedReceiver<Ticket>,
        done: &CancellationToken,
    ) {
        let mut progress = Progress::default();
        loop {
            let last_round = done.is_cancelled();
            while let Ok(ticket) = incoming.try_recv() {
                progress.tickets.push(ticket);
            }
            match self.step(&mut progress, done).await {
                Ok(true) => continue,
                Ok(false) if last_round => return,
                Ok(false) => {}
                Err(_) if last_round => return,
                Err(error) => {
                    tracing::error!(%error, "nothing can be delivered yet");
                    crate::pause(done).await;
                    continue;
                }
            }
            let due = progress.tickets.iter().map(|ticket| ticket.due).min();
            tokio::select! {
                Some(ticket) = incoming.recv() => progress.tickets.push(ticket),
                () = self.outbox.notified() => {}
                () = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)),
                    if due.is_some() => {}
                () = done.cancelled() => {}
            }
        }
    }

    /// Does one thing, and returns whether there may be more to do right away.
    async fn step(
        &self,
        progress: &mut Progress,
        done: &CancellationToken,
    ) -> Result<bool, StoreError> {
        // A former owner gets no more answers.
        let owner = self.gatekeeper.owner().borrow().clone();
        progress
            .tickets
            .retain(|ticket| Some(&ticket.owner) == owner.as_ref());
        if self.show_request(progress).await? {
            return Ok(true);
        }
        let Progress {
            tickets,
            pushed,
            shown,
            ..
        } = progress;

        let Some(first) = tickets.first() else {
            return self.push_result(pushed, done).await;
        };
        let (channel_id, chat) = (first.owner.channel.clone(), first.chat.clone());
        let Some(channel) = self.channel(&channel_id) else {
            tracing::error!("a message came from a channel that is not set up");
            tickets.remove(0);
            return Ok(true);
        };

        // In this order, a run that ends in between is seen as unfinished, and
        // its result is found. The other way round both would be missed.
        let (unfinished, next) = self
            .db(move |store| {
                let unfinished = store.workload()?.unfinished;
                Ok((unfinished, store.claim_next(&channel_id, &chat)?))
            })
            .await?;
        if let Some(message) = next {
            let ticket = tickets.remove(0);
            // With another handle at hand the owner need not tap for more.
            let only_handle = tickets.is_empty();
            self.send(
                &channel,
                message,
                Some(ticket),
                only_handle,
                unfinished,
                done,
            )
            .await;
            // The message ended the indicator.
            tickets.iter_mut().for_each(|t| t.shown_busy = false);
            return Ok(true);
        }

        if first.answer_first {
            // Another handle carried the answer, so this one is free.
            tickets[0].answer_first = false;
            return Ok(true);
        }
        if first.due <= Instant::now() {
            let ticket = tickets.remove(0);
            if tickets.is_empty() && unfinished.is_some() {
                let message = Outbound {
                    note: None,
                    text: Sensitive::new(text::WORKING.into()),
                    buttons: vec![show_button(text::SHOW_RESULT, unfinished)],
                };
                if let Err(error) = channel.reply(ticket.handle, &message).await {
                    tracing::warn!(%error, "the owner could not be told to wait");
                }
            }
            return Ok(true);
        }
        // While the owner is asked, nothing is being worked on.
        if unfinished.is_some()
            && shown.is_empty()
            && tickets.iter().any(|ticket| !ticket.shown_busy)
        {
            tickets.iter_mut().for_each(|t| t.shown_busy = true);
            let busy = channel.show_busy(&tickets[0].chat);
            if !matches!(tokio::time::timeout(BUSY_TIMEOUT, busy).await, Ok(Ok(()))) {
                tracing::debug!("the working indicator could not be shown");
            }
            // Something may have come up in the meantime.
            return Ok(true);
        }
        Ok(false)
    }

    /// Shows a permission request if there is one that is new, or that was
    /// shown before the owner wrote or tapped something again.
    async fn show_request(&self, progress: &mut Progress) -> Result<bool, StoreError> {
        let Progress { tickets, shown, .. } = progress;
        let (pending, push) = self
            .db(|store| Ok((store.pending_approvals()?, store.setting(PUSH)?)))
            .await?;
        shown.retain(|id, _| pending.iter().any(|p| p.request.id == *id));
        let now = Instant::now();
        let next = |ticket: Option<&Ticket>| {
            pending
                .iter()
                .find(|p| match (shown.get(&p.request.id), ticket) {
                    (None, _) => true,
                    (Some(_), None) => false,
                    (Some(shown), Some(ticket)) => *shown < ticket.arrived || ticket.due <= now,
                })
        };
        let (request, ticket): (&PendingApproval, _) = match tickets.first() {
            Some(ticket) if ticket.answer_first => return Ok(false),
            Some(ticket) => match next(Some(ticket)) {
                Some(request) => (request, Some(tickets.remove(0))),
                None => return Ok(false),
            },
            None if Push::from_setting(push.as_deref()) == Push::Off => return Ok(false),
            None => match next(None) {
                Some(request) => (request, None),
                None => return Ok(false),
            },
        };
        let Some(channel) = self.channel(&request.channel) else {
            // It times out, unless it is decided in the console.
            shown.insert(request.request.id.clone(), now);
            return Ok(true);
        };
        let message = approval::message(&request.request, request.agent.as_deref());
        let is_push = ticket.is_none();
        let result = match ticket {
            Some(ticket) => channel.reply(ticket.handle, &message).await,
            None => {
                let result = channel.push(&request.chat, &message).await;
                self.note_quota(&result).await;
                result
            }
        };
        if let Err(error) = &result {
            tracing::warn!(push = is_push, %error, "a permission request was not shown");
        }
        // A push is tried once. A failed reply is repeated with the next handle.
        if result.is_ok() || is_push {
            shown.insert(request.request.id.clone(), Instant::now());
        }
        tickets.iter_mut().for_each(|t| t.shown_busy = false);
        Ok(true)
    }

    /// Pushes the oldest result the owner has not seen, if they want that.
    async fn push_result(
        &self,
        pushed: &mut i64,
        done: &CancellationToken,
    ) -> Result<bool, StoreError> {
        let after = *pushed;
        let (unfinished, next) = self
            .db(move |store| {
                let unfinished = store.workload()?.unfinished;
                let next = match Push::from_setting(store.setting(PUSH)?.as_deref()) {
                    Push::ApprovalsAndResults => store.claim_result(after)?,
                    Push::Off | Push::Approvals => None,
                };
                Ok((unfinished, next))
            })
            .await?;
        let Some(message) = next else {
            return Ok(false);
        };
        // Tried once only. After a failure it waits for the owner like others.
        *pushed = message.id;
        match self.channel(&message.channel) {
            Some(channel) => {
                self.send(&channel, message, None, true, unfinished, done)
                    .await
            }
            None => self.settle(&message, Delivery::NotSent, done).await,
        }
        Ok(true)
    }

    /// Sends one page of a message, as a reply if there is a ticket and as a
    /// push otherwise, and records the outcome.
    async fn send(
        &self,
        channel: &Arc<dyn Channel>,
        message: Claimed,
        ticket: Option<Ticket>,
        only_handle: bool,
        unfinished: Option<i64>,
        done: &CancellationToken,
    ) {
        let mut pages = channel.paginate(message.body.expose());
        if pages.is_empty() {
            // Nothing is left of it as plain text.
            pages.push(text::NO_REPLY.into());
        }
        // An update may have changed how messages are divided.
        let page = min(message.page, pages.len() - 1);
        let last_page = page + 1 == pages.len();

        let button = if !only_handle {
            None
        } else if !last_page || message.more {
            Some(show_button(text::CONTINUE, message.run))
        } else {
            unfinished.map(|run| show_button(text::SHOW_RESULT, Some(run)))
        };
        let outbound = Outbound {
            note: message
                .maybe_duplicate
                .then(|| text::MAYBE_DUPLICATE.to_string()),
            text: Sensitive::new(pages.swap_remove(page)),
            buttons: button.into_iter().collect(),
        };
        let push = ticket.is_none();
        let result = match ticket {
            Some(ticket) => channel.reply(ticket.handle, &outbound).await,
            None => channel.push(&message.chat, &outbound).await,
        };

        if push {
            self.note_quota(&result).await;
        }
        let delivery = match &result {
            Ok(()) => Delivery::Accepted { last_page },
            Err(SendError::HandleRejected | SendError::QuotaExceeded) => Delivery::NotSent,
            Err(SendError::Rejected(_)) => Delivery::Rejected,
            Err(SendError::Uncertain) => Delivery::Uncertain,
        };
        match result {
            Ok(()) => tracing::info!(message = message.id, page, push, "message delivered"),
            Err(error) => {
                tracing::warn!(message = message.id, push, %error, "message not delivered");
            }
        }
        self.settle(&message, delivery, done).await;
    }

    async fn settle(&self, message: &Claimed, delivery: Delivery, done: &CancellationToken) {
        let (id, maybe_duplicate) = (message.id, message.maybe_duplicate);
        while let Err(error) = self
            .db(move |store| store.settle(id, maybe_duplicate, delivery))
            .await
        {
            tracing::error!(%error, "the outcome of a delivery could not be saved yet");
            if done.is_cancelled() {
                // The next start treats it as uncertain.
                return;
            }
            tokio::time::sleep(RETRY).await;
        }
    }

    /// Remembers whether the quota is used up, for the console.
    async fn note_quota(&self, result: &Result<(), SendError>) {
        let value = match result {
            Ok(()) => String::new(),
            Err(SendError::QuotaExceeded) => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .to_string(),
            Err(_) => return,
        };
        let saved = self
            .db(move |store| store.set_setting(PUSH_QUOTA_EXHAUSTED, &value))
            .await;
        if let Err(error) = saved {
            tracing::warn!(%error, "the state of the quota could not be saved");
        }
    }

    fn channel(&self, id: &homepigeon_core::channel::ChannelId) -> Option<Arc<dyn Channel>> {
        self.channels.iter().find(|c| c.id() == id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_are_recognised() {
        for run in [None, Some(7)] {
            let button = show_button("x", run);
            assert_eq!(parse_show(button.action.expose()), Some(run));
        }
        for other in ["", "paired", "shows", "show:", "show:x", "allow:1"] {
            assert_eq!(parse_show(other), None, "{other}");
        }
    }

    #[test]
    fn push_is_off_unless_clearly_turned_on() {
        for push in [Push::Off, Push::Approvals, Push::ApprovalsAndResults] {
            assert_eq!(Push::from_setting(Some(push.as_setting())), push);
        }
        assert_eq!(Push::from_setting(None), Push::Off);
        assert_eq!(Push::from_setting(Some("true")), Push::Off);
    }
}
