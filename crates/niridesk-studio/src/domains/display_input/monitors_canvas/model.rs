//! View model for the display canvas. Keep Niri's observed device intact
//! for stale-device checks. Editable fields become a typed request only.
//! Persistent selectors and VRR policy come from the system backend.

use gio::prelude::ListModelExt;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::niri::display::{DisplayEdit, DisplayTarget, OutputTransform, RefreshPolicy};
use niridesk_sys::{EdidFallbackReason, NiriOutput, NiriOutputMode, OutputIdentityMode};

use crate::runtime::StudioInitialData;

pub(super) const SCALE_PRESETS: [f64; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];
pub(super) const TRANSFORM_SLUGS: [&str; 8] = [
    "normal",
    "90",
    "180",
    "270",
    "flipped",
    "flipped-90",
    "flipped-180",
    "flipped-270",
];

#[derive(Clone)]
pub(in crate::domains::display_input) struct EditableMonitor {
    pub raw: NiriOutput,
    pub selected_mode_idx: usize,
    pub scale: f64,
    pub transform: String,
    pub pos_x: i32,
    pub pos_y: i32,
    pub vrr_enabled: bool,
    pub vrr_on_demand: bool,
    pub identity_mode: OutputIdentityMode,
}

impl EditableMonitor {
    pub(in crate::domains::display_input) fn from_niri(out: NiriOutput) -> Self {
        let selected_mode_idx = out
            .current_mode
            .unwrap_or(0)
            .min(out.modes.len().saturating_sub(1));
        let (scale, transform, pos_x, pos_y) = match out.logical {
            Some(ref l) => (
                l.scale,
                OutputTransform::parse(&l.transform)
                    .map_or_else(|| l.transform.clone(), |tf| tf.kdl().to_owned()),
                l.x,
                l.y,
            ),
            None => (1.0, "normal".into(), 0, 0),
        };
        Self {
            selected_mode_idx,
            scale,
            transform,
            pos_x,
            pos_y,
            vrr_enabled: out.vrr_enabled,
            vrr_on_demand: !out.vrr_enabled,
            identity_mode: OutputIdentityMode::AutoEdid,
            raw: out,
        }
    }

    /// Display-only string. Retain the full, unmodified connector ID for IPC and KDL.
    pub(super) fn display_name(&self) -> String {
        crate::domains::sanitize::sanitize_single_line(&self.raw.name, 32)
    }

    pub(in crate::domains::display_input) fn active_mode(&self) -> Option<&NiriOutputMode> {
        self.raw.modes.get(self.selected_mode_idx)
    }

    pub(in crate::domains::display_input) fn logical_size(&self) -> (u32, u32) {
        if let Some(m) = self.active_mode() {
            let safe_scale = if self.scale.is_finite() {
                self.scale.clamp(0.5, 4.0)
            } else {
                1.0
            };
            let lw = (f64::from(m.width) / safe_scale).round() as u32;
            let lh = (f64::from(m.height) / safe_scale).round() as u32;
            if is_quarter_turn_transform(&self.transform) {
                (lh, lw)
            } else {
                (lw, lh)
            }
        } else if let Some(ref l) = self.raw.logical {
            if is_quarter_turn_transform(&self.transform) != is_quarter_turn_transform(&l.transform)
            {
                (l.height, l.width)
            } else {
                (l.width, l.height)
            }
        } else {
            (0, 0)
        }
    }

    pub(super) fn load_policy(&mut self, target: &DisplayTarget) {
        self.vrr_enabled = target.refresh != RefreshPolicy::Off;
        // Choose on-demand when first enabling VRR. An explicit always-on
        // policy must not be converted by a later scale or position change.
        self.vrr_on_demand = target.refresh != RefreshPolicy::Always;
        self.identity_mode = target.identity;
    }

    pub(super) fn edit(&self) -> Option<DisplayEdit> {
        let observed = DisplayTarget::observed(&self.raw)?;
        self.active_mode()?;
        if !self.scale.is_finite()
            || (observed.scale != self.scale && !(0.5..=4.0).contains(&self.scale))
        {
            return None;
        }
        let refresh = if !self.vrr_enabled {
            RefreshPolicy::Off
        } else if self.vrr_on_demand {
            RefreshPolicy::OnDemand
        } else {
            RefreshPolicy::Always
        };
        Some(DisplayEdit {
            observed: self.raw.clone(),
            target: DisplayTarget {
                mode_index: self.selected_mode_idx,
                scale: self.scale,
                transform: OutputTransform::parse(&self.transform)?,
                position: (self.pos_x, self.pos_y),
                refresh,
                identity: self.identity_mode,
            },
        })
    }
}

pub(super) fn format_selector_hint(
    loc: UiLocale,
    mon: &EditableMonitor,
    peers: &[&NiriOutput],
) -> (String, &'static str) {
    let res = mon.raw.resolve_kdl_selector(peers, mon.identity_mode);
    let reason = match (res.fallback_reason, res.uses_edid) {
        (None, true) => tr(
            loc,
            "按显示器标识匹配，换接口后仍可识别",
            "Match the display even after switching ports",
        ),
        (None, false) => tr(loc, "按物理接口匹配", "Match the physical port"),
        (Some(EdidFallbackReason::PlaceholderSerial), _) => tr(
            loc,
            "型号唯一，按显示器报告的完整标识匹配",
            "Use the full reported identity for this unique model",
        ),
        (Some(EdidFallbackReason::DuplicateModelWithoutSerial), _) => tr(
            loc,
            "多台显示器标识相同，已改用接口名",
            "Multiple displays share this identity. Using the port name.",
        ),
        (Some(EdidFallbackReason::MissingEdid), _) => tr(
            loc,
            "显示器标识不可用，已改用接口名",
            "Display identity unavailable. Using the port name.",
        ),
    };
    (
        crate::domains::sanitize::sanitize_single_line(&res.selector, 128),
        reason,
    )
}

pub(super) fn is_quarter_turn_transform(transform: &str) -> bool {
    OutputTransform::parse(transform)
        .or_else(|| OutputTransform::parse(&transform.trim().to_ascii_lowercase()))
        .is_some_and(OutputTransform::swaps_axes)
}

/// Disabled outputs have a mode list but no active mode. Never let an
/// out-of-bounds index select the first mode or create a phantom display.
pub(super) fn active_outputs(outputs: &[NiriOutput]) -> Vec<EditableMonitor> {
    outputs
        .iter()
        .filter(|output| {
            output
                .current_mode
                .and_then(|idx| output.modes.get(idx))
                .is_some_and(|m| m.width > 0 && m.height > 0 && m.refresh_rate > 0)
                && output.logical.as_ref().is_some_and(|l| {
                    l.has_valid_geometry() && OutputTransform::parse(&l.transform).is_some()
                })
        })
        .cloned()
        .map(EditableMonitor::from_niri)
        .collect()
}

/// Build the initial `EditableMonitor` snapshot and format the Domain 3 hero readout badge.
pub(in crate::domains::display_input) fn initial_monitors_and_hero_summary(
    initial: &StudioInitialData,
    loc: UiLocale,
) -> (Vec<EditableMonitor>, String) {
    let list = active_outputs(&initial.niri_outputs);
    let Some(m) = list.first() else {
        return (
            list,
            tr(loc, "暂无可配置的显示器", "No editable displays").into(),
        );
    };
    let (lw, lh) = m.logical_size();
    let hz = m.active_mode().map_or(0.0, NiriOutputMode::refresh_hz);
    let summary = format!(
        "{} · {}Hz · {:.2}x ({lw}x{lh})",
        m.display_name(),
        hz,
        m.scale
    );
    (list, summary)
}

fn scales_differ(a: f64, b: f64) -> bool {
    if a.is_finite() && b.is_finite() {
        (a - b).abs() > 0.005
    } else {
        // Reflexive for `(NaN, NaN)` and `(±INF, ±INF)`, while catching finite-vs-NaN/INF changes.
        !(a.is_nan() && b.is_nan()) && a != b
    }
}

pub(super) fn monitors_differ(a: &[EditableMonitor], b: &[EditableMonitor]) -> bool {
    if a.len() != b.len() {
        return true;
    }
    a.iter().zip(b.iter()).any(|(x, y)| {
        x.raw.name != y.raw.name
            || x.selected_mode_idx != y.selected_mode_idx
            || scales_differ(x.scale, y.scale)
            || x.transform != y.transform
            || x.pos_x != y.pos_x
            || x.pos_y != y.pos_y
            || x.vrr_enabled != y.vrr_enabled
            || (x.vrr_enabled && x.vrr_on_demand != y.vrr_on_demand)
            || x.identity_mode != y.identity_mode
    })
}

pub(super) fn populate_mode_string_list(list: &gtk4::StringList, mon: &EditableMonitor) {
    while list.n_items() > 0 {
        list.remove(0);
    }
    for mode in &mon.raw.modes {
        let pref = if mode.is_preferred { " ★" } else { "" };
        list.append(&format!(
            "{}x{} @ {}Hz{pref}",
            mode.width,
            mode.height,
            mode.refresh_hz()
        ));
    }
}
