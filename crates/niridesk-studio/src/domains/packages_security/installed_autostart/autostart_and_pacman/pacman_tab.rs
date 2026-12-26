//! Installed Arch packages browser tab renderer for
//! `packages_security::installed_autostart::autostart_and_pacman`.
//!
//! - **Owns**: Filtering/sorting display of installed Arch packages (`Explicit`, `Foreign`,
//!   `Orphans`, `AllPackages`), origin/size badges, and safe interactive-terminal uninstall via
//!   `pacman -Rn --`.
//! - **Does NOT own**: XDG Autostart rows (`autostart_tab.rs`), pure filtering and Bidi
//!   sanitization helpers (`helpers.rs`), or the card shell (`browser_card.rs`).
//! - **Safety & degradation**: Disables uninstall in `rt.read_only_mode` and for
//!   `is_protected_core_package` targets; sanitizes untrusted package metadata for labels,
//!   tooltips, and confirmation dialogs while passing the raw package name to validation and
//!   `build_terminal_uninstall_command`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{build_terminal_uninstall_command, is_protected_core_package};

use super::super::super::shared::{
    AppControlShared, BrowserRenderState, DomainSyncHooks, PKG_BROWSER_DEFAULT_LIMIT,
    PkgBrowserTab, spawn_terminal_command_with_refresh,
};
use super::super::helpers::format_browser_summary;
use super::helpers::{
    MAX_PKG_DESC_CHARS, MAX_PKG_NAME_CHARS, MAX_PKG_VERSION_CHARS, filter_and_sort_packages,
    package_origin_badge_spec, package_tooltip, sanitize_display_text,
};
use crate::domains::{
    DomainCoordinator, app_icon_widget, build_list, confirm_destructive, configure_ellipsize,
    make_pill_button,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

// Single internal call site (`browser_card.rs`); mirrors the sibling tab builder signature with 10 direct handles.
#[allow(clippy::too_many_arguments)]
pub(in crate::domains::packages_security::installed_autostart) fn populate_arch_packages_tab(
    container: &gtk4::Box,
    count_badge: &gtk4::Label,
    summary_lbl: &gtk4::Label,
    expand_btn: &gtk4::Button,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    state: &BrowserRenderState<'_>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    let installed_packages = shared.installed_pkgs.borrow();
    let app_index = shared.app_index.borrow();

    let matched = filter_and_sort_packages(&installed_packages, state.tab, state.sort, state.query);
    let total = matched.len();
    let display_cap = if state.show_all || !state.query.is_empty() {
        total
    } else {
        total.min(PKG_BROWSER_DEFAULT_LIMIT)
    };

    count_badge.set_text(&match locale {
        UiLocale::ZhCn => format!("{total} 个包"),
        UiLocale::EnUs => format!("{total} Pkgs"),
    });
    summary_lbl.set_text(&format_browser_summary(
        display_cap,
        total,
        installed_packages.len(),
        false,
        locale,
    ));
    expand_btn.set_visible(display_cap < total);

    if matched.is_empty() {
        let empty_msg = if state.tab == PkgBrowserTab::Orphans && state.query.is_empty() {
            tr(
                locale,
                "当前系统没有孤立依赖包，非常干净。",
                "No orphan packages detected; your system is clean.",
            )
        } else {
            tr(
                locale,
                "未找到匹配的已安装软件包。",
                "No matching installed packages found.",
            )
        };
        let empty = gtk4::Label::new(Some(empty_msg));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let pkgs_list = build_list();
    for (_, pkg) in matched.into_iter().take(display_cap) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let resolved_icon = app_index.resolve_icon_for_package(&pkg.name);
        let icon_w = app_icon_widget(Some(&resolved_icon), "package-x-generic-symbolic", 22);
        row.append(&icon_w);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        col.add_css_class("nd-user-content");
        col.set_hexpand(true);

        let display_name = sanitize_display_text(&pkg.name, MAX_PKG_NAME_CHARS);
        let display_ver = sanitize_display_text(&pkg.version, MAX_PKG_VERSION_CHARS);
        let display_desc = sanitize_display_text(&pkg.description, MAX_PKG_DESC_CHARS);

        let head_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let name_lbl = gtk4::Label::new(Some(&display_name));
        name_lbl.add_css_class("nd-row-title");
        name_lbl.add_css_class("nd-user-content");
        name_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&name_lbl, 34);

        let ver_lbl = gtk4::Label::new(Some(&display_ver));
        ver_lbl.add_css_class("nd-caption");
        ver_lbl.add_css_class("nd-tabular");
        ver_lbl.add_css_class("nd-user-content");
        ver_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&ver_lbl, 22);

        head_line.append(&name_lbl);
        head_line.append(&ver_lbl);
        col.append(&head_line);

        if !display_desc.is_empty() {
            let desc_lbl = gtk4::Label::new(Some(&display_desc));
            desc_lbl.add_css_class("nd-caption");
            desc_lbl.add_css_class("nd-user-content");
            desc_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&desc_lbl, 66);
            col.append(&desc_lbl);
        }

        let tip = package_tooltip(pkg);
        col.set_tooltip_text(Some(&tip));
        row.append(&col);

        let (badge_txt, badge_cls) = package_origin_badge_spec(pkg, locale);
        let origin_badge = gtk4::Label::new(Some(badge_txt));
        origin_badge.add_css_class("nd-badge");
        if let Some(cls) = badge_cls {
            origin_badge.add_css_class(cls);
        }
        row.append(&origin_badge);

        if pkg.installed_size_bytes > 0 {
            let sz_txt = format_bytes_compact(pkg.installed_size_bytes);
            let sz_badge = gtk4::Label::new(Some(&sz_txt));
            sz_badge.add_css_class("nd-badge");
            sz_badge.add_css_class("nd-tabular");
            row.append(&sz_badge);
        }

        let protected = is_protected_core_package(&pkg.name);
        let uninstall_btn = make_pill_button(tr(locale, "卸载", "Uninstall"), false);
        if rt.read_only_mode {
            uninstall_btn.set_sensitive(false);
            uninstall_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else if protected {
            uninstall_btn.set_sensitive(false);
            uninstall_btn.set_tooltip_text(Some(tr(
                locale,
                "核心系统软件包已受保护，不可在此卸载。",
                "Protected core system package cannot be uninstalled here.",
            )));
        } else {
            uninstall_btn.set_tooltip_text(Some(tr(
                locale,
                "在交互式终端中安全卸载此软件包",
                "Safely remove this package in an interactive terminal via pacman -Rn",
            )));
        }

        // Keep raw package name for protection check and terminal command while displaying
        // the sanitized name in confirmation headings/body text.
        let pkg_owned = pkg.name.clone();
        let pkg_disp = display_name;
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        uninstall_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            if is_protected_core_package(&pkg_owned) {
                coord_c.toast(tr(
                    locale,
                    "核心系统软件包已受保护，禁止在此卸载。",
                    "Protected core system package cannot be uninstalled here.",
                ));
                return;
            }
            let heading = match locale {
                UiLocale::ZhCn => format!("在终端安全卸载 {pkg_disp}？"),
                UiLocale::EnUs => format!("Uninstall {pkg_disp} in terminal?"),
            };
            let body = match locale {
                UiLocale::ZhCn => format!(
                    "将打开外部终端安全卸载 {pkg_disp}（运行 sudo pacman -Rn -- {pkg_disp}，不会自动级联删除其他软件依赖），请在终端内核对后输入密码确认。"
                ),
                UiLocale::EnUs => format!(
                    "Opens an interactive terminal running sudo pacman -Rn -- {pkg_disp} so you can review and confirm removal safely."
                ),
            };
            let pkg_run = pkg_owned.clone();
            let rt_run = rt_c.clone();
            let coord_run = coord_c.clone();
            let shared_run = shared_c.clone();
            let hooks_run = hooks_c.clone();
            confirm_destructive(
                Some(btn),
                &heading,
                &body,
                tr(locale, "打开终端卸载", "Open Terminal"),
                move || {
                    spawn_terminal_command_with_refresh(
                        build_terminal_uninstall_command(&[pkg_run.as_str()]),
                        tr(
                            locale,
                            "已启动终端卸载会话，请在终端内确认操作。",
                            "Launched interactive terminal uninstall session.",
                        ),
                        tr(
                            locale,
                            "启动终端卸载失败",
                            "Failed launching terminal uninstaller",
                        ),
                        tr(
                            locale,
                            "未检测到可用终端模拟器或软件包名称非法。",
                            "No supported terminal emulator found or invalid package name.",
                        ),
                        None,
                        &rt_run,
                        &coord_run,
                        &shared_run,
                        &hooks_run,
                        locale,
                    );
                },
            );
        });
        row.append(&uninstall_btn);
        pkgs_list.append(&row);
    }
    container.append(&pkgs_list);
}
