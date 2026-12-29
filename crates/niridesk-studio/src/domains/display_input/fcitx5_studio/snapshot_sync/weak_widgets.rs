//! Weak GTK handle bundle, weak refresh hook alias, RAII `updating_ui` guard, and
//! Tier-2 widget sensitivity helper for `fcitx5_studio::snapshot_sync`.
//!
//! - **Owns**: `WeakFcitx5Widgets`, `LiveFcitx5Widgets`, `WeakRefreshHook`, `GuardReset`,
//!   and `set_tier2_enabled`.
//! - **Does NOT own**: Widget construction (`ui_build`), snapshot logic (`apply.rs`), or
//!   backend probing (`niridesk-sys`).
//! - **Safety**: Zero strong GTK widget refs retained across async boundaries or inside
//!   `refresh_hook`, preventing destroyed widget trees from leaking via `Rc` cycles.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_sys::Fcitx5ShareInputState;

use super::super::handles::Fcitx5Ui;
use super::super::helpers::{CloudBackendChoice, TriggerHotkeyChoice};
use crate::domains::WeakSegmentedControl;

/// Non-owning handle to `Fcitx5Ui::refresh_hook` so snapshot/row closures never form a
/// strong `refresh_hook -> trigger_probe -> apply_snapshot -> refresh_hook` cycle.
pub(in crate::domains::display_input::fcitx5_studio) type WeakRefreshHook =
    Weak<RefCell<Option<Rc<dyn Fn()>>>>;

/// RAII guard setting a `Rc<Cell<bool>>` re-entrancy flag (`updating_ui`) to `true` on entry
/// and restoring its previous value on scope exit (safe for nested guards and panics).
pub(super) struct GuardReset {
    flag: Rc<Cell<bool>>,
    prev: bool,
}

impl GuardReset {
    pub(super) fn enter(flag: &Rc<Cell<bool>>) -> Self {
        let prev = flag.replace(true);
        Self {
            flag: Rc::clone(flag),
            prev,
        }
    }
}

impl Drop for GuardReset {
    fn drop(&mut self) {
        self.flag.set(self.prev);
    }
}

/// Weak-reference projection of every GTK widget mutated during snapshot application.
#[derive(Clone)]
pub(super) struct WeakFcitx5Widgets {
    status_badge: glib::WeakRef<gtk4::Label>,
    reload_btn: glib::WeakRef<gtk4::Button>,
    prefs_btn: glib::WeakRef<gtk4::Button>,
    hero_group_val: glib::WeakRef<gtk4::Label>,
    hero_pkg_badges: glib::WeakRef<gtk4::Box>,
    pinyin_tile_badge: glib::WeakRef<gtk4::Label>,
    pinyin_tile_btn: glib::WeakRef<gtk4::Button>,
    rime_tile_badge: glib::WeakRef<gtk4::Label>,
    rime_tile_btn: glib::WeakRef<gtk4::Button>,
    tier2_missing_hint: glib::WeakRef<gtk4::Label>,
    ims_rows_box: glib::WeakRef<gtk4::Box>,
    add_im_dd: glib::WeakRef<gtk4::DropDown>,
    add_im_btn: glib::WeakRef<gtk4::Button>,
    hotkey_custom_badge: glib::WeakRef<gtk4::Label>,
    hotkey_seg: WeakSegmentedControl<TriggerHotkeyChoice>,
    share_seg: WeakSegmentedControl<Fcitx5ShareInputState>,
    preedit_sw: glib::WeakRef<gtk4::Switch>,
    focus_info_sw: glib::WeakRef<gtk4::Switch>,
    active_default_sw: glib::WeakRef<gtk4::Switch>,
    save_core_btn: glib::WeakRef<gtk4::Button>,
    orient_seg: WeakSegmentedControl<bool>,
    page_size_spin: glib::WeakRef<gtk4::SpinButton>,
    follow_theme_sw: glib::WeakRef<gtk4::Switch>,
    theme_dd: glib::WeakRef<gtk4::DropDown>,
    per_dpi_sw: glib::WeakRef<gtk4::Switch>,
    frac_scale_sw: glib::WeakRef<gtk4::Switch>,
    tray_text_sw: glib::WeakRef<gtk4::Switch>,
    save_ui_btn: glib::WeakRef<gtk4::Button>,
    pinyin_missing_list: glib::WeakRef<gtk4::Box>,
    pinyin_list: glib::WeakRef<gtk4::Box>,
    cloud_sw: glib::WeakRef<gtk4::Switch>,
    cloud_backend_seg: WeakSegmentedControl<CloudBackendChoice>,
    fuzzy_sw: glib::WeakRef<gtk4::Switch>,
    emoji_sw: glib::WeakRef<gtk4::Switch>,
    predict_sw: glib::WeakRef<gtk4::Switch>,
    save_pinyin_btn: glib::WeakRef<gtk4::Button>,
    wayland_proto_badge: glib::WeakRef<gtk4::Label>,
    env_vars_val: glib::WeakRef<gtk4::Label>,
    electron_sw: glib::WeakRef<gtk4::Switch>,
}

/// Short-lived upgraded widget handles valid only during a single `apply_fcitx5_snapshot` call.
pub(super) struct LiveFcitx5Widgets {
    pub(super) status_badge: gtk4::Label,
    pub(super) reload_btn: gtk4::Button,
    pub(super) prefs_btn: gtk4::Button,
    pub(super) hero_group_val: gtk4::Label,
    pub(super) hero_pkg_badges: gtk4::Box,
    pub(super) pinyin_tile_badge: gtk4::Label,
    pub(super) pinyin_tile_btn: gtk4::Button,
    pub(super) rime_tile_badge: gtk4::Label,
    pub(super) rime_tile_btn: gtk4::Button,
    pub(super) tier2_missing_hint: gtk4::Label,
    pub(super) ims_rows_box: gtk4::Box,
    pub(super) add_im_dd: gtk4::DropDown,
    pub(super) add_im_btn: gtk4::Button,
    pub(super) hotkey_custom_badge: gtk4::Label,
    pub(super) hotkey_seg: WeakSegmentedControl<TriggerHotkeyChoice>,
    pub(super) share_seg: WeakSegmentedControl<Fcitx5ShareInputState>,
    pub(super) preedit_sw: gtk4::Switch,
    pub(super) focus_info_sw: gtk4::Switch,
    pub(super) active_default_sw: gtk4::Switch,
    pub(super) save_core_btn: gtk4::Button,
    pub(super) orient_seg: WeakSegmentedControl<bool>,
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
    pub(super) cloud_backend_seg: WeakSegmentedControl<CloudBackendChoice>,
    pub(super) fuzzy_sw: gtk4::Switch,
    pub(super) emoji_sw: gtk4::Switch,
    pub(super) predict_sw: gtk4::Switch,
    pub(super) save_pinyin_btn: gtk4::Button,
    pub(super) wayland_proto_badge: gtk4::Label,
    pub(super) env_vars_val: gtk4::Label,
    pub(super) electron_sw: gtk4::Switch,
}

impl WeakFcitx5Widgets {
    pub(super) fn from_ui(ui: &Fcitx5Ui) -> Self {
        Self {
            status_badge: ui.status_badge.downgrade(),
            reload_btn: ui.reload_btn.downgrade(),
            prefs_btn: ui.prefs_btn.downgrade(),
            hero_group_val: ui.hero_group_val.downgrade(),
            hero_pkg_badges: ui.hero_pkg_badges.downgrade(),
            pinyin_tile_badge: ui.pinyin_tile_badge.downgrade(),
            pinyin_tile_btn: ui.pinyin_tile_btn.downgrade(),
            rime_tile_badge: ui.rime_tile_badge.downgrade(),
            rime_tile_btn: ui.rime_tile_btn.downgrade(),
            tier2_missing_hint: ui.tier2_missing_hint.downgrade(),
            ims_rows_box: ui.ims_rows_box.downgrade(),
            add_im_dd: ui.add_im_dd.downgrade(),
            add_im_btn: ui.add_im_btn.downgrade(),
            hotkey_custom_badge: ui.hotkey_custom_badge.downgrade(),
            hotkey_seg: ui.hotkey_seg.downgrade(),
            share_seg: ui.share_seg.downgrade(),
            preedit_sw: ui.preedit_sw.downgrade(),
            focus_info_sw: ui.focus_info_sw.downgrade(),
            active_default_sw: ui.active_default_sw.downgrade(),
            save_core_btn: ui.save_core_btn.downgrade(),
            orient_seg: ui.orient_seg.downgrade(),
            page_size_spin: ui.page_size_spin.downgrade(),
            follow_theme_sw: ui.follow_theme_sw.downgrade(),
            theme_dd: ui.theme_dd.downgrade(),
            per_dpi_sw: ui.per_dpi_sw.downgrade(),
            frac_scale_sw: ui.frac_scale_sw.downgrade(),
            tray_text_sw: ui.tray_text_sw.downgrade(),
            save_ui_btn: ui.save_ui_btn.downgrade(),
            pinyin_missing_list: ui.pinyin_missing_list.downgrade(),
            pinyin_list: ui.pinyin_list.downgrade(),
            cloud_sw: ui.cloud_sw.downgrade(),
            cloud_backend_seg: ui.cloud_backend_seg.downgrade(),
            fuzzy_sw: ui.fuzzy_sw.downgrade(),
            emoji_sw: ui.emoji_sw.downgrade(),
            predict_sw: ui.predict_sw.downgrade(),
            save_pinyin_btn: ui.save_pinyin_btn.downgrade(),
            wayland_proto_badge: ui.wayland_proto_badge.downgrade(),
            env_vars_val: ui.env_vars_val.downgrade(),
            electron_sw: ui.electron_sw.downgrade(),
        }
    }

    pub(super) fn upgrade(&self) -> Option<LiveFcitx5Widgets> {
        Some(LiveFcitx5Widgets {
            status_badge: self.status_badge.upgrade()?,
            reload_btn: self.reload_btn.upgrade()?,
            prefs_btn: self.prefs_btn.upgrade()?,
            hero_group_val: self.hero_group_val.upgrade()?,
            hero_pkg_badges: self.hero_pkg_badges.upgrade()?,
            pinyin_tile_badge: self.pinyin_tile_badge.upgrade()?,
            pinyin_tile_btn: self.pinyin_tile_btn.upgrade()?,
            rime_tile_badge: self.rime_tile_badge.upgrade()?,
            rime_tile_btn: self.rime_tile_btn.upgrade()?,
            tier2_missing_hint: self.tier2_missing_hint.upgrade()?,
            ims_rows_box: self.ims_rows_box.upgrade()?,
            add_im_dd: self.add_im_dd.upgrade()?,
            add_im_btn: self.add_im_btn.upgrade()?,
            hotkey_custom_badge: self.hotkey_custom_badge.upgrade()?,
            hotkey_seg: self.hotkey_seg.clone(),
            share_seg: self.share_seg.clone(),
            preedit_sw: self.preedit_sw.upgrade()?,
            focus_info_sw: self.focus_info_sw.upgrade()?,
            active_default_sw: self.active_default_sw.upgrade()?,
            save_core_btn: self.save_core_btn.upgrade()?,
            orient_seg: self.orient_seg.clone(),
            page_size_spin: self.page_size_spin.upgrade()?,
            follow_theme_sw: self.follow_theme_sw.upgrade()?,
            theme_dd: self.theme_dd.upgrade()?,
            per_dpi_sw: self.per_dpi_sw.upgrade()?,
            frac_scale_sw: self.frac_scale_sw.upgrade()?,
            tray_text_sw: self.tray_text_sw.upgrade()?,
            save_ui_btn: self.save_ui_btn.upgrade()?,
            pinyin_missing_list: self.pinyin_missing_list.upgrade()?,
            pinyin_list: self.pinyin_list.upgrade()?,
            cloud_sw: self.cloud_sw.upgrade()?,
            cloud_backend_seg: self.cloud_backend_seg.clone(),
            fuzzy_sw: self.fuzzy_sw.upgrade()?,
            emoji_sw: self.emoji_sw.upgrade()?,
            predict_sw: self.predict_sw.upgrade()?,
            save_pinyin_btn: self.save_pinyin_btn.upgrade()?,
            wayland_proto_badge: self.wayland_proto_badge.upgrade()?,
            env_vars_val: self.env_vars_val.upgrade()?,
            electron_sw: self.electron_sw.upgrade()?,
        })
    }
}

/// Enable or disable Tier-2 controls according to runtime installation, read-only mode,
/// candidate availability, and theme-follow toggle.
pub(super) fn set_tier2_enabled(
    ui: &LiveFcitx5Widgets,
    ro: bool,
    installed: bool,
    has_add_candidates: bool,
    follow_theme: bool,
    access: &super::super::review::Readout,
) {
    use niridesk_sys::fcitx5_manager::Fcitx5File as File;
    let allow_edit = installed && !ro;
    ui.tier2_missing_hint.set_visible(!installed);

    let core = allow_edit && access.allowed(File::Core);
    ui.hotkey_seg.set_sensitive(core);
    ui.share_seg.set_sensitive(core);
    ui.preedit_sw.set_sensitive(core);
    ui.focus_info_sw.set_sensitive(core);
    ui.active_default_sw.set_sensitive(core);
    ui.save_core_btn.set_sensitive(core);

    let panel = allow_edit && access.allowed(File::ClassicUi);
    ui.orient_seg.set_sensitive(panel);
    ui.page_size_spin.set_sensitive(panel && core);
    ui.follow_theme_sw.set_sensitive(panel);
    ui.theme_dd.set_sensitive(panel && !follow_theme);
    ui.per_dpi_sw.set_sensitive(panel);
    ui.frac_scale_sw.set_sensitive(panel);
    ui.tray_text_sw.set_sensitive(panel);
    ui.save_ui_btn.set_sensitive(panel);

    let pinyin = allow_edit && access.allowed(File::Pinyin) && access.allowed(File::CloudPinyin);
    ui.cloud_sw.set_sensitive(pinyin);
    ui.cloud_backend_seg
        .set_sensitive(pinyin && ui.cloud_sw.is_active());
    ui.fuzzy_sw.set_sensitive(pinyin);
    ui.predict_sw.set_sensitive(pinyin);
    ui.emoji_sw.set_sensitive(pinyin);
    ui.save_pinyin_btn.set_sensitive(pinyin);

    let add = allow_edit && has_add_candidates && access.allowed(File::Profile);
    ui.add_im_dd.set_sensitive(add);
    ui.add_im_btn.set_sensitive(add);
    ui.electron_sw
        .set_sensitive(!ro && File::FLAGS.into_iter().all(|s| access.allowed(s)));
}
