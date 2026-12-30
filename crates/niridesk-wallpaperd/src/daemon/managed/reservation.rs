//! Prepare all requested outputs on the Wayland thread. A stale target,
//! changed geometry or missing owner invalidates the entire reservation.
//! Keep the old generation until the same live Shell explicitly commits.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use wayland_client::QueueHandle;

use super::backup::Backup;
use super::images::Images;
use super::plan::Plan;
use super::playback::Receipt;
use super::{DaemonApp, FAILED_LIFETIME, ManagedChange, ManagedState, WallpaperEvent};
use crate::daemon::WaylandOutputState;
use crate::ipc::{LoadRequest, MediaKind};

const TIMEOUT: Duration = Duration::from_millis(2800);

pub(in crate::daemon) struct Pending {
    pub(super) slots: BTreeMap<u32, Slot>,
    pub(super) revision: u64,
    pub(super) until: Instant,
    pub(super) images: Option<Images>,
    selector: Option<String>,
    pub(super) speaker: Option<u32>,
}

pub(super) struct Slot {
    pub(super) receipt: Receipt,
    pub(super) backup: Backup,
    pub(super) load: LoadRequest,
    pub(super) kind: MediaKind,
    pub(super) palette: Option<WallpaperEvent>,
}

impl Slot {
    pub(super) fn staged(&self) -> LoadRequest {
        let mut load = self.load.clone();
        load.paused = Some(true);
        load.muted = Some(true);
        load.layer = None;
        load.fallback_image = None;
        load
    }
}

/// Prevent both a partial match (a newly plugged output) and a duplicated
/// name silently selecting the first of two distinct Wayland globals.
pub(super) fn exact_names(
    mut actual: Vec<&str>,
    targets: &[String],
    selector: Option<&str>,
) -> bool {
    actual.sort_unstable();
    !actual.is_empty()
        && actual.iter().all(|name| !name.trim().is_empty())
        && actual.windows(2).all(|pair| pair[0] != pair[1])
        && actual == targets
        && selector.is_none_or(|name| actual == [name])
}

pub(super) fn ready(out: &WaylandOutputState) -> bool {
    out.configured
        && out.announced
        && !out.closed
        && out.renderer.is_some()
        && out.logical_width > 0
        && out.logical_height > 0
}

impl Pending {
    fn current(&self, app: &DaemonApp) -> bool {
        if Instant::now() >= self.until
            || !app.pending_outputs.is_empty()
            || !app.managed.as_ref().is_some_and(|s| {
                s.state.revision == self.revision
                    && s.owner.as_ref().is_some_and(|peer| peer.alive())
                    && s.state.pending()
            })
            || app.matching_output_keys(self.selector.as_deref()).len() != self.slots.len()
        {
            return false;
        }
        self.slots.iter().all(|(key, slot)| {
            let old = &slot.backup.status;
            app.outputs.get(key).is_some_and(|out| {
                ready(out)
                    && out.named
                    && out.output_name == old.name
                    && out.logical_width == old.logical_width
                    && out.logical_height == old.logical_height
                    && out.physical_geometry()
                        == (old.physical_width, old.physical_height, old.scale_120)
                    && if slot.kind == MediaKind::Image && !slot.receipt.decoded() {
                        out.active_path == old.active_path && out.media_kind == old.media_kind
                    } else {
                        out.active_path.as_ref() == Some(&slot.load.path)
                            && out.media_kind == Some(slot.kind)
                    }
            })
        })
    }
}

impl DaemonApp {
    pub(super) fn reserve(&mut self, next: ManagedState, plan: Plan) -> bool {
        if self.pending.is_some()
            || !self.pending_outputs.is_empty()
            || self.should_shutdown
            || plan.entries.is_empty()
            || !plan
                .entries
                .keys()
                .all(|key| self.outputs.get(key).is_some_and(Backup::available))
        {
            return false;
        }
        let Some(session) = self.managed.as_mut() else {
            return false;
        };
        let until = Instant::now() + TIMEOUT;
        let Ok(images) = Images::start(
            &plan,
            self.wakeup_write.clone(),
            &mut session.decoder,
            until,
        ) else {
            return false;
        };
        let frozen = session.frozen;
        session.state = next;
        session.empty_until = None;
        self.pending = Some(Pending {
            slots: BTreeMap::new(),
            revision: next.revision,
            until,
            images,
            selector: plan.selector,
            speaker: plan.speaker,
        });
        for (key, (kind, mut load)) in plan.entries {
            let Some(backup) = self.outputs.get_mut(&key).and_then(Backup::capture) else {
                self.cancel_reservation(true);
                break;
            };
            // The regular blend stretches both textures to the same
            // viewport. Cut only this one handoff when the frozen video
            // needs margins. Keep its original FBO intact for Abort.
            if frozen
                && backup.status.media_kind == Some(MediaKind::Video)
                && self
                    .outputs
                    .get(&key)
                    .and_then(|out| out.renderer.as_ref())
                    .and_then(|r| r.frozen_viewport())
                    .is_some()
            {
                load.crossfade_ms = Some(0);
            }
            let slot = Slot {
                backup,
                load,
                kind,
                palette: None,
                receipt: Receipt::default(),
            };
            let staged = slot.staged();
            if let Some(pending) = self.pending.as_mut() {
                pending.slots.insert(key, slot);
            }
            if kind == MediaKind::Video
                && self.apply_load_to_output(key, &staged, kind, None).is_err()
            {
                self.cancel_reservation(true);
                break;
            }
        }
        // The generation was reserved. Even synchronous decoder failures are
        // reported via Inspect on that generation, never a successful commit.
        true
    }

    pub(in crate::daemon) fn advance_reservation(&mut self, qh: &QueueHandle<Self>) {
        let Some(pending) = self.pending.as_ref() else {
            return;
        };
        if !pending.current(self) {
            self.cancel_reservation(false);
            return;
        }
        if self.upload_next_image().is_err() || !self.decode_reserved() {
            self.cancel_reservation(true);
            return;
        }
        // Uploading a large image can consume the remaining reservation.
        // Recheck the deadline and owner before exposing any candidate.
        if !self.pending.as_ref().is_some_and(|p| p.current(self)) {
            self.cancel_reservation(false);
            return;
        }
        let Some(pending) = self.pending.as_mut() else {
            return;
        };
        if !pending.slots.values().all(|slot| slot.receipt.decoded()) {
            return;
        }
        // Never show any proposed source until all images are uploaded
        // and every video has produced an actual decoded frame.
        let now = Instant::now();
        for (&key, slot) in &mut pending.slots {
            let Some(out) = self.outputs.get_mut(&key) else {
                continue;
            };
            if slot
                .receipt
                .present(key, out, &mut self.egl, qh, now)
                .is_err()
            {
                self.cancel_reservation(true);
                break;
            }
        }
    }

    fn decode_reserved(&mut self) -> bool {
        let Some(pending) = self.pending.as_mut() else {
            return false;
        };
        pending.slots.iter_mut().all(|(key, slot)| {
            self.outputs
                .get_mut(key)
                .is_some_and(|out| match slot.kind {
                    MediaKind::Video => slot
                        .receipt
                        .decode(out, &mut self.egl, &slot.load.path)
                        .is_ok(),
                    MediaKind::Image => {
                        !slot.receipt.decoded()
                            || (out.mpv.is_none()
                                && out.media_dims.is_some_and(|(w, h)| {
                                    out.renderer
                                        .as_ref()
                                        .is_some_and(|r| r.can_present_image(&self.egl, w, h))
                                }))
                    }
                })
        })
    }

    pub(in crate::daemon) fn cancel_reservation(&mut self, rejected: bool) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        // Restoring the old framebuffer on owner loss must never briefly
        // resume its old audio before the player is released.
        let freeze = self.should_shutdown
            || self
                .managed
                .as_ref()
                .is_some_and(|session| session.owner.as_ref().is_none_or(|owner| !owner.alive()));
        for (key, mut slot) in pending.slots {
            if let Some(out) = self.outputs.get_mut(&key) {
                if freeze && slot.backup.status.media_kind == Some(MediaKind::Video) {
                    slot.backup.status.paused = true;
                    slot.backup.status.muted = true;
                }
                slot.backup
                    .restore(out, &mut self.egl, slot.receipt.submitted());
                // A failed liveness probe also blocks resumption, but is
                // not proof of death. Keep the actual decoder muted when
                // ownership is still pinned pending a definitive poll.
                if freeze && let Some(player) = out.mpv.as_mut() {
                    let _ = player.set_audio(true, out.volume);
                }
            }
        }
        let change = if rejected {
            ManagedChange::Reject
        } else {
            ManagedChange::Timeout
        };
        if let Some(session) = self.managed.as_mut()
            && let Some(next) = session.state.advance(change)
        {
            session.state = next;
            session.empty_until = next
                .installed
                .is_none()
                .then(|| Instant::now() + FAILED_LIFETIME);
        }
    }

    pub(super) fn commit_reservation(&mut self, next: ManagedState) -> bool {
        if !self.pending.as_ref().is_some_and(|p| {
            p.current(self)
                && p.revision == next.revision
                && !p.slots.is_empty()
                && p.slots.values().all(|slot| slot.receipt.displayed())
        }) {
            self.cancel_reservation(false);
            return false;
        }
        // Re-drain decoder failures before releasing any old player. A
        // matching frame followed by a failed load is not a valid handoff.
        if !self.decode_reserved() {
            self.cancel_reservation(true);
            return false;
        }
        let Some(pending) = self.pending.as_ref() else {
            return false;
        };
        if !pending.current(self) {
            self.cancel_reservation(false);
            return false;
        }
        // Activate muted slots first. No old and new audio tracks can overlap.
        let speaker = pending.speaker;
        let silent = pending
            .slots
            .iter()
            .filter(|(key, _)| Some(**key) != speaker);
        let audible = speaker.and_then(|key| pending.slots.get_key_value(&key));
        if !silent.chain(audible).all(|(key, slot)| {
            self.outputs
                .get_mut(key)
                .is_some_and(|out| slot.backup.activate(out, &slot.load, Some(*key) == speaker))
        }) {
            self.cancel_reservation(true);
            return false;
        }
        let Some(pending) = self.pending.take() else {
            return false;
        };
        for (key, slot) in pending.slots {
            if let Some(out) = self.outputs.get_mut(&key) {
                slot.backup.commit(out, &mut self.egl, &slot.load);
                if let Some((width, height)) = out.media_dims {
                    let _ = self.event_tx.send(WallpaperEvent::MediaLoaded {
                        output: out.output_name.clone(),
                        path: slot.load.path,
                        kind: slot.kind,
                        width,
                        height,
                    });
                }
                if let Some(palette) = slot.palette {
                    out.color_sampled_for_current = true;
                    let _ = self.event_tx.send(palette);
                }
            }
        }
        // Never install a standalone hotplug default from this transaction.
        // Reopening its path later would skip fresh target and owner checks
        // and could start an unpaused player after the screen was locked.
        if let Some(session) = self.managed.as_mut() {
            session.frozen = false;
            session.speaker = speaker;
            session.state = next;
            session.empty_until = None;
        }
        true
    }
}
