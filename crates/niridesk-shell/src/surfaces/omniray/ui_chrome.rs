//! Widget chrome construction for `OmniRaySurface` (window, mode bar, clear-clipboard armed
//! button, search entry, Clipboard 2.0 category pills, split ListBox + preview pane, footer).
//!
//! - **Owns**: `OmniRayChrome` and `build_omniray_chrome`.
//! - **Does NOT own**: Snippet/OCR/process callbacks (`callbacks/`) or keyboard/pointer
//!   controllers (`controllers.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::db::ClipboardCategory;
use tokio::sync::mpsc::UnboundedSender;

use super::input_handlers::icon_for_mode;
use super::query_engine::PowerPrefix;
use super::{clipboard_category_label, compute_omniray_top_margin_for_edge};
use crate::state::{OmniMode, ShellModel, UiEvent};
use crate::surfaces::{
    compute_rail_exclusive_zone_px, init_layer_window, resolve_monitor_height_px,
};

pub(super) struct OmniRayChrome {
    pub window: gtk4::ApplicationWindow,
    pub android_review: std::rc::Rc<super::android_review::Review>,
    pub revealer: gtk4::Revealer,
    pub card: gtk4::Box,
    pub split_row: gtk4::Box,
    pub mode_buttons: [gtk4::Button; 4],
    pub clip_filter_bar: gtk4::Box,
    pub clip_filter_buttons: [gtk4::Button; 5],
    pub clear_clip_btn: gtk4::Button,
    pub clear_clip_armed: Rc<Cell<bool>>,
    pub clear_clip_timer: Rc<RefCell<Option<glib::SourceId>>>,
    pub hint_label: gtk4::Label,
    pub close_btn: gtk4::Button,
    pub search_entry: gtk4::Entry,
    pub list_scroller: gtk4::ScrolledWindow,
    pub listbox: gtk4::ListBox,
    pub preview_box: gtk4::Box,
}

pub(super) fn build_omniray_chrome(
    app: &gtk4::Application,
    model: &ShellModel,
    locale: &Rc<Cell<UiLocale>>,
    ui_tx: &UnboundedSender<UiEvent>,
) -> OmniRayChrome {
    let loc = locale.get();
    let window = gtk4::ApplicationWindow::new(app);
    window.set_title(Some("NiriDesk Omni-Ray"));
    init_layer_window(
        &window,
        "niridesk-omniray",
        Layer::Overlay,
        KeyboardMode::Exclusive,
    );

    if crate::wayland_bridge::layer_shell_supported() {
        // Ignore Left/Right rail exclusive zones so Omni-Ray stays centered on the full monitor;
        // vertical clearance below a visible Top rail is applied via Edge::Top margin.
        let rail_ez = compute_rail_exclusive_zone_px(
            model.snapshot.rail_visible,
            model.snapshot.rail_style,
            model.theme.corner_profile,
            i32::from(model.theme.geometry.rail_width_px),
            i32::from(model.theme.geometry.island_margin_px),
        );
        window.set_exclusive_zone(-1);
        window.set_anchor(Edge::Top, true);
        window.set_margin(
            Edge::Top,
            compute_omniray_top_margin_for_edge(
                resolve_monitor_height_px(),
                model.snapshot.rail_edge,
                model.snapshot.rail_visible,
                rail_ez,
            ),
        );
    }

    let gap = i32::from(model.theme.geometry.layout_gap_px).clamp(6, 12);

    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let revealer = gtk4::Revealer::new();
    revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
    revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 120 });
    revealer.set_reveal_child(true);

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, gap);
    card.add_css_class("nd-omniray");
    let mon_w = gdk4::Display::default()
        .and_then(|d| crate::surfaces::resolve_primary_gdk_monitor(&d))
        .map(|m| m.geometry().width())
        .filter(|&w| w > 0)
        .unwrap_or(1920);
    let card_w = (mon_w - 32).clamp(320, 760);
    let card_h = (resolve_monitor_height_px() - 96).clamp(340, 480);
    card.set_size_request(card_w, card_h);
    card.set_margin_top(0);
    card.set_margin_bottom(0);
    card.set_margin_start(0);
    card.set_margin_end(0);

    // ---------------------------------------------------------------------
    // 1. Mode Switcher Bar + Keyboard Shortcut Hints
    // ---------------------------------------------------------------------
    let top_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let mode_buttons = OmniMode::ALL.map(|m| {
        let btn = gtk4::Button::with_label(m.label(loc));
        btn.add_css_class("nd-chip");
        btn.set_focus_on_click(false);
        btn.set_cursor_from_name(Some("pointer"));
        let mode_tip = match (m, loc) {
            (OmniMode::Apps, UiLocale::ZhCn) => "切换到应用与快捷搜索模式 (Ctrl+1)",
            (OmniMode::Clipboard, UiLocale::ZhCn) => "切换到剪贴板历史模式 (Ctrl+2)",
            (OmniMode::Windows, UiLocale::ZhCn) => "切换到已打开窗口跳转模式 (Ctrl+3)",
            (OmniMode::Calc, UiLocale::ZhCn) => "切换到计算器与色彩转换模式 (Ctrl+4)",
            (OmniMode::Apps, UiLocale::EnUs) => "Switch to Apps & Search mode (Ctrl+1)",
            (OmniMode::Clipboard, UiLocale::EnUs) => "Switch to Clipboard History mode (Ctrl+2)",
            (OmniMode::Windows, UiLocale::EnUs) => "Switch to Open Windows mode (Ctrl+3)",
            (OmniMode::Calc, UiLocale::EnUs) => "Switch to Calculator & Color mode (Ctrl+4)",
        };
        btn.set_tooltip_text(Some(mode_tip));
        top_bar.append(&btn);
        btn
    });

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    top_bar.append(&spacer);

    let clear_clip_armed = Rc::new(Cell::new(false));
    let clear_clip_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let clear_clip_btn = gtk4::Button::with_label(tr(loc, "清理未置顶", "Clear Unpinned"));
    clear_clip_btn.add_css_class("nd-action-btn");
    clear_clip_btn.set_focus_on_click(false);
    clear_clip_btn.set_cursor_from_name(Some("pointer"));
    clear_clip_btn.set_visible(false);
    let clear_clip_tip = tr(
        loc,
        "清理所有未置顶的剪贴板记录",
        "Clear all unpinned clipboard entries",
    );
    clear_clip_btn.set_tooltip_text(Some(clear_clip_tip));
    clear_clip_btn.update_property(&[gtk4::accessible::Property::Label(clear_clip_tip)]);
    {
        let armed = Rc::clone(&clear_clip_armed);
        let timer_ref = Rc::clone(&clear_clip_timer);
        let loc_r = Rc::clone(locale);
        let tx_c = ui_tx.clone();
        clear_clip_btn.connect_clicked(move |btn| {
            if armed.get() {
                if let Some(src) = timer_ref.borrow_mut().take() {
                    src.remove();
                }
                armed.set(false);
                btn.remove_css_class("destructive");
                let l = loc_r.get();
                btn.set_label(tr(l, "清理未置顶", "Clear Unpinned"));
                let tip = tr(
                    l,
                    "清理所有未置顶的剪贴板记录",
                    "Clear all unpinned clipboard entries",
                );
                btn.set_tooltip_text(Some(tip));
                btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
                let _ = tx_c.send(UiEvent::ClearClipboardHistory);
            } else {
                if let Some(src) = timer_ref.borrow_mut().take() {
                    src.remove();
                }
                armed.set(true);
                btn.add_css_class("destructive");
                let l = loc_r.get();
                btn.set_label(tr(l, "再次确认", "Confirm"));
                let arm_tip = tr(
                    l,
                    "再次点击确认清理未置顶记录",
                    "Click again to confirm clearing unpinned items",
                );
                btn.set_tooltip_text(Some(arm_tip));
                btn.update_property(&[gtk4::accessible::Property::Label(arm_tip)]);
                let btn_weak = btn.downgrade();
                let armed_c = Rc::clone(&armed);
                let timer_c = Rc::clone(&timer_ref);
                let loc_c = Rc::clone(&loc_r);
                let src = glib::timeout_add_local_once(Duration::from_secs(3), move || {
                    *timer_c.borrow_mut() = None;
                    armed_c.set(false);
                    let Some(btn_c) = btn_weak.upgrade() else {
                        return;
                    };
                    btn_c.remove_css_class("destructive");
                    let l = loc_c.get();
                    btn_c.set_label(tr(l, "清理未置顶", "Clear Unpinned"));
                    let tip = tr(
                        l,
                        "清理所有未置顶的剪贴板记录",
                        "Clear all unpinned clipboard entries",
                    );
                    btn_c.set_tooltip_text(Some(tip));
                    btn_c.update_property(&[gtk4::accessible::Property::Label(tip)]);
                });
                *timer_ref.borrow_mut() = Some(src);
            }
        });
    }
    {
        let armed_d = Rc::clone(&clear_clip_armed);
        let timer_d = Rc::clone(&clear_clip_timer);
        clear_clip_btn.connect_destroy(move |_| {
            let prev = timer_d.borrow_mut().take();
            if let Some(src) = prev {
                src.remove();
            }
            armed_d.set(false);
        });
    }
    top_bar.append(&clear_clip_btn);

    let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("nd-icon-btn");
    close_btn.set_focus_on_click(false);
    close_btn.set_cursor_from_name(Some("pointer"));
    let close_tip = tr(loc, "关闭 (Esc)", "Close (Esc)");
    close_btn.set_tooltip_text(Some(close_tip));
    close_btn.update_property(&[gtk4::accessible::Property::Label(close_tip)]);
    {
        let tx = ui_tx.clone();
        close_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::Launcher,
                action: SurfaceAction::Close,
            });
        });
    }
    top_bar.append(&close_btn);
    card.append(&top_bar);

    // ---------------------------------------------------------------------
    // 2. Search Entry (mode-specific icon + IME-safe Enter activate)
    // ---------------------------------------------------------------------
    let search_entry = gtk4::Entry::new();
    search_entry.add_css_class("nd-omniray-entry");
    search_entry.set_primary_icon_name(Some(icon_for_mode(OmniMode::Apps, PowerPrefix::None)));
    search_entry.set_placeholder_text(Some(tr(
        loc,
        "搜索应用、设置与算式；前缀 > 命令  : 表情  ; 片段  . 文件  ! 进程",
        "Search apps, settings, calc; prefixes: > cmds  : emoji  ; snippets  . files  ! proc",
    )));
    card.append(&search_entry);

    // ---------------------------------------------------------------------
    // 2b. Clipboard 2.0 Category Filter Pills (shown only in Clipboard mode)
    // ---------------------------------------------------------------------
    let clip_filter_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    clip_filter_bar.set_visible(false);
    let clip_filter_buttons = ClipboardCategory::ALL.map(|cat| {
        let btn = gtk4::Button::with_label(clipboard_category_label(cat, loc));
        btn.add_css_class("nd-chip");
        if cat == ClipboardCategory::All {
            btn.add_css_class("active");
        }
        btn.set_focus_on_click(false);
        btn.set_cursor_from_name(Some("pointer"));
        btn.set_tooltip_text(Some(clipboard_category_label(cat, loc)));
        clip_filter_bar.append(&btn);
        btn
    });
    card.append(&clip_filter_bar);

    // ---------------------------------------------------------------------
    // 3. Split Body: Left List + Right Rich Preview Pane
    // ---------------------------------------------------------------------
    let split_row = gtk4::Box::new(gtk4::Orientation::Horizontal, gap);
    split_row.set_vexpand(true);

    let list_scroller = gtk4::ScrolledWindow::new();
    list_scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    list_scroller.set_size_request(296, -1);
    list_scroller.set_vexpand(true);

    let listbox = gtk4::ListBox::new();
    listbox.add_css_class("nd-omniray-results");
    listbox.set_selection_mode(gtk4::SelectionMode::Single);
    listbox.set_activate_on_single_click(false);
    list_scroller.set_child(Some(&listbox));

    let preview_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    preview_box.add_css_class("nd-preview-pane");
    preview_box.set_size_request(((card_w * 54) / 100).clamp(160, 412), -1);
    preview_box.set_hexpand(true);
    preview_box.set_vexpand(true);

    split_row.append(&list_scroller);
    split_row.append(&preview_box);
    card.append(&split_row);

    let footer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let hint_label = gtk4::Label::new(Some(tr(
        loc,
        "Ctrl+1~4 模式 · > 命令 : 表情 ; 片段 . 文件 ! 进程 · Enter 执行 · Esc 清空或关闭",
        "Ctrl+1–4 Mode · > Cmd : Emoji ; Snippet . File ! Proc · Enter Run · Esc Clear/Close",
    )));
    hint_label.add_css_class("nd-caption");
    hint_label.set_halign(gtk4::Align::Start);
    hint_label.set_hexpand(true);
    hint_label.set_ellipsize(pango::EllipsizeMode::End);
    footer_row.append(&hint_label);
    card.append(&footer_row);

    let android_review =
        super::android_review::Review::attach(&window, &revealer, &card, &search_entry);
    outer.append(&revealer);
    crate::surfaces::frame_clock::set_reusable_layer_child(&window, &outer);

    OmniRayChrome {
        android_review,
        window,
        revealer,
        card,
        split_row,
        mode_buttons,
        clip_filter_bar,
        clip_filter_buttons,
        clear_clip_btn,
        clear_clip_armed,
        clear_clip_timer,
        hint_label,
        close_btn,
        search_entry,
        list_scroller,
        listbox,
        preview_box,
    }
}
