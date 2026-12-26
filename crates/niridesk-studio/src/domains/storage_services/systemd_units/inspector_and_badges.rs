//! Shared formatters, enablement badge specs, and merged `systemctl cat` unit inspector popover
//! for Domain 7 (`systemd_units` and sibling `timers_panel/`).
//!
//! - **What this file owns**: `format_unit_count_badge`, `format_duration_compact`,
//!   `format_boot_total_badge`, `enablement_badge_spec`, and `build_unit_inspector_button`.
//! - **Does NOT own**: Service row actions (`unit_rows.rs`), main cards (`units_card.rs`,
//!   `boot_profile.rs`), or Polkit unit mutation commands.
//! - **Safety boundaries**: Inspector popover runs `inspect_systemd_unit_definition`
//!   asynchronously with monotonic sequence guards to ignore stale responses, captures `TextView`
//!   and `TextBuffer` weakly (`downgrade()`) to avoid GTK reference cycles, and applies canonical
//!   17-char Bidi/BOM/ZWSP + control sanitization on display text while keeping raw `unit` for RPCs.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::inspect_systemd_unit_definition;

use crate::domains::{BadgeKind, DomainCoordinator, configure_ellipsize, set_pointer};
use crate::runtime::StudioRuntime;

const MAX_UNIT_DISPLAY_CHARS: usize = 128;
const MAX_ERROR_DISPLAY_CHARS: usize = 160;

/// Canonical 17-character set of Unicode Bidi controls, word joiner, zero-width marks, and BOM.
const fn is_bidi_or_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted single-line display text (unit names, backend errors).
/// Collapses whitespace before `is_control()` so line breaks separate tokens instead of fusing them.
fn sanitize_single_line_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let (mut len, mut pending_space, mut truncated) = (0_usize, false, false);
    for ch in raw.chars() {
        if ch.is_whitespace() {
            pending_space |= !out.is_empty();
        } else if !ch.is_control() && !is_bidi_or_invisible_format(ch) {
            if len.saturating_add(usize::from(pending_space) + 1) > max_chars {
                truncated = true;
                break;
            }
            if std::mem::take(&mut pending_space) {
                out.push(' ');
                len += 1;
            }
            out.push(ch);
            len += 1;
        }
    }
    if truncated {
        while len >= max_chars && out.pop().is_some() {
            len -= 1;
        }
        out.truncate(out.trim_end().len());
        out.push('…');
    }
    out
}

/// Sanitize untrusted multi-line unit file contents (`systemctl cat`) for `GtkTextView`:
/// normalizes CRLF/CR/Unicode line separators to `\n`, preserves `\t`, and strips all other
/// control characters plus canonical 17-char Bidi/BOM/ZWSP format characters.
fn sanitize_multiline_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_cr = false;
    for ch in raw.chars() {
        if ch == '\r' {
            out.push('\n');
            prev_cr = true;
            continue;
        }
        if ch == '\n' && prev_cr {
            prev_cr = false;
            continue;
        }
        prev_cr = false;
        if ch == '\n' || ch == '\t' {
            out.push(ch);
        } else if ch == '\u{0085}' || ch == '\u{2028}' || ch == '\u{2029}' {
            out.push('\n');
        } else if !ch.is_control() && !is_bidi_or_invisible_format(ch) {
            out.push(ch);
        }
    }
    out
}

pub(super) fn format_unit_count_badge(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("{count} 项服务"),
        UiLocale::EnUs => format!("{count} Units"),
    }
}

pub(super) fn format_duration_compact(ms: u64, locale: UiLocale) -> String {
    if ms < 1_000 {
        return match locale {
            UiLocale::ZhCn => format!("{ms}毫秒"),
            UiLocale::EnUs => format!("{ms}ms"),
        };
    }
    if ms < 60_000 {
        let secs = ms as f64 / 1000.0;
        return match locale {
            UiLocale::ZhCn => format!("{secs:.2}秒"),
            UiLocale::EnUs => format!("{secs:.2}s"),
        };
    }
    let mins = ms / 60_000;
    let rem_s = (ms % 60_000) as f64 / 1000.0;
    match locale {
        UiLocale::ZhCn => format!("{mins}分 {rem_s:.1}秒"),
        UiLocale::EnUs => format!("{mins}m {rem_s:.1}s"),
    }
}

pub(super) fn format_boot_total_badge(total_ms: Option<u64>, locale: UiLocale) -> String {
    match (total_ms, locale) {
        (Some(ms), UiLocale::ZhCn) => format!("总计 {}", format_duration_compact(ms, locale)),
        (Some(ms), UiLocale::EnUs) => format!("Total {}", format_duration_compact(ms, locale)),
        (None, UiLocale::ZhCn) => "分析完成".to_string(),
        (None, UiLocale::EnUs) => "Ready".to_string(),
    }
}

/// Shared systemd unit enablement badge & toggle-guard helper (`systemd_units` & `timers_panel.rs`).
pub(in crate::domains::storage_services) fn enablement_badge_spec(
    state: Option<&str>,
    enablement_loaded: bool,
    locale: UiLocale,
) -> (BadgeKind, &'static str, bool, Option<&'static str>) {
    match state {
        Some("enabled" | "enabled-runtime") => (
            BadgeKind::Accent,
            tr(locale, "开机自启", "Enabled"),
            true,
            None,
        ),
        Some("disabled") => (
            BadgeKind::Neutral,
            tr(locale, "已禁用", "Disabled"),
            false,
            None,
        ),
        Some("masked" | "masked-runtime") => (
            BadgeKind::Err,
            tr(locale, "已屏蔽", "Masked"),
            false,
            Some(tr(
                locale,
                "该单元已被屏蔽，暂不支持直接切换开机自启。",
                "This unit is masked and cannot be toggled directly.",
            )),
        ),
        Some("static" | "indirect" | "generated" | "transient" | "alias") => (
            BadgeKind::Neutral,
            tr(locale, "静态", "Static"),
            false,
            Some(tr(
                locale,
                "静态或动态生成单元由系统依赖按需拉起，无需手动设置开机自启。",
                "Static or generated units are activated by dependencies and cannot be toggled.",
            )),
        ),
        Some("unknown") => (
            BadgeKind::Neutral,
            tr(locale, "未知", "Unknown"),
            false,
            Some(tr(
                locale,
                "未能确认该单元的开机自启状态，暂不支持直接切换。",
                "Boot enablement state could not be determined for this unit.",
            )),
        ),
        Some(_) => (
            BadgeKind::Neutral,
            tr(locale, "其他", "Other"),
            false,
            Some(tr(
                locale,
                "该单元当前处于特殊安装状态，不支持在此切换开机自启。",
                "This unit has a special install state and cannot be toggled here.",
            )),
        ),
        None if enablement_loaded => (
            BadgeKind::Neutral,
            tr(locale, "静态", "Static"),
            false,
            Some(tr(
                locale,
                "动态或临时运行单元无独立启用配置。",
                "Transient or dynamic units have no standalone enablement file.",
            )),
        ),
        None => (
            BadgeKind::Neutral,
            tr(locale, "检测中", "Checking"),
            false,
            Some(tr(
                locale,
                "正在读取服务开机自启状态…",
                "Loading unit boot enablement state...",
            )),
        ),
    }
}

/// Shared unit definition inspector popover (`systemctl [--user] cat`).
pub(in crate::domains::storage_services) fn build_unit_inspector_button(
    unit: &str,
    user_scope: bool,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    button_label: &str,
    locale: UiLocale,
) -> gtk4::MenuButton {
    let mb = gtk4::MenuButton::builder().label(button_label).build();
    mb.add_css_class("nd-cpu-menu");
    mb.set_tooltip_text(Some(tr(
        locale,
        "查看该单元的完整配置定义与覆写片段",
        "Inspect merged unit file definition and drop-in overrides",
    )));
    set_pointer(&mb);

    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    root.set_margin_top(10);
    root.set_margin_bottom(10);
    root.set_margin_start(10);
    root.set_margin_end(10);
    root.set_size_request(420, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let unit_display = sanitize_single_line_text(unit, MAX_UNIT_DISPLAY_CHARS);
    let u_lbl = gtk4::Label::new(Some(&unit_display));
    u_lbl.add_css_class("nd-nav-title");
    u_lbl.add_css_class("nd-user-content");
    u_lbl.set_halign(gtk4::Align::Start);
    u_lbl.set_hexpand(true);
    configure_ellipsize(&u_lbl, 44);

    let scope_badge = gtk4::Label::new(Some(if user_scope {
        tr(locale, "用户会话", "User Scope")
    } else {
        tr(locale, "系统级", "System Scope")
    }));
    scope_badge.add_css_class("nd-badge");
    scope_badge.add_css_class("nd-badge-accent");
    head.append(&u_lbl);
    head.append(&scope_badge);
    root.append(&head);

    let code_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_width(400)
        .min_content_height(240)
        .max_content_height(380)
        .build();
    code_scroll.add_css_class("nd-code-scroll");

    let tv = gtk4::TextView::builder()
        .editable(false)
        .monospace(true)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .build();
    tv.add_css_class("nd-code-editor");
    tv.add_css_class("nd-user-content");
    tv.buffer().set_text(tr(
        locale,
        "正在读取单元定义文件…",
        "Loading unit definition...",
    ));
    code_scroll.set_child(Some(&tv));
    root.append(&code_scroll);
    popover.set_child(Some(&root));
    mb.set_popover(Some(&popover));

    let unit_owned = unit.to_string();
    let rt_c = rt.clone();
    let coord_c = coord.clone();
    let tv_w = tv.downgrade();
    let pop_seq = Rc::new(Cell::new(0_u64));
    popover.connect_visible_notify(move |pop| {
        if !pop.is_visible() {
            return;
        }
        let Some(tv) = tv_w.upgrade() else {
            return;
        };
        let seq = pop_seq.get().wrapping_add(1);
        pop_seq.set(seq);
        let seq_check = Rc::clone(&pop_seq);
        let buf = tv.buffer();
        buf.set_text(tr(
            locale,
            "正在读取单元定义文件…",
            "Loading unit definition...",
        ));
        let u = unit_owned.clone();
        let buf_done_w = buf.downgrade();
        coord_c.spawn_scoped(
            &rt_c,
            async move {
                inspect_systemd_unit_definition(&u, user_scope)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |res| {
                if seq_check.get() != seq {
                    return;
                }
                let Some(buf_done) = buf_done_w.upgrade() else {
                    return;
                };
                match res {
                    Ok(content) => {
                        let clean = sanitize_multiline_text(&content);
                        if !clean.trim().is_empty() {
                            buf_done.set_text(&clean);
                        } else {
                            buf_done.set_text(tr(
                                locale,
                                "未找到该单元的配置文件内容。",
                                "No unit definition content found.",
                            ));
                        }
                    }
                    Err(err) => {
                        let clean_err = sanitize_single_line_text(&err, MAX_ERROR_DISPLAY_CHARS);
                        let err_msg = if clean_err.is_empty() {
                            tr(locale, "未知错误", "Unknown error")
                        } else {
                            clean_err.as_str()
                        };
                        buf_done.set_text(&match locale {
                            UiLocale::ZhCn => format!("无法读取单元定义：{err_msg}"),
                            UiLocale::EnUs => format!("Failed reading unit definition: {err_msg}"),
                        });
                    }
                }
            },
        );
    });

    mb
}
