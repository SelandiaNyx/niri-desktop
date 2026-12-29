//! Pure display/badge helpers, missing-backend `ufw` installer card, and empty rules inset for
//! `packages_security::firewall_ports::ports_rules_refresh`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::FirewallBackendKind;

use super::super::super::package_actions::{Source, install_button};
use super::super::super::shared::{AppControlShared, DomainSyncHooks};
use crate::domains::{DomainCoordinator, make_pill_button};
use crate::runtime::StudioRuntime;

/// Strip control and Unicode Bidi chars, collapse whitespace (including VT/FF/NEL) before control
/// filtering, and cap length with `'…'` on truncation via the canonical Studio sanitizer.
/// Never apply to raw identifiers passed back to Polkit mutation helpers.
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_rule_display_text;

pub(super) fn firewall_state_badge_spec(
    backend: FirewallBackendKind,
    active: bool,
    loc: UiLocale,
) -> (&'static str, Option<&'static str>) {
    if backend == FirewallBackendKind::None {
        (tr(loc, "不可用", "Unavailable"), None)
    } else if backend == FirewallBackendKind::Ufw {
        if active {
            (tr(loc, "配置开启", "Configured on"), None)
        } else {
            (tr(loc, "配置关闭", "Configured off"), None)
        }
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
            "firewalld 当前未运行，未发现已保存的规则。",
            "firewalld is inactive. No saved rules found.",
        )
    } else if backend == FirewallBackendKind::Firewalld {
        tr(
            loc,
            "此区域未保存端口或服务放行规则。",
            "This zone has no saved ports or services.",
        )
    } else if backend == FirewallBackendKind::Ufw && !active {
        tr(
            loc,
            "UFW 配置为关闭，未发现已保存的端口规则。",
            "UFW is configured off. No saved port rules found.",
        )
    } else {
        tr(
            loc,
            "当前暂未配置自定义端口规则。",
            "No custom port rules configured.",
        )
    }
}

pub(super) fn append_missing_backend_section(
    rules_w: &gtk4::Box,
    rt_c: &StudioRuntime,
    coord_c: &DomainCoordinator,
    shared_c: &AppControlShared,
    hooks_c: &DomainSyncHooks,
    loc: UiLocale,
) {
    let none_row = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    none_row.add_css_class("nd-inset");
    let none_lbl = gtk4::Label::new(Some(tr(
        loc,
        "未检测到防火墙。可安装 ufw，或在仓库中选择其他防火墙。安装后需单独启用。",
        "No firewall detected. Install ufw or find another firewall in the repositories. Enable it separately after installation.",
    )));
    none_lbl.add_css_class("nd-caption");
    none_lbl.set_halign(gtk4::Align::Start);
    none_lbl.set_wrap(true);
    none_lbl.set_xalign(0.0);
    none_row.append(&none_lbl);

    let act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let install_ufw_btn = install_button(
        "ufw",
        Source::Default,
        rt_c,
        coord_c,
        shared_c,
        hooks_c,
        loc,
    );
    install_ufw_btn.set_label(tr(loc, "安装 ufw", "Install ufw"));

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
