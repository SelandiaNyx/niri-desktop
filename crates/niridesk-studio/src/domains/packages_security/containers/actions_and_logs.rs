//! Container lifecycle action buttons and bounded 80-line logs popover.
//!
//! - **What this file owns**: `wire_container_action_button` (Start/Stop/Restart with destructive
//!   confirmations), `build_container_logs_popover` (weak widget refs avoiding reference cycles),
//!   and defensive Bidi/ANSI/control sanitization for container names, IDs, errors, and log output.
//! - **Explicitly does NOT touch**: Container list layout (`live_containers_card/`), daemon unit
//!   controls (`virt_overview_card.rs`), or raw container IDs passed to CLI backend calls.
//! - **Sanitizer note**: Reuses `niridesk_sys::sanitize_terminal_text` for ANSI CSI/OSC stripping;
//!   `is_bidi_format_char` stays local because `live_containers_card/container_row.rs` is private
//!   to `live_containers_card`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ContainerAction, LiveContainerInfo, control_container, read_container_logs,
    sanitize_terminal_text,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, confirm_destructive, configure_ellipsize, make_pill_button,
    set_badge_state,
};
use crate::runtime::StudioRuntime;

use super::helpers::{
    CONTAINER_LOG_TAIL_LINES, WeakRefreshContainersSlot, WeakRenderContainersSlot,
};

const CONTAINER_SHORT_ID_CHARS: usize = 12;
const MAX_CONTAINER_ID_RAW_CHARS: usize = 64;
const MAX_CONTAINER_NAME_CHARS: usize = 128;
const MAX_CONTAINER_ERR_CHARS: usize = 240;
const MAX_LOG_LINE_CHARS: usize = 2_048;
const MAX_LOG_DISPLAY_BYTES: usize = 64 * 1024;
const MAX_RAW_LOG_SCAN_BYTES: usize = MAX_LOG_DISPLAY_BYTES * 4;

const fn is_bidi_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// Strip ANSI escapes, Bidi controls, BOM, and C0/C1 controls for single-line UI display.
fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut end = raw.len().min(MAX_LOG_DISPLAY_BYTES);
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    let no_ansi = sanitize_terminal_text(&raw[..end]);
    let mut out = String::with_capacity(no_ansi.len().min(max_chars.saturating_mul(4)));
    let (mut count, mut pending_space, mut truncated) = (0_usize, false, false);
    for ch in no_ansi.chars() {
        if ch.is_whitespace() {
            pending_space |= !out.is_empty();
            continue;
        }
        if is_bidi_format_char(ch) || ch.is_control() {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if count.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        out.push(ch);
        count += 1;
    }
    if truncated {
        while count >= max_chars && out.pop().is_some() {
            count -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

fn format_short_container_id(raw_id: &str) -> String {
    let clean = sanitize_single_line(raw_id, MAX_CONTAINER_ID_RAW_CHARS);
    match clean.char_indices().nth(CONTAINER_SHORT_ID_CHARS) {
        Some((idx, _)) => clean[..idx].trim_end().to_string(),
        None => clean.trim_end().to_string(),
    }
}

fn format_container_display_label(cont: &LiveContainerInfo) -> String {
    let name = sanitize_single_line(&cont.name, MAX_CONTAINER_NAME_CHARS);
    if !name.is_empty() {
        name
    } else {
        format_short_container_id(&cont.id)
    }
}

fn sanitize_error_text(raw: &str) -> String {
    sanitize_single_line(raw, MAX_CONTAINER_ERR_CHARS)
}

fn trailing_log_window(raw: &str, max_bytes: usize) -> &str {
    if raw.len() <= max_bytes {
        return raw;
    }
    let mut start = raw.len() - max_bytes;
    while start < raw.len() && !raw.is_char_boundary(start) {
        start += 1;
    }
    let tail = &raw[start..];
    match tail.find('\n') {
        Some(idx) if idx + 1 < tail.len() => &tail[idx + 1..],
        _ => tail,
    }
}

fn sanitize_log_line(raw_line: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw_line.len().min(max_chars.saturating_mul(4)));
    let (mut count, mut truncated) = (0_usize, false);
    for ch in raw_line.chars() {
        if is_bidi_format_char(ch) || (ch != '\t' && ch.is_control()) {
            continue;
        }
        if count >= max_chars {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
    }
    if truncated {
        if count >= max_chars {
            out.pop();
        }
        out.push('…');
    }
    out
}

/// Sanitize multi-line logs (strip ANSI/Bidi/controls, keep `\n`/`\t`) and bound lines & bytes.
fn sanitize_container_logs_for_display(raw: &str, max_lines: usize) -> (String, usize) {
    if max_lines == 0 {
        return (String::new(), 0);
    }
    let cleaned = sanitize_terminal_text(trailing_log_window(raw, MAX_RAW_LOG_SCAN_BYTES));
    let mut kept_rev: Vec<String> = Vec::with_capacity(max_lines);
    for line in cleaned.lines().rev().take(max_lines) {
        kept_rev.push(sanitize_log_line(line, MAX_LOG_LINE_CHARS));
    }
    kept_rev.reverse();
    let mut joined = kept_rev.join("\n");
    if joined.len() > MAX_LOG_DISPLAY_BYTES {
        let mut cut = joined.len() - MAX_LOG_DISPLAY_BYTES;
        while cut < joined.len() && !joined.is_char_boundary(cut) {
            cut += 1;
        }
        joined.drain(..cut);
    }
    if joined.trim().is_empty() {
        return (String::new(), 0);
    }
    let line_cnt = joined.lines().count();
    (joined, line_cnt)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn wire_container_action_button(
    btn: &gtk4::Button,
    cont: &LiveContainerInfo,
    action: ContainerAction,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    busy_flag: &Rc<Cell<bool>>,
    refresh_slot: &WeakRefreshContainersSlot,
    render_slot: &WeakRenderContainersSlot,
    refresh_btn_weak: &glib::WeakRef<gtk4::Button>,
    loc: UiLocale,
) {
    let rt_c = rt.clone();
    let coord_c = coord.clone();
    let busy_c = Rc::clone(busy_flag);
    let refresh_c = refresh_slot.clone();
    let render_c = render_slot.clone();
    let ref_btn_c = refresh_btn_weak.clone();
    let runtime_kind = cont.runtime;
    // Keep raw container ID strictly for CLI calls; sanitize display text for dialogs & toasts.
    let id_or_name = cont.id.clone();
    let cont_name = format_container_display_label(cont);

    btn.connect_clicked(move |clicked_btn| {
        if rt_c.read_only_mode || busy_c.get() {
            return;
        }
        let execute = {
            let rt_go = rt_c.clone();
            let coord_go = coord_c.clone();
            let busy_go = Rc::clone(&busy_c);
            let refresh_go = refresh_c.clone();
            let render_go = render_c.clone();
            let ref_btn_go = ref_btn_c.clone();
            let id_bg = id_or_name.clone();
            let name_toast = cont_name.clone();
            move || {
                if busy_go.replace(true) {
                    return;
                }
                if let Some(b) = ref_btn_go.upgrade() {
                    b.set_sensitive(false);
                }
                if let Some(slot) = render_go.upgrade()
                    && let Some(ref rf) = *slot.borrow()
                {
                    rf();
                }
                let busy_done = Rc::clone(&busy_go);
                let coord_done = coord_go.clone();
                let refresh_done = refresh_go.clone();
                let render_done = render_go.clone();
                let ref_btn_done = ref_btn_go.clone();
                let name_done = name_toast.clone();
                coord_go.spawn_scoped(
                    &rt_go,
                    async move { control_container(runtime_kind, &id_bg, action).await },
                    move |res| {
                        busy_done.set(false);
                        if let Some(b) = ref_btn_done.upgrade() {
                            b.set_sensitive(true);
                        }
                        if let Some(slot) = render_done.upgrade()
                            && let Some(ref rf) = *slot.borrow()
                        {
                            rf();
                        }
                        match res {
                            Ok(()) => {
                                let msg = match (action, loc) {
                                    (ContainerAction::Start, UiLocale::ZhCn) => format!("已启动容器：{name_done}"),
                                    (ContainerAction::Stop, UiLocale::ZhCn) => format!("已停止容器：{name_done}"),
                                    (ContainerAction::Restart, UiLocale::ZhCn) => format!("已重启容器：{name_done}"),
                                    (ContainerAction::Start, UiLocale::EnUs) => format!("Started container {name_done}"),
                                    (ContainerAction::Stop, UiLocale::EnUs) => format!("Stopped container {name_done}"),
                                    (ContainerAction::Restart, UiLocale::EnUs) => format!("Restarted container {name_done}"),
                                };
                                coord_done.toast(&msg);
                                if let Some(slot) = refresh_done.upgrade()
                                    && let Some(ref rf) = *slot.borrow()
                                {
                                    rf(false);
                                }
                            }
                            Err(err) => {
                                let err_txt = sanitize_error_text(&err.to_string());
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("操作容器失败：{err_txt}"),
                                    UiLocale::EnUs => format!("Container action failed: {err_txt}"),
                                };
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            }
        };

        let (heading, body, accept) = match action {
            ContainerAction::Start => return execute(),
            ContainerAction::Stop => (
                match loc {
                    UiLocale::ZhCn => format!("停止容器 {cont_name}？"),
                    UiLocale::EnUs => format!("Stop container {cont_name}?"),
                },
                tr(
                    loc,
                    "将向该容器发送停止信号，容器内正在运行的进程将会中止。",
                    "Sends a stop signal to this container, interrupting running workloads inside it.",
                ),
                tr(loc, "停止容器", "Stop"),
            ),
            ContainerAction::Restart => (
                match loc {
                    UiLocale::ZhCn => format!("重启容器 {cont_name}？"),
                    UiLocale::EnUs => format!("Restart container {cont_name}?"),
                },
                tr(
                    loc,
                    "将重启该容器实例，短暂中断其中正在运行的服务。",
                    "Restarts this container instance, briefly interrupting services inside it.",
                ),
                tr(loc, "重启容器", "Restart"),
            ),
        };
        confirm_destructive(Some(clicked_btn), &heading, body, accept, execute);
    });
}

pub(super) fn build_container_logs_popover(
    cont: &LiveContainerInfo,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Popover {
    let popover = gtk4::Popover::builder().has_arrow(true).autohide(true).build();

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    root.add_css_class("nd-cpu-popover-body");
    root.set_size_request(420, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.add_css_class("nd-user-content");
    title_col.set_hexpand(true);

    let title_lbl = gtk4::Label::new(Some(&format_container_display_label(cont)));
    title_lbl.add_css_class("nd-row-title");
    title_lbl.add_css_class("nd-user-content");
    title_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&title_lbl, 34);

    let short_id = format_short_container_id(&cont.id);
    let sub_text = if short_id.is_empty() {
        cont.runtime.label().to_string()
    } else {
        format!("{} · {short_id}", cont.runtime.label())
    };
    let sub_lbl = gtk4::Label::new(Some(&sub_text));
    sub_lbl.add_css_class("nd-caption");
    sub_lbl.add_css_class("nd-user-content");
    sub_lbl.set_halign(gtk4::Align::Start);
    title_col.append(&title_lbl);
    title_col.append(&sub_lbl);
    head.append(&title_col);

    let status_badge = gtk4::Label::new(None);
    set_badge_state(&status_badge, BadgeKind::Neutral, tr(loc, "读取中…", "Loading..."));
    head.append(&status_badge);

    let reload_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    head.append(&reload_btn);
    root.append(&head);

    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(260)
        .max_content_height(360)
        .hexpand(true)
        .build();
    scroll.add_css_class("nd-code-scroll");

    let tv = gtk4::TextView::builder()
        .editable(false).monospace(true).wrap_mode(gtk4::WrapMode::WordChar)
        .top_margin(8).bottom_margin(8).left_margin(10).right_margin(10)
        .build();
    tv.add_css_class("nd-code-editor");
    tv.add_css_class("nd-user-content");
    scroll.set_child(Some(&tv));
    root.append(&scroll);

    // Weak widget refs eliminate the per-popover `reload_btn -> closure -> reload_btn` cycle.
    let fetch_logs: Rc<dyn Fn()> = {
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let runtime_kind = cont.runtime;
        let cid = cont.id.clone();
        let buf = tv.buffer().downgrade();
        let badge_w = status_badge.downgrade();
        let btn_w = reload_btn.downgrade();

        Rc::new(move || {
            let (Some(buf), Some(badge_w), Some(btn_w)) =
                (buf.upgrade(), badge_w.upgrade(), btn_w.upgrade())
            else {
                return;
            };
            if rt_c.read_only_mode {
                set_badge_state(&badge_w, BadgeKind::Neutral, tr(loc, "只读预览", "Read-only"));
                buf.set_text(tr(loc, "只读预览模式：跳过实时容器日志查询。", "Read-only preview: live container logs skipped."));
                btn_w.set_sensitive(false);
                return;
            }
            btn_w.set_sensitive(false);
            set_badge_state(&badge_w, BadgeKind::Neutral, tr(loc, "读取中…", "Loading..."));
            let id_bg = cid.clone();
            let buf_done = buf.downgrade();
            let badge_done = badge_w.downgrade();
            let btn_done = btn_w.downgrade();
            coord_c.spawn_scoped(
                &rt_c,
                async move { read_container_logs(runtime_kind, &id_bg, CONTAINER_LOG_TAIL_LINES).await },
                move |res| {
                    if let Some(b) = btn_done.upgrade() {
                        b.set_sensitive(true);
                    }
                    let (Some(buf_done), Some(badge_done)) = (buf_done.upgrade(), badge_done.upgrade()) else {
                        return;
                    };
                    match res {
                        Ok(text) => {
                            let (clean_text, line_cnt) = sanitize_container_logs_for_display(&text, CONTAINER_LOG_TAIL_LINES);
                            let badge_txt = match loc {
                                UiLocale::ZhCn => format!("最近 {line_cnt} 行"),
                                UiLocale::EnUs => format!("Last {line_cnt} Lines"),
                            };
                            set_badge_state(&badge_done, BadgeKind::Ok, &badge_txt);
                            if clean_text.is_empty() {
                                buf_done.set_text(tr(loc, "该容器暂无日志输出。", "No log output available for this container."));
                            } else {
                                buf_done.set_text(&clean_text);
                            }
                        }
                        Err(err) => {
                            let err_txt = sanitize_error_text(&err.to_string());
                            set_badge_state(&badge_done, BadgeKind::Err, tr(loc, "读取失败", "Failed"));
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取容器日志失败：{err_txt}"),
                                UiLocale::EnUs => format!("Failed reading container logs: {err_txt}"),
                            };
                            buf_done.set_text(&msg);
                        }
                    }
                },
            );
        })
    };

    fetch_logs();
    {
        let fl = Rc::clone(&fetch_logs);
        reload_btn.connect_clicked(move |_| fl());
    }

    popover.set_child(Some(&root));
    popover
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_sys::{ContainerRuntime, ContainerState};

    fn sample(id: &str, name: &str) -> LiveContainerInfo {
        LiveContainerInfo {
            runtime: ContainerRuntime::Docker, id: id.into(), name: name.into(),
            image: "alpine".into(), status: "Up".into(), state: ContainerState::Running,
            state_raw: "running".into(), ports: String::new(),
        }
    }

    #[test]
    fn sanitize_single_line_strips_ansi_bidi_and_truncates() {
        let dirty = "  \u{202E}\x1b[31mnginx\x1b[0m\r\n\t\u{00A0}\u{2066}proxy\u{2069}\x07\u{FEFF}\x1b]0;spoof\x07:80  ";
        assert_eq!(sanitize_single_line(dirty, 64), "nginx proxy:80");
        assert_eq!(sanitize_single_line("alpha beta", 7), "alpha…");
        assert_eq!(sanitize_single_line("你好世界测试", 4), "你好世…");
        assert_eq!(sanitize_single_line("abc", 0), "");
        assert_eq!(sanitize_single_line("abc", 1), "…");
        assert_eq!(sanitize_single_line(" \r\n\u{202E}\x07 ", 16), "");
        assert_eq!(format_short_container_id("\u{202E}\x07abcdef0123456789"), "abcdef012345");
        assert_eq!(format_container_display_label(&sample("abcdef0123456789", "\u{202E}\x07")), "abcdef012345");
        let cont = sample("\u{202E}abc", "\u{202E}web\napp");
        assert_eq!(format_container_display_label(&cont), "web app");
        assert_eq!(cont.id, "\u{202E}abc");
    }

    #[test]
    fn sanitize_logs_keeps_newlines_tabs_strips_bidi_ansi_and_bounds() {
        let raw = "\x1b[32mINFO\x1b[0m\t\u{202E}hello\r\nWARN\u{2066}x\u{2069}\x07\tworld\n";
        assert_eq!(sanitize_container_logs_for_display(raw, 80), ("INFO\thello\nWARNx\tworld".to_string(), 2));
        assert_eq!(sanitize_container_logs_for_display(" \n\t\u{202E}\u{FEFF}\n", 80), (String::new(), 0));
        let many = (0..120).map(|i| format!("line-{i}")).collect::<Vec<_>>().join("\n");
        let (tail, cnt) = sanitize_container_logs_for_display(&many, 80);
        assert_eq!(cnt, 80);
        assert!(tail.starts_with("line-40\n") && tail.ends_with("\nline-119"));
        let (single, scnt) = sanitize_container_logs_for_display(&"a".repeat(MAX_LOG_LINE_CHARS + 50), 80);
        assert_eq!((scnt, single.chars().count(), single.ends_with('…')), (1, MAX_LOG_LINE_CHARS, true));
        let huge = format!("{}\nLAST", "x".repeat(MAX_RAW_LOG_SCAN_BYTES + 1024));
        let (bounded, bcnt) = sanitize_container_logs_for_display(&huge, 80);
        assert_eq!((bounded, bcnt), ("LAST".to_string(), 1));
        assert_eq!(sanitize_container_logs_for_display("a\nb", 0), (String::new(), 0));
        let many_long = (0..80).map(|_| "z".repeat(MAX_LOG_LINE_CHARS)).collect::<Vec<_>>().join("\n");
        assert!(sanitize_container_logs_for_display(&many_long, 80).0.len() <= MAX_LOG_DISPLAY_BYTES);
    }
}
