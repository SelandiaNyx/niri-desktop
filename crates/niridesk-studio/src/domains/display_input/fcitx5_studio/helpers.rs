//! Shared choice enums, probe bundle type, badge formatters, and dropdown helpers for
//! `display_input::fcitx5_studio`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    Fcitx5AvailableIm, Fcitx5CoreConfig, Fcitx5Diagnostics, Fcitx5FullState, Fcitx5HotkeyPreset,
};

use crate::domains::sanitize::sanitize_single_line;
use crate::domains::{BadgeKind, set_pointer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TriggerHotkeyChoice {
    CtrlSpace,
    SuperSpace,
    ShiftL,
    AltShiftL,
}

impl TriggerHotkeyChoice {
    pub(super) fn from_core(core: &Fcitx5CoreConfig) -> (Self, Option<String>) {
        let Some(first) = core
            .trigger_keys
            .iter()
            .map(|k| sanitize_single_line(k, usize::MAX))
            .find(|k| !k.is_empty())
        else {
            return (Self::CtrlSpace, None);
        };
        match Fcitx5HotkeyPreset::from_fcitx_value(&first) {
            Fcitx5HotkeyPreset::CtrlSpace => (Self::CtrlSpace, None),
            Fcitx5HotkeyPreset::SuperSpace => (Self::SuperSpace, None),
            Fcitx5HotkeyPreset::ShiftL => (Self::ShiftL, None),
            Fcitx5HotkeyPreset::AltShiftL => (Self::AltShiftL, None),
            Fcitx5HotkeyPreset::Custom(raw) => (Self::CtrlSpace, Some(raw)),
        }
    }

    pub(super) const fn as_fcitx_key(self) -> &'static str {
        match self {
            Self::CtrlSpace => "Control+space",
            Self::SuperSpace => "Super+space",
            Self::ShiftL => "Shift_L",
            Self::AltShiftL => "Alt+Shift_L",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CloudBackendChoice {
    Baidu,
    Google,
    GoogleCn,
    Custom,
}

impl CloudBackendChoice {
    pub(super) fn from_raw(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("google") {
            Self::Google
        } else if raw.trim().eq_ignore_ascii_case("googlecn") {
            Self::GoogleCn
        } else if raw.trim().eq_ignore_ascii_case("baidu") {
            Self::Baidu
        } else {
            Self::Custom
        }
    }

    pub(super) const fn as_fcitx_value(self) -> &'static str {
        match self {
            Self::Baidu => "Baidu",
            Self::Google => "Google",
            Self::GoogleCn => "GoogleCN",
            Self::Custom => "",
        }
    }
}

pub(super) struct ProbedFcitx5Bundle {
    pub(super) access: super::review::Readout,
    pub(super) state: Fcitx5FullState,
    pub(super) themes: Vec<String>,
}

pub(super) type RefreshHook = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// Pure single-language live status badge for [`Fcitx5Diagnostics`].
pub(in crate::domains::display_input) fn fcitx5_status_badge_copy(
    diag: &Fcitx5Diagnostics,
    loc: UiLocale,
) -> (BadgeKind, String) {
    if !diag.binary_installed {
        return (
            BadgeKind::Neutral,
            tr(loc, "未安装", "Not Installed").to_string(),
        );
    }
    match diag.running_pid {
        Some(pid) => (
            BadgeKind::Ok,
            match loc {
                UiLocale::ZhCn => format!("运行中 · PID {pid}"),
                UiLocale::EnUs => format!("Running · PID {pid}"),
            },
        ),
        None => (
            BadgeKind::Warn,
            tr(loc, "未运行", "Not Running").to_string(),
        ),
    }
}

pub(super) fn bundle_cta_label(installed: bool, is_rime: bool, loc: UiLocale) -> &'static str {
    if !installed {
        tr(loc, "安装组件", "Install components")
    } else if is_rime {
        tr(loc, "核对中州韵方案", "Review Rime setup")
    } else {
        tr(loc, "核对拼音方案", "Review Pinyin setup")
    }
}

pub(super) fn friendly_im_name(id: &str, available: &[Fcitx5AvailableIm], loc: UiLocale) -> String {
    if let Some(im) = available.iter().find(|item| item.id == id) {
        if loc.is_zh()
            && let Some(zh) = im.name_zh_cn.as_deref()
            && !zh.trim().is_empty()
        {
            return zh.trim().to_string();
        }
        if !im.name.trim().is_empty() {
            return im.name.trim().to_string();
        }
    }
    id.to_string()
}

pub(super) fn available_im_dropdown_label(im: &Fcitx5AvailableIm, loc: UiLocale) -> String {
    let display = if loc.is_zh()
        && let Some(zh) = im.name_zh_cn.as_deref()
        && !zh.trim().is_empty()
    {
        zh.trim()
    } else {
        im.name.trim()
    };
    if display == im.id || display.is_empty() {
        im.id.clone()
    } else {
        format!("{display} ({})", im.id)
    }
}

/// Move `target_im` into the primary `DefaultIM` slot respected by `render_fcitx5_profile_ims`
/// (first non-`keyboard-*` slot, or index 0 when promoting a keyboard layout).
pub(super) fn promote_im_to_default(ims: &mut Vec<String>, target_im: &str) {
    let Some(pos) = ims.iter().position(|id| id == target_im) else {
        return;
    };
    let item = ims.remove(pos);
    let insert_at = if item.starts_with("keyboard-") {
        0
    } else {
        ims.iter()
            .position(|id| !id.starts_with("keyboard-"))
            .unwrap_or(ims.len())
    };
    ims.insert(insert_at, item);
}

pub(super) fn populate_string_dropdown(
    dd: &gtk4::DropDown,
    labels: &[String],
    selected_idx: usize,
    empty_fallback: &str,
) {
    if labels.is_empty() {
        let model = gtk4::StringList::new(&[empty_fallback]);
        dd.set_model(Some(&model));
        dd.set_selected(0);
        dd.set_sensitive(false);
        return;
    }
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let model = gtk4::StringList::new(&refs);
    dd.set_model(Some(&model));
    dd.set_selected(selected_idx.min(labels.len().saturating_sub(1)) as u32);
    dd.set_sensitive(true);
}

pub(super) fn make_searchable_dropdown() -> gtk4::DropDown {
    let expr = gtk4::PropertyExpression::new(
        gtk4::StringObject::static_type(),
        gtk4::Expression::NONE,
        "string",
    );
    let dd = gtk4::DropDown::new(Option::<gtk4::StringList>::None, Some(expr));
    dd.add_css_class("nd-user-content");
    dd.set_enable_search(true);
    dd.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
    dd.set_hexpand(true);
    dd.set_sensitive(false);
    set_pointer(&dd);
    dd
}
