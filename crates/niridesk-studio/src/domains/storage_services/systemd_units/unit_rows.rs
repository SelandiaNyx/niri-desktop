//! Compact, paginated service rows shared by the dedicated cards and package details.
//! Badges always describe an observed state. Display text is never passed to a command.
//! Logs and definitions remain available in read-only mode. A failed preflight disables
//! no unrelated control and every click requires an independent identity check.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{
    ServiceError,
    SystemdUnitAction::{self, *},
    check_service_action,
};

use super::super::timers_panel;
use super::actions::Intent;
use super::catalog::{Row, Source};
use super::copy::{action_label, active_badge, error_text};
use super::inspector_and_badges::{build_unit_inspector_button, enablement_badge_spec};
use super::units_card::View;
use crate::domains::{
    BadgeKind, append_tile_to_grid, build_list, build_tile_grid, clear_box_children,
    configure_ellipsize, make_pill_button, set_badge_state,
};

fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.add_css_class("nd-user-content");
    label.set_xalign(0.0);
    label.set_hexpand(true);
    configure_ellipsize(&label, 54);
    label.set_tooltip_text(Some(text));
    label
}

fn badge(row: &gtk4::Box, kind: BadgeKind, text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(None);
    set_badge_state(&label, kind, text);
    row.append(&label);
    label
}

pub(super) fn populate(view: &Rc<View>, container: &gtk4::Box, rows: &[&Row]) {
    clear_box_children(container);
    if rows.is_empty() {
        let empty = caption(tr(
            view.loc,
            "没有匹配的单元。可更换搜索词或刷新。",
            "No matching units. Try another search or refresh.",
        ));
        container.append(&empty);
        return;
    }
    let list = build_list();
    for row in rows {
        list.append(&make_row(view, row));
    }
    container.append(&list);
}

fn make_row(view: &Rc<View>, row: &Row) -> gtk4::Box {
    let loc = view.loc;
    let svc = &row.item.service;
    let entry = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    entry.add_css_class("nd-row");
    entry.add_css_class("compact");
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let title = gtk4::Label::new(Some(&row.title));
    title.add_css_class("nd-row-title");
    title.add_css_class("nd-user-content");
    title.set_hexpand(true);
    title.set_xalign(0.0);
    title.set_tooltip_text(Some(&svc.unit));
    configure_ellipsize(&title, 40);
    header.append(&title);

    let active = if svc.active_state.is_empty() {
        &svc.load_state
    } else {
        &svc.active_state
    };
    let (kind, text) = active_badge(active, &svc.sub_state, loc);
    badge(&header, kind, text);
    let en = row.item.enablement.as_deref();
    let (kind, text, enabled, reason) = enablement_badge_spec(en, true, loc);
    badge(&header, kind, text).set_tooltip_text(reason);
    if check_service_action(&svc.unit, svc.user_scope, Stop) == Err(ServiceError::Protected) {
        badge(&header, BadgeKind::Warn, tr(loc, "核心保护", "Protected"));
    }
    entry.append(&header);
    if let Some(schedule) = &row.schedule {
        timers_panel::append_schedule(&entry, schedule, loc);
    }

    let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let desc = caption(&row.description);
    // A package dialog can be narrower than 400 px. Keep the exact same
    // controls but let the native grid wrap rather than clipping the last action.
    let compact = view.source.package().is_some();
    let grid = compact.then(|| build_tile_grid(4));
    if let Some(grid) = &grid {
        entry.append(&desc);
        line.append(grid);
    } else {
        line.append(&desc);
    }
    let append = |button: gtk4::Button| {
        if let Some(grid) = &grid {
            append_tile_to_grid(grid, &button, 0);
        } else {
            line.append(&button);
        }
    };
    let runtime = if svc.active_state == "active" {
        if svc.unit.ends_with(".timer") {
            &[Stop][..]
        } else {
            &[Restart, Stop][..]
        }
    } else {
        &[Start][..]
    };
    if matches!(view.source, Source::Timers) {
        append(action_button(
            view,
            row,
            Intent::RunTimer,
            tr(loc, "立即执行", "Run now"),
            None,
        ));
    }
    for &action in runtime {
        let blocked = if matches!(en, Some("masked" | "masked-runtime")) {
            reason
        } else if matches!(
            svc.active_state.as_str(),
            "activating" | "deactivating" | "reloading"
        ) {
            Some(tr(
                loc,
                "状态正在变化，请稍后刷新。",
                "State is changing. Refresh shortly.",
            ))
        } else {
            None
        };
        append(action_button(
            view,
            row,
            Intent::Action(action),
            action_label(action, loc),
            blocked,
        ));
    }
    if en.is_none() {
        append(action_button(
            view,
            row,
            Intent::Startup,
            tr(loc, "自启设置", "Startup"),
            None,
        ));
    } else {
        let action = if enabled { Disable } else { Enable };
        append(action_button(
            view,
            row,
            Intent::Action(action),
            action_label(action, loc),
            reason,
        ));
    }
    if let Some(logs) = &view.logs {
        let button = make_pill_button(tr(loc, "日志", "Logs"), false);
        let jump = logs.clone();
        let user = svc.user_scope;
        let unit = svc.unit.clone();
        button.connect_clicked(move |_| jump(&unit, user));
        append(button);
    }
    let definition = build_unit_inspector_button(
        &svc.unit,
        svc.user_scope,
        &view.runtime,
        &view.coord,
        tr(loc, "定义", "Unit"),
        loc,
    );
    if let Some(grid) = &grid {
        append_tile_to_grid(grid, &definition, 0);
    } else {
        line.append(&definition);
    }
    entry.append(&line);
    entry
}

fn action_button(
    view: &Rc<View>,
    row: &Row,
    intent: Intent,
    label: &str,
    reason: Option<&str>,
) -> gtk4::Button {
    let button = make_pill_button(label, false);
    let svc = &row.item.service;
    let user = svc.user_scope;
    let loc = view.loc;
    let action = match intent {
        Intent::Action(action) => action,
        Intent::Startup | Intent::UndoStartup => SystemdUnitAction::Disable,
        Intent::RunTimer => SystemdUnitAction::Start,
    };
    let blocked = if view.runtime.read_only_mode {
        Some(tr(loc, "当前处于只读模式。", "Studio is in read-only mode.").to_owned())
    } else if let Some(text) = reason {
        Some(text.to_owned())
    } else {
        check_service_action(&svc.unit, user, action)
            .and_then(|()| {
                if action == Enable {
                    check_service_action(&svc.unit, user, Disable)
                } else {
                    Ok(())
                }
            })
            .err()
            .map(|error| error_text(&error, loc))
    };
    if let Some(explanation) = blocked {
        button.set_sensitive(false);
        button.set_tooltip_text(Some(&explanation));
    } else {
        let weak = Rc::downgrade(view);
        let unit = svc.unit.clone();
        button.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.request(unit.clone(), user, intent);
            }
        });
    }
    button
}
