//! Zero-dependency native shell completion generators (`bash`, `fish`, `zsh`) for `niridesk-ctl`.
//!
//! ## What This Module Owns
//! - [`CompletionShell`] parsing/slug helpers (`bash`, `fish`, `zsh`).
//! - One canonical command, argument, flag, and Studio tab table (`COMMANDS`, `GLOBAL_FLAGS`,
//!   `STUDIO_TABS`, `THEME_RELOAD_FLAGS`, `MONKEY_FLAGS`) rendered into syntactically valid
//!   completion scripts for all three shells.
//!
//! ## What This Module Does NOT Own
//! - CLI argument parsing (`crate::cli`), RPC execution (`crate::actions`), or IPC schemas
//!   (`niridesk-ipc`).
//! - Runtime tab discovery: `STUDIO_TABS` is derived directly from [`niridesk_ipc::StudioTab::ALL`],
//!   `DOCK_EDGES` from [`niridesk_ipc::DockEdge::ALL`], and `PERF_MODES` from
//!   [`niridesk_ipc::PerfMode::ALL`], so adding a variant updates all three shells automatically.
//!
//! ## Safety & Localization Invariants
//! - Pure string generation with zero filesystem writes, zero subprocesses, and zero new crates.
//! - Generated scripts use single-language English CLI descriptions and quote all literals safely
//!   so `bash -n` and `fish -n` succeed cleanly.

use niridesk_ipc::{DockEdge, PerfMode, RailStyle, StudioTab, UiLocale};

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
struct FlagSpec {
    long: &'static str,
    short: Option<&'static str>,
    takes_value: bool,
    values: &'static [&'static str],
    desc: &'static str,
}

/// Canonical argument value set for a subcommand.
#[derive(Clone, Copy)]
enum ArgValues {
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
struct CommandSpec {
    name: &'static str,
    desc: &'static str,
    args: ArgValues,
    /// Optional secondary flags accepted by this subcommand.
    flags: &'static [FlagSpec],
}

const GLOBAL_FLAGS: &[FlagSpec] = &[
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

const STUDIO_FLAGS: &[FlagSpec] = &[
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

const THEME_RELOAD_FLAGS: &[FlagSpec] = &[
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

const RAIL_STYLE_FLAGS: &[FlagSpec] = &[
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

const MONKEY_FLAGS: &[FlagSpec] = &[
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
        desc: "Override session D-Bus address",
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

const COLOR_PICK_FLAGS: &[FlagSpec] = &[FlagSpec {
    long: "--format",
    short: Some("-f"),
    takes_value: true,
    values: &["hex", "rgb", "hsl"],
    desc: "Output color format",
}];

const DOCTOR_FLAGS: &[FlagSpec] = &[
    FlagSpec {
        long: "--bundle",
        short: Some("-b"),
        takes_value: true,
        values: &[],
        desc: "Export zero-PII diagnostic archive (.tar.gz)",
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
        desc: "Number of journal warning lines to capture (1..=500)",
    },
];

const EVENTS_FLAGS: &[FlagSpec] = &[FlagSpec {
    long: "--count",
    short: Some("-n"),
    takes_value: true,
    values: &[],
    desc: "Stop after N events",
}];

const SURFACE_ACTIONS: &[&str] = &["open", "close", "toggle"];
const SURFACE_NAMES: &[&str] = &[
    "launcher",
    "clipboard",
    "quick",
    "island",
    "ai",
    "studio",
    "notifications",
    "power",
];
const DESKTOP_MODES: &[&str] = &["focus", "gaming", "presentation", "eco", "undo"];
const RECORD_ACTIONS: &[&str] = &["toggle", "status"];
const CAST_ACTIONS: &[&str] = &["status", "window", "monitor", "clear", "stop", "stop-all"];
const WORKSPACE_ACTIONS: &[&str] = &["rename", "unname"];
const VOLUME_ACTIONS: &[&str] = &["up", "down", "set", "mute", "mic"];
const BRIGHTNESS_ACTIONS: &[&str] = &["up", "down", "set"];
const MEDIA_ACTIONS: &[&str] = &["play-pause", "next", "previous", "stop"];
const WALLPAPER_ACTIONS: &[&str] = &["cycle", "set", "reload-display"];
const OSD_KINDS: &[&str] = &[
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
const LAUNCH_TARGETS: &[&str] = &[
    "terminal",
    "files",
    "browser",
    "editor",
    "input",
    "audio",
    "network",
    "bluetooth",
];
const RAIL_STYLE_COMPLETIONS: &[&str] = &["floating", "unified", "floating_islands", "unified_spine"];

const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "ping",
        desc: "Check daemon health and latency",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "status",
        desc: "Show live shell state snapshot",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "events",
        desc: "Stream live daemon IPC events",
        args: ArgValues::None,
        flags: EVENTS_FLAGS,
    },
    CommandSpec {
        name: "launcher",
        desc: "Toggle Omni-Ray launcher",
        args: ArgValues::Static(SURFACE_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "windows",
        desc: "Open Omni-Ray window switcher",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "commands",
        desc: "Open Omni-Ray command palette",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "clipboard",
        desc: "Toggle visual clipboard history",
        args: ArgValues::Static(SURFACE_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "clipboard-clear",
        desc: "Clear unpinned clipboard history",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "deck",
        desc: "Toggle Quick Control Deck",
        args: ArgValues::Static(SURFACE_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "quick",
        desc: "Toggle Quick Control Deck",
        args: ArgValues::Static(SURFACE_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "island",
        desc: "Toggle Dynamic Island media capsule",
        args: ArgValues::Static(SURFACE_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "dynamic-island",
        desc: "Toggle Dynamic Island media capsule",
        args: ArgValues::Static(SURFACE_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "ai",
        desc: "Toggle AI Assistant Drawer",
        args: ArgValues::Static(SURFACE_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "studio",
        desc: "Open NiriDesk Studio tab or card",
        args: ArgValues::StudioTabs,
        flags: STUDIO_FLAGS,
    },
    CommandSpec {
        name: "control",
        desc: "Open NiriDesk Studio tab or card",
        args: ArgValues::StudioTabs,
        flags: STUDIO_FLAGS,
    },
    CommandSpec {
        name: "notifications",
        desc: "Toggle notification and calendar drawer",
        args: ArgValues::Static(SURFACE_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "notifications-clear",
        desc: "Dismiss all notifications",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "dnd",
        desc: "Toggle Do Not Disturb mode",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "power",
        desc: "Toggle power session overlay",
        args: ArgValues::Static(SURFACE_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "surface",
        desc: "Control a named shell surface",
        args: ArgValues::Static(SURFACE_NAMES),
        flags: &[],
    },
    CommandSpec {
        name: "bar-toggle",
        desc: "Toggle Spatial Rail visibility",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "theme-reload",
        desc: "Hot-reload theme preset and appearance options",
        args: ArgValues::None,
        flags: THEME_RELOAD_FLAGS,
    },
    CommandSpec {
        name: "reload",
        desc: "Hot-reload theme preset and appearance options",
        args: ArgValues::None,
        flags: THEME_RELOAD_FLAGS,
    },
    CommandSpec {
        name: "theme-toggle",
        desc: "Flip dark or light theme polarity",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "night-light-toggle",
        desc: "Toggle Night Light warm filter",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "mode",
        desc: "Apply desktop scene mode or undo",
        args: ArgValues::Static(DESKTOP_MODES),
        flags: &[],
    },
    CommandSpec {
        name: "rail-style",
        desc: "Switch Spatial Rail layout style",
        args: ArgValues::RailStyles,
        flags: RAIL_STYLE_FLAGS,
    },
    CommandSpec {
        name: "rail-reload",
        desc: "Reload Spatial Rail modules and declarative capsules",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "dock-edge",
        desc: "Move Spatial Rail to a screen edge",
        args: ArgValues::DockEdges,
        flags: &[],
    },
    CommandSpec {
        name: "locale",
        desc: "Switch desktop UI language",
        args: ArgValues::Locales,
        flags: &[],
    },
    CommandSpec {
        name: "ocr",
        desc: "Capture region OCR text to clipboard",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "record",
        desc: "Toggle hardware screen recording or query status",
        args: ArgValues::Static(RECORD_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "cast",
        desc: "Inspect or retarget active Niri screencast streams",
        args: ArgValues::Static(CAST_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "workspace",
        desc: "Temporarily rename or clear runtime workspace names",
        args: ArgValues::Static(WORKSPACE_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "overview-toggle",
        desc: "Toggle Niri native Overview mode",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "color-pick",
        desc: "Pick pixel color via Niri and copy swatch",
        args: ArgValues::Static(&["hex", "rgb", "hsl"]),
        flags: COLOR_PICK_FLAGS,
    },
    CommandSpec {
        name: "osd",
        desc: "Show non-focus-stealing Micro-OSD",
        args: ArgValues::Static(OSD_KINDS),
        flags: &[],
    },
    CommandSpec {
        name: "volume",
        desc: "Control PipeWire output volume or mute",
        args: ArgValues::Static(VOLUME_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "brightness",
        desc: "Control backlight or DDC/CI brightness",
        args: ArgValues::Static(BRIGHTNESS_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "media",
        desc: "Send MPRIS media playback command",
        args: ArgValues::Static(MEDIA_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "perf-cycle",
        desc: "Cycle performance mode",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "perf-set",
        desc: "Set performance mode",
        args: ArgValues::PerfModes,
        flags: &[],
    },
    CommandSpec {
        name: "perf-toggle-auto",
        desc: "Toggle automatic game performance mode",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "perf-restore-auto",
        desc: "Re-enable automatic game performance mode",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "perf-status",
        desc: "Print active performance mode status",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "idle-toggle",
        desc: "Toggle Wayland idle inhibitor",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "wallpaper",
        desc: "Cycle, set, or reload wallpaper",
        args: ArgValues::Static(WALLPAPER_ACTIONS),
        flags: &[],
    },
    CommandSpec {
        name: "lock",
        desc: "Lock session via daemon or niridesk-lock fallback",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "launch",
        desc: "Launch preferred installed application",
        args: ArgValues::Static(LAUNCH_TARGETS),
        flags: &[],
    },
    CommandSpec {
        name: "doctor",
        desc: "Run read-only diagnostics or export zero-PII support bundle",
        args: ArgValues::None,
        flags: DOCTOR_FLAGS,
    },
    CommandSpec {
        name: "monkey",
        desc: "Run 5-stage deterministic Chaos Monkey suite",
        args: ArgValues::None,
        flags: MONKEY_FLAGS,
    },
    CommandSpec {
        name: "monkey-health",
        desc: "Query daemon Chaos Monkey health metrics",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "monkey-tree",
        desc: "Inspect mapped shell surface tree",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "monkey-toggle-deck",
        desc: "Rapidly toggle Quick Deck for stress testing",
        args: ArgValues::None,
        flags: &[],
    },
    CommandSpec {
        name: "completions",
        desc: "Generate shell completion script",
        args: ArgValues::Shells,
        flags: &[],
    },
];

fn resolve_arg_values(args: ArgValues) -> Vec<&'static str> {
    match args {
        ArgValues::None => Vec::new(),
        ArgValues::Static(items) => items.to_vec(),
        ArgValues::StudioTabs => StudioTab::ALL.iter().map(|t| t.as_slug()).collect(),
        ArgValues::DockEdges => DockEdge::ALL.iter().map(|e| e.as_slug()).collect(),
        ArgValues::RailStyles => {
            let mut out: Vec<&'static str> = RAIL_STYLE_COMPLETIONS.to_vec();
            for style in RailStyle::ALL {
                let slug = style.as_slug();
                if !out.contains(&slug) {
                    out.push(slug);
                }
            }
            out
        }
        ArgValues::Locales => {
            let mut out: Vec<&'static str> =
                UiLocale::ALL.iter().map(|l| l.as_code()).collect();
            out.push("toggle");
            out
        }
        ArgValues::PerfModes => PerfMode::ALL.iter().map(|m| m.as_slug()).collect(),
        ArgValues::Shells => CompletionShell::ALL.iter().map(|s| s.as_slug()).collect(),
    }
}

fn flag_tokens(flags: &[FlagSpec]) -> Vec<&'static str> {
    let mut out = Vec::with_capacity(flags.len() * 2);
    for f in flags {
        out.push(f.long);
        if let Some(short) = f.short {
            out.push(short);
        }
    }
    out
}

/// Generate a complete, standalone completion script for `shell`.
pub fn generate_completion(shell: CompletionShell) -> String {
    match shell {
        CompletionShell::Bash => generate_bash_completion(),
        CompletionShell::Fish => generate_fish_completion(),
        CompletionShell::Zsh => generate_zsh_completion(),
    }
}

fn generate_bash_completion() -> String {
    let subcommands = COMMANDS
        .iter()
        .map(|c| c.name)
        .collect::<Vec<_>>()
        .join(" ");
    let global_flags = flag_tokens(GLOBAL_FLAGS).join(" ");

    let mut out = String::with_capacity(4096);
    out.push_str("# bash completion for niridesk-ctl\n");
    out.push_str("_niridesk_ctl_completions() {\n");
    out.push_str("    local cur prev words cword cmd=\"\" i tok\n");
    out.push_str("    cur=\"${COMP_WORDS[COMP_CWORD]}\"\n");
    out.push_str("    prev=\"\"\n");
    out.push_str("    if (( COMP_CWORD > 0 )); then\n");
    out.push_str("        prev=\"${COMP_WORDS[COMP_CWORD-1]}\"\n");
    out.push_str("    fi\n");
    out.push_str("    words=(\"${COMP_WORDS[@]}\")\n");
    out.push_str("    cword=\"$COMP_CWORD\"\n\n");
    out.push_str("    case \"$prev\" in\n");
    out.push_str("        --socket|-s|--report)\n");
    out.push_str("            COMPREPLY=( $(compgen -f -- \"$cur\") )\n");
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("        --edge|--rail-edge)\n");
    out.push_str("            COMPREPLY=( $(compgen -W \"left right top bottom\" -- \"$cur\") )\n");
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("        --eye-care)\n");
    out.push_str("            COMPREPLY=( $(compgen -W \"standard comfort night_warm\" -- \"$cur\") )\n");
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("        --corner|--corner-profile)\n");
    out.push_str("            COMPREPLY=( $(compgen -W \"architectural_crisp soft_tactile technical_chamfer\" -- \"$cur\") )\n");
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("        --locale)\n");
    out.push_str("            COMPREPLY=( $(compgen -W \"zh_CN en_US\" -- \"$cur\") )\n");
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("        --format|-f)\n");
    out.push_str("            COMPREPLY=( $(compgen -W \"hex rgb hsl\" -- \"$cur\") )\n");
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("        --tab|-t)\n");
    let tabs_joined = resolve_arg_values(ArgValues::StudioTabs).join(" ");
    out.push_str(&format!(
        "            COMPREPLY=( $(compgen -W \"{tabs_joined}\" -- \"$cur\") )\n"
    ));
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("    esac\n\n");

    // Locate the first positional subcommand while skipping global flags and `--socket <path>`.
    out.push_str("    for (( i=1; i < cword; i++ )); do\n");
    out.push_str("        tok=\"${words[i]}\"\n");
    out.push_str("        case \"$tok\" in\n");
    out.push_str("            --socket|-s)\n");
    out.push_str("                (( i++ ))\n");
    out.push_str("                ;;\n");
    out.push_str("            --json|-j|--socket=*|--help|-h|--version|-V)\n");
    out.push_str("                ;;\n");
    out.push_str("            *)\n");
    out.push_str("                cmd=\"$tok\"\n");
    out.push_str("                break\n");
    out.push_str("                ;;\n");
    out.push_str("        esac\n");
    out.push_str("    done\n\n");

    out.push_str("    if [[ -z \"$cmd\" ]]; then\n");
    out.push_str(&format!(
        "        COMPREPLY=( $(compgen -W \"{subcommands} {global_flags}\" -- \"$cur\") )\n"
    ));
    out.push_str("        return 0\n");
    out.push_str("    fi\n\n");

    out.push_str("    case \"$cmd\" in\n");
    for spec in COMMANDS {
        let mut opts = resolve_arg_values(spec.args);
        opts.extend(flag_tokens(spec.flags));
        if opts.is_empty() {
            continue;
        }
        let joined = opts.join(" ");
        out.push_str(&format!("        {})\n", spec.name));
        out.push_str(&format!(
            "            COMPREPLY=( $(compgen -W \"{joined}\" -- \"$cur\") )\n"
        ));
        out.push_str("            ;;\n");
    }
    out.push_str("    esac\n");
    out.push_str("    return 0\n");
    out.push_str("}\n");
    out.push_str("complete -F _niridesk_ctl_completions niridesk-ctl\n");
    out
}

fn generate_fish_completion() -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("# fish completion for niridesk-ctl\n");
    out.push_str("complete -c niridesk-ctl -f\n\n");

    for flag in GLOBAL_FLAGS {
        let short_part = flag
            .short
            .and_then(|s| s.strip_prefix('-'))
            .map(|c| format!(" -s {c}"))
            .unwrap_or_default();
        let long_name = flag.long.trim_start_matches('-');
        let req_arg = if flag.takes_value { " -r" } else { "" };
        out.push_str(&format!(
            "complete -c niridesk-ctl{short_part} -l {long_name}{req_arg} -d '{}'\n",
            flag.desc
        ));
    }
    out.push('\n');

    for spec in COMMANDS {
        out.push_str(&format!(
            "complete -c niridesk-ctl -n '__fish_use_subcommand' -a '{}' -d '{}'\n",
            spec.name, spec.desc
        ));
    }
    out.push('\n');

    for spec in COMMANDS {
        let args = resolve_arg_values(spec.args);
        if !args.is_empty() {
            let joined = args.join(" ");
            out.push_str(&format!(
                "complete -c niridesk-ctl -n '__fish_seen_subcommand_from {}' -a '{}'\n",
                spec.name, joined
            ));
        }
        for flag in spec.flags {
            let short_part = flag
                .short
                .and_then(|s| s.strip_prefix('-'))
                .map(|c| format!(" -s {c}"))
                .unwrap_or_default();
            let long_name = flag.long.trim_start_matches('-');
            let value_part = if !flag.values.is_empty() {
                format!(" -r -a '{}'", flag.values.join(" "))
            } else if flag.takes_value {
                " -r".to_string()
            } else {
                String::new()
            };
            out.push_str(&format!(
                "complete -c niridesk-ctl -n '__fish_seen_subcommand_from {}'{short_part} -l {long_name}{value_part} -d '{}'\n",
                spec.name, flag.desc
            ));
        }
    }
    out
}

fn generate_zsh_completion() -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("#compdef niridesk-ctl\n\n");
    out.push_str("_niridesk_ctl() {\n");
    out.push_str("    local -a commands\n");
    out.push_str("    commands=(\n");
    for spec in COMMANDS {
        out.push_str(&format!("        '{}:{}'\n", spec.name, spec.desc));
    }
    out.push_str("    )\n\n");

    out.push_str("    _arguments -C \\\n");
    for flag in GLOBAL_FLAGS {
        let spec_str = if let Some(short) = flag.short {
            if flag.takes_value {
                format!("'({short} {long})'{{{short},{long}}}'[{desc}:value:_files]'", long = flag.long, desc = flag.desc)
            } else {
                format!("'({short} {long})'{{{short},{long}}}'[{desc}]'", long = flag.long, desc = flag.desc)
            }
        } else {
            format!("'{}[{}]'", flag.long, flag.desc)
        };
        out.push_str(&format!("        {spec_str} \\\n"));
    }
    out.push_str("        '1:subcommand:->command' \\\n");
    out.push_str("        '*::arg:->args'\n\n");

    out.push_str("    case $state in\n");
    out.push_str("        command)\n");
    out.push_str("            _describe -t commands 'niridesk-ctl subcommand' commands\n");
    out.push_str("            ;;\n");
    out.push_str("        args)\n");
    out.push_str("            case $words[1] in\n");
    for spec in COMMANDS {
        let args = resolve_arg_values(spec.args);
        if args.is_empty() && spec.flags.is_empty() {
            continue;
        }
        out.push_str(&format!("                {})\n", spec.name));
        if !spec.flags.is_empty() {
            out.push_str("                    _arguments \\\n");
            for flag in spec.flags {
                let value_spec = if !flag.values.is_empty() {
                    format!(":value:({})", flag.values.join(" "))
                } else if flag.takes_value {
                    ":value:".to_string()
                } else {
                    String::new()
                };
                if let Some(short) = flag.short {
                    out.push_str(&format!(
                        "                        '({short} {long})'{{{short},{long}}}'[{desc}{value_spec}]' \\\n",
                        long = flag.long,
                        desc = flag.desc,
                    ));
                } else {
                    out.push_str(&format!(
                        "                        '{long}[{desc}{value_spec}]' \\\n",
                        long = flag.long,
                        desc = flag.desc,
                    ));
                }
            }
            if !args.is_empty() {
                out.push_str(&format!(
                    "                        '1:value:({})'\n",
                    args.join(" ")
                ));
            } else {
                out.push_str("                        '*:arg:'\n");
            }
        } else {
            out.push_str(&format!(
                "                    _values '{}' {}\n",
                spec.name,
                args.join(" ")
            ));
        }
        out.push_str("                    ;;\n");
    }
    out.push_str("            esac\n");
    out.push_str("            ;;\n");
    out.push_str("    esac\n");
    out.push_str("}\n\n");
    out.push_str("_niridesk_ctl \"$@\"\n");
    out
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    const REQUIRED_SUBCOMMANDS: &[&str] = &[
        "ping",
        "status",
        "launcher",
        "clipboard",
        "windows",
        "commands",
        "deck",
        "island",
        "notifications",
        "notifications-clear",
        "dnd",
        "ai",
        "power",
        "theme-reload",
        "theme-toggle",
        "night-light-toggle",
        "mode",
        "rail-style",
        "dock-edge",
        "locale",
        "studio",
        "ocr",
        "record",
        "lock",
        "doctor",
        "monkey",
        "completions",
    ];

    #[test]
    fn completion_shell_parsing_accepts_all_three_shells_only() {
        for shell in CompletionShell::ALL {
            assert_eq!(CompletionShell::from_slug(shell.as_slug()), Some(shell));
        }
        assert_eq!(CompletionShell::from_slug("BASH"), Some(CompletionShell::Bash));
        assert_eq!(CompletionShell::from_slug("Fish"), Some(CompletionShell::Fish));
        assert_eq!(CompletionShell::from_slug("zsh"), Some(CompletionShell::Zsh));
        assert_eq!(CompletionShell::from_slug("powershell"), None);
        assert_eq!(CompletionShell::from_slug(""), None);
    }

    #[test]
    fn all_shells_cover_every_required_subcommand_and_argument_domain() {
        for shell in CompletionShell::ALL {
            let script = generate_completion(shell);
            assert!(!script.trim().is_empty(), "{shell:?} script was empty");
            for cmd in REQUIRED_SUBCOMMANDS {
                assert!(
                    script.contains(cmd),
                    "{shell:?} completion missing subcommand '{cmd}'"
                );
            }
            for mode in ["focus", "gaming", "presentation", "eco", "undo"] {
                assert!(
                    script.contains(mode),
                    "{shell:?} completion missing mode '{mode}'"
                );
            }
            for edge in ["left", "right", "top", "bottom"] {
                assert!(
                    script.contains(edge),
                    "{shell:?} completion missing dock-edge '{edge}'"
                );
            }
            for loc in ["zh_CN", "en_US"] {
                assert!(
                    script.contains(loc),
                    "{shell:?} completion missing locale '{loc}'"
                );
            }
            for style in ["floating", "unified", "floating_islands", "unified_spine"] {
                assert!(
                    script.contains(style),
                    "{shell:?} completion missing rail-style '{style}'"
                );
            }
            for tab in StudioTab::ALL {
                assert!(
                    script.contains(tab.as_slug()),
                    "{shell:?} completion missing studio tab '{}'",
                    tab.as_slug()
                );
            }
            let card_token = match shell {
                CompletionShell::Fish => "-l card",
                CompletionShell::Bash | CompletionShell::Zsh => "--card",
            };
            assert!(
                script.contains(card_token),
                "{shell:?} completion missing {card_token} flag"
            );
            for target_shell in ["bash", "fish", "zsh"] {
                assert!(
                    script.contains(target_shell),
                    "{shell:?} completion missing target shell '{target_shell}'"
                );
            }
        }
    }

    #[test]
    fn generated_bash_script_passes_bash_n_and_fish_zsh_have_valid_structure() {
        let bash_script = generate_completion(CompletionShell::Bash);
        assert!(bash_script.contains("_niridesk_ctl_completions"));
        assert!(bash_script.contains("complete -F _niridesk_ctl_completions niridesk-ctl"));
        let status = Command::new("bash")
            .arg("-n")
            .stdin(Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                child
                    .stdin
                    .as_mut()
                    .expect("stdin piped")
                    .write_all(bash_script.as_bytes())?;
                child.wait()
            })
            .expect("invoke bash -n");
        assert!(status.success(), "bash -n failed on generated completion script");

        let fish_script = generate_completion(CompletionShell::Fish);
        assert!(fish_script.starts_with("# fish completion for niridesk-ctl\n"));
        assert!(fish_script.contains("complete -c niridesk-ctl -f"));
        assert!(fish_script.contains("__fish_use_subcommand"));
        assert!(fish_script.contains("__fish_seen_subcommand_from studio"));
        if Command::new("fish").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok() {
            let fish_status = Command::new("fish")
                .arg("-n")
                .stdin(Stdio::piped())
                .spawn()
                .and_then(|mut child| {
                    use std::io::Write;
                    child
                        .stdin
                        .as_mut()
                        .expect("stdin piped")
                        .write_all(fish_script.as_bytes())?;
                    child.wait()
                })
                .expect("invoke fish -n");
            assert!(fish_status.success(), "fish -n failed on generated completion script");
        }

        let zsh_script = generate_completion(CompletionShell::Zsh);
        assert!(zsh_script.starts_with("#compdef niridesk-ctl\n"));
        assert!(zsh_script.contains("_niridesk_ctl() {"));
        assert!(zsh_script.contains("_arguments -C"));
        assert!(zsh_script.contains("_describe -t commands"));
        assert!(zsh_script.contains("_niridesk_ctl \"$@\""));
    }
}
