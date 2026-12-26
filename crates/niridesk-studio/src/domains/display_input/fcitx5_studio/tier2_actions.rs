//! Tier 2 control wiring: add IM, core/UI/Pinyin saves, and Electron Wayland IME flag.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    reload_or_restart_fcitx5, save_fcitx5_core_config, save_fcitx5_pinyin_config,
    save_fcitx5_profile_ims, save_fcitx5_ui_config, set_electron_wayland_ime_flags,
};

use super::handles::Fcitx5Ui;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) fn wire_tier2_actions(
    ui: &Fcitx5Ui,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let add_im_dd = ui.add_im_dd.clone();
    let add_im_btn = ui.add_im_btn.clone();
    let preedit_sw = ui.preedit_sw.clone();
    let focus_info_sw = ui.focus_info_sw.clone();
    let active_default_sw = ui.active_default_sw.clone();
    let save_core_btn = ui.save_core_btn.clone();
    let follow_theme_sw = ui.follow_theme_sw.clone();
    let per_dpi_sw = ui.per_dpi_sw.clone();
    let frac_scale_sw = ui.frac_scale_sw.clone();
    let tray_text_sw = ui.tray_text_sw.clone();
    let save_ui_btn = ui.save_ui_btn.clone();
    let cloud_sw = ui.cloud_sw.clone();
    let fuzzy_sw = ui.fuzzy_sw.clone();
    let emoji_sw = ui.emoji_sw.clone();
    let predict_sw = ui.predict_sw.clone();
    let save_pinyin_btn = ui.save_pinyin_btn.clone();
    let electron_sw = ui.electron_sw.clone();
    let ro = ui.ro;
    let page_size_spin = ui.page_size_spin.clone();
    let theme_dd = ui.theme_dd.clone();
    let updating_ui = ui.updating_ui.clone();
    let busy = ui.busy.clone();
    let current_state = ui.current_state.clone();
    let core_state = ui.core_state.clone();
    let ui_state = ui.ui_state.clone();
    let pinyin_state = ui.pinyin_state.clone();
    let theme_options = ui.theme_options.clone();
    let add_im_candidates = ui.add_im_candidates.clone();
    let refresh_hook = ui.refresh_hook.clone();
    // ========================================================================
    // Wire Tier 2 Controls
    // ========================================================================
    // Add IM
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let state_ref = Rc::clone(&current_state);
        let cands_ref = Rc::clone(&add_im_candidates);
        let dd_c = add_im_dd;
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        add_im_btn.connect_clicked(move |_| {
            if rt.read_only_mode || busy_c.replace(true) {
                return;
            }
            let Some(new_im) = cands_ref.borrow().get(dd_c.selected() as usize).cloned() else {
                busy_c.set(false);
                return;
            };
            let (mut ims, layout) = {
                let g = state_ref.borrow();
                let Some(ref st) = *g else {
                    busy_c.set(false);
                    return;
                };
                (
                    st.diagnostics.profile.configured_ims.clone(),
                    st.diagnostics
                        .profile
                        .default_layout
                        .clone()
                        .unwrap_or_else(|| "us".to_string()),
                )
            };
            if !ims.iter().any(|x| x == &new_im) {
                ims.push(new_im.clone());
            }
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || save_fcitx5_profile_ims(&ims, &layout))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))?;
                    reload_or_restart_fcitx5().await.map_err(|e| e.to_string())
                },
                move |res| {
                    busy_done.set(false);
                    match res {
                        Ok(_) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("已添加输入法 {new_im} 并重载 Fcitx5。"),
                            UiLocale::EnUs => format!("Added {new_im} and reloaded Fcitx5."),
                        }),
                        Err(err) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("添加输入法失败：{err}"),
                            UiLocale::EnUs => format!("Failed adding input method: {err}"),
                        }),
                    }
                    let rf = slot_done.borrow().clone();
                    if let Some(rf) = rf {
                        rf();
                    }
                },
            );
        });
    }

    // Save Core Config
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let core_ref = Rc::clone(&core_state);
        let pg_spin = page_size_spin.clone();
        let pre_sw = preedit_sw.clone();
        let foc_sw = focus_info_sw.clone();
        let act_sw = active_default_sw.clone();
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        save_core_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_c.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let mut next_core = core_ref.borrow().clone();
            next_core.page_size = pg_spin.value_as_int().clamp(3, 10) as u8;
            next_core.preedit_enabled_by_default = pre_sw.is_active();
            next_core.show_im_info_on_focus = foc_sw.is_active();
            next_core.active_by_default = act_sw.is_active();
            *core_ref.borrow_mut() = next_core.clone();

            let btn_done = btn.clone();
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || save_fcitx5_core_config(&next_core))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))?;
                    reload_or_restart_fcitx5().await.map_err(|e| e.to_string())
                },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(_) => coord_done.toast(tr(
                            loc,
                            "已保存核心行为配置并重载 Fcitx5。",
                            "Saved core behavior config and reloaded Fcitx5.",
                        )),
                        Err(err) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("保存核心行为失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving core config: {err}"),
                        }),
                    }
                    let rf = slot_done.borrow().clone();
                    if let Some(rf) = rf {
                        rf();
                    }
                },
            );
        });
    }

    // Follow NiriDesk Theme switch toggles theme dropdown sensitivity
    {
        let th_dd = theme_dd.clone();
        let themes_ref = Rc::clone(&theme_options);
        let guard = Rc::clone(&updating_ui);
        follow_theme_sw.connect_state_set(move |_, active| {
            if !guard.get() {
                th_dd.set_sensitive(!ro && !active && !themes_ref.borrow().is_empty());
                if active
                    && let Some(pos) = themes_ref.borrow().iter().position(|t| t == "niridesk")
                {
                    th_dd.set_selected(pos as u32);
                }
            }
            glib::Propagation::Proceed
        });
    }

    // Save UI Config (+ sync Core DefaultPageSize if changed)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let core_ref = Rc::clone(&core_state);
        let ui_ref = Rc::clone(&ui_state);
        let themes_ref = Rc::clone(&theme_options);
        let pg_spin = page_size_spin;
        let ft_sw = follow_theme_sw;
        let th_dd = theme_dd;
        let dpi_sw = per_dpi_sw;
        let frac_sw = frac_scale_sw;
        let tray_sw = tray_text_sw;
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        save_ui_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_c.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let mut next_ui = ui_ref.borrow().clone();
            next_ui.theme = if ft_sw.is_active() {
                "niridesk".to_string()
            } else {
                themes_ref
                    .borrow()
                    .get(th_dd.selected() as usize)
                    .cloned()
                    .unwrap_or_else(|| "default".to_string())
            };
            next_ui.per_screen_dpi = dpi_sw.is_active();
            next_ui.enable_fractional_scale = frac_sw.is_active();
            next_ui.prefer_text_icon = tray_sw.is_active();
            *ui_ref.borrow_mut() = next_ui.clone();

            let desired_page_size = pg_spin.value_as_int().clamp(3, 10) as u8;
            let mut next_core = core_ref.borrow().clone();
            let core_dirty = next_core.page_size != desired_page_size;
            next_core.page_size = desired_page_size;
            *core_ref.borrow_mut() = next_core.clone();

            let btn_done = btn.clone();
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        save_fcitx5_ui_config(&next_ui)?;
                        if core_dirty {
                            save_fcitx5_core_config(&next_core)?;
                        }
                        Ok::<(), niridesk_sys::SystemOpsError>(())
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))?;
                    reload_or_restart_fcitx5().await.map_err(|e| e.to_string())
                },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(_) => coord_done.toast(tr(
                            loc,
                            "已保存候选栏外观配置并重载 Fcitx5。",
                            "Saved candidate panel style and reloaded Fcitx5.",
                        )),
                        Err(err) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("保存候选栏样式失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving panel style: {err}"),
                        }),
                    }
                    let rf = slot_done.borrow().clone();
                    if let Some(rf) = rf {
                        rf();
                    }
                },
            );
        });
    }

    // Save Pinyin Config
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let pinyin_ref = Rc::clone(&pinyin_state);
        let cl_sw = cloud_sw;
        let fz_sw = fuzzy_sw;
        let pr_sw = predict_sw;
        let em_sw = emoji_sw;
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        save_pinyin_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_c.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let mut next_py = pinyin_ref.borrow().clone();
            next_py.cloud_pinyin_enabled = cl_sw.is_active();
            next_py.fuzzy_pinyin = fz_sw.is_active();
            next_py.prediction_enabled = pr_sw.is_active();
            next_py.emoji_enabled = em_sw.is_active();
            *pinyin_ref.borrow_mut() = next_py.clone();

            let btn_done = btn.clone();
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || save_fcitx5_pinyin_config(&next_py))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))?;
                    reload_or_restart_fcitx5().await.map_err(|e| e.to_string())
                },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(_) => coord_done.toast(tr(
                            loc,
                            "已保存拼音与云输入选项并重载 Fcitx5。",
                            "Saved Pinyin options and reloaded Fcitx5.",
                        )),
                        Err(err) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("保存拼音选项失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving Pinyin options: {err}"),
                        }),
                    }
                    let rf = slot_done.borrow().clone();
                    if let Some(rf) = rf {
                        rf();
                    }
                },
            );
        });
    }

    // Toggle Electron/Chromium/Chrome Wayland IME flags
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let guard = Rc::clone(&updating_ui);
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        electron_sw.connect_state_set(move |sw, active| {
            if guard.get() || rt.read_only_mode {
                return glib::Propagation::Proceed;
            }
            if busy_c.replace(true) {
                return glib::Propagation::Stop;
            }
            sw.set_sensitive(false);
            let sw_done = sw.clone();
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || set_electron_wayland_ime_flags(active))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                },
                move |res| {
                    busy_done.set(false);
                    sw_done.set_sensitive(true);
                    match res {
                        Ok(status) => coord_done.toast(if status.enabled {
                            tr(
                                loc,
                                "已写入跨框架应用 Wayland 输入法参数。",
                                "Enabled Wayland IME flags for Electron/Chromium/Chrome.",
                            )
                        } else {
                            tr(
                                loc,
                                "已移除 NiriDesk 管理的跨框架应用输入法参数。",
                                "Removed NiriDesk-managed Electron/Chromium Wayland IME flags.",
                            )
                        }),
                        Err(err) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("更新跨框架应用参数失败：{err}"),
                            UiLocale::EnUs => format!("Failed updating Wayland IME flags: {err}"),
                        }),
                    }
                    let rf = slot_done.borrow().clone();
                    if let Some(rf) = rf {
                        rf();
                    }
                },
            );
            glib::Propagation::Proceed
        });
    }

}
