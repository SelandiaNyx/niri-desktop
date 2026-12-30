//! Signal wiring and async apply handlers for Card `"appearance-fonts-themes"`.
//!
//! - **What this file owns**: Refresh trigger, live Pango font specimen updates, icon metadata
//!   updates, cursor size pill ↔ spinbutton synchronization, and async apply handlers for UI font,
//!   monospace font, icon theme, and cursor theme/size.
//! - **Explicitly does NOT own**: Widget layout construction (`fonts_card.rs`) or cross-ecosystem
//!   sync (`ecosystem_card.rs`).

use std::rc::Rc;

use super::super::object_review::{Draft, Reviewer};
use crate::desktop_settings::{Key, Value};
use gtk4::prelude::*;
use niridesk_ipc::UiLocale;

use crate::domains::{DomainCoordinator, set_pill_active};
use crate::runtime::{AppearanceStatus, StudioRuntime};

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
        apply_size_btn,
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

    // Opening the chooser never touches a backend or starts a write.
    let reviewer = Reviewer::new(runtime, coord, &status_lbl, loc);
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
        let lane = reviewer.clone();
        let dd = drop_down.downgrade();
        let size = spin.downgrade();
        button.connect_clicked(move |button| {
            let (Some(dd), Some(size)) = (dd.upgrade(), size.upgrade()) else {
                return;
            };
            let pts = clamp_font_size_f64(size.value(), if mono { 12 } else { 11 });
            let value = fonts
                .borrow()
                .get(dd.selected() as usize)
                .map(|family| Value::Name(format!("{family} {pts}")));
            lane.show(
                button,
                Draft {
                    key: if mono { Key::Mono } else { Key::Font },
                    value,
                },
            );
        });
    }
    for (button, items, dd, key) in [
        (apply_icon_btn, icon_id_list, icon_dd, Key::Icons),
        (apply_cursor_btn, cursor_id_list, cursor_dd, Key::Cursor),
    ] {
        let lane = reviewer.clone();
        let dd = dd.downgrade();
        button.connect_clicked(move |button| {
            let Some(dd) = dd.upgrade() else {
                return;
            };
            let value = items
                .borrow()
                .get(dd.selected() as usize)
                .cloned()
                .map(Value::Name);
            lane.show(button, Draft { key, value });
        });
    }
    let spin = cursor_size_spin.downgrade();
    let badge = cursor_active_badge.downgrade();
    apply_size_btn.connect_clicked(move |button| {
        let Some(spin) = spin.upgrade() else {
            return;
        };
        let size = clamp_cursor_size_f64(spin.value(), 24);
        if let Some(label) = badge.upgrade() {
            label.set_text(&format!(
                "{} · {}",
                niridesk_design::tr(loc, "预选", "Draft"),
                format_cursor_badge_text("", size)
            ));
        }
        reviewer.show(
            button,
            Draft {
                key: Key::Size,
                value: Some(Value::Size(size as i32)),
            },
        );
    });
    let listener: Rc<dyn Fn(AppearanceStatus, bool)> = {
        let (ui, mono, icon) = (
            ui_active_badge.downgrade(),
            mono_active_badge.downgrade(),
            icon_active_badge.downgrade(),
        );
        let editor = Rc::downgrade(&runtime.appearance);
        Rc::new(move |_, _| {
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
}
