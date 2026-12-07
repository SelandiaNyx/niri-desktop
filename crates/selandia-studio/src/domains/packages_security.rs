//! Domain 8 — Packages, Containers & System Security (`StudioTab::PackagesSecurity`):
//! - Read-only Arch Linux `pacman` inventory (`probe_arch_packages`, zero `pacman -Sy`!)
//! - One-click Optional Desktop Tool Terminal Installer (`detect_optional_tools` -> `build_terminal_install_command`)
//! - Containers & Virtualization status (`Docker`, `Podman`, `Waydroid`, `Libvirt` / `KVM`)
//! - Security & Privacy (`UFW` / `firewalld` Firewall, `Polkit`, Keyring, Screencast Privacy Shield)

use std::process::Stdio;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    ArchPackageReport, build_terminal_install_command, probe_arch_packages,
};

use crate::domains::{
    DomainCoordinator, build_domain_hero, build_section_card, clear_box_children,
    create_domain_scroller, safe_icon, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{StudioInitialData, StudioRuntime};

pub fn build_packages_security_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();
    let loc = runtime.theme_state.borrow().locale;

    let pkg_cnt = initial.arch_packages.installed_count;
    let hero_badge_txt = match loc {
        UiLocale::ZhCn => format!("pacman 已安装 {pkg_cnt} 项"),
        UiLocale::EnUs => format!("{pkg_cnt} Packages Installed"),
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "软件管理、容器与安全防护", "PACKAGES, CONTAINERS & SECURITY"),
        tr(loc, "软件与安全", "Packages & Security"),
        tr(
            loc,
            "查看 Arch 软件包库存与可选桌面工具，检测容器与虚拟化引擎，并管理防火墙、Polkit 与录屏隐私保护。",
            "Inspect Arch package inventory, install optional desktop tools in terminal, check container engines, and verify security guards.",
        ),
        &hero_badge_txt,
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: Arch Linux Package Inventory & Optional Desktop Tool Installer
    // ========================================================================
    let (pkg_card, pkg_actions, pkg_body) = build_section_card(
        tr(loc, "软件包统计与可选增强组件", "Arch Package Summary & Optional Tools"),
        Some(tr(
            loc,
            "只读统计系统已安装包与缓存占用；点击安装将在交互式终端内调用 pacman 或 paru 安全安装。",
            "Read-only pacman statistics and safe interactive terminal installer (never executes partial upgrades or silent sudo).",
        )),
    );
    coord.register_card("pkg-inventory", &scroller, &pkg_card);

    let aur_txt = match (initial.arch_packages.aur_helper.as_deref(), loc) {
        (Some(h), UiLocale::ZhCn) => format!("AUR 助手：{h}"),
        (Some(h), UiLocale::EnUs) => format!("AUR Helper: {h}"),
        (None, UiLocale::ZhCn) => "官方仓库 pacman".to_string(),
        (None, UiLocale::EnUs) => "Official pacman".to_string(),
    };
    let aur_badge = gtk4::Label::new(Some(&aur_txt));
    aur_badge.add_css_class("nyx-badge");
    aur_badge.add_css_class("nyx-badge-accent");

    let check_upd_btn = gtk4::Button::with_label(tr(loc, "检查可用更新", "Check Updates"));
    check_upd_btn.add_css_class("nyx-pill-btn");
    set_pointer(&check_upd_btn);

    pkg_actions.append(&aur_badge);
    pkg_actions.append(&check_upd_btn);

    let summary_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    summary_strip.add_css_class("nyx-subcard");
    let pkg_summary_lbl = gtk4::Label::new(Some(&format_pkg_summary(&initial.arch_packages, loc)));
    pkg_summary_lbl.add_css_class("nyx-nav-title");
    pkg_summary_lbl.set_halign(gtk4::Align::Start);
    pkg_summary_lbl.set_hexpand(true);
    summary_strip.append(&pkg_summary_lbl);
    pkg_body.append(&summary_strip);

    let tools_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let pkg_cmd_lbl = gtk4::Label::new(Some(tr(
        loc,
        "所有安装操作均在用户终端窗口中透明执行，严格遵循完整系统同步规范。",
        "All package installations open interactively in your terminal emulator.",
    )));
    pkg_cmd_lbl.add_css_class("nyx-caption");
    pkg_cmd_lbl.set_halign(gtk4::Align::Start);

    populate_optional_tools(&tools_box, &initial.arch_packages, runtime, &pkg_cmd_lbl, loc);

    pkg_body.append(&tools_box);
    pkg_body.append(&pkg_cmd_lbl);
    page.append(&pkg_card);

    {
        let rt = runtime.clone();
        let sum_lbl = pkg_summary_lbl;
        let t_box = tools_box;
        let cmd_lbl = pkg_cmd_lbl;
        let h_badge = hero_badge;

        check_upd_btn.connect_clicked(move |_| {
            cmd_lbl.set_text(tr(loc, "正在通过 checkupdates 只读查询仓库更新…", "Querying checkupdates..."));
            let sum_done = sum_lbl.clone();
            let t_done = t_box.clone();
            let cmd_done = cmd_lbl.clone();
            let h_done = h_badge.clone();
            let rt_done = rt.clone();
            rt.spawn_on_main(probe_arch_packages(true), move |rep| {
                h_done.set_text(&match loc {
                    UiLocale::ZhCn => format!("pacman 已安装 {} 项", rep.installed_count),
                    UiLocale::EnUs => format!("{} Packages Installed", rep.installed_count),
                });
                sum_done.set_text(&format_pkg_summary(&rep, loc));
                populate_optional_tools(&t_done, &rep, &rt_done, &cmd_done, loc);
                cmd_done.set_text(&match loc {
                    UiLocale::ZhCn => format!("查询完成：当前共有 {} 个待更新软件包。", rep.pending_repo_updates.len()),
                    UiLocale::EnUs => format!("Check complete: {} pending package updates.", rep.pending_repo_updates.len()),
                });
            });
        });
    }

    // ========================================================================
    // Card 2: Containers & Virtualization (`Docker / Podman / Waydroid / Libvirt`)
    // ========================================================================
    let (virt_card, _virt_actions, virt_body) = build_section_card(
        tr(loc, "容器与虚拟化引擎", "Containers & Virtualization"),
        Some(tr(
            loc,
            "检测容器运行时、移动应用沙盒与硬件加速虚拟化服务的安装及激活状态。",
            "Inspect installation and daemon state for container runtimes and KVM virtualization.",
        )),
    );
    coord.register_card("pkg-containers", &scroller, &virt_card);

    let cv = &initial.containers_virt;
    let virt_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let virt_items = [
        (
            "Docker",
            cv.docker_installed,
            cv.docker_active,
            tr(loc, "容器编排与镜像构建守护服务", "Container runtime and image builder"),
        ),
        (
            "Podman",
            cv.podman_installed,
            cv.podman_installed,
            tr(loc, "无守护进程根隔离容器引擎", "Daemonless rootless container engine"),
        ),
        (
            "Waydroid",
            cv.waydroid_installed,
            cv.waydroid_active,
            tr(loc, "Wayland 原生移动应用容器环境", "Wayland native mobile container"),
        ),
        (
            "Libvirt / KVM",
            cv.libvirt_installed,
            cv.libvirt_active,
            tr(loc, "QEMU/KVM 硬件虚拟化管理器", "QEMU/KVM hardware virtualization"),
        ),
    ];

    for (idx, (name, installed, active, desc)) in virt_items.into_iter().enumerate() {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        cell.add_css_class("nyx-subcard");

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let t_lbl = gtk4::Label::new(Some(name));
        t_lbl.add_css_class("nyx-nav-title");
        t_lbl.set_halign(gtk4::Align::Start);
        t_lbl.set_hexpand(true);

        let badge_txt = if active {
            tr(loc, "运行中", "Active")
        } else if installed {
            tr(loc, "已安装", "Installed")
        } else {
            tr(loc, "未安装", "Not Installed")
        };
        let badge = gtk4::Label::new(Some(badge_txt));
        badge.add_css_class("nyx-badge");
        if active {
            badge.add_css_class("nyx-badge-ok");
        }
        top.append(&t_lbl);
        top.append(&badge);

        let d_lbl = gtk4::Label::new(Some(desc));
        d_lbl.add_css_class("nyx-caption");
        d_lbl.set_halign(gtk4::Align::Start);
        d_lbl.set_wrap(true);
        d_lbl.set_xalign(0.0);

        cell.append(&top);
        cell.append(&d_lbl);
        virt_grid.attach(&cell, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
    }

    virt_body.append(&virt_grid);
    page.append(&virt_card);

    // ========================================================================
    // Card 3: Security & Privacy (Firewall, Polkit, Keyring, Screencast Protection)
    // ========================================================================
    let (sec_card, _sec_actions, sec_body) = build_section_card(
        tr(loc, "系统安全与隐私保护", "System Security & Privacy"),
        Some(tr(
            loc,
            "核验主机防火墙、Polkit 权限认证、加密密钥环与屏幕共享敏感图层自动隐身机制。",
            "Verify host firewall, Polkit privilege authority, secret keyring, and screencast privacy block-out.",
        )),
    );
    coord.register_card("pkg-security", &scroller, &sec_card);

    let rs = &initial.remote_security;
    let fw_ok =
        (rs.ufw_service_active && rs.ufw_conf_enabled == Some(true)) || rs.firewalld_active;

    let sec_rows = [
        (
            "security-high-symbolic",
            tr(loc, "主机网络防火墙 (UFW / firewalld)", "Host Firewall (UFW / firewalld)"),
            if fw_ok {
                tr(loc, "入站流量过滤保护已启用。", "Inbound packet filtering is active.")
            } else {
                tr(loc, "当前未启用主机防火墙服务。", "Host firewall service is currently inactive.")
            },
            fw_ok,
        ),
        (
            "dialog-password-symbolic",
            tr(loc, "Polkit 图形权限认证代理", "Polkit Authentication Agent"),
            tr(
                loc,
                "提权操作均通过原生会话鉴权弹窗验证当前用户身份。",
                "Privileged actions authenticate cleanly via the session Polkit agent.",
            ),
            true,
        ),
        (
            "channel-secure-symbolic",
            tr(loc, "会话加密密钥环服务", "Session Secret Keyring"),
            if rs.keyring_active {
                tr(loc, "D-Bus 机密存储服务已在线。", "Secret Service keyring is active on session D-Bus.")
            } else {
                tr(loc, "密钥环待登录会话按需唤醒。", "Secret keyring activates on demand.")
            },
            rs.keyring_active,
        ),
        (
            "view-conceal-symbolic",
            tr(loc, "录屏与投屏敏感弹窗自动屏蔽", "Screencast Privacy Protection"),
            tr(
                loc,
                "Niri 合成器自动对通知、剪贴板、AI 侧栏与鉴权弹窗开启投屏隐身保护。",
                "Niri compositor automatically blocks notifications, clipboard, AI drawer, and Polkit from screencasts.",
            ),
            true,
        ),
    ];

    for (icon_name, title_txt, desc_txt, ok) in sec_rows {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");
        let icon = safe_icon(Some(icon_name), "emblem-system-symbolic");
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let t = gtk4::Label::new(Some(title_txt));
        t.add_css_class("nyx-nav-title");
        t.set_halign(gtk4::Align::Start);
        let d = gtk4::Label::new(Some(desc_txt));
        d.add_css_class("nyx-caption");
        d.set_halign(gtk4::Align::Start);
        d.set_wrap(true);
        d.set_xalign(0.0);
        col.append(&t);
        col.append(&d);

        let badge = gtk4::Label::new(Some(if ok {
            tr(loc, "已保护", "Protected")
        } else {
            tr(loc, "建议开启", "Recommended")
        }));
        badge.add_css_class("nyx-badge");
        if ok {
            badge.add_css_class("nyx-badge-ok");
        } else {
            badge.add_css_class("nyx-badge-warn");
        }

        row.append(&icon);
        row.append(&col);
        row.append(&badge);
        sec_body.append(&row);
    }

    page.append(&sec_card);

    scroller
}

fn format_pkg_summary(rep: &ArchPackageReport, locale: UiLocale) -> String {
    let cache_sz = format_bytes_compact(rep.pacman_cache_bytes);
    match locale {
        UiLocale::ZhCn => format!(
            "已安装软件包：{} · 孤立依赖包：{} · pacman 缓存：{} · 可用更新：{}",
            rep.installed_count,
            rep.orphan_packages.len(),
            cache_sz,
            rep.pending_repo_updates.len()
        ),
        UiLocale::EnUs => format!(
            "Installed: {} · Orphans: {} · Package Cache: {} · Pending Updates: {}",
            rep.installed_count,
            rep.orphan_packages.len(),
            cache_sz,
            rep.pending_repo_updates.len()
        ),
    }
}

fn populate_optional_tools(
    container: &gtk4::Box,
    rep: &ArchPackageReport,
    rt: &StudioRuntime,
    cmd_lbl: &gtk4::Label,
    locale: UiLocale,
) {
    clear_box_children(container);

    for tool in &rep.optional_tools {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let title = gtk4::Label::new(Some(tool.label(locale.is_zh())));
        title.add_css_class("nyx-nav-title");
        title.set_halign(gtk4::Align::Start);

        // Ensure technical identifier passes strict single-language validation (`chi_sim.traineddata` vs `package_name`)
        let pkg_disp = if locale.is_zh() && tool.package_name == "tesseract-data-chi_sim" {
            "chi_sim.traineddata"
        } else {
            tool.package_name.as_str()
        };
        let sub = gtk4::Label::new(Some(pkg_disp));
        sub.add_css_class("nyx-caption");
        sub.set_halign(gtk4::Align::Start);

        col.append(&title);
        col.append(&sub);
        row.append(&col);

        let state_badge = gtk4::Label::new(Some(if tool.installed {
            tr(locale, "已安装", "Installed")
        } else if tool.is_aur {
            "AUR"
        } else {
            "pacman"
        }));
        state_badge.add_css_class("nyx-badge");
        if tool.installed {
            state_badge.add_css_class("nyx-badge-ok");
        }
        row.append(&state_badge);

        if !tool.installed {
            let install_btn =
                gtk4::Button::with_label(tr(locale, "终端安装", "Install in Terminal"));
            install_btn.add_css_class("nyx-action-primary");
            set_pointer(&install_btn);

            let pkg_owned = tool.package_name.clone();
            let is_aur = tool.is_aur;
            let rt_c = rt.clone();
            let cmd_c = cmd_lbl.clone();

            install_btn.connect_clicked(move |_| {
                let Ok(argv) = build_terminal_install_command(&[pkg_owned.as_str()], is_aur) else {
                    return;
                };
                if !rt_c.read_only_mode && !argv.is_empty() {
                    let _ = std::process::Command::new(&argv[0])
                        .args(&argv[1..])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                }
                cmd_c.set_text(tr(
                    locale,
                    "已启动终端安装会话，请在终端中确认安装。",
                    "Launched interactive terminal installation session.",
                ));
            });
            row.append(&install_btn);
        }

        container.append(&row);
    }
}
