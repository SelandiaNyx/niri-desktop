//! Pure helpers, capsule ID slugging, Bidi/control sanitization, and toggle-row builder
//! for `rail_modules_ui`.
//!
//! - **What this file owns**: `CapsuleKindChoice`, `WeakFnSlot`, `unique_capsule_id`,
//!   `sanitize_capsule_input`, `is_safe_thermal_zone`, `describe_probe`, and `make_toggle_row`.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    DeclarativeProbeKind, DeclarativeStatusCapsule, is_valid_capsule_id,
};

use crate::domains::{build_list_row, set_pointer};

pub(super) type WeakFnSlot = Rc<RefCell<Option<Weak<dyn Fn()>>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CapsuleKindChoice {
    LocalPort,
    SystemdUnit,
    Thermal,
}

fn is_bidi_or_control(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// Strip non-whitespace control chars and Unicode Bidi overrides/isolates, collapsing whitespace
/// runs to single ASCII spaces and trimming.
pub(super) fn sanitize_capsule_input(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_was_space = true;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
        } else if !is_bidi_or_control(ch) {
            out.push(ch);
            last_was_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn is_safe_thermal_zone(zone: &str) -> bool {
    !zone.contains('/') && !zone.contains("..")
}

pub(super) fn unique_capsule_id(label: &str, existing: &[DeclarativeStatusCapsule]) -> String {
    let mut out = String::new();
    for ch in label.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || lower == '-' || lower == '_' {
            out.push(lower);
        } else if lower.is_whitespace() && !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
        if out.len() >= 18 {
            break;
        }
    }
    let clean = out.trim_matches(|c| c == '_' || c == '-');
    let base = if clean.is_empty() || !is_valid_capsule_id(clean) {
        "cap".to_string()
    } else {
        clean.to_string()
    };
    if !existing.iter().any(|c| c.id == base) {
        return base;
    }
    for suffix in 2..=999 {
        let suffix_str = format!("_{suffix}");
        let max_base = 24usize.saturating_sub(suffix_str.len());
        let trimmed: String = base.chars().take(max_base).collect();
        let candidate = format!("{trimmed}{suffix_str}");
        if is_valid_capsule_id(&candidate) && !existing.iter().any(|c| c.id == candidate) {
            return candidate;
        }
    }
    format!("cap_{}", existing.len() + 1)
}

pub(super) fn describe_probe(probe: &DeclarativeProbeKind, loc: UiLocale) -> String {
    match probe {
        DeclarativeProbeKind::LocalTcpPort { port } => match loc {
            UiLocale::ZhCn => format!("本地端口 {port}"),
            UiLocale::EnUs => format!("Loopback port {port}"),
        },
        DeclarativeProbeKind::SystemdUnit { unit, user_bus } => {
            let scope = if *user_bus {
                tr(loc, "用户", "user")
            } else {
                tr(loc, "系统", "system")
            };
            format!("{unit} ({scope})")
        }
        DeclarativeProbeKind::SysfsThermal { zone_name, warn_c } => {
            let zone = if zone_name.trim().is_empty() {
                tr(loc, "自动峰值", "auto peak")
            } else {
                zone_name.as_str()
            };
            match loc {
                UiLocale::ZhCn => format!("温度 {zone} · 告警 {warn_c}°"),
                UiLocale::EnUs => format!("Thermal {zone} · warn {warn_c}°"),
            }
        }
        DeclarativeProbeKind::FileText { path, .. } => path.clone(),
    }
}

pub(super) fn make_toggle_row(
    title: &str,
    desc: Option<&str>,
    sensitive: bool,
) -> (gtk4::Widget, gtk4::Switch) {
    let lr = build_list_row(None, title, desc, false);
    if let Some(ref sub) = lr.subtitle {
        sub.set_wrap(true);
    }
    let sw = gtk4::Switch::builder()
        .valign(gtk4::Align::Center)
        .sensitive(sensitive)
        .build();
    set_pointer(&sw);
    sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[lr
        .title
        .upcast_ref()])]);
    lr.trailing.append(&sw);
    (lr.root, sw)
}
