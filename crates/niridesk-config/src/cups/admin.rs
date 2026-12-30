//! The only administrative operations are pause, resume and local server
//! default. Bind a digest to the actor, socket and reviewed queues. The
//! helper reconstructs every field independently after authorization;
//! arguments never contain queue names, jobs, files or endpoint addresses.

use super::{Catalog, Client, Issue, Queue, QueueAction, Result, State, wire::Call};
use crate::proof;

pub const VERSION: &str = "cups-v1";

#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    action: QueueAction,
    token: String,
}

impl Request {
    pub fn arguments(&self) -> [String; 3] {
        [
            VERSION.into(),
            self.action.label().into(),
            self.token.clone(),
        ]
    }

    pub fn parse(args: &[String]) -> Option<Self> {
        let [version, verb, token] = args else {
            return None;
        };
        if version != VERSION || !proof::is_token(token) {
            return None;
        }
        let action = match verb.as_str() {
            "pause" => QueueAction::Pause,
            "resume" => QueueAction::Resume,
            "default" => QueueAction::SetDefault,
            _ => return None,
        };
        Some(Self {
            action,
            token: token.clone(),
        })
    }
    pub fn token(&self) -> &str {
        &self.token
    }
}

impl QueueAction {
    fn label(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::SetDefault => "default",
        }
    }
}

impl Queue {
    fn revision(&self) -> String {
        // Each string has a strict ASCII grammar excluding separators.
        // Consumable readings are independent of identity and policy.
        format!(
            "{}:{}:{}:{}:{}:{:?}:{}:{:?}",
            self.key.number,
            self.key.name,
            self.key.uuid,
            self.config,
            self.changed,
            self.state,
            self.accepting,
            self.queued
        )
    }

    fn eligible(&self, action: QueueAction) -> Result<()> {
        if self.config == 0 || self.changed == 0 {
            return Err(Issue::Incomplete);
        }
        if !self.accepting {
            return Err(Issue::Stopped);
        }
        if action == QueueAction::SetDefault {
            return if matches!(self.state, State::Idle | State::Printing) {
                Ok(())
            } else {
                Err(Issue::Stopped)
            };
        }
        // queued-job-count covers the entire queue, not just our jobs.
        // Do not resume or interrupt a known waiting document. IPP
        // has no atomic conditional write, so recheck just before the
        // command and never infer safe undo from the preflight alone.
        if self.queued.ok_or(Issue::Incomplete)? != 0 || self.state == State::Printing {
            return Err(Issue::Busy);
        }
        match (action, self.state) {
            (QueueAction::Pause, State::Idle) | (QueueAction::Resume, State::Paused) => Ok(()),
            (_, State::Stopped) => Err(Issue::Stopped),
            _ => Err(Issue::Changed),
        }
    }
}

#[derive(Clone)]
pub struct Plan {
    actor: u32,
    server: String,
    selected: Queue,
    previous: Option<Queue>,
    request: Request,
}

impl Catalog {
    pub fn plan(&self, queue: &Queue, action: QueueAction) -> Result<Plan> {
        if !self
            .queues
            .iter()
            .any(|present| std::ptr::eq(present, queue))
        {
            return Err(Issue::Changed);
        }
        queue.eligible(action)?;
        let previous = if action == QueueAction::SetDefault {
            if self.is_default(queue) {
                return Err(Issue::Changed);
            }
            self.default
                .as_ref()
                .map_err(|_| Issue::NoDefault)?
                .as_ref()
                .map(|key| self.target(key).cloned())
                .transpose()?
        } else {
            None
        };
        let old = previous.as_ref().map(Queue::revision).unwrap_or_default();
        let input = format!(
            "{}|{}|{}|{}|{}",
            self.actor,
            self.server,
            action.label(),
            queue.revision(),
            old
        );
        let token = proof::content("cups-review-v1", Some(&input));
        Ok(Plan {
            actor: self.actor,
            server: self.server.clone(),
            selected: queue.clone(),
            previous,
            request: Request { action, token },
        })
    }
}

impl Plan {
    pub fn queue(&self) -> &Queue {
        &self.selected
    }
    pub fn action(&self) -> QueueAction {
        self.request.action
    }
    pub fn request(&self) -> &Request {
        &self.request
    }
    pub fn previous(&self) -> Option<&Queue> {
        self.previous.as_ref()
    }

    pub fn can_restore_default(&self) -> bool {
        self.previous
            .as_ref()
            .is_some_and(|old| old.eligible(QueueAction::SetDefault).is_ok())
    }

    pub fn validate(&self, current: &Catalog) -> Result<()> {
        let fresh = current.plan(current.target(&self.selected.key)?, self.action())?;
        if self.request != fresh.request {
            return Err(Issue::Changed);
        }
        Ok(())
    }

    pub fn recheck(&self) -> Result<()> {
        let mut client = Client::user()?;
        self.validate(&client.inventory(client.uid(), self.action() == QueueAction::SetDefault)?)
    }

    pub fn readback(&self) -> Result<Option<Self>> {
        let mut client = Client::user().map_err(|_| Issue::Unverified)?;
        let current = client
            .inventory(client.uid(), self.action() == QueueAction::SetDefault)
            .map_err(|_| Issue::Unverified)?;
        self.verified(&current)
    }

    pub(super) fn verified(&self, current: &Catalog) -> Result<Option<Self>> {
        let before = &self.selected;
        let now = current.target(&before.key).map_err(|_| Issue::Unverified)?;
        if self.actor != current.actor
            || self.server != current.server
            || now.config != before.config
            || now.accepting != before.accepting
        {
            return Err(Issue::Unverified);
        }
        if self.action() == QueueAction::SetDefault {
            if !current.is_default(now) {
                return Err(Issue::Unverified);
            }
            // An external change to the previous destination invalidates
            // its inverse. Never clear or guess a missing system default.
            return Ok(self.previous.as_ref().and_then(|old| {
                let prior = current.target(&old.key).ok()?;
                if prior.revision() != old.revision() || before.revision() != now.revision() {
                    return None;
                }
                current.plan(prior, QueueAction::SetDefault).ok()
            }));
        }
        let (next, inverse) = match self.action() {
            QueueAction::Pause => (State::Paused, QueueAction::Resume),
            QueueAction::Resume => (State::Idle, QueueAction::Pause),
            QueueAction::SetDefault => return Err(Issue::Unverified),
        };
        if now.state != next || now.changed < before.changed {
            return Err(Issue::Unverified);
        }
        // New work can arrive after a valid dispatch. Its presence
        // disables undo instead of resuming or interrupting it later.
        Ok(current.plan(now, inverse).ok())
    }
}

pub(super) fn administer(client: &mut Client, request: &Request, actor: u32) -> Result<()> {
    if client.uid() != 0 || actor == 0 || actor == u32::MAX {
        return Err(Issue::Account);
    }
    let current = client.inventory(actor, request.action == QueueAction::SetDefault)?;
    let mut matching = current
        .queues()
        .iter()
        .filter_map(|queue| current.plan(queue, request.action).ok())
        .filter(|plan| plan.request() == request);
    let plan = matching.next().ok_or(Issue::Changed)?;
    if matching.next().is_some() {
        return Err(Issue::Changed);
    }
    client.call(Call::Admin(request.action, plan.queue().name()))?;
    let after = client
        .inventory(actor, request.action == QueueAction::SetDefault)
        .map_err(|_| Issue::Unverified)?;
    plan.verified(&after)?;
    Ok(())
}

pub fn apply_admin(request: &Request, actor: u32) -> Result<()> {
    administer(&mut Client::admin()?, request, actor)
}
