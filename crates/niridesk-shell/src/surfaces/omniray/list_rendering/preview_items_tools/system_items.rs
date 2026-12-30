//! Omni-Ray right-pane preview builders for `File` and `Process` items.
//!
//! ## What This Module Owns
//! - [`render_file_preview`]: file/directory metadata, detached open action, and path copy action.
//! - [`render_process_preview`]: sanitized `/proc` details with two-step SIGKILL arming footer.
//! - Pure localized metadata formatters ([`format_file_info_text`], [`format_process_info_text`]).
//!
//! ## What This Module Does NOT Own
//! - Dispatcher routing (`super::render_preview_pane`).
//! - Process signal dispatch or `/proc` Bidi sanitization (`super::super::super::power_modes`).
//! - Action/calc/Studio or text/emoji/snippet previews (`actions`, `text_tools`).

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use tokio::sync::mpsc::UnboundedSender;

use super::super::super::power_modes::{
    FileSearchResult, UserProcessEntry, format_rss_human, open_path_detached,
};
use super::super::super::sanitize::sanitize_single_line;
use super::super::listbox_and_icons::{OmniPreviewCtx, action_footer};
use crate::state::{UiEvent, format_bytes_human};

/// Format localized metadata lines for a quick-jump file or directory preview.
pub(super) fn format_file_info_text(
    is_dir: bool,
    size_bytes: u64,
    rel_display: &str,
    locale: UiLocale,
) -> String {
    let rel_clean = sanitize_single_line(rel_display);
    let size_usize = usize::try_from(size_bytes).unwrap_or(usize::MAX);
    match locale {
        UiLocale::ZhCn => {
            if is_dir {
                format!("类型：目录\n相对路径：{rel_clean}")
            } else {
                format!(
                    "类型：文件\n大小：{}\n相对路径：{rel_clean}",
                    format_bytes_human(size_usize),
                )
            }
        }
        UiLocale::EnUs => {
            if is_dir {
                format!("Type: Directory\nPath: ~/{rel_clean}")
            } else {
                format!(
                    "Type: File\nSize: {}\nPath: ~/{rel_clean}",
                    format_bytes_human(size_usize),
                )
            }
        }
    }
}

/// Show kernel state in ordinary language. No raw arguments or arbitrary
/// state tokens enter previews. The task manager owns deliberate inspection.
pub(super) fn format_process_info_text(
    pid: i32,
    rss_kib: Option<u64>,
    state: char,
    locale: UiLocale,
) -> String {
    let rss = format_rss_human(rss_kib);
    let status = match state {
        'R' => tr(locale, "运行中", "Running"),
        'S' => tr(locale, "睡眠中", "Sleeping"),
        'D' => tr(locale, "等待设备响应", "Waiting for I/O"),
        'T' => tr(locale, "已暂停", "Stopped"),
        't' => tr(locale, "调试暂停", "Tracing stop"),
        'X' => tr(locale, "已退出", "Exited"),
        'Z' => tr(locale, "等待回收", "Awaiting cleanup"),
        'I' => tr(locale, "空闲", "Idle"),
        _ => tr(locale, "未知", "Unknown"),
    };
    format!(
        "{} {pid}\n{} {rss}\n{} {status}",
        tr(locale, "进程号", "PID"),
        tr(locale, "常驻内存", "Resident memory"),
        tr(locale, "状态", "State"),
    )
}

/// Render the live preview pane for a quick-jump file or directory hit.
pub(super) fn render_file_preview(
    preview_box: &gtk4::Box,
    file: &FileSearchResult,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) {
    let clean_name = sanitize_single_line(&file.name);
    let title = gtk4::Label::new(Some(&clean_name));
    title.add_css_class("nd-headline");
    title.add_css_class("nd-user-content");
    title.set_halign(gtk4::Align::Start);
    title.set_ellipsize(pango::EllipsizeMode::End);
    preview_box.append(&title);

    let info_txt = format_file_info_text(file.is_dir, file.size_bytes, &file.rel_display, locale);
    let info = gtk4::Label::new(Some(&info_txt));
    info.add_css_class("nd-code-preview");
    info.add_css_class("nd-user-content");
    info.set_xalign(0.0);
    info.set_wrap(true);
    preview_box.append(&info);

    let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    preview_box.append(&spacer);

    let open_btn = gtk4::Button::with_label(tr(locale, "打开 (Enter)", "Open (Enter)"));
    let path_open = file.path.clone();
    let tx_open = tx.clone();
    open_btn.connect_clicked(move |_| {
        let _ = tx_open.send(UiEvent::Surface {
            surface: ShellSurface::Launcher,
            action: SurfaceAction::Close,
        });
        open_path_detached(path_open.clone());
    });

    let copy_btn = gtk4::Button::with_label(tr(
        locale,
        "复制路径 (Shift+Enter)",
        "Copy Path (Shift+Enter)",
    ));
    let path_str = file.path.to_string_lossy().into_owned();
    let toast_lbl = match locale {
        UiLocale::ZhCn => format!("已复制路径 {clean_name}"),
        UiLocale::EnUs => format!("Copied path {clean_name}"),
    };
    let tx_cp = tx.clone();
    copy_btn.connect_clicked(move |_| {
        let _ = tx_cp.send(UiEvent::CopyTextAndClose {
            text: path_str.clone(),
            label: toast_lbl.clone(),
        });
    });
    preview_box.append(&action_footer(&open_btn, Some(&copy_btn)));
}

/// Render the live preview pane for a running user process entry.
pub(super) fn render_process_preview(
    preview_box: &gtk4::Box,
    proc: &UserProcessEntry,
    locale: UiLocale,
    ctx: &OmniPreviewCtx,
) {
    let title = gtk4::Label::new(Some(&sanitize_single_line(&proc.name)));
    title.add_css_class("nd-headline");
    title.add_css_class("nd-user-content");
    title.set_halign(gtk4::Align::Start);
    title.set_ellipsize(pango::EllipsizeMode::End);
    preview_box.append(&title);

    let info_txt = format_process_info_text(proc.pid, proc.rss_kib, proc.state, locale);
    let info = gtk4::Label::new(Some(&info_txt));
    info.add_css_class("nd-code-preview");
    info.add_css_class("nd-user-content");
    info.set_xalign(0.0);
    info.set_wrap(true);
    info.set_wrap_mode(pango::WrapMode::WordChar);
    preview_box.append(&info);

    let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    preview_box.append(&spacer);

    let Some(target) = proc.target else {
        let note = gtk4::Label::new(Some(tr(
            locale,
            "受保护或无法核验的进程仅供查看。",
            "Protected or unverified processes are read-only.",
        )));
        note.set_wrap(true);
        note.add_css_class("nd-caption");
        preview_box.append(&note);
        return;
    };
    let prompt = ctx.pending_signal.filter(|p| p.target == target);
    if prompt.is_some() {
        let warning = gtk4::Label::new(Some(tr(
            locale,
            "未保存的工作可能会丢失。请在三秒内再次确认。",
            "Unsaved work may be lost. Confirm again within three seconds.",
        )));
        warning.set_wrap(true);
        warning.add_css_class("nd-caption");
        preview_box.append(&warning);
    }
    let term_btn = gtk4::Button::with_label(if prompt.is_some_and(|p| !p.force) {
        tr(locale, "确认结束", "Confirm Termination")
    } else {
        tr(locale, "结束 (Enter)", "Terminate (Enter)")
    });
    let name_t = proc.name.clone();
    let on_term = Rc::clone(&ctx.on_process_signal);
    term_btn.connect_clicked(move |button| {
        if !button.is_mapped() {
            return;
        }
        on_term(target, name_t.clone(), false);
    });

    let kill_btn = gtk4::Button::with_label(if prompt.is_some_and(|p| p.force) {
        tr(locale, "再次确认强制终止", "Confirm Force Kill")
    } else {
        tr(locale, "强制终止 (Shift+Enter)", "Force Kill (Shift+Enter)")
    });
    kill_btn.add_css_class("destructive");
    let name_k = proc.name.clone();
    let on_kill = Rc::clone(&ctx.on_process_signal);
    kill_btn.connect_clicked(move |button| {
        if !button.is_mapped() {
            return;
        }
        on_kill(target, name_k.clone(), true);
    });
    preview_box.append(&action_footer(&term_btn, Some(&kill_btn)));
}
