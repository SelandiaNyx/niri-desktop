//! Snapshot applier & async Fcitx5 probe coordinator for `"input-fcitx5"`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    Fcitx5BundlePreset, probe_fcitx5_full_state, reload_or_restart_fcitx5, save_fcitx5_profile_ims,
    scan_available_fcitx5_themes,
};

use super::handles::Fcitx5Ui;
use super::helpers::{
    CloudBackendChoice, ProbedFcitx5Bundle, TriggerHotkeyChoice, available_im_dropdown_label,
    bundle_cta_label, fcitx5_status_badge_copy, friendly_im_name, populate_string_dropdown,
    promote_im_to_default,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list_row, clear_box_children, make_pill_button,
    set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) fn wire_snapshot_and_probe(
    ui: &Fcitx5Ui,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let card = ui.card.clone();
    let status_badge = ui.status_badge.clone();
    let refresh_btn = ui.refresh_btn.clone();
    let reload_btn = ui.reload_btn.clone();
    let prefs_btn = ui.prefs_btn.clone();
    let hero_group_val = ui.hero_group_val.clone();
    let hero_pkg_badges = ui.hero_pkg_badges.clone();
    let pinyin_tile_badge = ui.pinyin_tile_badge.clone();
    let pinyin_tile_btn = ui.pinyin_tile_btn.clone();
    let rime_tile_badge = ui.rime_tile_badge.clone();
    let rime_tile_btn = ui.rime_tile_btn.clone();
    let tier2_missing_hint = ui.tier2_missing_hint.clone();
    let ims_rows_box = ui.ims_rows_box.clone();
    let add_im_dd = ui.add_im_dd.clone();
    let add_im_btn = ui.add_im_btn.clone();
    let hotkey_custom_badge = ui.hotkey_custom_badge.clone();
    let hotkey_seg = ui.hotkey_seg.clone();
    let share_seg = ui.share_seg.clone();
    let preedit_sw = ui.preedit_sw.clone();
    let focus_info_sw = ui.focus_info_sw.clone();
    let active_default_sw = ui.active_default_sw.clone();
    let save_core_btn = ui.save_core_btn.clone();
    let orient_seg = ui.orient_seg.clone();
    let page_size_spin = ui.page_size_spin.clone();
    let follow_theme_sw = ui.follow_theme_sw.clone();
    let theme_dd = ui.theme_dd.clone();
    let per_dpi_sw = ui.per_dpi_sw.clone();
    let frac_scale_sw = ui.frac_scale_sw.clone();
    let tray_text_sw = ui.tray_text_sw.clone();
    let save_ui_btn = ui.save_ui_btn.clone();
    let pinyin_missing_list = ui.pinyin_missing_list.clone();
    let pinyin_list = ui.pinyin_list.clone();
    let cloud_sw = ui.cloud_sw.clone();
    let cloud_backend_seg = ui.cloud_backend_seg.clone();
    let fuzzy_sw = ui.fuzzy_sw.clone();
    let emoji_sw = ui.emoji_sw.clone();
    let predict_sw = ui.predict_sw.clone();
    let save_pinyin_btn = ui.save_pinyin_btn.clone();
    let wayland_proto_badge = ui.wayland_proto_badge.clone();
    let env_vars_val = ui.env_vars_val.clone();
    let electron_sw = ui.electron_sw.clone();
    let updating_ui = ui.updating_ui.clone();
    let busy = ui.busy.clone();
    let current_state = ui.current_state.clone();
    let core_state = ui.core_state.clone();
    let ui_state = ui.ui_state.clone();
    let pinyin_state = ui.pinyin_state.clone();
    let theme_options = ui.theme_options.clone();
    let add_im_candidates = ui.add_im_candidates.clone();
    let refresh_hook = ui.refresh_hook.clone();
    let ro = ui.ro;
    // ========================================================================
    // Snapshot Applier & Refresh Coordinator
    // ========================================================================

    let set_tier2_enabled = {
        let hotkey_seg_c = hotkey_seg.clone();
        let share_seg_c = share_seg.clone();
        let preedit_sw_c = preedit_sw.clone();
        let focus_info_sw_c = focus_info_sw.clone();
        let active_default_sw_c = active_default_sw.clone();
        let save_core_btn_c = save_core_btn.clone();
        let orient_seg_c = orient_seg.clone();
        let page_size_spin_c = page_size_spin.clone();
        let follow_theme_sw_c = follow_theme_sw.clone();
        let theme_dd_c = theme_dd.clone();
        let per_dpi_sw_c = per_dpi_sw.clone();
        let frac_scale_sw_c = frac_scale_sw.clone();
        let tray_text_sw_c = tray_text_sw.clone();
        let save_ui_btn_c = save_ui_btn.clone();
        let cloud_sw_c = cloud_sw.clone();
        let cloud_backend_seg_c = cloud_backend_seg.clone();
        let fuzzy_sw_c = fuzzy_sw.clone();
        let predict_sw_c = predict_sw.clone();
        let emoji_sw_c = emoji_sw.clone();
        let save_pinyin_btn_c = save_pinyin_btn.clone();
        let add_im_dd_c = add_im_dd.clone();
        let add_im_btn_c = add_im_btn.clone();
        let electron_sw_c = electron_sw.clone();
        let tier2_hint_c = tier2_missing_hint.clone();

        Rc::new(move |installed: bool, has_add_candidates: bool, follow_theme: bool| {
            let allow_edit = installed && !ro;
            tier2_hint_c.set_visible(!installed);

            hotkey_seg_c.set_sensitive(allow_edit);
            share_seg_c.set_sensitive(allow_edit);
            preedit_sw_c.set_sensitive(allow_edit);
            focus_info_sw_c.set_sensitive(allow_edit);
            active_default_sw_c.set_sensitive(allow_edit);
            save_core_btn_c.set_sensitive(allow_edit);

            orient_seg_c.set_sensitive(allow_edit);
            page_size_spin_c.set_sensitive(allow_edit);
            follow_theme_sw_c.set_sensitive(allow_edit);
            theme_dd_c.set_sensitive(allow_edit && !follow_theme);
            per_dpi_sw_c.set_sensitive(allow_edit);
            frac_scale_sw_c.set_sensitive(allow_edit);
            tray_text_sw_c.set_sensitive(allow_edit);
            save_ui_btn_c.set_sensitive(allow_edit);

            cloud_sw_c.set_sensitive(allow_edit);
            cloud_backend_seg_c.set_sensitive(allow_edit);
            fuzzy_sw_c.set_sensitive(allow_edit);
            predict_sw_c.set_sensitive(allow_edit);
            emoji_sw_c.set_sensitive(allow_edit);
            save_pinyin_btn_c.set_sensitive(allow_edit);

            add_im_dd_c.set_sensitive(allow_edit && has_add_candidates);
            add_im_btn_c.set_sensitive(allow_edit && has_add_candidates);
            electron_sw_c.set_sensitive(!ro);
        })
    };

    let apply_snapshot: Rc<dyn Fn(ProbedFcitx5Bundle)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let status_b = status_badge.clone();
        let reload_b = reload_btn.clone();
        let prefs_b = prefs_btn.clone();
        let hero_grp = hero_group_val.clone();
        let hero_pkgs = hero_pkg_badges.clone();
        let pinyin_b = pinyin_tile_badge.clone();
        let pinyin_cta = pinyin_tile_btn.clone();
        let rime_b = rime_tile_badge.clone();
        let rime_cta = rime_tile_btn.clone();
        let ims_rows = ims_rows_box.clone();
        let add_dd = add_im_dd.clone();
        let add_cands_ref = Rc::clone(&add_im_candidates);
        let state_ref = Rc::clone(&current_state);
        let core_ref = Rc::clone(&core_state);
        let ui_ref = Rc::clone(&ui_state);
        let pinyin_ref = Rc::clone(&pinyin_state);
        let themes_ref = Rc::clone(&theme_options);
        let refresh_slot = Rc::clone(&refresh_hook);
        let busy_ref = Rc::clone(&busy);
        let guard = Rc::clone(&updating_ui);

        let hk_seg = hotkey_seg.clone();
        let hk_custom = hotkey_custom_badge.clone();
        let sh_seg = share_seg.clone();
        let pre_sw = preedit_sw.clone();
        let foc_sw = focus_info_sw.clone();
        let act_sw = active_default_sw.clone();

        let or_seg = orient_seg.clone();
        let pg_spin = page_size_spin.clone();
        let ft_sw = follow_theme_sw.clone();
        let th_dd = theme_dd.clone();
        let dpi_sw = per_dpi_sw.clone();
        let frac_sw = frac_scale_sw.clone();
        let tray_sw = tray_text_sw.clone();

        let py_missing_list = pinyin_missing_list.clone();
        let py_list = pinyin_list.clone();
        let cl_sw = cloud_sw.clone();
        let cl_seg = cloud_backend_seg.clone();
        let fz_sw = fuzzy_sw.clone();
        let pr_sw = predict_sw.clone();
        let em_sw = emoji_sw.clone();

        let wl_badge = wayland_proto_badge.clone();
        let env_val = env_vars_val.clone();
        let el_sw = electron_sw.clone();
        let enable_tier2 = Rc::clone(&set_tier2_enabled);

        Rc::new(move |bundle: ProbedFcitx5Bundle| {
            guard.set(true);
            let ProbedFcitx5Bundle { state, themes } = bundle;

            let (sk, st) = fcitx5_status_badge_copy(&state.diagnostics, loc);
            set_badge_state(&status_b, sk, &st);
            reload_b.set_sensitive(!ro && state.diagnostics.binary_installed);
            prefs_b.set_sensitive(!ro && state.diagnostics.configtool_installed);

            let grp = state
                .diagnostics
                .profile
                .active_group
                .as_deref()
                .unwrap_or("Default");
            let lay = state
                .diagnostics
                .profile
                .default_layout
                .as_deref()
                .unwrap_or("us");
            let def_im = state
                .diagnostics
                .profile
                .default_im
                .as_deref()
                .unwrap_or("-");
            hero_grp.set_text(&format!("{grp} ({lay}) · {def_im}"));

            clear_box_children(&hero_pkgs);
            for (pkg, ok) in [
                ("fcitx5", state.installed_packages.fcitx5),
                ("fcitx5-gtk", state.installed_packages.fcitx5_gtk),
                ("fcitx5-qt", state.installed_packages.fcitx5_qt),
                ("fcitx5-configtool", state.installed_packages.fcitx5_configtool),
            ] {
                let chip = gtk4::Label::new(Some(pkg));
                set_badge_state(
                    &chip,
                    if ok { BadgeKind::Ok } else { BadgeKind::Neutral },
                    pkg,
                );
                chip.add_css_class("nd-user-content");
                hero_pkgs.append(&chip);
            }

            let py_installed = state
                .installed_packages
                .is_bundle_installed(Fcitx5BundlePreset::ChinesePinyin);
            set_badge_state(
                &pinyin_b,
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
            pinyin_cta.set_label(bundle_cta_label(py_installed, false, loc));
            pinyin_cta.set_sensitive(!ro);

            let rime_installed = state
                .installed_packages
                .is_bundle_installed(Fcitx5BundlePreset::ChineseRime);
            set_badge_state(
                &rime_b,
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
            rime_cta.set_label(bundle_cta_label(rime_installed, true, loc));
            rime_cta.set_sensitive(!ro);

            // Rebuild Active Input Methods list
            clear_box_children(&ims_rows);
            let configured_ims = state.diagnostics.profile.configured_ims.clone();
            let default_layout = state
                .diagnostics
                .profile
                .default_layout
                .clone()
                .unwrap_or_else(|| "us".to_string());
            let primary_im = state
                .diagnostics
                .profile
                .default_im
                .clone()
                .or_else(|| {
                    configured_ims
                        .iter()
                        .find(|im| !im.starts_with("keyboard-"))
                        .cloned()
                })
                .or_else(|| configured_ims.first().cloned());

            if configured_ims.is_empty() {
                let empty_row = build_list_row(
                    None,
                    tr(
                        loc,
                        "尚未配置任何输入法方案，请点击上方一键配好或从下方添加。",
                        "No active input methods configured yet; quick-configure above or add one below.",
                    ),
                    None,
                    false,
                );
                ims_rows.append(&empty_row.root);
            } else {
                let total_ims = configured_ims.len();
                for (idx, im_id) in configured_ims.iter().enumerate() {
                    let friendly = friendly_im_name(im_id, &state.available_ims, loc);
                    let row = build_list_row(None, &friendly, None, false);
                    row.root.add_css_class("compact");
                    row.title.add_css_class("nd-user-content");

                    // Prepend numeric order badge before title
                    if let Some(hbox) = row.root.downcast_ref::<gtk4::Box>() {
                        let order_lbl = gtk4::Label::new(Some(&format!("{}", idx + 1)));
                        order_lbl.add_css_class("nd-badge");
                        order_lbl.add_css_class("nd-tabular");
                        order_lbl.set_valign(gtk4::Align::Center);
                        hbox.prepend(&order_lbl);
                    }

                    let id_badge = gtk4::Label::new(Some(im_id));
                    id_badge.add_css_class("nd-badge");
                    id_badge.add_css_class("nd-user-content");
                    row.trailing.append(&id_badge);

                    let is_primary = primary_im.as_deref() == Some(im_id.as_str());
                    if is_primary {
                        let def_badge =
                            gtk4::Label::new(Some(tr(loc, "默认", "Default")));
                        set_badge_state(&def_badge, BadgeKind::Accent, tr(loc, "默认", "Default"));
                        row.trailing.append(&def_badge);
                    }

                    let can_mutate = state.diagnostics.binary_installed && !ro;

                    let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
                    up_btn.add_css_class("nd-pill-btn");
                    up_btn.add_css_class("icon-only");
                    up_btn.set_sensitive(can_mutate && idx > 0);
                    up_btn.set_tooltip_text(Some(tr(loc, "上移", "Move Up")));
                    set_pointer(&up_btn);

                    let down_btn = gtk4::Button::from_icon_name("go-down-symbolic");
                    down_btn.add_css_class("nd-pill-btn");
                    down_btn.add_css_class("icon-only");
                    down_btn.set_sensitive(can_mutate && idx + 1 < total_ims);
                    down_btn.set_tooltip_text(Some(tr(loc, "下移", "Move Down")));
                    set_pointer(&down_btn);

                    let set_def_btn =
                        make_pill_button(tr(loc, "设为默认", "Set Default"), false);
                    set_def_btn.set_sensitive(can_mutate && !is_primary);

                    let remove_btn = gtk4::Button::with_label(tr(loc, "移除", "Remove"));
                    remove_btn.add_css_class("nd-action-danger");
                    remove_btn.set_sensitive(can_mutate && total_ims > 1);
                    set_pointer(&remove_btn);

                    let spawn_im_save = |next_ims: Vec<String>| -> Box<dyn Fn()> {
                        let rt_s = rt_c.clone();
                        let coord_s = coord_c.clone();
                        let busy_s = Rc::clone(&busy_ref);
                        let slot_s = Rc::clone(&refresh_slot);
                        let lay_s = default_layout.clone();
                        Box::new(move || {
                            if rt_s.read_only_mode || busy_s.replace(true) {
                                return;
                            }
                            let ims_move = next_ims.clone();
                            let lay_move = lay_s.clone();
                            let busy_done = Rc::clone(&busy_s);
                            let coord_done = coord_s.clone();
                            let slot_done = Rc::clone(&slot_s);
                            coord_s.spawn_scoped(
                                &rt_s,
                                async move {
                                    tokio::task::spawn_blocking(move || {
                                        save_fcitx5_profile_ims(&ims_move, &lay_move)
                                    })
                                    .await
                                    .map_err(|e| e.to_string())
                                    .and_then(|r| r.map_err(|e| e.to_string()))?;
                                    reload_or_restart_fcitx5().await.map_err(|e| e.to_string())
                                },
                                move |res| {
                                    busy_done.set(false);
                                    match res {
                                        Ok(_) => {
                                            coord_done.toast(tr(
                                                loc,
                                                "已更新输入法顺序并重载 Fcitx5。",
                                                "Updated input method order and reloaded Fcitx5.",
                                            ));
                                        }
                                        Err(err) => {
                                            coord_done.toast(&match loc {
                                                UiLocale::ZhCn => {
                                                    format!("更新输入法列表失败：{err}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Failed updating input methods: {err}")
                                                }
                                            });
                                        }
                                    }
                                    if let Some(ref rf) = *slot_done.borrow() {
                                        rf();
                                    }
                                },
                            );
                        })
                    };

                    {
                        let mut moved = configured_ims.clone();
                        if idx > 0 {
                            moved.swap(idx, idx - 1);
                        }
                        let act = spawn_im_save(moved);
                        up_btn.connect_clicked(move |_| act());
                    }
                    {
                        let mut moved = configured_ims.clone();
                        if idx + 1 < total_ims {
                            moved.swap(idx, idx + 1);
                        }
                        let act = spawn_im_save(moved);
                        down_btn.connect_clicked(move |_| act());
                    }
                    {
                        let mut promoted = configured_ims.clone();
                        promote_im_to_default(&mut promoted, im_id);
                        let act = spawn_im_save(promoted);
                        set_def_btn.connect_clicked(move |_| act());
                    }
                    {
                        let mut pruned = configured_ims.clone();
                        pruned.remove(idx);
                        let act = spawn_im_save(pruned);
                        remove_btn.connect_clicked(move |_| act());
                    }

                    row.trailing.append(&up_btn);
                    row.trailing.append(&down_btn);
                    row.trailing.append(&set_def_btn);
                    row.trailing.append(&remove_btn);
                    ims_rows.append(&row.root);
                }
            }

            // Populate "+ Add" DropDown with unconfigured available IMs (or all available IMs if none left)
            let mut add_ids = Vec::new();
            let mut add_labels = Vec::new();
            for im in &state.available_ims {
                if !configured_ims.iter().any(|c| c == &im.id) {
                    add_ids.push(im.id.clone());
                    add_labels.push(available_im_dropdown_label(im, loc));
                }
            }
            populate_string_dropdown(
                &add_dd,
                &add_labels,
                0,
                tr(loc, "所有已安装输入法均已添加", "All installed engines added"),
            );
            let has_add = !add_ids.is_empty();
            *add_cands_ref.borrow_mut() = add_ids;

            // Core Config widgets
            *core_ref.borrow_mut() = state.core.clone();
            let (hk_choice, custom_hk) = TriggerHotkeyChoice::from_core(&state.core);
            hk_seg.set_active(hk_choice);
            if let Some(custom) = custom_hk {
                hk_custom.set_text(&custom);
                hk_custom.set_visible(true);
            } else {
                hk_custom.set_visible(false);
            }
            sh_seg.set_active(state.core.share_input_state);
            pre_sw.set_active(state.core.preedit_enabled_by_default);
            foc_sw.set_active(state.core.show_im_info_on_focus);
            act_sw.set_active(state.core.active_by_default);

            // UI Config widgets
            *ui_ref.borrow_mut() = state.ui.clone();
            or_seg.set_active(state.ui.vertical_candidate_list);
            pg_spin.set_value(f64::from(state.core.page_size.clamp(3, 10)));
            let follow_niridesk = state.ui.theme.trim() == "niridesk";
            ft_sw.set_active(follow_niridesk);
            let mut theme_list = themes;
            if !state.ui.theme.trim().is_empty()
                && !theme_list.iter().any(|t| t == &state.ui.theme)
            {
                theme_list.insert(0, state.ui.theme.clone());
            }
            let sel_theme_idx = theme_list
                .iter()
                .position(|t| t == &state.ui.theme)
                .unwrap_or(0);
            populate_string_dropdown(
                &th_dd,
                &theme_list,
                sel_theme_idx,
                tr(loc, "未检测到主题", "No themes"),
            );
            *themes_ref.borrow_mut() = theme_list;
            dpi_sw.set_active(state.ui.per_screen_dpi);
            frac_sw.set_active(state.ui.enable_fractional_scale);
            tray_sw.set_active(state.ui.prefer_text_icon);

            // Pinyin Config widgets
            *pinyin_ref.borrow_mut() = state.pinyin.clone();
            py_missing_list.set_visible(!state.pinyin.pinyin_available);
            py_list.set_visible(state.pinyin.pinyin_available);
            cl_sw.set_active(state.pinyin.cloud_pinyin_enabled);
            cl_seg.set_active(CloudBackendChoice::from_raw(&state.pinyin.cloud_backend));
            fz_sw.set_active(state.pinyin.fuzzy_pinyin);
            pr_sw.set_active(state.pinyin.prediction_enabled);
            em_sw.set_active(state.pinyin.emoji_enabled);

            // Wayland & Electron Diagnostics
            if state.wayland_env_ready {
                set_badge_state(
                    &wl_badge,
                    BadgeKind::Ok,
                    tr(loc, "已就绪", "Ready"),
                );
            } else {
                set_badge_state(
                    &wl_badge,
                    BadgeKind::Warn,
                    tr(loc, "待完善", "Needs Env"),
                );
            }
            let mut env_parts = Vec::new();
            if let Some(ref v) = state.diagnostics.env_xmodifiers {
                env_parts.push(format!("XMODIFIERS={v}"));
            }
            if let Some(ref v) = state.diagnostics.env_gtk_im_module {
                env_parts.push(format!("GTK_IM_MODULE={v}"));
            }
            if let Some(ref v) = state.diagnostics.env_qt_im_module {
                env_parts.push(format!("QT_IM_MODULE={v}"));
            }
            if env_parts.is_empty() {
                env_val.set_text("Wayland text-input-v3");
            } else {
                env_val.set_text(&env_parts.join(" · "));
            }
            el_sw.set_active(state.electron_ime_flags_enabled);

            let binary_ok = state.diagnostics.binary_installed;
            *state_ref.borrow_mut() = Some(state);
            enable_tier2(binary_ok, has_add, follow_niridesk);
            guard.set(false);
        })
    };

    let trigger_probe: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let applier = Rc::clone(&apply_snapshot);
        let r_btn = refresh_btn.clone();
        let probing = Rc::new(Cell::new(false));

        Rc::new(move || {
            if probing.replace(true) {
                return;
            }
            r_btn.set_sensitive(false);
            let probing_done = Rc::clone(&probing);
            let r_done = r_btn.clone();
            let applier_done = Rc::clone(&applier);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(|| ProbedFcitx5Bundle {
                        state: probe_fcitx5_full_state(),
                        themes: scan_available_fcitx5_themes(),
                    })
                    .await
                    .unwrap_or_else(|_| ProbedFcitx5Bundle {
                        state: probe_fcitx5_full_state(),
                        themes: scan_available_fcitx5_themes(),
                    })
                },
                move |bundle| {
                    probing_done.set(false);
                    r_done.set_sensitive(true);
                    applier_done(bundle);
                },
            );
        })
    };
    *refresh_hook.borrow_mut() = Some(Rc::clone(&trigger_probe));
    {
        let slot_clear = Rc::clone(&refresh_hook);
        card.connect_destroy(move |_| {
            slot_clear.borrow_mut().take();
        });
    }


    trigger_probe
}
