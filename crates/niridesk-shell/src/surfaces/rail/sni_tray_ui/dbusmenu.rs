//! Recursive `com.canonical.dbusmenu` GTK4 row builder for SNI system tray popovers and
//! standalone Stage tray menus.
//!
//! ## What This Module Owns
//! - Rendering visible `TrayMenuNode` entries (separators, headers, checkmarks/radios, icons,
//!   destructive alerts) capped at recursion depth 4.
//!
//! ## What This Module Does NOT Own
//! - Layer-shell popup placement, focus handling, or D-Bus RPC dispatch (`super`).

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_sys::{TrayMenuNode, TrayMenuToggleType};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::UiEvent;

pub(super) struct DbusMenuRenderCtx<'a> {
    pub registered_id: &'a str,
    pub menu_path: &'a str,
    pub on_close: Rc<dyn Fn()>,
    pub tx: &'a UnboundedSender<UiEvent>,
}

pub(super) fn append_dbusmenu_children(
    container: &gtk4::Box,
    nodes: &[TrayMenuNode],
    ctx: &DbusMenuRenderCtx<'_>,
    depth: usize,
    added: &mut usize,
) {
    if depth > 4 {
        return;
    }
    for node in nodes {
        if !node.visible {
            continue;
        }
        if node.is_separator {
            let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
            container.append(&sep);
            continue;
        }

        if node.has_submenu && !node.children.is_empty() {
            if !node.label.trim().is_empty() {
                let hdr = gtk4::Label::new(Some(node.label.trim()));
                hdr.add_css_class("nd-overline");
                hdr.set_halign(gtk4::Align::Start);
                hdr.set_margin_start((depth * 10) as i32 + 4);
                hdr.set_margin_top(4);
                container.append(&hdr);
            }
            append_dbusmenu_children(container, &node.children, ctx, depth + 1, added);
            continue;
        }

        if node.label.trim().is_empty() {
            continue;
        }

        let row_btn = gtk4::Button::new();
        row_btn.add_css_class("nd-menu-row");
        row_btn.set_cursor_from_name(Some("pointer"));
        if node.disposition.as_deref() == Some("alert") {
            row_btn.add_css_class("destructive");
        }
        row_btn.set_sensitive(node.enabled);
        row_btn.set_margin_start((depth * 10) as i32);

        let hbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        if node.toggle_type != TrayMenuToggleType::None {
            let mark = match (node.toggle_type, node.toggle_state) {
                (TrayMenuToggleType::Checkmark, Some(true)) => "✓",
                (TrayMenuToggleType::Checkmark, _) => "",
                (TrayMenuToggleType::Radio, Some(true)) => "●",
                (TrayMenuToggleType::Radio, _) => "○",
                (TrayMenuToggleType::None, _) => "",
            };
            let chk = gtk4::Label::new(Some(mark));
            chk.set_width_chars(2);
            chk.set_xalign(0.5);
            hbox.append(&chk);
        }
        if let Some(ref ic) = node.icon_name {
            let img = gtk4::Image::from_icon_name(ic);
            img.set_pixel_size(16);
            hbox.append(&img);
        }
        let clean_label = node.label.trim();
        let lbl = gtk4::Label::new(Some(clean_label));
        lbl.set_halign(gtk4::Align::Start);
        lbl.set_xalign(0.0);
        lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        lbl.set_hexpand(true);
        hbox.append(&lbl);
        row_btn.set_child(Some(&hbox));
        row_btn.set_tooltip_text(Some(clean_label));

        let rid = ctx.registered_id.to_string();
        let mp = ctx.menu_path.to_string();
        let item_id = node.id;
        let close_c = Rc::clone(&ctx.on_close);
        let tx_c = ctx.tx.clone();
        row_btn.connect_clicked(move |_| {
            close_c();
            let _ = tx_c.send(UiEvent::TrayMenuClick {
                registered_id: rid.clone(),
                menu_path: mp.clone(),
                item_id,
            });
        });

        container.append(&row_btn);
        *added += 1;
    }
}
