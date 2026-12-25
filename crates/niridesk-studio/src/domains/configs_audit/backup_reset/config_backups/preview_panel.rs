//! Collapsible read-only backup content preview panel for `"config-backups-history"`.
//!
//! - **Owns**: building the inset preview header, ellipsized path label, monospace read-only
//!   `gtk4::TextView` + `gtk4::TextBuffer`, and close button wired via `glib::WeakRef`.
//! - **Does NOT own**: reading backup files from disk (`row_build.rs`) or list state (`card_build.rs`).

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{configure_ellipsize, make_pill_button};

/// Construct the collapsible backup content preview inset panel.
///
/// The close button captures only a `glib::WeakRef<gtk4::Box>` to `preview_panel` so it cannot
/// retain a strong self-cycle inside the card widget tree.
pub(super) fn build_preview_panel(loc: UiLocale) -> (gtk4::Box, gtk4::Label, gtk4::TextBuffer) {
    let preview_panel = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    preview_panel.add_css_class("nd-inset");
    preview_panel.set_visible(false);

    let prev_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let prev_title = gtk4::Label::new(Some(tr(loc, "备份内容预览", "Backup Content Preview")));
    prev_title.add_css_class("nd-row-title");
    let prev_path_lbl = gtk4::Label::new(None);
    prev_path_lbl.add_css_class("nd-caption");
    prev_path_lbl.add_css_class("nd-user-content");
    prev_path_lbl.set_halign(gtk4::Align::Start);
    prev_path_lbl.set_hexpand(true);
    configure_ellipsize(&prev_path_lbl, 52);
    let btn_close_prev = make_pill_button(tr(loc, "收起预览", "Hide Preview"), false);
    prev_hdr.append(&prev_title);
    prev_hdr.append(&prev_path_lbl);
    prev_hdr.append(&btn_close_prev);
    preview_panel.append(&prev_hdr);

    let prev_buf = gtk4::TextBuffer::new(None);
    let prev_view = gtk4::TextView::with_buffer(&prev_buf);
    prev_view.set_monospace(true);
    prev_view.set_editable(false);
    prev_view.set_top_margin(6);
    prev_view.set_bottom_margin(6);
    prev_view.set_left_margin(10);
    prev_view.set_right_margin(10);
    prev_view.add_css_class("nd-code-editor");
    let prev_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(140)
        .max_content_height(220)
        .hexpand(true)
        .child(&prev_view)
        .build();
    prev_scroll.add_css_class("nd-code-scroll");
    preview_panel.append(&prev_scroll);

    let pp_weak = preview_panel.downgrade();
    btn_close_prev.connect_clicked(move |_| {
        if let Some(pp) = pp_weak.upgrade() {
            pp.set_visible(false);
        }
    });

    (preview_panel, prev_path_lbl, prev_buf)
}
