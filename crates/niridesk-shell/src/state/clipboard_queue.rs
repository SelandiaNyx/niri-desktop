//! Per-direction clipboard admission. One ticket travels with the owned bytes
//! through the cross-thread channel and any pending publication acknowledgement.
//! The Wayland dispatch thread and GTK must never block on queue space. The two
//! directions have independent budgets, so capture floods cannot prevent copying.

use std::sync::Arc;

use niridesk_ipc::OsdPayload;
use niridesk_wayland::MAX_CLIPBOARD_BYTES;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::{PasteTarget, SecretBytes};

const CAPACITY: usize = 2 * MAX_CLIPBOARD_BYTES;
const MIN_CHARGE: usize = CAPACITY / 64;

pub(crate) struct ClipboardBudget(Arc<Semaphore>);

impl Default for ClipboardBudget {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(CAPACITY)))
    }
}

#[derive(Debug)]
pub struct ClipboardPacket {
    bytes: SecretBytes,
    _space: OwnedSemaphorePermit,
}

impl ClipboardBudget {
    pub(crate) fn reserve(&self, bytes: SecretBytes) -> Option<ClipboardPacket> {
        if bytes.len() > MAX_CLIPBOARD_BYTES {
            return None;
        }
        // The allocator may reserve far more than len() during pipe reads.
        let charge = u32::try_from(bytes.capacity().max(MIN_CHARGE)).ok()?;
        let space = Arc::clone(&self.0).try_acquire_many_owned(charge).ok()?;
        Some(ClipboardPacket {
            bytes,
            _space: space,
        })
    }
}

impl ClipboardPacket {
    pub(crate) fn data(&self) -> &[u8] {
        self.bytes.as_bytes()
    }
    pub(crate) fn into_vec(self) -> Vec<u8> {
        self.bytes.into_vec()
    }
}

/// Restoring a row must not re-ingest it. For a new text copy, archive and
/// announce only after the compositor has accepted this specific selection.
#[derive(Debug)]
pub enum ClipboardIntent {
    Restore(Option<PasteTarget>),
    Copy {
        revision: u64,
        notice: Option<OsdPayload>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charges_spare_capacity_and_only_releases_after_the_last_event() {
        let budget = ClipboardBudget::default();
        let packet = || budget.reserve(SecretBytes::new(Vec::with_capacity(MAX_CLIPBOARD_BYTES)));
        let a = Arc::new(packet().unwrap());
        let clone = Arc::clone(&a);
        let b = packet().unwrap();
        assert!(packet().is_none());
        drop(a);
        assert!(packet().is_none());
        drop(clone);
        assert!(packet().is_some());
        drop(b);
        assert_eq!(budget.0.available_permits(), CAPACITY);
    }

    #[test]
    fn limits_small_events_independently_in_both_directions() {
        let capture = ClipboardBudget::default();
        let publish = ClipboardBudget::default();
        let tiny = || SecretBytes::new(b"hidden-value".to_vec());
        let events: Vec<_> = (0..64).map(|_| capture.reserve(tiny()).unwrap()).collect();
        assert!(capture.reserve(tiny()).is_none());
        assert!(publish.reserve(tiny()).is_some());
        assert!(!format!("{:?}", events[0]).contains("hidden-value"));
        drop(events);
        assert_eq!(capture.0.available_permits(), CAPACITY);
    }
}
