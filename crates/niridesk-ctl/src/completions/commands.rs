//! Canonical `COMMANDS` registry and argument/flag expansion helpers for shell completions.

use niridesk_ipc::{DockEdge, PerfMode, RailStyle, StudioTab, UiLocale};

use super::specs::{
    ArgValues, BRIGHTNESS_ACTIONS, CAST_ACTIONS, COLOR_PICK_FLAGS, CommandSpec, CompletionShell,
    DESKTOP_MODES, DOCTOR_FLAGS, EVENTS_FLAGS, FlagSpec, LAUNCH_TARGETS, MEDIA_ACTIONS,
    MONKEY_FLAGS, OSD_KINDS, RAIL_STYLE_COMPLETIONS, RAIL_STYLE_FLAGS, RECORD_ACTIONS,
    STUDIO_FLAGS, SURFACE_ACTIONS, SURFACE_NAMES, THEME_RELOAD_FLAGS, VOLUME_ACTIONS,
    WALLPAPER_ACTIONS, WORKSPACE_ACTIONS,
};

pub(super) const COMMANDS: &[CommandSpec] = &[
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
        desc: "Review a scene or undo in Studio",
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

pub(super) fn resolve_arg_values(args: ArgValues) -> Vec<&'static str> {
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

pub(super) fn flag_tokens(flags: &[FlagSpec]) -> Vec<&'static str> {
    let mut out = Vec::with_capacity(flags.len() * 2);
    for f in flags {
        out.push(f.long);
        if let Some(short) = f.short {
            out.push(short);
        }
    }
    out
}
