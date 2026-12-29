//! Category labels, gating predicates, undo error classifier, live reload runner,
//! and discard confirmation helper for `configs_audit::config_editor`.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::polkit::{PkexecError, run_command_output_bounded_async};
use niridesk_sys::{ConfigCategory, NiriAction, SystemOpsError};

const FCITX_RELOAD_TIMEOUT: Duration = Duration::from_secs(3);
const FCITX_MAX_OUTPUT_BYTES: usize = 64 * 1024;
const SANITIZED_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

pub(in crate::domains::configs_audit) fn category_label(
    cat: ConfigCategory,
    loc: UiLocale,
) -> &'static str {
    match (cat, loc) {
        (ConfigCategory::NiriModules, UiLocale::ZhCn) => "Niri 模块配置",
        (ConfigCategory::DesktopApps, UiLocale::ZhCn) => "桌面应用配置",
        (ConfigCategory::ReadOnlySystemEtc, UiLocale::ZhCn) => "系统底层配置 /etc",
        (ConfigCategory::NiriModules, UiLocale::EnUs) => "Niri Modules",
        (ConfigCategory::DesktopApps, UiLocale::EnUs) => "Desktop Configs",
        (ConfigCategory::ReadOnlySystemEtc, UiLocale::EnUs) => "System /etc Configs",
    }
}

pub(in crate::domains::configs_audit) fn format_count_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{count} 项")
    } else {
        format!("{count} Items")
    }
}

pub(super) fn format_backup_count_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{count} 份备份")
    } else {
        format!("{count} Backups")
    }
}

/// Gate async editor callbacks so stale responses from an earlier file or reload generation can
/// never overwrite the active buffer or re-enable buttons on a different (e.g. read-only) file.
pub(super) fn should_apply_async_editor_result(
    current_gen: u64,
    target_gen: u64,
    current_spec_id: Option<&str>,
    target_spec_id: &str,
) -> bool {
    current_gen == target_gen && current_spec_id == Some(target_spec_id)
}

pub(super) fn can_edit_editor_buffer(
    entry_read_only: bool,
    global_read_only: bool,
    load_failed: bool,
    mutation_busy: bool,
) -> bool {
    !entry_read_only && !global_read_only && !load_failed && !mutation_busy
}

pub(super) fn can_save_editor_buffer(
    entry_read_only: bool,
    global_read_only: bool,
    load_failed: bool,
    mutation_busy: bool,
) -> bool {
    !entry_read_only && !global_read_only && !load_failed && !mutation_busy
}

pub(super) fn can_validate_editor_buffer(
    entry_read_only: bool,
    load_failed: bool,
    mutation_busy: bool,
) -> bool {
    !entry_read_only && !load_failed && !mutation_busy
}

pub(super) fn can_undo_editor_buffer(
    entry_read_only: bool,
    global_read_only: bool,
    load_failed: bool,
    mutation_busy: bool,
    undo_records: usize,
) -> bool {
    !entry_read_only && !global_read_only && !load_failed && !mutation_busy && undo_records > 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UndoErrorKind {
    CancelledOrDenied,
    NoBackup,
    Other,
}

pub(super) fn classify_undo_error(err: &SystemOpsError) -> UndoErrorKind {
    match err {
        err if crate::domains::config_write_cancelled(err) => UndoErrorKind::CancelledOrDenied,
        SystemOpsError::Validation(msg) if msg.contains("no saved backup") => {
            UndoErrorKind::NoBackup
        }
        _ => UndoErrorKind::Other,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LiveReloadOutcome {
    NotApplicable,
    Succeeded,
    MissingTool(&'static str),
    Failed(String),
}

fn is_safe_env_value(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    !bytes.is_empty() && !bytes.iter().any(u8::is_ascii_control)
}

fn is_safe_abs_path(val: &OsStr) -> bool {
    is_safe_env_value(val)
        && val.as_bytes().starts_with(b"/")
        && !Path::new(val)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
}

fn find_command_in_path(bin: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    if bin.is_empty()
        || matches!(bin, "." | "..")
        || bin.starts_with('-')
        || bin.contains('/')
        || bin.as_bytes().iter().any(u8::is_ascii_control)
    {
        return None;
    }
    // Only inspect the fixed system search path passed to the child. A
    // user-supplied project PATH must not select a different reload command.
    for dir in std::env::split_paths(SANITIZED_PATH) {
        if !is_safe_abs_path(dir.as_os_str()) {
            continue;
        }
        let candidate = dir.join(bin);
        if let Ok(meta) = std::fs::metadata(&candidate)
            && meta.is_file()
            && meta.permissions().mode() & 0o111 != 0
        {
            return Some(candidate);
        }
    }
    None
}

pub(super) async fn try_live_reload(
    is_niri: bool,
    is_fcitx: bool,
    is_shell_state: bool,
    niri_client: Option<niridesk_sys::NiriClient>,
    sock_bg: PathBuf,
) -> LiveReloadOutcome {
    if is_niri {
        let Some(client) = niri_client else {
            return LiveReloadOutcome::Failed("niri IPC client unavailable".into());
        };
        return match client
            .action(NiriAction::LoadConfigFile { path: None })
            .await
        {
            Ok(()) => LiveReloadOutcome::Succeeded,
            Err(err) => LiveReloadOutcome::Failed(err.to_string()),
        };
    }

    if is_fcitx {
        let Ok(Some(bin)) =
            tokio::task::spawn_blocking(|| find_command_in_path("fcitx5-remote")).await
        else {
            return LiveReloadOutcome::MissingTool("fcitx5-remote");
        };
        let mut cmd = tokio::process::Command::new(bin);
        cmd.arg("-r")
            .env_clear()
            .env("PATH", SANITIZED_PATH)
            .env("LC_ALL", "C")
            .env("NO_COLOR", "1");
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| is_safe_abs_path(v)) {
            cmd.env("XDG_RUNTIME_DIR", dir);
        }
        if let Some(bus) =
            std::env::var_os("DBUS_SESSION_BUS_ADDRESS").filter(|v| is_safe_env_value(v))
        {
            cmd.env("DBUS_SESSION_BUS_ADDRESS", bus);
        }
        let res = run_command_output_bounded_async(
            cmd,
            FCITX_RELOAD_TIMEOUT,
            FCITX_MAX_OUTPUT_BYTES,
            "fcitx5-remote -r",
        )
        .await;
        return match res {
            Ok(out) if out.status.success() => LiveReloadOutcome::Succeeded,
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let detail = if stderr.is_empty() {
                    format!("fcitx5-remote exited with {}", out.status)
                } else {
                    stderr
                };
                LiveReloadOutcome::Failed(detail)
            }
            Err(PkexecError::TimedOut { .. }) => {
                LiveReloadOutcome::Failed("fcitx5-remote -r timed out".into())
            }
            Err(err) => LiveReloadOutcome::Failed(err.to_string()),
        };
    }

    if is_shell_state {
        let ipc_res = niridesk_ipc::IpcClient::send_oneshot_with_timeout(
            &sock_bg,
            niridesk_ipc::DaemonRequest::reload_theme_simple(None, None),
            Duration::from_millis(500),
        )
        .await;
        return match ipc_res {
            Ok(_) => LiveReloadOutcome::Succeeded,
            Err(err) => LiveReloadOutcome::Failed(err.to_string()),
        };
    }

    LiveReloadOutcome::NotApplicable
}

pub(super) const EDITOR_ERROR_MAX_CHARS: usize = 240;

/// Re-exported canonical single-line sanitizer for untrusted error details and paths displayed
/// in single-line GTK status labels, dialogs, and toasts.
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_editor_display_text;

pub(super) fn format_save_success_message(
    is_polkit: bool,
    reload: &LiveReloadOutcome,
    loc: UiLocale,
) -> (bool, String) {
    if is_polkit {
        return match reload {
            LiveReloadOutcome::MissingTool(tool) => {
                let safe = sanitize_editor_display_text(tool, EDITOR_ERROR_MAX_CHARS);
                (
                    false,
                    match loc {
                        UiLocale::ZhCn => {
                            format!("已通过管理员鉴权写入系统配置；未检测到 {safe}，请手动重载。")
                        }
                        UiLocale::EnUs => {
                            format!(
                                "Committed system config via Polkit; {safe} not found, reload manually."
                            )
                        }
                    },
                )
            }
            LiveReloadOutcome::Failed(err) => {
                let safe = sanitize_editor_display_text(err, EDITOR_ERROR_MAX_CHARS);
                (
                    true,
                    match loc {
                        UiLocale::ZhCn => {
                            format!("已通过管理员鉴权写入系统配置，但实时重载失败：{safe}")
                        }
                        UiLocale::EnUs => {
                            format!(
                                "Committed system config via Polkit, but live reload failed: {safe}"
                            )
                        }
                    },
                )
            }
            LiveReloadOutcome::Succeeded | LiveReloadOutcome::NotApplicable => (
                false,
                tr(
                    loc,
                    "已保存本地备份并通过管理员鉴权写入系统配置。",
                    "Saved local backup and committed system configuration via Polkit.",
                )
                .to_string(),
            ),
        };
    }

    match reload {
        LiveReloadOutcome::Succeeded => (
            false,
            tr(
                loc,
                "已创建备份并原子保存配置，实时重载已生效。",
                "Saved configuration with atomic backup and reloaded active session.",
            )
            .to_string(),
        ),
        LiveReloadOutcome::MissingTool(tool) => {
            let safe = sanitize_editor_display_text(tool, EDITOR_ERROR_MAX_CHARS);
            (
                false,
                match loc {
                    UiLocale::ZhCn => {
                        format!("已创建备份并保存配置；未检测到 {safe}，请手动重载或重启输入法。")
                    }
                    UiLocale::EnUs => {
                        format!(
                            "Saved configuration with backup; {safe} not found, reload manually."
                        )
                    }
                },
            )
        }
        LiveReloadOutcome::Failed(err) => {
            let safe = sanitize_editor_display_text(err, EDITOR_ERROR_MAX_CHARS);
            (
                true,
                match loc {
                    UiLocale::ZhCn => format!("已创建备份并保存配置，但实时重载失败：{safe}"),
                    UiLocale::EnUs => {
                        format!("Saved configuration with backup, but live reload failed: {safe}")
                    }
                },
            )
        }
        LiveReloadOutcome::NotApplicable => (
            false,
            tr(
                loc,
                "已创建备份并原子保存配置（对应应用重新打开或手动重载后生效）。",
                "Saved configuration with atomic backup (takes effect on next app reload).",
            )
            .to_string(),
        ),
    }
}

pub(super) fn format_undo_success_message(
    reload: &LiveReloadOutcome,
    loc: UiLocale,
) -> (bool, String) {
    match reload {
        LiveReloadOutcome::Succeeded => (
            false,
            tr(
                loc,
                "已恢复最近一次备份并重新应用配置。",
                "Restored most recent backup and reloaded configuration.",
            )
            .to_string(),
        ),
        LiveReloadOutcome::MissingTool(tool) => {
            let safe = sanitize_editor_display_text(tool, EDITOR_ERROR_MAX_CHARS);
            (
                false,
                match loc {
                    UiLocale::ZhCn => {
                        format!("已恢复最近一次备份；未检测到 {safe}，请手动重载或重启输入法。")
                    }
                    UiLocale::EnUs => {
                        format!("Restored most recent backup; {safe} not found, reload manually.")
                    }
                },
            )
        }
        LiveReloadOutcome::Failed(err) => {
            let safe = sanitize_editor_display_text(err, EDITOR_ERROR_MAX_CHARS);
            (
                true,
                match loc {
                    UiLocale::ZhCn => format!("已恢复最近一次备份，但实时重载失败：{safe}"),
                    UiLocale::EnUs => {
                        format!("Restored most recent backup, but live reload failed: {safe}")
                    }
                },
            )
        }
        LiveReloadOutcome::NotApplicable => (
            false,
            tr(
                loc,
                "已恢复最近一次备份（对应应用重新打开后生效）。",
                "Restored most recent backup (takes effect on next app reload).",
            )
            .to_string(),
        ),
    }
}

pub(super) fn confirm_discard_unsaved(
    anchor: &gtk4::Widget,
    loc: UiLocale,
    on_discard: impl FnOnce() + 'static,
    on_cancel: impl FnOnce() + 'static,
) {
    let dialog = libadwaita::AlertDialog::builder()
        .heading(tr(loc, "放弃未保存的修改？", "Discard Unsaved Changes?"))
        .body(tr(
            loc,
            "重新载入或切换文件后，未保存的内容将被替换。如果读取失败，会保留草稿。",
            "Reloading or switching files replaces your unsaved edits. If the file cannot be opened, your draft will be kept.",
        ))
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("discard", tr(loc, "放弃修改", "Discard"));
    dialog.set_response_appearance("discard", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let discard_cb = RefCell::new(Some(on_discard));
    let cancel_cb = RefCell::new(Some(on_cancel));
    let parent = anchor
        .root()
        .and_then(|r| r.downcast::<gtk4::Window>().ok());
    dialog.choose(parent.as_ref(), gio::Cancellable::NONE, move |resp| {
        if resp == "discard" {
            if let Some(cb) = discard_cb.borrow_mut().take() {
                cb();
            }
        } else if let Some(cb) = cancel_cb.borrow_mut().take() {
            cb();
        }
    });
}
