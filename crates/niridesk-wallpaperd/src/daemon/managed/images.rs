//! Serial static-image preparation for a managed layout. Keep at most one
//! decoded source in flight, including repeated paths on multiple outputs.
//! A cancelled decoder owns neither GL objects nor the next reservation's
//! result queue. Only its private wakeup pipe may outlive the reservation.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Weak};
use std::time::Instant;

use super::DaemonApp;
use super::plan::Plan;
use crate::image_decode::{DecodedImage, MediaKind, decode_candidate};

struct Frame {
    keys: Vec<u32>,
    pixels: DecodedImage,
    colors: niridesk_design::ColorFieldFrame,
}

pub(super) struct Images {
    frames: Receiver<Option<Frame>>,
    consumed: SyncSender<()>,
    remaining: usize,
}

impl Images {
    pub(super) fn start(
        plan: &Plan,
        wake: Arc<File>,
        busy: &mut Weak<()>,
        until: Instant,
    ) -> Result<Option<Self>, ()> {
        let mut groups = BTreeMap::<String, Vec<u32>>::new();
        for (&key, (kind, load)) in &plan.entries {
            if *kind == MediaKind::Image {
                groups.entry(load.path.clone()).or_default().push(key);
            }
        }
        if groups.is_empty() {
            return Ok(None);
        }
        if busy.upgrade().is_some() {
            return Err(());
        }
        let ticket = Arc::new(());
        *busy = Arc::downgrade(&ticket);
        let remaining = groups.len();
        let (completed, frames) = mpsc::sync_channel(1);
        let (consumed, resume) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("wallpaper-image".into())
            .spawn(move || {
                let _ticket = ticket;
                for (path, keys) in groups {
                    if Instant::now() >= until {
                        return;
                    }
                    let frame = decode_candidate(Path::new(&path)).map(|pixels| {
                        let colors = niridesk_design::extract_color_field_from_rgba(
                            &pixels.rgba,
                            pixels.width,
                            pixels.height,
                        );
                        Frame {
                            keys,
                            pixels,
                            colors,
                        }
                    });
                    let failed = frame.is_none();
                    if completed.send(frame).is_err() {
                        return;
                    }
                    let _ = (&*wake).write(&[1]);
                    // Do not start another decode while its predecessor still
                    // occupies the upload queue. Dropping Images cancels the rest.
                    if failed
                        || resume
                            .recv_timeout(until.saturating_duration_since(Instant::now()))
                            .is_err()
                    {
                        return;
                    }
                }
            })
            .map_err(|_| ())?;
        Ok(Some(Self {
            frames,
            consumed,
            remaining,
        }))
    }

    fn take(&mut self) -> Result<Option<Frame>, ()> {
        if self.remaining == 0 {
            return Ok(None);
        }
        match self.frames.try_recv() {
            Ok(Some(frame)) => {
                self.remaining -= 1;
                Ok(Some(frame))
            }
            Ok(None) | Err(TryRecvError::Disconnected) => Err(()),
            Err(TryRecvError::Empty) => Ok(None),
        }
    }
}

impl DaemonApp {
    pub(super) fn upload_next_image(&mut self) -> Result<(), ()> {
        let Some(images) = self.pending.as_mut().and_then(|p| p.images.as_mut()) else {
            return Ok(());
        };
        let Some(Frame {
            keys,
            pixels,
            colors,
        }) = images.take()?
        else {
            return Ok(());
        };
        for key in keys {
            let slot = self
                .pending
                .as_ref()
                .and_then(|p| p.slots.get(&key))
                .ok_or(())?;
            if slot.kind != MediaKind::Image || slot.receipt.decoded() {
                return Err(());
            }
            let staged = slot.staged();
            self.apply_load_to_output(key, &staged, MediaKind::Image, Some(&pixels))
                .map_err(|_| ())?;
            let slot = self
                .pending
                .as_mut()
                .and_then(|p| p.slots.get_mut(&key))
                .ok_or(())?;
            slot.palette = Some(crate::color_sample::frame_to_color_field_event(
                slot.backup.status.name.clone(),
                slot.load.path.clone(),
                &colors,
                true,
            ));
            slot.receipt.note_image();
        }
        drop(pixels);
        let images = self
            .pending
            .as_ref()
            .and_then(|p| p.images.as_ref())
            .ok_or(())?;
        images.consumed.try_send(()).map_err(|_| ())
    }
}
