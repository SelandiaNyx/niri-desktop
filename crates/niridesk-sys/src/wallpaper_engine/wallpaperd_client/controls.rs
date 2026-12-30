//! Gate live controls on the same installation and actual retained media.
//! An extra unconfigured or ambiguous output must not leave an existing
//! player audible through a lock. Only a restrictive operation can use a
//! partial view. It never starts, unmutes, retargets or configures anything.

use std::collections::BTreeSet;

use niridesk_ipc::wallpaper::{ManagedRequest, ManagedState, MediaKind, OutputStatus};
use tokio::time::timeout;

use super::batch::{View, assigned, matches_media};
use super::sanitize::{
    WALLPAPERD_CONTROL_TIMEOUT, WALLPAPERD_PROBE_TIMEOUT, validate_runtime_socket_path,
};
use super::{WallpaperdSession, concrete};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Control {
    Denied,
    QuietOnly,
    Verified,
}

use Control::{Denied, QuietOnly, Verified};

impl WallpaperdSession {
    pub(super) async fn can_control(&self) -> bool {
        self.control_scope().await == Verified
    }

    pub(super) async fn control_scope(&self) -> Control {
        let Ok(known) = self.installed_state() else {
            return Denied;
        };
        if let Some((_, entries)) = self.active_batch_receipt() {
            return match self.observe(known).await {
                Ok(View::Complete(outputs))
                    if outputs
                        .iter()
                        .all(|(target, out)| assigned(entries, target, out))
                        && outputs
                            .iter()
                            .any(|(_, out)| out.media_kind == Some(MediaKind::Video)) =>
                {
                    Verified
                }
                Ok(View::Incomplete(outputs))
                    if retained(&outputs, |out| matches_media(entries, None, out)) =>
                {
                    QuietOnly
                }
                _ => Denied,
            };
        }
        timeout(WALLPAPERD_CONTROL_TIMEOUT, self.single_control_scope(known))
            .await
            .unwrap_or(Denied)
    }

    // The legacy single-source protocol has Status and Inspect but does
    // not require InspectOutputs. Compare both generation reads and each
    // active path, even when the daemon reports only one surviving screen.
    async fn single_control_scope(&self, known: ManagedState) -> Control {
        let Some(active) = &self.active else {
            return Denied;
        };
        if active
            .binding
            .as_ref()
            .is_some_and(|binding| binding.tracks_globals())
        {
            return match self.observe(known).await {
                Ok(View::Complete(outputs))
                    if active.matches_mirror(&outputs).is_ok()
                        && outputs.iter().any(|(_, out)| out.active_path.is_some()) =>
                {
                    Verified
                }
                Ok(View::Incomplete(outputs)) if retained(&outputs, |out| active.owns(out)) => {
                    QuietOnly
                }
                _ => Denied,
            };
        }
        if validate_runtime_socket_path(&self.socket).is_err() {
            return Denied;
        }
        let client = self.client().with_timeout(WALLPAPERD_PROBE_TIMEOUT);
        let inspect = || client.manage(ManagedRequest::Inspect);
        if inspect().await.ok() != Some(known) {
            return Denied;
        }
        let Ok(status) = client.status().await else {
            return Denied;
        };
        if status.pid != active.pid || inspect().await.ok() != Some(known) {
            return Denied;
        }
        let verified = retained(&status.outputs, |out| active.owns(out));
        if !verified {
            return Denied;
        }
        let mut names = BTreeSet::new();
        if status
            .outputs
            .iter()
            .all(|out| concrete(&out.name) && names.insert(&out.name))
        {
            Verified
        } else if active.output_name.is_none() {
            QuietOnly
        } else {
            // The legacy named-output control is not scoped to all outputs.
            // A duplicate selector could reach a different player.
            Denied
        }
    }
}

impl super::ActiveWallpaperdState {
    fn owns(&self, out: &OutputStatus) -> bool {
        out.media_kind == Some(MediaKind::Video)
            && out.active_path.as_deref() == self.video_path.to_str()
            && out.media_width.unwrap_or(0) > 0
            && out.media_height.unwrap_or(0) > 0
            && self
                .output_name
                .as_ref()
                .is_none_or(|name| name == &out.name)
            && self.binding.as_ref().is_some_and(|b| b.has_name(&out.name))
    }
}

fn retained(outputs: &[OutputStatus], matches: impl Fn(&OutputStatus) -> bool) -> bool {
    let mut names = BTreeSet::new();
    let mut video = false;
    for out in outputs {
        if out.active_path.is_none() {
            if out.media_kind.is_some() || out.media_width.is_some() || out.media_height.is_some() {
                return false;
            }
            continue;
        }
        if !concrete(&out.name) || !names.insert(&out.name) || !matches(out) {
            return false;
        }
        video |= out.media_kind == Some(MediaKind::Video);
    }
    video
}
