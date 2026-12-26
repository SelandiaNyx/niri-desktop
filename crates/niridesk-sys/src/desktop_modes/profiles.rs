//! Curated desktop mode profiles, declarative runtime targets, and reversible Undo snapshots.
//!
//! - **What this file owns**: Schema constants, [`DesktopModeProfile`], [`DesktopModeTarget`],
//!   [`DesktopModeSnapshot`], and [`DesktopModeOutcome`].
//! - **Explicitly does NOT own**: Disk I/O, IPC request diffing, D-Bus calls, or RGB sync.
//! - **Fault-isolation boundary**: Pure value types with clamped Kelvin (`2500..=6500`) and
//!   chained-switch baseline preservation in [`DesktopModeSnapshot::next_for_mode`].

use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_ipc::{PerfMode, RailStyle, ShellStateSnapshot, UiLocale};
use serde::{Deserialize, Serialize};

use crate::apps_and_store::MigratedNightLightState;

/// Current JSON schema version for `desktop-mode-snapshot.json`.
pub const DESKTOP_MODE_SNAPSHOT_VERSION: u8 = 1;

/// Filename under `$XDG_STATE_HOME/niridesk/` holding the active pre-mode Undo snapshot.
pub const DESKTOP_MODE_SNAPSHOT_FILENAME: &str = "desktop-mode-snapshot.json";

/// Default warm Night Light color temperature applied by `Focus` and `Eco` profiles.
pub const DEFAULT_MODE_WARM_KELVIN: u16 = 4200;

/// Curated 1-click desktop scene profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopModeProfile {
    Focus,
    Gaming,
    Presentation,
    Eco,
}

impl DesktopModeProfile {
    /// Canonical display order on Studio's Home dashboard.
    pub const ALL: [Self; 4] = [Self::Focus, Self::Gaming, Self::Presentation, Self::Eco];

    /// Machine-readable slug used in JSON snapshots and logs.
    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::Focus => "focus",
            Self::Gaming => "gaming",
            Self::Presentation => "presentation",
            Self::Eco => "eco",
        }
    }

    /// Case-insensitive slug parser returning `None` for unrecognized values.
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "focus" | "work" | "study" => Some(Self::Focus),
            "gaming" | "game" => Some(Self::Gaming),
            "presentation" | "present" | "meeting" => Some(Self::Presentation),
            "eco" | "saver" | "battery" => Some(Self::Eco),
            _ => None,
        }
    }

    /// Standard freedesktop symbolic icon name.
    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::Focus => "weather-clear-night-symbolic",
            Self::Gaming => "input-gaming-symbolic",
            Self::Presentation => "video-display-symbolic",
            Self::Eco => "power-profile-power-saver-symbolic",
        }
    }

    /// Fallback symbolic icon name if the active icon theme omits the primary glyph.
    pub const fn icon_fallback(self) -> &'static str {
        match self {
            Self::Focus => "notifications-disabled-symbolic",
            Self::Gaming => "applications-games-symbolic",
            Self::Presentation => "preferences-desktop-display-symbolic",
            Self::Eco => "battery-good-symbolic",
        }
    }

    /// Short strictly single-language mode title.
    pub const fn title(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Focus, UiLocale::ZhCn) => "专注模式",
            (Self::Gaming, UiLocale::ZhCn) => "游戏模式",
            (Self::Presentation, UiLocale::ZhCn) => "演示模式",
            (Self::Eco, UiLocale::ZhCn) => "省电模式",
            (Self::Focus, UiLocale::EnUs) => "Focus",
            (Self::Gaming, UiLocale::EnUs) => "Gaming",
            (Self::Presentation, UiLocale::EnUs) => "Presentation",
            (Self::Eco, UiLocale::EnUs) => "Eco",
        }
    }

    /// Concise strictly single-language tooltip/summary explaining every toggle this profile changes.
    pub const fn description(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Focus, UiLocale::ZhCn) => {
                "开启勿扰与护眼暖光，收起侧栏遥测并保持均衡性能。"
            }
            (Self::Gaming, UiLocale::ZhCn) => {
                "切换游戏性能档位，开启勿扰与防休眠，关闭暖光并隐藏侧栏。"
            }
            (Self::Presentation, UiLocale::ZhCn) => {
                "开启勿扰与防休眠，关闭暖光并隐藏侧栏遥测，适合投屏演示。"
            }
            (Self::Eco, UiLocale::ZhCn) => {
                "切换节能性能档位，开启护眼暖光并允许自动休眠，延长续航。"
            }
            (Self::Focus, UiLocale::EnUs) => {
                "Enables Do Not Disturb and warm Night Light, hides rail telemetry, and uses Balanced power."
            }
            (Self::Gaming, UiLocale::EnUs) => {
                "Switches to Gaming power, enables DND and idle inhibit, turns off Night Light, and hides the rail."
            }
            (Self::Presentation, UiLocale::EnUs) => {
                "Enables DND and idle inhibit, turns off Night Light, and hides rail telemetry for clean sharing."
            }
            (Self::Eco, UiLocale::EnUs) => {
                "Switches to Eco power, enables warm Night Light, and allows automatic sleep to extend battery."
            }
        }
    }

    /// Declarative target runtime state for this profile.
    ///
    /// Fields left as `None` are intentionally untouched by the profile (for example, `Eco`
    /// respects whatever DND and rail visibility the user already picked).
    pub const fn target_state(self) -> DesktopModeTarget {
        match self {
            Self::Focus => DesktopModeTarget {
                dnd_enabled: Some(true),
                night_light_enabled: Some(true),
                night_light_kelvin: Some(DEFAULT_MODE_WARM_KELVIN),
                idle_inhibit: Some(false),
                rail_visible: Some(true),
                rail_style: None,
                rail_show_telemetry: Some(false),
                perf_mode: Some(PerfMode::Balanced),
                perf_auto: Some(false),
            },
            Self::Gaming => DesktopModeTarget {
                dnd_enabled: Some(true),
                night_light_enabled: Some(false),
                night_light_kelvin: None,
                idle_inhibit: Some(true),
                rail_visible: Some(false),
                rail_style: None,
                rail_show_telemetry: None,
                perf_mode: Some(PerfMode::Gaming),
                perf_auto: Some(false),
            },
            Self::Presentation => DesktopModeTarget {
                dnd_enabled: Some(true),
                night_light_enabled: Some(false),
                night_light_kelvin: None,
                idle_inhibit: Some(true),
                rail_visible: Some(true),
                rail_style: None,
                rail_show_telemetry: Some(false),
                perf_mode: Some(PerfMode::Balanced),
                perf_auto: Some(false),
            },
            Self::Eco => DesktopModeTarget {
                dnd_enabled: None,
                night_light_enabled: Some(true),
                night_light_kelvin: Some(DEFAULT_MODE_WARM_KELVIN),
                idle_inhibit: Some(false),
                rail_visible: None,
                rail_style: None,
                rail_show_telemetry: None,
                perf_mode: Some(PerfMode::Eco),
                perf_auto: Some(false),
            },
        }
    }
}

/// Declarative desired desktop runtime settings emitted by a profile or Undo snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DesktopModeTarget {
    pub dnd_enabled: Option<bool>,
    pub night_light_enabled: Option<bool>,
    pub night_light_kelvin: Option<u16>,
    pub idle_inhibit: Option<bool>,
    pub rail_visible: Option<bool>,
    pub rail_style: Option<RailStyle>,
    pub rail_show_telemetry: Option<bool>,
    pub perf_mode: Option<PerfMode>,
    pub perf_auto: Option<bool>,
}

/// Reversible pre-mode runtime baseline saved for deterministic 1-click Undo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopModeSnapshot {
    #[serde(default = "default_snapshot_version")]
    pub version: u8,
    pub active_mode: DesktopModeProfile,
    #[serde(default)]
    pub captured_at_unix_secs: u64,
    pub dnd_enabled: bool,
    pub night_light_enabled: bool,
    #[serde(default = "default_kelvin")]
    pub night_light_kelvin: u16,
    pub idle_inhibit: bool,
    pub rail_visible: bool,
    #[serde(default)]
    pub rail_style: RailStyle,
    #[serde(default = "default_true")]
    pub rail_show_telemetry: bool,
    #[serde(default)]
    pub perf_mode: PerfMode,
    #[serde(default = "default_true")]
    pub perf_auto: bool,
    #[serde(default)]
    pub power_profile: Option<String>,
}

const fn default_snapshot_version() -> u8 {
    DESKTOP_MODE_SNAPSHOT_VERSION
}

const fn default_kelvin() -> u16 {
    DEFAULT_MODE_WARM_KELVIN
}

const fn default_true() -> bool {
    true
}

const MAX_PPD_PROFILE_BYTES: usize = 64;

/// Canonical 17 Unicode Bidi override/isolate marks and invisible zero-width format characters.
pub(super) fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Validate and normalize an optional PPD profile slug (rejecting control/whitespace/Bidi).
pub(super) fn sanitize_power_profile(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_PPD_PROFILE_BYTES
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || is_bidi_or_format_char(c))
    {
        return None;
    }
    Some(trimmed.to_string())
}

impl DesktopModeSnapshot {
    /// Build a reversible snapshot from live shell state, `night-light.json`, and optional PPD profile.
    pub fn from_runtime(
        active_mode: DesktopModeProfile,
        shell: &ShellStateSnapshot,
        night_light: &MigratedNightLightState,
        power_profile: Option<String>,
    ) -> Self {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            version: DESKTOP_MODE_SNAPSHOT_VERSION,
            active_mode,
            captured_at_unix_secs: now_secs,
            dnd_enabled: shell.dnd_enabled,
            night_light_enabled: night_light.enabled,
            night_light_kelvin: night_light.kelvin.clamp(2500, 6500),
            idle_inhibit: shell.idle_inhibited,
            rail_visible: shell.rail_visible,
            rail_style: shell.rail_style,
            rail_show_telemetry: shell.rail_show_telemetry,
            perf_mode: shell.perf_mode,
            perf_auto: shell.perf_auto,
            power_profile: power_profile.as_deref().and_then(sanitize_power_profile),
        }
    }

    /// Build or update a snapshot for a transition into `mode`.
    ///
    /// When `existing` is `Some`, preserves the *original* pre-mode baseline fields and updates
    /// only `active_mode` so chained switches (`Focus` -> `Gaming`) still undo back to the true
    /// starting desktop state.
    pub fn next_for_mode(
        existing: Option<Self>,
        active_mode: DesktopModeProfile,
        shell: &ShellStateSnapshot,
        night_light: &MigratedNightLightState,
        power_profile: Option<String>,
    ) -> Self {
        match existing {
            Some(mut prev) => {
                prev.active_mode = active_mode;
                prev
            }
            None => Self::from_runtime(active_mode, shell, night_light, power_profile),
        }
    }

    /// Convert this saved baseline back into a full restore target for 1-click Undo.
    pub fn to_restore_target(&self) -> DesktopModeTarget {
        DesktopModeTarget {
            dnd_enabled: Some(self.dnd_enabled),
            night_light_enabled: Some(self.night_light_enabled),
            night_light_kelvin: Some(self.night_light_kelvin.clamp(2500, 6500)),
            idle_inhibit: Some(self.idle_inhibit),
            rail_visible: Some(self.rail_visible),
            rail_style: Some(self.rail_style),
            rail_show_telemetry: Some(self.rail_show_telemetry),
            perf_mode: Some(self.perf_mode),
            perf_auto: Some(self.perf_auto),
        }
    }
}

/// Summary returned after applying or restoring a desktop mode profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopModeOutcome {
    /// Active profile after the operation (`None` when restored to baseline).
    pub active_mode: Option<DesktopModeProfile>,
    /// Current saved snapshot on disk (`None` after successful restore).
    pub snapshot: Option<DesktopModeSnapshot>,
    /// Number of IPC requests successfully dispatched to `niridesk-shell`.
    pub applied_requests: usize,
    /// Whether `niridesk-shell.sock` was reachable during this transition.
    pub daemon_online: bool,
    /// Non-fatal subsystem degradation notes (for logs and diagnostics).
    pub warnings: Vec<String>,
}
