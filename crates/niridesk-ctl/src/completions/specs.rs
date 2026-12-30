//! `CompletionShell`, completion metadata structs, flag tables, and static argument value sets.

/// Supported target shells for `niridesk-ctl completions <shell>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompletionShell {
    Bash,
    Fish,
    Zsh,
}

impl CompletionShell {
    pub const ALL: [Self; 3] = [Self::Bash, Self::Fish, Self::Zsh];

    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Fish => "fish",
            Self::Zsh => "zsh",
        }
    }

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "bash" => Some(Self::Bash),
            "fish" => Some(Self::Fish),
            "zsh" => Some(Self::Zsh),
            _ => None,
        }
    }
}

/// Canonical flag definition shared across Bash, Fish, and Zsh generators.
pub(super) struct FlagSpec {
    pub long: &'static str,
    pub short: Option<&'static str>,
    pub takes_value: bool,
    pub values: &'static [&'static str],
    pub desc: &'static str,
}

/// Canonical argument value set for a subcommand.
#[derive(Clone, Copy)]
pub(super) enum ArgValues {
    None,
    Static(&'static [&'static str]),
    StudioTabs,
    DockEdges,
    RailStyles,
    Locales,
    PerfModes,
    Shells,
}

/// Canonical subcommand definition driving all three shell completion scripts.
pub(super) struct CommandSpec {
    pub name: &'static str,
    pub desc: &'static str,
    pub args: ArgValues,
    /// Optional secondary flags accepted by this subcommand.
    pub flags: &'static [FlagSpec],
}

pub(super) const GLOBAL_FLAGS: &[FlagSpec] = &[
    FlagSpec {
        long: "--json",
        short: Some("-j"),
        takes_value: false,
        values: &[],
        desc: "Output JSON response",
    },
    FlagSpec {
        long: "--socket",
        short: Some("-s"),
        takes_value: true,
        values: &[],
        desc: "Override Unix domain socket path",
    },
    FlagSpec {
        long: "--help",
        short: Some("-h"),
        takes_value: false,
        values: &[],
        desc: "Show help message",
    },
    FlagSpec {
        long: "--version",
        short: Some("-V"),
        takes_value: false,
        values: &[],
        desc: "Show version information",
    },
];

pub(super) const STUDIO_FLAGS: &[FlagSpec] = &[
    FlagSpec {
        long: "--card",
        short: Some("-c"),
        takes_value: true,
        values: &[],
        desc: "Jump directly to a Studio card ID",
    },
    FlagSpec {
        long: "--tab",
        short: Some("-t"),
        takes_value: true,
        values: &[],
        desc: "Target Studio tab slug",
    },
];

pub(super) const THEME_RELOAD_FLAGS: &[FlagSpec] = &[
    FlagSpec {
        long: "--preset",
        short: Some("-p"),
        takes_value: true,
        values: &[],
        desc: "Theme preset ID",
    },
    FlagSpec {
        long: "--dark",
        short: None,
        takes_value: false,
        values: &[],
        desc: "Switch to dark polarity",
    },
    FlagSpec {
        long: "--light",
        short: None,
        takes_value: false,
        values: &[],
        desc: "Switch to light polarity",
    },
    FlagSpec {
        long: "--edge",
        short: None,
        takes_value: true,
        values: &["left", "right", "top", "bottom"],
        desc: "Spatial Rail dock edge",
    },
    FlagSpec {
        long: "--eye-care",
        short: None,
        takes_value: true,
        values: &["standard", "comfort", "night_warm"],
        desc: "Eye-care warmth mode",
    },
    FlagSpec {
        long: "--corner",
        short: None,
        takes_value: true,
        values: &["architectural_crisp", "soft_tactile", "technical_chamfer"],
        desc: "Corner geometry profile",
    },
    FlagSpec {
        long: "--locale",
        short: None,
        takes_value: true,
        values: &["zh_CN", "en_US"],
        desc: "UI language locale",
    },
    FlagSpec {
        long: "--opacity",
        short: None,
        takes_value: true,
        values: &[],
        desc: "Surface opacity override (0.65..=1.0)",
    },
    FlagSpec {
        long: "--clear-opacity",
        short: None,
        takes_value: false,
        values: &[],
        desc: "Clear explicit opacity override",
    },
    FlagSpec {
        long: "--font-scale",
        short: None,
        takes_value: true,
        values: &[],
        desc: "Global UI font scale (0.85..=1.35)",
    },
    FlagSpec {
        long: "--reduced-motion",
        short: None,
        takes_value: false,
        values: &[],
        desc: "Enable reduced motion",
    },
    FlagSpec {
        long: "--no-reduced-motion",
        short: None,
        takes_value: false,
        values: &[],
        desc: "Disable reduced motion",
    },
];

pub(super) const RAIL_STYLE_FLAGS: &[FlagSpec] = &[
    FlagSpec {
        long: "--telemetry",
        short: None,
        takes_value: false,
        values: &[],
        desc: "Show telemetry satellite island",
    },
    FlagSpec {
        long: "--no-telemetry",
        short: None,
        takes_value: false,
        values: &[],
        desc: "Hide telemetry satellite island",
    },
];

pub(super) const MONKEY_FLAGS: &[FlagSpec] = &[
    FlagSpec {
        long: "--seed",
        short: None,
        takes_value: true,
        values: &[],
        desc: "Deterministic PRNG seed",
    },
    FlagSpec {
        long: "--rounds",
        short: None,
        takes_value: true,
        values: &[],
        desc: "Number of stress rounds",
    },
    FlagSpec {
        long: "--report",
        short: None,
        takes_value: true,
        values: &[],
        desc: "Write JSON report to path",
    },
    FlagSpec {
        long: "--dbus-address",
        short: None,
        takes_value: true,
        values: &[],
        desc: "Require this exact isolated session bus address",
    },
    FlagSpec {
        long: "--jitter-max-ms",
        short: None,
        takes_value: true,
        values: &[],
        desc: "Maximum inter-call jitter in milliseconds",
    },
    FlagSpec {
        long: "--wayland-input",
        short: None,
        takes_value: false,
        values: &[],
        desc: "Enable Wayland virtual keyboard stage",
    },
    FlagSpec {
        long: "--no-wayland-input",
        short: None,
        takes_value: false,
        values: &[],
        desc: "Disable Wayland virtual keyboard stage",
    },
];

pub(super) const COLOR_PICK_FLAGS: &[FlagSpec] = &[FlagSpec {
    long: "--format",
    short: Some("-f"),
    takes_value: true,
    values: &["hex", "rgb", "hsl"],
    desc: "Output color format",
}];

pub(super) const DOCTOR_FLAGS: &[FlagSpec] = &[
    FlagSpec {
        long: "--bundle",
        short: Some("-b"),
        takes_value: true,
        values: &[],
        desc: "Export a new diagnostic summary (.tar.gz)",
    },
    FlagSpec {
        long: "--no-journal",
        short: None,
        takes_value: false,
        values: &[],
        desc: "Skip user journal warning digest",
    },
    FlagSpec {
        long: "--journal-lines",
        short: None,
        takes_value: true,
        values: &[],
        desc: "Journal event limit (1..=500). Enables counts only for bundles",
    },
];

pub(super) const EVENTS_FLAGS: &[FlagSpec] = &[FlagSpec {
    long: "--count",
    short: Some("-n"),
    takes_value: true,
    values: &[],
    desc: "Stop after N events",
}];

pub(super) const SURFACE_ACTIONS: &[&str] = &["open", "close", "toggle"];
pub(super) const SURFACE_NAMES: &[&str] = &[
    "launcher",
    "clipboard",
    "quick",
    "island",
    "ai",
    "studio",
    "notifications",
    "power",
];
pub(super) const DESKTOP_MODES: &[&str] = &["focus", "gaming", "presentation", "eco", "undo"];
pub(super) const RECORD_ACTIONS: &[&str] = &["toggle", "status"];
pub(super) const CAST_ACTIONS: &[&str] = &["status", "window", "monitor", "clear", "stop", "stop-all"];
pub(super) const WORKSPACE_ACTIONS: &[&str] = &["rename", "unname"];
pub(super) const VOLUME_ACTIONS: &[&str] = &["up", "down", "set", "mute", "mic"];
pub(super) const BRIGHTNESS_ACTIONS: &[&str] = &["up", "down", "set"];
pub(super) const MEDIA_ACTIONS: &[&str] = &["play-pause", "next", "previous", "stop"];
pub(super) const WALLPAPER_ACTIONS: &[&str] = &["cycle", "set", "reload-display"];
pub(super) const OSD_KINDS: &[&str] = &[
    "volume",
    "mic",
    "brightness",
    "perf",
    "idle",
    "dnd",
    "wallpaper",
    "media",
    "custom",
];
pub(super) const LAUNCH_TARGETS: &[&str] = &[
    "terminal",
    "files",
    "browser",
    "editor",
    "input",
    "audio",
    "network",
    "bluetooth",
];
pub(super) const RAIL_STYLE_COMPLETIONS: &[&str] =
    &["floating", "unified", "floating_islands", "unified_spine"];
