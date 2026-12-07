//! 6-Domain Spatial Studio (`com.selandianyx.Studio`) built on GTK4 4.24 & Libadwaita 1.10.
//!
//! Consolidates the legacy 25-tab GTK3 panel into 6 orthogonal domains wired live to
//! `selandia-sys`, `selandia-design`, and `selandia-ipc`.

pub mod domains;
pub mod runtime;
pub mod search_jump;
pub mod style;
pub mod window;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gio::prelude::*;
use gtk4::prelude::*;
use selandia_design::{ColorMode, CornerProfile, EyeCareMode, all_presets};
use selandia_ipc::StudioTab;

use crate::runtime::StudioRuntime;
use crate::search_jump::{build_jump_catalog, search_jump_catalog};
use crate::style::{check_css_blacklist, generate_studio_css};
use crate::window::{
    STUDIO_WINDOW_HEIGHT, STUDIO_WINDOW_WIDTH, build_studio_window,
    schedule_screenshot_capture_sequence,
};

/// Verified toolkit & system dependency re-exports for `selandia-studio`.
pub mod deps {
    pub use {
        cairo, gdk4, gio, glib, gtk4, libadwaita, pango, selandia_design, selandia_ipc,
        selandia_sys, tokio, tracing, zbus,
    };
}

pub const APP_ID: &str = "com.selandianyx.Studio";

/// Metadata descriptor for each of the 6 consolidated Studio domains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudioDomainDescriptor {
    pub tab: StudioTab,
    pub icon_name: &'static str,
    pub title_en: &'static str,
    pub title_zh: &'static str,
    pub subtitle_zh: &'static str,
    pub subtitle_en: &'static str,
}

pub const STUDIO_DOMAINS: [StudioDomainDescriptor; 6] = [
    StudioDomainDescriptor {
        tab: StudioTab::VisualThemes,
        icon_name: "applications-graphics-symbolic",
        title_en: "Visual & Themes",
        title_zh: "视觉与主题工坊",
        subtitle_zh: "结构原型 · AAA 配色 · 壁纸",
        subtitle_en: "Architectural geometry profiles, WCAG AAA palettes, wallpaper, and cross-app sync",
    },
    StudioDomainDescriptor {
        tab: StudioTab::DisplayLayout,
        icon_name: "video-display-symbolic",
        title_en: "Display & Viewport",
        title_zh: "显示与滚动视口",
        subtitle_zh: "多屏画布 · 1.25x · VRR · 背光",
        subtitle_en: "Output resolution, VRR, fractional scale, column proportions, and Nyx Rail dock",
    },
    StudioDomainDescriptor {
        tab: StudioTab::AudioStreams,
        icon_name: "audio-speakers-symbolic",
        title_en: "Audio & Streams",
        title_zh: "音频与混音路由",
        subtitle_zh: "声卡 · 150% 超分 · 应用混音",
        subtitle_en: "PipeWire sinks, sources, per-app streams, over-amplification, and low-latency quantum",
    },
    StudioDomainDescriptor {
        tab: StudioTab::NetworkBluetooth,
        icon_name: "network-wireless-symbolic",
        title_en: "Network & Bluetooth",
        title_zh: "网络与蓝牙连接",
        subtitle_zh: "Wi-Fi 扫描 · VPN · 外设电量",
        subtitle_en: "NetworkManager Wi-Fi/Ethernet profiles and BlueZ device pairing",
    },
    StudioDomainDescriptor {
        tab: StudioTab::PerformanceHardware,
        icon_name: "speedometer-symbolic",
        title_en: "Performance & Xe HUD",
        title_zh: "性能与锐炫硬件舱",
        subtitle_zh: "四档调度 · Ultra 7 · Arc B580",
        subtitle_en: "4-stage EPP profiles, auto-gaming detection, CPU/Arc B580 live telemetry",
    },
    StudioDomainDescriptor {
        tab: StudioTab::KeybindsConfig,
        icon_name: "input-keyboard-symbolic",
        title_en: "Keybinds & KDL Config",
        title_zh: "快捷键与配置快照",
        subtitle_zh: "和弦检索 · KDL 校验 · 快照",
        subtitle_en: "Searchable Niri keybindings, atomic KDL validation, and rollback snapshots",
    },
];

/// Parsed command-line invocation options for `selandia-studio`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StudioCliArgs {
    pub initial_tab: Option<StudioTab>,
    pub self_test: bool,
    pub render_screenshots: Option<PathBuf>,
    pub help: bool,
}

/// Parse `selandia-studio [tab-slug] [--self-test] [--render-screenshots <dir>]`.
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
            other if other.starts_with("--render-screenshots=") => {
                let dir = other.trim_start_matches("--render-screenshots=");
                out.render_screenshots = Some(PathBuf::from(dir));
            }
            other if other.starts_with("--tab=") => {
                let slug = other.trim_start_matches("--tab=");
                out.initial_tab = Some(resolve_tab_slug(slug)?);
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

pub fn resolve_tab_slug(slug: &str) -> Result<StudioTab, String> {
    if let Some(t) = StudioTab::from_slug(slug) {
        return Ok(t);
    }
    match slug.trim().to_ascii_lowercase().as_str() {
        "wallpapers" | "wallpaper" | "theme" => Ok(StudioTab::VisualThemes),
        "displays" | "monitors" | "desktop" => Ok(StudioTab::DisplayLayout),
        "sound" | "pipewire" | "mixer" => Ok(StudioTab::AudioStreams),
        "wifi" | "bt" => Ok(StudioTab::NetworkBluetooth),
        "gaming" | "monitor" | "xe" => Ok(StudioTab::PerformanceHardware),
        "shortcuts" | "binds" | "configs" | "backup" | "system" => Ok(StudioTab::KeybindsConfig),
        other => Err(format!(
            "unknown Studio domain slug '{other}' (expected visual-themes, display-layout, audio-streams, network-bluetooth, performance-hardware, or keybinds-config)"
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

/// Validate all 6 presets × Dark/Light × 3 `CornerProfile` Studio stylesheets against both the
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
                    resolved.corner_profile = p;
                    resolved.geometry = p.geometry();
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

/// Execute `--self-test`: initializes Libadwaita 1.10, validates all CSS stylesheets with 0 errors,
/// constructs all 6 live-wired domains, verifies widget counts & `Ctrl+K` search, and returns `Ok(())`.
pub fn run_self_test() -> Result<(), String> {
    libadwaita::init().map_err(|e| format!("Failed to initialize GTK4 / Libadwaita: {e}"))?;

    let (maj, min, mic) = linked_adwaita_version();
    if maj != 1 || min < 10 {
        return Err(format!("Expected libadwaita >= 1.10, found {maj}.{min}.{mic}"));
    }

    let css_count = validate_all_studio_stylesheets_live()?;

    let (runtime, initial) = StudioRuntime::initialize(true);
    let shell = build_studio_window(None, &runtime, &initial, StudioTab::VisualThemes);

    // Verify all 6 domains exist in Stack and switch cleanly
    for tab in StudioTab::ALL {
        if shell.stack.child_by_name(tab.as_slug()).is_none() {
            return Err(format!("Missing stack child for domain {:?}", tab));
        }
        shell.switch_tab(tab);
    }

    // Exercise all 3 structural archetypes (`ArchitecturalCrisp`, `SoftTactile`, `TechnicalChamfer`)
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
    if widget_count < 160 {
        return Err(format!(
            "Unexpectedly low Studio widget count ({widget_count} < 160)"
        ));
    }

    // Verify Ctrl+K Bilingual Fuzzy Search catalog across Chinese & English queries
    let catalog = build_jump_catalog(&initial.keybinds);
    for query in ["显存", "护眼", "混音", "vrr", "quantum", "snapshot"] {
        let hits = search_jump_catalog(&catalog, query, 5);
        if hits.is_empty() {
            return Err(format!("Ctrl+K jump search returned 0 results for '{query}'"));
        }
    }

    shell.window.close();

    println!(
        "SELF-TEST PASSED: app_id={APP_ID} window={STUDIO_WINDOW_WIDTH}x{STUDIO_WINDOW_HEIGHT} libadwaita={maj}.{min}.{mic} domains={} css_validated={css_count} widgets={widget_count} keybinds={} wallpapers={}",
        STUDIO_DOMAINS.len(),
        initial.keybinds.len(),
        initial.wallpapers.len(),
    );
    Ok(())
}

/// Launch the interactive or `--render-screenshots` `AdwApplication`.
pub fn run_studio(args: StudioCliArgs) -> Result<(), String> {
    if args.help {
        println!(
            "Usage: selandia-studio [tab-slug] [--self-test] [--render-screenshots <dir>]\n\
             Domains: visual-themes | display-layout | audio-streams | network-bluetooth | performance-hardware | keybinds-config"
        );
        return Ok(());
    }

    if args.self_test {
        return run_self_test();
    }

    let screenshot_mode = args.render_screenshots.is_some();
    let app_flags = if screenshot_mode {
        gio::ApplicationFlags::NON_UNIQUE
    } else {
        gio::ApplicationFlags::FLAGS_NONE
    };

    let app = libadwaita::Application::builder()
        .application_id(APP_ID)
        .flags(app_flags)
        .build();

    let initial_tab = args.initial_tab.unwrap_or(StudioTab::VisualThemes);
    let screenshots_dir = args.render_screenshots;

    app.connect_activate(move |adw_app| {
        if !screenshot_mode
            && let Some(existing) = adw_app.active_window()
        {
            existing.present();
            return;
        }

        let (runtime, initial) = StudioRuntime::initialize(screenshot_mode);
        let shell = build_studio_window(Some(adw_app), &runtime, &initial, initial_tab);

        if let Some(ref out_dir) = screenshots_dir {
            shell.window.set_visible(true);
            schedule_screenshot_capture_sequence(adw_app, &shell, &runtime, out_dir.clone());
        } else {
            shell.window.present();
        }
    });

    // Pass empty argv slice to Gio because `parse_studio_cli` already handled custom flags cleanly.
    let exit_code = app.run_with_args::<&str>(&[]);
    if exit_code != glib::ExitCode::SUCCESS {
        return Err(format!("Application exited with status {exit_code:?}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_sys::NiriKeybind;

    #[test]
    fn verifies_libadwaita_1_10_app_id_and_six_domain_catalog() {
        let (maj, min, _mic) = linked_adwaita_version();
        assert_eq!(maj, 1);
        assert!(min >= 10, "expected libadwaita >= 1.10, found 1.{min}");
        assert_eq!(APP_ID, "com.selandianyx.Studio");
        assert_eq!(STUDIO_DOMAINS.len(), 6);
        for (desc, expected_tab) in STUDIO_DOMAINS.iter().zip(StudioTab::ALL) {
            assert_eq!(desc.tab, expected_tab);
            assert!(!desc.title_en.is_empty());
            assert!(!desc.title_zh.is_empty());
            assert!(!desc.subtitle_zh.is_empty());
        }
    }

    #[test]
    fn parses_cli_tab_slugs_self_test_and_render_screenshots() {
        let a1 = parse_studio_cli(["performance-hardware"]).unwrap();
        assert_eq!(a1.initial_tab, Some(StudioTab::PerformanceHardware));
        assert!(!a1.self_test);

        let a2 = parse_studio_cli(["--self-test"]).unwrap();
        assert!(a2.self_test);

        let a3 = parse_studio_cli(["--render-screenshots", "/tmp/nyx-shots", "audio"]).unwrap();
        assert_eq!(a3.render_screenshots, Some(PathBuf::from("/tmp/nyx-shots")));
        assert_eq!(a3.initial_tab, Some(StudioTab::AudioStreams));

        let a4 = parse_studio_cli(["appearance"]).unwrap();
        assert_eq!(a4.initial_tab, Some(StudioTab::VisualThemes));

        assert!(parse_studio_cli(["--unknown-flag"]).is_err());
    }

    #[test]
    fn all_studio_stylesheets_pass_gtk4_24_blacklist_and_css_provider_zero_errors() {
        let count = validate_all_studio_stylesheets_live().expect("all studio CSS sheets valid");
        assert_eq!(count, 48, "expected 6 presets * 2 polarities * 4 profile variants = 48");
    }

    #[test]
    fn ctrl_k_bilingual_jump_bar_ranks_chinese_english_presets_and_chords() {
        let mock_binds = vec![NiriKeybind {
            chord: "Mod+V".into(),
            title: Some("打开剪贴板历史".into()),
            action: "spawn \"selandia-ctl\" \"clipboard\"".into(),
            category: "shell".into(),
            allow_when_locked: false,
            repeat: None,
            cooldown_ms: None,
            source_file: PathBuf::from("binds/shell.kdl"),
            line: 12,
        }];
        let catalog = build_jump_catalog(&mock_binds);

        let vram_hits = search_jump_catalog(&catalog, "锐炫 显存", 5);
        assert!(!vram_hits.is_empty());
        assert_eq!(vram_hits[0].item.tab, StudioTab::PerformanceHardware);

        let vrr_hits = search_jump_catalog(&catalog, "160hz vrr", 5);
        assert!(!vrr_hits.is_empty());
        assert_eq!(vrr_hits[0].item.tab, StudioTab::DisplayLayout);

        let preset_hits = search_jump_catalog(&catalog, "初音赛博", 5);
        assert!(!preset_hits.is_empty());
        assert_eq!(preset_hits[0].item.tab, StudioTab::VisualThemes);

        let chord_hits = search_jump_catalog(&catalog, "Mod+V", 5);
        assert!(!chord_hits.is_empty());
        assert_eq!(chord_hits[0].item.tab, StudioTab::KeybindsConfig);
    }
}
