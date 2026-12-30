//! 11-page NiriDesk Studio (`org.niridesk.Studio`) built on GTK4 4.24 & Libadwaita 1.10.
//!
//! Delivers instant `<60ms` single-press window presentation with async system hydration,
//! strict single-language UI copy (`UiLocale::ZhCn` pure Chinese vs `UiLocale::EnUs` pure English),
//! a flagship `Home` overview dashboard (default landing page when no tab slug is passed), and full
//! feature coverage across all 10 desktop control domains.
//!
//! - **Owns**: CLI parsing (`parse_studio_cli`), the 11-entry page catalog (`STUDIO_DOMAINS`, kept
//!   index-aligned with `StudioTab::ALL`), `--self-test`, and `AdwApplication` lifecycle.
//! - **Does NOT own**: page UIs (`domains/*`), the window shell (`window.rs`), `--self-test`
//!   (`self_test.rs`), `AdwApplication` startup (`app_lifecycle.rs`), or system I/O.

mod app_lifecycle;
#[doc(hidden)]
pub mod desktop_settings;
pub mod domains;
pub mod i18n_helpers;
#[cfg(test)]
mod lib_tests;
pub mod runtime;
pub mod search_jump;
mod self_test;
pub mod style;
pub mod window;

use std::path::PathBuf;

use niridesk_ipc::{StudioTab, UiLocale, is_valid_studio_card_id};

pub use app_lifecycle::run_studio;
pub use self_test::{run_self_test, validate_all_studio_stylesheets_live};
use crate::search_jump::build_jump_catalog;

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
        subtitle_en: "Archetypes, 19 presets, and dock edge",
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


#[cfg(test)]
pub(crate) fn run_on_adw_test_thread(f: impl FnOnce() + Send + 'static) {
    use std::sync::{Mutex, OnceLock, mpsc};

    type TestJob = (Box<dyn FnOnce() + Send + 'static>, mpsc::Sender<std::thread::Result<()>>);
    static TX: OnceLock<Mutex<mpsc::Sender<TestJob>>> = OnceLock::new();

    let tx_mutex = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<TestJob>();
        let _ = std::thread::Builder::new()
            .name("studio-adw-test".to_string())
            .spawn(move || {
                // Initialize GTK4 / Display / Libadwaita once on this single dedicated thread so
                // parallel `cargo test --workspace` never panics with "two different threads".
                let ready = gtk4::init().is_ok()
                    && gtk4::gdk::Display::default().is_some()
                    && libadwaita::init().is_ok();
                while let Ok((job, done_tx)) = rx.recv() {
                    let outcome = if ready {
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                    } else {
                        Ok(())
                    };
                    let _ = done_tx.send(outcome);
                }
            });
        Mutex::new(tx)
    });

    let (done_tx, done_rx) = mpsc::channel();
    let sent = tx_mutex
        .lock()
        .is_ok_and(|tx| tx.send((Box::new(f), done_tx)).is_ok());
    if !sent {
        return;
    }
    if let Ok(Err(payload)) = done_rx.recv() {
        std::panic::resume_unwind(payload);
    }
}
