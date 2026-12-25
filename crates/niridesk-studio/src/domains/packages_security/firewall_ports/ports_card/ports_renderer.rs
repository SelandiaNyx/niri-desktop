//! Section A of `"pkg-ports-rules"` — live TCP/UDP listening sockets scroller and weak-ref
//! renderer for `packages_security::firewall_ports::ports_card`.
//!
//! - **Owns**:
//!   - `build_listening_ports_section`: Header label, initial probing placeholder, and bounded
//!     `ScrolledWindow`.
//!   - `build_ports_renderer`: Closure updating exposure badges and rendering sorted listening
//!     socket rows using `glib::WeakRef`.
//! - **Does NOT own**: Firewall rule builder or Polkit actions (`rule_builder.rs`).
//! - **Safety & degradation**:
//!   - Captures `ports_list_box`, `pub_badge`, and `loop_badge` strictly via `glib::WeakRef`.
//!   - Untrusted endpoint addresses and process names pass through whitespace-first bounded Bidi
//!     sanitization (`sanitize_display_text`) and carry `.nd-user-content`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::ListeningPortInfo;

use super::sanitize::{
    MAX_ENDPOINT_DISPLAY_CHARS, MAX_OWNER_DISPLAY_CHARS, format_exposure_badge_text,
    format_proto_badge, sanitize_display_text,
};
use crate::domains::packages_security::firewall_ports::helpers::{
    format_listening_endpoint, format_ports_exposure_badges, format_process_owner,
    sort_listening_ports,
};
use crate::domains::{build_list, clear_box_children, configure_ellipsize};

pub(super) fn build_listening_ports_section(ports_body: &gtk4::Box, loc: UiLocale) -> gtk4::Box {
    let ports_hdr = gtk4::Label::new(Some(tr(
        loc,
        "实时监听端口与所属进程",
        "Live Listening Sockets & Processes",
    )));
    ports_hdr.add_css_class("nd-group-label");
    ports_hdr.set_halign(gtk4::Align::Start);
    ports_body.append(&ports_hdr);

    let ports_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    {
        let probe_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        probe_row.add_css_class("nd-inset");
        let probe_lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在探测监听中的 TCP/UDP 端口…",
            "Probing active TCP/UDP listening ports...",
        )));
        probe_lbl.add_css_class("nd-caption");
        probe_lbl.set_halign(gtk4::Align::Start);
        probe_row.append(&probe_lbl);
        ports_list_box.append(&probe_row);
    }

    let ports_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(130)
        .max_content_height(260)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&ports_list_box)
        .build();
    ports_body.append(&ports_scroller);

    ports_list_box
}

pub(super) fn build_ports_renderer(
    ports_list_box: &gtk4::Box,
    pub_badge: &gtk4::Label,
    loop_badge: &gtk4::Label,
    loc: UiLocale,
) -> Rc<dyn Fn(Vec<ListeningPortInfo>)> {
    let list_w = ports_list_box.downgrade();
    let pub_b = pub_badge.downgrade();
    let loop_b = loop_badge.downgrade();

    Rc::new(move |mut ports| {
        let (Some(list_w), Some(pub_b), Some(loop_b)) =
            (list_w.upgrade(), pub_b.upgrade(), loop_b.upgrade())
        else {
            return;
        };
        sort_listening_ports(&mut ports);
        clear_box_children(&list_w);

        let public_cnt = ports.iter().filter(|p| p.is_public_bind).count();
        let loopback_cnt = ports.len().saturating_sub(public_cnt);
        let (pub_txt, loop_txt) = format_ports_exposure_badges(public_cnt, loopback_cnt, loc);

        pub_b.set_text(&pub_txt);
        pub_b.remove_css_class("nd-badge-warn");
        pub_b.remove_css_class("nd-badge-ok");
        pub_b.add_css_class(if public_cnt > 0 {
            "nd-badge-warn"
        } else {
            "nd-badge-ok"
        });

        loop_b.set_text(&loop_txt);
        loop_b.add_css_class("nd-badge-ok");

        if ports.is_empty() {
            let empty_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            empty_row.add_css_class("nd-inset");
            let empty_lbl = gtk4::Label::new(Some(tr(
                loc,
                "未检测到正在监听的 TCP/UDP 端口。",
                "No active TCP/UDP listening sockets detected.",
            )));
            empty_lbl.add_css_class("nd-caption");
            empty_lbl.set_halign(gtk4::Align::Start);
            empty_row.append(&empty_lbl);
            list_w.append(&empty_row);
            return;
        }

        let ports_list = build_list();
        for info in ports {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.add_css_class("nd-row");
            row.add_css_class("compact");

            let proto_upper = format_proto_badge(&info.proto);
            let proto_badge = gtk4::Label::new(Some(proto_upper));
            proto_badge.add_css_class("nd-badge");
            if proto_upper == "TCP" {
                proto_badge.add_css_class("nd-badge-accent");
            }
            row.append(&proto_badge);

            let ep_txt = sanitize_display_text(
                &format_listening_endpoint(&info),
                MAX_ENDPOINT_DISPLAY_CHARS,
            );
            let ep_lbl = gtk4::Label::new(Some(&ep_txt));
            ep_lbl.add_css_class("nd-row-title");
            ep_lbl.add_css_class("nd-tabular");
            ep_lbl.add_css_class("nd-user-content");
            ep_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&ep_lbl, 28);
            row.append(&ep_lbl);

            let exp_badge = gtk4::Label::new(Some(format_exposure_badge_text(
                info.is_public_bind,
                loc,
            )));
            exp_badge.add_css_class("nd-badge");
            exp_badge.add_css_class(if info.is_public_bind {
                "nd-badge-warn"
            } else {
                "nd-badge-ok"
            });
            row.append(&exp_badge);

            let (raw_owner, owner_is_user_content) = format_process_owner(&info, loc);
            let owner_txt = if owner_is_user_content {
                sanitize_display_text(&raw_owner, MAX_OWNER_DISPLAY_CHARS)
            } else {
                raw_owner
            };
            let owner_lbl = gtk4::Label::new(Some(&owner_txt));
            owner_lbl.add_css_class("nd-caption");
            owner_lbl.add_css_class("nd-tabular");
            if owner_is_user_content {
                owner_lbl.add_css_class("nd-user-content");
            }
            owner_lbl.set_halign(gtk4::Align::End);
            owner_lbl.set_hexpand(true);
            configure_ellipsize(&owner_lbl, 30);
            row.append(&owner_lbl);

            ports_list.append(&row);
        }
        list_w.append(&ports_list);
    })
}
