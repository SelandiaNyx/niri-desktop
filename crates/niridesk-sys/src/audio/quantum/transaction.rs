//! One receipt per Studio audio controller. No persistent policy, daemon
//! restart or automatic retry. The prior forced value may be a custom size.
//! PipeWire has no compare-and-set for metadata. Never force a rollback over
//! an unexpected readback from another client.

use super::{ClockIssue, ClockServer, PRESETS, PipeWireServer, Reading};
use ClockIssue::*;
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Clone, Default)]
pub struct ClockSession(Arc<Mutex<Ledger<PipeWireServer>>>);

#[derive(Clone)]
pub struct ClockDocument(Document<PipeWireServer>);

pub struct ClockReview(Request<PipeWireServer>);

#[derive(Clone, PartialEq, Eq)]
struct Document<S> {
    server: S,
    value: Reading,
    generation: u64,
    // None means no undo, Some(None) restores automatic negotiation.
    undo: Option<Option<u32>>,
}

struct Request<S> {
    document: Document<S>,
    target: Option<u32>,
    undo: bool,
}

struct Ledger<S> {
    generation: u64,
    receipt: Option<Document<S>>,
}
impl<S> Default for Ledger<S> {
    fn default() -> Self {
        Self {
            generation: 0,
            receipt: None,
        }
    }
}

impl<S: ClockServer> Document<S> {
    fn review(&self, choice: Option<Option<u32>>) -> Result<Request<S>, ClockIssue> {
        let (target, undo) = match choice {
            None => (self.undo.ok_or(Changed)?, true),
            Some(q) if PRESETS.contains(&q) => (q, false),
            _ => return Err(Unsupported),
        };
        if target == self.value.forced {
            return Err(Unchanged);
        }
        if !self.value.accepts(target) {
            return Err(Unsupported);
        }
        Ok(Request {
            document: self.clone(),
            target,
            undo,
        })
    }
}

impl<S: ClockServer> Ledger<S> {
    fn invalidate(&mut self) {
        self.generation = self.generation.saturating_add(1);
        self.receipt = None;
    }

    async fn load(&mut self, server: S) -> Result<Document<S>, ClockIssue> {
        let value = server.read().await?;
        if let Some(doc) = &self.receipt {
            if doc.server == server && doc.value == value {
                return Ok(doc.clone());
            }
            self.invalidate();
        }
        Ok(Document {
            server,
            value,
            generation: self.generation,
            undo: None,
        })
    }

    async fn commit(&mut self, request: Request<S>) -> Result<Document<S>, ClockIssue> {
        let Request {
            document: doc,
            target,
            undo,
        } = request;
        if doc.generation != self.generation || (undo && self.receipt.as_ref() != Some(&doc)) {
            return Err(Changed);
        }
        if doc.server.read().await? != doc.value {
            self.invalidate();
            return Err(Changed);
        }

        // Consume the current authorization before dispatch. Clearing it on
        // timeout prevents an ambiguous reply from arming a second write.
        self.invalidate();
        let result = doc.server.set(target).await;
        let after = doc.server.read().await.map_err(|_| Unconfirmed)?;
        if result.is_err() || after != doc.value.with(target) {
            return Err(Unconfirmed);
        }
        let updated = Document {
            server: doc.server,
            value: after,
            generation: self.generation,
            undo: (!undo).then_some(doc.value.forced),
        };
        if !undo {
            self.receipt = Some(updated.clone());
        }
        Ok(updated)
    }
}

impl ClockSession {
    pub async fn read(&self) -> Result<ClockDocument, ClockIssue> {
        let mut ledger = self.0.lock().await;
        let server = PipeWireServer::current().await.map_err(|_| Unavailable)?;
        ledger.load(server).await.map(ClockDocument)
    }
    pub async fn apply(&self, review: ClockReview) -> Result<ClockDocument, ClockIssue> {
        let mut ledger = self.0.try_lock().map_err(|_| Busy)?;
        ledger.commit(review.0).await.map(ClockDocument)
    }
}

impl ClockDocument {
    pub fn rate(&self) -> u32 {
        self.0.value.force_rate.unwrap_or(self.0.value.rate)
    }
    pub fn forced(&self) -> Option<u32> {
        self.0.value.forced
    }
    pub fn configured(&self) -> u32 {
        self.0.value.quantum
    }
    pub fn bounds(&self) -> (u32, u32) {
        (self.0.value.min, self.0.value.max)
    }
    pub fn accepts(&self, frames: Option<u32>) -> bool {
        PRESETS.contains(&frames) && self.0.value.accepts(frames)
    }
    pub fn can_undo(&self) -> bool {
        self.0.undo.is_some()
    }
    pub fn review(&self, frames: Option<u32>) -> Result<ClockReview, ClockIssue> {
        self.0.review(Some(frames)).map(ClockReview)
    }
    pub fn undo(&self) -> Result<ClockReview, ClockIssue> {
        self.0.review(None).map(ClockReview)
    }
}

impl ClockReview {
    pub fn undo(&self) -> bool {
        self.0.undo
    }
    pub fn target(&self) -> Option<u32> {
        self.0.target
    }
    pub fn previous(&self) -> Option<u32> {
        self.0.document.value.forced
    }
}

#[cfg(test)]
mod tests;
