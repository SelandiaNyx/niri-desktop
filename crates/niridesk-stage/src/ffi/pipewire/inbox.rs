//! Single-producer PipeWire samples and a coalesced Linux eventfd wakeup.
//!
//! An idle renderer can block indefinitely in poll. The first non-silent
//! batch signals it, then each wl_surface frame paces consumption. No
//! locking, waiting, logging or allocation on the audio callback thread.

use std::{
    fs::File,
    io::{self, Read, Write},
    os::fd::{AsFd, BorrowedFd, FromRawFd},
    sync::atomic::{AtomicBool, Ordering},
};

use super::dsp::{SILENCE_AMPLITUDE_EPS, SpscAudioRing};

pub(super) struct AudioInbox {
    pub(super) ring: SpscAudioRing,
    counter: File,
    enabled: AtomicBool,
    armed: AtomicBool,
}

impl AudioInbox {
    pub(super) fn new() -> io::Result<Self> {
        // SAFETY: eventfd takes integer arguments only. Its single counter
        // is nonblocking for both the RT writer and the poll-loop reader.
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful eventfd call returned a new descriptor
        // owned exclusively by this File. The monitor stops callbacks first.
        let counter = unsafe { File::from_raw_fd(fd) };
        Ok(Self {
            counter,
            ring: SpscAudioRing::new(),
            enabled: AtomicBool::new(true),
            armed: AtomicBool::new(false),
        })
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    pub(super) fn set_enabled(&self, enabled: bool) -> bool {
        if self.enabled.swap(enabled, Ordering::AcqRel) == enabled {
            return false;
        }
        self.armed.store(false, Ordering::Release);
        true
    }

    /// Producer only. While the renderer sleeps, zeros must neither wake
    /// it nor fill the ring and crowd out the next actual sound.
    pub(super) fn publish(&self, samples: &[f32]) {
        if !self.enabled() {
            return;
        }
        let audible = samples
            .iter()
            .any(|v| v.is_finite() && v.abs() > SILENCE_AMPLITUDE_EPS);
        if !audible && self.armed.load(Ordering::Acquire) {
            return;
        }
        let _ = self.ring.push(samples);
        if audible {
            self.notify();
        }
    }

    fn notify(&self) {
        // A publisher which sees false still releases the just-pushed data
        // to the consumer's swap(true). This closes the drain-to-poll race.
        if self.armed.swap(false, Ordering::AcqRel)
            && let Err(error) = (&self.counter).write(&1u64.to_ne_bytes())
            && error.kind() != io::ErrorKind::WouldBlock
        {
            // eventfd accepts all eight bytes or fails. Overflow is already
            // readable. For any other failure,
            // let the next batch signal without spinning in the RT thread.
            self.armed.store(true, Ordering::Release);
        }
    }

    /// Consumer only. Clear the old signal before arming. A batch that won
    /// the race just before arming is observed by the ring recheck. A batch
    /// arriving afterwards signals its own wakeup.
    pub(super) fn prepare_poll(&self, frame_pending: bool) -> Option<BorrowedFd<'_>> {
        if frame_pending || !self.enabled() {
            self.armed.store(false, Ordering::Release);
            return None;
        }
        let _ = (&self.counter).read(&mut [0u8; 8]);
        let _ = self.armed.swap(true, Ordering::AcqRel);
        if !self.ring.is_empty() {
            self.notify();
        }
        Some(self.counter.as_fd())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(inbox: &AudioInbox) -> u64 {
        let mut bytes = [0; 8];
        match (&inbox.counter).read(&mut bytes) {
            Ok(8) => u64::from_ne_bytes(bytes),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => 0,
            other => panic!("unexpected counter read {other:?}"),
        }
    }

    #[test]
    fn quiet_batches_never_fill_a_sleeping_ring_or_signal() {
        let inbox = AudioInbox::new().unwrap();
        assert!(inbox.prepare_poll(false).is_some());
        for _ in 0..10_000 {
            inbox.publish(&[0.0, f32::NAN, SILENCE_AMPLITUDE_EPS, -SILENCE_AMPLITUDE_EPS]);
        }
        assert_eq!(count(&inbox), 0);
        assert!(inbox.ring.is_empty());
        for _ in 0..12 {
            inbox.publish(&[0.2, -0.1]);
        }
        assert_eq!(count(&inbox), 1);
        assert_eq!(inbox.ring.len(), 24);
    }

    #[test]
    fn onsets_before_arming_or_during_frame_pacing_are_not_lost() {
        let inbox = AudioInbox::new().unwrap();
        inbox.publish(&[0.1]);
        assert_eq!(count(&inbox), 0);
        assert!(inbox.prepare_poll(false).is_some());
        assert_eq!(count(&inbox), 1);
        assert_eq!(inbox.ring.pop(&mut [0.0; 2]), 1);
        assert!(inbox.prepare_poll(true).is_none());
        inbox.publish(&[0.3]);
        assert_eq!(count(&inbox), 0);
        assert!(inbox.prepare_poll(false).is_some());
        assert_eq!(count(&inbox), 1);
        assert_eq!(inbox.ring.pop(&mut [0.0; 2]), 1);
        assert!(inbox.set_enabled(false));
        assert!(inbox.prepare_poll(false).is_none());
        inbox.publish(&[0.9]);
        assert!(inbox.ring.is_empty());
        assert!(inbox.set_enabled(true));
        assert!(inbox.prepare_poll(false).is_some());
        inbox.publish(&[0.8]);
        assert_eq!(count(&inbox), 1);
    }
}
