//! Non-focus-stealing overlay for verified Niri sharing sessions.
//! Stop applies to every stream in the displayed session. Blanking affects
//! all dynamic streams. Selecting exposed content requires Studio review.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, StudioTab, UiLocale};
use niridesk_sys::NiriCastTarget;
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
        if model.niri.casts.is_empty() {
            return;
        }
        let review = model.niri.review_casts();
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
        let title = gtk4::Label::new(Some(tr(loc, "共享会话", "Sharing sessions")));
        title.add_css_class("nd-subtitle");
        title.set_hexpand(true);
        title.set_halign(gtk4::Align::Start);
        hdr.append(&title);

        let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        close_btn.add_css_class("nd-icon-btn");
        close_btn.set_cursor_from_name(Some("pointer"));
        close_btn.set_tooltip_text(Some(tr(loc, "关闭", "Close")));
        // The slot owns the popup; buttons must not own the slot in turn.
        let slot_close = Rc::downgrade(&self.slot);
        let win_weak = win.downgrade();
        let retired = Rc::new(Cell::new(false));
        let close_fn: Rc<dyn Fn()> = Rc::new(move || {
            if retired.replace(true) {
                return;
            }
            let Some(w) = win_weak.upgrade() else {
                return;
            };
            if let Some(slot) = slot_close.upgrade() {
                let matches = slot.borrow().as_ref().is_some_and(|cur| cur == &w);
                if matches {
                    let _ = slot.borrow_mut().take();
                }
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
        if let Ok(source) = review {
            // Bound popup height. The existing Studio jump below exposes
            // every session, including paused or unsupported captures.
            for streams in source.sessions().take(5) {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                row.add_css_class("nd-tray-menu-list");
                let id = streams[0].session_id;
                let (summary, user) = if streams.len() == 1 {
                    format_cast_target_label(&streams[0].target, loc)
                } else {
                    (
                        format!("{} {}", streams.len(), tr(loc, "条流", "streams")),
                        false,
                    )
                };
                let text = format!("#{id} · {summary}");
                let title = gtk4::Label::new(Some(&text));
                title.add_css_class("nd-body");
                if user {
                    title.add_css_class("nd-user-content");
                }
                title.set_hexpand(true);
                title.set_xalign(0.0);
                title.set_max_width_chars(24);
                title.set_ellipsize(pango::EllipsizeMode::End);
                title.set_tooltip_text(Some(&text));
                row.append(&title);
                if source.prepare_stop(id).is_ok() {
                    let button = gtk4::Button::with_label(tr(loc, "停止会话", "Stop session"));
                    button.add_css_class("nd-record-pill");
                    button.set_cursor_from_name(Some("pointer"));
                    button.set_tooltip_text(Some(tr(loc,
                        "停止此会话全部流，包含暂停的流。远程输入权限需单独核实。",
                        "Stop all streams in this session, including paused streams. Check remote input separately.")));
                    let selected = source.clone();
                    let tx = self.ui_tx.clone();
                    let close = Rc::clone(&close_fn);
                    button.connect_clicked(move |_| {
                        let _ = tx.send(UiEvent::CastStop {
                            source: selected.clone(),
                            session_id: id,
                        });
                        close();
                    });
                    row.append(&button);
                } else {
                    row.append(&gtk4::Label::new(Some(tr(loc, "仅查看", "View only"))));
                }
                list.append(&row);
            }
            if source.sessions().count() > 5 {
                list.append(&gtk4::Label::new(Some(tr(
                    loc,
                    "更多会话可在 Studio 中查看",
                    "More sessions in Studio",
                ))));
            }
            if source.can_switch() {
                let blank = gtk4::Button::with_label(tr(
                    loc,
                    "清空全部动态共享画面",
                    "Blank all dynamic streams",
                ));
                blank.add_css_class("nd-pill");
                blank.set_cursor_from_name(Some("pointer"));
                let close = Rc::clone(&close_fn);
                let tx = self.ui_tx.clone();
                blank.connect_clicked(move |_| {
                    let _ = tx.send(UiEvent::CastClearTarget);
                    close();
                });
                list.append(&blank);
            }
        } else {
            list.append(&gtk4::Label::new(Some(tr(
                loc,
                "无法核实当前共享状态",
                "Sharing status unavailable",
            ))));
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
