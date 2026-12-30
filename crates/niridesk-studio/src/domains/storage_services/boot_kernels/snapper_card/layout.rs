//! Existing snapshot card layout. Reading either timeline or a single volume
//! requires an explicit action. Creation is initially disarmed. No I/O here.

use super::*;

pub(super) struct Layout {
    pub(super) card: gtk4::Box,
    pub(super) badge: gtk4::Label,
    pub(super) refresh: gtk4::Button,
    pub(super) schedule: schedule::Layout,
    pub(super) dropdown: gtk4::DropDown,
    pub(super) scope: gtk4::Label,
    pub(super) entry: gtk4::Entry,
    pub(super) create: gtk4::Button,
    pub(super) message: gtk4::Label,
    pub(super) policy: gtk4::Box,
    pub(super) list: gtk4::Box,
}

pub(super) fn layout(loc: UiLocale) -> Layout {
    let (card, actions, body) = build_section_card(
        tr(loc, "系统快照", "System snapshots"),
        Some(tr(
            loc,
            "读取快照后，选择子卷，设置自动快照和保留数量，或创建恢复点。",
            "Load snapshots, then choose a subvolume to set automatic snapshots and retention or create a restore point.",
        )),
    );
    let badge = gtk4::Label::new(Some(tr(loc, "未读取", "Not loaded")));
    badge.set_css_classes(&["nd-badge", "nd-tabular"]);
    let refresh = make_pill_button(tr(loc, "读取快照", "Load snapshots"), false);
    actions.append(&badge);
    actions.append(&refresh);
    let schedule = schedule::layout(loc);
    body.append(&schedule.widget);
    let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    panel.add_css_class("nd-inset");
    let dropdown = gtk4::DropDown::from_strings(&[]);
    dropdown.add_css_class("nd-user-content");
    dropdown.set_visible(false);
    dropdown.set_halign(gtk4::Align::Start);
    dropdown.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "快照配置",
        "Snapshot configuration",
    ))]);
    set_pointer(&dropdown);
    let scope = caption("");
    scope.set_css_classes(&["nd-caption", "nd-user-content"]);
    scope.set_selectable(true);
    scope.set_visible(false);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let description = tr(loc, "快照说明（可选）", "Description (optional)");
    let entry = gtk4::Entry::builder()
        .placeholder_text(description)
        .max_length(MAX_SNAPSHOT_DESC_CHARS as i32)
        .hexpand(true)
        .sensitive(false)
        .build();
    entry.update_property(&[gtk4::accessible::Property::Label(description)]);
    entry.add_css_class("nd-user-content");
    let create = make_pill_button(tr(loc, "创建快照", "Create snapshot"), true);
    create.set_sensitive(false);
    let message = caption(tr(
        loc,
        "读取时可能启动快照服务。",
        "Loading may start the snapshot service.",
    ));
    row.append(&entry);
    row.append(&create);
    panel.append(&dropdown);
    panel.append(&scope);
    panel.append(&row);
    panel.append(&message);
    body.append(&panel);
    let policy = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    policy.set_visible(false);
    body.append(&policy);
    let list = build_list();
    list.set_visible(false);
    body.append(&list);
    Layout {
        card,
        badge,
        refresh,
        schedule,
        dropdown,
        scope,
        entry,
        create,
        message,
        policy,
        list,
    }
}
