//! Pure `systemd-inhibit --list` parser and localized warning banner formatter.
//!
//! Responsibilities:
//! - Defines [`PowerInhibitor`] representing an active `block` / `block-weak` lock affecting
//!   `shutdown` or `sleep`.
//! - Parses both systemd >= 255 `--json=short` arrays and older plain columnar output while
//!   ignoring routine `delay` hooks and unrelated `what` targets.
//! - Splits warning banner text into a strict single-language prefix and a dynamic detail string
//!   (marked `.nd-user-content` in the widget tree).
//!
//! Explicit non-responsibilities / safety boundaries:
//! - Zero filesystem I/O, subprocess execution, or GTK/GLib dependencies.
//! - Malformed or truncated input degrades safely to an empty list without panicking.

use niridesk_ipc::UiLocale;
use serde::Deserialize;

/// Active `block` / `block-weak` systemd inhibitor affecting `shutdown` or `sleep`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PowerInhibitor {
    pub who: String,
    pub comm: String,
    pub what: String,
    pub why: String,
    pub mode: String,
}

#[derive(Debug, Deserialize)]
struct JsonInhibitorRow {
    #[serde(default)]
    who: String,
    #[serde(default)]
    comm: String,
    #[serde(default)]
    what: String,
    #[serde(default)]
    why: String,
    #[serde(default)]
    mode: String,
}

fn is_blocking_mode(mode: &str) -> bool {
    matches!(mode, "block" | "block-weak")
}

fn is_known_inhibit_what(what: &str) -> bool {
    !what.is_empty()
        && what.split(':').all(|tok| {
            matches!(
                tok,
                "shutdown"
                    | "sleep"
                    | "idle"
                    | "handle-power-key"
                    | "handle-suspend-key"
                    | "handle-hibernate-key"
                    | "handle-lid-switch"
                    | "handle-reboot-key"
            )
        })
}

fn blocks_shutdown_or_sleep(what: &str) -> bool {
    what.split(':')
        .any(|tok| matches!(tok, "shutdown" | "sleep"))
}

/// Parses `systemd-inhibit --list --no-legend --no-pager` output in either JSON (`--json=short`,
/// systemd >= 255) or plain columnar text format (older systemd fallback).
///
/// Only active `block` / `block-weak` locks affecting `shutdown` or `sleep` are returned; routine
/// `delay` locks (e.g. NetworkManager / UPower / Chrome) and `handle-power-key` hooks are ignored.
pub(crate) fn parse_inhibitors_output(raw: &str) -> Vec<PowerInhibitor> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    if trimmed.starts_with('[') {
        let Ok(rows) = serde_json::from_str::<Vec<JsonInhibitorRow>>(trimmed) else {
            return Vec::new();
        };
        return rows
            .into_iter()
            .filter_map(|r| {
                let mode = r.mode.trim();
                let what = r.what.trim();
                if !is_blocking_mode(mode) || !blocks_shutdown_or_sleep(what) {
                    return None;
                }
                Some(PowerInhibitor {
                    who: r.who.trim().to_string(),
                    comm: r.comm.trim().to_string(),
                    what: what.to_string(),
                    why: r.why.trim().to_string(),
                    mode: mode.to_string(),
                })
            })
            .collect();
    }

    let mut out = Vec::new();
    for line in trimmed.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        // Minimum: WHO UID USER PID COMM WHAT WHY MODE (8 tokens).
        if tokens.len() < 8 {
            continue;
        }
        let mode_idx = tokens.len() - 1;
        let mode = tokens[mode_idx];
        if !is_blocking_mode(mode) {
            continue;
        }
        // Anchor on `(UID, USER, PID, COMM, WHAT)` so multi-word `WHO` and `WHY` parse cleanly.
        let mut matched = None;
        for uid_idx in 1..mode_idx.saturating_sub(4) {
            let what_idx = uid_idx + 4;
            if what_idx >= mode_idx {
                break;
            }
            let uid_ok = tokens[uid_idx].parse::<u32>().is_ok();
            let pid_ok = tokens[uid_idx + 2].parse::<u32>().is_ok();
            if uid_ok && pid_ok && is_known_inhibit_what(tokens[what_idx]) {
                matched = Some(uid_idx);
                break;
            }
        }
        let Some(uid_idx) = matched else {
            continue;
        };
        let what = tokens[uid_idx + 4];
        if !blocks_shutdown_or_sleep(what) {
            continue;
        }
        let who = tokens[..uid_idx].join(" ");
        let comm = tokens[uid_idx + 3].to_string();
        let why = tokens[uid_idx + 5..mode_idx].join(" ");
        out.push(PowerInhibitor {
            who,
            comm,
            what: what.to_string(),
            why,
            mode: mode.to_string(),
        });
    }
    out
}

/// Splits inhibitor banner copy into a strict single-language prefix and a dynamic detail string
/// (tagged `.nd-user-content` in the widget tree). Returns `("", "")` when `inhibitors` is empty
/// so callers never surface a `"0 active blockers:"` banner.
pub(crate) fn format_inhibitor_banner(
    inhibitors: &[PowerInhibitor],
    locale: UiLocale,
) -> (String, String) {
    let count = inhibitors.len();
    if count == 0 {
        return (String::new(), String::new());
    }
    let prefix = match (count, locale) {
        (1, UiLocale::ZhCn) => "检测到活跃阻塞：".to_string(),
        (n, UiLocale::ZhCn) => format!("检测到 {n} 项活跃阻塞："),
        (1, UiLocale::EnUs) => "Active blocker:".to_string(),
        (n, UiLocale::EnUs) => format!("{n} active blockers:"),
    };
    let detail = if count == 1 {
        let item = &inhibitors[0];
        let name = if item.who.is_empty() {
            item.comm.as_str()
        } else {
            item.who.as_str()
        };
        if item.why.is_empty() {
            name.to_string()
        } else {
            format!("{name} ({})", item.why)
        }
    } else {
        inhibitors
            .iter()
            .take(3)
            .map(|item| {
                if item.who.is_empty() {
                    item.comm.as_str()
                } else {
                    item.who.as_str()
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    (prefix, detail)
}
