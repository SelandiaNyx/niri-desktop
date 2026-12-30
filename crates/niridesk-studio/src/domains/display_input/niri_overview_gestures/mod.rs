//! The display-overview-gestures card has two independent forms and one
//! explicit preview of the current session. A failed gesture review cannot
//! write or roll back the layout file. No preview is run on save or map.

#[cfg(test)]
mod tests;

use crate::{
    domains::{
        DomainCoordinator, build_disclosure, build_group_label, build_list, build_section_card,
        build_segmented, make_pill_button,
        niri_settings::{Editors, Form, Group, Key, ScaleSpec, Value, corners, title},
        set_pointer,
    },
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use std::{cell::Cell, rc::Rc};

/// Overview zoom bounds (matching `OverviewSettingsKdl::validate_ranges`), snap step `0.01`, and fallback.
const OVERVIEW_ZOOM_MIN: f64 = 0.25;
const OVERVIEW_ZOOM_MAX: f64 = 1.0;
const OVERVIEW_ZOOM_STEPS_PER_UNIT: f64 = 100.0;
const OVERVIEW_ZOOM_FALLBACK: f64 = 0.5;

/// Drag-and-drop edge trigger dimension bounds (px) and matching schema defaults.
const DND_TRIGGER_MIN_PX: u32 = 1;
const DND_TRIGGER_MAX_PX: u32 = 500;
const DND_DEFAULT_VIEW_SCROLL_WIDTH_PX: u32 = 30;
const DND_DEFAULT_WORKSPACE_HEIGHT_PX: u32 = 50;

/// Clamp and snap a raw overview zoom factor into `0.25..=1.0` (`0.01` step), returning `0.5` for
/// non-finite input.
///
/// Clamping in `f64` *before* multiplying by `100.0` prevents `f64::MAX` overflow.
pub(super) fn clamp_overview_zoom(raw: f64) -> f64 {
    if !raw.is_finite() {
        return OVERVIEW_ZOOM_FALLBACK;
    }
    let clamped = raw.clamp(OVERVIEW_ZOOM_MIN, OVERVIEW_ZOOM_MAX);
    ((clamped * OVERVIEW_ZOOM_STEPS_PER_UNIT).round() / OVERVIEW_ZOOM_STEPS_PER_UNIT)
        .clamp(OVERVIEW_ZOOM_MIN, OVERVIEW_ZOOM_MAX)
}

/// Round and clamp a DnD edge trigger threshold into `1..=500` px, returning clamped `fallback`
/// for non-finite input.
pub(super) fn clamp_dnd_trigger_px(raw: f64, fallback: u32) -> u32 {
    if !raw.is_finite() {
        return fallback.clamp(DND_TRIGGER_MIN_PX, DND_TRIGGER_MAX_PX);
    }
    raw.round()
        .clamp(f64::from(DND_TRIGGER_MIN_PX), f64::from(DND_TRIGGER_MAX_PX)) as u32
}

pub(super) fn build_overview_gestures_card(
    runtime: &StudioRuntime,
    editors: &Editors,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "总览视图与边缘手势", "Overview & Edge Gestures"),
        Some(tr(
            loc,
            "总览与手势分别保存。预览使用当前桌面设置。",
            "Save overview and gestures separately. Preview uses current desktop settings.",
        )),
    );
    let preview = make_pill_button(tr(loc, "预览总览", "Toggle overview"), false);
    actions.append(&preview);
    let rt = runtime.clone();
    let ui = coord.clone();
    let current = rt.niri.clone().filter(|client| {
        std::env::var_os("NIRI_SOCKET").is_some_and(|s| client.socket_path() == s)
    });
    preview.set_sensitive(!rt.read_only_mode && current.is_some());
    if current.is_none() {
        preview.set_tooltip_text(Some(tr(
            loc,
            "未连接当前桌面。",
            "Current desktop is unavailable.",
        )));
    }
    preview.connect_clicked(move |button| {
        if rt.read_only_mode || !button.is_sensitive() {
            return;
        }
        let Some(client) = current.clone() else {
            return;
        };
        button.set_sensitive(false);
        let weak = button.downgrade();
        let done = ui.clone();
        ui.spawn_scoped(
            &rt,
            async move {
                if std::env::var_os("NIRI_SOCKET").is_none_or(|s| client.socket_path() != s) {
                    return false;
                }
                client.toggle_overview().await.is_ok()
            },
            move |ok| {
                if let Some(button) = weak.upgrade() {
                    button.set_sensitive(true);
                    if !ok && button.is_mapped() {
                        done.toast(tr(
                            loc,
                            "未能切换当前桌面的总览。",
                            "Could not toggle the current overview.",
                        ));
                    }
                }
            },
        );
    });
    body.append(&build_group_label(tr(loc, "总览", "Overview")));
    body.append(&editors.build(runtime, coord, loc, Group::Overview, overview));
    body.append(&build_group_label(tr(loc, "边缘手势", "Edge gestures")));
    body.append(&editors.build(runtime, coord, loc, Group::Gestures, gestures));
    card
}

pub(in crate::domains) fn overview(host: &gtk4::Box, form: &Form) {
    let loc = form.loc;
    let list = build_list();
    form.scale(
        &list,
        Key::Zoom,
        ScaleSpec {
            min: OVERVIEW_ZOOM_MIN,
            max: OVERVIEW_ZOOM_MAX,
            step: 0.01,
            suggested: OVERVIEW_ZOOM_FALLBACK,
            snap: clamp_overview_zoom,
            clear: true,
        },
    );
    if let Some(row) = form.row(
        &list,
        Key::Backdrop,
        Some(tr(
            loc,
            "填写六位或八位色值，留空表示不指定",
            "Six or eight hex digits. Clear to unset.",
        )),
    ) {
        let entry = gtk4::Entry::builder()
            .placeholder_text("#1e1e2e")
            .max_length(64)
            .build();
        entry.set_width_chars(12);
        entry.add_css_class("nd-user-content");
        entry.update_property(&[gtk4::accessible::Property::Label(title(loc, Key::Backdrop))]);
        if let Some(Value::Choice(color)) = form.get(Key::Backdrop) {
            entry.set_text(color);
        }
        let draft = form.clone();
        entry.connect_changed(move |field| {
            let text = field.text();
            let next = if text.is_empty() {
                Value::Unset
            } else {
                Value::Choice(text.to_string())
            };
            if Key::Backdrop.accepts(&next) {
                field.remove_css_class("error");
            } else {
                field.add_css_class("error");
            }
            draft.set(Key::Backdrop, next);
        });
        row.trailing.append(&entry);
    }
    form.segments(
        &list,
        Key::Shadow,
        &[
            (Value::Unset, tr(loc, "未指定", "Unset")),
            (Value::On(true), tr(loc, "开启", "On")),
            (Value::On(false), tr(loc, "关闭", "Off")),
        ],
    );
    host.append(&list);
}

pub(in crate::domains) fn gestures(host: &gtk4::Box, form: &Form) {
    let loc = form.loc;
    let list = build_list();
    let initial = form.get(Key::Corners);
    let note = if initial == Some(&Value::Unset) {
        tr(
            loc,
            "未指定，可选角落或全部关闭",
            "Unset. Choose corners or turn all off.",
        )
    } else {
        tr(loc, "移入角落时打开总览", "Open overview at these corners")
    };
    if let Some(row) = form.row(&list, Key::Corners, Some(note)) {
        let mask = match initial {
            Some(Value::Corners(m)) => *m,
            _ => 0,
        };
        let selected = Rc::new(Cell::new(mask));
        let mut toggles = Vec::new();
        for (i, label) in corners(loc).into_iter().enumerate() {
            let bit = 1 << i;
            let button = gtk4::ToggleButton::with_label(["↖", "↗", "↙", "↘"][i]);
            button.add_css_class("nd-pill-btn");
            button.set_tooltip_text(Some(label));
            button.update_property(&[gtk4::accessible::Property::Label(label)]);
            set_pointer(&button);
            button.set_active(mask & bit != 0);
            let bits = selected.clone();
            let draft = form.clone();
            button.connect_toggled(move |btn| {
                let current = bits.get();
                bits.set(if btn.is_active() {
                    current | bit
                } else {
                    current & !bit
                });
                draft.set(Key::Corners, Value::Corners(bits.get()));
            });
            toggles.push(button.downgrade());
            row.trailing.append(&button);
        }
        let off = make_pill_button(tr(loc, "全部关闭", "All off"), false);
        let draft = form.clone();
        off.connect_clicked(move |_| {
            for toggle in &toggles {
                if let Some(button) = toggle.upgrade() {
                    button.set_active(false);
                }
            }
            draft.set(Key::Corners, Value::Corners(0));
        });
        row.trailing.append(&off);
    }
    host.append(&list);
    let edges = build_list();
    edge(
        &edges,
        form,
        Key::ViewScroll,
        DND_DEFAULT_VIEW_SCROLL_WIDTH_PX,
    );
    edge(
        &edges,
        form,
        Key::WorkspaceSwitch,
        DND_DEFAULT_WORKSPACE_HEIGHT_PX,
    );
    host.append(&build_disclosure(
        tr(loc, "拖拽边缘手势", "Drag edge gestures"),
        None,
        false,
        &edges,
    ));
}

/// An absent trigger inherits Niri's active threshold. Disabling it requires
/// exactly zero. Keep the user's delay and maximum speed out of this edit.
fn edge(list: &gtk4::Box, form: &Form, key: Key, suggested: u32) {
    const UNSET: u8 = 0;
    const OFF: u8 = 1;
    const ON: u8 = 2;
    let loc = form.loc;
    let (active, width) = match form.get(key) {
        Some(Value::Unset) => (UNSET, suggested),
        Some(Value::Number(0.)) => (OFF, suggested),
        Some(Value::Number(n)) if *n == f64::from(clamp_dnd_trigger_px(*n, suggested)) => {
            (ON, *n as u32)
        }
        _ => (u8::MAX, suggested),
    };
    let unit = tr(loc, "触发距离（像素）", "Trigger distance (px)");
    let custom = match form.get(key) {
        Some(Value::Number(n)) if active == u8::MAX => {
            Some(format!("{} · {n}", tr(loc, "自定义", "Custom")))
        }
        _ => None,
    };
    let Some(row) = form.row(list, key, Some(custom.as_deref().unwrap_or(unit))) else {
        return;
    };
    let spin =
        gtk4::SpinButton::with_range(DND_TRIGGER_MIN_PX.into(), DND_TRIGGER_MAX_PX.into(), 1.);
    spin.set_width_chars(3);
    spin.set_value(width.into());
    spin.set_sensitive(active == ON);
    spin.set_tooltip_text(Some(unit));
    spin.update_property(&[gtk4::accessible::Property::Label(title(loc, key))]);
    let draft = form.clone();
    spin.connect_value_changed(move |spin| {
        if spin.is_sensitive() && spin.value().is_finite() {
            draft.set(
                key,
                Value::Number(clamp_dnd_trigger_px(spin.value(), suggested).into()),
            );
        }
    });
    let choices = [
        (UNSET, tr(loc, "未指定", "Unset"), None),
        (OFF, tr(loc, "关闭", "Off"), None),
        (ON, tr(loc, "开启", "On"), None),
    ];
    let weak = spin.downgrade();
    let draft = form.clone();
    let options = build_segmented(&choices, active, move |mode| {
        if let Some(spin) = weak.upgrade() {
            spin.set_sensitive(mode == ON);
            draft.set(
                key,
                match mode {
                    UNSET => Value::Unset,
                    OFF => Value::Number(0.),
                    _ => Value::Number(clamp_dnd_trigger_px(spin.value(), suggested).into()),
                },
            );
        }
    });
    row.trailing.append(&spin);
    row.trailing.append(&options.container);
}
