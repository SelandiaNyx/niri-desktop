//! A bounded container log view. Every map requests a fresh tail for the
//! exact reviewed local workload. A late read never repopulates a closed
//! view. Sanitize terminal escapes and bound both lines and UTF-8 bytes
//! before any text is displayed. This module cannot start or stop containers.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::flatpak_containers::{ContainerIssue, ContainerTarget};
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{LiveContainerInfo, read_container_logs, sanitize_terminal_text};

use super::super::helpers::{
    CONTAINER_LOG_TAIL_LINES, format_short_container_id, issue_message, local_scope,
};
use super::{RowActions, format_container_display_label};
use crate::domains::{BadgeKind, configure_ellipsize, make_pill_button, set_badge_state};

const MAX_LOG_LINE_CHARS: usize = 2_048;
const MAX_LOG_DISPLAY_BYTES: usize = 64 * 1024;
const MAX_RAW_LOG_SCAN_BYTES: usize = MAX_LOG_DISPLAY_BYTES * 4;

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
        if is_bidi_or_invisible_format(ch) || (ch != '\t' && ch.is_control()) {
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

pub(in super::super) fn build_container_logs_popover(
    cont: &LiveContainerInfo,
    target: &ContainerTarget,
    context: &Rc<RowActions>,
) -> gtk4::Popover {
    let loc = context.loc;
    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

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
    let sub_text = format!("{} · {short_id}", local_scope(target.scope(), loc));
    let sub_lbl = gtk4::Label::new(Some(&sub_text));
    sub_lbl.add_css_class("nd-caption");
    sub_lbl.add_css_class("nd-user-content");
    sub_lbl.set_halign(gtk4::Align::Start);
    title_col.append(&title_lbl);
    title_col.append(&sub_lbl);
    head.append(&title_col);

    let status_badge = gtk4::Label::new(None);
    set_badge_state(
        &status_badge,
        BadgeKind::Neutral,
        tr(loc, "读取中…", "Loading..."),
    );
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
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .build();
    tv.add_css_class("nd-code-editor");
    tv.add_css_class("nd-user-content");
    scroll.set_child(Some(&tv));
    root.append(&scroll);

    // MenuButton can reuse an existing popover. Every map starts a fresh
    // bounded read. Unmapping discards both the text and any pending reply.
    let serial = Rc::new(Cell::new(0_u64));
    let fetch_logs: Rc<dyn Fn()> = {
        let serial = serial.clone();
        let context = context.clone();
        let target = target.clone();
        let buffer = tv.buffer().downgrade();
        let badge = status_badge.downgrade();
        let button = reload_btn.downgrade();
        Rc::new(move || {
            let (Some(buf), Some(status), Some(reload)) =
                (buffer.upgrade(), badge.upgrade(), button.upgrade())
            else {
                return;
            };
            let Some(ticket) = serial.get().checked_add(1) else {
                return;
            };
            serial.set(ticket);
            reload.set_sensitive(false);
            buf.set_text("");
            if !context.active() {
                set_badge_state(
                    &status,
                    BadgeKind::Neutral,
                    tr(loc, "已过期", "Out of date"),
                );
                buf.set_text(issue_message(ContainerIssue::Changed, loc));
                return;
            }
            set_badge_state(&status, BadgeKind::Neutral, tr(loc, "读取中…", "Loading…"));
            let typed = target.clone();
            let buf = buffer.clone();
            let status = badge.clone();
            let reload = button.clone();
            let serial = serial.clone();
            let generation = context.generation;
            let revision = context.revision.clone();
            context.coord.spawn_scoped(
                &context.runtime,
                async move {
                    let raw = read_container_logs(&typed, CONTAINER_LOG_TAIL_LINES).await?;
                    Ok::<_, ContainerIssue>(sanitize_container_logs_for_display(
                        &raw,
                        CONTAINER_LOG_TAIL_LINES,
                    ))
                },
                move |result| {
                    if ticket != serial.get() || !revision.valid(generation) {
                        return;
                    }
                    let (Some(buf), Some(status), Some(reload)) =
                        (buf.upgrade(), status.upgrade(), reload.upgrade())
                    else {
                        return;
                    };
                    reload.set_sensitive(true);
                    match result {
                        Ok((text, lines)) => {
                            let count = format!("{} {lines}", tr(loc, "行数", "Lines"));
                            set_badge_state(&status, BadgeKind::Ok, &count);
                            buf.set_text(if text.is_empty() {
                                tr(loc, "暂无可显示的日志。", "No log lines to display.")
                            } else {
                                &text
                            });
                        }
                        Err(issue) => {
                            set_badge_state(
                                &status,
                                BadgeKind::Err,
                                tr(loc, "读取失败", "Read failed"),
                            );
                            buf.set_text(issue_message(issue, loc));
                        }
                    }
                },
            );
        })
    };
    let on_map = fetch_logs.clone();
    popover.connect_map(move |_| on_map());
    reload_btn.connect_clicked(move |_| fetch_logs());
    let buffer = tv.buffer().downgrade();
    popover.connect_unmap(move |_| {
        serial.set(serial.get().saturating_add(1));
        if let Some(buf) = buffer.upgrade() {
            buf.set_text("");
        }
    });
    popover.set_child(Some(&root));
    popover
}

#[cfg(test)]
mod tests {
    use super::super::sanitize_single_line;
    use super::*;
    use niridesk_sys::{ContainerRuntime, ContainerState};

    fn sample(id: &str, name: &str) -> LiveContainerInfo {
        LiveContainerInfo {
            runtime: ContainerRuntime::Docker,
            id: id.into(),
            name: name.into(),
            image: "alpine".into(),
            status: "Up".into(),
            state: ContainerState::Running,
            state_raw: "running".into(),
            ports: String::new(),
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
        assert_eq!(
            format_short_container_id("\u{202E}\x07abcdef0123456789"),
            "abcdef012345"
        );
        assert_eq!(
            format_container_display_label(&sample("abcdef0123456789", "\u{202E}\x07")),
            "abcdef012345"
        );
        let cont = sample("\u{202E}abc", "\u{202E}web\napp");
        assert_eq!(format_container_display_label(&cont), "web app");
        assert_eq!(cont.id, "\u{202E}abc");
    }

    #[test]
    fn sanitize_logs_keeps_newlines_tabs_strips_bidi_ansi_and_bounds() {
        let raw = "\x1b[32mINFO\x1b[0m\t\u{202E}hello\r\nWARN\u{2066}x\u{2069}\x07\tworld\n";
        assert_eq!(
            sanitize_container_logs_for_display(raw, 80),
            ("INFO\thello\nWARNx\tworld".to_string(), 2)
        );
        assert_eq!(
            sanitize_container_logs_for_display(" \n\t\u{202E}\u{FEFF}\n", 80),
            (String::new(), 0)
        );
        let many = (0..120)
            .map(|i| format!("line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (tail, cnt) = sanitize_container_logs_for_display(&many, 80);
        assert_eq!(cnt, 80);
        assert!(tail.starts_with("line-40\n") && tail.ends_with("\nline-119"));
        let (single, scnt) =
            sanitize_container_logs_for_display(&"a".repeat(MAX_LOG_LINE_CHARS + 50), 80);
        assert_eq!(
            (scnt, single.chars().count(), single.ends_with('…')),
            (1, MAX_LOG_LINE_CHARS, true)
        );
        let huge = format!("{}\nLAST", "x".repeat(MAX_RAW_LOG_SCAN_BYTES + 1024));
        let (bounded, bcnt) = sanitize_container_logs_for_display(&huge, 80);
        assert_eq!((bounded, bcnt), ("LAST".to_string(), 1));
        assert_eq!(
            sanitize_container_logs_for_display("a\nb", 0),
            (String::new(), 0)
        );
        let many_long = (0..80)
            .map(|_| "z".repeat(MAX_LOG_LINE_CHARS))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            sanitize_container_logs_for_display(&many_long, 80).0.len() <= MAX_LOG_DISPLAY_BYTES
        );
    }
}
