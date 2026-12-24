//! Sub-tab 2 (`"repo"`) — AUR Helper Onboarding & Behavior Configurator (`"pkg-aur-onboarding"`).
//!
//! - **Owns**:
//!   - `"pkg-aur-onboarding"`: Read-only probing of local AUR helpers (`paru` / `yay`), build
//!     toolchain readiness (`base-devel`, `git`, `[multilib]`, `[archlinuxcn]`), 2-column
//!     interactive terminal onboarding tiles for `paru-bin` / `yay-bin`, and lossless behavior
//!     toggles (`BottomUp`, `SudoLoop`, `Devel`, `CleanAfter`, HTTPS `AurUrl`) saved via
//!     `save_paru_conf` / `save_yay_config_json` with deep-jump to `("configs-editor")`.
//! - **Does NOT own**: Live Arch repo search / system upgrade / mirrorlist (`repo_upgrade.rs`),
//!   deprecated foreign package migration (`deprecated_migration.rs`), or `/etc/pacman.conf`.
//! - **Safety & fault isolation**: All probes (`probe_aur_environment`) and config writes run off
//!   the GTK main thread via `coord.spawn_scoped` + `tokio::task::spawn_blocking`; custom AUR URLs
//!   strictly require `https://` via `validate_aur_url`; mutating controls respect `read_only_mode`;
//!   helper installs always confirm first and invoke `pacman -Syu --needed` (never `-Sy <pkg>`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    AurEnvironmentStatus, AurHelperChoice, AurProbePaths, build_aur_helper_install_command,
    curated_aur_url_presets, parse_paru_conf, parse_yay_config_json, probe_aur_environment,
    save_paru_conf, save_yay_config_json, validate_aur_url,
};

use super::shared::{
    AppControlShared, DomainSyncHooks, confirm_suggested_action, set_flow_children_unfocusable,
    spawn_terminal_command_with_refresh,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_disclosure, build_list,
    build_list_row, build_section_card, build_segmented, build_tile_grid, clear_box_children,
    make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetHelper {
    Paru,
    Yay,
}

impl TargetHelper {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Paru => "paru",
            Self::Yay => "yay",
        }
    }
}

pub(super) fn format_aur_status_badge(
    active_helper: Option<&str>,
    loc: UiLocale,
) -> (String, BadgeKind) {
    match (active_helper, loc) {
        (Some(h), UiLocale::ZhCn) => (format!("已就绪 · {h}"), BadgeKind::Ok),
        (Some(h), UiLocale::EnUs) => (format!("Ready · {h}"), BadgeKind::Ok),
        (None, UiLocale::ZhCn) => ("未安装".to_string(), BadgeKind::Warn),
        (None, UiLocale::EnUs) => ("Not Installed".to_string(), BadgeKind::Warn),
    }
}

pub(super) fn format_toolchain_chip_state(
    ready: bool,
    is_repo_flag: bool,
    loc: UiLocale,
) -> &'static str {
    match (ready, is_repo_flag) {
        (true, false) => tr(loc, "已就绪", "Ready"),
        (false, false) => tr(loc, "缺失", "Missing"),
        (true, true) => tr(loc, "已启用", "Enabled"),
        (false, true) => tr(loc, "未启用", "Disabled"),
    }
}

pub(super) fn format_aur_helper_tile_copy(
    choice: AurHelperChoice,
    loc: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    match choice {
        AurHelperChoice::ParuBin => (
            tr(loc, "推荐", "Recommended"),
            tr(
                loc,
                "现代高性能 AUR 助手，预编译二进制免去漫长源码编译。",
                "Modern Rust AUR helper; prebuilt binary skips Rust compile wait.",
            ),
            tr(loc, "终端安装 paru", "Install paru-bin in Terminal"),
        ),
        AurHelperChoice::YayBin => (
            tr(loc, "经典", "Classic"),
            tr(
                loc,
                "经典轻量 AUR 助手，交互风格贴近 pacman 命令习惯。",
                "Lightweight Go AUR helper with familiar pacman-style flags.",
            ),
            tr(loc, "终端安装 yay", "Install yay-bin in Terminal"),
        ),
    }
}

pub(super) fn format_aur_pref_copy(pref_idx: usize, loc: UiLocale) -> (&'static str, &'static str) {
    match pref_idx {
        0 => (
            tr(loc, "搜索结果自底向上显示", "Bottom-Up Search Results"),
            tr(
                loc,
                "高匹配度结果靠近终端底部提示符，便于直接查看与输入编号",
                "Show most relevant matches near the bottom prompt",
            ),
        ),
        1 => (
            tr(loc, "长耗时编译保持鉴权", "Keep Sudo Alive During Builds"),
            tr(
                loc,
                "编译大型 AUR 软件包期间自动续期管理员权限，避免中途超时失败",
                "Refresh sudo credentials automatically during long AUR builds",
            ),
        ),
        2 => (
            tr(loc, "检查开发版源码更新", "Track Devel (-git) Updates"),
            tr(
                loc,
                "系统更新时一并检测开发分支软件包的最新源码提交",
                "Check VCS/development packages for new upstream commits on upgrade",
            ),
        ),
        _ => (
            tr(loc, "安装后自动清理构建缓存", "Clean Build Cache After Install"),
            tr(
                loc,
                "构建安装完成后自动清理临时源码与中间产物以节省空间",
                "Automatically remove temporary build artifacts after installation",
            ),
        ),
    }
}

pub(super) fn validate_aur_url_input(raw: &str, loc: UiLocale) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    validate_aur_url(trimmed).map(Some).map_err(|_| {
        tr(
            loc,
            "仅支持 HTTPS 协议的安全 AUR 地址，且不可包含空格或特殊控制字符。",
            "AUR URL must start with https:// and contain no whitespace or shell characters.",
        )
        .to_string()
    })
}

fn build_aur_helper_argv(choice: AurHelperChoice) -> Vec<String> {
    let (prog, mut args) = build_aur_helper_install_command(choice);
    let mut argv = Vec::with_capacity(1 + args.len());
    argv.push(prog);
    argv.append(&mut args);
    argv
}

fn build_toolchain_chip(
    tech_name: &str,
    ready: bool,
    is_repo_flag: bool,
    loc: UiLocale,
) -> gtk4::Box {
    let chip = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    chip.add_css_class("nd-badge");
    if ready {
        chip.add_css_class("nd-badge-ok");
    } else if !is_repo_flag {
        chip.add_css_class("nd-badge-warn");
    }

    let tech_lbl = gtk4::Label::new(Some(tech_name));
    tech_lbl.add_css_class("nd-user-content");
    let state_lbl = gtk4::Label::new(Some(format_toolchain_chip_state(ready, is_repo_flag, loc)));

    chip.append(&tech_lbl);
    chip.append(&state_lbl);
    chip
}

fn build_helper_install_tile(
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

/// Build Card `"pkg-aur-onboarding"` for Domain 8 Sub-tab `"repo"`.
pub(super) fn build_aur_onboarding_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "AUR 社区软件源助手", "AUR Helper Onboarding"),
        Some(tr(
            loc,
            "安装 paru 或 yay 后即可在软件商店与仓库搜索中直接安装社区软件，无需手动拉取源码与构建。",
            "Install paru or yay to unlock AUR search and builds without manual git clone or makepkg.",
        )),
    );

    let status_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking…")));
    status_badge.add_css_class("nd-badge");
    status_badge.add_css_class("nd-tabular");

    let refresh_btn = make_pill_button(tr(loc, "刷新状态", "Refresh"), false);
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新检测本机 paru / yay 与编译工具链状态",
        "Re-probe local paru / yay and build toolchain status",
    )));

    actions.append(&status_badge);
    actions.append(&refresh_btn);

    let toolchain_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(2)
        .max_children_per_line(6)
        .column_spacing(6)
        .row_spacing(6)
        .hexpand(true)
        .build();
    body.append(&toolchain_flow);

    let content_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    content_box.set_hexpand(true);
    body.append(&content_box);

    let footer_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台检测本机 AUR 助手与编译工具链…",
        "Probing local AUR helpers and build toolchain in background...",
    )));
    footer_status_lbl.add_css_class("nd-caption");
    footer_status_lbl.set_halign(gtk4::Align::Start);
    footer_status_lbl.set_wrap(true);
    footer_status_lbl.set_xalign(0.0);
    body.append(&footer_status_lbl);

    let env_state: Rc<RefCell<Option<AurEnvironmentStatus>>> = Rc::new(RefCell::new(None));
    let selected_target: Rc<Cell<TargetHelper>> = Rc::new(Cell::new(TargetHelper::Paru));
    let probing_flag = Rc::new(Cell::new(false));
    let saving_flag = Rc::new(Cell::new(false));

    let render_fn: Rc<dyn Fn(&AurEnvironmentStatus)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let badge_w = status_badge.downgrade();
        let tc_w = toolchain_flow.downgrade();
        let box_w = content_box.downgrade();
        let st_w = footer_status_lbl.downgrade();
        let target_r = Rc::clone(&selected_target);
        let saving_r = Rc::clone(&saving_flag);

        Rc::new(move |status: &AurEnvironmentStatus| {
            let (Some(badge), Some(tc_flow), Some(box_c), Some(st_lbl)) = (
                badge_w.upgrade(),
                tc_w.upgrade(),
                box_w.upgrade(),
                st_w.upgrade(),
            ) else {
                return;
            };

            let (b_txt, b_kind) = format_aur_status_badge(status.active_helper.as_deref(), loc);
            set_badge_state(&badge, b_kind, &b_txt);

            while let Some(child) = tc_flow.first_child() {
                tc_flow.remove(&child);
            }
            for (name, ready, is_repo) in [
                ("base-devel", status.base_devel_installed, false),
                ("git", status.git_installed, false),
                ("[multilib]", status.multilib_enabled, true),
                ("[archlinuxcn]", status.archlinuxcn_enabled, true),
            ] {
                let chip = build_toolchain_chip(name, ready, is_repo, loc);
                tc_flow.insert(&chip, -1);
            }
            set_flow_children_unfocusable(&tc_flow);

            clear_box_children(&box_c);

            if status.active_helper.is_none() {
                let grid = build_tile_grid(2);
                let paru_tile = build_helper_install_tile(
                    AurHelperChoice::ParuBin,
                    &rt_c,
                    &coord_c,
                    &shared_c,
                    &hooks_c,
                    &st_lbl,
                    loc,
                );
                let yay_tile = build_helper_install_tile(
                    AurHelperChoice::YayBin,
                    &rt_c,
                    &coord_c,
                    &shared_c,
                    &hooks_c,
                    &st_lbl,
                    loc,
                );
                append_tile_to_grid(&grid, &paru_tile, 260);
                append_tile_to_grid(&grid, &yay_tile, 260);
                box_c.append(&grid);

                st_lbl.set_text(tr(
                    loc,
                    "未检测到 paru 或 yay，推荐点击上方一键安装 paru 后即可在仓库搜索中直接构建 AUR 软件。",
                    "No paru or yay helper detected; install paru above to build AUR packages directly.",
                ));
                return;
            }

            // Pick active target helper cleanly.
            let target = if status.paru_installed && status.yay_installed {
                target_r.get()
            } else if status.paru_installed {
                TargetHelper::Paru
            } else {
                TargetHelper::Yay
            };
            target_r.set(target);

            let target_prefs = match target {
                TargetHelper::Paru => status.paru_prefs.clone(),
                TargetHelper::Yay => status.yay_prefs.clone(),
            };
            let initial_prefs = Rc::new(RefCell::new(target_prefs));
            let prefs_list = build_list();

            let cur_prefs = initial_prefs.borrow().clone();
            let toggle_specs = [
                (0usize, "BottomUp", cur_prefs.bottom_up),
                (1usize, "SudoLoop", cur_prefs.sudo_loop),
                (2usize, "Devel", cur_prefs.devel),
                (3usize, "CleanAfter", cur_prefs.clean_after),
            ];

            let mut switches: Vec<gtk4::Switch> = Vec::with_capacity(4);
            for (idx, tech_key, active) in toggle_specs {
                let (title, subtitle) = format_aur_pref_copy(idx, loc);
                let row = build_list_row(None, title, Some(subtitle), false);

                let key_badge = gtk4::Label::new(Some(tech_key));
                key_badge.add_css_class("nd-badge");
                key_badge.add_css_class("nd-user-content");
                key_badge.set_valign(gtk4::Align::Center);

                let sw = gtk4::Switch::builder()
                    .active(active)
                    .valign(gtk4::Align::Center)
                    .build();
                sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
                    row.title.upcast_ref(),
                ])]);
                set_pointer(&sw);
                if rt_c.read_only_mode {
                    sw.set_sensitive(false);
                    sw.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else {
                    let prefs_t = Rc::clone(&initial_prefs);
                    sw.connect_state_set(move |_, val| {
                        let mut p = prefs_t.borrow_mut();
                        match idx {
                            0 => p.bottom_up = val,
                            1 => p.sudo_loop = val,
                            2 => p.devel = val,
                            _ => p.clean_after = val,
                        }
                        glib::Propagation::Proceed
                    });
                }

                row.trailing.append(&key_badge);
                row.trailing.append(&sw);
                prefs_list.append(&row.root);
                switches.push(sw);
            }

            // Custom HTTPS AUR URL row
            let url_row_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            url_row_box.add_css_class("nd-row");

            let url_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let url_title = gtk4::Label::new(Some(tr(
                loc,
                "自定义 AUR 镜像源地址",
                "Custom AUR Endpoint URL",
            )));
            url_title.add_css_class("nd-row-title");
            url_title.set_halign(gtk4::Align::Start);
            url_title.set_hexpand(true);
            url_hdr.append(&url_title);

            let url_entry = gtk4::Entry::builder()
                .text(cur_prefs.aur_url.as_deref().unwrap_or(""))
                .placeholder_text(tr(
                    loc,
                    "留空使用官方源，或输入 HTTPS 镜像站完整地址",
                    "Leave blank for official AUR, or enter https://...",
                ))
                .hexpand(true)
                .build();
            url_entry.add_css_class("nd-user-content");
            if rt_c.read_only_mode {
                url_entry.set_sensitive(false);
            }

            // When both `paru` and `yay` are installed, insert target selector row at top of list
            // and sync all 4 switches + URL entry whenever the user switches target helper.
            if status.paru_installed && status.yay_installed {
                let tgt_row = build_list_row(
                    Some("utilities-terminal-symbolic"),
                    tr(loc, "当前配置目标助手", "Target Helper Config"),
                    Some(tr(
                        loc,
                        "系统同时安装了 paru 与 yay，可切换分别编辑各自配置文件",
                        "Both paru and yay are installed; choose which config file to edit",
                    )),
                    false,
                );
                let sw_weaks: Vec<glib::WeakRef<gtk4::Switch>> =
                    switches.iter().map(|s| s.downgrade()).collect();
                let entry_w_sel = url_entry.downgrade();
                let seg = build_segmented(
                    &[
                        (TargetHelper::Paru, "paru", None),
                        (TargetHelper::Yay, "yay", None),
                    ],
                    target,
                    {
                        let tgt_s = Rc::clone(&target_r);
                        let rt_s = rt_c.clone();
                        let coord_s = coord_c.clone();
                        let st_s = st_lbl.downgrade();
                        let prefs_s = Rc::clone(&initial_prefs);
                        move |next| {
                            tgt_s.set(next);
                            let st_done = st_s.clone();
                            let prefs_done = Rc::clone(&prefs_s);
                            let sw_done = sw_weaks.clone();
                            let entry_done = entry_w_sel.clone();
                            coord_s.spawn_scoped(
                                &rt_s,
                                async move {
                                    tokio::task::spawn_blocking(move || {
                                        let paths = AurProbePaths::system_default();
                                        match next {
                                            TargetHelper::Paru => {
                                                niridesk_sys::fs_safe::read_string_bounded_strict(
                                                    &paths.paru_conf,
                                                    512 * 1024,
                                                    false,
                                                )
                                                .ok()
                                                .map(|raw| parse_paru_conf(&raw))
                                                .unwrap_or_default()
                                            }
                                            TargetHelper::Yay => {
                                                niridesk_sys::fs_safe::read_string_bounded_strict(
                                                    &paths.yay_config_json,
                                                    512 * 1024,
                                                    false,
                                                )
                                                .ok()
                                                .and_then(|raw| parse_yay_config_json(&raw).ok())
                                                .unwrap_or_default()
                                            }
                                        }
                                    })
                                    .await
                                    .ok()
                                },
                                move |loaded| {
                                    if let Some(p) = loaded {
                                        let vals = [
                                            p.bottom_up,
                                            p.sudo_loop,
                                            p.devel,
                                            p.clean_after,
                                        ];
                                        for (w, val) in sw_done.iter().zip(vals) {
                                            if let Some(sw) = w.upgrade() {
                                                sw.set_active(val);
                                            }
                                        }
                                        if let Some(e) = entry_done.upgrade() {
                                            e.set_text(p.aur_url.as_deref().unwrap_or(""));
                                        }
                                        *prefs_done.borrow_mut() = p;
                                    }
                                    if let Some(st) = st_done.upgrade() {
                                        let msg = match loc {
                                            UiLocale::ZhCn => {
                                                format!("已切换至 {} 配置。", next.as_str())
                                            }
                                            UiLocale::EnUs => {
                                                format!("Switched editor target to {}.", next.as_str())
                                            }
                                        };
                                        st.set_text(&msg);
                                    }
                                },
                            );
                        }
                    },
                );
                tgt_row.trailing.append(&seg.container);
                prefs_list.prepend(&tgt_row.root);
            }

            for preset in curated_aur_url_presets() {
                let p_lbl = if loc.is_zh() {
                    preset.label_zh
                } else {
                    preset.label_en
                };
                let p_btn = make_pill_button(p_lbl, false);
                if rt_c.read_only_mode {
                    p_btn.set_sensitive(false);
                } else {
                    let e_w = url_entry.downgrade();
                    let preset_url = preset.url;
                    p_btn.connect_clicked(move |_| {
                        if let Some(e) = e_w.upgrade() {
                            e.set_text(preset_url);
                        }
                    });
                }
                url_hdr.append(&p_btn);
            }

            let clear_url_btn = make_pill_button(tr(loc, "清空恢复默认", "Clear (Default)"), false);
            if rt_c.read_only_mode {
                clear_url_btn.set_sensitive(false);
            } else {
                let e_w = url_entry.downgrade();
                clear_url_btn.connect_clicked(move |_| {
                    if let Some(e) = e_w.upgrade() {
                        e.set_text("");
                    }
                });
            }
            url_hdr.append(&clear_url_btn);
            url_row_box.append(&url_hdr);
            url_row_box.append(&url_entry);

            let url_hint = gtk4::Label::new(Some(tr(
                loc,
                "仅在需要使用可信自定义 HTTPS 镜像站时填写；留空则直接使用官方源。",
                "AUR RPC and git upstream are official by default; use a custom HTTPS mirror only if trusted.",
            )));
            url_hint.add_css_class("nd-caption");
            url_hint.set_halign(gtk4::Align::Start);
            url_hint.set_xalign(0.0);
            url_hint.set_wrap(true);
            url_row_box.append(&url_hint);

            {
                let hint_w = url_hint.downgrade();
                let prefs_u = Rc::clone(&initial_prefs);
                url_entry.connect_changed(move |e| {
                    let raw = e.text();
                    match validate_aur_url_input(&raw, loc) {
                        Ok(valid_opt) => {
                            prefs_u.borrow_mut().aur_url = valid_opt;
                            if let Some(h) = hint_w.upgrade() {
                                h.remove_css_class("error");
                                h.set_text(tr(
                                    loc,
                                    "仅在需要使用可信自定义 HTTPS 镜像站时填写；留空则直接使用官方源。",
                                    "AUR RPC and git upstream are official by default; use a custom HTTPS mirror only if trusted.",
                                ));
                            }
                        }
                        Err(err_msg) => {
                            if let Some(h) = hint_w.upgrade() {
                                h.add_css_class("error");
                                h.set_text(&err_msg);
                            }
                        }
                    }
                });
            }

            prefs_list.append(&url_row_box);
            box_c.append(&prefs_list);

            // Footer actions: View Config File + Save Helper Options
            let action_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            action_bar.set_halign(gtk4::Align::End);

            let view_cfg_btn = make_pill_button(tr(loc, "查看配置文件", "View Config File"), false);
            view_cfg_btn.set_tooltip_text(Some(tr(
                loc,
                "跳转到全系统配置编辑器查看或微调完整配置文件",
                "Jump to the full configuration editor",
            )));
            {
                let coord_j = coord_c.clone();
                view_cfg_btn.connect_clicked(move |_| {
                    coord_j.navigate_to(StudioTab::ConfigsAudit, "configs-editor");
                });
            }

            let save_btn = gtk4::Button::with_label(tr(loc, "保存助手配置", "Save Helper Options"));
            save_btn.add_css_class("nd-action-primary");
            set_pointer(&save_btn);
            if rt_c.read_only_mode {
                save_btn.set_sensitive(false);
                save_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            } else {
                let rt_sv = rt_c.clone();
                let coord_sv = coord_c.clone();
                let target_sv = Rc::clone(&target_r);
                let prefs_sv = Rc::clone(&initial_prefs);
                let entry_sv = url_entry.downgrade();
                let st_sv = st_lbl.downgrade();
                let saving_sv = Rc::clone(&saving_r);

                save_btn.connect_clicked(move |btn| {
                    if rt_sv.read_only_mode || saving_sv.get() {
                        return;
                    }
                    let Some(entry) = entry_sv.upgrade() else {
                        return;
                    };
                    let valid_url = match validate_aur_url_input(&entry.text(), loc) {
                        Ok(u) => u,
                        Err(msg) => {
                            if let Some(st) = st_sv.upgrade() {
                                st.add_css_class("error");
                                st.set_text(&msg);
                            }
                            coord_sv.toast(&msg);
                            return;
                        }
                    };
                    let mut prefs_payload = prefs_sv.borrow().clone();
                    prefs_payload.aur_url = valid_url;
                    let tgt = target_sv.get();

                    saving_sv.set(true);
                    btn.set_sensitive(false);
                    btn.set_label(tr(loc, "保存中…", "Saving…"));

                    let btn_done = btn.downgrade();
                    let st_done = st_sv.clone();
                    let coord_done = coord_sv.clone();
                    let saving_done = Rc::clone(&saving_sv);
                    let ro = rt_sv.read_only_mode;

                    coord_sv.spawn_scoped(
                        &rt_sv,
                        async move {
                            tokio::task::spawn_blocking(move || match tgt {
                                TargetHelper::Paru => save_paru_conf(&prefs_payload),
                                TargetHelper::Yay => save_yay_config_json(&prefs_payload),
                            })
                            .await
                            .map_err(|e| e.to_string())?
                            .map_err(|e| e.to_string())
                        },
                        move |res| {
                            saving_done.set(false);
                            if let Some(b) = btn_done.upgrade() {
                                b.set_sensitive(!ro);
                                b.set_label(tr(loc, "保存助手配置", "Save Helper Options"));
                            }
                            match res {
                                Ok(_) => {
                                    let msg = match (tgt, loc) {
                                        (TargetHelper::Paru, UiLocale::ZhCn) => {
                                            "已备份并保存 paru.conf 助手配置。"
                                        }
                                        (TargetHelper::Yay, UiLocale::ZhCn) => {
                                            "已备份并保存 yay config.json 助手配置。"
                                        }
                                        (TargetHelper::Paru, UiLocale::EnUs) => {
                                            "Backed up and saved paru.conf helper options."
                                        }
                                        (TargetHelper::Yay, UiLocale::EnUs) => {
                                            "Backed up and saved yay config.json helper options."
                                        }
                                    };
                                    if let Some(st) = st_done.upgrade() {
                                        st.remove_css_class("error");
                                        st.set_text(msg);
                                    }
                                    coord_done.toast(msg);
                                }
                                Err(err) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("保存助手配置失败：{err}"),
                                        UiLocale::EnUs => {
                                            format!("Failed saving helper config: {err}")
                                        }
                                    };
                                    if let Some(st) = st_done.upgrade() {
                                        st.add_css_class("error");
                                        st.set_text(&msg);
                                    }
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                });
            }

            action_bar.append(&view_cfg_btn);
            action_bar.append(&save_btn);
            box_c.append(&action_bar);

            // Collapsible option to install the secondary helper when only one is installed.
            if status.paru_installed != status.yay_installed {
                let (other_choice, disc_title) = if status.paru_installed {
                    (
                        AurHelperChoice::YayBin,
                        tr(loc, "安装备用 AUR 助手 (yay)", "Install Secondary Helper (yay)"),
                    )
                } else {
                    (
                        AurHelperChoice::ParuBin,
                        tr(
                            loc,
                            "安装推荐 AUR 助手 (paru)",
                            "Install Recommended Helper (paru)",
                        ),
                    )
                };
                let alt_grid = build_tile_grid(1);
                let alt_tile = build_helper_install_tile(
                    other_choice,
                    &rt_c,
                    &coord_c,
                    &shared_c,
                    &hooks_c,
                    &st_lbl,
                    loc,
                );
                append_tile_to_grid(&alt_grid, &alt_tile, 260);
                let disc = build_disclosure(disc_title, None, false, &alt_grid);
                box_c.append(&disc);
            }

            let helper_name = target.as_str();
            let ready_msg = match loc {
                UiLocale::ZhCn => format!("已检测到 AUR 助手 {helper_name}，可直接在下方微调行为选项。"),
                UiLocale::EnUs => format!("Detected AUR helper {helper_name}; configure preferences below."),
            };
            st_lbl.remove_css_class("error");
            st_lbl.set_text(&ready_msg);
        })
    };

    let trigger_probe: Rc<dyn Fn(bool)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let env_r = Rc::clone(&env_state);
        let probing_r = Rc::clone(&probing_flag);
        let render_c = Rc::clone(&render_fn);
        let ref_w = refresh_btn.downgrade();

        Rc::new(move |force_render: bool| {
            if probing_r.get() {
                return;
            }
            probing_r.set(true);
            if let Some(rb) = ref_w.upgrade() {
                rb.set_sensitive(false);
            }

            let env_done = Rc::clone(&env_r);
            let probing_done = Rc::clone(&probing_r);
            let render_done = Rc::clone(&render_c);
            let shared_done = shared_c.clone();
            let hooks_done = hooks_c.clone();
            let ref_done = ref_w.clone();

            coord_c.spawn_scoped(
                &rt_c,
                async move { tokio::task::spawn_blocking(probe_aur_environment).await.ok() },
                move |status_opt| {
                    probing_done.set(false);
                    if let Some(rb) = ref_done.upgrade() {
                        rb.set_sensitive(true);
                    }
                    let Some(status) = status_opt else {
                        return;
                    };
                    let helper_changed = *shared_done.aur_helper.borrow() != status.active_helper;
                    if helper_changed {
                        *shared_done.aur_helper.borrow_mut() = status.active_helper.clone();
                        hooks_done.trigger_repo();
                        hooks_done.trigger_store();
                    }
                    let unchanged = !force_render
                        && env_done.borrow().as_ref().is_some_and(|prev| prev == &status);
                    if unchanged {
                        return;
                    }
                    *env_done.borrow_mut() = Some(status.clone());
                    render_done(&status);
                },
            );
        })
    };

    {
        let tp = Rc::clone(&trigger_probe);
        refresh_btn.connect_clicked(move |_| tp(true));
    }

    // Re-probe cleanly after any terminal install / package mutation finishes via explicit hook.
    {
        let card_w = card.downgrade();
        let tp = Rc::clone(&trigger_probe);
        *hooks.refresh_aur_onboarding_ui.borrow_mut() = Some(Rc::new(move || {
            if card_w.upgrade().is_some() {
                tp(false);
            }
        }));
        let hook_slot = Rc::clone(&hooks.refresh_aur_onboarding_ui);
        card.connect_destroy(move |_| {
            let _ = hook_slot.borrow_mut().take();
        });
    }

    trigger_probe(true);
    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn aur_onboarding_static_and_formatted_copy_pass_single_language_audit() {
        for loc in UiLocale::ALL {
            for helper in [None, Some("paru"), Some("yay")] {
                let (txt, _) = format_aur_status_badge(helper, loc);
                validate_single_language_copy(loc, &txt)
                    .unwrap_or_else(|e| panic!("status badge {txt:?} ({loc}) -> {e}"));
            }

            for ready in [true, false] {
                for is_repo in [true, false] {
                    let chip = format_toolchain_chip_state(ready, is_repo, loc);
                    validate_single_language_copy(loc, chip)
                        .unwrap_or_else(|e| panic!("chip {chip:?} ({loc}) -> {e}"));
                }
            }

            for choice in [AurHelperChoice::ParuBin, AurHelperChoice::YayBin] {
                let (chip, cap, btn) = format_aur_helper_tile_copy(choice, loc);
                for s in [chip, cap, btn] {
                    validate_single_language_copy(loc, s)
                        .unwrap_or_else(|e| panic!("tile {s:?} ({loc}) -> {e}"));
                }
            }

            for idx in 0..4 {
                let (title, sub) = format_aur_pref_copy(idx, loc);
                validate_single_language_copy(loc, title).unwrap();
                validate_single_language_copy(loc, sub).unwrap();
            }

            for preset in curated_aur_url_presets() {
                let lbl = if loc.is_zh() {
                    preset.label_zh
                } else {
                    preset.label_en
                };
                validate_single_language_copy(loc, lbl)
                    .unwrap_or_else(|e| panic!("preset {lbl:?} ({loc}) -> {e}"));
            }

            let err = validate_aur_url_input("http://insecure.example.com", loc).unwrap_err();
            validate_single_language_copy(loc, &err)
                .unwrap_or_else(|e| panic!("url err {err:?} ({loc}) -> {e}"));

            for static_copy in [
                tr(loc, "AUR 社区软件源助手", "AUR Helper Onboarding"),
                tr(
                    loc,
                    "安装 paru 或 yay 后即可在软件商店与仓库搜索中直接安装社区软件，无需手动拉取源码与构建。",
                    "Install paru or yay to unlock AUR search and builds without manual git clone or makepkg.",
                ),
                tr(loc, "刷新状态", "Refresh"),
                tr(loc, "自定义 AUR 镜像源地址", "Custom AUR Endpoint URL"),
                tr(
                    loc,
                    "仅在需要使用可信自定义 HTTPS 镜像站时填写；留空则直接使用官方源。",
                    "AUR RPC and git upstream are official by default; use a custom HTTPS mirror only if trusted.",
                ),
                tr(loc, "清空恢复默认", "Clear (Default)"),
                tr(loc, "查看配置文件", "View Config File"),
                tr(loc, "保存助手配置", "Save Helper Options"),
                tr(loc, "安装备用 AUR 助手 (yay)", "Install Secondary Helper (yay)"),
                tr(loc, "安装推荐 AUR 助手 (paru)", "Install Recommended Helper (paru)"),
                tr(
                    loc,
                    "留空使用官方源，或输入 HTTPS 镜像站完整地址",
                    "Leave blank for official AUR, or enter https://...",
                ),
            ] {
                validate_single_language_copy(loc, static_copy)
                    .unwrap_or_else(|e| panic!("static {static_copy:?} ({loc}) -> {e}"));
            }
        }
    }

    #[test]
    fn aur_url_input_validation_accepts_blank_or_https_and_rejects_http() {
        assert_eq!(validate_aur_url_input("   ", UiLocale::ZhCn), Ok(None));
        assert_eq!(
            validate_aur_url_input("https://aur.archlinux.org/", UiLocale::EnUs),
            Ok(Some("https://aur.archlinux.org".to_string()))
        );
        assert!(validate_aur_url_input("http://aur.archlinux.org", UiLocale::ZhCn).is_err());
    }
}
