//! Shared widget and state bundle (`Fcitx5Ui`) passed across `ui_build`, `snapshot_sync`,
//! `tier1_actions`, and `tier2_actions` for Card `"input-fcitx5"`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use niridesk_sys::{
    Fcitx5CoreConfig, Fcitx5FullState, Fcitx5PinyinConfig, Fcitx5ShareInputState, Fcitx5UiConfig,
};

use super::helpers::{CloudBackendChoice, RefreshHook, TriggerHotkeyChoice};
use crate::domains::SegmentedControl;

#[derive(Clone)]
pub(super) struct Fcitx5Ui {
    pub(super) card: gtk4::Box,
    pub(super) changes: super::review::Actions,
    pub(super) status_badge: gtk4::Label,
    pub(super) refresh_btn: gtk4::Button,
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
    // Shared reactive state
    pub(super) updating_ui: Rc<Cell<bool>>,
    pub(super) busy: Rc<Cell<bool>>,
    pub(super) current_state: Rc<RefCell<Option<Fcitx5FullState>>>,
    pub(super) core_state: Rc<RefCell<Fcitx5CoreConfig>>,
    pub(super) ui_state: Rc<RefCell<Fcitx5UiConfig>>,
    pub(super) pinyin_state: Rc<RefCell<Fcitx5PinyinConfig>>,
    pub(super) theme_options: Rc<RefCell<Vec<String>>>,
    pub(super) add_im_candidates: Rc<RefCell<Vec<String>>>,
    pub(super) refresh_hook: RefreshHook,
    pub(super) ro: bool,
}
