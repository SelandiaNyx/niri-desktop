//! Snapshot applier binding a [`ProbedFcitx5Bundle`] onto live GTK widgets for
//! Card `"input-fcitx5"`.
//!
//! - **Owns**: Upgrading [`WeakFcitx5Widgets`] and updating hero status, bundle tiles,
//!   active IM rows, `+ Add` dropdown, core/UI/pinyin controls, and Wayland diagnostics.
//! - **Does NOT own**: Async probe orchestration (`mod.rs`), row widget creation (`im_rows.rs`),
//!   or backend persistence (`niridesk-sys`).
//! - **Safety**: Early-returns cleanly if any widget was destroyed, protects re-entrant widget
//!   updates with `GuardReset`, sanitizes all untrusted display text, and preserves raw IM and
//!   theme IDs in `add_im_candidates` and `theme_options` for backend writes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    Fcitx5BundlePreset, Fcitx5CoreConfig, Fcitx5FullState, Fcitx5PinyinConfig, Fcitx5UiConfig,
};

use super::super::helpers::{
    CloudBackendChoice, ProbedFcitx5Bundle, TriggerHotkeyChoice, available_im_dropdown_label,
    bundle_cta_label, fcitx5_status_badge_copy, populate_string_dropdown,
};
use super::im_rows::{ImRowsContext, rebuild_active_im_rows};
use super::sanitize::{
    MAX_HOTKEY_DISPLAY_CHARS, MAX_IM_LABEL_CHARS, MAX_THEME_LABEL_CHARS, format_hero_group_summary,
    format_session_env_summary, sanitize_fcitx5_display_text,
};
use super::weak_widgets::{GuardReset, WeakFcitx5Widgets, set_tier2_enabled};
use crate::domains::{BadgeKind, clear_box_children, set_badge_state};
use niridesk_sys::fcitx5_manager::{Fcitx5Activity as Activity, Fcitx5File as File};

/// Non-widget state and weak handles required to apply a probed Fcitx5 snapshot.
pub(super) struct ApplyContext {
    pub(super) changes: super::super::review::Actions,
    pub(super) weak_ui: WeakFcitx5Widgets,
    pub(super) updating_ui: Rc<Cell<bool>>,
    pub(super) current_state: Rc<RefCell<Option<Fcitx5FullState>>>,
    pub(super) core_state: Rc<RefCell<Fcitx5CoreConfig>>,
    pub(super) ui_state: Rc<RefCell<Fcitx5UiConfig>>,
    pub(super) pinyin_state: Rc<RefCell<Fcitx5PinyinConfig>>,
    pub(super) theme_options: Rc<RefCell<Vec<String>>>,
    pub(super) add_im_candidates: Rc<RefCell<Vec<String>>>,
    pub(super) ro: bool,
    pub(super) loc: UiLocale,
}

/// Merge the active Fcitx5 theme into `discovered_themes` using trimmed comparison so
/// whitespace-padded theme names never insert duplicate dropdown items.
pub(super) fn resolve_theme_dropdown_options(
    discovered_themes: Vec<String>,
    active_theme: &str,
) -> (Vec<String>, usize) {
    let trimmed = active_theme.trim();
    let mut theme_list = discovered_themes;
    if !trimmed.is_empty() && !theme_list.iter().any(|t| t == trimmed) {
        theme_list.insert(0, trimmed.to_string());
    }
    let sel_theme_idx = if trimmed.is_empty() {
        0
    } else {
        theme_list.iter().position(|t| t == trimmed).unwrap_or(0)
    };
    (theme_list, sel_theme_idx)
}

/// Apply `bundle` onto live widgets if the card has not been destroyed.
pub(super) fn apply_fcitx5_snapshot(ctx: &ApplyContext, bundle: ProbedFcitx5Bundle) {
    let Some(ui) = ctx.weak_ui.upgrade() else {
        return;
    };
    let _guard = GuardReset::enter(&ctx.updating_ui);
    let ProbedFcitx5Bundle {
        state,
        mut themes,
        access,
    } = bundle;
    let loc = ctx.loc;
    let ro = ctx.ro;

    let (sk, st) = fcitx5_status_badge_copy(&state.diagnostics, loc);
    set_badge_state(&ui.status_badge, sk, &st);
    ui.reload_btn.set_sensitive(
        !ro && matches!(access.activity, Activity::Running(_)) && access.allowed(File::Core),
    );
    ui.prefs_btn
        .set_sensitive(!ro && state.diagnostics.configtool_installed);

    let hero_summary = format_hero_group_summary(
        state.diagnostics.profile.active_group.as_deref(),
        state.diagnostics.profile.default_layout.as_deref(),
        state.diagnostics.profile.default_im.as_deref(),
    );
    ui.hero_group_val.set_text(&hero_summary);

    clear_box_children(&ui.hero_pkg_badges);
    for (pkg, ok) in [
        ("fcitx5", state.installed_packages.fcitx5),
        ("fcitx5-gtk", state.installed_packages.fcitx5_gtk),
        ("fcitx5-qt", state.installed_packages.fcitx5_qt),
        (
            "fcitx5-configtool",
            state.installed_packages.fcitx5_configtool,
        ),
    ] {
        let chip = gtk4::Label::new(Some(pkg));
        set_badge_state(
            &chip,
            if ok {
                BadgeKind::Ok
            } else {
                BadgeKind::Neutral
            },
            pkg,
        );
        chip.add_css_class("nd-user-content");
        ui.hero_pkg_badges.append(&chip);
    }

    let py_installed = state
        .installed_packages
        .is_bundle_installed(Fcitx5BundlePreset::ChinesePinyin);
    set_badge_state(
        &ui.pinyin_tile_badge,
        if py_installed {
            BadgeKind::Ok
        } else {
            BadgeKind::Neutral
        },
        if py_installed {
            tr(loc, "已安装", "Installed")
        } else {
            tr(loc, "未完整安装", "Not Installed")
        },
    );
    ui.pinyin_tile_btn
        .set_label(bundle_cta_label(py_installed, false, loc));
    ui.pinyin_tile_btn
        .set_sensitive(!ro && (!py_installed || access.allowed(File::Profile)));

    let rime_installed = state
        .installed_packages
        .is_bundle_installed(Fcitx5BundlePreset::ChineseRime);
    set_badge_state(
        &ui.rime_tile_badge,
        if rime_installed {
            BadgeKind::Ok
        } else {
            BadgeKind::Neutral
        },
        if rime_installed {
            tr(loc, "已安装", "Installed")
        } else {
            tr(loc, "未完整安装", "Not Installed")
        },
    );
    ui.rime_tile_btn
        .set_label(bundle_cta_label(rime_installed, true, loc));
    ui.rime_tile_btn
        .set_sensitive(!ro && (!rime_installed || access.allowed(File::Profile)));

    let im_ctx = ImRowsContext {
        changes: &ctx.changes,
        ro: ro || !access.allowed(File::Profile),
        loc,
    };
    rebuild_active_im_rows(&ui.ims_rows_box, &state, &im_ctx);

    // Populate "+ Add" DropDown with sanitized display labels while keeping raw IM IDs for writes.
    let configured_ims = &state.diagnostics.profile.configured_ims;
    let mut add_ids = Vec::new();
    let mut add_labels = Vec::new();
    for im in &state.available_ims {
        if !configured_ims.iter().any(|c| c == &im.id) {
            add_ids.push(im.id.clone());
            let raw_label = available_im_dropdown_label(im, loc);
            add_labels.push(sanitize_fcitx5_display_text(&raw_label, MAX_IM_LABEL_CHARS));
        }
    }
    populate_string_dropdown(
        &ui.add_im_dd,
        &add_labels,
        0,
        tr(
            loc,
            "所有已安装输入法均已添加",
            "All installed engines added",
        ),
    );
    let has_add = !add_ids.is_empty() && configured_ims.len() < 128;
    *ctx.add_im_candidates.borrow_mut() = add_ids;

    // Core Config widgets
    *ctx.core_state.borrow_mut() = state.core.clone();
    let (hk_choice, custom_hk) = TriggerHotkeyChoice::from_core(&state.core);
    ui.hotkey_seg.set_active(hk_choice);
    if let Some(custom) = custom_hk {
        ui.hotkey_seg.clear_active();
        let clean_hk = sanitize_fcitx5_display_text(&custom, MAX_HOTKEY_DISPLAY_CHARS);
        ui.hotkey_custom_badge.set_text(&clean_hk);
        ui.hotkey_custom_badge.set_visible(true);
    } else {
        ui.hotkey_custom_badge.set_visible(false);
    }
    ui.share_seg.set_active(state.core.share_input_state);
    ui.preedit_sw
        .set_active(state.core.preedit_enabled_by_default);
    ui.focus_info_sw
        .set_active(state.core.show_im_info_on_focus);
    ui.active_default_sw
        .set_active(state.core.active_by_default);

    // UI Config widgets (raw theme IDs stored in theme_options; sanitized labels shown in DropDown).
    *ctx.ui_state.borrow_mut() = state.ui.clone();
    ui.orient_seg.set_active(state.ui.vertical_candidate_list);
    ui.page_size_spin
        .set_value(f64::from(state.core.page_size.clamp(1, 10)));
    let follow_niridesk = state.ui.theme.trim() == "niridesk";
    ui.follow_theme_sw.set_active(follow_niridesk);
    // The follow switch has sole authority over NiriDesk. Leaving it
    // unchecked cannot silently select that same theme via the dropdown.
    themes.retain(|name| name != "niridesk");
    if !themes.iter().any(|s| s == "default") {
        themes.insert(0, "default".into());
    }
    let selected = if follow_niridesk {
        "default"
    } else {
        &state.ui.theme
    };
    let (theme_list, sel_theme_idx) = resolve_theme_dropdown_options(themes, selected);
    let theme_labels: Vec<String> = theme_list
        .iter()
        .map(|t| sanitize_fcitx5_display_text(t, MAX_THEME_LABEL_CHARS))
        .collect();
    populate_string_dropdown(
        &ui.theme_dd,
        &theme_labels,
        sel_theme_idx,
        tr(loc, "未检测到主题", "No themes"),
    );
    *ctx.theme_options.borrow_mut() = theme_list;
    ui.per_dpi_sw.set_active(state.ui.per_screen_dpi);
    ui.frac_scale_sw
        .set_active(state.ui.enable_fractional_scale);
    ui.tray_text_sw.set_active(state.ui.prefer_text_icon);

    // Pinyin Config widgets
    *ctx.pinyin_state.borrow_mut() = state.pinyin.clone();
    ui.pinyin_missing_list
        .set_visible(!state.pinyin.pinyin_available);
    ui.pinyin_list.set_visible(state.pinyin.pinyin_available);
    ui.cloud_sw.set_active(state.pinyin.cloud_pinyin_enabled);
    let selected = CloudBackendChoice::from_raw(&state.pinyin.cloud_backend);
    if selected == CloudBackendChoice::Custom
        || selected.as_fcitx_value() != state.pinyin.cloud_backend
    {
        ui.cloud_backend_seg.clear_active();
    } else {
        ui.cloud_backend_seg.set_active(selected);
    }
    ui.fuzzy_sw.set_active(state.pinyin.fuzzy_pinyin);
    ui.predict_sw.set_active(state.pinyin.prediction_enabled);
    ui.emoji_sw.set_active(state.pinyin.emoji_enabled);

    // Wayland & Electron Diagnostics
    if state.wayland_env_ready {
        set_badge_state(
            &ui.wayland_proto_badge,
            BadgeKind::Ok,
            tr(loc, "已就绪", "Ready"),
        );
    } else {
        set_badge_state(
            &ui.wayland_proto_badge,
            BadgeKind::Warn,
            tr(loc, "待完善", "Needs Env"),
        );
    }
    let env_summary = format_session_env_summary(
        state.diagnostics.env_xmodifiers.as_deref(),
        state.diagnostics.env_gtk_im_module.as_deref(),
        state.diagnostics.env_qt_im_module.as_deref(),
    );
    ui.env_vars_val.set_text(&env_summary);
    ui.electron_sw.set_active(state.electron_ime_flags_enabled);

    let binary_ok = state.diagnostics.binary_installed;
    *ctx.current_state.borrow_mut() = Some(state);
    set_tier2_enabled(&ui, ro, binary_ok, has_add, follow_niridesk, &access);
    ctx.changes.update(access);
}
