//! Serialized writes to snapshot-bound audio targets. Native work and
//! publication share the same owned lock, so dropping a GTK future cannot
//! release ordering early while a previous mutation is still in flight.
//! Runtime PipeWire clock controls use a separate, explicit path.

use super::AudioController;
use crate::audio::{AudioChange, AudioIssue, AudioOutcome, AudioSnapshot, SinkInfo, pulse_ops};

impl AudioController {
    pub async fn apply_audio(&self, change: AudioChange) -> AudioOutcome {
        let lock = self.mixer_lock.clone().lock_owned().await;
        let this = self.clone();
        let worker = tokio::task::spawn_blocking(move || {
            let _lock = lock;
            let mut outcome = pulse_ops::apply_blocking(&change, this.is_overamp_enabled());
            let mut cache = this.cache.blocking_write();
            outcome.snapshot.overamp_enabled = this.is_overamp_enabled();
            outcome.snapshot.routes.revision = this.next_revision();
            *cache = outcome.snapshot.clone();
            outcome
        });
        match worker.await {
            Ok(outcome) => outcome,
            Err(_) => {
                let mut cache = self.cache.write().await;
                *cache = AudioSnapshot::default();
                cache.routes.revision = self.next_revision();
                AudioOutcome {
                    snapshot: cache.clone(),
                    result: Err(AudioIssue::Unverified),
                }
            }
        }
    }

    /// Return the next sink after `current_sink_index` in round-robin order, if multiple exist.
    pub fn next_sink_for_input(sinks: &[SinkInfo], current_sink_index: u32) -> Option<&SinkInfo> {
        if sinks.len() < 2 {
            return None;
        }
        let pos = sinks.iter().position(|s| s.index == current_sink_index)?;
        let next = (pos + 1) % sinks.len();
        sinks.get(next).filter(|s| s.index != current_sink_index)
    }
}
