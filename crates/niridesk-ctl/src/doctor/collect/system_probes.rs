//! Read-only host/session probes for `niridesk-ctl doctor` (config, units, env, journal).
//!
//! - **Owns**: `niri validate -c` probing, single-call `systemctl --user show` unit status
//!   parsing, allowlisted env/binary presence auditing, and bounded `journalctl --user` warning
//!   digest extraction with inline PII redaction.
//! - **Does NOT own**: Bounded subprocess execution (`exec.rs`), `niridesk-shell` IPC probing
//!   (`ipc_probe.rs`), sysfs/procfs topology discovery (`crate::doctor::topology`), or concurrent
//!   orchestration (`mod.rs`).
//! - **Safety & hardware boundaries**: NEVER dumps full `env`, resolves config paths strictly from
//!   `XDG_CONFIG_HOME`/`HOME`, redacts all paths/outputs/errors through `redact_text`, caps journal
//!   digests at `64 KiB` on a UTF-8 boundary, and passes `--` before unit names; zero GTK, zero
//!   `niridesk-sys`.

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::path::PathBuf;

use super::exec::{ProbeEnv, find_in_path, has_sanitized_bin, run_bounded_cmd_with_env};
use crate::doctor::redact::{RedactionContext, redact_text};
use crate::doctor::types::{DoctorEnvAudit, DoctorUnitStatus, NiriValidateResult};

#[cfg(test)]
mod tests;

const MAX_JOURNAL_BYTES: usize = 64 * 1024;

pub(in crate::doctor) const TRACKED_USER_UNITS: &[&str] = &[
    "niridesk-shell.service",
    "niridesk-niri.target",
    "niri.service",
    "pipewire.service",
    "wireplumber.service",
    "xdg-desktop-portal.service",
    "xdg-desktop-portal-gnome.service",
    "xdg-desktop-portal-wlr.service",
];

const ENV_ALLOWLIST: &[&str] = &[
    "XDG_SESSION_TYPE",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_DESKTOP",
    "WAYLAND_DISPLAY",
    "LANG",
    "LC_ALL",
    "QT_QPA_PLATFORM",
    "SDL_VIDEODRIVER",
    "MOZ_ENABLE_WAYLAND",
    "ELECTRON_OZONE_PLATFORM_HINT",
    "GTK_IM_MODULE",
    "QT_IM_MODULE",
    "XMODIFIERS",
];

const KEY_BINARIES: &[&str] = &[
    "niri",
    "niridesk-shell",
    "niridesk-stage",
    "niridesk-studio",
    "niridesk-capture",
    "niridesk-lock",
    "niridesk-wallpaperd",
    "niridesk-rgb",
    "pipewire",
    "ffmpeg",
    "fcitx5",
];

pub(super) fn resolve_niri_config_path() -> Option<PathBuf> {
    config_path(env::var_os("XDG_CONFIG_HOME"), env::var_os("HOME"))
}

// Resolve inputs independently of the process environment. In particular,
// a relative root must never reach an external validator or the current cwd.
fn config_path(xdg: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    xdg
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            home.map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|h| h.join(".config"))
        })
        .map(|d| d.join("niri/config.kdl"))
}

pub(super) async fn probe_niri_validate(ctx: &RedactionContext) -> (NiriValidateResult, usize) {
    validate_at(resolve_niri_config_path(), ctx).await
}

async fn validate_at(
    resolved: Option<PathBuf>,
    ctx: &RedactionContext,
) -> (NiriValidateResult, usize) {
    let mut redactions = 0_usize;
    let Some(cfg) = resolved else {
        return (
            NiriValidateResult {
                status: "config_missing".into(),
                config_path: "~/.config/niri/config.kdl".into(),
                ok: false,
                output: "unable to resolve XDG_CONFIG_HOME or HOME".into(),
            },
            0,
        );
    };
    let (redacted_path, c) = redact_text(&cfg.display().to_string(), ctx);
    redactions = redactions.saturating_add(c);
    // `is_file()` follows symlinks (supporting symlinked `~/.config/niri`) while rejecting dirs/FIFOs.
    if !cfg.is_file() {
        return (
            NiriValidateResult {
                status: "config_missing".into(),
                config_path: redacted_path,
                ok: false,
                output: "config.kdl not found".into(),
            },
            redactions,
        );
    }
    if !has_sanitized_bin("niri") {
        return (
            NiriValidateResult {
                status: "tool_missing".into(),
                config_path: redacted_path,
                ok: false,
                output: "niri binary not installed in PATH".into(),
            },
            redactions,
        );
    }
    let cfg_str = cfg.to_string_lossy().into_owned();
    let result = match run_bounded_cmd_with_env("niri", &["validate", "-c", &cfg_str], ProbeEnv::Config).await {
        Ok((ok, raw)) => {
            let (clean, rc) = redact_text(&raw, ctx);
            redactions = redactions.saturating_add(rc);
            NiriValidateResult {
                status: if ok { "ok" } else { "invalid" }.into(),
                config_path: redacted_path,
                ok,
                output: clean,
            }
        }
        Err(err) => {
            let (clean, rc) = redact_text(&err, ctx);
            redactions = redactions.saturating_add(rc);
            NiriValidateResult {
                status: "error".into(),
                config_path: redacted_path,
                ok: false,
                output: clean,
            }
        }
    };
    (result, redactions)
}

pub(super) async fn probe_user_units(mode: ProbeEnv) -> Vec<DoctorUnitStatus> {
    if !has_sanitized_bin("systemctl") {
        return Vec::new();
    }
    let properties = if mode == ProbeEnv::UnitSummary {
        "--property=Id,LoadState,ActiveState,NRestarts"
    } else {
        "--property=Id,LoadState,ActiveState,SubState,Result,NRestarts,MemoryCurrent"
    };
    let mut args = vec!["--user", "show", properties, "--"];
    args.extend_from_slice(TRACKED_USER_UNITS);
    let Ok((_ok, raw)) = run_bounded_cmd_with_env("systemctl", &args, mode).await else {
        return Vec::new();
    };
    let mut units = Vec::new();
    for block in raw.split("\n\n") {
        let mut id = String::new();
        let mut load_state = String::new();
        let mut active_state = String::new();
        let mut sub_state = String::new();
        let mut result = String::new();
        let mut n_restarts = 0_u32;
        let mut memory_current_bytes = None;
        for line in block.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            match k.trim() {
                "Id" => id = v.trim().to_string(),
                "LoadState" => load_state = v.trim().to_string(),
                "ActiveState" => active_state = v.trim().to_string(),
                "SubState" => sub_state = v.trim().to_string(),
                "Result" => result = v.trim().to_string(),
                "NRestarts" => n_restarts = v.trim().parse::<u32>().unwrap_or(0),
                "MemoryCurrent" => {
                    memory_current_bytes = v.trim().parse::<u64>().ok().filter(|&n| n < u64::MAX / 2);
                }
                _ => {}
            }
        }
        if mode == ProbeEnv::UnitSummary
            && (!TRACKED_USER_UNITS.contains(&id.as_str())
                || load_state != "loaded"
                || active_state.is_empty())
        {
            continue;
        }
        if !id.is_empty() {
            units.push(DoctorUnitStatus {
                id,
                load_state,
                active_state,
                sub_state,
                result,
                n_restarts,
                memory_current_bytes,
            });
        }
    }
    units
}

pub(super) fn collect_env_audit(ctx: &RedactionContext) -> (DoctorEnvAudit, usize) {
    let mut redactions = 0_usize;
    let mut vars = BTreeMap::new();
    for &key in ENV_ALLOWLIST {
        if let Ok(val) = env::var(key)
            && !val.is_empty()
        {
            let (clean, c) = redact_text(&val, ctx);
            redactions = redactions.saturating_add(c);
            vars.insert(key.to_string(), clean);
        }
    }
    let binaries = KEY_BINARIES
        .iter()
        .map(|&b| (b.to_string(), find_in_path(b)))
        .collect();
    (
        DoctorEnvAudit {
            vars,
            niri_socket_set: env::var_os("NIRI_SOCKET").is_some_and(|v| !v.is_empty()),
            dbus_session_set: env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty()),
            binaries,
        },
        redactions,
    )
}

pub(super) async fn probe_journal_warnings(lines: usize, ctx: &RedactionContext) -> (usize, String, usize) {
    if !has_sanitized_bin("journalctl") {
        return (0, "journalctl not installed".into(), 0);
    }
    let count_str = lines.clamp(1, 500).to_string();
    let args = [
        "--user",
        "-u",
        "niridesk-shell.service",
        "-u",
        "niri.service",
        "-p",
        "warning..emerg",
        "-n",
        &count_str,
        "--no-pager",
        "--output=short-iso",
    ];
    let Ok((_ok, raw)) = run_bounded_cmd_with_env("journalctl", &args, ProbeEnv::UserBus).await else {
        return (0, String::new(), 0);
    };
    let (mut clean, c) = redact_text(&raw, ctx);
    if clean.len() > MAX_JOURNAL_BYTES {
        let mut cut = clean.len() - MAX_JOURNAL_BYTES;
        while cut < clean.len() && !clean.is_char_boundary(cut) {
            cut += 1;
        }
        // Prefer starting on a full line boundary so truncated output never splits
        // timestamps or redaction markers (`<redacted-...>`).
        if let Some(nl_rel) = clean[cut..].find('\n') {
            let after_nl = cut + nl_rel + 1;
            if after_nl < clean.len() {
                cut = after_nl;
            }
        }
        clean = clean[cut..].to_string();
    }
    let warn_lines = clean
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !t.eq_ignore_ascii_case("-- No entries --")
        })
        .count();
    (warn_lines, clean, c)
}
