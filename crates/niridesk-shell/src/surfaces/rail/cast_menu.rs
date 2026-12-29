//! Standalone non-focus-stealing screencast quick control overlay (`niridesk-cast-menu`).
//!
//! - **What this file owns**: Builds and manages a lightweight `Layer::Overlay` popup listing
//!   active Niri `26.04` screencast streams, exposing dynamic target switching strictly for
//!   `is_dynamic_target == true` sessions and `Stop` strictly for `NiriCastKind::PipeWire`
//!   sessions (passing `session_id`, never `stream_id`).
//! - **What this file does NOT own**: Optical rail pill rendering (`niridesk-stage`), GTK4 fallback
//!   pill (`status_pills.rs`), or full screencast management card (`niridesk-studio`).
//! - **Focus-race invariant**: Strictly uses `KeyboardMode::None` so clicking "Switch to Focused
//!   Window" never steals keyboard focus from the user's business window.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, StudioTab, UiLocale};
use niridesk_sys::{NiriCastKind, NiriCastTarget};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::mpris_shared::sanitize_mpris_text;
use crate::surfaces::{init_layer_window, resolve_primary_gdk_monitor, sync_window_monitor};

/// Controller holding the optional live `niridesk-cast-menu` transient window.
#[derive(Clone)]
pub(super) struct CastMenuHost {
    slot: Rc<RefCell<Option<gtk4::Window>>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl CastMenuHost {
    pub fn new(ui_tx: &UnboundedSender<UiEvent>) -> Self {
        Self {
            slot: Rc::new(RefCell::new(None)),
            ui_tx: ui_tx.clone(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.slot.borrow().is_some()
    }

    pub fn dismiss(&self) {
        if let Some(win) = self.slot.borrow_mut().take() {
            crate::surfaces::retire_and_destroy_transient_window(win);
        }
    }

    /// Open (or refresh in-place) the non-focus-stealing Cast quick menu anchored near the rail edge.
    pub fn present(&self, model: &ShellModel) {
        self.dismiss();
        let casts: Vec<_> = model
            .niri
            .casts_sorted()
            .into_iter()
            .filter(|c| c.is_active)
            .collect();
        if casts.is_empty() {
            return;
        }
        let loc = model.locale();
        let edge = model.snapshot.rail_edge;

        let win = gtk4::Window::new();
        win.set_decorated(false);
        win.set_resizable(false);
        win.set_hide_on_close(false);
        // CRITICAL: Never grab keyboard focus so active business windows stay focused!
        init_layer_window(&win, "niridesk-cast-menu", Layer::Overlay, KeyboardMode::None);

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        card.add_css_class("nd-tray-menu-card");
        card.set_margin_top(12);
        card.set_margin_bottom(12);
        card.set_margin_start(14);
        card.set_margin_end(14);
        card.set_size_request(280, -1);

        // Header row
        let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let title = gtk4::Label::new(Some(tr(loc, "活跃投屏会话", "Active Screencasts")));
        title.add_css_class("nd-subtitle");
        title.set_hexpand(true);
        title.set_halign(gtk4::Align::Start);
        hdr.append(&title);

        let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        close_btn.add_css_class("nd-icon-btn");
        close_btn.set_cursor_from_name(Some("pointer"));
        close_btn.set_tooltip_text(Some(tr(loc, "关闭", "Close")));
        let slot_close = Rc::clone(&self.slot);
        let win_weak = win.downgrade();
        let retired = Rc::new(Cell::new(false));
        let close_fn: Rc<dyn Fn()> = Rc::new(move || {
            if retired.replace(true) {
                return;
            }
            let Some(w) = win_weak.upgrade() else {
                return;
            };
            let matches = slot_close.borrow().as_ref().is_some_and(|cur| cur == &w);
            if matches {
                let _ = slot_close.borrow_mut().take();
            }
            crate::surfaces::retire_and_destroy_transient_window(w);
        });
        {
            let c = Rc::clone(&close_fn);
            close_btn.connect_clicked(move |_| c());
        }
        hdr.append(&close_btn);
        card.append(&hdr);

        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        for cast in casts {
            let row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            row.add_css_class("nd-tray-menu-list");

            let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let (target_text, is_user_content) = format_cast_target_label(&cast.target, loc);
            let target_lbl = gtk4::Label::new(Some(&target_text));
            target_lbl.add_css_class("nd-body");
            if is_user_content {
                target_lbl.add_css_class("nd-user-content");
            }
            target_lbl.set_hexpand(true);
            target_lbl.set_halign(gtk4::Align::Start);
            target_lbl.set_ellipsize(pango::EllipsizeMode::End);
            top.append(&target_lbl);

            let kind_text = match cast.kind {
                NiriCastKind::PipeWire => "PipeWire",
                NiriCastKind::WlrScreencopy => "wlr-screencopy",
                NiriCastKind::Other => tr(loc, "其他", "Other"),
            };
            let badge_lbl = gtk4::Label::new(Some(kind_text));
            badge_lbl.add_css_class("nd-overline");
            top.append(&badge_lbl);
            row.append(&top);

            let actions_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            if cast.is_dynamic_target {
                let win_btn = gtk4::Button::with_label(tr(loc, "切至焦点窗口", "Focus Window"));
                win_btn.add_css_class("nd-pill");
                win_btn.set_cursor_from_name(Some("pointer"));
                {
                    let tx = self.ui_tx.clone();
                    let target_id = model.last_focused_window_id;
                    let c = Rc::clone(&close_fn);
                    win_btn.connect_clicked(move |_| {
                        let _ = tx.send(UiEvent::CastSetWindow(target_id));
                        c();
                    });
                }
                actions_row.append(&win_btn);

                let mon_btn = gtk4::Button::with_label(tr(loc, "切至显示器", "Monitor"));
                mon_btn.add_css_class("nd-pill");
                mon_btn.set_cursor_from_name(Some("pointer"));
                {
                    let tx = self.ui_tx.clone();
                    let c = Rc::clone(&close_fn);
                    mon_btn.connect_clicked(move |_| {
                        let _ = tx.send(UiEvent::CastSetMonitor(None));
                        c();
                    });
                }
                actions_row.append(&mon_btn);

                let clr_btn = gtk4::Button::with_label(tr(loc, "清空目标", "Clear"));
                clr_btn.add_css_class("nd-pill");
                clr_btn.set_cursor_from_name(Some("pointer"));
                {
                    let tx = self.ui_tx.clone();
                    let c = Rc::clone(&close_fn);
                    clr_btn.connect_clicked(move |_| {
                        let _ = tx.send(UiEvent::CastClearTarget);
                        c();
                    });
                }
                actions_row.append(&clr_btn);
            } else {
                let fixed_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "固定目标（不支持动态切换）",
                    "Fixed target (not dynamic)",
                )));
                fixed_lbl.add_css_class("nd-caption");
                fixed_lbl.set_hexpand(true);
                fixed_lbl.set_halign(gtk4::Align::Start);
                actions_row.append(&fixed_lbl);
            }

            if cast.kind == NiriCastKind::PipeWire {
                let stop_btn = gtk4::Button::with_label(tr(loc, "停止", "Stop"));
                stop_btn.add_css_class("nd-record-pill");
                stop_btn.set_cursor_from_name(Some("pointer"));
                let sid = cast.session_id;
                let tx = self.ui_tx.clone();
                let c = Rc::clone(&close_fn);
                stop_btn.connect_clicked(move |_| {
                    let _ = tx.send(UiEvent::CastStop(sid));
                    c();
                });
                actions_row.append(&stop_btn);
            }
            row.append(&actions_row);
            list.append(&row);
        }
        card.append(&list);

        // Footer deep-jump to Studio Screencast Control card
        let studio_btn = gtk4::Button::with_label(tr(
            loc,
            "打开投屏管理面板",
            "Open Screencast Settings",
        ));
        studio_btn.add_css_class("nd-pill");
        studio_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = self.ui_tx.clone();
            let c = Rc::clone(&close_fn);
            studio_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::OpenStudioCard {
                    tab: StudioTab::AudioCapture,
                    card_id: "capture-dynamic-cast".to_string(),
                });
                c();
            });
        }
        card.append(&studio_btn);

        win.set_child(Some(&card));

        if crate::wayland_bridge::layer_shell_supported() {
            let mon = gdk4::Display::default().and_then(|d| resolve_primary_gdk_monitor(&d));
            sync_window_monitor(&win, mon.as_ref());
            win.set_exclusive_zone(0);
            for e in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                win.set_anchor(e, false);
            }
            match edge {
                DockEdge::Top => {
                    win.set_anchor(Edge::Top, true);
                    win.set_margin(Edge::Top, 10);
                }
                DockEdge::Bottom => {
                    win.set_anchor(Edge::Bottom, true);
                    win.set_margin(Edge::Bottom, 10);
                }
                DockEdge::Left => {
                    win.set_anchor(Edge::Left, true);
                    win.set_margin(Edge::Left, 10);
                }
                DockEdge::Right => {
                    win.set_anchor(Edge::Right, true);
                    win.set_margin(Edge::Right, 10);
                }
            }
        }

        *self.slot.borrow_mut() = Some(win.clone());
        win.set_visible(true);
        // Avoid GTK4's synchronous `xdg_activation_v1` roundtrip deadlock on layer-shell surfaces
        // (and preserve `KeyboardMode::None` non-focus-stealing behavior on compositors).
        if !crate::wayland_bridge::layer_shell_supported() {
            win.present();
        }
        win.queue_draw();
    }
}

fn format_cast_target_label(target: &NiriCastTarget, loc: UiLocale) -> (String, bool) {
    match target {
        NiriCastTarget::Nothing {} => (
            tr(loc, "当前无画面（已清空）", "No target (cleared)").to_string(),
            false,
        ),
        NiriCastTarget::Output { name } => {
            let clean = sanitize_mpris_text(name, 64);
            if clean.is_empty() {
                (tr(loc, "未知显示器", "Unknown monitor").to_string(), false)
            } else {
                let text = match loc {
                    UiLocale::ZhCn => format!("显示器 {clean}"),
                    UiLocale::EnUs => format!("Monitor {clean}"),
                };
                (text, true)
            }
        }
        NiriCastTarget::Window { id } => {
            let text = match loc {
                UiLocale::ZhCn => format!("窗口 #{id}"),
                UiLocale::EnUs => format!("Window #{id}"),
            };
            (text, false)
        }
        NiriCastTarget::Other => (tr(loc, "未知目标", "Unknown target").to_string(), false),
    }
}
