//! Effective permission switches and optional disclosure. A switch never
//! previews a grant as active while the user is deciding or a readback is
//! pending. An inherited grant explains which broader permission to change.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{FlatpakAction, FlatpakPermission as Permission};
use std::rc::Rc;

use super::super::helpers::{flatpak_permission_meta, note, sanitize_flatpak_overrides_display};
use super::{Details, View};
use crate::domains::{safe_icon, set_pointer};

pub(super) fn disclosure(title: &str, raw: &str) -> gtk4::Expander {
    let exp = gtk4::Expander::builder()
        .label(title)
        .expanded(false)
        .build();
    exp.add_css_class("nd-disclosure");
    let label = note(&sanitize_flatpak_overrides_display(raw));
    label.add_css_class("nd-user-content");
    label.set_selectable(true);
    let block = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    block.add_css_class("nd-inset");
    block.append(&label);
    exp.set_child(Some(&block));
    exp
}

pub(super) fn grid(view: &Rc<View>, data: &Details<'_>) -> gtk4::Grid {
    let grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    let loc = view.loc;
    let perms = data.permissions;
    let epoch = view.epoch.get();
    for (index, perm) in Permission::ALL.into_iter().enumerate() {
        let (icon, title, description) = flatpak_permission_meta(perm, loc);
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        row.add_css_class("nd-tile");
        let image = safe_icon(Some(icon), "security-high-symbolic");
        image.set_pixel_size(18);
        image.set_valign(gtk4::Align::Center);
        row.append(&image);
        let column = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        column.set_hexpand(true);
        let name = note(title);
        name.remove_css_class("nd-caption");
        name.add_css_class("nd-row-title");
        column.append(&name);
        let inherited = perms.inherited(perm);
        let desc = match perm {
            Permission::DriGpu if inherited => {
                tr(loc, "由全部设备权限提供", "Included in All Devices")
            }
            Permission::FsHome if inherited => {
                tr(loc, "由主机文件权限提供", "Included in Host Filesystem")
            }
            Permission::FsHome if perms.home_read_only => {
                tr(loc, "主目录只读", "Read-only home folder")
            }
            Permission::FsHost if perms.host_read_only => {
                tr(loc, "主机文件只读", "Read-only host files")
            }
            _ => description,
        };
        column.append(&note(desc));
        row.append(&column);
        let current = perms.value(perm);
        let sw = gtk4::Switch::builder()
            .active(current)
            .state(current)
            .valign(gtk4::Align::Center)
            .build();
        sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[name.upcast_ref()])]);
        sw.set_sensitive(!view.runtime.read_only_mode && data.editable && !inherited);
        sw.set_tooltip_text(Some(desc));
        set_pointer(&sw);
        let weak = Rc::downgrade(view);
        sw.connect_state_set(move |widget, want| {
            if want != current {
                // Restore visual position immediately. The nested state-set
                // for the original value falls through without another dialog.
                widget.set_active(current);
                if widget.is_mapped()
                    && widget.is_sensitive()
                    && let Some(v) = weak.upgrade()
                {
                    v.confirm(Some(FlatpakAction::Set(perm, want)), epoch);
                }
            }
            glib::Propagation::Stop
        });
        row.append(&sw);
        grid.attach(&row, (index % 2) as i32, (index / 2) as i32, 1, 1);
    }
    grid
}
