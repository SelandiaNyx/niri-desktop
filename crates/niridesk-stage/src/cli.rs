//! Command-line argument parsing and run-mode contracts for `niridesk-stage`.
//!
//! # Responsibilities
//! - Parses CLI flags into [`StageRunMode`] without touching the filesystem, Wayland, or EGL.
//! - Encodes locked Phase 2 defaults: resident GTK UI satellite
//!   ([`StageUiResidencePolicy::BalancedResident`]) and Vulkan-first panel rendering
//!   ([`UiGtkRendererPreference::VulkanFirst`]).
//!
//! # Non-Responsibilities
//! - Does NOT spawn subprocesses, read configuration files, bind sockets, or initialize graphics.
//!
//! # Safety & Invariants
//! - Pure safe Rust; validates numeric bounds (`rail_width_px`, `margin_px`, `shadow_pad_px`,
//!   `frames`, `exclusive_zone_override`) and rejects unknown or malformed flags explicitly.

use std::path::PathBuf;

use niridesk_design::{StageUiResidencePolicy, UiGtkRendererPreference};
use niridesk_protocol::stage::StageRole;

/// Screen edge where the Stage optical rail anchors via `zwlr_layer_surface_v1`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum StageEdge {
    #[default]
    Left,
    Right,
    Top,
    Bottom,
}

impl StageEdge {
    pub const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Top, Self::Bottom];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "left" | "l" => Some(Self::Left),
            "right" | "r" => Some(Self::Right),
            "top" | "t" => Some(Self::Top),
            "bottom" | "b" => Some(Self::Bottom),
            _ => None,
        }
    }

    /// Returns `true` when the rail runs vertically (`Left` / `Right`).
    pub const fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

/// Options for `--smoke-nested` isolated compositor verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmokeNestedOptions {
    pub frames: u32,
    pub edge: StageEdge,
    pub rail_width_px: i32,
    pub margin_px: i32,
    pub shadow_pad_px: i32,
    pub window_adjacent: bool,
    pub wallpaper_path: Option<PathBuf>,
    pub idle_ms: u64,
    pub report_path: Option<PathBuf>,
    /// Allows overriding `exclusive_zone` (e.g., `Some(0)` for overlay click-through testing).
    pub exclusive_zone_override: Option<i32>,
}

impl Default for SmokeNestedOptions {
    fn default() -> Self {
        Self {
            frames: 60,
            edge: StageEdge::Left,
            rail_width_px: 52,
            margin_px: 4,
            shadow_pad_px: 16,
            window_adjacent: false,
            wallpaper_path: None,
            idle_ms: 1000,
            report_path: None,
            exclusive_zone_override: None,
        }
    }
}

/// Options for the long-running `niridesk-stage` daemon mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageDaemonOptions {
    pub role: StageRole,
    pub socket_path: Option<PathBuf>,
    pub edge: StageEdge,
    pub wallpaper_path: Option<PathBuf>,
    /// Defaults to [`StageUiResidencePolicy::BalancedResident`] (Eco is manual opt-in).
    pub residence_policy: StageUiResidencePolicy,
    /// Defaults to [`UiGtkRendererPreference::VulkanFirst`] with automatic GL fallback.
    pub ui_renderer_pref: UiGtkRendererPreference,
    /// Ephemeral session mode avoids persisting runtime state changes.
    pub ephemeral: bool,
}

impl Default for StageDaemonOptions {
    fn default() -> Self {
        Self {
            role: StageRole::Full,
            socket_path: None,
            edge: StageEdge::Left,
            wallpaper_path: None,
            residence_policy: StageUiResidencePolicy::BalancedResident,
            ui_renderer_pref: UiGtkRendererPreference::VulkanFirst,
            ephemeral: false,
        }
    }
}

/// Parsed top-level execution mode for `niridesk-stage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageRunMode {
    Help,
    Version,
    SelfTest,
    SmokeNested(SmokeNestedOptions),
    Daemon(StageDaemonOptions),
}

/// Usage text printed for `--help` / `-h`.
pub const STAGE_HELP: &str = "\
niridesk-stage — Zero-GTK single-EGL/GLES 3.2 optical stage daemon

USAGE:
    niridesk-stage [OPTIONS]
    niridesk-stage --self-test
    niridesk-stage --smoke-nested [SMOKE OPTIONS]

OPTIONS:
    -h, --help                         Print this help text and exit
    -V, --version                      Print version and exit
        --self-test                    Run headless physics, layout, shader, and FFI self-checks
        --smoke-nested                 Run isolated nested compositor smoke test
        --role <wallpaper|full>        Daemon surface role: full (default) or wallpaper-only
        --socket <PATH>                Override IPC socket path (daemon mode)
        --edge <left|right|top|bottom> Anchor edge for the optical rail (default: left)
        --wallpaper <PATH>             Optional static PNG/JPEG/WebP wallpaper image path
        --residence <POLICY>           UI residence: balanced_resident (default), eco_on_demand,
                                       ultra_low_latency
        --ui-renderer <PREF>           UI renderer: vulkan_first (default), gl_forced, auto
        --ephemeral                    Run without writing persistent state

SMOKE OPTIONS:
        --frames <N>                   Number of frames to render in smoke test (default: 60)
        --rail-width <PX>              Logical rail pill thickness in px (default: 52)
        --margin <PX>                  Logical outer edge margin in px (default: 4)
        --shadow-pad <PX>              Logical transparent shadow pad in px (default: 16)
        --window-adjacent              Simulate an opaque window touching the rail (fade -> 0)
        --idle-ms <MS>                 Idle settle duration in ms (default: 1000)
        --report <PATH>                Write JSON smoke-test report to PATH
        --exclusive-zone <PX>          Override layer-shell exclusive_zone (0 = click-through)
";

/// Parse CLI arguments (excluding `argv[0]`) into a validated [`StageRunMode`].
pub fn parse_stage_cli<I, S>(args: I) -> Result<StageRunMode, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let items: Vec<String> = args.into_iter().map(Into::into).collect();
    let mut self_test = false;
    let mut smoke_nested = false;
    let mut daemon = StageDaemonOptions::default();
    let mut smoke = SmokeNestedOptions::default();
    let mut smoke_only_flag_seen = false;

    let mut idx = 0;
    while idx < items.len() {
        let arg = items[idx].as_str();
        match arg {
            "-h" | "--help" => return Ok(StageRunMode::Help),
            "-V" | "--version" => return Ok(StageRunMode::Version),
            "--self-test" => {
                self_test = true;
            }
            "--smoke-nested" => {
                smoke_nested = true;
            }
            "--role" => {
                let val = next_value(&items, &mut idx, "--role")?;
                daemon.role = StageRole::from_slug(val).ok_or_else(|| {
                    format!("invalid --role value '{val}' (expected wallpaper|full)")
                })?;
            }
            "--socket" => {
                let val = next_value(&items, &mut idx, "--socket")?;
                daemon.socket_path = Some(PathBuf::from(val));
            }
            "--edge" => {
                let val = next_value(&items, &mut idx, "--edge")?;
                let edge = StageEdge::from_slug(val)
                    .ok_or_else(|| format!("invalid --edge value '{val}' (expected left|right|top|bottom)"))?;
                daemon.edge = edge;
                smoke.edge = edge;
            }
            "--wallpaper" => {
                let val = next_value(&items, &mut idx, "--wallpaper")?;
                let path = PathBuf::from(val);
                daemon.wallpaper_path = Some(path.clone());
                smoke.wallpaper_path = Some(path);
            }
            "--residence" => {
                let val = next_value(&items, &mut idx, "--residence")?;
                daemon.residence_policy = StageUiResidencePolicy::from_slug(val).ok_or_else(|| {
                    format!(
                        "invalid --residence value '{val}' (expected balanced_resident|eco_on_demand|ultra_low_latency)"
                    )
                })?;
            }
            "--ui-renderer" => {
                let val = next_value(&items, &mut idx, "--ui-renderer")?;
                daemon.ui_renderer_pref =
                    UiGtkRendererPreference::from_slug(val).ok_or_else(|| {
                        format!(
                            "invalid --ui-renderer value '{val}' (expected vulkan_first|gl_forced|auto)"
                        )
                    })?;
            }
            "--ephemeral" => {
                daemon.ephemeral = true;
            }
            "--frames" => {
                let val = next_value(&items, &mut idx, "--frames")?;
                let frames: u32 = val
                    .parse()
                    .map_err(|_| format!("invalid --frames integer '{val}'"))?;
                if frames == 0 {
                    return Err("--frames must be >= 1".to_string());
                }
                smoke.frames = frames;
                smoke_only_flag_seen = true;
            }
            "--rail-width" => {
                let val = next_value(&items, &mut idx, "--rail-width")?;
                let px: i32 = val
                    .parse()
                    .map_err(|_| format!("invalid --rail-width integer '{val}'"))?;
                if !(16..=256).contains(&px) {
                    return Err(format!("--rail-width {px} out of supported range 16..=256"));
                }
                smoke.rail_width_px = px;
                smoke_only_flag_seen = true;
            }
            "--margin" => {
                let val = next_value(&items, &mut idx, "--margin")?;
                let px: i32 = val
                    .parse()
                    .map_err(|_| format!("invalid --margin integer '{val}'"))?;
                if !(0..=128).contains(&px) {
                    return Err(format!("--margin {px} out of supported range 0..=128"));
                }
                smoke.margin_px = px;
                smoke_only_flag_seen = true;
            }
            "--shadow-pad" => {
                let val = next_value(&items, &mut idx, "--shadow-pad")?;
                let px: i32 = val
                    .parse()
                    .map_err(|_| format!("invalid --shadow-pad integer '{val}'"))?;
                if !(0..=128).contains(&px) {
                    return Err(format!("--shadow-pad {px} out of supported range 0..=128"));
                }
                smoke.shadow_pad_px = px;
                smoke_only_flag_seen = true;
            }
            "--window-adjacent" => {
                smoke.window_adjacent = true;
                smoke_only_flag_seen = true;
            }
            "--idle-ms" => {
                let val = next_value(&items, &mut idx, "--idle-ms")?;
                let ms: u64 = val
                    .parse()
                    .map_err(|_| format!("invalid --idle-ms integer '{val}'"))?;
                smoke.idle_ms = ms;
                smoke_only_flag_seen = true;
            }
            "--report" => {
                let val = next_value(&items, &mut idx, "--report")?;
                smoke.report_path = Some(PathBuf::from(val));
                smoke_only_flag_seen = true;
            }
            "--exclusive-zone" => {
                let val = next_value(&items, &mut idx, "--exclusive-zone")?;
                let zone: i32 = val
                    .parse()
                    .map_err(|_| format!("invalid --exclusive-zone integer '{val}'"))?;
                if !(-1..=1024).contains(&zone) {
                    return Err(format!(
                        "--exclusive-zone {zone} out of supported range -1..=1024"
                    ));
                }
                smoke.exclusive_zone_override = Some(zone);
                smoke_only_flag_seen = true;
            }
            other => {
                return Err(format!("unknown argument '{other}' (try --help)"));
            }
        }
        idx += 1;
    }

    if self_test && smoke_nested {
        return Err("--self-test and --smoke-nested are mutually exclusive".to_string());
    }
    if self_test {
        return Ok(StageRunMode::SelfTest);
    }
    if smoke_nested {
        return Ok(StageRunMode::SmokeNested(smoke));
    }
    if smoke_only_flag_seen {
        return Err("smoke-test flags require --smoke-nested".to_string());
    }
    Ok(StageRunMode::Daemon(daemon))
}

fn next_value<'a>(items: &'a [String], idx: &mut usize, flag: &str) -> Result<&'a str, String> {
    let next = *idx + 1;
    if next >= items.len() {
        return Err(format!("missing value for {flag}"));
    }
    *idx = next;
    Ok(items[next].as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_daemon_enforces_resident_vulkan_first_policy() {
        let mode = parse_stage_cli(Vec::<String>::new()).expect("empty args parse");
        match mode {
            StageRunMode::Daemon(opts) => {
                assert_eq!(opts.role, StageRole::Full);
                assert_eq!(opts.residence_policy, StageUiResidencePolicy::BalancedResident);
                assert_eq!(opts.ui_renderer_pref, UiGtkRendererPreference::VulkanFirst);
                assert_eq!(opts.edge, StageEdge::Left);
                assert!(!opts.ephemeral);
            }
            other => panic!("expected Daemon, got {other:?}"),
        }
    }

    #[test]
    fn parses_daemon_role_and_socket_flags() {
        let mode = parse_stage_cli(["--role", "wallpaper", "--socket", "/run/user/1000/s.sock"])
            .expect("daemon role flags parse");
        match mode {
            StageRunMode::Daemon(opts) => {
                assert_eq!(opts.role, StageRole::Wallpaper);
                assert_eq!(opts.socket_path, Some(PathBuf::from("/run/user/1000/s.sock")));
            }
            other => panic!("expected Daemon, got {other:?}"),
        }
        assert!(parse_stage_cli(["--role", "invalid"]).is_err());
        assert!(parse_stage_cli(["--role"]).is_err());
        assert!(parse_stage_cli(["--socket"]).is_err());
    }

    #[test]
    fn parses_smoke_nested_with_all_overrides() {
        let mode = parse_stage_cli([
            "--smoke-nested",
            "--frames",
            "120",
            "--edge",
            "right",
            "--rail-width",
            "48",
            "--margin",
            "6",
            "--shadow-pad",
            "20",
            "--window-adjacent",
            "--idle-ms",
            "250",
            "--exclusive-zone",
            "0",
            "--wallpaper",
            "/tmp/test.png",
            "--report",
            "/tmp/report.json",
        ])
        .expect("smoke args parse");

        match mode {
            StageRunMode::SmokeNested(opts) => {
                assert_eq!(opts.frames, 120);
                assert_eq!(opts.edge, StageEdge::Right);
                assert_eq!(opts.rail_width_px, 48);
                assert_eq!(opts.margin_px, 6);
                assert_eq!(opts.shadow_pad_px, 20);
                assert!(opts.window_adjacent);
                assert_eq!(opts.idle_ms, 250);
                assert_eq!(opts.exclusive_zone_override, Some(0));
                assert_eq!(opts.wallpaper_path, Some(PathBuf::from("/tmp/test.png")));
                assert_eq!(opts.report_path, Some(PathBuf::from("/tmp/report.json")));
            }
            other => panic!("expected SmokeNested, got {other:?}"),
        }
    }

    #[test]
    fn rejects_conflicting_or_invalid_flags() {
        assert!(parse_stage_cli(["--self-test", "--smoke-nested"]).is_err());
        assert!(parse_stage_cli(["--frames", "10"]).is_err());
        assert!(parse_stage_cli(["--smoke-nested", "--frames", "0"]).is_err());
        assert!(parse_stage_cli(["--smoke-nested", "--rail-width", "4"]).is_err());
        assert!(parse_stage_cli(["--edge", "center"]).is_err());
        assert!(parse_stage_cli(["--residence", "turbo"]).is_err());
        assert!(parse_stage_cli(["--ui-renderer", "dx12"]).is_err());
        assert!(parse_stage_cli(["--unknown"]).is_err());
    }

    #[test]
    fn stage_edge_round_trips_all_orientations() {
        for edge in StageEdge::ALL {
            assert_eq!(StageEdge::from_slug(edge.as_str()), Some(edge));
        }
        assert!(StageEdge::Left.is_vertical());
        assert!(StageEdge::Right.is_vertical());
        assert!(!StageEdge::Top.is_vertical());
        assert!(!StageEdge::Bottom.is_vertical());
    }

    #[test]
    fn help_version_and_self_test_modes() {
        assert_eq!(parse_stage_cli(["--help"]).unwrap(), StageRunMode::Help);
        assert_eq!(parse_stage_cli(["-h"]).unwrap(), StageRunMode::Help);
        assert_eq!(parse_stage_cli(["--version"]).unwrap(), StageRunMode::Version);
        assert_eq!(parse_stage_cli(["-V"]).unwrap(), StageRunMode::Version);
        assert_eq!(
            parse_stage_cli(["--self-test"]).unwrap(),
            StageRunMode::SelfTest
        );
        assert!(STAGE_HELP.contains("balanced_resident"));
        assert!(STAGE_HELP.contains("vulkan_first"));
    }
}
