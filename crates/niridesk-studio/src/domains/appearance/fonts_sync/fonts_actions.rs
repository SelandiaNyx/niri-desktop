//! Signal wiring and async apply handlers for Card `"appearance-fonts-themes"`.
//!
//! - **What this file owns**: Refresh trigger, live Pango font specimen updates, icon metadata
//!   updates, cursor size pill ↔ spinbutton synchronization, and async apply handlers for UI font,
//!   monospace font, icon theme, and cursor theme/size.
//! - **Explicitly does NOT own**: Widget layout construction (`fonts_card.rs`) or cross-ecosystem
//!   sync (`ecosystem_card.rs`).

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::apply_cursor_theme_and_size;

use crate::domains::{DomainCoordinator, confirm_action, set_pill_active};
use crate::runtime::{AppearanceAsset, AppearanceStatus, StudioRuntime};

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
        let (list_ref, spin_w, spec_w, guard) = (
            Rc::clone(&ui_font_list),
            ui_size_spin.downgrade(),
            ui_specimen.downgrade(),
            Rc::clone(&updating_ui),
        );
        ui_dd.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            let fam = list_ref.borrow().get(dd.selected() as usize).cloned();
            if let (Some(fam), Some(sp), Some(spec)) = (fam, spin_w.upgrade(), spec_w.upgrade()) {
                let clean_fam = sanitize_display_text(&fam, MAX_META_TEXT_CHARS);
                apply_pango_font_preview(&spec, &clean_fam, clamp_font_size_f64(sp.value(), 11));
            }
        });
    }
    {
        let (list_ref, dd_w, spec_w, guard) = (
            Rc::clone(&ui_font_list),
            ui_dd.downgrade(),
            ui_specimen.downgrade(),
            Rc::clone(&updating_ui),
        );
        ui_size_spin.connect_value_changed(move |sp| {
            if guard.get() {
                return;
            }
            let Some(dd) = dd_w.upgrade() else {
                return;
            };
            let fam = list_ref.borrow().get(dd.selected() as usize).cloned();
            if let (Some(fam), Some(spec)) = (fam, spec_w.upgrade()) {
                let clean_fam = sanitize_display_text(&fam, MAX_META_TEXT_CHARS);
                apply_pango_font_preview(&spec, &clean_fam, clamp_font_size_f64(sp.value(), 11));
            }
        });
    }
    {
        let (list_ref, spin_w, spec_w, guard) = (
            Rc::clone(&mono_font_list),
            mono_size_spin.downgrade(),
            mono_specimen.downgrade(),
            Rc::clone(&updating_ui),
        );
        mono_dd.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            let fam = list_ref.borrow().get(dd.selected() as usize).cloned();
            if let (Some(fam), Some(sp), Some(spec)) = (fam, spin_w.upgrade(), spec_w.upgrade()) {
                let clean_fam = sanitize_display_text(&fam, MAX_META_TEXT_CHARS);
                apply_pango_font_preview(&spec, &clean_fam, clamp_font_size_f64(sp.value(), 11));
            }
        });
    }
    {
        let (list_ref, dd_w, spec_w, guard) = (
            Rc::clone(&mono_font_list),
            mono_dd.downgrade(),
            mono_specimen.downgrade(),
            Rc::clone(&updating_ui),
        );
        mono_size_spin.connect_value_changed(move |sp| {
            if guard.get() {
                return;
            }
            let Some(dd) = dd_w.upgrade() else {
                return;
            };
            let fam = list_ref.borrow().get(dd.selected() as usize).cloned();
            if let (Some(fam), Some(spec)) = (fam, spec_w.upgrade()) {
                let clean_fam = sanitize_display_text(&fam, MAX_META_TEXT_CHARS);
                apply_pango_font_preview(&spec, &clean_fam, clamp_font_size_f64(sp.value(), 11));
            }
        });
    }

    // Update icon metadata caption on icon dropdown selection
    {
        let (ids_ref, meta_ref, meta_w, guard) = (
            Rc::clone(&icon_id_list),
            Rc::clone(&icon_meta_map),
            icon_meta_lbl.downgrade(),
            Rc::clone(&updating_ui),
        );
        icon_dd.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            let desc = ids_ref.borrow().get(dd.selected() as usize).and_then(|id| {
                meta_ref
                    .borrow()
                    .iter()
                    .find(|(k, _)| k == id)
                    .map(|(_, d)| d.clone())
            });
            if let (Some(desc), Some(lbl)) = (desc, meta_w.upgrade()) {
                lbl.set_text(&desc);
            }
        });
    }

    // Sync cursor size preset pills <-> spinbutton via WeakRef (breaks pill <-> spin cycle)
    let size_pills_weak: Rc<Vec<(u32, glib::WeakRef<gtk4::Button>)>> = Rc::new(
        size_pills
            .borrow()
            .iter()
            .map(|(sz, b)| (*sz, b.downgrade()))
            .collect(),
    );
    for (sz, btn) in size_pills.borrow().iter() {
        let (target_sz, spin_w, pills_w, guard) = (
            *sz,
            cursor_size_spin.downgrade(),
            Rc::clone(&size_pills_weak),
            Rc::clone(&updating_ui),
        );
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
            if guard.get() {
                return;
            }
            let sz = clamp_cursor_size_f64(sp.value(), 24);
            for (p, bw) in pills_w.iter() {
                if let Some(b) = bw.upgrade() {
                    set_pill_active(&b, *p == sz);
                }
            }
        });
    }

    // Apply UI Font
    // Saving a desktop choice never implies changing GTK, terminal or
    // GSettings files. Badges follow the actual checked readback.
    for (button, fonts, drop_down, spin, mono) in [
        (apply_ui_btn, ui_font_list, ui_dd, ui_size_spin, false),
        (
            apply_mono_btn,
            mono_font_list,
            mono_dd,
            mono_size_spin,
            true,
        ),
    ] {
        let rt = runtime.clone();
        let coord = coord.clone();
        let dd = drop_down.downgrade();
        let size = spin.downgrade();
        button.connect_clicked(move |_| {
            let (Some(dd), Some(size)) = (dd.upgrade(), size.upgrade()) else {
                return;
            };
            let Some(family) = fonts.borrow().get(dd.selected() as usize).cloned() else {
                return;
            };
            let pts = clamp_font_size_f64(size.value(), if mono { 12 } else { 11 });
            let asset = if mono {
                AppearanceAsset::Monospace(family, pts)
            } else {
                AppearanceAsset::Interface(family, pts)
            };
            rt.select_appearance_asset(&coord, asset);
        });
    }
    {
        let rt = runtime.clone();
        let coord = coord.clone();
        let dd = icon_dd.downgrade();
        apply_icon_btn.connect_clicked(move |_| {
            let Some(dd) = dd.upgrade() else { return };
            let Some(id) = icon_id_list.borrow().get(dd.selected() as usize).cloned() else {
                return;
            };
            rt.select_appearance_asset(&coord, AppearanceAsset::Icons(id));
        });
    }
    let listener: Rc<dyn Fn(AppearanceStatus, bool)> = {
        let (ui, mono, icon) = (
            ui_active_badge.downgrade(),
            mono_active_badge.downgrade(),
            icon_active_badge.downgrade(),
        );
        let status = status_lbl.downgrade();
        let editor = Rc::downgrade(&runtime.appearance);
        Rc::new(move |stage, _| {
            if let Some(label) = status.upgrade()
                && stage != AppearanceStatus::Ready
            {
                label.set_text(stage.message(loc));
            }
            let Some(doc) = editor.upgrade().and_then(|editor| editor.reviewed()) else {
                return;
            };
            let v = doc.values();
            for (badge, family, pt) in [
                (&ui, &v.font, v.font_size),
                (&mono, &v.mono_font, v.mono_size),
            ] {
                if let Some(badge) = badge.upgrade() {
                    badge.set_text(&format_font_badge_text(
                        family,
                        clamp_font_size_f64(pt, 11),
                        loc,
                    ));
                }
            }
            if let Some(badge) = icon.upgrade() {
                badge.set_text(&format_icon_badge_text(
                    v.icon_theme.as_deref().unwrap_or_default(),
                    loc,
                ));
            }
        })
    };
    runtime.appearance.on_status(&listener);
    status_lbl.connect_destroy(move |_| {
        let _lease = &listener;
    });
    {
        let (rt, coord_c, list_ref) = (runtime.clone(), coord.clone(), Rc::clone(&cursor_id_list));
        let (dd_w, spin_w, st_w, badge_w) = (
            cursor_dd.downgrade(),
            cursor_size_spin.downgrade(),
            status_lbl.downgrade(),
            cursor_active_badge.downgrade(),
        );

        apply_cursor_btn.connect_clicked(move |btn| {
            if rt.read_only_mode { return; }
            let (Some(dd), Some(sp)) = (dd_w.upgrade(), spin_w.upgrade()) else { return; };
            let Some(theme_id) = list_ref.borrow().get(dd.selected() as usize).cloned() else { return; };
            let size = clamp_cursor_size_f64(sp.value(), 24);

            let (rt, coord, btn_w, status, badge, list) = (
                rt.clone(), coord_c.clone(), btn.downgrade(), st_w.clone(),
                badge_w.clone(), Rc::clone(&list_ref),
            );
            let generation = coord.generation();
            let body = tr(loc,
                "将指针主题和大小写入两版应用工具包的设置，并尝试更新桌面偏好和合成器的输入配置。部分设置可能先行生效，无法通过撤销外观恢复。",
                "Save the cursor theme and size for GTK 3 and GTK 4 and try to update desktop preferences and Niri input settings. Some changes may take effect first. Undo Appearance does not restore them.",
            );
            confirm_action(
                Some(btn),
                tr(loc,"更改应用和桌面的指针？","Change the pointer for apps and the desktop?"),
                body,
                tr(loc,"更改指针","Change Pointer"),
                move || {
                    let Some(btn)=btn_w.upgrade() else { return; };
                    if coord.generation() != generation || !btn.is_sensitive() || !btn.is_mapped() {
                        return;
                    }
                    btn.set_sensitive(false);
                    let root=rt.niri_root_config.clone();
                    let niri=rt.niri.clone();
                    let done=coord.clone();
                    let id = theme_id.clone();
                    coord.spawn_scoped(&rt,
                        async move {
                            apply_cursor_theme_and_size(&theme_id, size, &root, niri.as_ref()).await
                                .map(|result|result.niri_input_kdl_updated)
                        },
                        move |result| {
                            if let Some(btn)=btn_w.upgrade() {
                                btn.set_sensitive(!list.borrow().is_empty());
                            }
                            if result.is_ok() && let Some(badge)=badge.upgrade() {
                                badge.set_text(&format_cursor_badge_text(&id, size));
                            }
                            let text=match result {
                                Ok(true)=>tr(loc,
                                    "已写入应用和合成器的指针设置。尚未确认当前桌面是否完全生效。",
                                    "Saved the GTK and Niri cursor settings. The running desktop has not confirmed all changes.",
                                ),
                                Ok(false)=>tr(loc,
                                    "已写入应用的指针设置。未更新合成器配置，桌面效果尚未确认。",
                                    "Saved the GTK cursor settings. Niri input settings were skipped and the desktop effect is unconfirmed.",
                                ),
                                Err(_)=>tr(loc,
                                    "指针设置未全部完成。部分设置可能已写入，请刷新后核对。",
                                    "Could not finish the pointer change. Some settings may have been written. Refresh to check.",
                                ),
                            };
                            if let Some(label)=status.upgrade() { label.set_text(text); }
                            done.toast(text);
                        },
                    );
                },
            );
        });
    }
}
