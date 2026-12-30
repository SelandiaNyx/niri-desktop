//! Prepare all requested outputs on the Wayland thread. A stale target,
//! changed geometry or missing owner invalidates the entire reservation.
//! Keep the old generation until the same live Shell explicitly commits.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use wayland_client::QueueHandle;

use super::backup::Backup;
use super::playback::Receipt;
use super::{DaemonApp, FAILED_LIFETIME, ManagedChange, ManagedState, WallpaperEvent};
use crate::daemon::WaylandOutputState;
use crate::daemon::app_commands::media_load::validate_wallpaper_media_path;
use crate::image_decode::{MediaKind, classify_media_path};
use crate::ipc::{LoadRequest, normalize_output_target};

const TIMEOUT: Duration = Duration::from_millis(2800);

pub(in crate::daemon) struct Pending {
    pub(super) slots: BTreeMap<u32, Slot>,
    pub(super) revision: u64,
    pub(super) until: Instant,
    load: LoadRequest,
}

pub(super) struct Slot {
    pub(super) receipt: Receipt,
    backup: Backup,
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

fn ready(out: &WaylandOutputState) -> bool {
    out.configured
        && out.announced
        && !out.closed
        && out.renderer.is_some()
        && out.logical_width > 0
        && out.logical_height > 0
}

fn local_media(path: &str) -> bool {
    validate_wallpaper_media_path(path).is_ok()
        && Path::new(path).is_absolute()
        && Path::new(path).is_file()
}

impl Pending {
    fn current(&self, app: &DaemonApp) -> bool {
        if Instant::now() >= self.until
            || !app.pending_outputs.is_empty()
            || !app.managed.as_ref().is_some_and(|s| {
                s.state.revision == self.revision && s.owner.alive() && s.state.pending()
            })
            || app.matching_output_keys(self.load.output.as_deref()).len() != self.slots.len()
        {
            return false;
        }
        self.slots.iter().all(|(key, slot)| {
            let old = &slot.backup.status;
            app.outputs.get(key).is_some_and(|out| {
                ready(out)
                    && out.output_name == old.name
                    && out.logical_width == old.logical_width
                    && out.logical_height == old.logical_height
                    && out.physical_geometry()
                        == (old.physical_width, old.physical_height, old.scale_120)
                    && out.active_path.as_ref() == Some(&self.load.path)
                    && out.media_kind == Some(MediaKind::Video)
            })
        })
    }
}

impl DaemonApp {
    pub(super) fn reserve(
        &mut self,
        next: ManagedState,
        targets: Vec<String>,
        load: LoadRequest,
    ) -> bool {
        if self.pending.is_some()
            || !self.pending_outputs.is_empty()
            || self.should_shutdown
            || !local_media(&load.path)
            || classify_media_path(Path::new(&load.path)) != MediaKind::Video
            || load
                .fallback_image
                .as_deref()
                .is_some_and(|path| !local_media(path))
        {
            return false;
        }
        let keys = self.matching_output_keys(load.output.as_deref());
        let names = keys
            .iter()
            .filter_map(|key| {
                self.outputs
                    .get(key)
                    .filter(|out| ready(out))
                    .map(|out| out.output_name.as_str())
            })
            .collect::<Vec<_>>();
        let selector = normalize_output_target(load.output.as_deref());
        if names.len() != keys.len()
            || !exact_names(names, &targets, selector.as_deref())
            || self
                .outputs
                .iter()
                .any(|(key, out)| !keys.contains(key) && out.active_path.is_some())
        {
            return false;
        }
        let Some(session) = self.managed.as_mut() else {
            return false;
        };
        session.state = next;
        session.empty_until = None;
        let mut staged = load.clone();
        staged.paused = Some(true);
        staged.muted = Some(true);
        staged.layer = None;
        staged.fallback_image = None;
        self.pending = Some(Pending {
            slots: BTreeMap::new(),
            revision: next.revision,
            until: Instant::now() + TIMEOUT,
            load,
        });
        for key in keys {
            let Some(backup) = self.outputs.get_mut(&key).and_then(Backup::capture) else {
                self.cancel_reservation(true);
                break;
            };
            if let Some(pending) = self.pending.as_mut() {
                pending.slots.insert(
                    key,
                    Slot {
                        backup,
                        receipt: Receipt::default(),
                    },
                );
            }
            if self
                .apply_load_to_output(key, &staged, MediaKind::Video, None)
                .is_err()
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
        if !self.decode_reserved() {
            self.cancel_reservation(true);
            return;
        }
        let Some(pending) = self.pending.as_mut() else {
            return;
        };
        if !pending.slots.values().all(|slot| slot.receipt.decoded()) {
            return;
        }
        // Never start showing candidates on the first monitor while the
        // second one may still fail to open the same video.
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
            self.outputs.get_mut(key).is_some_and(|out| {
                slot.receipt
                    .decode(out, &mut self.egl, &pending.load.path)
                    .is_ok()
            })
        })
    }

    pub(in crate::daemon) fn cancel_reservation(&mut self, rejected: bool) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        for (key, slot) in pending.slots {
            if let Some(out) = self.outputs.get_mut(&key) {
                slot.backup.restore(out, &mut self.egl);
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
        if !pending.slots.iter().all(|(key, slot)| {
            self.outputs
                .get_mut(key)
                .is_some_and(|out| slot.backup.activate(out, &pending.load))
        }) {
            self.cancel_reservation(true);
            return false;
        }
        let Some(pending) = self.pending.take() else {
            return false;
        };
        for (key, slot) in pending.slots {
            if let Some(out) = self.outputs.get_mut(&key) {
                slot.backup.commit(out, &mut self.egl, &pending.load);
                if let Some((width, height)) = out.media_dims {
                    let _ = self.event_tx.send(WallpaperEvent::MediaLoaded {
                        output: out.output_name.clone(),
                        path: pending.load.path.clone(),
                        kind: MediaKind::Video,
                        width,
                        height,
                    });
                }
            }
        }
        self.default_media = normalize_output_target(pending.load.output.as_deref())
            .is_none()
            .then_some(pending.load);
        if let Some(session) = self.managed.as_mut() {
            session.state = next;
            session.empty_until = None;
        }
        true
    }
}
