//! Recursive `com.canonical.dbusmenu` GTK4 row builder for SNI system tray popovers and
//! standalone Stage tray menus.
//!
//! ## What This Module Owns
//! - Rendering visible `TrayMenuNode` entries (separators, headers, checkmarks/radios, icons,
//!   destructive alerts) capped at recursion depth 4.
//! - Stripping Unicode Bidi format and control characters (`sanitize_tray_text`) from untrusted
//!   D-Bus menu labels and tray text badges.
//!
//! ## What This Module Does NOT Own
//! - Layer-shell popup placement, focus handling, or D-Bus RPC dispatch (`super`).

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{TrayMenuNode, TrayMenuToggleType};
use tokio::sync::mpsc::UnboundedSender;

use super::super::{ActiveRailPopoverSlot, present_rail_popover, retire_existing_popover};
use super::icon_resolve::is_safe_icon_lookup_name;
use crate::state::UiEvent;

/// Return `true` for Unicode Bidi isolate/embedding/override/mark format characters that could
/// spoof menu or tray label ordering from untrusted D-Bus peers.
pub(super) const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

const MAX_TRAY_TEXT_CHARS: usize = 256;

/// Strip Unicode Bidi format and control characters while collapsing whitespace runs
/// and bounding output to `MAX_TRAY_TEXT_CHARS` characters.
pub(super) fn sanitize_tray_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_TRAY_TEXT_CHARS.saturating_mul(4)));
    let mut pending_space = false;
    let mut char_count = 0_usize;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if char_count > 0 {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        if pending_space {
            if char_count >= MAX_TRAY_TEXT_CHARS {
                break;
            }
            out.push(' ');
            char_count += 1;
            pending_space = false;
        }
        if char_count >= MAX_TRAY_TEXT_CHARS {
            break;
        }
        out.push(ch);
        char_count += 1;
        if char_count >= MAX_TRAY_TEXT_CHARS {
            break;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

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

        let clean_label = sanitize_tray_text(&node.label);

        if node.has_submenu && !node.children.is_empty() {
            if !clean_label.is_empty() {
                let hdr = gtk4::Label::new(Some(&clean_label));
                hdr.add_css_class("nd-overline");
                hdr.set_halign(gtk4::Align::Start);
                hdr.set_margin_start((depth * 10) as i32 + 4);
                hdr.set_margin_top(4);
                container.append(&hdr);
            }
            append_dbusmenu_children(container, &node.children, ctx, depth + 1, added);
            continue;
        }

        if clean_label.is_empty() {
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
        if let Some(ref ic) = node.icon_name
            && is_safe_icon_lookup_name(ic)
        {
            let img = gtk4::Image::from_icon_name(ic);
            img.set_pixel_size(16);
            hbox.append(&img);
        }
        let lbl = gtk4::Label::new(Some(&clean_label));
        lbl.set_halign(gtk4::Align::Start);
        lbl.set_xalign(0.0);
        lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        lbl.set_hexpand(true);
        hbox.append(&lbl);
        row_btn.set_child(Some(&hbox));
        row_btn.set_tooltip_text(Some(&clean_label));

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

/// Open a styled GTK4 `Popover` menu for a fetched `com.canonical.dbusmenu` tree.
// Flat popover anchor, styling, and dbusmenu tree params (8 args) avoid a single-use struct.
#[allow(clippy::too_many_arguments)]
pub(super) fn present_popover_menu(
    ui_tx: &UnboundedSender<UiEvent>,
    anchor_btn: &gtk4::Button,
    registered_id: &str,
    menu_path: &str,
    root: &TrayMenuNode,
    locale: UiLocale,
    rail_window: &gtk4::ApplicationWindow,
    active_popover: &ActiveRailPopoverSlot,
) {
    retire_existing_popover(active_popover);

    let popover = gtk4::Popover::new();
    popover.set_has_arrow(true);
    popover.set_autohide(true);

    let menu_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    menu_box.add_css_class("nd-tray-menu-list");
    menu_box.set_margin_top(4);
    menu_box.set_margin_bottom(4);
    menu_box.set_margin_start(4);
    menu_box.set_margin_end(4);

    // Use `WeakRef` so row click closures never pin the popover in a strong cycle.
    let pop_weak = popover.downgrade();
    let ctx = DbusMenuRenderCtx {
        registered_id,
        menu_path,
        on_close: Rc::new(move || {
            if let Some(p) = pop_weak.upgrade() {
                p.popdown();
            }
        }),
        tx: ui_tx,
    };
    let mut added = 0usize;
    append_dbusmenu_children(&menu_box, &root.children, &ctx, 0, &mut added);

    if added == 0 {
        let empty = gtk4::Label::new(Some(tr(locale, "暂无可用菜单项", "No menu items")));
        empty.add_css_class("nd-caption");
        menu_box.append(&empty);
    }

    popover.set_child(Some(&menu_box));
    present_rail_popover(&popover, anchor_btn, rail_window, active_popover);
}
