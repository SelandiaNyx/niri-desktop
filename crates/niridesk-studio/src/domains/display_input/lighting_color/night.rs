//! Native Night Light controls for the existing display card. Map-time
//! revalidation is independent of brightness/DDC. Drag events coalesce into
//! one save, pending Kelvin is included in a switch click, and callbacks
//! carry weak widget handles so closing the view never retains its controls.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::apps_and_store::MigratedNightLightState as State;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use super::{
    DEBOUNCE_MS, cancel_timer_slot,
    helpers::{
        KELVIN_MAX, KELVIN_MIN, is_kelvin_preset, kelvin_presets, nearest_kelvin_preset,
        snap_kelvin_k,
    },
};
use crate::{
    domains::{
        DomainCoordinator, SegmentedControl, build_list, build_list_row, build_segmented,
        set_pointer,
    },
    runtime::{NightControl, NightStatus, StudioInitialData, StudioRuntime},
};

fn button(text: &str) -> gtk4::Button {
    let button = gtk4::Button::with_label(text);
    button.add_css_class("nd-pill-btn");
    button.set_valign(gtk4::Align::Center);
    set_pointer(&button);
    button
}

struct Rows {
    lum_list: gtk4::Box,
    nl_switch: gtk4::Switch,
    kelvin_scale: gtk4::Scale,
    kelvin_seg: SegmentedControl<u16>,
    kelvin_val_lbl: gtk4::Label,
    status: gtk4::Label,
    undo: gtk4::Button,
    refresh: gtk4::Button,
}

impl Rows {
    fn new(initial: State, read_only: bool, loc: UiLocale) -> Self {
        let lum_list = build_list();
        let nl_toggle_row = build_list_row(
            Some("weather-clear-night-symbolic"),
            tr(loc, "护眼夜灯滤镜", "Night Light Filter"),
            Some(tr(
                loc,
                "调节屏幕暖色，实际效果取决于显示器支持。",
                "Choose a warmer screen tint on supported displays.",
            )),
            false,
        );
        let nl_switch = gtk4::Switch::builder()
            .active(initial.enabled)
            .valign(gtk4::Align::Center)
            .build();
        nl_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[nl_toggle_row
            .title
            .upcast_ref()])]);
        nl_switch.set_tooltip_text(Some(tr(
            loc,
            "开启或关闭护眼色温滤镜",
            "Toggle Kelvin warm night light filter",
        )));
        set_pointer(&nl_switch);
        nl_toggle_row.trailing.append(&nl_switch);
        lum_list.append(&nl_toggle_row.root);

        let kelvin_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        kelvin_row.add_css_class("nd-row");
        let kelvin_lbl = gtk4::Label::new(Some(tr(loc, "色温档位", "Color Temp")));
        kelvin_lbl.add_css_class("nd-row-title");
        kelvin_lbl.set_width_chars(10);
        kelvin_lbl.set_xalign(0.0);

        let init_kelvin = initial.kelvin.clamp(KELVIN_MIN, KELVIN_MAX);
        let kelvin_adj = gtk4::Adjustment::new(
            f64::from(init_kelvin),
            f64::from(KELVIN_MIN),
            f64::from(KELVIN_MAX),
            100.0,
            500.0,
            0.0,
        );
        let kelvin_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&kelvin_adj));
        kelvin_scale.add_css_class("nd-tactile-slider");
        kelvin_scale.set_draw_value(false);
        kelvin_scale.set_hexpand(true);
        set_pointer(&kelvin_scale);
        kelvin_scale.update_property(&[gtk4::accessible::Property::Label(tr(
            loc,
            "夜灯色温",
            "Night Light Kelvin",
        ))]);
        if read_only {
            nl_switch.set_sensitive(false);
            kelvin_scale.set_sensitive(false);
            nl_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            kelvin_scale.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }

        let kelvin_val_lbl = gtk4::Label::new(Some(&format!("{init_kelvin}K")));
        kelvin_val_lbl.add_css_class("nd-metric-sm");
        kelvin_val_lbl.add_css_class("nd-tabular");
        kelvin_val_lbl.set_width_chars(6);
        kelvin_val_lbl.set_xalign(1.0);

        let presets = kelvin_presets(loc);
        let kelvin_opts: Vec<(u16, &str, Option<&str>)> = presets
            .iter()
            .map(|&(k, lbl, tip)| (k, lbl, Some(tip)))
            .collect();
        let kelvin_seg = {
            let adj_weak = kelvin_adj.downgrade();
            build_segmented(
                &kelvin_opts,
                nearest_kelvin_preset(init_kelvin),
                move |preset_k| {
                    if let Some(adj) = adj_weak.upgrade() {
                        adj.set_value(f64::from(preset_k));
                    }
                },
            )
        };
        kelvin_seg.container.add_css_class("nd-tabular");
        if read_only {
            kelvin_seg.set_sensitive(false);
        }

        kelvin_row.append(&kelvin_lbl);
        kelvin_row.append(&kelvin_scale);
        kelvin_row.append(&kelvin_val_lbl);
        kelvin_row.append(&kelvin_seg.container);
        lum_list.append(&kelvin_row);

        let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        footer.add_css_class("nd-row");
        let status = gtk4::Label::new(None);
        status.add_css_class("nd-caption");
        status.set_wrap(true);
        status.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        status.set_xalign(0.0);
        status.set_hexpand(true);
        let undo = button(tr(loc, "撤销", "Undo"));
        let refresh = button(tr(loc, "刷新", "Refresh"));
        footer.append(&status);
        footer.append(&undo);
        footer.append(&refresh);
        lum_list.append(&footer);
        if read_only {
            status.set_text(tr(loc, "夜灯只读预览", "Read-only Night Light preview"));
            refresh.set_sensitive(false);
            undo.set_sensitive(false);
        }

        Self {
            lum_list,
            nl_switch,
            kelvin_scale,
            kelvin_seg,
            kelvin_val_lbl,
            status,
            undo,
            refresh,
        }
    }
    fn renderer(&self, loc: UiLocale) -> impl Fn(crate::runtime::NightView) + use<> {
        let switch = self.nl_switch.downgrade();
        let scale = self.kelvin_scale.downgrade();
        let refresh = self.refresh.downgrade();
        let undo = self.undo.downgrade();
        let status = self.status.downgrade();
        let presets = self.kelvin_seg.downgrade();
        let value = self.kelvin_val_lbl.downgrade();
        move |view: crate::runtime::NightView| {
            let can_edit = view.value.is_some() && !view.status.busy();
            if let Some(label) = status.upgrade() {
                label.set_text(view.status.message(loc));
            }
            if let Some(button) = refresh.upgrade() {
                button.set_sensitive(!view.status.busy());
            }
            if let Some(button) = undo.upgrade() {
                button.set_sensitive(can_edit && view.previous.is_some());
                let label = view.previous.map(|old| {
                    let previous = if old.enabled {
                        tr(loc, "开启", "On")
                    } else {
                        tr(loc, "关闭", "Off")
                    };
                    format!(
                        "{} {previous} · {} K",
                        tr(loc, "恢复夜灯设置", "Restore Night Light"),
                        old.kelvin
                    )
                });
                button.set_tooltip_text(label.as_deref());
            }
            let (Some(switch), Some(scale)) = (switch.upgrade(), scale.upgrade()) else {
                return;
            };
            switch.set_sensitive(can_edit);
            scale.set_sensitive(can_edit);
            presets.set_sensitive(can_edit);
            if view.status == NightStatus::Saving {
                return;
            }
            if let Some(next) = view.value {
                switch.set_active(next.enabled);
                switch.set_state(next.enabled);
                scale.set_value(f64::from(next.kelvin));
                if let Some(value) = value.upgrade() {
                    value.set_text(&format!("{}K", next.kelvin));
                }
                if is_kelvin_preset(next.kelvin) {
                    presets.set_active(next.kelvin);
                } else {
                    presets.clear_active();
                }
            } else if let Some(value) = value.upgrade() {
                presets.clear_active();
                value.set_text("—");
            }
        }
    }
}

pub(super) fn attach(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
    lum_body: &gtk4::Box,
) {
    let rows = Rows::new(initial.user_state.night_light, runtime.read_only_mode, loc);
    lum_body.append(&rows.lum_list);
    if runtime.read_only_mode {
        return;
    }
    let render = rows.renderer(loc);
    let Rows {
        lum_list,
        nl_switch,
        kelvin_scale,
        kelvin_seg,
        kelvin_val_lbl,
        undo,
        refresh,
        ..
    } = rows;
    let control = NightControl::attach(&lum_list, runtime, coord, loc, render);
    let timer = Rc::new(RefCell::new(None));
    let pending = Rc::new(Cell::new(None::<u16>));
    {
        let (control, timer, pending) = (control.clone(), timer.clone(), pending.clone());
        nl_switch.connect_active_notify(move |switch| {
            if control.rendering() {
                return;
            }
            cancel_timer_slot(&timer);
            control.set(Some(switch.is_active()), pending.take());
        });
    }
    {
        let (control, timer, pending) = (control.clone(), timer.clone(), pending.clone());
        let label = kelvin_val_lbl.downgrade();
        let presets = kelvin_seg.downgrade();
        let undo = undo.downgrade();
        let refresh = refresh.downgrade();
        kelvin_scale.connect_value_changed(move |slider| {
            if control.rendering() {
                return;
            }
            cancel_timer_slot(&timer);
            let kelvin = snap_kelvin_k(slider.value());
            pending.set(Some(kelvin));
            if let Some(label) = label.upgrade() {
                label.set_text(&format!("{kelvin}K"));
            }
            if is_kelvin_preset(kelvin) {
                presets.set_active(kelvin);
            } else {
                presets.clear_active();
            }
            for button in [undo.upgrade(), refresh.upgrade()].into_iter().flatten() {
                button.set_sensitive(false);
            }
            let slot = timer.clone();
            let next = pending.clone();
            let weak = Rc::downgrade(&control);
            let id = glib::timeout_add_local_once(Duration::from_millis(DEBOUNCE_MS), move || {
                slot.borrow_mut().take();
                if let (Some(control), Some(k)) = (weak.upgrade(), next.take()) {
                    control.set(None, Some(k));
                }
            });
            *timer.borrow_mut() = Some(id);
        });
    }
    let save = control.clone();
    undo.connect_clicked(move |_| save.undo());
    let read = control.clone();
    refresh.connect_clicked(move |_| read.refresh());
    let slot = timer.clone();
    lum_list.connect_unmap(move |_| {
        cancel_timer_slot(&slot);
        if let Some(k) = pending.take() {
            control.set(None, Some(k));
        }
    });
    lum_list.connect_destroy(move |_| cancel_timer_slot(&timer));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::NightView;

    #[test]
    fn night_rows_are_bounded_read_only_until_loaded_and_release_their_controls() {
        crate::run_on_adw_test_thread(|| {
            for loc in UiLocale::ALL {
                let initial = State::default();
                let sample = Rows::new(initial, true, loc);
                assert!(!sample.nl_switch.is_sensitive());
                assert!(!sample.kelvin_scale.is_sensitive());
                assert!(!sample.undo.is_sensitive() && !sample.refresh.is_sensitive());
                let rows = Rows::new(initial, false, loc);
                let render = rows.renderer(loc);
                render(NightView {
                    value: None,
                    previous: None,
                    status: NightStatus::Reading,
                });
                assert!(!rows.nl_switch.is_sensitive() && !rows.kelvin_scale.is_sensitive());
                let saved = State {
                    enabled: true,
                    kelvin: 3175,
                    ..initial
                };
                render(NightView {
                    value: Some(saved),
                    previous: Some(initial),
                    status: NightStatus::Saved {
                        session: false,
                        undo: false,
                    },
                });
                assert!(rows.nl_switch.is_active() && rows.kelvin_scale.is_sensitive());
                assert_eq!(rows.kelvin_scale.value(), 3175.0);
                assert!(rows.undo.is_sensitive() && rows.refresh.is_sensitive());
                let width = rows.lum_list.measure(gtk4::Orientation::Horizontal, -1).0;
                eprintln!("Night Light {loc:?} minimum width {width}");
                assert!(width <= 680);
                render(NightView {
                    value: None,
                    previous: None,
                    status: NightStatus::Failed {
                        attempted: false,
                        kind: std::io::ErrorKind::InvalidData,
                    },
                });
                assert!(rows.refresh.is_sensitive());
                assert!(!rows.undo.is_sensitive() && !rows.nl_switch.is_sensitive());
                let weak = rows.lum_list.downgrade();
                drop(rows);
                assert!(weak.upgrade().is_none());
                render(NightView {
                    value: Some(saved),
                    previous: None,
                    status: NightStatus::Ready,
                });
            }
        });
    }
}
