//! Tier 2 fine-grained configuration sections 1–5 for `"input-fcitx5"`.
//!
//! - **Owns**:
//!   - [`Tier2Widgets`] handle bundle and [`build_tier2_sections`] entry point preserving the
//!     exact parent contract with `ui_build/mod.rs`.
//!   - `sanitize`: display-only Bidi/control tooltip sanitization, read-only tooltip helper,
//!     and finite float clamping constants/guard for candidate page size.
//!   - `core_im_sections`: sections 1–2 (active IM order, trigger hotkey & core behavior).
//!   - `panel_pinyin_sections`: sections 3–4 (candidate panel styling & Pinyin/cloud options).
//!   - `diagnostics_section`: section 5 (Wayland & Electron IME diagnostics).
//!   - `tests`: unit tests for tooltip sanitization and non-finite float clamping.
//! - **Does NOT own**: Parent `ui_build/mod.rs`, `tier1_sections.rs`, signal wiring in
//!   `tier2_actions.rs`, or backend config parsing/writing (raw keys and paths stay untouched).
//! - **Safety & lifecycle boundaries**: Sibling badge updates inside `hotkey_seg` capture
//!   `glib::WeakRef` via `downgrade()`; other segmented callbacks mutate only `Rc<RefCell<...>>`
//!   config state with no strong GTK widget cycles. Zero `unsafe`, zero panicking unwraps.

mod core_im_sections;
mod diagnostics_section;
mod panel_pinyin_sections;
mod sanitize;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{Fcitx5CoreConfig, Fcitx5PinyinConfig, Fcitx5ShareInputState, Fcitx5UiConfig};

use super::super::helpers::{CloudBackendChoice, TriggerHotkeyChoice};
use crate::domains::SegmentedControl;

pub(super) struct Tier2Widgets {
    pub(super) ims_rows_box: gtk4::Box,
    pub(super) add_im_dd: gtk4::DropDown,
    pub(super) add_im_btn: gtk4::Button,
    pub(super) hotkey_custom_badge: gtk4::Label,
    pub(super) hotkey_seg: SegmentedControl<TriggerHotkeyChoice>,
    pub(super) share_seg: SegmentedControl<Fcitx5ShareInputState>,
    pub(super) preedit_sw: gtk4::Switch,
    pub(super) focus_info_sw: gtk4::Switch,
    pub(super) active_default_sw: gtk4::Switch,
    pub(super) save_core_btn: gtk4::Button,
    pub(super) orient_seg: SegmentedControl<bool>,
    pub(super) page_size_spin: gtk4::SpinButton,
    pub(super) follow_theme_sw: gtk4::Switch,
    pub(super) theme_dd: gtk4::DropDown,
    pub(super) per_dpi_sw: gtk4::Switch,
    pub(super) frac_scale_sw: gtk4::Switch,
    pub(super) tray_text_sw: gtk4::Switch,
    pub(super) save_ui_btn: gtk4::Button,
    pub(super) pinyin_missing_list: gtk4::Box,
    pub(super) pinyin_list: gtk4::Box,
    pub(super) cloud_sw: gtk4::Switch,
    pub(super) cloud_backend_seg: SegmentedControl<CloudBackendChoice>,
    pub(super) fuzzy_sw: gtk4::Switch,
    pub(super) emoji_sw: gtk4::Switch,
    pub(super) predict_sw: gtk4::Switch,
    pub(super) save_pinyin_btn: gtk4::Button,
    pub(super) wayland_proto_badge: gtk4::Label,
    pub(super) env_vars_val: gtk4::Label,
    pub(super) electron_sw: gtk4::Switch,
}

pub(super) fn build_tier2_sections(
    body: &gtk4::Box,
    core_state: &Rc<RefCell<Fcitx5CoreConfig>>,
    ui_state: &Rc<RefCell<Fcitx5UiConfig>>,
    pinyin_state: &Rc<RefCell<Fcitx5PinyinConfig>>,
    ro: bool,
    ro_tip: &str,
    loc: UiLocale,
) -> Tier2Widgets {
    let tier2_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    tier2_box.set_hexpand(true);

    let core_im = core_im_sections::build_core_im_sections(&tier2_box, core_state, ro, ro_tip, loc);
    let panel_pinyin = panel_pinyin_sections::build_panel_pinyin_sections(
        &tier2_box,
        ui_state,
        pinyin_state,
        ro,
        ro_tip,
        loc,
    );
    let diag = diagnostics_section::build_diagnostics_section(&tier2_box, ro, ro_tip, loc);

    body.append(&tier2_box);

    Tier2Widgets {
        ims_rows_box: core_im.ims_rows_box,
        add_im_dd: core_im.add_im_dd,
        add_im_btn: core_im.add_im_btn,
        hotkey_custom_badge: core_im.hotkey_custom_badge,
        hotkey_seg: core_im.hotkey_seg,
        share_seg: core_im.share_seg,
        preedit_sw: core_im.preedit_sw,
        focus_info_sw: core_im.focus_info_sw,
        active_default_sw: core_im.active_default_sw,
        save_core_btn: core_im.save_core_btn,
        orient_seg: panel_pinyin.orient_seg,
        page_size_spin: panel_pinyin.page_size_spin,
        follow_theme_sw: panel_pinyin.follow_theme_sw,
        theme_dd: panel_pinyin.theme_dd,
        per_dpi_sw: panel_pinyin.per_dpi_sw,
        frac_scale_sw: panel_pinyin.frac_scale_sw,
        tray_text_sw: panel_pinyin.tray_text_sw,
        save_ui_btn: panel_pinyin.save_ui_btn,
        pinyin_missing_list: panel_pinyin.pinyin_missing_list,
        pinyin_list: panel_pinyin.pinyin_list,
        cloud_sw: panel_pinyin.cloud_sw,
        cloud_backend_seg: panel_pinyin.cloud_backend_seg,
        fuzzy_sw: panel_pinyin.fuzzy_sw,
        emoji_sw: panel_pinyin.emoji_sw,
        predict_sw: panel_pinyin.predict_sw,
        save_pinyin_btn: panel_pinyin.save_pinyin_btn,
        wayland_proto_badge: diag.wayland_proto_badge,
        env_vars_val: diag.env_vars_val,
        electron_sw: diag.electron_sw,
    }
}
