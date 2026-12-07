//! Native sub-millisecond RPC execution, bulletproof session lock fallback,
//! zero-Python `execvp` app launcher, native `niri msg pick-color` swatch pipeline,
//! and live IPC event stream watcher.

use std::env;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use selandia_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, OsdPayload,
    default_socket_path,
};
use serde::Serialize;
use thiserror::Error;

use crate::cli::{
    CliCommand, CliInvocation, ColorFormat, HELP_TEXT, LaunchCategory, OutputFormat,
};
use crate::monkey::{MonkeyConfig, run_monkey_suite};

/// Execution errors returned by `selandia-ctl`.
#[derive(Debug, Error)]
pub enum CtlError {
    #[error("IPC transport error ({socket}): {source}")]
    Ipc {
        socket: PathBuf,
        source: selandia_ipc::IpcError,
    },

    #[error("daemon returned error [{code:?}]: {message}")]
    Daemon {
        code: selandia_ipc::ErrorCode,
        message: String,
    },

    #[error("no installed executable found for '{category}' (searched: {candidates})")]
    AppNotFound {
        category: &'static str,
        candidates: String,
    },

    #[error("failed to exec '{program}': {source}")]
    ExecFailed {
        program: String,
        source: std::io::Error,
    },

    #[error("lock failed: daemon unreachable ({daemon_reason}) and no fallback locker binary found")]
    LockFallbackUnavailable { daemon_reason: String },

    #[error("color picker failed: {0}")]
    ColorPick(String),

    #[error("monkey suite failed: {0}")]
    Monkey(String),
}

/// Resolved zero-Python `execvp` launch plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// Parsed RGB color (`0..=255`) from `niri msg --json pick-color`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PickedColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl PickedColor {
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn to_rgb_css(self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }

    pub fn to_hsl_css(self) -> String {
        let rf = f64::from(self.r) / 255.0;
        let gf = f64::from(self.g) / 255.0;
        let bf = f64::from(self.b) / 255.0;
        let max = rf.max(gf).max(bf);
        let min = rf.min(gf).min(bf);
        let lightness = (max + min) * 0.5;

        let (hue, sat) = if (max - min).abs() < 1e-9 {
            (0.0, 0.0)
        } else {
            let d = max - min;
            let s = if lightness > 0.5 {
                d / (2.0 - max - min)
            } else {
                d / (max + min)
            };
            let h = if (max - rf).abs() < 1e-9 {
                let mut seg = (gf - bf) / d;
                if gf < bf {
                    seg += 6.0;
                }
                seg
            } else if (max - gf).abs() < 1e-9 {
                ((bf - rf) / d) + 2.0
            } else {
                ((rf - gf) / d) + 4.0
            };
            (h * 60.0, s)
        };

        format!(
            "hsl({}, {}%, {}%)",
            hue.round() as i32,
            (sat * 100.0).round() as i32,
            (lightness * 100.0).round() as i32
        )
    }

    pub fn format(self, fmt: ColorFormat) -> String {
        match fmt {
            ColorFormat::Hex => self.to_hex(),
            ColorFormat::Rgb => self.to_rgb_css(),
            ColorFormat::Hsl => self.to_hsl_css(),
        }
    }
}

/// Outcome of `lock_session_with_fallback` before/when invoking fallback binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockOutcome {
    LockedViaDaemon,
    ExecFallback(PathBuf),
}

/// Execute a parsed [`CliInvocation`] end-to-end.
pub async fn execute_invocation(invocation: CliInvocation) -> Result<(), CtlError> {
    let sock = invocation.socket_path.unwrap_or_else(default_socket_path);
    let format = invocation.format;

    match invocation.command {
        CliCommand::Help => {
            print!("{HELP_TEXT}");
            Ok(())
        }
        CliCommand::Version => {
            if format == OutputFormat::Json {
                println!(
                    "{}",
                    serde_json::json!({
                        "name": env!("CARGO_PKG_NAME"),
                        "version": env!("CARGO_PKG_VERSION"),
                        "protocol_version": selandia_ipc::PROTOCOL_VERSION,
                    })
                );
            } else {
                println!(
                    "{} {} (protocol v{})",
                    env!("CARGO_PKG_NAME"),
                    env!("CARGO_PKG_VERSION"),
                    selandia_ipc::PROTOCOL_VERSION
                );
            }
            Ok(())
        }
        CliCommand::Rpc(req) => {
            let started = Instant::now();
            let resp = IpcClient::send_oneshot(&sock, req)
                .await
                .map_err(|source| CtlError::Ipc {
                    socket: sock.clone(),
                    source,
                })?;
            let rtt = started.elapsed();
            if let DaemonResponse::Error { code, message } = resp {
                return Err(CtlError::Daemon { code, message });
            }
            print_response(&resp, format, rtt);
            Ok(())
        }
        CliCommand::VolumeSet { percent } => {
            let started = Instant::now();
            let mut client =
                IpcClient::connect(&sock)
                    .await
                    .map_err(|source| CtlError::Ipc {
                        socket: sock.clone(),
                        source,
                    })?;
            let current = match client
                .call(DaemonRequest::GetStateSnapshot)
                .await
                .map_err(|source| CtlError::Ipc {
                    socket: sock.clone(),
                    source,
                })? {
                DaemonResponse::StateSnapshot(snap) => snap.audio_volume_percent,
                DaemonResponse::Error { code, message } => {
                    return Err(CtlError::Daemon { code, message });
                }
                _ => percent,
            };
            let delta = (percent as i16).saturating_sub(current as i16);
            let resp = client
                .call(DaemonRequest::VolumeStep { delta })
                .await
                .map_err(|source| CtlError::Ipc {
                    socket: sock.clone(),
                    source,
                })?;
            if let DaemonResponse::Error { code, message } = resp {
                return Err(CtlError::Daemon { code, message });
            }
            print_response(&resp, format, started.elapsed());
            Ok(())
        }
        CliCommand::BrightnessSet { percent } => {
            let started = Instant::now();
            let mut client =
                IpcClient::connect(&sock)
                    .await
                    .map_err(|source| CtlError::Ipc {
                        socket: sock.clone(),
                        source,
                    })?;
            let current = match client
                .call(DaemonRequest::GetStateSnapshot)
                .await
                .map_err(|source| CtlError::Ipc {
                    socket: sock.clone(),
                    source,
                })? {
                DaemonResponse::StateSnapshot(snap) => snap.brightness_percent,
                DaemonResponse::Error { code, message } => {
                    return Err(CtlError::Daemon { code, message });
                }
                _ => percent,
            };
            let delta = i16::from(percent) - i16::from(current);
            let resp = client
                .call(DaemonRequest::BrightnessStep { delta })
                .await
                .map_err(|source| CtlError::Ipc {
                    socket: sock.clone(),
                    source,
                })?;
            if let DaemonResponse::Error { code, message } = resp {
                return Err(CtlError::Daemon { code, message });
            }
            print_response(&resp, format, started.elapsed());
            Ok(())
        }
        CliCommand::PerfStatus => {
            let resp = IpcClient::send_oneshot(&sock, DaemonRequest::GetStateSnapshot)
                .await
                .map_err(|source| CtlError::Ipc {
                    socket: sock.clone(),
                    source,
                })?;
            match resp {
                DaemonResponse::StateSnapshot(snap) => {
                    if format == OutputFormat::Json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "mode": snap.perf_mode.as_slug(),
                                "auto_enabled": snap.perf_auto,
                                "ppd_profile": snap.perf_mode.ppd_profile(),
                                "pipewire_quantum": snap.perf_mode.pipewire_quantum(),
                            }))
                            .unwrap_or_default()
                        );
                    } else {
                        println!(
                            "mode={} auto={} ppd={} quantum={}",
                            snap.perf_mode.as_slug(),
                            snap.perf_auto,
                            snap.perf_mode.ppd_profile(),
                            snap.perf_mode.pipewire_quantum()
                        );
                    }
                    Ok(())
                }
                DaemonResponse::Error { code, message } => {
                    Err(CtlError::Daemon { code, message })
                }
                other => {
                    print_response(&other, format, Duration::ZERO);
                    Ok(())
                }
            }
        }
        CliCommand::Lock => match prepare_lock_with_fallback(&sock, None).await? {
            LockOutcome::LockedViaDaemon => {
                if format == OutputFormat::Json {
                    println!(r#"{{"locked":true,"via":"daemon"}}"#);
                }
                Ok(())
            }
            LockOutcome::ExecFallback(locker_bin) => {
                let err = Command::new(&locker_bin).exec();
                Err(CtlError::ExecFailed {
                    program: locker_bin.display().to_string(),
                    source: err,
                })
            }
        },
        CliCommand::Launch {
            category,
            extra_args,
        } => {
            let stdin_is_tty = unsafe { libc::isatty(libc::STDIN_FILENO) } == 1;
            let plan = resolve_launch_plan(category, &extra_args, None, stdin_is_tty)?;
            let err = Command::new(&plan.program).args(&plan.args).exec();
            Err(CtlError::ExecFailed {
                program: plan.program.display().to_string(),
                source: err,
            })
        }
        CliCommand::ColorPick { format: fmt_opt } => {
            execute_color_pick(&sock, fmt_opt, format).await
        }
        CliCommand::Events { limit } => watch_events(&sock, limit, format).await,
        CliCommand::Monkey(cli_args) => {
            let cfg = MonkeyConfig::from_cli_args(&sock, cli_args);
            let report = run_monkey_suite(cfg)
                .await
                .map_err(|e| CtlError::Monkey(e.to_string()))?;
            if format == OutputFormat::Json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
                println!(
                    "Monkey Suite {}: seed=0x{:016X} rounds={} total_ops={} p95={:.2}ms p99={:.2}ms rss_delta={}KiB fd_delta={:+}",
                    if report.passed { "PASSED" } else { "FAILED" },
                    report.seed,
                    report.rounds,
                    report.total_operations,
                    report.overall_latency.p95_us as f64 / 1000.0,
                    report.overall_latency.p99_us as f64 / 1000.0,
                    report.rss_delta_kib,
                    report.fd_delta
                );
                for stage in &report.stages {
                    println!(
                        "  [Stage {}] {} — {} ops, p99={:.2}ms ({})",
                        stage.stage_number,
                        stage.name,
                        stage.operations,
                        stage.latency.p99_us as f64 / 1000.0,
                        if stage.passed { "ok" } else { "FAIL" }
                    );
                }
            }
            if !report.passed {
                return Err(CtlError::Monkey(report.failures.join("; ")));
            }
            Ok(())
        }
    }
}

/// Attempt `DaemonRequest::LockSession` over `sock` with a bounded 400ms timeout;
/// if the socket is missing, unresponsive, or returns `DaemonResponse::Error`,
/// resolve `selandia-lock` (or emergency `swaylock`) for direct `execvp`.
pub async fn prepare_lock_with_fallback(
    sock: &Path,
    search_path_override: Option<&str>,
) -> Result<LockOutcome, CtlError> {
    let rpc_attempt = tokio::time::timeout(
        Duration::from_millis(400),
        IpcClient::send_oneshot(sock, DaemonRequest::LockSession),
    )
    .await;

    let daemon_reason = match rpc_attempt {
        Ok(Ok(DaemonResponse::Error { code, message })) => {
            format!("daemon error {code:?}: {message}")
        }
        Ok(Ok(_)) => return Ok(LockOutcome::LockedViaDaemon),
        Ok(Err(ipc_err)) => ipc_err.to_string(),
        Err(_) => "daemon lock RPC timed out after 400ms".to_string(),
    };

    if let Some(bin) = resolve_lock_fallback_binary(search_path_override) {
        Ok(LockOutcome::ExecFallback(bin))
    } else {
        Err(CtlError::LockFallbackUnavailable { daemon_reason })
    }
}

/// Resolve the native `selandia-lock` executable (checking sibling binary next to `selandia-ctl`
/// first, then `$PATH`, then emergency `swaylock` fallback).
pub fn resolve_lock_fallback_binary(search_path_override: Option<&str>) -> Option<PathBuf> {
    if search_path_override.is_none()
        && let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("selandia-lock");
        if is_executable_file(&sibling) {
            return Some(sibling);
        }
    }

    for candidate in ["selandia-lock", "swaylock"] {
        if let Some(found) = find_executable_in_path(candidate, search_path_override) {
            return Some(found);
        }
    }
    None
}

/// Resolve a fast zero-Python [`LaunchPlan`] for `selandia-ctl launch <category>`.
pub fn resolve_launch_plan(
    category: LaunchCategory,
    extra_args: &[String],
    search_path_override: Option<&str>,
    stdin_is_tty: bool,
) -> Result<LaunchPlan, CtlError> {
    let candidates = candidate_apps_for_category(category, search_path_override.is_none());

    let mut chosen: Option<PathBuf> = None;
    for cand in &candidates {
        if let Some(bin) = resolve_binary_spec(cand, search_path_override) {
            chosen = Some(bin);
            break;
        }
    }

    let Some(program) = chosen else {
        return Err(CtlError::AppNotFound {
            category: category.as_slug(),
            candidates: candidates.join(", "),
        });
    };

    let bin_name = program
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();

    // Terminal-hosted TUI tools (`yazi`, `nvim`) launched from a Niri hotkey (no controlling TTY)
    // must be wrapped inside the user's terminal emulator so they render a window immediately.
    if !stdin_is_tty
        && matches!(bin_name, "yazi" | "nvim")
        && category != LaunchCategory::Terminal
        && let Ok(term_plan) =
            resolve_launch_plan(LaunchCategory::Terminal, &[], search_path_override, true)
    {
        let mut args = term_plan.args;
        args.push("-e".to_string());
        args.push(program.display().to_string());
        args.extend_from_slice(extra_args);
        return Ok(LaunchPlan {
            program: term_plan.program,
            args,
        });
    }

    let mut args = Vec::new();
    if category == LaunchCategory::Terminal
        && bin_name == "alacritty"
        && search_path_override.is_none()
        && !extra_args
            .iter()
            .any(|a| a == "--config-file" || a.starts_with("--config-file="))
        && let Some(cfg_file) = default_alacritty_theme_config()
    {
        args.push("--config-file".to_string());
        args.push(cfg_file.display().to_string());
    }
    args.extend_from_slice(extra_args);

    Ok(LaunchPlan { program, args })
}

fn candidate_apps_for_category(category: LaunchCategory, honor_env_and_state: bool) -> Vec<String> {
    let mut list: Vec<String> = Vec::with_capacity(8);

    if honor_env_and_state {
        match category {
            LaunchCategory::Terminal => {
                push_env_candidate(&mut list, "SELANDIA_TERMINAL");
                push_env_candidate(&mut list, "TERMINAL");
                if let Some(pref) = read_state_component_pref("terminal") {
                    push_unique(&mut list, pref);
                }
            }
            LaunchCategory::Files => {
                push_env_candidate(&mut list, "SELANDIA_FILES");
                push_env_candidate(&mut list, "FILE_MANAGER");
            }
            LaunchCategory::Browser => {
                push_env_candidate(&mut list, "SELANDIA_BROWSER");
                push_env_candidate(&mut list, "BROWSER");
            }
            LaunchCategory::Editor => {
                push_env_candidate(&mut list, "SELANDIA_EDITOR");
                push_env_candidate(&mut list, "VISUAL");
                push_env_candidate(&mut list, "EDITOR");
            }
            LaunchCategory::Input => {}
        }
    }

    let defaults: &[&str] = match category {
        LaunchCategory::Terminal => &["alacritty", "kitty", "foot", "ghostty", "wezterm"],
        LaunchCategory::Files => &["nautilus", "thunar", "dolphin", "yazi"],
        LaunchCategory::Browser => &["firefox", "chromium", "google-chrome-stable", "brave"],
        LaunchCategory::Editor => &["antigravity", "code", "codium", "nvim", "kate"],
        LaunchCategory::Input => &["fcitx5-config-qt", "fcitx5-configtool"],
    };

    for &item in defaults {
        push_unique(&mut list, item.to_string());
    }
    list
}

fn push_env_candidate(out: &mut Vec<String>, key: &str) {
    if let Ok(raw) = env::var(key) {
        let trimmed = raw.trim();
        if let Some(first_word) = trimmed.split_whitespace().next()
            && !first_word.is_empty()
            && !first_word.contains('\0')
        {
            push_unique(out, first_word.to_string());
        }
    }
}

fn push_unique(out: &mut Vec<String>, candidate: String) {
    if !candidate.is_empty() && !out.iter().any(|existing| existing == &candidate) {
        out.push(candidate);
    }
}

fn read_state_component_pref(key: &str) -> Option<String> {
    let state_base = env::var_os("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    let path = state_base.join("selandia-niri/components.json");
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let raw = fs::read_to_string(&path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get(key)?.as_str().map(str::to_string)
}

fn default_alacritty_theme_config() -> Option<PathBuf> {
    let cfg_base = env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    let candidate = cfg_base.join("niri/theme/alacritty.toml");
    if candidate.is_file() {
        Some(candidate)
    } else {
        None
    }
}

fn resolve_binary_spec(spec: &str, search_path_override: Option<&str>) -> Option<PathBuf> {
    if spec.contains('/') {
        let p = PathBuf::from(spec);
        return is_executable_file(&p).then_some(p);
    }
    find_executable_in_path(spec, search_path_override)
}

/// Fast POSIX `$PATH` lookup checking regular file + execute permission bits (`mode & 0o111 != 0`).
pub fn find_executable_in_path(name: &str, search_path_override: Option<&str>) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') || name.contains('\0') {
        return None;
    }
    let path_str = match search_path_override {
        Some(explicit) => explicit.to_string(),
        None => env::var("PATH").ok()?,
    };
    for dir in path_str.split(':').filter(|d| !d.is_empty()) {
        let candidate = Path::new(dir).join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111) != 0
}

/// Parse JSON output emitted by `niri msg --json pick-color`.
///
/// Supports both `{"rgb": [r, g, b]}` (`niri msg --json` unwrapped) and
/// `{"PickedColor": {"rgb": [r, g, b]}}` / `{"Ok": {"PickedColor": {"rgb": [r, g, b]}}}`
/// across normalized `0.0..=1.0` floats or `0..=255` byte channels.
pub fn parse_niri_picked_color(json_text: &str) -> Result<PickedColor, CtlError> {
    let val: serde_json::Value = serde_json::from_str(json_text.trim())
        .map_err(|e| CtlError::ColorPick(format!("invalid Niri pick-color JSON: {e}")))?;

    let rgb_arr = val
        .get("rgb")
        .or_else(|| val.get("PickedColor").and_then(|p| p.get("rgb")))
        .or_else(|| {
            val.get("Ok")
                .and_then(|ok| ok.get("PickedColor"))
                .and_then(|p| p.get("rgb"))
        })
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            CtlError::ColorPick("missing 'rgb' array in Niri pick-color output".to_string())
        })?;

    if rgb_arr.len() < 3 {
        return Err(CtlError::ColorPick(
            "expected at least 3 RGB channels".to_string(),
        ));
    }

    let raw_channels = [
        rgb_arr[0].as_f64(),
        rgb_arr[1].as_f64(),
        rgb_arr[2].as_f64(),
    ];
    let [Some(c0), Some(c1), Some(c2)] = raw_channels else {
        return Err(CtlError::ColorPick(
            "non-numeric RGB channel in pick-color output".to_string(),
        ));
    };
    if !c0.is_finite() || !c1.is_finite() || !c2.is_finite() {
        return Err(CtlError::ColorPick(
            "non-finite RGB channel in pick-color output".to_string(),
        ));
    }

    // Niri emits normalized 0.0..=1.0 sRGB floats; also handle 0..=255 integer scale if > 1.001.
    let uses_byte_scale = c0 > 1.001 || c1 > 1.001 || c2 > 1.001;
    let to_u8 = |v: f64| -> u8 {
        if uses_byte_scale {
            v.round().clamp(0.0, 255.0) as u8
        } else {
            (v.clamp(0.0, 1.0) * 255.0).round() as u8
        }
    };

    Ok(PickedColor {
        r: to_u8(c0),
        g: to_u8(c1),
        b: to_u8(c2),
    })
}

fn read_preferred_picker_format() -> ColorFormat {
    let Some(state_base) = env::var_os("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
    else {
        return ColorFormat::Hex;
    };
    let path = state_base.join("selandia-niri/omni_frontend_state.json");
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return ColorFormat::Hex;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return ColorFormat::Hex;
    }
    let Ok(raw) = fs::read_to_string(&path) else {
        return ColorFormat::Hex;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return ColorFormat::Hex;
    };
    val.get("capture.picker_format")
        .and_then(serde_json::Value::as_str)
        .and_then(ColorFormat::from_slug)
        .unwrap_or(ColorFormat::Hex)
}

async fn execute_color_pick(
    sock: &Path,
    explicit_fmt: Option<ColorFormat>,
    output_format: OutputFormat,
) -> Result<(), CtlError> {
    let niri_output = tokio::process::Command::new("niri")
        .args(["msg", "--json", "pick-color"])
        .output()
        .await
        .map_err(|e| CtlError::ColorPick(format!("failed to invoke 'niri msg --json pick-color': {e}")))?;

    if !niri_output.status.success() {
        let stderr = String::from_utf8_lossy(&niri_output.stderr);
        let detail = stderr.trim();
        return Err(CtlError::ColorPick(if detail.is_empty() {
            "color pick cancelled".to_string()
        } else {
            detail.to_string()
        }));
    }

    let stdout = String::from_utf8_lossy(&niri_output.stdout);
    let color = parse_niri_picked_color(&stdout)?;
    let fmt = explicit_fmt.unwrap_or_else(read_preferred_picker_format);
    let formatted = color.format(fmt);
    let hex = color.to_hex();

    dispatch_picked_color_to_shell(sock, color, &formatted).await;

    // Best-effort `wl-copy` sync if installed and daemon is not yet owning Wayland data-control.
    if let Some(wl_copy) = find_executable_in_path("wl-copy", None)
        && let Ok(mut child) = Command::new(wl_copy)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(formatted.as_bytes());
        }
        let _ = child.wait();
    }

    if output_format == OutputFormat::Json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "value": formatted,
                "hex": hex,
                "rgb": [color.r, color.g, color.b],
                "hsl": color.to_hsl_css(),
            }))
            .unwrap_or_default()
        );
    } else {
        println!("{formatted}");
    }
    Ok(())
}

/// Push a picked color into the `selandia-shell` clipboard store AND trigger a non-focus-stealing
/// `OsdPayload::Custom` swatch toast over `sock`.
pub async fn dispatch_picked_color_to_shell(
    sock: &Path,
    color: PickedColor,
    clipboard_text: &str,
) -> bool {
    let Ok(mut client) = IpcClient::connect(sock).await else {
        return false;
    };

    let clip_ok = client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::ClipboardInject {
            mime_type: "text/plain;charset=utf-8".to_string(),
            payload: clipboard_text.as_bytes().to_vec(),
        }))
        .await
        .is_ok();

    let swatch_label = format!("{} · RGB({}, {}, {})", color.to_hex(), color.r, color.g, color.b);
    let osd_ok = client
        .call(DaemonRequest::Osd(OsdPayload::Custom {
            icon: format!("color-swatch:{}", color.to_hex()),
            label: swatch_label,
            progress: None,
        }))
        .await
        .is_ok();

    clip_ok && osd_ok
}

async fn watch_events(
    sock: &Path,
    limit: Option<usize>,
    format: OutputFormat,
) -> Result<(), CtlError> {
    let client = IpcClient::connect(sock)
        .await
        .map_err(|source| CtlError::Ipc {
            socket: sock.to_path_buf(),
            source,
        })?;
    let mut stream = client
        .subscribe_events()
        .await
        .map_err(|source| CtlError::Ipc {
            socket: sock.to_path_buf(),
            source,
        })?;

    let mut seen = 0usize;
    if limit == Some(0) {
        return Ok(());
    }

    while let Some(event) = stream.next_event().await.map_err(|source| CtlError::Ipc {
        socket: sock.to_path_buf(),
        source,
    })? {
        print_event(&event, format);
        seen += 1;
        if let Some(max) = limit
            && seen >= max
        {
            break;
        }
    }
    Ok(())
}

fn print_response(resp: &DaemonResponse, format: OutputFormat, rtt: Duration) {
    if format == OutputFormat::Json {
        if let Ok(json) = serde_json::to_string_pretty(resp) {
            println!("{json}");
        }
        return;
    }

    match resp {
        DaemonResponse::Pong {
            pid,
            protocol_version,
            timestamp_ns,
        } => {
            println!(
                "pong pid={pid} protocol=v{protocol_version} rtt={:.3}ms ts={timestamp_ns}",
                rtt.as_secs_f64() * 1000.0
            );
        }
        DaemonResponse::Ack { message } => {
            println!("{message}");
        }
        DaemonResponse::SurfaceState { surface, visible } => {
            println!(
                "{surface}: {}",
                if *visible { "open" } else { "closed" }
            );
        }
        DaemonResponse::PerfState { mode, auto_enabled } => {
            println!(
                "perf={} auto={} ppd={} quantum={}",
                mode.as_slug(),
                auto_enabled,
                mode.ppd_profile(),
                mode.pipewire_quantum()
            );
        }
        DaemonResponse::IdleState { inhibited } => {
            println!("idle_inhibited={inhibited}");
        }
        DaemonResponse::BarState { visible } => {
            println!("nyx_rail={}", if *visible { "visible" } else { "hidden" });
        }
        DaemonResponse::StateSnapshot(snap) => {
            println!(
                "selandia-shell pid={} uptime={}ms rail={:?}({}) theme={}({}) perf={}(auto={}) vol={}%{} bright={}% dnd={} unread={} surfaces={:?}",
                snap.daemon_pid,
                snap.uptime_ms,
                snap.rail_edge,
                if snap.rail_visible { "visible" } else { "zen-hidden" },
                snap.active_theme_preset,
                if snap.dark_mode { "dark" } else { "light" },
                snap.perf_mode.as_slug(),
                snap.perf_auto,
                snap.audio_volume_percent,
                if snap.audio_muted { " [muted]" } else { "" },
                snap.brightness_percent,
                snap.dnd_enabled,
                snap.unread_notifications,
                snap.open_surfaces,
            );
        }
        DaemonResponse::MonkeyReport(rep) => {
            println!(
                "ok={} rss={}KiB fds={} widgets={} latency={}us dropped_frames={} surfaces={:?} warnings={}",
                rep.ok,
                rep.rss_kib,
                rep.open_fds,
                rep.widget_count,
                rep.last_dispatch_latency_us,
                rep.dropped_frames,
                rep.mapped_surfaces,
                rep.warnings.len()
            );
        }
        DaemonResponse::Subscribed => {
            println!("subscribed");
        }
        DaemonResponse::Error { code, message } => {
            eprintln!("error [{code:?}]: {message}");
        }
    }
}

fn print_event(ev: &DaemonEvent, format: OutputFormat) {
    if format == OutputFormat::Json {
        if let Ok(line) = serde_json::to_string(ev) {
            println!("{line}");
        }
        return;
    }

    match ev {
        DaemonEvent::SurfaceVisibilityChanged { surface, visible } => {
            println!(
                "[surface] {surface} -> {}",
                if *visible { "open" } else { "closed" }
            );
        }
        DaemonEvent::StateUpdated(snap) => {
            println!(
                "[state] pid={} theme={} perf={} open={:?}",
                snap.daemon_pid,
                snap.active_theme_preset,
                snap.perf_mode.as_slug(),
                snap.open_surfaces
            );
        }
        DaemonEvent::ThemeReloaded { preset, dark } => {
            println!(
                "[theme] preset={preset} mode={}",
                if *dark { "dark" } else { "light" }
            );
        }
        DaemonEvent::PerfModeChanged { mode, auto_enabled } => {
            println!("[perf] mode={} auto={auto_enabled}", mode.as_slug());
        }
        DaemonEvent::IdleInhibitChanged { inhibited } => {
            println!("[idle] inhibited={inhibited}");
        }
        DaemonEvent::NotificationAdded {
            id,
            app_name,
            summary,
            urgency,
        } => {
            println!("[notification #{id}] ({app_name}, urgency={urgency}) {summary}");
        }
        DaemonEvent::ClipboardUpdated {
            entry_id,
            mime_type,
            preview,
        } => {
            println!("[clipboard #{entry_id}] ({mime_type}) {preview}");
        }
        DaemonEvent::OsdTriggered(payload) => {
            println!("[osd] {payload:?}");
        }
    }
}
