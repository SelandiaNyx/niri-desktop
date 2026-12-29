//! Confirmation of a specific data-control publication, shared by ext and zwlr.
//! A successful command enqueue or socket flush does not mean a compositor owns the
//! selection. Match the exact echo while our source is active, and revoke the receipt
//! on replacement, cancellation, a cleared seat, device loss or daemon teardown.

use super::engine::ClipboardWaylandState;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

/// Match an incoming offer against our pending self-echo sentinel tokens.
///
/// Using an exact per-publish sentinel MIME (`x-niridesk-self-*`) prevents a race where
/// another application copies plain text (`text/plain`) right after `set_clipboard` and gets
/// swallowed by a loose overlapping-MIME match.
pub(super) fn consume_own_echo_token(
    offer_mimes: &[String],
    pending_tokens: &mut VecDeque<String>,
) -> bool {
    if pending_tokens.is_empty() {
        return false;
    }
    if let Some(pos) = pending_tokens
        .iter()
        .position(|tok| offer_mimes.iter().any(|m| m == tok))
    {
        pending_tokens.remove(pos);
        return true;
    }
    false
}

pub(super) fn should_skip_selection_common(
    state: &mut ClipboardWaylandState,
    mimes: &[String],
) -> bool {
    if state.suppress_self_selection_reads
        && consume_own_echo_token(mimes, &mut state.pending_own_echo_tokens)
    {
        if state.active_source.is_some()
            && let Some(owner) = &mut state.publication
        {
            owner.offer(mimes);
        }
        return true;
    }
    // A foreign selection, including an unsupported MIME, revokes paste immediately.
    state.publication = None;
    // If our active source was already cancelled/replaced, drop any stale tokens so future offers
    // cannot match outdated state.
    if state.active_source.is_none() {
        state.pending_own_echo_tokens.clear();
    }
    false
}

/// One publication. Waiting is for a background thread only; never block a Wayland
/// dispatcher. No sensitive data or Wayland object is exposed to the waiter.
pub struct SelectionReceipt {
    active: Arc<AtomicBool>,
    echo: Receiver<()>,
}

pub(super) struct Publication {
    active: Arc<AtomicBool>,
    notify: Option<Sender<()>>,
    pub marker: String,
}

impl Publication {
    pub fn pair() -> (Self, SelectionReceipt) {
        let (notify, echo) = mpsc::channel();
        let active = Arc::new(AtomicBool::new(false));
        let receipt = SelectionReceipt {
            active: Arc::clone(&active),
            echo,
        };
        let owner = Self {
            active,
            notify: Some(notify),
            marker: String::new(),
        };
        (owner, receipt)
    }

    pub fn offer(&mut self, mimes: &[String]) {
        if self.marker.is_empty() || !mimes.contains(&self.marker) {
            return;
        }
        if let Some(notify) = self.notify.take() {
            self.active.store(true, Ordering::Release);
            let _ = notify.send(());
        }
    }
}

impl Drop for Publication {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

impl SelectionReceipt {
    pub fn wait_for_confirmation(&self, timeout: Duration) -> bool {
        self.echo.recv_timeout(timeout).is_ok() && self.is_current()
    }

    pub fn is_current(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enqueue_and_foreign_echo_cannot_confirm_selection() {
        let (mut owner, receipt) = Publication::pair();
        owner.marker = "expected".to_owned();
        owner.offer(&["older".to_owned()]);
        assert!(!receipt.wait_for_confirmation(Duration::ZERO));
        owner.offer(&["expected".to_owned()]);
        assert!(receipt.wait_for_confirmation(Duration::ZERO));
        drop(owner);
        assert!(!receipt.is_current());
    }

    #[test]
    fn late_waiter_rejects_expired_or_unpublished_selection() {
        let (mut owner, receipt) = Publication::pair();
        owner.marker = "expired".to_owned();
        owner.offer(&["expired".to_owned()]);
        drop(owner);
        assert!(!receipt.wait_for_confirmation(Duration::ZERO));

        let (owner, receipt) = Publication::pair();
        drop(owner);
        assert!(!receipt.wait_for_confirmation(Duration::ZERO));
    }
}
