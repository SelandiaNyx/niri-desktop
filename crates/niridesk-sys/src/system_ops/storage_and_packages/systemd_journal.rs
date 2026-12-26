//! Systemd unit inspection, user-unit control, and ANSI-sanitizing `journalctl -o json` queries.
//!
//! - **What this file owns**: `SystemdUnitAction`, `SystemdServiceInfo`, `systemctl_is_active`,
//!   `list_systemd_services`, `control_systemd_user_unit`, `JournalLogFilter`, `JournalLogEntry`,
//!   `sanitize_journal_message`, `parse_journalctl_json_lines`, and `query_journalctl_logs`.
//! - **Explicitly does NOT touch**: Never executes privileged system-unit mutations
//!   (`systemd_ctrl.rs`).

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::polkit::{PkexecError, run_command_output_bounded_async};
use crate::system_ops::{SystemOpsError, is_safe_systemd_unit_name};

const MAX_JOURNAL_ENTRIES: usize = 2000;
const MAX_JOURNAL_ARRAY_BYTES: usize = 64 * 1024;
const MAX_SYSTEMD_UNITS: usize = 4096;

/// Canonical 17-character Bidi / invisible format character predicate.
pub(super) fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip control and canonical 17-char Bidi/format characters and cap UTF-8 byte length.
pub(super) fn sanitize_single_line_text(raw: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_or_format_char(ch) {
            continue;
        }
        if out.len().saturating_add(ch.len_utf8()) > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

fn map_bounded_err(err: PkexecError, timeout_msg: impl FnOnce() -> String) -> SystemOpsError {
    match err {
        PkexecError::Io(io_err) => SystemOpsError::Io(io_err),
        PkexecError::TimedOut { .. } => SystemOpsError::CommandFailed(timeout_msg()),
        other => SystemOpsError::CommandFailed(other.to_string()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemdUnitAction {
    Start,
    Stop,
    Restart,
    Enable,
    Disable,
}

impl SystemdUnitAction {
    pub const fn as_cli_verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Enable => "enable",
            Self::Disable => "disable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemdServiceInfo {
    pub unit: String,
    pub load_state: String,
    pub active_state: String,
    pub sub_state: String,
    pub description: String,
    pub user_scope: bool,
}

pub async fn systemctl_is_active(unit: &str, user_scope: bool) -> bool {
    if !is_safe_systemd_unit_name(unit) {
        return false;
    }
    let scope = if user_scope {
        SessionEnvScope::UserBus
    } else {
        SessionEnvScope::Minimal
    };
    let Ok(mut cmd) = sanitized_tokio_command("systemctl", scope) else {
        return false;
    };
    if user_scope {
        cmd.arg("--user");
    }
    cmd.args(["is-active", unit]);
    let Ok(out) = run_command_output_bounded_async(
        cmd,
        Duration::from_secs(4),
        2 * 1024 * 1024,
        "systemctl is-active",
    )
    .await
    else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout).trim() == "active"
}

/// List `systemd --user` or system `.service`/`.timer` units using JSON output (`systemctl list-units -o json`).
pub async fn list_systemd_services(
    user_scope: bool,
    keyword_filter: Option<&str>,
) -> Result<Vec<SystemdServiceInfo>, SystemOpsError> {
    let scope = if user_scope {
        SessionEnvScope::UserBus
    } else {
        SessionEnvScope::Minimal
    };
    let mut cmd = match sanitized_tokio_command("systemctl", scope) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(SystemOpsError::Io(e)),
    };
    if user_scope {
        cmd.arg("--user");
    }
    cmd.args([
        "list-units",
        "--type=service,timer",
        "--all",
        "--no-pager",
        "--output=json",
    ]);
    let out = run_command_output_bounded_async(
        cmd,
        Duration::from_secs(8),
        2 * 1024 * 1024,
        "systemctl list-units",
    )
    .await
    .map_err(|err| map_bounded_err(err, || "systemctl list-units timed out".into()))?;

    let Ok(arr) = serde_json::from_slice::<Vec<Value>>(&out.stdout) else {
        return Ok(Vec::new());
    };

    let kw = keyword_filter.unwrap_or("").trim().to_lowercase();
    let mut units = Vec::new();
    for item in arr {
        if units.len() >= MAX_SYSTEMD_UNITS {
            break;
        }
        let unit = item
            .get("unit")
            .and_then(Value::as_str)
            .map(|s| sanitize_single_line_text(s, 256))
            .unwrap_or_default();
        if unit.is_empty() {
            continue;
        }
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(|s| sanitize_single_line_text(s, 512))
            .unwrap_or_default();
        if !kw.is_empty()
            && !unit.to_lowercase().contains(&kw)
            && !description.to_lowercase().contains(&kw)
        {
            continue;
        }
        units.push(SystemdServiceInfo {
            unit,
            load_state: item
                .get("load")
                .and_then(Value::as_str)
                .map(|s| sanitize_single_line_text(s, 64))
                .unwrap_or_default(),
            active_state: item
                .get("active")
                .and_then(Value::as_str)
                .map(|s| sanitize_single_line_text(s, 64))
                .unwrap_or_default(),
            sub_state: item
                .get("sub")
                .and_then(Value::as_str)
                .map(|s| sanitize_single_line_text(s, 64))
                .unwrap_or_default(),
            description,
            user_scope,
        });
    }
    Ok(units)
}

/// Control a user-session `systemd --user` unit (`start`, `stop`, `restart`, `enable`, `disable`).
pub async fn control_systemd_user_unit(
    unit: &str,
    action: SystemdUnitAction,
) -> Result<(), SystemOpsError> {
    if !is_safe_systemd_unit_name(unit) {
        return Err(SystemOpsError::Validation(format!(
            "invalid systemd unit identifier: {unit}"
        )));
    }
    let mut cmd = sanitized_tokio_command("systemctl", SessionEnvScope::UserBus)?;
    cmd.args(["--user", action.as_cli_verb(), unit]);
    let out = run_command_output_bounded_async(
        cmd,
        Duration::from_secs(15),
        2 * 1024 * 1024,
        "systemctl --user",
    )
    .await
    .map_err(|err| {
        map_bounded_err(err, || {
            format!(
                "systemctl --user {} {} timed out",
                action.as_cli_verb(),
                unit
            )
        })
    })?;
    if !out.status.success() {
        return Err(SystemOpsError::CommandFailed(
            sanitize_journal_message(&String::from_utf8_lossy(&out.stderr))
                .trim()
                .to_string(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalLogFilter {
    pub user_scope: bool,
    pub unit: Option<String>,
    /// Syslog priority ceiling (`0` emerg .. `3` err, `4` warning, `6` info, `7` debug).
    pub max_priority: Option<u8>,
    pub keyword: String,
    pub limit: usize,
}

impl Default for JournalLogFilter {
    fn default() -> Self {
        Self {
            user_scope: true,
            unit: None,
            max_priority: None,
            keyword: String::new(),
            limit: 200,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalLogEntry {
    pub timestamp_usec: u64,
    pub priority: u8,
    pub unit: String,
    pub pid: Option<u32>,
    pub message: String,
}

/// Strip ANSI CSI/OSC/ESC terminal color sequences, stray non-printable C0/DEL/C1 control bytes,
/// and the canonical 17 Unicode Bidi/BOM/ZWSP format characters from a journald message while
/// preserving valid UTF-8 text, tabs, and newlines so GTK4 `TextView` renders clean log lines.
pub fn sanitize_journal_message(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut cleaned = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0x1b {
            // ESC sequence
            if i + 1 < bytes.len() {
                match bytes[i + 1] {
                    b'[' => {
                        // CSI sequence: ESC [ <params 0x30..=0x3f>* <interm 0x20..=0x2f>* <final 0x40..=0x7e>
                        i += 2;
                        while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                            i += 1;
                        }
                        if i < bytes.len() {
                            i += 1;
                        }
                        continue;
                    }
                    b']' => {
                        // OSC sequence terminated by BEL (0x07) or ST (ESC \)
                        i += 2;
                        while i < bytes.len() {
                            if bytes[i] == 0x07 {
                                i += 1;
                                break;
                            }
                            if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                                i += 2;
                                break;
                            }
                            i += 1;
                        }
                        continue;
                    }
                    _ => {
                        // 2-byte ESC sequence (e.g. ESC c, ESC =, ESC >)
                        i += 2;
                        continue;
                    }
                }
            }
            i += 1;
            continue;
        }
        // Strip CR and stray non-printable control bytes (keep tab & newline).
        if b == b'\r' || (b < 0x20 && b != b'\t' && b != b'\n') || b == 0x7f {
            i += 1;
            continue;
        }
        cleaned.push(b);
        i += 1;
    }
    let decoded = String::from_utf8_lossy(&cleaned);
    let mut out = String::with_capacity(decoded.len());
    for ch in decoded.chars() {
        if is_bidi_or_format_char(ch) || ('\u{0080}'..='\u{009F}').contains(&ch) {
            continue;
        }
        out.push(ch);
    }
    out
}

/// Parse NDJSON lines from `journalctl -o json` and apply optional keyword filtering.
pub fn parse_journalctl_json_lines(ndjson: &str, keyword_filter: &str) -> Vec<JournalLogEntry> {
    let kw = keyword_filter.trim().to_lowercase();
    let mut entries = Vec::new();
    for line in ndjson.lines() {
        if entries.len() >= MAX_JOURNAL_ENTRIES {
            break;
        }
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let raw_message = match obj.get("MESSAGE") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(bytes)) => {
                let raw: Vec<u8> = bytes
                    .iter()
                    .take(MAX_JOURNAL_ARRAY_BYTES)
                    .filter_map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok()))
                    .collect();
                String::from_utf8_lossy(&raw).into_owned()
            }
            _ => continue,
        };
        let message = sanitize_journal_message(&raw_message);

        let unit = obj
            .get("_SYSTEMD_USER_UNIT")
            .or_else(|| obj.get("_SYSTEMD_UNIT"))
            .or_else(|| obj.get("SYSLOG_IDENTIFIER"))
            .and_then(Value::as_str)
            .map(|s| sanitize_single_line_text(s, 256))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "system".to_string());

        if !kw.is_empty()
            && !message.to_lowercase().contains(&kw)
            && !unit.to_lowercase().contains(&kw)
        {
            continue;
        }

        let timestamp_usec = obj
            .get("__REALTIME_TIMESTAMP")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let priority = obj
            .get("PRIORITY")
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<u8>().ok())
                    .or_else(|| v.as_u64().and_then(|n| u8::try_from(n).ok()))
            })
            .unwrap_or(6)
            .min(7);
        let pid = obj
            .get("_PID")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u32>().ok());

        entries.push(JournalLogEntry {
            timestamp_usec,
            priority,
            unit,
            pid,
            message,
        });
    }
    entries
}

/// Read structured logs via `journalctl -o json -n <limit>`.
pub async fn query_journalctl_logs(
    filter: &JournalLogFilter,
) -> Result<Vec<JournalLogEntry>, SystemOpsError> {
    let limit = filter.limit.clamp(1, 500);
    let scope = if filter.user_scope {
        SessionEnvScope::UserBus
    } else {
        SessionEnvScope::Minimal
    };
    let mut cmd = match sanitized_tokio_command("journalctl", scope) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(SystemOpsError::Io(e)),
    };
    if filter.user_scope {
        cmd.arg("--user");
    }
    cmd.args(["-o", "json", "--no-pager", "-n", &limit.to_string()]);
    if let Some(ref u) = filter.unit
        && is_safe_systemd_unit_name(u)
    {
        cmd.args(["-u", u]);
    }
    if let Some(prio) = filter.max_priority {
        cmd.args(["-p", &prio.min(7).to_string()]);
    }
    let out = run_command_output_bounded_async(
        cmd,
        Duration::from_secs(8),
        2 * 1024 * 1024,
        "journalctl",
    )
    .await
    .map_err(|err| map_bounded_err(err, || "journalctl timed out".into()))?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(parse_journalctl_json_lines(&text, &filter.keyword))
}

#[cfg(test)]
mod tests {
    use super::sanitize_journal_message;

    #[test]
    fn sanitize_journal_message_strips_all_17_bidi_and_preserves_utf8_and_newlines() {
        let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
        let raw = format!("日志{bidi_all}第一行\t🚀\r\n\u{FEFF}line2\u{202E}!\u{0085}");
        let clean = sanitize_journal_message(&raw);
        assert_eq!(clean, "日志第一行\t🚀\nline2!");
        for ch in bidi_all.chars() {
            assert!(!clean.contains(ch));
        }
        assert!(clean.contains('\n'));
        assert!(clean.contains('\t'));
    }
}
