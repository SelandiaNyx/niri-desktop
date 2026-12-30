//! CLI invocation dispatch, bounded-timeout session lock fallback (`niridesk-lock` / `swaylock`),
//! and streaming IPC event watcher for `niridesk-ctl`.
//!
//! - **Owns**: `execute_invocation`, `handle_daemon_response`, `prepare_lock_with_fallback`,
//!   `resolve_lock_fallback_binary`, and `watch_events`.
//! - **Does NOT own**: App discovery (`launcher.rs`), color picking (`color_picker.rs`), or human
//!   output localization (`format_human.rs`).
//! - **Safety invariants**: Enforces a 400ms lock RPC timeout before direct `execvp` fallback so
//!   `Super+L` always locks promptly even if the shell daemon hangs.

use std::env;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale, default_socket_path};

use super::color_picker::execute_color_pick;
use super::format_human::{
    format_cast_status_human, format_event_human, format_monkey_report_human,
    format_perf_status_human, format_record_status_human, format_response_human, print_response,
};
use super::launcher::{find_executable_in_path, is_strict_executable_file, resolve_launch_plan};
use super::{CtlError, LockOutcome, resolve_active_cli_locale};
use crate::cli::{
    CliCommand, CliInvocation, OutputFormat, help_text_for_locale, sanitize_terminal_text,
};
use crate::completions::generate_completion;
use crate::monkey::{MonkeyConfig, run_monkey_suite};

#[cfg(test)]
mod tests;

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
            // Keep the historical toggle on the wire, but wait for the
            // encoder's real completion. Never retry a timed-out toggle.
            let resp = if matches!(req, DaemonRequest::ScreenRecordToggle) {
                IpcClient::send_oneshot_with_timeout(&sock, req, Duration::from_secs(102)).await
            } else {
                IpcClient::send_oneshot(&sock, req).await
            }
                .map_err(|source| CtlError::Ipc {
                    socket: sock.clone(),
                    source,
                })?;
            handle_daemon_response(&resp, format, target_locale, started.elapsed())
        }
        CliCommand::LocaleToggle => {
            let started = Instant::now();
            let mut client = IpcClient::connect(&sock)
                .await
                .map_err(|source| CtlError::Ipc {
                    socket: sock.clone(),
                    source,
                })?;
            let current =
                match client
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
                        return handle_daemon_response(
                            &err_resp,
                            format,
                            locale,
                            started.elapsed(),
                        );
                    }
                    _ => {
                        // UI language can differ from the CLI's process locale.
                        // A toggle needs a verified current desktop language.
                        let error = DaemonResponse::Error {
                            code: niridesk_ipc::ErrorCode::SubsystemUnavailable,
                            message: niridesk_design::tr(
                                locale,
                                "未能读取当前桌面语言。",
                                "Could not read the current desktop language.",
                            )
                            .into(),
                        };
                        return handle_daemon_response(&error, format, locale, started.elapsed());
                    }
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
                                "requested_ppd_profile": snap.perf_mode.ppd_profile(),
                                // A mode selection is not evidence of daemon or audio state.
                                "ppd_profile": null,
                                "pipewire_quantum": null,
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
                validate_exec_program(&locker_bin)?;
                let err = Command::new(&locker_bin).exec();
                Err(CtlError::ExecFailed {
                    program: sanitize_terminal_text(&locker_bin.display().to_string()),
                    source: err,
                })
            }
        },
        CliCommand::Launch {
            category,
            extra_args,
        } => {
            // SAFETY: `libc::isatty(libc::STDIN_FILENO)` is infallible and thread-safe on a fixed fd.
            let stdin_is_tty = unsafe { libc::isatty(libc::STDIN_FILENO) } == 1;
            let plan = resolve_launch_plan(category, &extra_args, None, stdin_is_tty)?;
            validate_exec_program(&plan.program)?;
            let err = Command::new(&plan.program).args(&plan.args).exec();
            Err(CtlError::ExecFailed {
                program: sanitize_terminal_text(&plan.program.display().to_string()),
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
            let report = run_monkey_suite(cfg).await.map_err(|error| match error {
                crate::monkey::MonkeyHarnessError::Isolation => CtlError::Monkey(
                    niridesk_design::tr(
                        locale,
                        "无法核实隔离测试会话。请使用独立的预览环境。",
                        "Cannot verify the test session. Use an isolated desktop preview.",
                    )
                    .to_owned(),
                ),
                other => CtlError::Monkey(sanitize_terminal_text(&other.to_string())),
            })?;
            if format == OutputFormat::Json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
                println!("{}", format_monkey_report_human(&report, locale));
            }
            if !report.passed {
                return Err(CtlError::Monkey(sanitize_terminal_text(
                    &report.failures.join("; "),
                )));
            }
            Ok(())
        }
    }
}

fn validate_exec_program(program: &Path) -> Result<(), CtlError> {
    if !is_strict_executable_file(program) {
        return Err(CtlError::ExecFailed {
            program: sanitize_terminal_text(&program.display().to_string()),
            source: std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "target binary must be an absolute executable file without '..' or control bytes",
            ),
        });
    }
    Ok(())
}

fn handle_daemon_response(
    resp: &DaemonResponse,
    format: OutputFormat,
    locale: UiLocale,
    rtt: Duration,
) -> Result<(), CtlError> {
    if let DaemonResponse::Error { code, .. } = resp {
        if format == OutputFormat::Json {
            print_response(resp, format, locale, rtt);
        }
        return Err(CtlError::Daemon {
            code: *code,
            // JSON stdout keeps wire values. main prints the returned error once
            // on stderr, so both modes need the same language and safety checks.
            message: format_response_human(resp, locale, rtt),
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
            format!(
                "daemon error {code:?}: {}",
                sanitize_terminal_text(&message)
            )
        }
        Ok(Ok(_)) => return Ok(LockOutcome::LockedViaDaemon),
        Ok(Err(ipc_err)) => sanitize_terminal_text(&ipc_err.to_string()),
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
        if is_strict_executable_file(&sibling) {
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
        seen = seen.saturating_add(1);
        if let Some(max) = limit
            && seen >= max
        {
            break;
        }
    }
    Ok(())
}
