//! OOBE Wizard Steps 3 & 4: Hardware & Readiness Summary (`step-2`) and Core Spatial
//! Shortcuts Overview (`step-3`).
//!
//! - **Owns**: `OobeShortcutSpec`, `OOBE_SHORTCUTS`, `build_step_readiness`, and
//!   `build_step_shortcuts`.
//! - **Does NOT own**: Language / appearance preview (`steps_identity_look.rs`) or modal overlay
//!   chrome (`mod.rs`).
//! - **Fault-isolation & safety boundaries**:
//!   - Reuses pure evaluators from `home_dashboard::onboarding_strip` and
//!     `home_dashboard::hero_overview`; runs all readiness probes off-thread via
//!     `coord.spawn_scoped` with explicit timeouts.
//!   - Hardware strings, raw tool names, and keycap chords carry `.nd-user-content` so strict
//!     single-language audits pass cleanly across both `ZhCn` and `EnUs`.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    probe_aur_environment, probe_fcitx5_diagnostics, probe_pacman_mirrorlist,
    probe_terminal_studio_state,
};

use crate::domains::home_dashboard::hero_overview::{
    parse_cpuinfo_model, parse_os_release_pretty_name, pick_primary_gpu,
};
use crate::domains::home_dashboard::onboarding_strip::{
    OnboardingCheckItem, OnboardingCheckStatus, evaluate_aur_helper_check, evaluate_fcitx5_check,
    evaluate_mirrorlist_check, evaluate_terminal_check,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_group_label, build_list, build_list_row,
    configure_ellipsize, make_pill_button, set_badge_state,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

const OOBE_PROBE_TIMEOUT: Duration = Duration::from_secs(4);

/// Read a `/proc/*` virtual file with an explicit byte ceiling (no `O_NOFOLLOW` on procfs).
fn read_proc_bounded(path: &str, max_bytes: u64) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut buf = String::new();
    file.take(max_bytes).read_to_string(&mut buf).ok()?;
    Some(buf)
}

/// Static descriptor for one core spatial shortcut shown in OOBE Step 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OobeShortcutSpec {
    pub keys: &'static str,
    pub title_zh: &'static str,
    pub title_en: &'static str,
    pub desc_zh: &'static str,
    pub desc_en: &'static str,
}

pub(super) const OOBE_SHORTCUTS: [OobeShortcutSpec; 8] = [
    OobeShortcutSpec {
        keys: "Mod + Space",
        title_zh: "全能启动与命令栏",
        title_en: "Omni-Ray Launcher",
        desc_zh: "搜索应用、剪贴板、速算与系统动作",
        desc_en: "Search apps, clipboard, math, and OS actions",
    },
    OobeShortcutSpec {
        keys: "Mod + I",
        title_zh: "打开控制中心",
        title_en: "Open Studio",
        desc_zh: "管理外观、硬件、软件与系统配置",
        desc_en: "Manage look, hardware, apps, and configs",
    },
    OobeShortcutSpec {
        keys: "Mod + O",
        title_zh: "空间总览视图",
        title_en: "Workspace Overview",
        desc_zh: "缩略预览并拖动切换多工作区",
        desc_en: "Zoom out and arrange open workspaces",
    },
    OobeShortcutSpec {
        keys: "Mod + Return",
        title_zh: "启动默认终端",
        title_en: "Open Terminal",
        desc_zh: "快速呼出当前首选终端模拟器",
        desc_en: "Launch your preferred terminal emulator",
    },
    OobeShortcutSpec {
        keys: "Mod + H / J / K / L",
        title_zh: "方向聚焦窗口",
        title_en: "Focus Windows",
        desc_zh: "在平铺列与窗口间顺滑切换焦点",
        desc_en: "Move focus across tiling columns and rows",
    },
    OobeShortcutSpec {
        keys: "Mod + Shift + S",
        title_zh: "截图与标注贴图",
        title_en: "Capture & Annotate",
        desc_zh: "区域截图、打码、文字识别与贴图",
        desc_en: "Region capture, redaction, OCR, and pins",
    },
    OobeShortcutSpec {
        keys: "Mod + Shift + L",
        title_zh: "锁定当前会话",
        title_en: "Lock Screen",
        desc_zh: "立即进入磨砂锁屏并保护隐私",
        desc_en: "Engage the frosted session lockscreen",
    },
    OobeShortcutSpec {
        keys: "Ctrl + K",
        title_zh: "控制中心直达搜索",
        title_en: "Studio Quick Jump",
        desc_zh: "关闭引导后，查找应用管理、服务、进程或配置文件",
        desc_en: "After setup, find apps, services, processes or settings",
    },
];

fn update_check_row(
    badge: &gtk4::Label,
    sub_lbl: Option<&gtk4::Label>,
    item: &OnboardingCheckItem,
    loc: UiLocale,
) {
    let (kind, txt) = match item.status {
        OnboardingCheckStatus::Checking => (BadgeKind::Neutral, tr(loc, "检查中", "Checking")),
        OnboardingCheckStatus::Ready => (BadgeKind::Ok, tr(loc, "已就绪", "Ready")),
        OnboardingCheckStatus::NeedsSetup => (BadgeKind::Warn, tr(loc, "待配置", "Needs Setup")),
        OnboardingCheckStatus::Offline => (BadgeKind::Neutral, tr(loc, "离线未核验", "Offline")),
    };
    set_badge_state(badge, kind, txt);
    if let Some(sub) = sub_lbl {
        sub.set_text(&item.detail);
        if item.detail_is_user_content {
            sub.add_css_class("nd-user-content");
        } else {
            sub.remove_css_class("nd-user-content");
        }
    }
}

/// Build Step 3 (`step-2`): Hardware summary & 4-item async component readiness check.
pub(super) fn build_step_readiness(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    on_jump_card: &Rc<dyn Fn(StudioTab, &'static str)>,
    loc: UiLocale,
) -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 12);

    let heading = gtk4::Label::new(Some(tr(
        loc,
        "硬件概览与关键组件就绪检查",
        "Hardware & Readiness Check",
    )));
    heading.add_css_class("nd-section-title");
    heading.set_halign(gtk4::Align::Start);

    let desc = gtk4::Label::new(Some(tr(
        loc,
        "已自动识别本机硬件与基础环境。标为待配置的项可随时点击右侧前往处理，或跳过引导稍后再配。",
        "Your hardware and core environment are detected automatically. Optional items can be configured now or later.",
    )));
    desc.add_css_class("nd-caption");
    desc.set_halign(gtk4::Align::Start);
    desc.set_wrap(true);

    // 1. Hardware snapshot inset
    let hw_inset = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    hw_inset.add_css_class("nd-inset");
    let hw_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(6)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let make_hw_cell = |cap: &str, val: &str| {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        let c = gtk4::Label::new(Some(cap));
        c.add_css_class("nd-caption");
        c.set_halign(gtk4::Align::Start);
        let v = gtk4::Label::new(Some(val));
        v.add_css_class("nd-row-title");
        v.add_css_class("nd-user-content");
        v.set_halign(gtk4::Align::Start);
        configure_ellipsize(&v, 28);
        cell.append(&c);
        cell.append(&v);
        cell
    };

    let os_name = niridesk_sys::fs_safe::read_string_bounded_strict(
        Path::new("/etc/os-release"),
        64 * 1024,
        false,
    )
    .ok()
    .and_then(|raw| parse_os_release_pretty_name(&raw))
    .unwrap_or_else(|| "Arch Linux".to_string());
    let cpu_name = read_proc_bounded("/proc/cpuinfo", 256 * 1024)
        .and_then(|raw| parse_cpuinfo_model(&raw))
        .unwrap_or_else(|| tr(loc, "未知处理器", "Unknown CPU").to_string());
    let gpu_infos: Vec<_> = initial
        .telemetry
        .as_ref()
        .map(|t| t.gpus.iter().map(|g| g.info.clone()).collect())
        .unwrap_or_default();
    let gpu_name = pick_primary_gpu(&gpu_infos)
        .map(|g| {
            if !g.model_name.trim().is_empty() {
                g.model_name.trim().to_string()
            } else {
                g.card_name.clone()
            }
        })
        .unwrap_or_else(|| tr(loc, "自动探测中", "Auto-detected").to_string());
    let clean_niri_ver = initial
        .niri_version
        .as_deref()
        .map(crate::window::window_build::sanitize_niri_version_input);
    let niri_ver = clean_niri_ver
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("Niri");

    hw_grid.attach(&make_hw_cell(tr(loc, "操作系统", "Operating System"), &os_name), 0, 0, 1, 1);
    hw_grid.attach(&make_hw_cell(tr(loc, "桌面合成器", "Compositor"), niri_ver), 1, 0, 1, 1);
    hw_grid.attach(&make_hw_cell(tr(loc, "处理器", "Processor"), &cpu_name), 0, 1, 1, 1);
    hw_grid.attach(&make_hw_cell(tr(loc, "主显示显卡", "Primary GPU"), &gpu_name), 1, 1, 1, 1);
    hw_inset.append(&hw_grid);

    // 2. 4-item readiness checklist (reusing `onboarding_strip` evaluators)
    let checks_hdr = build_group_label(tr(loc, "关键组件状态", "Key Components"));
    let list = build_list();

    let rows_spec: [(&str, &str, StudioTab, &'static str); 4] = [
        (
            tr(loc, "AUR 助手", "AUR Helper"),
            tr(loc, "检测", "Configure"),
            StudioTab::PackagesSecurity,
            "pkg-aur-onboarding",
        ),
        (
            tr(loc, "软件源镜像", "Mirrorlist"),
            tr(loc, "选择镜像", "Configure"),
            StudioTab::PackagesSecurity,
            "pkg-mirrorlist",
        ),
        (
            tr(loc, "中文输入法", "Input Method"),
            tr(loc, "去配好", "Configure"),
            StudioTab::DisplayInput,
            "input-fcitx5",
        ),
        (
            tr(loc, "默认终端", "Terminal"),
            tr(loc, "选择终端", "Choose"),
            StudioTab::Appearance,
            "appearance-terminal",
        ),
    ];

    let mut row_handles: Vec<(gtk4::Label, Option<gtk4::Label>)> = Vec::with_capacity(4);
    for (title, btn_label, tab, card_id) in rows_spec {
        let lr = build_list_row(
            None,
            title,
            Some(tr(loc, "正在检测…", "Checking...")),
            false,
        );
        lr.root.add_css_class("compact");
        let badge = gtk4::Label::new(None);
        set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "检查中", "Checking"));
        badge.set_valign(gtk4::Align::Center);
        let jump_btn = make_pill_button(btn_label, false);
        jump_btn.set_valign(gtk4::Align::Center);
        let jump_cb = Rc::clone(on_jump_card);
        jump_btn.connect_clicked(move |_| jump_cb(tab, card_id));
        lr.trailing.append(&badge);
        lr.trailing.append(&jump_btn);
        list.append(&lr.root);
        row_handles.push((badge, lr.subtitle));
    }

    // Spawn bounded off-thread probes (skipping nothing destructive; strictly read-only)
    let b0 = row_handles[0].0.downgrade();
    let s0 = row_handles[0].1.as_ref().map(|w| w.downgrade());
    let b1 = row_handles[1].0.downgrade();
    let s1 = row_handles[1].1.as_ref().map(|w| w.downgrade());
    let b2 = row_handles[2].0.downgrade();
    let s2 = row_handles[2].1.as_ref().map(|w| w.downgrade());
    let b3 = row_handles[3].0.downgrade();
    let s3 = row_handles[3].1.as_ref().map(|w| w.downgrade());

    coord.spawn_scoped(
        runtime,
        async move {
            let (aur, mir, ime, term) = tokio::join!(
                tokio::time::timeout(
                    OOBE_PROBE_TIMEOUT,
                    tokio::task::spawn_blocking(probe_aur_environment)
                ),
                tokio::time::timeout(
                    OOBE_PROBE_TIMEOUT,
                    tokio::task::spawn_blocking(probe_pacman_mirrorlist)
                ),
                tokio::time::timeout(
                    OOBE_PROBE_TIMEOUT,
                    tokio::task::spawn_blocking(probe_fcitx5_diagnostics)
                ),
                tokio::time::timeout(
                    OOBE_PROBE_TIMEOUT,
                    tokio::task::spawn_blocking(probe_terminal_studio_state)
                ),
            );
            (
                aur.ok().and_then(Result::ok),
                mir.ok().and_then(Result::ok),
                ime.ok().and_then(Result::ok),
                term.ok().and_then(Result::ok),
            )
        },
        move |(aur_opt, mir_opt, ime_opt, term_opt)| {
            if let (Some(aur), Some(b)) = (aur_opt, b0.upgrade()) {
                let sub = s0.as_ref().and_then(|w| w.upgrade());
                update_check_row(&b, sub.as_ref(), &evaluate_aur_helper_check(&aur, loc), loc);
            }
            if let (Some(mir), Some(b)) = (mir_opt, b1.upgrade()) {
                let sub = s1.as_ref().and_then(|w| w.upgrade());
                update_check_row(&b, sub.as_ref(), &evaluate_mirrorlist_check(&mir, loc), loc);
            }
            if let (Some(ime), Some(b)) = (ime_opt, b2.upgrade()) {
                let sub = s2.as_ref().and_then(|w| w.upgrade());
                update_check_row(&b, sub.as_ref(), &evaluate_fcitx5_check(&ime, loc), loc);
            }
            if let (Some(term), Some(b)) = (term_opt, b3.upgrade()) {
                let sub = s3.as_ref().and_then(|w| w.upgrade());
                update_check_row(&b, sub.as_ref(), &evaluate_terminal_check(&term, loc), loc);
            }
        },
    );

    page.append(&heading);
    page.append(&desc);
    page.append(&hw_inset);
    page.append(&checks_hdr);
    page.append(&list);
    page
}

/// Build Step 4 (`step-3`): 2-column grid of the 8 core spatial shortcuts.
pub(super) fn build_step_shortcuts(loc: UiLocale) -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 12);

    let heading = gtk4::Label::new(Some(tr(
        loc,
        "核心空间快捷键速览",
        "Core Spatial Shortcuts",
    )));
    heading.add_css_class("nd-section-title");
    heading.set_halign(gtk4::Align::Start);

    let desc = gtk4::Label::new(Some(tr(
        loc,
        "记住这 8 个按键即可流畅操控整个桌面，全部快捷键均可在“通知与快捷键”页自定义。",
        "These 8 bindings cover daily navigation. Every shortcut can be customized in Notifications & Keys.",
    )));
    desc.add_css_class("nd-caption");
    desc.set_halign(gtk4::Align::Start);
    desc.set_wrap(true);

    let grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    for (idx, spec) in OOBE_SHORTCUTS.into_iter().enumerate() {
        let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        tile.add_css_class("nd-tile");
        tile.set_hexpand(true);

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let kbd = gtk4::Label::new(Some(spec.keys));
        kbd.add_css_class("nd-kbd");
        kbd.add_css_class("nd-user-content");
        kbd.set_halign(gtk4::Align::Start);

        let title_txt = match loc {
            UiLocale::ZhCn => spec.title_zh,
            UiLocale::EnUs => spec.title_en,
        };
        let t = gtk4::Label::new(Some(title_txt));
        t.add_css_class("nd-row-title");
        t.set_halign(gtk4::Align::Start);
        configure_ellipsize(&t, 20);
        top.append(&kbd);
        top.append(&t);

        let d_txt = match loc {
            UiLocale::ZhCn => spec.desc_zh,
            UiLocale::EnUs => spec.desc_en,
        };
        let d = gtk4::Label::new(Some(d_txt));
        d.add_css_class("nd-caption");
        d.set_halign(gtk4::Align::Start);
        d.set_wrap(true);
        d.set_xalign(0.0);

        tile.append(&top);
        tile.append(&d);
        grid.attach(&tile, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
    }

    page.append(&heading);
    page.append(&desc);
    page.append(&grid);
    page
}
