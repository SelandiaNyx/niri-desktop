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

use super::fonts_card::{
    MAX_META_TEXT_CHARS, clamp_cursor_size_f64, clamp_font_size_f64, format_cursor_badge_text,
    format_font_badge_text, format_icon_badge_text, sanitize_display_text,
};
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

    // Live Pango preview updates on UI & Mono font dropdown/spin changes (weak refs avoid cycles)
    {
        let (list_ref, spin_w, spec_w, guard) = (Rc::clone(&ui_font_list), ui_size_spin.downgrade(), ui_specimen.downgrade(), Rc::clone(&updating_ui));
        ui_dd.connect_selected_notify(move |dd| {
            if guard.get() { return; }
            let fam = list_ref.borrow().get(dd.selected() as usize).cloned();
            if let (Some(fam), Some(sp), Some(spec)) = (fam, spin_w.upgrade(), spec_w.upgrade()) {
                let clean_fam = sanitize_display_text(&fam, MAX_META_TEXT_CHARS);
                apply_pango_font_preview(&spec, &clean_fam, clamp_font_size_f64(sp.value(), 11));
            }
        });
    }
    {
        let (list_ref, dd_w, spec_w, guard) = (Rc::clone(&ui_font_list), ui_dd.downgrade(), ui_specimen.downgrade(), Rc::clone(&updating_ui));
        ui_size_spin.connect_value_changed(move |sp| {
            if guard.get() { return; }
            let Some(dd) = dd_w.upgrade() else { return; };
            let fam = list_ref.borrow().get(dd.selected() as usize).cloned();
            if let (Some(fam), Some(spec)) = (fam, spec_w.upgrade()) {
                let clean_fam = sanitize_display_text(&fam, MAX_META_TEXT_CHARS);
                apply_pango_font_preview(&spec, &clean_fam, clamp_font_size_f64(sp.value(), 11));
            }
        });
    }
    {
        let (list_ref, spin_w, spec_w, guard) = (Rc::clone(&mono_font_list), mono_size_spin.downgrade(), mono_specimen.downgrade(), Rc::clone(&updating_ui));
        mono_dd.connect_selected_notify(move |dd| {
            if guard.get() { return; }
            let fam = list_ref.borrow().get(dd.selected() as usize).cloned();
            if let (Some(fam), Some(sp), Some(spec)) = (fam, spin_w.upgrade(), spec_w.upgrade()) {
                let clean_fam = sanitize_display_text(&fam, MAX_META_TEXT_CHARS);
                apply_pango_font_preview(&spec, &clean_fam, clamp_font_size_f64(sp.value(), 11));
            }
        });
    }
    {
        let (list_ref, dd_w, spec_w, guard) = (Rc::clone(&mono_font_list), mono_dd.downgrade(), mono_specimen.downgrade(), Rc::clone(&updating_ui));
        mono_size_spin.connect_value_changed(move |sp| {
            if guard.get() { return; }
            let Some(dd) = dd_w.upgrade() else { return; };
            let fam = list_ref.borrow().get(dd.selected() as usize).cloned();
            if let (Some(fam), Some(spec)) = (fam, spec_w.upgrade()) {
                let clean_fam = sanitize_display_text(&fam, MAX_META_TEXT_CHARS);
                apply_pango_font_preview(&spec, &clean_fam, clamp_font_size_f64(sp.value(), 11));
            }
        });
    }

    // Update icon metadata caption on icon dropdown selection
    {
        let (ids_ref, meta_ref, meta_w, guard) = (Rc::clone(&icon_id_list), Rc::clone(&icon_meta_map), icon_meta_lbl.downgrade(), Rc::clone(&updating_ui));
        icon_dd.connect_selected_notify(move |dd| {
            if guard.get() { return; }
            let desc = ids_ref.borrow().get(dd.selected() as usize)
                .and_then(|id| meta_ref.borrow().iter().find(|(k, _)| k == id).map(|(_, d)| d.clone()));
            if let (Some(desc), Some(lbl)) = (desc, meta_w.upgrade()) {
                lbl.set_text(&desc);
            }
        });
    }

    // Sync cursor size preset pills <-> spinbutton via WeakRef (breaks pill <-> spin cycle)
    let size_pills_weak: Rc<Vec<(u32, glib::WeakRef<gtk4::Button>)>> = Rc::new(
        size_pills.borrow().iter().map(|(sz, b)| (*sz, b.downgrade())).collect(),
    );
    for (sz, btn) in size_pills.borrow().iter() {
        let (target_sz, spin_w, pills_w, guard) = (*sz, cursor_size_spin.downgrade(), Rc::clone(&size_pills_weak), Rc::clone(&updating_ui));
        btn.connect_clicked(move |_| {
            guard.set(true);
            if let Some(sp) = spin_w.upgrade() {
                sp.set_value(f64::from(target_sz));
            }
            for (p, bw) in pills_w.iter() {
                if let Some(b) = bw.upgrade() {
                    set_pill_active(&b, *p == target_sz);
                }
            }
            guard.set(false);
        });
    }
    {
        let (pills_w, guard) = (size_pills_weak, Rc::clone(&updating_ui));
        cursor_size_spin.connect_value_changed(move |sp| {
            if guard.get() { return; }
            let sz = clamp_cursor_size_f64(sp.value(), 24);
            for (p, bw) in pills_w.iter() {
                if let Some(b) = bw.upgrade() {
                    set_pill_active(&b, *p == sz);
                }
            }
        });
    }

    // Apply UI Font
    {
        let (rt, coord_c, list_ref) = (runtime.clone(), coord.clone(), Rc::clone(&ui_font_list));
        let (dd_w, spin_w, st_w, badge_w) = (ui_dd.downgrade(), ui_size_spin.downgrade(), status_lbl.downgrade(), ui_active_badge.downgrade());

        apply_ui_btn.connect_clicked(move |btn| {
            if rt.read_only_mode { return; }
            let (Some(dd), Some(sp)) = (dd_w.upgrade(), spin_w.upgrade()) else { return; };
            let Some(family) = list_ref.borrow().get(dd.selected() as usize).cloned() else { return; };
            let size_pt = clamp_font_size_f64(sp.value(), 11);
            btn.set_sensitive(false);
            let (btn_w, rt_done, coord_done, st_done_w, badge_done_w, list_done, fam_disp) = (btn.downgrade(), rt.clone(), coord_c.clone(), st_w.clone(), badge_w.clone(), Rc::clone(&list_ref), family.clone());
            let fam_safe = sanitize_display_text(&fam_disp, MAX_META_TEXT_CHARS);

            coord_c.spawn_scoped(
                &rt,
                async move { apply_ui_font(&family, size_pt).await.map_err(|e| e.to_string()) },
                move |res| {
                    if let Some(b) = btn_w.upgrade() { b.set_sensitive(!rt_done.read_only_mode && !list_done.borrow().is_empty()); }
                    match res {
                        Ok(_) => {
                            if let Some(badge) = badge_done_w.upgrade() {
                                badge.set_text(&format_font_badge_text(&fam_disp, size_pt, loc));
                            }
                            let snap = {
                                let mut cfg = rt_done.theme_state.borrow_mut();
                                cfg.set_ui_font_override(Some(fam_disp));
                                cfg.clone()
                            };
                            coord_done.notify_theme_changed(&snap);
                            rt_done.send_daemon_ipc(niridesk_ipc::DaemonRequest::reload_theme_simple(None, None));
                            let msg = match loc {
                                UiLocale::ZhCn => format!("已将界面字体更新为 {fam_safe} {size_pt}pt（已同步 GTK3/GTK4 settings.ini）。"),
                                UiLocale::EnUs => format!("Updated UI font to {fam_safe} {size_pt}pt (GTK3/GTK4 settings.ini synced)."),
                            };
                            if let Some(st) = st_done_w.upgrade() { st.set_text(&msg); }
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let safe_err = sanitize_display_text(&err, MAX_META_TEXT_CHARS);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("应用界面字体失败：{safe_err}"),
                                UiLocale::EnUs => format!("Failed applying UI font: {safe_err}"),
                            };
                            if let Some(st) = st_done_w.upgrade() { st.set_text(&msg); }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Apply Monospace Font
    {
        let (rt, coord_c, list_ref) = (runtime.clone(), coord.clone(), Rc::clone(&mono_font_list));
        let (dd_w, spin_w, st_w, badge_w) = (mono_dd.downgrade(), mono_size_spin.downgrade(), status_lbl.downgrade(), mono_active_badge.downgrade());

        apply_mono_btn.connect_clicked(move |btn| {
            if rt.read_only_mode { return; }
            let (Some(dd), Some(sp)) = (dd_w.upgrade(), spin_w.upgrade()) else { return; };
            let Some(family) = list_ref.borrow().get(dd.selected() as usize).cloned() else { return; };
            let size_pt = clamp_font_size_f64(sp.value(), 11);
            btn.set_sensitive(false);
            let (btn_w, rt_done, coord_done, st_done_w, badge_done_w, list_done, fam_disp) = (btn.downgrade(), rt.clone(), coord_c.clone(), st_w.clone(), badge_w.clone(), Rc::clone(&list_ref), family.clone());
            let fam_safe = sanitize_display_text(&fam_disp, MAX_META_TEXT_CHARS);

            coord_c.spawn_scoped(
                &rt,
                async move { apply_mono_font(&family, size_pt).await.map_err(|e| e.to_string()) },
                move |res| {
                    if let Some(b) = btn_w.upgrade() { b.set_sensitive(!rt_done.read_only_mode && !list_done.borrow().is_empty()); }
                    match res {
                        Ok(_) => {
                            if let Some(badge) = badge_done_w.upgrade() {
                                badge.set_text(&format_font_badge_text(&fam_disp, size_pt, loc));
                            }
                            let snap = {
                                let mut cfg = rt_done.theme_state.borrow_mut();
                                cfg.set_mono_font_override(Some(fam_disp), Some(size_pt as f32));
                                cfg.clone()
                            };
                            coord_done.notify_theme_changed(&snap);
                            rt_done.send_daemon_ipc(niridesk_ipc::DaemonRequest::reload_theme_simple(None, None));
                            let msg = match loc {
                                UiLocale::ZhCn => format!("已将等宽字体更新为 {fam_safe} {size_pt}pt。"),
                                UiLocale::EnUs => format!("Updated monospace font to {fam_safe} {size_pt}pt."),
                            };
                            if let Some(st) = st_done_w.upgrade() { st.set_text(&msg); }
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let safe_err = sanitize_display_text(&err, MAX_META_TEXT_CHARS);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("应用等宽字体失败：{safe_err}"),
                                UiLocale::EnUs => format!("Failed applying monospace font: {safe_err}"),
                            };
                            if let Some(st) = st_done_w.upgrade() { st.set_text(&msg); }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Apply Icon Theme
    {
        let (rt, coord_c, list_ref) = (runtime.clone(), coord.clone(), Rc::clone(&icon_id_list));
        let (dd_w, st_w, badge_w) = (icon_dd.downgrade(), status_lbl.downgrade(), icon_active_badge.downgrade());

        apply_icon_btn.connect_clicked(move |btn| {
            if rt.read_only_mode { return; }
            let Some(dd) = dd_w.upgrade() else { return; };
            let Some(theme_id) = list_ref.borrow().get(dd.selected() as usize).cloned() else { return; };
            btn.set_sensitive(false);
            let (btn_w, rt_done, coord_done, st_done_w, badge_done_w, list_done, id_disp) = (btn.downgrade(), rt.clone(), coord_c.clone(), st_w.clone(), badge_w.clone(), Rc::clone(&list_ref), theme_id.clone());
            let id_safe = sanitize_display_text(&id_disp, MAX_META_TEXT_CHARS);

            coord_c.spawn_scoped(
                &rt,
                async move { apply_icon_theme(&theme_id).await.map_err(|e| e.to_string()) },
                move |res| {
                    if let Some(b) = btn_w.upgrade() { b.set_sensitive(!rt_done.read_only_mode && !list_done.borrow().is_empty()); }
                    match res {
                        Ok(_) => {
                            if let Some(badge) = badge_done_w.upgrade() {
                                badge.set_text(&format_icon_badge_text(&id_disp, loc));
                            }
                            let snap = {
                                let mut cfg = rt_done.theme_state.borrow_mut();
                                cfg.resolved = cfg.resolved.clone().with_icon_theme(Some(id_disp));
                                cfg.clone()
                            };
                            coord_done.notify_theme_changed(&snap);
                            rt_done.send_daemon_ipc(niridesk_ipc::DaemonRequest::reload_theme_simple(None, None));
                            let msg = match loc {
                                UiLocale::ZhCn => format!("已将图标主题切换为 {id_safe}（已同步 GTK3/GTK4 settings.ini 与 gsettings）。"),
                                UiLocale::EnUs => format!("Applied icon theme {id_safe} across GTK3/GTK4 settings.ini and gsettings."),
                            };
                            if let Some(st) = st_done_w.upgrade() { st.set_text(&msg); }
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let safe_err = sanitize_display_text(&err, MAX_META_TEXT_CHARS);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("切换图标主题失败：{safe_err}"),
                                UiLocale::EnUs => format!("Failed applying icon theme: {safe_err}"),
                            };
                            if let Some(st) = st_done_w.upgrade() { st.set_text(&msg); }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Apply Cursor Theme & Size
    {
        let (rt, coord_c, list_ref) = (runtime.clone(), coord.clone(), Rc::clone(&cursor_id_list));
        let (dd_w, spin_w, st_w, badge_w) = (cursor_dd.downgrade(), cursor_size_spin.downgrade(), status_lbl.downgrade(), cursor_active_badge.downgrade());

        apply_cursor_btn.connect_clicked(move |btn| {
            if rt.read_only_mode { return; }
            let (Some(dd), Some(sp)) = (dd_w.upgrade(), spin_w.upgrade()) else { return; };
            let Some(theme_id) = list_ref.borrow().get(dd.selected() as usize).cloned() else { return; };
            let size = clamp_cursor_size_f64(sp.value(), 24);
            btn.set_sensitive(false);
            let (root, niri_c, btn_w, rt_done, coord_done, st_done_w, badge_done_w, list_done, id_disp) = (rt.niri_root_config.clone(), rt.niri.clone(), btn.downgrade(), rt.clone(), coord_c.clone(), st_w.clone(), badge_w.clone(), Rc::clone(&list_ref), theme_id.clone());
            let id_safe = sanitize_display_text(&id_disp, MAX_META_TEXT_CHARS);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    apply_cursor_theme_and_size(&theme_id, size, &root, niri_c.as_ref())
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(b) = btn_w.upgrade() { b.set_sensitive(!rt_done.read_only_mode && !list_done.borrow().is_empty()); }
                    match res {
                        Ok(outcome) => {
                            if let Some(badge) = badge_done_w.upgrade() {
                                badge.set_text(&format_cursor_badge_text(&id_disp, size));
                            }
                            rt_done.send_daemon_ipc(niridesk_ipc::DaemonRequest::reload_theme_simple(None, None));
                            let msg = match (loc, outcome.niri_input_kdl_updated) {
                                (UiLocale::ZhCn, true) => format!("已将指针主题设为 {id_safe} ({size}px)，并已校验写入 Niri input.kdl、GTK3/GTK4 settings.ini 与 gsettings。"),
                                (UiLocale::ZhCn, false) => format!("已将指针主题设为 {id_safe} ({size}px)（已更新 GTK3/GTK4 settings.ini）。"),
                                (UiLocale::EnUs, true) => format!("Cursor theme set to {id_safe} ({size}px) across validated Niri input.kdl, GTK3/GTK4 settings.ini, and gsettings."),
                                (UiLocale::EnUs, false) => format!("Cursor theme set to {id_safe} ({size}px) in GTK3/GTK4 settings.ini."),
                            };
                            if let Some(st) = st_done_w.upgrade() { st.set_text(&msg); }
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let safe_err = sanitize_display_text(&err, MAX_META_TEXT_CHARS);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("应用指针主题失败：{safe_err}"),
                                UiLocale::EnUs => format!("Failed applying cursor theme: {safe_err}"),
                            };
                            if let Some(st) = st_done_w.upgrade() { st.set_text(&msg); }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }
}
