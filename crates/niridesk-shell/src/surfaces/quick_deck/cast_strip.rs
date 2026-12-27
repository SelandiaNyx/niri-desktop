//! Conditional screencast control strip inside `Quick Control Deck`.
//!
//! - **What this module owns**: Builds and synchronizes the compact cast bar (`cast_bar`)
//!   exposing dynamic-target switch buttons (`Win`, `Mon`, `Clr`) and a stop pill, hidden
//!   completely whenever zero screencasts are active.
//! - **Does NOT own**: Niri IPC cast state (`ShellModel::niri`) or keyboard focus ring
//!   traversal (`keyboard.rs`).
//! - **Fault-isolation boundary**: Button clicks only enqueue fire-and-forget `UiEvent::Cast*`
//!   messages to the daemon loop; zero blocking I/O occurs on the GTK main thread.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{ShellModel, UiEvent};

/// Conditional screencast control strip (hidden completely when zero casts are active).
pub(super) struct CastStripSection {
    pub bar: gtk4::Box,
    label: gtk4::Label,
    dyn_box: gtk4::Box,
    win_btn: gtk4::Button,
    mon_btn: gtk4::Button,
    clr_btn: gtk4::Button,
    stop_btn: gtk4::Button,
}

impl CastStripSection {
    pub(super) fn build(loc: UiLocale, ui_tx: &UnboundedSender<UiEvent>) -> Self {
        let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        bar.add_css_class("nd-subcard");
        bar.set_visible(false);

        let label = gtk4::Label::new(None);
        label.add_css_class("nd-caption");
        label.set_hexpand(true);
        label.set_halign(gtk4::Align::Start);
        label.set_ellipsize(pango::EllipsizeMode::End);
        bar.append(&label);

        let dyn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let win_btn = gtk4::Button::with_label(tr(loc, "窗口", "Win"));
        win_btn.add_css_class("nd-chip");
        win_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            win_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CastSetWindow(None));
            });
        }
        let mon_btn = gtk4::Button::with_label(tr(loc, "屏幕", "Mon"));
        mon_btn.add_css_class("nd-chip");
        mon_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            mon_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CastSetMonitor(None));
            });
        }
        let clr_btn = gtk4::Button::with_label(tr(loc, "清空", "Clr"));
        clr_btn.add_css_class("nd-chip");
        clr_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            clr_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CastClearTarget);
            });
        }
        dyn_box.append(&win_btn);
        dyn_box.append(&mon_btn);
        dyn_box.append(&clr_btn);
        bar.append(&dyn_box);

        let stop_btn = gtk4::Button::with_label(tr(loc, "停止", "Stop"));
        stop_btn.add_css_class("nd-record-pill");
        stop_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            stop_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::CastStopAll);
            });
        }
        bar.append(&stop_btn);

        Self {
            bar,
            label,
            dyn_box,
            win_btn,
            mon_btn,
            clr_btn,
            stop_btn,
        }
    }

    pub(super) fn sync(&self, model: &ShellModel, loc: UiLocale) {
        for (btn, lbl) in [
            (&self.win_btn, tr(loc, "窗口", "Win")),
            (&self.mon_btn, tr(loc, "屏幕", "Mon")),
            (&self.clr_btn, tr(loc, "清空", "Clr")),
            (&self.stop_btn, tr(loc, "停止", "Stop")),
        ] {
            if btn.label().as_deref() != Some(lbl) {
                btn.set_label(lbl);
            }
        }
        let cast_count = model.niri.casts.values().filter(|c| c.is_active).count();
        if cast_count == 0 {
            if self.bar.is_visible() {
                self.bar.set_visible(false);
            }
            return;
        }
        let is_dyn = model
            .niri
            .casts
            .values()
            .any(|c| c.is_active && c.is_dynamic_target);
        let has_stoppable = model
            .niri
            .casts
            .values()
            .any(|c| c.is_active && c.kind == niridesk_sys::NiriCastKind::PipeWire);
        let txt = match (loc, is_dyn) {
            (UiLocale::ZhCn, true) => format!("动态投屏 {cast_count} 路"),
            (UiLocale::ZhCn, false) => format!("活跃投屏 {cast_count} 路"),
            (UiLocale::EnUs, true) => format!("{cast_count} dynamic cast(s)"),
            (UiLocale::EnUs, false) => format!("{cast_count} active cast(s)"),
        };
        self.label.set_text(&txt);
        self.dyn_box.set_visible(is_dyn);
        self.stop_btn.set_visible(has_stoppable);
        self.bar.set_visible(true);
    }
}
