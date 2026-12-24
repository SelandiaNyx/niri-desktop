//! Signal wiring and async apply handlers for Card `"appearance-fonts-themes"`.
//!
//! - **What this file owns**: Refresh trigger, live Pango font specimen updates, icon metadata
//!   updates, cursor size pill ↔ spinbutton synchronization, and async apply handlers for UI font,
//!   monospace font, icon theme, and cursor theme/size.
//! - **Explicitly does NOT own**: Widget layout construction (`fonts_card.rs`) or cross-ecosystem
//!   sync (`ecosystem_card.rs`).

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    apply_cursor_theme_and_size, apply_icon_theme, apply_mono_font, apply_ui_font,
};

use crate::domains::{DomainCoordinator, set_pill_active};
use crate::runtime::StudioRuntime;

use super::helpers::{FontsCardRefs, apply_pango_font_preview};

pub(super) fn wire_fonts_card_actions(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    trigger_probe: Rc<dyn Fn()>,
    refs: FontsCardRefs,
) {
    let FontsCardRefs {
        refresh_btn,
        status_lbl,
        ui_dd,
        ui_size_spin,
        ui_specimen,
        ui_active_badge,
        apply_ui_btn,
        mono_dd,
        mono_size_spin,
        mono_specimen,
        mono_active_badge,
        apply_mono_btn,
        icon_dd,
        icon_meta_lbl,
        icon_active_badge,
        apply_icon_btn,
        cursor_dd,
        cursor_size_spin,
        cursor_active_badge,
        apply_cursor_btn,
        size_pills,
        ui_font_list,
        mono_font_list,
        icon_id_list,
        icon_meta_map,
        cursor_id_list,
        updating_ui,
    } = refs;

    {
        let probe_fn = Rc::clone(&trigger_probe);
        refresh_btn.connect_clicked(move |_| probe_fn());
    }

    // Live Pango preview updates on UI & Mono font dropdown/spin changes
    {
        let list_ref = Rc::clone(&ui_font_list);
        let spin_w = ui_size_spin.clone();
        let spec_w = ui_specimen.clone();
        let guard = Rc::clone(&updating_ui);
        ui_dd.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            if let Some(fam) = list_ref.borrow().get(dd.selected() as usize) {
                apply_pango_font_preview(&spec_w, fam, spin_w.value_as_int().clamp(6, 48) as u32);
            }
        });
    }
    {
        let list_ref = Rc::clone(&ui_font_list);
        let dd_w = ui_dd.clone();
        let spec_w = ui_specimen;
        let guard = Rc::clone(&updating_ui);
        ui_size_spin.connect_value_changed(move |sp| {
            if guard.get() {
                return;
            }
            if let Some(fam) = list_ref.borrow().get(dd_w.selected() as usize) {
                apply_pango_font_preview(&spec_w, fam, sp.value_as_int().clamp(6, 48) as u32);
            }
        });
    }
    {
        let list_ref = Rc::clone(&mono_font_list);
        let spin_w = mono_size_spin.clone();
        let spec_w = mono_specimen.clone();
        let guard = Rc::clone(&updating_ui);
        mono_dd.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            if let Some(fam) = list_ref.borrow().get(dd.selected() as usize) {
                apply_pango_font_preview(&spec_w, fam, spin_w.value_as_int().clamp(6, 48) as u32);
            }
        });
    }
    {
        let list_ref = Rc::clone(&mono_font_list);
        let dd_w = mono_dd.clone();
        let spec_w = mono_specimen;
        let guard = Rc::clone(&updating_ui);
        mono_size_spin.connect_value_changed(move |sp| {
            if guard.get() {
                return;
            }
            if let Some(fam) = list_ref.borrow().get(dd_w.selected() as usize) {
                apply_pango_font_preview(&spec_w, fam, sp.value_as_int().clamp(6, 48) as u32);
            }
        });
    }

    // Update icon metadata caption on icon dropdown selection
    {
        let ids_ref = Rc::clone(&icon_id_list);
        let meta_ref = Rc::clone(&icon_meta_map);
        let meta_w = icon_meta_lbl;
        let guard = Rc::clone(&updating_ui);
        icon_dd.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            if let Some(id) = ids_ref.borrow().get(dd.selected() as usize)
                && let Some((_, desc)) = meta_ref.borrow().iter().find(|(k, _)| k == id)
            {
                meta_w.set_text(desc);
            }
        });
    }

    // Sync cursor size preset pills <-> spinbutton
    for (sz, btn) in size_pills.borrow().iter() {
        let target_sz = *sz;
        let spin_w = cursor_size_spin.clone();
        let pills_ref = Rc::clone(&size_pills);
        let guard = Rc::clone(&updating_ui);
        btn.connect_clicked(move |_| {
            guard.set(true);
            spin_w.set_value(f64::from(target_sz));
            for (p, b) in pills_ref.borrow().iter() {
                set_pill_active(b, *p == target_sz);
            }
            guard.set(false);
        });
    }
    {
        let pills_ref = Rc::clone(&size_pills);
        let guard = Rc::clone(&updating_ui);
        cursor_size_spin.connect_value_changed(move |sp| {
            if guard.get() {
                return;
            }
            let sz = sp.value_as_int().clamp(16, 96) as u32;
            for (p, b) in pills_ref.borrow().iter() {
                set_pill_active(b, *p == sz);
            }
        });
    }

    // Apply UI Font
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let list_ref = Rc::clone(&ui_font_list);
        let dd_w = ui_dd;
        let spin_w = ui_size_spin;
        let st_lbl = status_lbl.clone();
        let badge_w = ui_active_badge;

        apply_ui_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let Some(family) = list_ref.borrow().get(dd_w.selected() as usize).cloned() else {
                return;
            };
            let size_pt = spin_w.value_as_int().clamp(6, 48) as u32;
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let st_done = st_lbl.clone();
            let badge_done = badge_w.clone();
            let fam_disp = family.clone();

            coord_c.spawn_scoped(
                &rt,
                async move { apply_ui_font(&family, size_pt).await.map_err(|e| e.to_string()) },
                move |res| {
                    btn_done.set_sensitive(!rt_done.read_only_mode);
                    match res {
                        Ok(_) => {
                            badge_done.set_text(&format!("{fam_disp} {size_pt}"));
                            {
                                let mut cfg = rt_done.theme_state.borrow_mut();
                                cfg.set_ui_font_override(Some(fam_disp.clone()));
                                coord_done.notify_theme_changed(&cfg);
                            }
                            rt_done.send_daemon_ipc(
                                niridesk_ipc::DaemonRequest::reload_theme_simple(None, None),
                            );
                            let msg = match loc {
                                UiLocale::ZhCn => format!(
                                    "已将界面字体更新为 {fam_disp} {size_pt}pt（已同步 GTK3/GTK4 settings.ini）。"
                                ),
                                UiLocale::EnUs => format!(
                                    "Updated UI font to {fam_disp} {size_pt}pt (GTK3/GTK4 settings.ini synced)."
                                ),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("应用界面字体失败：{err}"),
                                UiLocale::EnUs => format!("Failed applying UI font: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Apply Monospace Font
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let list_ref = Rc::clone(&mono_font_list);
        let dd_w = mono_dd;
        let spin_w = mono_size_spin;
        let st_lbl = status_lbl.clone();
        let badge_w = mono_active_badge;

        apply_mono_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let Some(family) = list_ref.borrow().get(dd_w.selected() as usize).cloned() else {
                return;
            };
            let size_pt = spin_w.value_as_int().clamp(6, 48) as u32;
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let st_done = st_lbl.clone();
            let badge_done = badge_w.clone();
            let fam_disp = family.clone();

            coord_c.spawn_scoped(
                &rt,
                async move { apply_mono_font(&family, size_pt).await.map_err(|e| e.to_string()) },
                move |res| {
                    btn_done.set_sensitive(!rt_done.read_only_mode);
                    match res {
                        Ok(_) => {
                            badge_done.set_text(&format!("{fam_disp} {size_pt}"));
                            {
                                let mut cfg = rt_done.theme_state.borrow_mut();
                                cfg.set_mono_font_override(
                                    Some(fam_disp.clone()),
                                    Some(size_pt as f32),
                                );
                                coord_done.notify_theme_changed(&cfg);
                            }
                            rt_done.send_daemon_ipc(
                                niridesk_ipc::DaemonRequest::reload_theme_simple(None, None),
                            );
                            let msg = match loc {
                                UiLocale::ZhCn => format!(
                                    "已将等宽字体更新为 {fam_disp} {size_pt}pt。"
                                ),
                                UiLocale::EnUs => format!(
                                    "Updated monospace font to {fam_disp} {size_pt}pt."
                                ),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("应用等宽字体失败：{err}"),
                                UiLocale::EnUs => format!("Failed applying monospace font: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Apply Icon Theme
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let list_ref = Rc::clone(&icon_id_list);
        let dd_w = icon_dd;
        let st_lbl = status_lbl.clone();
        let badge_w = icon_active_badge;

        apply_icon_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let Some(theme_id) = list_ref.borrow().get(dd_w.selected() as usize).cloned() else {
                return;
            };
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let st_done = st_lbl.clone();
            let badge_done = badge_w.clone();
            let id_disp = theme_id.clone();

            coord_c.spawn_scoped(
                &rt,
                async move { apply_icon_theme(&theme_id).await.map_err(|e| e.to_string()) },
                move |res| {
                    btn_done.set_sensitive(!rt_done.read_only_mode);
                    match res {
                        Ok(_) => {
                            badge_done.set_text(&id_disp);
                            {
                                let mut cfg = rt_done.theme_state.borrow_mut();
                                cfg.resolved =
                                    cfg.resolved.clone().with_icon_theme(Some(id_disp.clone()));
                                coord_done.notify_theme_changed(&cfg);
                            }
                            rt_done.send_daemon_ipc(
                                niridesk_ipc::DaemonRequest::reload_theme_simple(None, None),
                            );
                            let msg = match loc {
                                UiLocale::ZhCn => format!(
                                    "已将图标主题切换为 {id_disp}（已同步 GTK3/GTK4 settings.ini 与 gsettings）。"
                                ),
                                UiLocale::EnUs => format!(
                                    "Applied icon theme {id_disp} across GTK3/GTK4 settings.ini and gsettings."
                                ),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("切换图标主题失败：{err}"),
                                UiLocale::EnUs => format!("Failed applying icon theme: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Apply Cursor Theme & Size
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let list_ref = Rc::clone(&cursor_id_list);
        let dd_w = cursor_dd;
        let spin_w = cursor_size_spin;
        let st_lbl = status_lbl;
        let badge_w = cursor_active_badge;

        apply_cursor_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let Some(theme_id) = list_ref.borrow().get(dd_w.selected() as usize).cloned() else {
                return;
            };
            let size = spin_w.value_as_int().clamp(16, 96) as u32;
            btn.set_sensitive(false);
            let root = rt.niri_root_config.clone();
            let niri_c = rt.niri.clone();
            let btn_done = btn.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let st_done = st_lbl.clone();
            let badge_done = badge_w.clone();
            let id_disp = theme_id.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    apply_cursor_theme_and_size(&theme_id, size, &root, niri_c.as_ref())
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(!rt_done.read_only_mode);
                    match res {
                        Ok(outcome) => {
                            badge_done.set_text(&format!("{id_disp} · {size}px"));
                            rt_done.send_daemon_ipc(
                                niridesk_ipc::DaemonRequest::reload_theme_simple(None, None),
                            );
                            let msg = match loc {
                                UiLocale::ZhCn => {
                                    if outcome.niri_input_kdl_updated {
                                        format!(
                                            "已将指针主题设为 {id_disp} ({size}px)，并已校验写入 Niri input.kdl 与 GTK3/GTK4 settings.ini。"
                                        )
                                    } else {
                                        format!(
                                            "已将指针主题设为 {id_disp} ({size}px)（已更新 GTK3/GTK4 settings.ini）。"
                                        )
                                    }
                                }
                                UiLocale::EnUs => {
                                    if outcome.niri_input_kdl_updated {
                                        format!(
                                            "Cursor theme set to {id_disp} ({size}px) across Niri input.kdl, GTK3/GTK4 settings.ini, and gsettings."
                                        )
                                    } else {
                                        format!(
                                            "Cursor theme set to {id_disp} ({size}px) in GTK3/GTK4 settings.ini."
                                        )
                                    }
                                }
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("应用指针主题失败：{err}"),
                                UiLocale::EnUs => format!("Failed applying cursor theme: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }
}
