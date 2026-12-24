//! Pure copy formatters, `TargetHelper`, HTTPS URL validation, and toolchain chip builders for
//! `"pkg-aur-onboarding"`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AurHelperChoice, build_aur_helper_install_command, validate_aur_url};

use crate::domains::BadgeKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TargetHelper {
    Paru,
    Yay,
}

impl TargetHelper {
    pub(super) const fn as_str(self) -> &'static str {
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

pub(super) fn build_aur_helper_argv(choice: AurHelperChoice) -> Vec<String> {
    let (prog, mut args) = build_aur_helper_install_command(choice);
    let mut argv = Vec::with_capacity(1 + args.len());
    argv.push(prog);
    argv.append(&mut args);
    argv
}

pub(super) fn build_toolchain_chip(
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
