//! Bind one source or a complete heterogeneous layout to specific live
//! Wayland globals. No decoder starts until the entire selection is valid.
//! Even in mirror mode a reservation authorizes only its current targets.
//! A later hotplug must use the owner's current lock and playback policy.

use std::collections::BTreeMap;
use std::path::Path;

use super::DaemonApp;
use super::reservation::{exact_names, ready};
use crate::daemon::app_commands::media_load::validate_wallpaper_media_path;
use crate::image_decode::{MediaKind, classify_media_path};
use crate::ipc::{LoadRequest, ManagedAssignment, ManagedOutput, normalize_output_target};

pub(super) struct Plan {
    pub(super) entries: BTreeMap<u32, (MediaKind, LoadRequest)>,
    pub(super) selector: Option<String>,
    pub(super) speaker: Option<u32>,
}

fn local_media(path: &str) -> bool {
    validate_wallpaper_media_path(path).is_ok()
        && Path::new(path).is_absolute()
        && Path::new(path).is_file()
}

impl DaemonApp {
    pub(super) fn layout(&self) -> Option<Vec<ManagedOutput>> {
        if !self.pending_outputs.is_empty() || self.should_shutdown {
            return None;
        }
        let mut outputs = Vec::with_capacity(self.outputs.len());
        for (&global, output) in &self.outputs {
            if !ready(output) || !output.named {
                return None;
            }
            let (width, height, scale_120) = output.physical_geometry();
            outputs.push(ManagedOutput {
                global,
                name: output.output_name.clone(),
                logical: [output.logical_width, output.logical_height],
                physical: [width, height],
                scale_120,
            });
        }
        outputs.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        ManagedOutput::valid_layout(&outputs).then_some(outputs)
    }

    pub(super) fn batch_plan(&self, entries: Vec<ManagedAssignment>) -> Option<Plan> {
        if !ManagedAssignment::valid_batch(&entries)
            || self.layout()?.iter().ne(entries.iter().map(|e| &e.target))
        {
            return None;
        }
        let mut plan = Plan {
            entries: BTreeMap::new(),
            selector: None,
            speaker: None,
        };
        for entry in entries {
            let path = &entry.load.path;
            if !local_media(path) || classify_media_path(Path::new(path)) != entry.kind {
                return None;
            }
            // A later live unmute must not fan a single audio track out
            // across every player. The first video in canonical order is
            // stable across an arbitrary compositor enumeration order.
            let global = entry.target.global;
            if entry.kind == MediaKind::Video {
                plan.speaker.get_or_insert(global);
            }
            plan.entries.insert(global, (entry.kind, entry.load));
        }
        Some(plan)
    }

    pub(super) fn single_plan(&self, targets: Vec<String>, load: LoadRequest) -> Option<Plan> {
        if self.layout().is_none()
            || !local_media(&load.path)
            || classify_media_path(Path::new(&load.path)) != MediaKind::Video
            || load
                .fallback_image
                .as_deref()
                .is_some_and(|path| !local_media(path))
        {
            return None;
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
            return None;
        }
        let speaker = keys.iter().copied().find(|key| {
            self.outputs
                .get(key)
                .is_some_and(|out| Some(&out.output_name) == targets.first())
        })?;
        let entries = keys
            .into_iter()
            .map(|key| (key, (MediaKind::Video, load.clone())))
            .collect();
        Some(Plan {
            entries,
            selector,
            speaker: Some(speaker),
        })
    }
}
