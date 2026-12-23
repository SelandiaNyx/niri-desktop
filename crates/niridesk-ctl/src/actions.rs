//! Native sub-millisecond RPC execution, bulletproof session lock fallback,
//! zero-Python `execvp` app launcher, native `niri msg pick-color` swatch pipeline,
//! pure single-language (`zh_CN` / `en_US`) human output formatting, and live IPC event watcher.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use niridesk_design::find_preset;
use niridesk_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, DockEdge, IpcClient, MonkeyAction, OsdPayload,
    ShellStateSnapshot, UiLocale, default_socket_path,
};
use serde::Serialize;
use thiserror::Error;

use crate::cli::{
    CliCommand, CliInvocation, ColorFormat, LaunchCategory, OutputFormat, help_text_for_locale,
};
use crate::completions::generate_completion;
use crate::monkey::{MonkeyConfig, MonkeySuiteReport, run_monkey_suite};

/// Execution errors returned by `niridesk-ctl`.
#[derive(Debug, Error)]
pub enum CtlError {
    #[error("IPC transport error ({socket}): {source}")]
    Ipc {
        socket: PathBuf,
        source: niridesk_ipc::IpcError,
    },

    #[error("daemon returned error [{code:?}]: {message}")]
    Daemon {
        code: niridesk_ipc::ErrorCode,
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

    #[error("doctor diagnostics failed: {0}")]
    Doctor(String),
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

/// Outcome of `prepare_lock_with_fallback` before/when invoking fallback binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockOutcome {
    LockedViaDaemon,
    ExecFallback(PathBuf),
}

/// Resolve the active single-language [`UiLocale`] from `$NIRIDESK_LOCALE`, persisted
/// `language.json` / `appearance.json`, or POSIX environment variables.
pub fn resolve_active_cli_locale() -> UiLocale {
    if let Ok(explicit) = env::var("NIRIDESK_LOCALE")
        && let Some(parsed) = UiLocale::try_from_code(&explicit)
    {
        return parsed;
    }

    if let Some(state_base) = env::var_os("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
    {
        for (rel, keys) in [
            (
                "niridesk/language.json",
                &["ui_language", "locale"][..],
            ),
            (
                "niridesk/appearance.json",
                &["locale", "ui_language"][..],
            ),
        ] {
            let path = state_base.join(rel);
            if let Ok(meta) = fs::symlink_metadata(&path)
                && !meta.file_type().is_symlink()
                && meta.is_file()
                && let Ok(raw) = fs::read_to_string(&path)
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            {
                for &key in keys {
                    if let Some(code) = val.get(key).and_then(serde_json::Value::as_str)
                        && let Some(loc) = UiLocale::try_from_code(code)
                    {
                        return loc;
                    }
                }
            }
        }
    }

    UiLocale::from_env()
}

/// Execute a parsed [`CliInvocation`] end-to-end.
pub async fn execute_invocation(invocation: CliInvocation) -> Result<(), CtlError> {
    let sock = invocation.socket_path.unwrap_or_else(default_socket_path);
    let format = invocation.format;
    let locale = resolve_active_cli_locale();

    match invocation.command {
        CliCommand::Help => {
            print!("{}", help_text_for_locale(locale));
            Ok(())
        }
        CliCommand::Version => {
            if format == OutputFormat::Json {
                println!(
                    "{}",
                    serde_json::json!({
                        "name": env!("CARGO_PKG_NAME"),
                        "version": env!("CARGO_PKG_VERSION"),
                        "protocol_version": niridesk_ipc::PROTOCOL_VERSION,
                    })
                );
            } else {
                match locale {
                    UiLocale::ZhCn => println!(
                        "NiriDesk CLI v{}（IPC 协议 v{}）",
                        env!("CARGO_PKG_VERSION"),
                        niridesk_ipc::PROTOCOL_VERSION
                    ),
                    UiLocale::EnUs => println!(
                        "{} {} (protocol v{})",
                        env!("CARGO_PKG_NAME"),
                        env!("CARGO_PKG_VERSION"),
                        niridesk_ipc::PROTOCOL_VERSION
                    ),
                }
            }
            Ok(())
        }
        CliCommand::Rpc(req) => {
            let target_locale = match &req {
                DaemonRequest::SetLocale { locale: req_loc } => *req_loc,
                DaemonRequest::ReloadTheme {
                    locale: Some(req_loc),
                    ..
                } => *req_loc,
                _ => locale,
            };
            let started = Instant::now();
            let resp = IpcClient::send_oneshot(&sock, req)
                .await
                .map_err(|source| CtlError::Ipc {
                    socket: sock.clone(),
                    source,
                })?;
            handle_daemon_response(&resp, format, target_locale, started.elapsed())
        }
        CliCommand::LocaleToggle => {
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
                DaemonResponse::StateSnapshot(snap) => snap.locale,
                DaemonResponse::Error { code, message } => {
                    let err_resp = DaemonResponse::Error {
                        code,
                        message: message.clone(),
                    };
                    return handle_daemon_response(&err_resp, format, locale, started.elapsed());
                }
                _ => locale,
            };
            let next_locale = current.toggle();
            let resp = client
                .call(DaemonRequest::SetLocale {
                    locale: next_locale,
                })
                .await
                .map_err(|source| CtlError::Ipc {
                    socket: sock.clone(),
                    source,
                })?;
            handle_daemon_response(&resp, format, next_locale, started.elapsed())
        }
        CliCommand::VolumeSet { percent } => {
            let started = Instant::now();
            let resp = IpcClient::send_oneshot(&sock, DaemonRequest::VolumeSet { percent })
                .await
                .map_err(|source| CtlError::Ipc {
                    socket: sock.clone(),
                    source,
                })?;
            handle_daemon_response(&resp, format, locale, started.elapsed())
        }
        CliCommand::BrightnessSet { percent } => {
            let started = Instant::now();
            let resp = IpcClient::send_oneshot(&sock, DaemonRequest::BrightnessSet { percent })
                .await
                .map_err(|source| CtlError::Ipc {
                    socket: sock.clone(),
                    source,
                })?;
            handle_daemon_response(&resp, format, locale, started.elapsed())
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
                        println!("{}", format_perf_status_human(&snap, snap.locale));
                    }
                    Ok(())
                }
                DaemonResponse::Error { code, message } => {
                    let err_resp = DaemonResponse::Error {
                        code,
                        message: message.clone(),
                    };
                    handle_daemon_response(&err_resp, format, locale, Duration::ZERO)
                }
                other => {
                    print_response(&other, format, locale, Duration::ZERO);
                    Ok(())
                }
            }
        }
        CliCommand::RecordStatus => {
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
                                "recording_active": snap.recording_active,
                            }))
                            .unwrap_or_default()
                        );
                    } else {
                        println!("{}", format_record_status_human(&snap, snap.locale));
                    }
                    Ok(())
                }
                DaemonResponse::Error { code, message } => {
                    let err_resp = DaemonResponse::Error {
                        code,
                        message: message.clone(),
                    };
                    handle_daemon_response(&err_resp, format, locale, Duration::ZERO)
                }
                other => {
                    print_response(&other, format, locale, Duration::ZERO);
                    Ok(())
                }
            }
        }
        CliCommand::CastStatus => {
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
                                "active_cast_count": snap.active_cast_count,
                                "active_cast_dynamic": snap.active_cast_dynamic,
                                "active_cast_summary": snap.active_cast_summary,
                            }))
                            .unwrap_or_default()
                        );
                    } else {
                        println!("{}", format_cast_status_human(&snap, snap.locale));
                    }
                    Ok(())
                }
                DaemonResponse::Error { code, message } => {
                    let err_resp = DaemonResponse::Error {
                        code,
                        message: message.clone(),
                    };
                    handle_daemon_response(&err_resp, format, locale, Duration::ZERO)
                }
                other => {
                    print_response(&other, format, locale, Duration::ZERO);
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
        CliCommand::Events { limit } => watch_events(&sock, limit, format, locale).await,
        CliCommand::Completions(shell) => {
            print!("{}", generate_completion(shell));
            Ok(())
        }
        CliCommand::Doctor(doctor_args) => {
            crate::doctor::execute_doctor(&sock, doctor_args, format, locale).await
        }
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
                println!("{}", format_monkey_report_human(&report, locale));
            }
            if !report.passed {
                return Err(CtlError::Monkey(report.failures.join("; ")));
            }
            Ok(())
        }
    }
}

fn handle_daemon_response(
    resp: &DaemonResponse,
    format: OutputFormat,
    locale: UiLocale,
    rtt: Duration,
) -> Result<(), CtlError> {
    if let DaemonResponse::Error { code, message } = resp {
        if format == OutputFormat::Json {
            print_response(resp, format, locale, rtt);
        }
        return Err(CtlError::Daemon {
            code: *code,
            message: message.clone(),
        });
    }
    print_response(resp, format, locale, rtt);
    Ok(())
}

/// Attempt `DaemonRequest::LockSession` over `sock` with a bounded 400ms timeout;
/// if the socket is missing, unresponsive, or returns `DaemonResponse::Error`,
/// resolve `niridesk-lock` (or emergency `swaylock`) for direct `execvp`.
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

/// Resolve the native `niridesk-lock` executable (checking sibling binary next to `niridesk-ctl`
/// first, then `$PATH`, then emergency `swaylock` fallback).
pub fn resolve_lock_fallback_binary(search_path_override: Option<&str>) -> Option<PathBuf> {
    if search_path_override.is_none()
        && let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("niridesk-lock");
        if is_executable_file(&sibling) {
            return Some(sibling);
        }
    }

    for candidate in ["niridesk-lock", "swaylock"] {
        if let Some(found) = find_executable_in_path(candidate, search_path_override) {
            return Some(found);
        }
    }
    None
}

/// Resolve a fast zero-Python [`LaunchPlan`] for `niridesk-ctl launch <category>`.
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
        let term_name = term_plan
            .program
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let mut args = term_plan.args;
        match term_name {
            "foot" | "kitty" => args.push("--".to_string()),
            "wezterm" => {
                args.push("start".to_string());
                args.push("--".to_string());
            }
            _ => args.push("-e".to_string()),
        }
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
        && !user_alacritty_config_exists()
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
                push_env_candidate(&mut list, "NIRIDESK_TERMINAL");
                push_env_candidate(&mut list, "TERMINAL");
                if let Some(pref) = read_state_component_pref("terminal") {
                    push_unique(&mut list, pref);
                }
                if let Some(xdg_bin) =
                    resolve_xdg_default_app_binary(&["x-scheme-handler/terminal"])
                {
                    push_unique(&mut list, xdg_bin);
                }
            }
            LaunchCategory::Files => {
                push_env_candidate(&mut list, "NIRIDESK_FILES");
                push_env_candidate(&mut list, "FILE_MANAGER");
                if let Some(xdg_bin) = resolve_xdg_default_app_binary(&["inode/directory"]) {
                    push_unique(&mut list, xdg_bin);
                }
            }
            LaunchCategory::Browser => {
                push_env_candidate(&mut list, "NIRIDESK_BROWSER");
                push_env_candidate(&mut list, "BROWSER");
                if let Some(xdg_bin) = resolve_xdg_default_app_binary(&[
                    "x-scheme-handler/https",
                    "x-scheme-handler/http",
                    "text/html",
                ]) {
                    push_unique(&mut list, xdg_bin);
                }
            }
            LaunchCategory::Editor => {
                push_env_candidate(&mut list, "NIRIDESK_EDITOR");
                push_env_candidate(&mut list, "VISUAL");
                push_env_candidate(&mut list, "EDITOR");
                if let Some(xdg_bin) = resolve_xdg_default_app_binary(&["text/plain"]) {
                    push_unique(&mut list, xdg_bin);
                }
            }
            LaunchCategory::Input => {}
        }
    }

    let defaults: &[&str] = match category {
        LaunchCategory::Terminal => &["alacritty", "kitty", "foot", "ghostty", "wezterm"],
        LaunchCategory::Files => &["nautilus", "yazi", "thunar"],
        LaunchCategory::Browser => &["firefox", "chromium", "google-chrome-stable", "brave"],
        LaunchCategory::Editor => &["antigravity", "zeditor", "zed", "nvim"],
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
    let path = state_base.join("niridesk/components.json");
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let raw = fs::read_to_string(&path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get(key)?.as_str().map(str::to_string)
}

/// Resolve the user's `xdg-mime` / `mimeapps.list` default `.desktop` handler into its launchable
/// executable name (<0.1ms pure file read, zero subprocess overhead) so Studio's Default Apps
/// card directly governs `Mod+Return` / `Mod+E` / `Mod+W` / `Mod+C`.
fn resolve_xdg_default_app_binary(mime_types: &[&str]) -> Option<String> {
    let mut mimeapps_paths = Vec::new();
    if let Some(cfg) = env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    {
        mimeapps_paths.push(cfg.join("mimeapps.list"));
    }
    if let Some(data) = env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    {
        mimeapps_paths.push(data.join("applications/mimeapps.list"));
    }
    let desktop_id = mimeapps_paths
        .iter()
        .find_map(|p| parse_mimeapps_default(p, mime_types))?;
    resolve_desktop_entry_exec_bin(&desktop_id)
}

fn parse_mimeapps_default(path: &Path, mime_types: &[&str]) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let mut in_defaults = false;
    let mut matches: Vec<(&str, String)> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_defaults = trimmed == "[Default Applications]";
            continue;
        }
        if !in_defaults {
            continue;
        }
        if let Some((mime, rhs)) = trimmed.split_once('=') {
            let mime_k = mime.trim();
            if mime_types.contains(&mime_k)
                && let Some(first_id) = rhs
                    .split(';')
                    .map(str::trim)
                    .find(|s| s.ends_with(".desktop") && !s.contains('/'))
            {
                matches.push((mime_k, first_id.to_string()));
            }
        }
    }
    for &wanted in mime_types {
        if let Some((_, id)) = matches.iter().find(|(k, _)| *k == wanted) {
            return Some(id.clone());
        }
    }
    None
}

fn resolve_desktop_entry_exec_bin(desktop_id: &str) -> Option<String> {
    if desktop_id.contains('/') || !desktop_id.ends_with(".desktop") {
        return None;
    }
    let mut app_dirs = Vec::new();
    if let Some(data) = env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    {
        app_dirs.push(data.join("applications"));
        app_dirs.push(data.join("flatpak/exports/share/applications"));
    }
    app_dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    app_dirs.push(PathBuf::from("/usr/local/share/applications"));
    app_dirs.push(PathBuf::from("/usr/share/applications"));

    let entry_path = app_dirs
        .into_iter()
        .map(|d| d.join(desktop_id))
        .find(|p| p.is_file())?;
    let raw = fs::read_to_string(entry_path).ok()?;
    let mut in_entry = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_entry = trimmed == "[Desktop Entry]";
            continue;
        }
        if in_entry && let Some(exec_val) = trimmed.strip_prefix("Exec=") {
            return extract_desktop_exec_binary(exec_val);
        }
    }
    None
}

fn extract_desktop_exec_binary(exec_val: &str) -> Option<String> {
    for raw in exec_val.split_whitespace() {
        let clean = raw.trim_matches('"').trim_matches('\'');
        if clean.is_empty() || clean == "env" || clean.contains('=') {
            continue;
        }
        if !clean.contains('\0') {
            return Some(clean.to_string());
        }
    }
    None
}

fn user_alacritty_config_exists() -> bool {
    let Some(cfg_base) = env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    else {
        return false;
    };
    cfg_base.join("alacritty/alacritty.toml").is_file()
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
    let path = state_base.join("niridesk/omni_frontend_state.json");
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
        .map_err(|e| {
            CtlError::ColorPick(format!("failed to invoke 'niri msg --json pick-color': {e}"))
        })?;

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

    // Best-effort `wl-copy` sync offloaded to async process with timeout so Tokio reactor stays unblocked.
    if let Some(wl_copy) = find_executable_in_path("wl-copy", None)
        && let Ok(mut child) = tokio::process::Command::new(wl_copy)
            .args(["--type", "text/plain;charset=utf-8"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
    {
        use tokio::io::AsyncWriteExt;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                stdin.write_all(formatted.as_bytes()),
            )
            .await;
            let _ = stdin.shutdown().await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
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

/// Format a strictly single-language OSD swatch label for [`PickedColor`].
pub fn format_picked_color_osd_label(color: PickedColor, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!(
            "已复制 {}（RGB {}, {}, {}）",
            color.to_hex(),
            color.r,
            color.g,
            color.b
        ),
        UiLocale::EnUs => format!(
            "Copied {} (RGB {}, {}, {})",
            color.to_hex(),
            color.r,
            color.g,
            color.b
        ),
    }
}

/// Push a picked color into the `niridesk-shell` clipboard store AND trigger a non-focus-stealing
/// single-language `OsdPayload::Custom` swatch toast over `sock`.
pub async fn dispatch_picked_color_to_shell(
    sock: &Path,
    color: PickedColor,
    clipboard_text: &str,
) -> bool {
    let Ok(mut client) = IpcClient::connect(sock).await else {
        return false;
    };

    let daemon_locale = match client.call(DaemonRequest::GetStateSnapshot).await {
        Ok(DaemonResponse::StateSnapshot(snap)) => snap.locale,
        _ => resolve_active_cli_locale(),
    };

    let clip_ok = client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::ClipboardInject {
            mime_type: "text/plain;charset=utf-8".to_string(),
            payload: clipboard_text.as_bytes().to_vec(),
        }))
        .await
        .is_ok();

    // Persist into Studio's 24-Color Swatch History (`StateStore` + `color_swatches.json`)
    // so `Mod+Shift+C` colors appear immediately in Studio's Capture / OCR & Swatches panel.
    let _ = client
        .call(DaemonRequest::RecordColorSwatch {
            r: color.r,
            g: color.g,
            b: color.b,
        })
        .await;

    let swatch_label = format_picked_color_osd_label(color, daemon_locale);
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
    locale: UiLocale,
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
        if format == OutputFormat::Json {
            if let Ok(line) = serde_json::to_string(&event) {
                println!("{line}");
            }
        } else {
            println!("{}", format_event_human(&event, locale));
        }
        seen += 1;
        if let Some(max) = limit
            && seen >= max
        {
            break;
        }
    }
    Ok(())
}

fn localize_surface_name(surface: &str, locale: UiLocale) -> &'static str {
    match (surface, locale) {
        ("niridesk-omniray", UiLocale::ZhCn) => "Omni-Ray",
        ("niridesk-ai", UiLocale::ZhCn) => "AI 侧栏",
        ("niridesk-studio", UiLocale::ZhCn) => "Studio",
        ("niridesk-notifications", UiLocale::ZhCn) => "通知中心",
        ("niridesk-deck", UiLocale::ZhCn) => "快捷控制面板",
        ("niridesk-island", UiLocale::ZhCn) => "灵动岛",
        ("niridesk-power", UiLocale::ZhCn) => "电源菜单",
        ("niridesk-osd", UiLocale::ZhCn) => "OSD",
        ("niridesk-toast", UiLocale::ZhCn) => "通知横幅",
        ("niridesk-rail", UiLocale::ZhCn) => "空间侧栏",
        ("niridesk-rail-apps", UiLocale::ZhCn) => "应用坞悬浮岛",
        ("niridesk-rail-center", UiLocale::ZhCn) => "时钟灵动岛",
        ("niridesk-rail-telemetry", UiLocale::ZhCn) => "遥测与托盘岛",
        ("niridesk-rail-end", UiLocale::ZhCn) => "快捷操作岛",
        ("niridesk-polkit", UiLocale::ZhCn) => "Polkit 鉴权窗口",
        ("niridesk-passkey", UiLocale::ZhCn) => "通行密钥验证窗口",
        ("niridesk-wallpaper", UiLocale::ZhCn) => "桌面壁纸层",
        (_, UiLocale::ZhCn) => "桌面浮层",
        ("niridesk-omniray", UiLocale::EnUs) => "Omni-Ray",
        ("niridesk-ai", UiLocale::EnUs) => "AI Drawer",
        ("niridesk-studio", UiLocale::EnUs) => "Studio",
        ("niridesk-notifications", UiLocale::EnUs) => "Notifications",
        ("niridesk-deck", UiLocale::EnUs) => "Quick Deck",
        ("niridesk-island", UiLocale::EnUs) => "Dynamic Island",
        ("niridesk-power", UiLocale::EnUs) => "Power Menu",
        ("niridesk-osd", UiLocale::EnUs) => "OSD",
        ("niridesk-toast", UiLocale::EnUs) => "Notification Toast",
        ("niridesk-rail", UiLocale::EnUs) => "Spatial Rail",
        ("niridesk-rail-apps", UiLocale::EnUs) => "Rail Apps Island",
        ("niridesk-rail-center", UiLocale::EnUs) => "Rail Center Island",
        ("niridesk-rail-telemetry", UiLocale::EnUs) => "Rail Telemetry Island",
        ("niridesk-rail-end", UiLocale::EnUs) => "Rail Actions Island",
        ("niridesk-polkit", UiLocale::EnUs) => "Polkit Prompt",
        ("niridesk-passkey", UiLocale::EnUs) => "Passkey Prompt",
        ("niridesk-wallpaper", UiLocale::EnUs) => "Wallpaper Layer",
        (_, UiLocale::EnUs) => "Shell Surface",
    }
}

fn localize_preset_name(preset_id: &str, locale: UiLocale) -> String {
    if let Some(preset) = find_preset(preset_id) {
        return preset.label(locale).to_string();
    }
    match locale {
        UiLocale::ZhCn => "自定义主题".to_string(),
        UiLocale::EnUs => preset_id.to_string(),
    }
}

fn localize_ack_message(raw: &str, locale: UiLocale) -> String {
    let trimmed = raw.trim();
    match locale {
        UiLocale::EnUs => {
            if niridesk_design::contains_cjk(trimmed) {
                "Operation completed".to_string()
            } else {
                trimmed.to_string()
            }
        }
        UiLocale::ZhCn => {
            match trimmed {
                "clipboard cleared" => return "已清空剪贴板历史".to_string(),
                "notifications cleared" => return "已清空全部通知".to_string(),
                "wallpaper cycled" => return "已切换下一张壁纸".to_string(),
                "wallpaper updated" => return "已应用新壁纸".to_string(),
                "wallpaper display updated" => return "已重载壁纸显示参数".to_string(),
                "session locked" | "session lock dispatched" => return "会话已锁定".to_string(),
                "ocr captured" | "ocr_dispatched" => {
                    return "已启动选区屏幕识字".to_string();
                }
                "screen_record_toggled" => return "已切换硬件屏幕录制状态".to_string(),
                "notification rules reloaded" => return "已重载通知过滤规则".to_string(),
                "power timers reloaded" => return "已重载空闲电源计时器".to_string(),
                "performance policy reloaded" => return "已重载性能与游戏策略".to_string(),
                _ => {}
            }
            if let Some(val) = trimmed.strip_prefix("dnd=") {
                let on = val == "true";
                return format!("勿扰模式：{}", if on { "已开启" } else { "已关闭" });
            }
            if let Some(val) = trimmed.strip_prefix("rail_edge=") {
                let label = DockEdge::from_slug(val)
                    .map(|e| e.label(UiLocale::ZhCn))
                    .unwrap_or("左侧");
                return format!("侧栏停靠位置：{label}");
            }
            if let Some(rest) = trimmed.strip_prefix("rail_style=") {
                let mut parts = rest.split_whitespace();
                let slug = parts.next().unwrap_or("");
                let label = niridesk_ipc::RailStyle::from_slug(slug)
                    .map(|s| s.label(UiLocale::ZhCn))
                    .unwrap_or("多段悬浮岛");
                if let Some(telem) = parts.find_map(|tok| tok.strip_prefix("telemetry=")) {
                    let state = if telem == "true" { "开启" } else { "关闭" };
                    return format!("侧栏形态：{label}（遥测：{state}）");
                }
                return format!("侧栏形态：{label}");
            }
            if let Some(val) = trimmed.strip_prefix("locale=") {
                return match UiLocale::from_code(val) {
                    UiLocale::ZhCn => "界面语言：简体中文".to_string(),
                    UiLocale::EnUs => "已切换为英文界面".to_string(),
                };
            }
            if let Some(val) = trimmed.strip_prefix("audio_overamp=") {
                let on = val == "true";
                return format!("音量超幅上限：{}", if on { "150%" } else { "100%" });
            }
            if let Some(rest) = trimmed.strip_prefix("night_light=") {
                let on = rest.starts_with("true");
                return format!("护眼夜览：{}", if on { "已开启" } else { "已关闭" });
            }
            if let Some(val) = trimmed.strip_prefix("dark=") {
                let is_dark = val == "true";
                return format!("主题明暗：{}", if is_dark { "深色" } else { "浅色" });
            }
            if let Some(rest) = trimmed.strip_prefix("mode=") {
                let slug = rest.split_whitespace().next().unwrap_or("");
                return match slug {
                    "focus" => "已切换至专注模式".to_string(),
                    "gaming" => "已切换至游戏模式".to_string(),
                    "presentation" => "已切换至演示模式".to_string(),
                    "eco" => "已切换至省电模式".to_string(),
                    "undo" => "已恢复先前桌面状态".to_string(),
                    "none" => "当前没有可恢复的场景快照".to_string(),
                    _ => "桌面场景模式已更新".to_string(),
                };
            }
            if let Some(val) = trimmed.strip_prefix("recording_active=") {
                let on = val == "true";
                return format!("屏幕录制：{}", if on { "进行中" } else { "已停止" });
            }
            if let Some(val) = trimmed.strip_prefix("volume=") {
                return format!("当前音量：{val}");
            }
            if let Some(val) = trimmed.strip_prefix("brightness=") {
                return format!("屏幕亮度：{val}");
            }
            if let Some(val) = trimmed.strip_prefix("muted=") {
                let on = val == "true";
                return format!("音频静音：{}", if on { "已开启" } else { "已取消" });
            }
            if let Some(val) = trimmed.strip_prefix("mic_muted=") {
                let on = val == "true";
                return format!("麦克风静音：{}", if on { "已开启" } else { "已取消" });
            }
            if trimmed.starts_with("theme=") {
                return "主题与外观配置已更新".to_string();
            }
            if trimmed.starts_with("media=") {
                return "已发送媒体播放指令".to_string();
            }
            if niridesk_design::validate_single_language_copy(UiLocale::ZhCn, trimmed).is_ok() {
                trimmed.to_string()
            } else {
                "操作已完成".to_string()
            }
        }
    }
}

/// Format `perf-status` output strictly in `locale`.
pub fn format_perf_status_human(snap: &ShellStateSnapshot, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!(
            "性能模式：{}，自动游戏识别：{}，PipeWire 周期：{}",
            snap.perf_mode.label(UiLocale::ZhCn),
            if snap.perf_auto { "开启" } else { "关闭" },
            snap.perf_mode.pipewire_quantum()
        ),
        UiLocale::EnUs => format!(
            "Performance mode: {} (auto={}, ppd={}, quantum={})",
            snap.perf_mode.label(UiLocale::EnUs),
            snap.perf_auto,
            snap.perf_mode.ppd_profile(),
            snap.perf_mode.pipewire_quantum()
        ),
    }
}

/// Format `cast status` output strictly in `locale`.
pub fn format_cast_status_human(snap: &ShellStateSnapshot, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => {
            if snap.active_cast_count == 0 {
                "屏幕共享：当前无活跃投屏流".to_string()
            } else {
                format!(
                    "屏幕共享：{} 路活跃（{}）",
                    snap.active_cast_count,
                    if snap.active_cast_dynamic {
                        "含动态目标会话"
                    } else {
                        "固定目标"
                    }
                )
            }
        }
        UiLocale::EnUs => {
            if snap.active_cast_count == 0 {
                "Screencast: no active streams".to_string()
            } else {
                format!(
                    "Screencast: {} active stream(s) (dynamic={})",
                    snap.active_cast_count, snap.active_cast_dynamic
                )
            }
        }
    }
}

/// Format `record status` output strictly in `locale`.
pub fn format_record_status_human(snap: &ShellStateSnapshot, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!(
            "屏幕录制：{}",
            if snap.recording_active {
                "进行中"
            } else {
                "未开启"
            }
        ),
        UiLocale::EnUs => format!(
            "Screen recording: {}",
            if snap.recording_active {
                "active"
            } else {
                "inactive"
            }
        ),
    }
}

/// Format a [`DaemonResponse`] for terminal display strictly in `locale`.
pub fn format_response_human(resp: &DaemonResponse, locale: UiLocale, rtt: Duration) -> String {
    match resp {
        DaemonResponse::Pong {
            pid,
            protocol_version,
            ..
        } => match locale {
            UiLocale::ZhCn => format!(
                "守护进程在线 PID={pid} 协议=v{protocol_version} 响应={:.3}ms",
                rtt.as_secs_f64() * 1000.0
            ),
            UiLocale::EnUs => format!(
                "Daemon online: PID={pid} protocol=v{protocol_version} rtt={:.3}ms",
                rtt.as_secs_f64() * 1000.0
            ),
        },
        DaemonResponse::Ack { message } => localize_ack_message(message, locale),
        DaemonResponse::SurfaceState { surface, visible } => {
            let name = localize_surface_name(surface, locale);
            match locale {
                UiLocale::ZhCn => {
                    format!("{name}：{}", if *visible { "已打开" } else { "已关闭" })
                }
                UiLocale::EnUs => {
                    format!("{name}: {}", if *visible { "open" } else { "closed" })
                }
            }
        }
        DaemonResponse::PerfState { mode, auto_enabled } => match locale {
            UiLocale::ZhCn => format!(
                "性能模式：{}，自动调度：{}，PipeWire 周期：{}",
                mode.label(UiLocale::ZhCn),
                if *auto_enabled { "开启" } else { "关闭" },
                mode.pipewire_quantum()
            ),
            UiLocale::EnUs => format!(
                "Performance: {} (auto={}, ppd={}, quantum={})",
                mode.label(UiLocale::EnUs),
                auto_enabled,
                mode.ppd_profile(),
                mode.pipewire_quantum()
            ),
        },
        DaemonResponse::IdleState { inhibited } => match locale {
            UiLocale::ZhCn => format!(
                "保持唤醒：{}",
                if *inhibited { "已开启" } else { "已关闭" }
            ),
            UiLocale::EnUs => format!(
                "Idle inhibitor: {}",
                if *inhibited { "enabled" } else { "disabled" }
            ),
        },
        DaemonResponse::BarState { visible } => match locale {
            UiLocale::ZhCn => format!(
                "空间侧栏：{}",
                if *visible { "常驻显示" } else { "自动隐藏" }
            ),
            UiLocale::EnUs => format!(
                "Spatial Rail: {}",
                if *visible { "visible" } else { "hidden" }
            ),
        },
        DaemonResponse::StateSnapshot(snap) => {
            let out_loc = snap.locale;
            match out_loc {
                UiLocale::ZhCn => {
                    let open_labels: Vec<&str> = snap
                        .open_surfaces
                        .iter()
                        .map(|s| localize_surface_name(s, UiLocale::ZhCn))
                        .collect();
                    let open_desc = if open_labels.is_empty() {
                        "无".to_string()
                    } else {
                        open_labels.join("、")
                    };
                    format!(
                        "NiriDesk 守护进程 PID={} 运行={}ms 侧栏={}（{}） 主题={}（{}） 性能={} 音量={}%{} 亮度={}% 勿扰={} 未读={} 录屏={} 托盘={} 窗口={} 活跃浮层={}",
                        snap.daemon_pid,
                        snap.uptime_ms,
                        snap.rail_edge.label(UiLocale::ZhCn),
                        if snap.rail_visible { "显示" } else { "隐藏" },
                        localize_preset_name(&snap.active_theme_preset, UiLocale::ZhCn),
                        if snap.dark_mode { "深色" } else { "浅色" },
                        snap.perf_mode.label(UiLocale::ZhCn),
                        snap.audio_volume_percent,
                        if snap.audio_muted { "（静音）" } else { "" },
                        snap.brightness_percent,
                        if snap.dnd_enabled { "开启" } else { "关闭" },
                        snap.unread_notifications,
                        if snap.recording_active { "进行中" } else { "未开启" },
                        snap.tray_item_count,
                        snap.running_window_count,
                        open_desc,
                    )
                }
                UiLocale::EnUs => format!(
                    "NiriDesk Shell PID={} uptime={}ms rail={}({}) locale={} theme={}({}) perf={}(auto={}) vol={}%{} bright={}% dnd={} unread={} recording={} tray={} windows={} surfaces={:?}",
                    snap.daemon_pid,
                    snap.uptime_ms,
                    snap.rail_edge.label(UiLocale::EnUs),
                    if snap.rail_visible { "visible" } else { "hidden" },
                    snap.locale.as_code(),
                    localize_preset_name(&snap.active_theme_preset, UiLocale::EnUs),
                    if snap.dark_mode { "Dark" } else { "Light" },
                    snap.perf_mode.label(UiLocale::EnUs),
                    snap.perf_auto,
                    snap.audio_volume_percent,
                    if snap.audio_muted { " [muted]" } else { "" },
                    snap.brightness_percent,
                    snap.dnd_enabled,
                    snap.unread_notifications,
                    snap.recording_active,
                    snap.tray_item_count,
                    snap.running_window_count,
                    snap.open_surfaces,
                ),
            }
        }
        DaemonResponse::MonkeyReport(rep) => match locale {
            UiLocale::ZhCn => format!(
                "健康探测：状态={} 内存={}KiB FD={} 组件数={} 延迟={}us 丢帧={} 告警数={}",
                if rep.ok { "正常" } else { "异常" },
                rep.rss_kib,
                rep.open_fds,
                rep.widget_count,
                rep.last_dispatch_latency_us,
                rep.dropped_frames,
                rep.warnings.len()
            ),
            UiLocale::EnUs => format!(
                "Health probe: ok={} rss={}KiB fds={} widgets={} latency={}us dropped_frames={} warnings={}",
                rep.ok,
                rep.rss_kib,
                rep.open_fds,
                rep.widget_count,
                rep.last_dispatch_latency_us,
                rep.dropped_frames,
                rep.warnings.len()
            ),
        },
        DaemonResponse::Subscribed => match locale {
            UiLocale::ZhCn => "已订阅 IPC 事件流".to_string(),
            UiLocale::EnUs => "Subscribed to IPC events".to_string(),
        },
        DaemonResponse::Error { code, message } => match locale {
            UiLocale::ZhCn => format!("守护进程返回错误（代码={}): {}", error_code_zh(*code), localize_ack_message(message, UiLocale::ZhCn)),
            UiLocale::EnUs => format!("Daemon error [{code:?}]: {message}"),
        },
    }
}

const fn error_code_zh(code: niridesk_ipc::ErrorCode) -> &'static str {
    match code {
        niridesk_ipc::ErrorCode::InvalidArgument => "参数无效",
        niridesk_ipc::ErrorCode::UnsupportedOperation => "不支持该操作",
        niridesk_ipc::ErrorCode::SubsystemUnavailable => "子系统不可用",
        niridesk_ipc::ErrorCode::InternalError => "内部错误",
    }
}

fn print_response(resp: &DaemonResponse, format: OutputFormat, locale: UiLocale, rtt: Duration) {
    if format == OutputFormat::Json {
        if let Ok(json) = serde_json::to_string_pretty(resp) {
            println!("{json}");
        }
        return;
    }
    if matches!(resp, DaemonResponse::Error { .. }) {
        eprintln!("{}", format_response_human(resp, locale, rtt));
    } else {
        println!("{}", format_response_human(resp, locale, rtt));
    }
}

/// Format a streamed [`DaemonEvent`] strictly in `locale`.
pub fn format_event_human(ev: &DaemonEvent, locale: UiLocale) -> String {
    match ev {
        DaemonEvent::SurfaceVisibilityChanged { surface, visible } => {
            let name = localize_surface_name(surface, locale);
            match locale {
                UiLocale::ZhCn => format!(
                    "浮层变更：{name} -> {}",
                    if *visible { "已打开" } else { "已关闭" }
                ),
                UiLocale::EnUs => format!(
                    "[surface] {name} -> {}",
                    if *visible { "open" } else { "closed" }
                ),
            }
        }
        DaemonEvent::StateUpdated(snap) => match locale {
            UiLocale::ZhCn => format!(
                "状态更新：PID={} 侧栏={} 主题={} 性能={} 托盘={} 窗口={}",
                snap.daemon_pid,
                snap.rail_edge.label(UiLocale::ZhCn),
                localize_preset_name(&snap.active_theme_preset, UiLocale::ZhCn),
                snap.perf_mode.label(UiLocale::ZhCn),
                snap.tray_item_count,
                snap.running_window_count,
            ),
            UiLocale::EnUs => format!(
                "[state] PID={} edge={} theme={} perf={} tray={} windows={}",
                snap.daemon_pid,
                snap.rail_edge.label(UiLocale::EnUs),
                localize_preset_name(&snap.active_theme_preset, UiLocale::EnUs),
                snap.perf_mode.label(UiLocale::EnUs),
                snap.tray_item_count,
                snap.running_window_count,
            ),
        },
        DaemonEvent::ThemeReloaded { preset, dark } => match locale {
            UiLocale::ZhCn => format!(
                "主题重载：{}（{}）",
                localize_preset_name(preset, UiLocale::ZhCn),
                if *dark { "深色" } else { "浅色" }
            ),
            UiLocale::EnUs => format!(
                "[theme] preset={} mode={}",
                localize_preset_name(preset, UiLocale::EnUs),
                if *dark { "Dark" } else { "Light" }
            ),
        },
        DaemonEvent::PerfModeChanged { mode, auto_enabled } => match locale {
            UiLocale::ZhCn => format!(
                "性能变更：{}（自动调度：{}）",
                mode.label(UiLocale::ZhCn),
                if *auto_enabled { "开启" } else { "关闭" }
            ),
            UiLocale::EnUs => format!(
                "[perf] mode={} auto={auto_enabled}",
                mode.label(UiLocale::EnUs)
            ),
        },
        DaemonEvent::IdleInhibitChanged { inhibited } => match locale {
            UiLocale::ZhCn => format!(
                "唤醒抑制：{}",
                if *inhibited { "已开启" } else { "已关闭" }
            ),
            UiLocale::EnUs => format!(
                "[idle] inhibited={inhibited}"
            ),
        },
        DaemonEvent::NotificationAdded { id, urgency, .. } => match locale {
            UiLocale::ZhCn => format!("新增通知：编号={id} 紧急度={urgency}"),
            UiLocale::EnUs => format!("[notification #{id}] urgency={urgency}"),
        },
        DaemonEvent::ClipboardUpdated { entry_id, .. } => match locale {
            UiLocale::ZhCn => format!("剪贴板更新：记录={entry_id}"),
            UiLocale::EnUs => format!("[clipboard #{entry_id}] updated"),
        },
        DaemonEvent::OsdTriggered(_) => match locale {
            UiLocale::ZhCn => "已触发 OSD 状态提示".to_string(),
            UiLocale::EnUs => "[osd] triggered".to_string(),
        },
    }
}

fn format_monkey_report_human(report: &MonkeySuiteReport, locale: UiLocale) -> String {
    let mut lines = Vec::with_capacity(report.stages.len() + 2);
    match locale {
        UiLocale::ZhCn => {
            lines.push(format!(
                "压力测试结果：{}（轮次={}，总操作={}，95%分位={:.2}ms，99%分位={:.2}ms，内存增量={}KiB，FD={:+}）",
                if report.passed { "通过" } else { "失败" },
                report.rounds,
                report.total_operations,
                report.overall_latency.p95_us as f64 / 1000.0,
                report.overall_latency.p99_us as f64 / 1000.0,
                report.rss_delta_kib,
                report.fd_delta
            ));
            for stage in &report.stages {
                lines.push(format!(
                    "  阶段 {}：{} 次操作，99%分位={:.2}ms（{}）",
                    stage.stage_number,
                    stage.operations,
                    stage.latency.p99_us as f64 / 1000.0,
                    if stage.passed { "通过" } else { "失败" }
                ));
            }
        }
        UiLocale::EnUs => {
            lines.push(format!(
                "Monkey Suite {}: seed=0x{:016X} rounds={} total_ops={} p95={:.2}ms p99={:.2}ms rss_delta={}KiB fd_delta={:+}",
                if report.passed { "PASSED" } else { "FAILED" },
                report.seed,
                report.rounds,
                report.total_operations,
                report.overall_latency.p95_us as f64 / 1000.0,
                report.overall_latency.p99_us as f64 / 1000.0,
                report.rss_delta_kib,
                report.fd_delta
            ));
            for stage in &report.stages {
                lines.push(format!(
                    "  [Stage {}] {} — {} ops, p99={:.2}ms ({})",
                    stage.stage_number,
                    stage.name,
                    stage.operations,
                    stage.latency.p99_us as f64 / 1000.0,
                    if stage.passed { "ok" } else { "FAIL" }
                ));
            }
        }
    }
    lines.join("\n")
}
