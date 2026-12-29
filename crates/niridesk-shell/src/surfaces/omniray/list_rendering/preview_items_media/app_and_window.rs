//! Omni-Ray right-pane preview builders for `App` and `Window` items.
//!
//! ## What This Module Owns
//! - [`render_app_preview`]: desktop entry icon/name/description/exec command preview and launch
//!   footer (`Auto` and `Dgpu` modes).
//! - [`render_window_preview`]: Niri window metadata preview with focus and close actions.
//! - Pure localized metadata formatters ([`format_window_position`], [`format_window_info_text`]).
//!
//! ## What This Module Does NOT Own
//! - Clipboard image or text previews (`clipboard_media`, `clipboard_text`).
//! - Preview container clearing or dispatcher routing (`super::super::preview_items_tools`).
//! - Icon rasterization/caching (`super::super::listbox_and_icons`).
//!
//! ## Safety & Isolation Boundaries
//! - Zero `.unwrap()`/`.expect()` and zero `unsafe`; missing optional metadata fields fall back
//!   to localized defaults or `"-"`.
//! - Button click handlers clone only lightweight `DesktopAppEntry`, `u64`, and channel senders
//!   (no widget `Rc` capture cycles).

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::{DesktopAppEntry, GpuLaunchMode, NiriWindow};
use tokio::sync::mpsc::UnboundedSender;

use super::super::super::query_engine::BoundedIconCache;
use super::super::super::sanitize::{sanitize_multiline, sanitize_single_line};
use super::super::listbox_and_icons::{action_footer, make_omni_icon_image};
use crate::state::UiEvent;

/// Render the right-pane live preview for a desktop application entry.
pub(in crate::surfaces::omniray::list_rendering) fn render_app_preview(
    preview_box: &gtk4::Box,
    app: &DesktopAppEntry,
    locale: UiLocale,
    app_icons: &BoundedIconCache<gdk4::Texture>,
    tx: &UnboundedSender<UiEvent>,
) {
    let locale_code = locale.as_code();
    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let icon = make_omni_icon_image(
        app.icon
            .as_deref()
            .unwrap_or("application-x-executable-symbolic"),
        36,
        app_icons,
        true,
    );
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let clean_name = sanitize_single_line(app.localized_name(locale_code));
    let title = gtk4::Label::new(Some(&clean_name));
    title.add_css_class("nd-headline");
    title.add_css_class("nd-user-content");
    title.set_halign(gtk4::Align::Start);
    title.set_ellipsize(pango::EllipsizeMode::End);
    let clean_id = sanitize_single_line(&app.desktop_id);
    let sub = gtk4::Label::new(Some(&clean_id));
    sub.add_css_class("nd-overline");
    sub.add_css_class("nd-user-content");
    sub.set_halign(gtk4::Align::Start);
    col.append(&title);
    col.append(&sub);
    hdr.append(&icon);
    hdr.append(&col);
    preview_box.append(&hdr);

    if let Some(desc) = app.localized_comment(locale_code) {
        let clean_desc = sanitize_multiline(desc);
        let d_lbl = gtk4::Label::new(Some(&clean_desc));
        d_lbl.add_css_class("nd-caption");
        d_lbl.add_css_class("nd-user-content");
        d_lbl.set_wrap(true);
        d_lbl.set_halign(gtk4::Align::Start);
        preview_box.append(&d_lbl);
    }

    let exec_prefix = tr(locale, "启动命令：", "Command: ");
    let clean_exec = sanitize_single_line(&app.exec_raw);
    let exec_card = gtk4::Label::new(Some(&format!("{exec_prefix}{clean_exec}")));
    exec_card.add_css_class("nd-code-preview");
    exec_card.add_css_class("nd-user-content");
    exec_card.set_halign(gtk4::Align::Fill);
    exec_card.set_xalign(0.0);
    exec_card.set_ellipsize(pango::EllipsizeMode::End);
    preview_box.append(&exec_card);

    let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    preview_box.append(&spacer);

    let launch_btn = gtk4::Button::with_label(tr(
        locale,
        "启动应用 (Enter)",
        "Launch App (Enter)",
    ));
    {
        let app_c = app.clone();
        let tx_c = tx.clone();
        launch_btn.connect_clicked(move |_| {
            let _ = tx_c.send(UiEvent::LaunchDesktopApp {
                app: Box::new(app_c.clone()),
                gpu_mode: GpuLaunchMode::Auto,
            });
        });
    }

    let dgpu_btn =
        gtk4::Button::with_label(tr(locale, "使用独显启动", "Launch on dGPU"));
    {
        let app_c = app.clone();
        let tx_c = tx.clone();
        dgpu_btn.connect_clicked(move |_| {
            let _ = tx_c.send(UiEvent::LaunchDesktopApp {
                app: Box::new(app_c.clone()),
                gpu_mode: GpuLaunchMode::Dgpu,
            });
        });
    }
    preview_box.append(&action_footer(&launch_btn, Some(&dgpu_btn)));
}

/// Format localized scrolling-strip coordinates or floating-layer fallback for a window.
pub(super) fn format_window_position(
    pos_in_scrolling_layout: Option<[usize; 2]>,
    locale: UiLocale,
) -> String {
    pos_in_scrolling_layout
        .map(|[c, r]| match locale {
            UiLocale::ZhCn => format!("第 {c} 列 · 第 {r} 格"),
            UiLocale::EnUs => format!("Column {c} · Tile {r}"),
        })
        .unwrap_or_else(|| tr(locale, "浮动窗口层", "Floating Layer").into())
}

/// Format localized metadata lines shown in the Niri window preview card.
pub(super) fn format_window_info_text(win: &NiriWindow, locale: UiLocale) -> String {
    let col_pos = format_window_position(win.layout.pos_in_scrolling_layout, locale);
    let ws_disp = win
        .workspace_id
        .map_or_else(|| "-".to_string(), |id| format!("#{id}"));
    let app_id_clean = win
        .app_id
        .as_deref()
        .map(sanitize_single_line)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "-".to_string());
    match locale {
        UiLocale::ZhCn => format!(
            "应用标识：{app_id_clean}\nPID：{}\n工作区：{ws_disp}\n空间坐标：{col_pos}\n尺寸：{}px × {}px",
            win.pid.map_or_else(|| "-".into(), |p| p.to_string()),
            win.layout.window_size[0],
            win.layout.window_size[1],
        ),
        UiLocale::EnUs => format!(
            "App ID: {app_id_clean}\nPID: {}\nWorkspace: {ws_disp}\nPosition: {col_pos}\nSize: {}px × {}px",
            win.pid.map_or_else(|| "-".into(), |p| p.to_string()),
            win.layout.window_size[0],
            win.layout.window_size[1],
        ),
    }
}

/// Render the right-pane live preview for an open Niri window.
pub(in crate::surfaces::omniray::list_rendering) fn render_window_preview(
    preview_box: &gtk4::Box,
    win: &NiriWindow,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) {
    let raw_title = win
        .title
        .as_deref()
        .unwrap_or(tr(locale, "未命名窗口", "Untitled Window"));
    let clean_title = sanitize_single_line(raw_title);
    let title = gtk4::Label::new(Some(&clean_title));
    title.add_css_class("nd-headline");
    title.add_css_class("nd-user-content");
    title.set_wrap(true);
    title.set_halign(gtk4::Align::Start);
    preview_box.append(&title);

    let info_txt = format_window_info_text(win, locale);
    let info = gtk4::Label::new(Some(&info_txt));
    info.add_css_class("nd-code-preview");
    info.add_css_class("nd-user-content");
    info.set_xalign(0.0);
    info.set_vexpand(true);
    preview_box.append(&info);

    let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    preview_box.append(&spacer);

    let focus_btn = gtk4::Button::with_label(tr(
        locale,
        "聚焦此窗口 (Enter)",
        "Focus Window (Enter)",
    ));
    let wid = win.id;
    let tx_c = tx.clone();
    focus_btn.connect_clicked(move |_| {
        let _ = tx_c.send(UiEvent::Surface {
            surface: ShellSurface::Launcher,
            action: SurfaceAction::Close,
        });
        let _ = tx_c.send(UiEvent::FocusWindow(wid));
    });

    let close_win_btn = gtk4::Button::with_label(tr(
        locale,
        "关闭窗口 (Ctrl+W)",
        "Close Window (Ctrl+W)",
    ));
    close_win_btn.add_css_class("destructive");
    let tx_cw = tx.clone();
    close_win_btn.connect_clicked(move |_| {
        let _ = tx_cw.send(UiEvent::CloseWindow(wid));
    });
    preview_box.append(&action_footer(&focus_btn, Some(&close_win_btn)));
}
