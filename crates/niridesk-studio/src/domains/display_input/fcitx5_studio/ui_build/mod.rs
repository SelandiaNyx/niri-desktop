//! Card `"input-fcitx5"` layout builder (`build_fcitx5_studio_card`).
//!
//! ## Submodules
//! - `tier1_sections`: header controls, live daemon hero status strip, 2-column Pinyin/Rime
//!   beginner bundle tiles, and missing-runtime hint.
//! - `tier2_sections`: active IM order, trigger hotkey & core behavior (using `glib::WeakRef`
//!   for sibling badge updates), candidate panel styling, pinyin/cloud options, and Wayland/Electron
//!   IME diagnostics.

mod tier1_sections;
mod tier2_sections;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{Fcitx5CoreConfig, Fcitx5FullState, Fcitx5PinyinConfig, Fcitx5UiConfig};

use super::handles::Fcitx5Ui;
use super::helpers::RefreshHook;
use super::snapshot_sync::wire_snapshot_and_probe;
use super::tier1_actions::wire_tier1_actions;
use super::tier2_actions::wire_tier2_actions;
use crate::domains::{DomainCoordinator, build_section_card};
use crate::runtime::StudioRuntime;

fn frame(loc:UiLocale)->(gtk4::Box,gtk4::Box,gtk4::Box){
    build_section_card(
        tr(loc, "Fcitx5 输入法控制中心", "Fcitx5 Input Method Studio"),
        Some(tr(
            loc,
            "安装拼音或中州韵，设置当前组、快捷键、候选窗和浏览器输入支持。",
            "Install Pinyin or Rime and manage the active group, shortcuts, candidate window and browser input.",
        )),
    )
}

pub(in crate::domains::display_input) fn build_fcitx5_studio_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card,actions,body)=frame(loc);

    let ro = runtime.read_only_mode;
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    let t1 = tier1_sections::build_tier1_sections(&actions, &body, ro, ro_tip, loc);

    let updating_ui = Rc::new(Cell::new(false));
    let busy = Rc::new(Cell::new(false));
    let current_state: Rc<RefCell<Option<Fcitx5FullState>>> = Rc::new(RefCell::new(None));
    let core_state = Rc::new(RefCell::new(Fcitx5CoreConfig::default()));
    let ui_state = Rc::new(RefCell::new(Fcitx5UiConfig::default()));
    let pinyin_state = Rc::new(RefCell::new(Fcitx5PinyinConfig::default()));
    let theme_options: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let add_im_candidates: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let refresh_hook: RefreshHook = Rc::new(RefCell::new(None));
    let changes = super::review::Actions::connect(&card,&body,runtime,coord,loc,busy.clone(),&refresh_hook);

    let t2 = tier2_sections::build_tier2_sections(
        &body,
        &core_state,
        &ui_state,
        &pinyin_state,
        ro,
        ro_tip,
        loc,
    );

    let ui = Fcitx5Ui {
        card,
        changes,
        status_badge: t1.status_badge,
        refresh_btn: t1.refresh_btn,
        reload_btn: t1.reload_btn,
        prefs_btn: t1.prefs_btn,
        hero_group_val: t1.hero_group_val,
        hero_pkg_badges: t1.hero_pkg_badges,
        pinyin_tile_badge: t1.pinyin_tile_badge,
        pinyin_tile_btn: t1.pinyin_tile_btn,
        rime_tile_badge: t1.rime_tile_badge,
        rime_tile_btn: t1.rime_tile_btn,
        tier2_missing_hint: t1.tier2_missing_hint,
        ims_rows_box: t2.ims_rows_box,
        add_im_dd: t2.add_im_dd,
        add_im_btn: t2.add_im_btn,
        hotkey_custom_badge: t2.hotkey_custom_badge,
        hotkey_seg: t2.hotkey_seg,
        share_seg: t2.share_seg,
        preedit_sw: t2.preedit_sw,
        focus_info_sw: t2.focus_info_sw,
        active_default_sw: t2.active_default_sw,
        save_core_btn: t2.save_core_btn,
        orient_seg: t2.orient_seg,
        page_size_spin: t2.page_size_spin,
        follow_theme_sw: t2.follow_theme_sw,
        theme_dd: t2.theme_dd,
        per_dpi_sw: t2.per_dpi_sw,
        frac_scale_sw: t2.frac_scale_sw,
        tray_text_sw: t2.tray_text_sw,
        save_ui_btn: t2.save_ui_btn,
        pinyin_missing_list: t2.pinyin_missing_list,
        pinyin_list: t2.pinyin_list,
        cloud_sw: t2.cloud_sw,
        cloud_backend_seg: t2.cloud_backend_seg,
        fuzzy_sw: t2.fuzzy_sw,
        emoji_sw: t2.emoji_sw,
        predict_sw: t2.predict_sw,
        save_pinyin_btn: t2.save_pinyin_btn,
        wayland_proto_badge: t2.wayland_proto_badge,
        env_vars_val: t2.env_vars_val,
        electron_sw: t2.electron_sw,
        updating_ui,
        busy,
        current_state,
        core_state,
        ui_state,
        pinyin_state,
        theme_options,
        add_im_candidates,
        refresh_hook,
        ro,
    };
    let trigger_probe = wire_snapshot_and_probe(&ui, runtime, coord, loc);
    wire_tier1_actions(&ui, &trigger_probe, runtime, coord, loc);
    wire_tier2_actions(&ui);
    trigger_probe();
    ui.card
}
