//! Opt-in synthetic protocol actor for downstream socket tests. It never
//! runs in the Wayland daemon. A virtual frame is explicit in this fixture,
//! and retirement is denied because the process belongs to the test runner.

use super::*;
use crate::ipc::{LoadRequest, ManagedChange, ManagedRequest, ManagedState};

pub(super) fn install(output: &mut OutputStatus, load: &LoadRequest) {
    let kind = classify_media_path(Path::new(&load.path));
    output.active_path = Some(load.path.clone());
    output.media_kind = Some(kind);
    if let Some(fit) = load.fit_mode {
        output.requested_fit_mode = fit;
    }
    if let Some(finite) = load.finite_playback {
        output.finite_playback = finite;
    }
    if let Some(paused) = load.paused {
        output.paused = paused;
    }
    if let Some(muted) = load.muted {
        output.muted = muted;
    }
    if let Some(vol) = load.volume {
        output.volume = vol.min(100);
    }
    if let Some(speed) = load.speed
        && speed.is_finite()
    {
        output.speed = speed.clamp(0.25, 4.0);
    }
    if let Some(layer) = load.layer {
        output.layer = layer;
    }
    output.effective_fit_mode = resolve_effective_fit_mode(
        output.requested_fit_mode,
        Some((3840, 2160)),
        Some((output.physical_width, output.physical_height)),
    );
    output.frame_callbacks_active = kind == MediaKind::Video && !output.paused;
    output.media_width = Some(3840);
    output.media_height = Some(2160);
}

pub(super) fn announce(output: &OutputStatus, events: &broadcast::Sender<WallpaperEvent>) {
    if let (Some(path), Some(kind)) = (&output.active_path, output.media_kind) {
        let _ = events.send(WallpaperEvent::MediaLoaded {
            output: output.name.clone(),
            path: path.clone(),
            kind,
            width: 3840,
            height: 2160,
        });
    }
}

pub(super) struct VirtualRenderer {
    state: ManagedState,
    rollback: Option<OutputStatus>,
}

impl VirtualRenderer {
    pub(super) fn new() -> Self {
        Self {
            state: ManagedState::initial(std::process::id()),
            rollback: None,
        }
    }

    pub(super) fn handle(
        &mut self,
        request: ManagedRequest,
        output: &mut OutputStatus,
        events: &broadcast::Sender<WallpaperEvent>,
    ) -> IpcResponse {
        if request == ManagedRequest::Inspect {
            return IpcResponse::Managed { state: self.state };
        }
        let Some(next) = request
            .reply()
            .filter(|_| request.expected() == Some(self.state))
        else {
            return super::super::managed::refused();
        };
        match request {
            ManagedRequest::Claim { .. } => self.state = next,
            ManagedRequest::Prepare { targets, load, .. } if targets == [output.name.clone()] => {
                self.rollback = Some(output.clone());
                install(output, &load);
                let Some(displayed) = next.advance(ManagedChange::Display) else {
                    return super::super::managed::refused();
                };
                self.state = displayed;
            }
            ManagedRequest::Commit { .. } => {
                self.rollback = None;
                self.state = next;
                announce(output, events);
            }
            ManagedRequest::Abort { .. } => {
                if let Some(old) = self.rollback.take() {
                    *output = old;
                }
                self.state = next;
            }
            _ => return super::super::managed::refused(),
        }
        IpcResponse::Managed { state: next }
    }
}
