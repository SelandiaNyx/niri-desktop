//! Descriptors and presentation view model for the 4 Wave 1–2 live subsystem cockpit signals
//! displayed beneath Home Card 2's quick toggle grid (zero GTK dependency).
//!
//! - **Owns**: `CockpitSignal` (`ALL`, `title`, `hint`, `icon_name`, `target`) and
//!   `CockpitSignalView`.
//! - **Does NOT own**: Signal classification logic (`cockpit_classify.rs`), async probes
//!   (`cockpit_strip.rs`), or GTK tile widgets (`tile_widgets.rs`).
//! - **Fault-isolation & safety boundaries**: Pure `const` metadata and value struct; zero I/O,
//!   zero `unsafe`, zero panicking paths; `detail_is_raw` explicitly marks untrusted external
//!   interface/connection strings for `.nd-user-content` tagging at the widget boundary.

use niridesk_ipc::{StudioTab, UiLocale};

use crate::domains::BadgeKind;

/// Live subsystem indicators powered by Wave 1 & Wave 2 `niridesk-sys` engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CockpitSignal {
    VpnTunnels,
    SystemProxy,
    EchoCancel,
    ActiveTimers,
}

impl CockpitSignal {
    pub const ALL: [Self; 4] = [
        Self::VpnTunnels,
        Self::SystemProxy,
        Self::EchoCancel,
        Self::ActiveTimers,
    ];

    pub const fn title(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::VpnTunnels, UiLocale::ZhCn) => "VPN 隧道",
            (Self::SystemProxy, UiLocale::ZhCn) => "系统代理",
            (Self::EchoCancel, UiLocale::ZhCn) => "降噪回声消除",
            (Self::ActiveTimers, UiLocale::ZhCn) => "定时任务",
            (Self::VpnTunnels, UiLocale::EnUs) => "VPN Tunnels",
            (Self::SystemProxy, UiLocale::EnUs) => "System Proxy",
            (Self::EchoCancel, UiLocale::EnUs) => "Echo & Noise",
            (Self::ActiveTimers, UiLocale::EnUs) => "System Timers",
        }
    }

    pub const fn hint(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::VpnTunnels, UiLocale::ZhCn) => "查看 WireGuard 与 VPN 隧道状态并一键启停",
            (Self::SystemProxy, UiLocale::ZhCn) => "管理独立会话代理环境变量与免代理规则",
            (Self::EchoCancel, UiLocale::ZhCn) => "管理 PipeWire 原生 WebRTC 麦克风降噪与回声消除",
            (Self::ActiveTimers, UiLocale::ZhCn) => "查看系统与用户 systemd 定时任务及下次运行时间",
            (Self::VpnTunnels, UiLocale::EnUs) => {
                "Inspect WireGuard and VPN tunnels and toggle saved profiles"
            }
            (Self::SystemProxy, UiLocale::EnUs) => {
                "Manage isolated session proxy variables and bypass rules"
            }
            (Self::EchoCancel, UiLocale::EnUs) => {
                "Configure PipeWire built-in WebRTC noise suppression and echo cancellation"
            }
            (Self::ActiveTimers, UiLocale::EnUs) => {
                "Inspect system and user systemd timers and next trigger schedules"
            }
        }
    }

    pub const fn icon_name(self) -> (&'static str, &'static str) {
        match self {
            Self::VpnTunnels => ("network-vpn-symbolic", "network-wired-symbolic"),
            Self::SystemProxy => ("network-workgroup-symbolic", "preferences-system-symbolic"),
            Self::EchoCancel => ("audio-input-microphone-symbolic", "audio-speakers-symbolic"),
            Self::ActiveTimers => ("alarm-symbolic", "preferences-system-time-symbolic"),
        }
    }

    pub const fn target(self) -> (StudioTab, &'static str) {
        match self {
            Self::VpnTunnels => (StudioTab::NetworkRemote, "net-vpn"),
            Self::SystemProxy => (StudioTab::NetworkRemote, "net-proxy"),
            Self::EchoCancel => (StudioTab::AudioCapture, "audio-echo-cancel"),
            Self::ActiveTimers => (StudioTab::StorageServices, "services-timers"),
        }
    }
}

/// Resolved presentation state for one live [`CockpitSignal`] indicator tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CockpitSignalView {
    pub badge_kind: BadgeKind,
    pub badge_text: String,
    pub detail_text: String,
    pub detail_is_raw: bool,
}
