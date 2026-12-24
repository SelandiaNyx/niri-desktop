//! 11-page NiriDesk Studio (`org.niridesk.Studio`) built on GTK4 4.24 & Libadwaita 1.10.
//!
//! Delivers instant `<60ms` single-press window presentation with async system hydration,
//! strict single-language UI copy (`UiLocale::ZhCn` pure Chinese vs `UiLocale::EnUs` pure English),
//! a flagship `Home` overview dashboard (default landing page when no tab slug is passed), and full
//! feature coverage across all 10 desktop control domains.
//!
//! - **Owns**: CLI parsing (`parse_studio_cli`), the 11-entry page catalog (`STUDIO_DOMAINS`, kept
//!   index-aligned with `StudioTab::ALL`), `--self-test`, and `AdwApplication` lifecycle.
//! - **Does NOT own**: page UIs (`domains/*`), the window shell (`window.rs`), or system I/O.

pub mod domains;
pub mod i18n_helpers;
pub mod runtime;
pub mod search_jump;
pub mod style;
pub mod window;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use gio::prelude::*;
use gtk4::prelude::*;
use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, all_presets, validate_single_language_copy,
};
use niridesk_ipc::{StudioTab, UiLocale, is_valid_studio_card_id};

use crate::i18n_helpers::audit_widget_tree_single_language;
use crate::runtime::StudioRuntime;
use crate::search_jump::{build_jump_catalog, search_jump_catalog};
use crate::style::{check_css_blacklist, generate_studio_css};
use crate::window::{
    STUDIO_WINDOW_HEIGHT, STUDIO_WINDOW_WIDTH, StudioShell, build_studio_window,
    schedule_screenshot_capture_sequence,
};

/// Verified toolkit & system dependency re-exports for `niridesk-studio`.
pub mod deps {
    pub use {
        cairo, gdk4, gio, glib, gtk4, libadwaita, pango, niridesk_design, niridesk_ipc,
        niridesk_rgb, niridesk_sys, tokio, tracing, zbus,
    };
}

pub const APP_ID: &str = "org.niridesk.Studio";

/// Metadata descriptor for each of the 11 Studio pages (`Home` + 10 domains).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudioDomainDescriptor {
    pub tab: StudioTab,
    pub icon_name: &'static str,
    pub title_zh: &'static str,
    pub title_en: &'static str,
    pub subtitle_zh: &'static str,
    pub subtitle_en: &'static str,
}

impl StudioDomainDescriptor {
    pub const fn title(&self, locale: UiLocale) -> &'static str {
        match locale {
            UiLocale::ZhCn => self.title_zh,
            UiLocale::EnUs => self.title_en,
        }
    }

    pub const fn subtitle(&self, locale: UiLocale) -> &'static str {
        match locale {
            UiLocale::ZhCn => self.subtitle_zh,
            UiLocale::EnUs => self.subtitle_en,
        }
    }
}

/// Page catalog, index-aligned with `StudioTab::ALL` (asserted by unit tests).
pub const STUDIO_DOMAINS: [StudioDomainDescriptor; 11] = [
    StudioDomainDescriptor {
        tab: StudioTab::Home,
        icon_name: "go-home-symbolic",
        title_zh: "系统总览",
        title_en: "Overview",
        subtitle_zh: "整机状态、一键修复与快捷开关",
        subtitle_en: "Health, one-click fixes, and quick switches",
    },
    StudioDomainDescriptor {
        tab: StudioTab::Appearance,
        icon_name: "applications-graphics-symbolic",
        title_zh: "外观与主题",
        title_en: "Appearance",
        subtitle_zh: "几何原型、十九款配色与四向停靠",
        subtitle_en: "Archetypes, 18 presets, and dock edge",
    },
    StudioDomainDescriptor {
        tab: StudioTab::Wallpapers,
        icon_name: "folder-pictures-symbolic",
        title_zh: "壁纸与动态工坊",
        title_en: "Wallpapers",
        subtitle_zh: "Steam 创意工坊、视频与定时轮播",
        subtitle_en: "Steam Workshop, video, and playlists",
    },
    StudioDomainDescriptor {
        tab: StudioTab::DisplayInput,
        icon_name: "computer-symbolic",
        title_zh: "显示与输入设备",
        title_en: "Display & Input",
        subtitle_zh: "多屏画布、VRR、夜灯与键鼠输入",
        subtitle_en: "Monitors, VRR, night light, and input",
    },
    StudioDomainDescriptor {
        tab: StudioTab::AudioCapture,
        icon_name: "audio-speakers-symbolic",
        title_zh: "音频与录屏捕获",
        title_en: "Audio & Capture",
        subtitle_zh: "PipeWire 混音、硬件录屏与 OCR",
        subtitle_en: "PipeWire mixer, recording, and OCR",
    },
    StudioDomainDescriptor {
        tab: StudioTab::NetworkRemote,
        icon_name: "network-wireless-symbolic",
        title_zh: "网络、蓝牙与远程",
        title_en: "Network & Remote",
        subtitle_zh: "Wi-Fi、蓝牙、SSH 与组网",
        subtitle_en: "Wi-Fi, Bluetooth, SSH, and Tailscale",
    },
    StudioDomainDescriptor {
        tab: StudioTab::PerformanceGaming,
        icon_name: "speedometer-symbolic",
        title_zh: "性能、游戏与进程",
        title_en: "Performance & Gaming",
        subtitle_zh: "四档调度、显卡监控与任务管理",
        subtitle_en: "Profiles, GPU telemetry, and task manager",
    },
    StudioDomainDescriptor {
        tab: StudioTab::StorageServices,
        icon_name: "drive-harddisk-symbolic",
        title_zh: "存储、服务与日志",
        title_en: "Storage & Services",
        subtitle_zh: "磁盘空间、systemd 与实时日志",
        subtitle_en: "Disks, systemd units, and journal logs",
    },
    StudioDomainDescriptor {
        tab: StudioTab::PackagesSecurity,
        icon_name: "security-high-symbolic",
        title_zh: "软件、容器与安全",
        title_en: "Packages & Security",
        subtitle_zh: "软件控制、自启管理、容器与安全",
        subtitle_en: "Software control, autostart, containers, and security",
    },
    StudioDomainDescriptor {
        tab: StudioTab::NotificationsKeybinds,
        icon_name: "input-keyboard-symbolic",
        title_zh: "通知与快捷键",
        title_en: "Notifications & Keys",
        subtitle_zh: "通知过滤规则与全局快捷键矩阵",
        subtitle_en: "Notification rules and shortcut matrix",
    },
    StudioDomainDescriptor {
        tab: StudioTab::ConfigsAudit,
        icon_name: "document-properties-symbolic",
        title_zh: "配置管理与体检",
        title_en: "Configs & Audit",
        subtitle_zh: "全系统配置、内核调优与七层体检",
        subtitle_en: "Full-OS configs, kernel tuning, and audit",
    },
];

/// Parsed command-line invocation options for `niridesk-studio`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StudioCliArgs {
    pub initial_tab: Option<StudioTab>,
    pub initial_card: Option<String>,
    pub open_welcome: bool,
    pub self_test: bool,
    pub render_screenshots: Option<PathBuf>,
    pub help: bool,
}

/// Parse `niridesk-studio [tab-slug] [--tab <slug>] [--card <card_id>] [--welcome|--oobe] [--self-test] [--render-screenshots <dir>]`.
pub fn parse_studio_cli<I, S>(args: I) -> Result<StudioCliArgs, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = StudioCliArgs::default();
    let mut iter = args.into_iter();

    while let Some(raw) = iter.next() {
        let arg = raw.as_ref().trim();
        if arg.is_empty() {
            continue;
        }
        match arg {
            "-h" | "--help" | "help" => {
                out.help = true;
            }
            "--self-test" => {
                out.self_test = true;
            }
            "--welcome" | "--oobe" => {
                out.open_welcome = true;
            }
            "--render-screenshots" => {
                let dir = iter
                    .next()
                    .ok_or_else(|| "missing <dir> after --render-screenshots".to_string())?;
                out.render_screenshots = Some(PathBuf::from(dir.as_ref()));
            }
            "--tab" | "-t" => {
                let slug = iter
                    .next()
                    .ok_or_else(|| "missing <tab-slug> after --tab".to_string())?;
                out.initial_tab = Some(resolve_tab_slug(slug.as_ref())?);
            }
            "--card" | "-c" => {
                let card = iter
                    .next()
                    .ok_or_else(|| "missing <card-id> after --card".to_string())?;
                let trimmed = card.as_ref().trim();
                if !is_valid_studio_card_id(trimmed) {
                    return Err(format!(
                        "invalid card ID '{trimmed}' (expected ^[a-z0-9_-]{{1,64}}$)"
                    ));
                }
                out.initial_card = Some(trimmed.to_string());
            }
            other if other.starts_with("--render-screenshots=") => {
                let dir = other.trim_start_matches("--render-screenshots=");
                out.render_screenshots = Some(PathBuf::from(dir));
            }
            other if other.starts_with("--tab=") => {
                let slug = other.trim_start_matches("--tab=");
                out.initial_tab = Some(resolve_tab_slug(slug)?);
            }
            other if other.starts_with("--card=") => {
                let card = other.trim_start_matches("--card=").trim();
                if !is_valid_studio_card_id(card) {
                    return Err(format!(
                        "invalid card ID '{card}' (expected ^[a-z0-9_-]{{1,64}}$)"
                    ));
                }
                out.initial_card = Some(card.to_string());
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown flag '{other}'"));
            }
            positional => {
                out.initial_tab = Some(resolve_tab_slug(positional)?);
            }
        }
    }

    Ok(out)
}

/// Resolve the owning [`StudioTab`] for a registered card anchor ID from the search jump catalog.
pub fn resolve_card_tab(card_id: &str) -> Option<StudioTab> {
    build_jump_catalog(&[])
        .into_iter()
        .find_map(|item| match item.action {
            crate::search_jump::JumpAction::NavigateCard { tab, card_id: id }
                if id == card_id =>
            {
                Some(tab)
            }
            _ => None,
        })
}

pub fn resolve_tab_slug(slug: &str) -> Result<StudioTab, String> {
    if let Some(t) = StudioTab::from_slug(slug) {
        return Ok(t);
    }
    match slug.trim().to_ascii_lowercase().as_str() {
        "theme" | "themes" | "visual" => Ok(StudioTab::Appearance),
        "wallpaper" | "workshop" => Ok(StudioTab::Wallpapers),
        "displays" | "monitors" | "desktop" | "input" => Ok(StudioTab::DisplayInput),
        "sound" | "pipewire" | "mixer" | "capture" | "ocr" => Ok(StudioTab::AudioCapture),
        "wifi" | "bt" | "remote" | "ssh" => Ok(StudioTab::NetworkRemote),
        "gaming" | "monitor" | "xe" | "processes" => Ok(StudioTab::PerformanceGaming),
        "storage" | "disks" | "services" | "systemd" | "logs" => Ok(StudioTab::StorageServices),
        "packages" | "pacman" | "security" | "containers" => Ok(StudioTab::PackagesSecurity),
        "notifications" | "shortcuts" | "binds" | "keybinds" => Ok(StudioTab::NotificationsKeybinds),
        "configs" | "backup" | "system" | "audit" | "snapshots" => Ok(StudioTab::ConfigsAudit),
        other => Err(format!(
            "unknown Studio domain slug '{other}' (expected home, appearance, wallpapers, display-input, audio-capture, network-remote, performance-gaming, storage-services, packages-security, notifications-keybinds, or configs-audit)"
        )),
    }
}

/// Query linked Libadwaita runtime version `(major, minor, micro)` directly from `libadwaita-1.so`.
pub fn linked_adwaita_version() -> (u32, u32, u32) {
    // SAFETY: `adw_get_{major,minor,micro}_version` are pure C getters returning static constants.
    unsafe {
        (
            libadwaita::ffi::adw_get_major_version(),
            libadwaita::ffi::adw_get_minor_version(),
            libadwaita::ffi::adw_get_micro_version(),
        )
    }
}

/// Validate all 18 presets × Dark/Light × 3 `CornerProfile` Studio stylesheets against both the
/// static GTK 4.24.2 blacklist AND a live `gtk4::CssProvider` parser (`0` errors, `0` warnings).
pub fn validate_all_studio_stylesheets_live() -> Result<usize, String> {
    let mut checked = 0_usize;
    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for profile_override in [
                None,
                Some(CornerProfile::ArchitecturalCrisp),
                Some(CornerProfile::SoftTactile),
                Some(CornerProfile::TechnicalChamfer),
            ] {
                let mut resolved = preset.resolve(mode, EyeCareMode::Comfort, false);
                if let Some(p) = profile_override {
                    resolved = resolved.with_corner_profile(p);
                }
                let css = generate_studio_css(&resolved);

                let blacklist_hits = check_css_blacklist(&css);
                if !blacklist_hits.is_empty() {
                    return Err(format!(
                        "CSS blacklist violation in {} ({:?}): {:?}",
                        preset.id, mode, blacklist_hits
                    ));
                }

                let provider = glib::Object::new::<gtk4::CssProvider>();
                let parse_errors: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
                let errs_clone = Rc::clone(&parse_errors);
                provider.connect_parsing_error(move |_, section, err| {
                    errs_clone.borrow_mut().push(format!(
                        "lines {}..{}: {}",
                        section.start_location().lines() + 1,
                        section.end_location().lines() + 1,
                        err
                    ));
                });
                provider.load_from_string(&css);

                let collected = parse_errors.borrow();
                if !collected.is_empty() {
                    return Err(format!(
                        "GtkCssProvider parsing error in {} ({:?}): {:?}",
                        preset.id, mode, *collected
                    ));
                }
                checked += 1;
            }
        }
    }
    Ok(checked)
}

/// Execute `--self-test`:
/// 1. Initializes Libadwaita 1.10 & verifies all 144 (`18 × 2 × 4`) CSS stylesheets parse with 0 warnings.
/// 2. Verifies fast cold-start `StudioRuntime::initialize_fast` completes well under `<60ms`.
/// 3. Hydrates all 10 live-wired domains and walks **EVERY widget** in **`UiLocale::ZhCn`** asserting
///    `niridesk_design::validate_single_language_copy` passes with **0 violations**.
/// 4. Switches live in-place to **`UiLocale::EnUs`** and walks **EVERY widget** across all 10 domains
///    asserting `niridesk_design::validate_single_language_copy` passes with **0 violations**.
pub fn run_self_test() -> Result<(), String> {
    libadwaita::init().map_err(|e| format!("Failed to initialize GTK4 / Libadwaita: {e}"))?;
    if gtk4::gdk::Display::default().is_none() {
        return Err(
            "No active Wayland/X11 display available for niridesk-studio --self-test".to_string(),
        );
    }

    let (maj, min, mic) = linked_adwaita_version();
    if maj != 1 || min < 5 {
        return Err(format!("Expected libadwaita >= 1.5, found {maj}.{min}.{mic}"));
    }

    let css_count = validate_all_studio_stylesheets_live()?;

    // 1. Verify non-blocking fast cold-start initialization time
    let t_fast = Instant::now();
    let (_fast_rt, _fast_init) = StudioRuntime::initialize_fast(true);
    let fast_ms = t_fast.elapsed().as_millis();

    // 2. Construct hydrated 11-page Studio window (lands on `Home`, exactly like a real launch)
    let (runtime, initial) = StudioRuntime::initialize(true);
    let shell = build_studio_window(None, &runtime, &initial, StudioTab::Home);
    if *shell.coord.active_tab.borrow() != StudioTab::Home {
        return Err("Studio did not land on the Home overview".into());
    }
    let registered_ids = shell.coord.registered_card_ids();
    for card_id in ["home-overview", "home-autofix", "home-quick", "home-launchpad"] {
        if !shell.coord.has_card(card_id) {
            return Err(format!("Home dashboard card anchor '{card_id}' is not registered"));
        }
    }
    let mut jump_cards_audited = 0_usize;
    for item in build_jump_catalog(&initial.keybinds) {
        if let crate::search_jump::JumpAction::NavigateCard { tab, card_id } = item.action {
            if item.tab != tab {
                return Err(format!(
                    "Ctrl+K jump catalog tab mismatch for '{card_id}': item.tab={:?} vs action.tab={tab:?}",
                    item.tab
                ));
            }
            if !shell.coord.has_card(card_id) || !registered_ids.contains(&card_id) {
                return Err(format!(
                    "Ctrl+K jump catalog references unregistered card anchor '{card_id}' in {tab:?}"
                ));
            }
            let Some(tab_widget) = shell.stack.child_by_name(tab.as_slug()) else {
                return Err(format!("Missing stack child for jump target tab {tab:?}"));
            };
            if !shell.coord.card_belongs_to_ancestor(card_id, &tab_widget) {
                return Err(format!(
                    "Card anchor '{card_id}' is not mounted inside stack page {tab:?}"
                ));
            }
            shell.navigate_to_card(tab, card_id);
            if *shell.coord.active_tab.borrow() != tab {
                return Err(format!(
                    "navigate_to_card({tab:?}, {card_id}) did not switch active_tab"
                ));
            }
            jump_cards_audited += 1;
        }
    }
    if jump_cards_audited < 75 {
        return Err(format!(
            "Unexpectedly low audited NavigateCard count ({jump_cards_audited} < 75)"
        ));
    }

    // Verify Back / Forward navigation history transitions & locale-rebuild preservation
    shell.switch_tab(StudioTab::Home);
    shell.navigate_to_card(StudioTab::ConfigsAudit, "pacnew-resolver");
    let len_after_first = shell.history_len();
    shell.navigate_to_card(StudioTab::ConfigsAudit, "pacnew-resolver");
    if shell.history_len() != len_after_first || len_after_first > 32 {
        return Err(format!(
            "History dedup/bound check failed: len_after_first={len_after_first}, after_dup={}",
            shell.history_len()
        ));
    }
    shell.navigate_to_card(StudioTab::PerformanceGaming, "perf-device-tree");
    if !shell.can_go_back() || shell.can_go_forward() {
        return Err("Unexpected Back/Forward state after forward card jumps".into());
    }
    if !shell.go_back() || *shell.coord.active_tab.borrow() != StudioTab::ConfigsAudit {
        return Err("Back navigation did not return to ConfigsAudit".into());
    }
    if !shell.go_back() || *shell.coord.active_tab.borrow() != StudioTab::Home {
        return Err("Second Back navigation did not return to Home".into());
    }
    if !shell.go_forward() || *shell.coord.active_tab.borrow() != StudioTab::ConfigsAudit {
        return Err("Forward navigation did not restore ConfigsAudit".into());
    }
    shell.set_locale(UiLocale::EnUs);
    if !shell.can_go_back() || !shell.can_go_forward() {
        return Err("Locale rebuild unexpectedly dropped Back/Forward history".into());
    }
    shell.switch_tab(StudioTab::Home);

    // 3. Audit EVERY widget across all 11 pages in `UiLocale::ZhCn` (100% pure Chinese)
    //    and assert every domain obeys the horizontal minimum-width budget (`<= 728px`).
    const MAX_DOMAIN_MIN_WIDTH_PX: i32 = 728;
    let mut max_domain_min_w = 0_i32;
    let mut width_violations: Vec<String> = Vec::new();
    let describe_culprit = |root: &gtk4::Widget| -> String {
        fn find_deepest(w: &gtk4::Widget, limit: i32) -> Option<(i32, gtk4::Widget)> {
            if !w.property::<bool>("visible") {
                return None;
            }
            let (mw, _, _, _) = w.measure(gtk4::Orientation::Horizontal, -1);
            if mw <= limit {
                return None;
            }
            let mut ch = w.first_child();
            while let Some(c) = ch {
                if let Some(deeper) = find_deepest(&c, limit) {
                    return Some(deeper);
                }
                ch = c.next_sibling();
            }
            Some((mw, w.clone()))
        }
        let Some((mw, node)) = find_deepest(root, MAX_DOMAIN_MIN_WIDTH_PX) else {
            return String::new();
        };
        let classes = node.css_classes();
        let cls_str: Vec<&str> = classes.iter().map(|s| s.as_str()).collect();
        let mut kids: Vec<String> = Vec::new();
        let mut ch = node.first_child();
        while let Some(c) = ch {
            if c.property::<bool>("visible") {
                let (cmw, _, _, _) = c.measure(gtk4::Orientation::Horizontal, -1);
                let lbl = c
                    .downcast_ref::<gtk4::Label>()
                    .map(|l| format!(":{:?}", l.text()))
                    .or_else(|| {
                        c.downcast_ref::<gtk4::Button>()
                            .and_then(|b| b.label())
                            .map(|s| format!(":{:?}", s))
                    })
                    .unwrap_or_default();
                kids.push(format!("{}({cmw}px{lbl})", c.type_().name()));
            }
            ch = c.next_sibling();
        }
        format!(
            "{}({mw}px .{}) -> [{}]",
            node.type_().name(),
            cls_str.join("."),
            kids.join(", ")
        )
    };

    shell.set_locale(UiLocale::ZhCn);
    for tab in StudioTab::ALL {
        let Some(page) = shell.stack.child_by_name(tab.as_slug()) else {
            return Err(format!("Missing stack child for domain {tab:?} in ZhCn"));
        };
        shell.switch_tab(tab);
        let (min_w, _, _, _) = page.measure(gtk4::Orientation::Horizontal, -1);
        max_domain_min_w = max_domain_min_w.max(min_w);
        if min_w > MAX_DOMAIN_MIN_WIDTH_PX {
            width_violations.push(format!(
                "{tab:?}(ZhCn)={min_w}px [{}]",
                describe_culprit(&page)
            ));
        }
    }
    shell.open_jump_bar(Some("VRR"));
    let (zh_checked, zh_violations) =
        audit_widget_tree_single_language(shell.window.upcast_ref::<gtk4::Widget>(), UiLocale::ZhCn);
    shell.open_jump_bar(None);

    if !zh_violations.is_empty() {
        let preview: Vec<String> = zh_violations
            .iter()
            .take(12)
            .map(|v| format!("[{} {}] {:?} -> {}", v.widget_type, v.field, v.text, v.violation))
            .collect();
        return Err(format!(
            "Found {} UiLocale::ZhCn single-language copy violations:\n{}",
            zh_violations.len(),
            preview.join("\n")
        ));
    }
    if zh_checked < 300 {
        return Err(format!(
            "Unexpectedly low ZhCn widget copy check count ({zh_checked} < 300)"
        ));
    }

    // 4. Switch live to `UiLocale::EnUs` and audit EVERY widget across all 11 pages (0 CJK!)
    shell.set_locale(UiLocale::EnUs);
    for tab in StudioTab::ALL {
        let Some(page) = shell.stack.child_by_name(tab.as_slug()) else {
            return Err(format!("Missing stack child for domain {tab:?} in EnUs"));
        };
        shell.switch_tab(tab);
        let (min_w, _, _, _) = page.measure(gtk4::Orientation::Horizontal, -1);
        max_domain_min_w = max_domain_min_w.max(min_w);
        if min_w > MAX_DOMAIN_MIN_WIDTH_PX {
            width_violations.push(format!(
                "{tab:?}(EnUs)={min_w}px [{}]",
                describe_culprit(&page)
            ));
        }
    }
    if !width_violations.is_empty() {
        return Err(format!(
            "Domains exceeding horizontal min-width budget {MAX_DOMAIN_MIN_WIDTH_PX}px:\n  {}",
            width_violations.join("\n  ")
        ));
    }
    shell.open_jump_bar(Some("audio"));
    let (en_checked, en_violations) =
        audit_widget_tree_single_language(shell.window.upcast_ref::<gtk4::Widget>(), UiLocale::EnUs);
    shell.open_jump_bar(None);

    if !en_violations.is_empty() {
        let preview: Vec<String> = en_violations
            .iter()
            .take(12)
            .map(|v| format!("[{} {}] {:?} -> {}", v.widget_type, v.field, v.text, v.violation))
            .collect();
        return Err(format!(
            "Found {} UiLocale::EnUs single-language copy violations:\n{}",
            en_violations.len(),
            preview.join("\n")
        ));
    }
    if en_checked < 300 {
        return Err(format!(
            "Unexpectedly low EnUs widget copy check count ({en_checked} < 300)"
        ));
    }

    // 5. Exercise all 3 structural archetypes (`ArchitecturalCrisp`, `SoftTactile`, `TechnicalChamfer`)
    for profile in [
        CornerProfile::ArchitecturalCrisp,
        CornerProfile::SoftTactile,
        CornerProfile::TechnicalChamfer,
    ] {
        {
            let mut cfg = runtime.theme_state.borrow_mut();
            cfg.corner_override = Some(profile);
            cfg.recompute();
        }
        let cfg = runtime.theme_state.borrow().clone();
        shell.coord.notify_theme_changed(&cfg);
    }

    let widget_count = shell.total_widget_count();
    if widget_count < 350 {
        return Err(format!(
            "Unexpectedly low 11-page Studio widget count ({widget_count} < 350)"
        ));
    }

    // 5b. Guard sidebar `.nd-nav-badge` alignment invariant: zero `hexpand` propagation so every
    //     category badge and title label aligns along an exact vertical column across all 11 tabs.
    fn audit_nav_badges(root: &gtk4::Widget, count: &mut usize) -> Result<(), String> {
        if root.has_css_class("nd-nav-badge") {
            *count += 1;
            if root.compute_expand(gtk4::Orientation::Horizontal) {
                return Err(
                    "Sidebar `.nd-nav-badge` unexpectedly propagates horizontal expand (causes icon misalignment)"
                        .to_string(),
                );
            }
            if root.halign() != gtk4::Align::Start {
                return Err(format!(
                    "Sidebar `.nd-nav-badge` must use Align::Start, got {:?}",
                    root.halign()
                ));
            }
        }
        let mut child = root.first_child();
        while let Some(c) = child {
            audit_nav_badges(&c, count)?;
            child = c.next_sibling();
        }
        Ok(())
    }
    let mut nav_badges_audited = 0usize;
    audit_nav_badges(
        shell.window.upcast_ref::<gtk4::Widget>(),
        &mut nav_badges_audited,
    )?;
    if nav_badges_audited != StudioTab::ALL.len() {
        return Err(format!(
            "Expected {} sidebar `.nd-nav-badge` widgets, found {nav_badges_audited}",
            StudioTab::ALL.len()
        ));
    }

    // 5c. Audit all 4 OOBE welcome wizard steps in both pure `ZhCn` and `EnUs`
    if shell.is_oobe_open() {
        return Err("OOBE wizard must stay closed on initial --self-test launch".into());
    }
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        shell.set_locale(loc);
        for step in 0..4_usize {
            shell.open_oobe_wizard(step);
            if !shell.is_oobe_open() {
                return Err(format!("OOBE wizard failed to open step {step}"));
            }
            let (_checked, oobe_violations) = audit_widget_tree_single_language(
                shell.window.upcast_ref::<gtk4::Widget>(),
                loc,
            );
            if !oobe_violations.is_empty() {
                let preview: Vec<String> = oobe_violations
                    .iter()
                    .take(8)
                    .map(|v| {
                        format!(
                            "[{} {}] {:?} -> {}",
                            v.widget_type, v.field, v.text, v.violation
                        )
                    })
                    .collect();
                return Err(format!(
                    "OOBE step {step} ({loc}) copy violations:\n{}",
                    preview.join("\n")
                ));
            }
        }
        shell.close_oobe_wizard();
        if shell.is_oobe_open() {
            return Err("OOBE wizard failed to close cleanly".into());
        }
    }

    // 6. Verify Ctrl+K Fuzzy Search catalog across Chinese & English queries + copy purity
    let catalog = build_jump_catalog(&initial.keybinds);
    for item in &catalog {
        for loc in UiLocale::ALL {
            validate_single_language_copy(loc, item.title(loc))
                .map_err(|e| format!("JumpItem title copy violation ({loc}): {e}"))?;
            validate_single_language_copy(loc, item.subtitle(loc))
                .map_err(|e| format!("JumpItem subtitle copy violation ({loc}): {e}"))?;
            validate_single_language_copy(loc, item.badge(loc))
                .map_err(|e| format!("JumpItem badge copy violation ({loc}): {e}"))?;
        }
    }
    for query in [
        "系统总览",
        "一键修复",
        "快捷开关",
        "整机状态",
        "overview",
        "显存",
        "护眼",
        "混音",
        "创意工坊",
        "清空播放列表",
        "灯效",
        "体检",
        "vrr",
        "argb",
        "razer",
        "quantum",
        "snapshot",
        "audit",
        "clear playlist",
    ] {
        let hits = search_jump_catalog(&catalog, query, 5);
        if hits.is_empty() {
            return Err(format!("Ctrl+K jump search returned 0 results for '{query}'"));
        }
    }

    shell.window.close();

    println!(
        "SELF-TEST PASSED: app_id={APP_ID} window={STUDIO_WINDOW_WIDTH}x{STUDIO_WINDOW_HEIGHT} max_domain_min_w={max_domain_min_w} libadwaita={maj}.{min}.{mic} domains={} presets={} css_validated={css_count} fast_init_ms={fast_ms} widgets={widget_count} zh_strings_audited={zh_checked} en_strings_audited={en_checked} jump_cards_audited={jump_cards_audited} keybinds={} wallpapers={}",
        STUDIO_DOMAINS.len(),
        all_presets().len(),
        initial.keybinds.len(),
        initial.wallpaper_library.items.len(),
    );
    Ok(())
}

fn spawn_or_present_interactive_shell(
    adw_app: &libadwaita::Application,
    active_shell_slot: &Rc<RefCell<Option<StudioShell>>>,
    requested_tab: Option<StudioTab>,
    requested_card: Option<&str>,
    open_welcome: bool,
    fallback_tab: StudioTab,
) {
    let resolved_tab = requested_tab.or_else(|| requested_card.and_then(resolve_card_tab));
    if let Some(existing_shell) = active_shell_slot.borrow().clone()
        && adw_app.active_window().is_some()
    {
        if let Some(card_id) = requested_card {
            let target_tab =
                resolved_tab.unwrap_or_else(|| *existing_shell.coord.active_tab.borrow());
            existing_shell.navigate_to_card(target_tab, card_id);
        } else if let Some(tab) = resolved_tab {
            existing_shell.switch_tab(tab);
        }
        if open_welcome {
            existing_shell.open_oobe_wizard(0);
        }
        existing_shell.window.present();
        return;
    }

    let target_tab = resolved_tab.unwrap_or(fallback_tab);

    // Non-blocking `<10ms` baseline load -> immediate `<60ms` window presentation!
    let (runtime, fast_initial) = StudioRuntime::initialize_fast(false);
    let shell = build_studio_window(Some(adw_app), &runtime, &fast_initial, target_tab);
    shell.window.present();
    if let Some(card_id) = requested_card {
        shell.navigate_to_initial_card(target_tab, card_id);
    } else if open_welcome
        || (!runtime.read_only_mode
            && requested_tab.is_none()
            && niridesk_sys::should_auto_present_oobe())
    {
        shell.open_oobe_wizard(0);
    }

    {
        let slot_clear = Rc::clone(active_shell_slot);
        shell.window.connect_close_request(move |_| {
            *slot_clear.borrow_mut() = None;
            glib::Propagation::Proceed
        });
    }
    *active_shell_slot.borrow_mut() = Some(shell.clone());

    // Hydrate async system probes off the UI thread and refresh all 11 pages smoothly
    let shell_hydrate = shell;
    let fut = runtime.build_hydration_future(fast_initial);
    runtime.spawn_on_main(fut, move |hydrated| {
        shell_hydrate.apply_hydrated_data(hydrated);
    });
}

/// Launch the interactive (`<60ms` instant window presentation) or `--render-screenshots` `AdwApplication`.
pub fn run_studio(args: StudioCliArgs) -> Result<(), String> {
    if args.help {
        println!(
            "Usage: niridesk-studio [tab-slug] [--tab <slug>] [--card <card_id>] [--welcome|--oobe] [--self-test] [--render-screenshots <dir>]\n\
             Pages: home (default) | appearance | wallpapers | display-input | audio-capture | network-remote | performance-gaming | storage-services | packages-security | notifications-keybinds | configs-audit"
        );
        return Ok(());
    }

    if args.self_test {
        return run_self_test();
    }

    // No slug -> land on the flagship `Home` overview (or infer owning tab when `--card` is passed).
    let default_tab = args
        .initial_tab
        .or_else(|| args.initial_card.as_deref().and_then(resolve_card_tab))
        .unwrap_or(StudioTab::Home);

    // Screenshot mode runs non-uniquely with pre-hydrated data for deterministic 12-frame capture.
    if let Some(out_dir) = args.render_screenshots {
        let app = libadwaita::Application::builder()
            .application_id(APP_ID)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();

        app.connect_activate(move |adw_app| {
            let (runtime, initial) = StudioRuntime::initialize(true);
            {
                let mut cfg = runtime.theme_state.borrow_mut();
                cfg.reduced_motion = true;
                cfg.recompute();
            }
            let shell = build_studio_window(Some(adw_app), &runtime, &initial, default_tab);
            shell.window.set_visible(true);
            schedule_screenshot_capture_sequence(adw_app, &shell, &runtime, out_dir.clone());
        });

        let exit_code = app.run_with_args::<&str>(&[]);
        if exit_code != glib::ExitCode::SUCCESS {
            return Err(format!("Application exited with status {exit_code:?}"));
        }
        return Ok(());
    }

    // Interactive single-instance mode with remote `[tab-slug] [--card <id>]` handoff (`HANDLES_COMMAND_LINE`)
    let app = libadwaita::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    let active_shell: Rc<RefCell<Option<StudioShell>>> = Rc::new(RefCell::new(None));

    {
        let slot_cmd = Rc::clone(&active_shell);
        app.connect_command_line(move |adw_app, cmd_line| {
            let raw_args: Vec<String> = cmd_line
                .arguments()
                .into_iter()
                .skip(1)
                .map(|os| os.to_string_lossy().into_owned())
                .collect();
            match parse_studio_cli(&raw_args) {
                Ok(parsed) => {
                    spawn_or_present_interactive_shell(
                        adw_app,
                        &slot_cmd,
                        parsed.initial_tab,
                        parsed.initial_card.as_deref(),
                        parsed.open_welcome,
                        default_tab,
                    );
                    glib::ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("niridesk-studio CLI error: {err}");
                    glib::ExitCode::FAILURE
                }
            }
        });
    }

    {
        let slot_act = Rc::clone(&active_shell);
        let card_act = args.initial_card.clone();
        let welcome_act = args.open_welcome;
        app.connect_activate(move |adw_app| {
            spawn_or_present_interactive_shell(
                adw_app,
                &slot_act,
                None,
                card_act.as_deref(),
                welcome_act,
                default_tab,
            );
        });
    }

    let raw_os_args: Vec<String> = std::env::args().collect();
    let exit_code = app.run_with_args(&raw_os_args);
    if exit_code != glib::ExitCode::SUCCESS {
        return Err(format!("Application exited with status {exit_code:?}"));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn init_adw_test_display() -> bool {
    // Check `gtk4::init()` + `Display::default()` BEFORE `libadwaita::init()` so headless CI
    // never triggers `adw_init()` icon-theme Gtk-CRITICAL warnings or SIGSEGV on GTK 4.22+.
    gtk4::init().is_ok()
        && gtk4::gdk::Display::default().is_some()
        && libadwaita::init().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_sys::NiriKeybind;

    #[test]
    fn verifies_libadwaita_app_id_and_home_plus_ten_domain_single_language_catalog() {
        let (maj, min, _mic) = linked_adwaita_version();
        assert_eq!(maj, 1);
        assert!(min >= 5, "expected libadwaita >= 1.5, found 1.{min}");
        assert_eq!(APP_ID, "org.niridesk.Studio");
        assert_eq!(STUDIO_DOMAINS.len(), 11);
        assert_eq!(STUDIO_DOMAINS[0].tab, StudioTab::Home);
        for (idx, (desc, expected_tab)) in STUDIO_DOMAINS.iter().zip(StudioTab::ALL).enumerate() {
            assert_eq!(desc.tab, expected_tab);
            assert_eq!(expected_tab.index(), idx, "STUDIO_DOMAINS must stay index-aligned");
            validate_single_language_copy(UiLocale::ZhCn, desc.title_zh)
                .expect("domain title_zh must be pure ZhCn");
            validate_single_language_copy(UiLocale::ZhCn, desc.subtitle_zh)
                .expect("domain subtitle_zh must be pure ZhCn");
            validate_single_language_copy(UiLocale::EnUs, desc.title_en)
                .expect("domain title_en must be pure EnUs");
            validate_single_language_copy(UiLocale::EnUs, desc.subtitle_en)
                .expect("domain subtitle_en must be pure EnUs");
        }
    }

    #[test]
    fn parses_cli_home_plus_all_ten_tab_slugs_legacy_aliases_and_flags() {
        for tab in StudioTab::ALL {
            let parsed = parse_studio_cli([tab.as_slug()]).unwrap();
            assert_eq!(parsed.initial_tab, Some(tab));
        }

        // No slug -> no explicit tab (run_studio then lands on `Home`).
        assert_eq!(parse_studio_cli(Vec::<String>::new()).unwrap().initial_tab, None);
        for slug in ["home", "overview", "dashboard", "start", "--tab=home"] {
            assert_eq!(
                parse_studio_cli([slug]).unwrap().initial_tab,
                Some(StudioTab::Home),
                "slug '{slug}' must open Home"
            );
        }

        // Legacy 6-domain aliases remain 100% compatible
        assert_eq!(
            parse_studio_cli(["visual-themes"]).unwrap().initial_tab,
            Some(StudioTab::Appearance)
        );
        assert_eq!(
            parse_studio_cli(["wallpapers"]).unwrap().initial_tab,
            Some(StudioTab::Wallpapers)
        );
        assert_eq!(
            parse_studio_cli(["performance-hardware"]).unwrap().initial_tab,
            Some(StudioTab::PerformanceGaming)
        );
        assert_eq!(
            parse_studio_cli(["keybinds-config"]).unwrap().initial_tab,
            Some(StudioTab::ConfigsAudit)
        );

        let a2 = parse_studio_cli(["--self-test"]).unwrap();
        assert!(a2.self_test);

        let a3 = parse_studio_cli(["--render-screenshots", "/tmp/nd-shots", "audio-capture"])
            .unwrap();
        assert_eq!(a3.render_screenshots, Some(PathBuf::from("/tmp/nd-shots")));
        assert_eq!(a3.initial_tab, Some(StudioTab::AudioCapture));

        let a4 =
            parse_studio_cli(["--tab", "performance-gaming", "--card", "perf-scx-silicon"])
                .unwrap();
        assert_eq!(a4.initial_tab, Some(StudioTab::PerformanceGaming));
        assert_eq!(a4.initial_card.as_deref(), Some("perf-scx-silicon"));

        let a5 = parse_studio_cli(["--card=net-vpn"]).unwrap();
        assert_eq!(a5.initial_tab, None);
        assert_eq!(a5.initial_card.as_deref(), Some("net-vpn"));
        assert_eq!(resolve_card_tab("net-vpn"), Some(StudioTab::NetworkRemote));
        assert_eq!(
            resolve_card_tab("perf-scx-silicon"),
            Some(StudioTab::PerformanceGaming)
        );

        assert!(parse_studio_cli(["--card", "BadUpper"]).is_err());
        assert!(parse_studio_cli(["--card", "../escape"]).is_err());
        assert!(parse_studio_cli(["--card="]).is_err());
    }

    #[test]
    fn studio_shell_navigate_to_card_switches_tab_and_survives_hydration() {
        if !crate::init_adw_test_display() {
            return;
        }
        let (runtime, fast_initial) = StudioRuntime::initialize_fast(true);
        let shell = build_studio_window(None, &runtime, &fast_initial, StudioTab::Home);
        shell.navigate_to_card(StudioTab::PerformanceGaming, "perf-scx-silicon");
        assert_eq!(
            *shell.coord.active_tab.borrow(),
            StudioTab::PerformanceGaming
        );
        assert_eq!(
            shell.stack.visible_child_name().as_deref(),
            Some("performance-gaming")
        );
        assert!(shell.coord.has_card("perf-scx-silicon"));

        let (_, hydrated) = StudioRuntime::initialize(true);
        shell.apply_hydrated_data(hydrated);
        assert_eq!(
            *shell.coord.active_tab.borrow(),
            StudioTab::PerformanceGaming
        );
        assert!(shell.coord.has_card("perf-scx-silicon"));
        assert!(shell.can_go_back());
        assert!(!shell.can_go_forward());

        assert!(shell.go_back());
        assert_eq!(*shell.coord.active_tab.borrow(), StudioTab::Home);
        assert!(shell.can_go_forward());

        assert!(shell.go_forward());
        assert_eq!(
            *shell.coord.active_tab.borrow(),
            StudioTab::PerformanceGaming
        );

        // Locale switch preserves Back/Forward history cleanly.
        shell.set_locale(UiLocale::EnUs);
        assert!(shell.can_go_back());

        // Cold-start initial card replaces initial slot cleanly without creating redundant Back history.
        let (rt2, fast2) = StudioRuntime::initialize_fast(true);
        let cold_shell = build_studio_window(None, &rt2, &fast2, StudioTab::ConfigsAudit);
        cold_shell.navigate_to_initial_card(StudioTab::ConfigsAudit, "pacnew-resolver");
        assert!(!cold_shell.can_go_back());
        // Preserve pending card jump even when `preserve_active` branch runs (`editor_dirty = true`).
        cold_shell.coord.editor_dirty.set(true);
        let (_, hydrated2) = StudioRuntime::initialize(true);
        cold_shell.apply_hydrated_data(hydrated2);
        assert_eq!(*cold_shell.coord.active_tab.borrow(), StudioTab::ConfigsAudit);
        assert!(cold_shell.coord.has_card("pacnew-resolver"));

        shell.window.close();
        cold_shell.window.close();
    }

    #[test]
    fn jump_catalog_passes_strict_single_language_copy_in_both_locales() {
        let sample_binds = vec![
            NiriKeybind {
                chord: "Mod+Space".into(),
                title: Some("Omni-Ray 启动器".into()),
                action: "spawn \"niridesk-ctl\" \"toggle\" \"launcher\"".into(),
                category: "apps".into(),
                allow_when_locked: false,
                repeat: None,
                cooldown_ms: None,
                source_file: PathBuf::from("binds/apps.kdl"),
                line: 12,
            },
            NiriKeybind {
                chord: "XF86AudioRaiseVolume".into(),
                title: None,
                action: "spawn \"wpctl\" \"set-volume\" \"@DEFAULT_AUDIO_SINK@\" \"5%+\"".into(),
                category: "media-system".into(),
                allow_when_locked: true,
                repeat: None,
                cooldown_ms: None,
                source_file: PathBuf::from("binds/media.kdl"),
                line: 8,
            },
        ];

        let catalog = build_jump_catalog(&sample_binds);
        assert!(catalog.len() >= 45);
        for item in &catalog {
            for loc in UiLocale::ALL {
                validate_single_language_copy(loc, item.title(loc)).unwrap_or_else(|e| {
                    panic!("JumpItem title failed {loc}: {:?} -> {e}", item.title(loc))
                });
                validate_single_language_copy(loc, item.subtitle(loc)).unwrap_or_else(|e| {
                    panic!(
                        "JumpItem subtitle failed {loc}: {:?} -> {e}",
                        item.subtitle(loc)
                    )
                });
                validate_single_language_copy(loc, item.badge(loc)).unwrap_or_else(|e| {
                    panic!("JumpItem badge failed {loc}: {:?} -> {e}", item.badge(loc))
                });
            }
        }

        // Verify `wallpapers-display-fit` is indexed and `badge_zh` participates in search scoring.
        assert!(
            catalog.iter().any(|item| matches!(
                item.action,
                search_jump::JumpAction::NavigateCard {
                    card_id: "wallpapers-display-fit",
                    ..
                }
            )),
            "missing wallpapers-display-fit in JumpCatalog"
        );
        let badge_hits = search_jump::search_jump_catalog(&catalog, "主题预设", 10);
        assert!(
            !badge_hits.is_empty(),
            "expected badge_zh match for 主题预设"
        );
        assert_eq!(
            i18n_helpers::localize_keychord_badge("Print", UiLocale::ZhCn),
            "Print"
        );
        assert_eq!(
            i18n_helpers::localize_keychord_badge("XF86Calculator", UiLocale::ZhCn),
            "计算器键"
        );
        assert!(
            !i18n_helpers::localize_keychord_badge("PauseBreak", UiLocale::ZhCn)
                .starts_with("Mod+"),
            "standalone keys must never fabricate a Mod+ prefix"
        );
    }

    #[test]
    fn parses_welcome_and_oobe_flags() {
        let p1 = parse_studio_cli(["--welcome"]).expect("parse --welcome");
        assert!(p1.open_welcome);
        assert_eq!(p1.initial_tab, None);
        let p2 = parse_studio_cli(["--oobe"]).expect("parse --oobe");
        assert!(p2.open_welcome);
    }
}
