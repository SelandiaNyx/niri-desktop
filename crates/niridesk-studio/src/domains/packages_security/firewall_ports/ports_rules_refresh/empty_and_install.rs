//! Pure display/badge helpers, missing-backend `ufw` installer card, and empty rules inset for
//! `packages_security::firewall_ports::ports_rules_refresh`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{FirewallBackendKind, install_official_packages_via_polkit};

use super::super::super::shared::{
    AppControlShared, DomainSyncHooks, confirm_suggested_action, sync_after_package_mutation,
    toast_polkit_package_error,
};
use crate::domains::{DomainCoordinator, make_pill_button, set_pointer};
use crate::runtime::StudioRuntime;

fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip control and Unicode Bidi chars, collapse whitespace runs, and cap length for display.
/// Never apply to raw identifiers passed back to Polkit mutation helpers.
pub(super) fn sanitize_rule_display_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        // Collapse CR/LF/TAB and non-control Unicode whitespace BEFORE `is_control()` so line
        // breaks and tabs separate tokens while C0/C1 controls like `\x0B`/`\x0C`/`\u{0085}` are
        // stripped cleanly.
        if matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace()) {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn firewall_state_badge_spec(
    backend: FirewallBackendKind,
    active: bool,
    loc: UiLocale,
) -> (&'static str, Option<&'static str>) {
    if backend == FirewallBackendKind::None {
        (tr(loc, "不可用", "Unavailable"), None)
    } else if active {
        (tr(loc, "已启用", "Active"), Some("nd-badge-ok"))
    } else {
        (tr(loc, "未启用", "Inactive"), Some("nd-badge-warn"))
    }
}

pub(super) fn empty_rules_message(
    backend: FirewallBackendKind,
    active: bool,
    loc: UiLocale,
) -> &'static str {
    if backend == FirewallBackendKind::Firewalld && !active {
        tr(
            loc,
            "firewalld 服务当前未运行；启用防火墙后可在此读取并管理放行端口。",
            "firewalld is currently inactive; enable the host firewall above to inspect and manage open ports.",
        )
    } else if backend == FirewallBackendKind::Ufw && !active {
        tr(
            loc,
            "UFW 服务当前未启用；启用防火墙后即可应用并读取自定义端口规则。",
            "UFW is currently inactive; enable the host firewall above to enforce and inspect port rules.",
        )
    } else {
        tr(
            loc,
            "当前暂未配置自定义端口规则。",
            "No custom port rules configured.",
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append_missing_backend_section(
    rules_w: &gtk4::Box,
    refresh_btn_w: &glib::WeakRef<gtk4::Button>,
    rt_c: &StudioRuntime,
    coord_c: &DomainCoordinator,
    shared_c: &AppControlShared,
    hooks_c: &DomainSyncHooks,
    busy_slot: &Rc<Cell<bool>>,
    gen_slot: &Rc<Cell<u64>>,
    ref_all: &Rc<dyn Fn(bool)>,
    loc: UiLocale,
) {
    let none_row = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    none_row.add_css_class("nd-inset");
    let none_lbl = gtk4::Label::new(Some(tr(
        loc,
        "未检测到 UFW 或 firewalld 防火墙组件；可一键安装官方 ufw 软件包，或前往「仓库与滚更」搜索安装 ufw / firewalld。",
        "Neither UFW nor firewalld is installed; install the official ufw package via Polkit below, or open Repo Search to choose ufw or firewalld.",
    )));
    none_lbl.add_css_class("nd-caption");
    none_lbl.set_halign(gtk4::Align::Start);
    none_lbl.set_wrap(true);
    none_lbl.set_xalign(0.0);
    none_row.append(&none_lbl);

    let act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let install_ufw_btn = gtk4::Button::with_label(tr(loc, "一键安装 ufw", "Install ufw via Polkit"));
    install_ufw_btn.add_css_class("nd-action-primary");
    set_pointer(&install_ufw_btn);
    if rt_c.read_only_mode {
        install_ufw_btn.set_sensitive(false);
        install_ufw_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        let rt_i = rt_c.clone();
        let coord_i = coord_c.clone();
        let shared_i = shared_c.clone();
        let hooks_i = hooks_c.clone();
        let busy_i = Rc::clone(busy_slot);
        let gen_i = Rc::clone(gen_slot);
        let refresh_i = refresh_btn_w.clone();
        let ref_i = Rc::clone(ref_all);
        install_ufw_btn.connect_clicked(move |btn| {
            if rt_i.read_only_mode || busy_i.get() {
                return;
            }
            if shared_i.pkg_op_busy.get() {
                coord_i.toast(tr(
                    loc,
                    "当前已有软件包维护任务正在执行，请稍候完成。",
                    "Another package operation is already running; please wait.",
                ));
                return;
            }
            let btn_run = btn.downgrade();
            let rt_run = rt_i.clone();
            let coord_run = coord_i.clone();
            let shared_run = shared_i.clone();
            let hooks_run = hooks_i.clone();
            let busy_run = Rc::clone(&busy_i);
            let gen_run = Rc::clone(&gen_i);
            let refresh_run = refresh_i.clone();
            let ref_run = Rc::clone(&ref_i);
            confirm_suggested_action(
                Some(btn),
                tr(loc, "安装官方 ufw 防火墙？", "Install official ufw package?"),
                tr(
                    loc,
                    "将通过 Polkit 执行完整系统同步并安装官方 ufw 软件包（pacman -Syu --needed --noconfirm -- ufw，严格避免部分升级；待更新的系统软件包也可能一并升级）。",
                    "Requests Polkit authorization to run a full system sync and install ufw (pacman -Syu --needed --noconfirm -- ufw; pending system updates may upgrade alongside ufw to avoid partial upgrades).",
                ),
                tr(loc, "授权安装", "Install ufw"),
                move || {
                    if shared_run.pkg_op_busy.replace(true) {
                        return;
                    }
                    busy_run.set(true);
                    if let Some(rb) = refresh_run.upgrade() {
                        rb.set_sensitive(false);
                    }
                    if let Some(b) = btn_run.upgrade() {
                        b.set_sensitive(false);
                        b.set_label(tr(loc, "安装中…", "Installing…"));
                    }
                    let btn_done = btn_run.clone();
                    let rt_done = rt_run.clone();
                    let coord_done = coord_run.clone();
                    let shared_done = shared_run.clone();
                    let hooks_done = hooks_run.clone();
                    let busy_done = Rc::clone(&busy_run);
                    let gen_done = Rc::clone(&gen_run);
                    let refresh_done = refresh_run.clone();
                    let ref_done = Rc::clone(&ref_run);
                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let pkgs = vec!["ufw".to_string()];
                            install_official_packages_via_polkit(&pkgs).await
                        },
                        move |res| {
                            shared_done.pkg_op_busy.set(false);
                            busy_done.set(false);
                            gen_done.set(gen_done.get().wrapping_add(1));
                            if let Some(rb) = refresh_done.upgrade() {
                                rb.set_sensitive(true);
                            }
                            if let Some(b) = btn_done.upgrade() {
                                b.set_sensitive(true);
                                b.set_label(tr(loc, "一键安装 ufw", "Install ufw via Polkit"));
                            }
                            match res {
                                Ok(out) if out.success => {
                                    coord_done.toast(tr(
                                        loc,
                                        "已安装 ufw 防火墙，可在上方安全卡片一键启用。",
                                        "Installed ufw; enable it from the security card above.",
                                    ));
                                    sync_after_package_mutation(
                                        &rt_done,
                                        &coord_done,
                                        &shared_done,
                                        &hooks_done,
                                        loc,
                                        false,
                                    );
                                    ref_done(false);
                                }
                                Ok(out) => {
                                    let summary = sanitize_rule_display_text(&out.summary, 120);
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("安装 ufw 未成功：{summary}"),
                                        UiLocale::EnUs => format!("ufw install failed: {summary}"),
                                    };
                                    coord_done.toast(&msg);
                                }
                                Err(err) => toast_polkit_package_error(
                                    &coord_done,
                                    &err,
                                    "安装 ufw",
                                    "install ufw",
                                    loc,
                                ),
                            }
                        },
                    );
                },
            );
        });
    }

    let repo_jump_btn = make_pill_button(tr(loc, "前往仓库搜索", "Open Repo Search"), false);
    repo_jump_btn.set_tooltip_text(Some(tr(
        loc,
        "跳转到「仓库与滚更」搜索安装 ufw 或 firewalld",
        "Jump to Repo Search to install ufw or firewalld",
    )));
    {
        let coord_j = coord_c.clone();
        repo_jump_btn.connect_clicked(move |_| {
            coord_j.navigate_to(StudioTab::PackagesSecurity, "pkg-repo-search");
        });
    }

    act_row.append(&install_ufw_btn);
    act_row.append(&repo_jump_btn);
    none_row.append(&act_row);
    rules_w.append(&none_row);
}

pub(super) fn append_empty_rules_section(
    rules_w: &gtk4::Box,
    backend: FirewallBackendKind,
    active: bool,
    loc: UiLocale,
) {
    let empty_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    empty_row.add_css_class("nd-inset");
    let empty_lbl = gtk4::Label::new(Some(empty_rules_message(backend, active, loc)));
    empty_lbl.add_css_class("nd-caption");
    empty_lbl.set_halign(gtk4::Align::Start);
    empty_lbl.set_wrap(true);
    empty_lbl.set_xalign(0.0);
    empty_row.append(&empty_lbl);
    rules_w.append(&empty_row);
}
