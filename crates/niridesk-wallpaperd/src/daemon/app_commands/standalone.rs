//! Standalone Load and --initial hotplug policy. Only a successfully
//! accepted global request becomes the next connector's template. Static
//! media must fully decode even when no connector is currently ready.
//! Video Load remains an asynchronous request to mpv. Managed layouts use
//! their own reservations, presentation receipts and commit instead.

use std::path::Path;

use super::DaemonApp;
use super::media_load::validate_wallpaper_media_path;
use crate::daemon::WaylandOutputState;
use crate::image_decode::{DecodedImage, MediaKind, classify_media_path, decode_candidate};
use crate::ipc::{IpcResponse, LoadRequest, WallpaperEvent, normalize_output_target};
use crate::renderer::is_valid_rgba_image;

#[derive(Clone)]
pub(in crate::daemon) struct Template {
    load: LoadRequest,
    // An extensionless image may become unreadable or be replaced between
    // hotplugs. Never silently turn a failed static reopen into video.
    kind: MediaKind,
}

impl Template {
    pub(super) fn new(load: LoadRequest) -> Self {
        let kind = classify_media_path(Path::new(&load.path));
        Self { load, kind }
    }

    fn pixels(&self) -> Result<Option<DecodedImage>, String> {
        let path = Path::new(&self.load.path);
        if !path.is_file() || classify_media_path(path) != self.kind {
            return Err("wallpaper is unavailable or changed type".into());
        }
        match self.kind {
            // A very wide, shallow PNG can be small enough to decode but
            // too wide for the renderer. Check even a zero-output queue.
            MediaKind::Image => decode_candidate(path)
                .filter(|image| is_valid_rgba_image(image.width, image.height, image.rgba.len()))
                .map(Some)
                .ok_or_else(|| "could not decode wallpaper image".into()),
            MediaKind::Video => Ok(None),
        }
    }

    /// Only global loads are queued. An absent named connector was never
    /// stored, and reporting it as queued made the caller believe it would
    /// apply later. Ambiguous names must not turn into a multi-screen write.
    fn check_targets(&self, ready: usize, waiting: usize) -> Result<bool, String> {
        let global = normalize_output_target(self.load.output.as_deref()).is_none();
        if !global && (ready != 1 || waiting != 0) {
            return Err("wallpaper output unavailable or ambiguous".into());
        }
        Ok(global)
    }
}

fn ready(out: &WaylandOutputState) -> bool {
    out.configured && !out.closed && out.renderer.is_some()
}

impl DaemonApp {
    pub(super) fn handle_load(&mut self, load: LoadRequest) -> IpcResponse {
        match self.install_standalone(load) {
            Ok(message) => IpcResponse::Ok { message },
            Err(message) => IpcResponse::Error { message },
        }
    }

    fn install_standalone(&mut self, load: LoadRequest) -> Result<String, String> {
        validate_wallpaper_media_path(&load.path)?;
        if let Some(fallback) = &load.fallback_image {
            validate_wallpaper_media_path(fallback)?;
        }
        let (configured, waiting): (Vec<_>, Vec<_>) = self
            .matching_output_keys(load.output.as_deref())
            .into_iter()
            .partition(|key| self.outputs.get(key).is_some_and(ready));
        let candidate = Template::new(load);
        let global = candidate.check_targets(configured.len(), waiting.len())?;
        let image = candidate.pixels()?;
        for &key in &configured {
            self.apply_load_to_output(key, &candidate.load, candidate.kind, image.as_ref())?;
        }

        let path = &candidate.load.path;
        let message = if configured.is_empty() {
            format!("queued '{path}' for next configured output")
        } else {
            format!("loaded '{path}' onto {} output(s)", configured.len())
        };
        if global {
            // Keep the previous template through every fallible operation.
            // An output bound before its first configure needs a later upload.
            self.default_media = Some(candidate);
            for key in waiting {
                if let Some(output) = self.outputs.get_mut(&key) {
                    output.pending_initial_load = true;
                }
            }
        }
        Ok(message)
    }

    pub(in crate::daemon) fn apply_standalone_defaults(&mut self) {
        if self.managed.is_some() {
            return;
        }
        let Some(template) = self.default_media.as_ref() else {
            return;
        };
        let pending: Vec<_> = self
            .outputs
            .iter_mut()
            .filter_map(|(&key, out)| {
                // Consume once even on a failed reopen. Every IPC and frame
                // must not retry the same bad file. An explicit Load can retry.
                (ready(out) && std::mem::take(&mut out.pending_initial_load)).then_some(key)
            })
            .collect();
        if pending.is_empty() {
            return;
        }
        let template = template.clone();
        let pixels = template.pixels();
        for key in pending {
            let result = match &pixels {
                Ok(image) => {
                    self.apply_load_to_output(key, &template.load, template.kind, image.as_ref())
                }
                Err(error) => Err(error.clone()),
            };
            if let Err(error) = result
                && let Some(out) = self.outputs.get(&key)
            {
                let _ = self.event_tx.send(WallpaperEvent::MediaError {
                    output: out.output_name.clone(),
                    path: template.load.path.clone(),
                    error,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd;

    use super::*;
    use crate::image_decode::build_test_png_2x2;
    use niridesk_wayland::virtual_input::create_memfd_with_bytes;

    #[test]
    fn queued_and_reopened_images_require_a_complete_bounded_decode() {
        let png = build_test_png_2x2();
        let good = create_memfd_with_bytes(c"source", &png).unwrap();
        let path = format!("/proc/self/fd/{}", good.as_raw_fd());
        let mut selected = Template::new(LoadRequest::new(path));
        assert_eq!(selected.kind, MediaKind::Image);
        assert!(selected.check_targets(0, 0).unwrap());
        let image = selected.pixels().unwrap().unwrap();
        assert_eq!((image.width, image.height), (2, 2));

        let truncated = create_memfd_with_bytes(c"partial", &png[..png.len() - 12]).unwrap();
        let path = format!("/proc/self/fd/{}", truncated.as_raw_fd());
        let rejected = Template::new(LoadRequest::new(path));
        assert_eq!(rejected.kind, MediaKind::Image);
        assert!(rejected.pixels().is_err());

        let other = create_memfd_with_bytes(c"replaced", b"not an image").unwrap();
        selected.load.path = format!("/proc/self/fd/{}", other.as_raw_fd());
        assert!(selected.pixels().is_err());
    }

    #[test]
    fn only_explicit_global_requests_may_be_queued() {
        let mut template = Template::new(LoadRequest::new("example.png"));
        for name in [None, Some("all"), Some("*")] {
            template.load.output = name.map(String::from);
            assert!(template.check_targets(0, 0).unwrap());
            assert!(template.check_targets(2, 1).unwrap());
        }
        template.load.output = Some("example-output".into());
        assert!(!template.check_targets(1, 0).unwrap());
        for (ready, waiting) in [(0, 0), (0, 1), (2, 0), (1, 1)] {
            assert!(template.check_targets(ready, waiting).is_err());
        }
    }
}
