//! Center-zone `Spatial Rail` widgets: tabular clock, recording pill, dynamic cast pill,
//! focus timer pill, MPRIS media pill, declarative custom capsules, and activity indicators.
//!
//! - **Submodules**:
//!   - `mod.rs`: `CenterZoneSection`, `sanitize_center_text`, and `format_cast_pill_label_and_tooltip`.
//!   - `build.rs`: `build_center_zone` widget tree builder.
//!   - `sync.rs`: Clock, custom capsules, cast/recording, DND, focus timer (`WeakRef` listener!),
//!     and `Option<u64>`-signature-gated activity capsule syncing.
//!   - `tests.rs`: Focused unit tests for Bidi sanitization and single-language cast pill copy.

mod build;
mod sync;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use niridesk_ipc::UiLocale;
use niridesk_sys::EvaluatedRailCapsule;

pub(in crate::surfaces::rail) use self::build::build_center_zone;
use crate::surfaces::quick_deck::focus_timer::FocusTimerRailBadge;

fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip control and Unicode Bidi formatting chars, collapse whitespace runs, and cap length.
pub(super) fn sanitize_center_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        // Collapse whitespace FIRST so `\t`, `\n`, and `\r` separate words instead of gluing them.
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn format_cast_pill_label_and_tooltip(
    count: usize,
    is_dynamic: bool,
    horizontal: bool,
    loc: UiLocale,
) -> (String, String) {
    let label = if horizontal {
        match loc {
            UiLocale::ZhCn => {
                if is_dynamic {
                    format!("动态投屏 {count}")
                } else {
                    format!("投屏 {count}")
                }
            }
            UiLocale::EnUs => {
                if is_dynamic {
                    format!("DYN {count}")
                } else {
                    format!("CAST {count}")
                }
            }
        }
    } else {
        count.min(9).to_string()
    };

    let tip = match (loc, is_dynamic) {
        (UiLocale::ZhCn, true) => {
            format!("{count} 路活跃投屏（含动态目标）· 点击管理或切换目标")
        }
        (UiLocale::ZhCn, false) => {
            format!("{count} 路活跃投屏（固定目标）· 点击查看或停止")
        }
        (UiLocale::EnUs, true) => {
            format!("{count} active cast(s) (dynamic) · Click to switch target")
        }
        (UiLocale::EnUs, false) => {
            format!("{count} active cast(s) (fixed) · Click to inspect or stop")
        }
    };
    (label, tip)
}

/// Center-zone clock, screen-recording pill, and activity capsule widgets.
pub(in crate::surfaces::rail) struct CenterZoneSection {
    pub clock_btn: gtk4::Button,
    pub clock_box: gtk4::Box,
    pub clock_hh_label: gtk4::Label,
    pub clock_mm_label: gtk4::Label,
    pub clock_day_label: gtk4::Label,
    pub clock_inline_label: gtk4::Label,
    pub record_pill_btn: gtk4::Button,
    pub cast_pill_btn: gtk4::Button,
    pub recording_state: Rc<Cell<(bool, u64)>>,
    pub activity_capsule: gtk4::Box,
    pub focus_timer_btn: gtk4::Button,
    pub focus_timer_box: gtk4::Box,
    pub focus_timer_icon: gtk4::Image,
    pub focus_timer_label: gtk4::Label,
    pub focus_timer_badge: Rc<RefCell<Option<FocusTimerRailBadge>>>,
    pub mpris_btn: gtk4::Button,
    pub mpris_icon: gtk4::Image,
    pub mpris_title_label: gtk4::Label,
    pub perf_mode_badge: gtk4::Image,
    pub dnd_dot: gtk4::Image,
    pub mic_muted_dot: gtk4::Image,
    pub awake_dot: gtk4::Image,
    pub custom_capsules_box: gtk4::Box,
    last_capsules: RefCell<Vec<EvaluatedRailCapsule>>,
    capsule_sig: Cell<Option<u64>>,
    last_dnd_visible: Rc<Cell<bool>>,
    last_mic_muted_visible: Rc<Cell<bool>>,
    last_awake_visible: Rc<Cell<bool>>,
    last_perf_visible: Rc<Cell<bool>>,
    last_mpris_visible: Rc<Cell<bool>>,
    last_focus_timer_visible: Rc<Cell<bool>>,
    last_custom_capsules_visible: Rc<Cell<bool>>,
}
