//! 6-Domain Spatial Studio foundation (`org.selandia.Studio`) built on GTK4 4.24 & Libadwaita 1.10.

use selandia_ipc::StudioTab;

/// Verified toolkit & system dependency re-exports for `selandia-studio` Wave 2 domains.
pub mod deps {
    pub use {gtk4, libadwaita, selandia_design, selandia_sys, tokio, zbus};
}

pub const APP_ID: &str = "org.selandia.Studio";

/// Metadata descriptor for each of the 6 consolidated Studio domains (replacing the legacy 25-tab panel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudioDomainDescriptor {
    pub tab: StudioTab,
    pub icon_name: &'static str,
    pub title_en: &'static str,
    pub title_zh: &'static str,
    pub subtitle_en: &'static str,
}

pub const STUDIO_DOMAINS: [StudioDomainDescriptor; 6] = [
    StudioDomainDescriptor {
        tab: StudioTab::VisualThemes,
        icon_name: "applications-graphics-symbolic",
        title_en: "Visual & Themes",
        title_zh: "视觉与建筑主题",
        subtitle_en: "Architectural geometry profiles, WCAG AAA palettes, wallpaper, and cross-app sync",
    },
    StudioDomainDescriptor {
        tab: StudioTab::DisplayLayout,
        icon_name: "video-display-symbolic",
        title_en: "Display & Niri Layout",
        title_zh: "显示与滚动平铺",
        subtitle_en: "Output resolution, VRR, fractional scale, column proportions, and Nyx Rail dock",
    },
    StudioDomainDescriptor {
        tab: StudioTab::AudioStreams,
        icon_name: "audio-speakers-symbolic",
        title_en: "Audio & Streams",
        title_zh: "音频与管线",
        subtitle_en: "PipeWire sinks, sources, per-app streams, over-amplification, and low-latency quantum",
    },
    StudioDomainDescriptor {
        tab: StudioTab::NetworkBluetooth,
        icon_name: "network-wireless-symbolic",
        title_en: "Network & Bluetooth",
        title_zh: "网络与蓝牙",
        subtitle_en: "NetworkManager Wi-Fi/Ethernet profiles and BlueZ device pairing",
    },
    StudioDomainDescriptor {
        tab: StudioTab::PerformanceHardware,
        icon_name: "speedometer-symbolic",
        title_en: "Performance & Hardware",
        title_zh: "性能与硬件遥测",
        subtitle_en: "4-stage EPP profiles, auto-gaming detection, CPU/Arc B580 live telemetry",
    },
    StudioDomainDescriptor {
        tab: StudioTab::KeybindsConfig,
        icon_name: "preferences-desktop-keyboard-shortcuts-symbolic",
        title_en: "Keybinds, Snapshots & Config",
        title_zh: "快捷键与配置快照",
        subtitle_en: "Searchable Niri keybindings, atomic KDL validation, and rollback snapshots",
    },
];

/// Query linked Libadwaita runtime version `(major, minor, micro)` directly from `libadwaita-1.so`
/// (safe on any thread and in headless test environments before `adw_init`).
pub fn linked_adwaita_version() -> (u32, u32, u32) {
    // SAFETY: `adw_get_{major,minor,micro}_version` are pure C getters returning static library constants.
    unsafe {
        (
            libadwaita::ffi::adw_get_major_version(),
            libadwaita::ffi::adw_get_minor_version(),
            libadwaita::ffi::adw_get_micro_version(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_libadwaita_1_10_and_six_domain_catalog() {
        let (maj, min, _mic) = linked_adwaita_version();
        assert_eq!(maj, 1);
        assert!(min >= 10, "expected libadwaita >= 1.10, found 1.{min}");
        assert_eq!(STUDIO_DOMAINS.len(), 6);
        for (desc, expected_tab) in STUDIO_DOMAINS.iter().zip(StudioTab::ALL) {
            assert_eq!(desc.tab, expected_tab);
            assert!(!desc.title_en.is_empty());
            assert!(!desc.title_zh.is_empty());
        }
    }
}
