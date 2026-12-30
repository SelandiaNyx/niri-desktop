//! Declarative status capsule validation and Add-button wiring for `"appearance-rail-modules"`.
//!
//! - **Owns**: Pure [`build_capsule_from_inputs`] validation (Bidi/control sanitization, capsule
//!   count cap, port/unit/thermal safety checks, unique ID generation) and `add_btn` signal wiring.
//! - **Does NOT own**: GTK widget creation (`layout`) or file persistence (`actions`).
//! - **Lifecycle & safety invariants**: Captured entry/label handles are all `glib::WeakRef`s,
//!   `read_only_mode` short-circuits immediately, and both label and target pass through
//!   [`sanitize_capsule_input`] before validation or storage.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    DeclarativeProbeKind, DeclarativeStatusCapsule, MAX_DECLARATIVE_CAPSULES, RailLayoutConfig,
    is_valid_systemd_unit, is_valid_thermal_zone_query,
};

use super::super::helpers::{
    CapsuleKindChoice, is_safe_thermal_zone, sanitize_capsule_input, unique_capsule_id,
};
use super::actions::PersistCfgFn;
use super::layout::RailCardWidgets;

/// Maximum display length enforced on built declarative capsule labels, matching
/// `RailLayoutConfig::sanitized()` so persisted labels never silently mutate after creation.
const MAX_CAPSULE_LABEL_CHARS: usize = 8;

/// Sanitize via [`sanitize_capsule_input`] (which strips the canonical 17 Bidi/invisible format
/// and control characters), then cap length by scalar count without appending `'…'`, trimming any
/// trailing ASCII space exposed at the cut boundary.
pub(super) fn sanitize_capsule_text(raw: &str, max_chars: usize) -> String {
    let cleaned = sanitize_capsule_input(raw);
    if max_chars == usize::MAX {
        cleaned
    } else {
        cleaned
            .chars()
            .take(max_chars)
            .collect::<String>()
            .trim_end_matches(' ')
            .to_string()
    }
}

/// Validate and construct a declarative status capsule from raw user inputs.
///
/// Strips Unicode Bidi overrides/isolates and control characters from both fields before enforcing
/// the `MAX_DECLARATIVE_CAPSULES` cap, non-empty label, and probe-specific safety constraints.
pub(super) fn build_capsule_from_inputs(
    kind: CapsuleKindChoice,
    raw_label: &str,
    raw_target: &str,
    existing: &[DeclarativeStatusCapsule],
    loc: UiLocale,
) -> Result<DeclarativeStatusCapsule, &'static str> {
    if existing.len() >= MAX_DECLARATIVE_CAPSULES {
        return Err(tr(
            loc,
            "最多只能添加 4 枚状态胶囊。",
            "Maximum of 4 custom capsules reached.",
        ));
    }
    let full_label = sanitize_capsule_text(raw_label, usize::MAX);
    let raw_tgt = sanitize_capsule_text(raw_target, usize::MAX);
    if full_label.is_empty() {
        return Err(tr(loc, "请输入胶囊短名。", "Please enter a short label."));
    }
    let label = sanitize_capsule_text(&full_label, MAX_CAPSULE_LABEL_CHARS);
    let probe = match kind {
        CapsuleKindChoice::LocalPort => {
            if !raw_tgt.bytes().all(|b| b.is_ascii_digit()) {
                return Err(tr(
                    loc,
                    "请输入有效端口（1–65535）。",
                    "Enter a valid port (1–65535).",
                ));
            }
            match raw_tgt.parse::<u16>() {
                Ok(p) if p > 0 => DeclarativeProbeKind::LocalTcpPort { port: p },
                _ => {
                    return Err(tr(
                        loc,
                        "请输入有效端口（1–65535）。",
                        "Enter a valid port (1–65535).",
                    ));
                }
            }
        }
        CapsuleKindChoice::UserUnit | CapsuleKindChoice::SystemdUnit => {
            if !is_valid_systemd_unit(&raw_tgt) {
                return Err(tr(loc, "服务名格式无效。", "Invalid systemd unit name."));
            }
            DeclarativeProbeKind::SystemdUnit {
                unit: raw_tgt,
                user_bus: kind == CapsuleKindChoice::UserUnit,
            }
        }
        CapsuleKindChoice::Thermal => {
            if !is_safe_thermal_zone(&raw_tgt) || !is_valid_thermal_zone_query(&raw_tgt) {
                return Err(tr(
                    loc,
                    "温度区域名格式无效（最多 48 个安全字符）。",
                    "Invalid thermal zone name (max 48 safe ASCII chars).",
                ));
            }
            DeclarativeProbeKind::SysfsThermal {
                zone_name: raw_tgt,
                warn_c: 85,
            }
        }
    };
    let id = unique_capsule_id(&full_label, existing);
    Ok(DeclarativeStatusCapsule {
        id,
        label,
        enabled: true,
        interval_secs: 15,
        hide_when_inactive: false,
        probe,
    })
}

/// Connect the declarative capsule Add button using weak widget handles and `read_only_mode` guard.
pub(super) fn wire_add_capsule_button(
    w: &RailCardWidgets,
    state: &Rc<RefCell<RailLayoutConfig>>,
    persist_cfg: &PersistCfgFn,
    ro: bool,
    loc: UiLocale,
) {
    let st_ref = Rc::clone(state);
    let persist_c = Rc::clone(persist_cfg);
    let kind_ref = Rc::clone(&w.selected_kind);
    let lbl_e_w = w.label_entry.downgrade();
    let tgt_e_w = w.target_entry.downgrade();
    let st_lbl_w = w.status_lbl.downgrade();
    w.add_btn.connect_clicked(move |_| {
        if ro {
            return;
        }
        let (Some(lbl_e), Some(tgt_e), Some(st_lbl_c)) =
            (lbl_e_w.upgrade(), tgt_e_w.upgrade(), st_lbl_w.upgrade())
        else {
            return;
        };
        let mut next = st_ref.borrow().clone();
        match build_capsule_from_inputs(
            kind_ref.get(),
            &lbl_e.text(),
            &tgt_e.text(),
            &next.capsules,
            loc,
        ) {
            Ok(capsule) => {
                next.capsules.push(capsule);
                // Clear the draft only after the worker confirms its save.
                persist_c(
                    next,
                    tr(
                        loc,
                        "已添加声明式状态胶囊。",
                        "Added declarative status capsule.",
                    ),
                );
            }
            Err(msg) => st_lbl_c.set_text(msg),
        }
    });
}
