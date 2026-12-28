//! Pure view-model (`EditableMonitor`), EDID selector hint formatting, KDL `on-demand` VRR
//! parsing, and list diff helpers for the multi-monitor spatial canvas.
//!
//! - **Owns**: `SCALE_PRESETS`, `TRANSFORM_SLUGS`, `EditableMonitor`, `format_selector_hint`,
//!   `is_quarter_turn_transform`, `fallback_preview_output`, `parse_display_kdl_vrr_on_demand`,
//!   `initial_monitors_and_hero_summary`, `monitors_differ`, and `populate_mode_string_list`.
//! - **Does NOT own**: Cairo rendering (`canvas_draw.rs`), GTK layout (`card_ui.rs`), or IPC.

use gio::prelude::ListModelExt;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DisplayOutputConfig, EdidFallbackReason, NiriLogicalOutput, NiriOutput, NiriOutputMode,
    OutputIdentityMode,
};

use crate::runtime::StudioInitialData;

pub(super) const SCALE_PRESETS: [f64; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];
pub(super) const TRANSFORM_SLUGS: [&str; 4] = ["normal", "90", "180", "270"];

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
            Some(ref l) => (l.scale, l.transform.to_ascii_lowercase(), l.x, l.y),
            None => (1.0, "normal".into(), 0, 0),
        };
        Self {
            selected_mode_idx,
            scale,
            transform,
            pos_x,
            pos_y,
            vrr_enabled: out.vrr_enabled,
            vrr_on_demand: true,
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
        } else if is_quarter_turn_transform(&self.transform) {
            (1080, 1920)
        } else {
            (1920, 1080)
        }
    }

    pub(in crate::domains::display_input) fn to_display_config(
        &self,
        peers: &[&NiriOutput],
    ) -> DisplayOutputConfig {
        let mode = self
            .active_mode()
            .map(|m| format!("{}x{}@{:.3}", m.width, m.height, m.refresh_hz()));
        let resolved = self.raw.resolve_kdl_selector(peers, self.identity_mode);
        DisplayOutputConfig {
            name: self.raw.name.clone(),
            enabled: true,
            mode,
            scale: if self.scale.is_finite() {
                self.scale.clamp(0.5, 4.0)
            } else {
                1.0
            },
            transform: self.transform.clone(),
            position: Some((self.pos_x, self.pos_y)),
            vrr_enabled: self.vrr_enabled,
            vrr_on_demand: self.vrr_on_demand,
            match_selector: Some(resolved.selector),
            identity_mode: self.identity_mode,
        }
    }
}

pub(super) fn format_selector_hint(
    loc: UiLocale,
    mon: &EditableMonitor,
    peers: &[&NiriOutput],
) -> (String, &'static str) {
    let res = mon.raw.resolve_kdl_selector(peers, mon.identity_mode);
    let reason = match (loc, res.fallback_reason, res.uses_edid) {
        (UiLocale::ZhCn, None, true) => "将按 EDID 厂商/型号/序列号持久化匹配（换插口不串屏）",
        (UiLocale::EnUs, None, true) => {
            "Matched persistently by EDID make/model/serial across port swaps"
        }
        (UiLocale::ZhCn, None, false) => "已固定按物理显示接口名持久化写入配置",
        (UiLocale::EnUs, None, false) => "Matched persistently by physical connector name",
        (UiLocale::ZhCn, Some(EdidFallbackReason::PlaceholderSerial), _) => {
            "固件序列号为占位值且型号唯一，已安全降级为厂商与型号匹配"
        }
        (UiLocale::EnUs, Some(EdidFallbackReason::PlaceholderSerial), _) => {
            "Placeholder firmware serial with unique model; matched by make and model"
        }
        (UiLocale::ZhCn, Some(EdidFallbackReason::DuplicateModelWithoutSerial), _) => {
            "同型号多屏缺少唯一序列号，已自动回退物理接口名防串屏"
        }
        (UiLocale::EnUs, Some(EdidFallbackReason::DuplicateModelWithoutSerial), _) => {
            "Duplicate model without unique serial; fell back to connector name"
        }
        (UiLocale::ZhCn, Some(EdidFallbackReason::MissingEdid), _) => {
            "显示器未上报有效 EDID，已自动回退物理接口名"
        }
        (UiLocale::EnUs, Some(EdidFallbackReason::MissingEdid), _) => {
            "Valid EDID unavailable; fell back to connector name"
        }
    };
    (res.selector, reason)
}

pub(super) fn is_quarter_turn_transform(transform: &str) -> bool {
    matches!(
        transform.trim().to_ascii_lowercase().as_str(),
        "90" | "270" | "flipped-90" | "flipped-270"
    )
}

pub(super) fn fallback_preview_output() -> NiriOutput {
    NiriOutput {
        name: "Display-1".into(),
        make: String::new(),
        model: String::new(),
        serial: None,
        physical_size: Some([530, 300]),
        modes: vec![NiriOutputMode {
            width: 1920,
            height: 1080,
            refresh_rate: 60_000,
            is_preferred: true,
        }],
        current_mode: Some(0),
        is_custom_mode: false,
        vrr_supported: false,
        vrr_enabled: false,
        logical: Some(NiriLogicalOutput {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale: 1.0,
            transform: "normal".into(),
        }),
    }
}

/// Parse per-output `variable-refresh-rate on-demand=...` hints from `conf/display-settings.kdl`
/// so opening the Multi-Monitor Canvas preserves Always-On VRR instead of silently overwriting it
/// back to On-Demand VRR.
pub(super) fn parse_display_kdl_vrr_on_demand(kdl: &str) -> std::collections::HashMap<String, bool> {
    let mut map = std::collections::HashMap::new();
    let mut current_output: Option<String> = None;
    let mut brace_depth: i32 = 0;

    for raw in kdl.lines() {
        let line = raw.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if brace_depth == 0
            && let Some(rest) = line.strip_prefix("output")
            && rest.starts_with(|c: char| c.is_ascii_whitespace())
            && rest.trim_start().starts_with('"')
            && let Some(first_q) = rest.find('"')
            && let Some(rel_end) = rest[first_q + 1..].find('"')
        {
            current_output = Some(rest[first_q + 1..first_q + 1 + rel_end].to_string());
        }
        if let Some(ref out_name) = current_output
            && line.contains("variable-refresh-rate")
        {
            // Handle whitespace around `=` (`on-demand = true`) and inline single-line blocks.
            let compact: String = line.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            let on_demand = compact.contains("on-demand=true");
            map.insert(out_name.clone(), on_demand);
        }
        brace_depth += line.matches('{').count() as i32;
        brace_depth -= line.matches('}').count() as i32;
        if brace_depth <= 0 {
            brace_depth = 0;
            current_output = None;
        }
    }
    map
}

/// Build the initial `EditableMonitor` snapshot and format the Domain 3 hero readout badge.
pub(in crate::domains::display_input) fn initial_monitors_and_hero_summary(
    initial: &StudioInitialData,
) -> (Vec<EditableMonitor>, String) {
    let raw_outputs = if initial.niri_outputs.is_empty() {
        vec![fallback_preview_output()]
    } else {
        initial.niri_outputs.clone()
    };
    let list: Vec<EditableMonitor> = raw_outputs
        .into_iter()
        .map(EditableMonitor::from_niri)
        .collect();
    let m = &list[0];
    let (lw, lh) = m.logical_size();
    let hz = m.active_mode().map_or(60.0, NiriOutputMode::refresh_hz);
    let summary = format!("{} · {:.0}Hz · {:.2}x ({lw}x{lh})", m.display_name(), hz, m.scale);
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
            || x.vrr_on_demand != y.vrr_on_demand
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
            "{}x{} @ {:.0}Hz{pref}",
            mode.width,
            mode.height,
            mode.refresh_hz()
        ));
    }
}
