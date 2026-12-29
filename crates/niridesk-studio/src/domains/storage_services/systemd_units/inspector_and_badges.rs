//! Shared formatters, enablement badge specs, and merged `systemctl cat` unit inspector dialog
//! for Domain 7 (`systemd_units` and sibling `timers_panel/`).
//!
//! - **What this file owns**: `format_unit_count_badge`, `format_duration_compact`,
//!   `format_boot_total_badge`, `enablement_badge_spec`, and `build_unit_inspector_button`.
//! - **Does NOT own**: Service row actions (`unit_rows.rs`), main cards (`units_card.rs`,
//!   `boot_profile.rs`), or Polkit unit mutation commands.
//! - **Safety boundaries**: Inspector dialog runs `inspect_systemd_unit_definition`
//!   asynchronously with monotonic sequence guards to ignore stale responses, captures `TextView`
//!   and `TextBuffer` weakly (`downgrade()`) to avoid GTK reference cycles, and applies canonical
//!   17-char Bidi/BOM/ZWSP + control sanitization on display text while keeping raw `unit` for RPCs.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::inspect_systemd_unit_definition;

use crate::domains::sanitize::{is_bidi_or_invisible_format, sanitize_single_line};
use crate::domains::{BadgeKind, DomainCoordinator, configure_ellipsize, make_pill_button};
use crate::runtime::StudioRuntime;

const MAX_UNIT_DISPLAY_CHARS: usize = 128;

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
        // Round to centiseconds in integer arithmetic first so values in 59_995–59_999ms
        // promote cleanly to the minutes branch (`1m 0.0s`) instead of formatting as `60.00s`.
        let centis = (ms / 10).saturating_add(u64::from((ms % 10) >= 5));
        if centis < 6_000 {
            let secs = centis / 100;
            let frac = centis % 100;
            return match locale {
                UiLocale::ZhCn => format!("{secs}.{frac:02}秒"),
                UiLocale::EnUs => format!("{secs}.{frac:02}s"),
            };
        }
    }
    // Round to deciseconds with saturating integer arithmetic (exact up to `u64::MAX`, no float
    // precision drift) so values in 119_950–119_999ms carry cleanly to `2m 0.0s`.
    let decis = (ms / 100).saturating_add(u64::from((ms % 100) >= 50));
    let mins = decis / 600;
    let rem_ds = decis % 600;
    let rem_secs = rem_ds / 10;
    let rem_frac = rem_ds % 10;
    match locale {
        UiLocale::ZhCn => format!("{mins}分 {rem_secs}.{rem_frac}秒"),
        UiLocale::EnUs => format!("{mins}m {rem_secs}.{rem_frac}s"),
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
        Some("enabled") => (
            BadgeKind::Accent,
            tr(locale, "已设自启", "Enabled"),
            true,
            None,
        ),
        Some("enabled-runtime") => (
            BadgeKind::Accent,
            tr(locale, "临时启用", "Temporary"),
            true,
            Some(tr(
                locale,
                "仅本次启动有效。保留临时设置，避免改写永久配置。",
                "Enabled only until restart. Persistent settings stay untouched.",
            )),
        ),
        Some("disabled") => (
            BadgeKind::Neutral,
            tr(locale, "未设自启", "Disabled"),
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
        Some("alias") => (
            BadgeKind::Neutral,
            tr(locale, "别名", "Alias"),
            false,
            Some(tr(
                locale,
                "请选择原始单元，避免误改同一服务的其他名称。",
                "Choose the original unit to avoid changing a different name.",
            )),
        ),
        Some("indirect") => (
            BadgeKind::Neutral,
            tr(locale, "关联启用", "Indirect"),
            false,
            Some(tr(
                locale,
                "此项由其他单元或实例启用。",
                "Another unit or instance controls activation.",
            )),
        ),
        Some("static" | "generated" | "transient") => (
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
            tr(locale, "未确认", "Unconfirmed"),
            false,
            Some(tr(
                locale,
                "操作前会单独核对此项的自启状态。",
                "Its exact startup setting will be checked before review.",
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

/// Shared unit definition inspector dialog (`systemctl [--user] cat`).
pub(in crate::domains::storage_services) fn build_unit_inspector_button(
    unit: &str,
    user_scope: bool,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    button_label: &str,
    locale: UiLocale,
) -> gtk4::Button {
    let mb = make_pill_button(button_label, false);
    mb.update_property(&[gtk4::accessible::Property::Description(tr(
        locale,
        "查看该单元的实际配置和补充文件",
        "Review the effective definition and additional files",
    ))]);
    let unit_owned = unit.to_owned();
    let rt_c = rt.clone();
    let coord_c = coord.clone();
    let pop_seq = Rc::new(Cell::new(0_u64));
    // Construct the text view only for the selected unit. AdwDialog shares
    // the main surface and also works from a nested application dialog.
    mb.connect_clicked(move |anchor| {
        if !anchor.is_mapped() {
            return;
        }
        let unit = unit_owned.as_str();
        let dialog = libadwaita::Dialog::builder()
            .title(tr(locale,"服务定义","Unit definition"))
            .content_width(620)
            .content_height(450)
            .build();
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    root.set_margin_top(10);
    root.set_margin_bottom(10);
    root.set_margin_start(10);
    root.set_margin_end(10);
    root.set_size_request(310, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let unit_display = sanitize_single_line(unit, MAX_UNIT_DISPLAY_CHARS);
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
        .min_content_width(290)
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
    code_scroll.set_vexpand(true);
    let toolbar = libadwaita::ToolbarView::new();
    toolbar.add_top_bar(&libadwaita::HeaderBar::new());
    toolbar.set_content(Some(&root));
    dialog.set_child(Some(&toolbar));
    let closed = pop_seq.clone();
    let tv_w = tv.downgrade();
    dialog.connect_closed(move |_| {
        closed.set(closed.get().wrapping_add(1));
        if let Some(tv) = tv_w.upgrade() {
            tv.buffer().set_text("");
        }
    });
    dialog.present(Some(anchor));
    crate::i18n_helpers::localize_gtk_stock_chrome(dialog.upcast_ref::<gtk4::Widget>(), locale);
        let seq = pop_seq.get().wrapping_add(1);
        pop_seq.set(seq);
        let seq_check = Rc::clone(&pop_seq);
        let buf = tv.buffer();
        let u = unit_owned.clone();
        let buf_done_w = buf.downgrade();
        coord_c.spawn_scoped(
            &rt_c,
            async move {
                inspect_systemd_unit_definition(&u, user_scope).await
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
                        let mut clean = sanitize_multiline_text(&content);
                        if let Some(prefix)=clean.strip_suffix("\n... [truncated at 32 KiB]") {
                            clean=format!("{prefix}\n{}",tr(locale,"… 仅显示前 32 KiB 内容","… Showing the first 32 KiB"));
                        }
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
                    Err(_) => buf_done.set_text(tr(
                        locale,
                        "无法读取此单元的定义。请刷新列表，确认单元仍存在且有读取权限。",
                        "Cannot read this definition. Refresh the list and check whether the unit still exists and is readable.",
                    )),
                }
            },
        );
    });

    mb
}
