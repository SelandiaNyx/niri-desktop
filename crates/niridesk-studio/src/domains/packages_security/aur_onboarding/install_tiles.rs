//! Interactive terminal onboarding tiles for installing `paru-bin` or `yay-bin`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::AurHelperChoice;

use super::helpers::{build_aur_helper_argv, format_aur_helper_tile_copy};
use crate::domains::packages_security::shared::{
    AppControlShared, DomainSyncHooks, confirm_suggested_action,
    spawn_terminal_command_with_refresh,
};
use crate::domains::{DomainCoordinator, set_pointer};
use crate::runtime::StudioRuntime;

pub(super) fn build_helper_install_tile(
    choice: AurHelperChoice,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    status_lbl: &gtk4::Label,
    loc: UiLocale,
) -> gtk4::Box {
    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    tile.add_css_class("nd-tile");
    tile.set_hexpand(true);

    let (chip_txt, caption_txt, btn_txt) = format_aur_helper_tile_copy(choice, loc);

    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let name_lbl = gtk4::Label::new(Some(choice.package_name()));
    name_lbl.add_css_class("nd-row-title");
    name_lbl.add_css_class("nd-tabular");
    name_lbl.add_css_class("nd-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    name_lbl.set_hexpand(true);
    name_lbl.set_max_width_chars(22);

    let chip = gtk4::Label::new(Some(chip_txt));
    chip.add_css_class("nd-badge");
    if choice == AurHelperChoice::ParuBin {
        chip.add_css_class("nd-badge-accent");
    }

    hdr.append(&name_lbl);
    hdr.append(&chip);
    tile.append(&hdr);

    let cap = gtk4::Label::new(Some(caption_txt));
    cap.add_css_class("nd-caption");
    cap.set_halign(gtk4::Align::Start);
    cap.set_xalign(0.0);
    cap.set_wrap(true);
    cap.set_vexpand(true);
    tile.append(&cap);

    let btn = gtk4::Button::with_label(btn_txt);
    btn.add_css_class(if choice == AurHelperChoice::ParuBin {
        "nd-action-primary"
    } else {
        "nd-pill-btn"
    });
    btn.set_halign(gtk4::Align::Start);
    set_pointer(&btn);

    if runtime.read_only_mode {
        btn.set_sensitive(false);
        btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let st_c = status_lbl.clone();

        btn.connect_clicked(move |b| {
            if rt_c.read_only_mode {
                return;
            }
            let helper_bin = choice.binary_name();
            let heading = match loc {
                UiLocale::ZhCn => format!("在终端安装 AUR 助手 {helper_bin}？"),
                UiLocale::EnUs => format!("Install {} in terminal?", choice.package_name()),
            };
            let body = match loc {
                UiLocale::ZhCn => format!(
                    "将打开外部终端先执行完整系统同步并补齐基础构建工具，再从官方 AUR 仓库克隆并构建安装 {helper_bin}（绝不跳过系统同步）。是否继续？"
                ),
                UiLocale::EnUs => format!(
                    "Opens an interactive terminal running sudo pacman -Syu --needed base-devel git, then clones and builds {} via makepkg -si.",
                    choice.package_name()
                ),
            };

            let rt_run = rt_c.clone();
            let coord_run = coord_c.clone();
            let shared_run = shared_c.clone();
            let hooks_run = hooks_c.clone();
            let st_run = st_c.clone();

            confirm_suggested_action(
                Some(b),
                &heading,
                &body,
                tr(loc, "打开终端安装", "Open Terminal"),
                move || {
                    let argv = build_aur_helper_argv(choice);
                    spawn_terminal_command_with_refresh(
                        Ok(argv),
                        tr(
                            loc,
                            "已启动外部终端安装 AUR 助手，完成后将自动刷新就绪状态。",
                            "Launched terminal installer; helper readiness will refresh automatically on exit.",
                        ),
                        tr(loc, "启动终端安装失败", "Failed launching installer terminal"),
                        tr(
                            loc,
                            "未检测到可用终端模拟器。",
                            "No supported terminal emulator detected.",
                        ),
                        Some(&st_run),
                        &rt_run,
                        &coord_run,
                        &shared_run,
                        &hooks_run,
                        loc,
                    );
                },
            );
        });
    }

    tile.append(&btn);
    tile
}
