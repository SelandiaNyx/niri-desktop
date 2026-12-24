//! FreeDesktop `.desktop` session discovery (`/usr/share/wayland-sessions` & `/usr/share/xsessions`),
//! spec-compliant `Exec=` command parser (quotes, escapes, field codes), and login account
//! enumeration across `/etc/passwd`, `/etc/login.defs`, and NSS (`getent passwd` for
//! `systemd-homed`, SSSD, and LDAP) with bounded timeouts.

use std::collections::HashSet;
use std::env;
use std::ffi::CStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::Duration;

use thiserror::Error;

/// Default minimum UID when `/etc/login.defs` is absent or omits `UID_MIN`.
const DEFAULT_UID_MIN: u32 = 1000;
/// Default maximum UID when `/etc/login.defs` is absent or omits `UID_MAX`.
const DEFAULT_UID_MAX: u32 = 60_000;
/// Standard `systemd-homed` dynamic UID range (`60001..=60513` per systemd UID allocation spec).
const SYSTEMD_HOMED_UID_MIN: u32 = 60_001;
const SYSTEMD_HOMED_UID_MAX: u32 = 60_513;
/// Reserved `nobody` UID that must never appear as an interactive login user.
const NOBODY_UID: u32 = 65_534;
/// Bound NSS `getent passwd` lookup so unreachable LDAP/SSSD cannot stall the greeter UI.
const GETENT_TIMEOUT: Duration = Duration::from_millis(1500);
/// Cap `getent passwd` output (2 MiB) so massive directory listings cannot exhaust memory.
const GETENT_MAX_BYTES: usize = 2 * 1024 * 1024;

/// Universal prompt-only fallback username when `/etc/passwd` contains no regular users (`1000..65534`)
/// and neither `--user` nor greeter `default_user` config specifies an account.
pub const DEFAULT_GREETER_USER: &str = "";

/// Default system Wayland sessions directory.
pub const WAYLAND_SESSIONS_DIR: &str = "/usr/share/wayland-sessions";

/// Fallback system X11 sessions directory.
pub const X11_SESSIONS_DIR: &str = "/usr/share/xsessions";

/// Display server protocol class of a discovered desktop session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionKind {
    Wayland,
    X11,
    Custom,
}

impl SessionKind {
    pub const fn xdg_session_type(self) -> &'static str {
        match self {
            Self::Wayland | Self::Custom => "wayland",
            Self::X11 => "x11",
        }
    }
}

/// Parsed desktop session entry ready for UI display and `greetd` `start_session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopSession {
    pub id: String,
    pub name: String,
    pub exec_raw: String,
    pub command: Vec<String>,
    pub desktop_names: Vec<String>,
    pub kind: SessionKind,
    pub source_path: Option<PathBuf>,
}

impl DesktopSession {
    /// Guaranteed built-in fallback session for NiriDesk (`Niri` -> `niri-session`).
    pub fn default_niri() -> Self {
        Self {
            id: "niri".to_string(),
            name: "Niri".to_string(),
            exec_raw: "niri-session".to_string(),
            command: vec!["niri-session".to_string()],
            desktop_names: vec!["niri".to_string()],
            kind: SessionKind::Wayland,
            source_path: None,
        }
    }

    /// Return `true` if this entry represents Niri (`niri` / `niri-session`).
    pub fn is_niri(&self) -> bool {
        if self.id.eq_ignore_ascii_case("niri") || self.name.eq_ignore_ascii_case("niri") {
            return true;
        }
        if self
            .desktop_names
            .iter()
            .any(|d| d.eq_ignore_ascii_case("niri"))
        {
            return true;
        }
        self.command
            .first()
            .and_then(|c| Path::new(c).file_name())
            .and_then(|n| n.to_str())
            .is_some_and(|bin| bin == "niri-session" || bin == "niri")
    }

    /// Build `KEY=VALUE` environment variables passed to `greetd` `start_session.env`.
    pub fn session_env(&self) -> Vec<String> {
        let mut vars = vec![format!("XDG_SESSION_TYPE={}", self.kind.xdg_session_type())];
        if !self.desktop_names.is_empty() {
            vars.push(format!(
                "XDG_CURRENT_DESKTOP={}",
                self.desktop_names.join(":")
            ));
            vars.push(format!("XDG_SESSION_DESKTOP={}", self.desktop_names[0]));
        }
        vars
    }
}

/// Interactive login user discovered from `/etc/passwd` or supplied via `--user`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginUser {
    pub username: String,
    pub display_name: Option<String>,
    pub uid: Option<u32>,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SessionParseError {
    #[error("unterminated quote in Exec command line: {0:?}")]
    UnterminatedQuote(String),

    #[error("Exec command line produced no executable arguments")]
    EmptyCommand,
}

const DESKTOP_FIELD_CODES: &[char] = &[
    'f', 'F', 'u', 'U', 'd', 'D', 'n', 'N', 'i', 'c', 'k', 'v', 'm',
];

/// Parse a FreeDesktop `.desktop` `Exec=` command string into an `argv` vector:
/// - handles double quotes (`"..."`) with `\"`, `\\`, `\$`, `` \` `` unescaping,
/// - handles single quotes (`'...'`) literally,
/// - handles unquoted backslash escapes,
/// - converts `%%` into literal `%`,
/// - strips FreeDesktop field codes (`%f`, `%F`, `%u`, `%U`, `%i`, `%c`, `%k`, etc.).
pub fn parse_desktop_exec(input: &str) -> Result<Vec<String>, SessionParseError> {
    let mut args: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut token_had_quotes = false;
    let mut token_stripped_field_code = false;

    let mut chars = input.chars().peekable();
    let mut quote: Option<char> = None;

    while let Some(ch) = chars.next() {
        match quote {
            Some('"') => match ch {
                '"' => {
                    quote = None;
                }
                '\\' => {
                    if let Some(next) = chars.next() {
                        match next {
                            '"' | '\\' | '$' | '`' => current.push(next),
                            other => {
                                current.push('\\');
                                current.push(other);
                            }
                        }
                    } else {
                        return Err(SessionParseError::UnterminatedQuote(input.to_string()));
                    }
                }
                '%' => {
                    handle_percent_code(
                        &mut chars,
                        &mut current,
                        &mut token_stripped_field_code,
                    );
                }
                other => current.push(other),
            },
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some(_) => unreachable!(),
            None => match ch {
                c if c.is_whitespace() => {
                    if in_token {
                        push_parsed_token(
                            &mut args,
                            &mut current,
                            token_had_quotes,
                            token_stripped_field_code,
                        );
                        in_token = false;
                        token_had_quotes = false;
                        token_stripped_field_code = false;
                    }
                }
                '"' | '\'' => {
                    quote = Some(ch);
                    in_token = true;
                    token_had_quotes = true;
                }
                '\\' => {
                    in_token = true;
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                }
                '%' => {
                    in_token = true;
                    handle_percent_code(
                        &mut chars,
                        &mut current,
                        &mut token_stripped_field_code,
                    );
                }
                other => {
                    in_token = true;
                    current.push(other);
                }
            },
        }
    }

    if quote.is_some() {
        return Err(SessionParseError::UnterminatedQuote(input.to_string()));
    }

    if in_token {
        push_parsed_token(
            &mut args,
            &mut current,
            token_had_quotes,
            token_stripped_field_code,
        );
    }

    if args.is_empty() {
        return Err(SessionParseError::EmptyCommand);
    }

    Ok(args)
}

fn handle_percent_code(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    current: &mut String,
    stripped_flag: &mut bool,
) {
    match chars.peek().copied() {
        Some('%') => {
            chars.next();
            current.push('%');
        }
        Some(code) if DESKTOP_FIELD_CODES.contains(&code) => {
            chars.next();
            *stripped_flag = true;
        }
        _ => {
            current.push('%');
        }
    }
}

fn push_parsed_token(
    args: &mut Vec<String>,
    current: &mut String,
    had_quotes: bool,
    stripped_field_code: bool,
) {
    // Drop standalone empty tokens produced by stripping field codes like `%U`, while preserving
    // intentional empty quoted strings like `""`.
    if !current.is_empty() || (had_quotes && !stripped_field_code) {
        args.push(std::mem::take(current));
    } else {
        current.clear();
    }
}

/// Check if an executable referenced by `TryExec=` exists and has execute permissions.
pub fn executable_exists(program: &str) -> bool {
    let trimmed = program.trim();
    if trimmed.is_empty() {
        return false;
    }
    let path = Path::new(trimmed);
    if path.components().count() > 1 {
        return is_executable_file(path);
    }
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            if is_executable_file(&dir.join(trimmed)) {
                return true;
            }
        }
    }
    false
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

/// Parse the text of a single `.desktop` session entry.
///
/// When `verify_try_exec` is `true`, entries whose `TryExec=` binary is missing are skipped.
pub fn parse_desktop_file_str(
    content: &str,
    id: &str,
    kind: SessionKind,
    source_path: Option<PathBuf>,
    verify_try_exec: bool,
) -> Option<DesktopSession> {
    let mut in_desktop_entry = false;
    let mut name: Option<String> = None;
    let mut exec_raw: Option<String> = None;
    let mut desktop_names_raw: Option<String> = None;
    let mut try_exec: Option<String> = None;
    let mut hidden = false;
    let mut no_display = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "Name" if name.is_none() => {
                if !val.is_empty() {
                    name = Some(val.to_string());
                }
            }
            "Exec" if exec_raw.is_none() => {
                if !val.is_empty() {
                    exec_raw = Some(val.to_string());
                }
            }
            "DesktopNames" if desktop_names_raw.is_none() => {
                if !val.is_empty() {
                    desktop_names_raw = Some(val.to_string());
                }
            }
            "TryExec" if try_exec.is_none() => {
                if !val.is_empty() {
                    try_exec = Some(val.to_string());
                }
            }
            "Hidden" => {
                hidden = val.eq_ignore_ascii_case("true");
            }
            "NoDisplay" => {
                no_display = val.eq_ignore_ascii_case("true");
            }
            _ => {}
        }
    }

    if hidden || no_display {
        return None;
    }

    if verify_try_exec
        && let Some(ref prog) = try_exec
        && !executable_exists(prog)
    {
        return None;
    }

    let name = name?;
    let exec_raw = exec_raw?;
    let command = parse_desktop_exec(&exec_raw).ok()?;
    let desktop_names: Vec<String> = desktop_names_raw
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    Some(DesktopSession {
        id: id.to_string(),
        name,
        exec_raw,
        command,
        desktop_names,
        kind,
        source_path,
    })
}

/// Discover sessions from standard system `/usr/share/wayland-sessions` and `/usr/share/xsessions`.
pub fn discover_sessions() -> Vec<DesktopSession> {
    discover_sessions_in_dirs(
        &[Path::new(WAYLAND_SESSIONS_DIR)],
        &[Path::new(X11_SESSIONS_DIR)],
        true,
    )
}

/// Discover sessions from explicit Wayland and X11 directories (guarantees at least `Niri` fallback).
pub fn discover_sessions_in_dirs(
    wayland_dirs: &[&Path],
    x11_dirs: &[&Path],
    verify_try_exec: bool,
) -> Vec<DesktopSession> {
    let mut sessions = Vec::new();
    let mut seen_keys: HashSet<(SessionKind, String)> = HashSet::new();

    for (dirs, kind) in [
        (wayland_dirs, SessionKind::Wayland),
        (x11_dirs, SessionKind::X11),
    ] {
        for dir in dirs {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("desktop"))
                })
                .collect();
            paths.sort();

            for path in paths {
                let Some(stem) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(ToOwned::to_owned)
                else {
                    continue;
                };
                if !seen_keys.insert((kind, stem.to_ascii_lowercase())) {
                    continue;
                }
                let Ok(content) =
                    niridesk_sys::fs_safe::read_string_bounded_strict(&path, 256 * 1024, false)
                else {
                    continue;
                };
                if let Some(session) =
                    parse_desktop_file_str(&content, &stem, kind, Some(path), verify_try_exec)
                {
                    sessions.push(session);
                }
            }
        }
    }

    if sessions.is_empty() {
        sessions.push(DesktopSession::default_niri());
    }

    sessions
}

/// Resolve the default active session list and selected index, honoring an optional `--session <cmd>`
/// override (matching an existing session by id/name/exec or prepending a custom session command).
pub fn resolve_sessions_with_override(
    mut sessions: Vec<DesktopSession>,
    session_override: Option<&str>,
) -> Result<(Vec<DesktopSession>, usize), SessionParseError> {
    if sessions.is_empty() {
        sessions.push(DesktopSession::default_niri());
    }

    if let Some(raw) = session_override.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(idx) = sessions.iter().position(|s| {
            s.id.eq_ignore_ascii_case(raw)
                || s.name.eq_ignore_ascii_case(raw)
                || s.exec_raw.eq_ignore_ascii_case(raw)
        }) {
            return Ok((sessions, idx));
        }

        let cmd = parse_desktop_exec(raw)?;
        let bin_name = cmd
            .first()
            .and_then(|c| Path::new(c).file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Custom");
        let is_niri = bin_name == "niri-session" || bin_name == "niri";
        let display_name = if is_niri {
            "Niri".to_string()
        } else {
            bin_name.to_string()
        };
        let desktop_names = if is_niri {
            vec!["niri".to_string()]
        } else {
            Vec::new()
        };
        sessions.insert(
            0,
            DesktopSession {
                id: "custom".to_string(),
                name: display_name,
                exec_raw: raw.to_string(),
                command: cmd,
                desktop_names,
                kind: if is_niri {
                    SessionKind::Wayland
                } else {
                    SessionKind::Custom
                },
                source_path: None,
            },
        );
        return Ok((sessions, 0));
    }

    let idx = default_session_index(&sessions);
    Ok((sessions, idx))
}

/// Choose the default session index (`Niri` preferred, else first Wayland session, else `0`).
pub fn default_session_index(sessions: &[DesktopSession]) -> usize {
    if let Some(niri_idx) = sessions.iter().position(DesktopSession::is_niri) {
        return niri_idx;
    }
    if let Some(wl_idx) = sessions
        .iter()
        .position(|s| s.kind == SessionKind::Wayland)
    {
        return wl_idx;
    }
    0
}

/// Discover regular human login accounts from `/etc/passwd` and NSS (`getent passwd`, supporting
/// `systemd-homed`, SSSD, and LDAP) respecting `/etc/login.defs` UID bounds, then select the initial
/// user index. Falls back to pure username-input mode (`DEFAULT_GREETER_USER = ""`) if none exist.
pub fn discover_login_users(preferred_user: Option<&str>) -> (Vec<LoginUser>, usize) {
    let uid_range = fs::read_to_string("/etc/login.defs")
        .ok()
        .map(|s| parse_login_defs_uid_range(&s))
        .unwrap_or((DEFAULT_UID_MIN, DEFAULT_UID_MAX));

    let mut combined = fs::read_to_string("/etc/passwd").unwrap_or_default();
    if let Some(nss_out) = run_getent_passwd_bounded(GETENT_TIMEOUT, GETENT_MAX_BYTES) {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&nss_out);
    }

    parse_login_users_with_uid_range(&combined, uid_range, preferred_user)
}

/// Parse `UID_MIN` and `UID_MAX` from `/etc/login.defs`, falling back to `(1000, 60000)`.
pub fn parse_login_defs_uid_range(content: &str) -> (u32, u32) {
    let mut uid_min = DEFAULT_UID_MIN;
    let mut uid_max = DEFAULT_UID_MAX;
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(val) = parts.next() else {
            continue;
        };
        match key {
            "UID_MIN" => {
                if let Ok(parsed) = val.parse::<u32>() {
                    uid_min = parsed;
                }
            }
            "UID_MAX" => {
                if let Ok(parsed) = val.parse::<u32>() {
                    uid_max = parsed;
                }
            }
            _ => {}
        }
    }
    if uid_max < uid_min {
        (DEFAULT_UID_MIN, DEFAULT_UID_MAX)
    } else {
        (uid_min, uid_max)
    }
}

fn is_human_login_uid(uid: u32, uid_range: (u32, u32)) -> bool {
    if uid == 0 || uid >= NOBODY_UID {
        return false;
    }
    (uid_range.0..=uid_range.1).contains(&uid)
        || (SYSTEMD_HOMED_UID_MIN..=SYSTEMD_HOMED_UID_MAX).contains(&uid)
}

/// Maximum passwd records pulled from NSS via `getpwent()` to keep memory bounded.
const NSS_PASSWD_MAX_ENTRIES: usize = 4096;

/// Serializes `setpwent`/`getpwent`/`endpwent` because libc's static passwd buffer is not reentrant.
static NSS_PASSWD_LOCK: Mutex<()> = Mutex::new(());

struct PwEntGuard;

impl Drop for PwEntGuard {
    fn drop(&mut self) {
        // SAFETY: Called under `NSS_PASSWD_LOCK` after `setpwent()`.
        unsafe {
            libc::endpwent();
        }
    }
}

/// Enumerate NSS `passwd` records purely via `libc::{setpwent, getpwent, endpwent}` (zero `getent`).
fn enumerate_nss_passwd_bounded(max_entries: usize) -> Option<String> {
    let _guard = NSS_PASSWD_LOCK.lock().ok()?;
    // SAFETY: Protected by `NSS_PASSWD_LOCK`; `endpwent()` always runs on drop.
    unsafe {
        libc::setpwent();
    }
    let _pw_guard = PwEntGuard;
    let mut out = String::new();
    for _ in 0..max_entries {
        // SAFETY: Protected by `NSS_PASSWD_LOCK`; returned pointers remain valid until the next
        // `getpwent()`/`endpwent()` call, and all strings are copied into `out` immediately.
        let ptr = unsafe { libc::getpwent() };
        if ptr.is_null() {
            break;
        }
        // SAFETY: Non-null `ptr` points to a valid `libc::passwd` populated by libc.
        let pw = unsafe { &*ptr };
        if pw.pw_name.is_null() {
            continue;
        }
        let cstr_lossy = |p: *mut libc::c_char| -> String {
            if p.is_null() {
                String::new()
            } else {
                // SAFETY: Non-null libc passwd fields are NUL-terminated strings.
                unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
            }
        };
        let name = cstr_lossy(pw.pw_name);
        let gecos = cstr_lossy(pw.pw_gecos);
        let dir = cstr_lossy(pw.pw_dir);
        let shell = cstr_lossy(pw.pw_shell);
        out.push_str(&format!(
            "{name}:x:{}:{}:{gecos}:{dir}:{shell}\n",
            pw.pw_uid, pw.pw_gid
        ));
    }
    if out.is_empty() { None } else { Some(out) }
}

/// Query NSS passwd records on a worker thread with a bounded wall-clock timeout so unreachable
/// LDAP/SSSD backends can never stall the greeter UI.
fn run_getent_passwd_bounded(timeout: Duration, _max_bytes: usize) -> Option<String> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("niridesk-greeter-nss".to_string())
        .spawn(move || {
            let _ = tx.send(enumerate_nss_passwd_bounded(NSS_PASSWD_MAX_ENTRIES));
        })
        .ok()?;
    rx.recv_timeout(timeout).ok().flatten()
}

/// Parse regular human login accounts (`1000 <= uid < 65534` with interactive shell) from
/// `/etc/passwd` content, preferring `preferred_user`, then the first discovered regular account,
/// or an empty prompt-only fallback (`DEFAULT_GREETER_USER`) when none exist.
pub fn parse_login_users_from_passwd(
    passwd_content: &str,
    preferred_user: Option<&str>,
) -> (Vec<LoginUser>, usize) {
    // Preserve backward-compatible 1000..65534 window when invoked directly without login.defs.
    parse_login_users_with_uid_range(passwd_content, (DEFAULT_UID_MIN, NOBODY_UID - 1), preferred_user)
}

/// Parse deduplicated human login accounts from passwd/NSS text using an explicit `UID_MIN..=UID_MAX`
/// range (always also admitting `systemd-homed` UIDs `60001..=60513` and excluding `nobody`).
pub fn parse_login_users_with_uid_range(
    passwd_content: &str,
    uid_range: (u32, u32),
    preferred_user: Option<&str>,
) -> (Vec<LoginUser>, usize) {
    let mut users = Vec::new();
    let mut seen = HashSet::new();

    for line in passwd_content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = trimmed.split(':').collect();
        if fields.len() < 7 {
            continue;
        }
        let username = fields[0].trim();
        let Ok(uid) = fields[2].trim().parse::<u32>() else {
            continue;
        };
        let gecos = fields[4].split(',').next().unwrap_or("").trim();
        let shell = fields[6].trim();

        if username.is_empty()
            || !is_human_login_uid(uid, uid_range)
            || !is_interactive_shell(shell)
        {
            continue;
        }
        if seen.insert(username.to_string()) {
            users.push(LoginUser {
                username: username.to_string(),
                display_name: (!gecos.is_empty()).then(|| gecos.to_string()),
                uid: Some(uid),
            });
        }
    }

    if let Some(pref) = preferred_user.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(idx) = users.iter().position(|u| u.username == pref) {
            return (users, idx);
        }
        users.insert(
            0,
            LoginUser {
                username: pref.to_string(),
                display_name: None,
                uid: None,
            },
        );
        return (users, 0);
    }

    if !DEFAULT_GREETER_USER.is_empty()
        && let Some(idx) = users
            .iter()
            .position(|u| u.username == DEFAULT_GREETER_USER)
    {
        return (users, idx);
    }

    if users.is_empty() {
        users.push(LoginUser {
            username: DEFAULT_GREETER_USER.to_string(),
            display_name: None,
            uid: None,
        });
    }

    (users, 0)
}

fn is_interactive_shell(shell: &str) -> bool {
    if shell.is_empty() {
        return false;
    }
    let lower = shell.to_ascii_lowercase();
    !(lower.ends_with("/nologin")
        || lower.ends_with("/false")
        || lower.ends_with("/sync")
        || lower.ends_with("/halt")
        || lower.ends_with("/shutdown"))
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn desktop_exec_parser_handles_quotes_escapes_and_field_codes() {
        assert_eq!(
            parse_desktop_exec("niri-session").unwrap(),
            vec!["niri-session"]
        );

        assert_eq!(
            parse_desktop_exec(r#""/usr/local/bin/my compositor" --config 'a b' --flag="hi \"niridesk\"" %U %f %%literal"#)
                .unwrap(),
            vec![
                "/usr/local/bin/my compositor",
                "--config",
                "a b",
                "--flag=hi \"niridesk\"",
                "%literal",
            ]
        );

        assert_eq!(
            parse_desktop_exec(r#"env WAYLAND_DISPLAY=1 dbus-run-session -- sway --file=%f %F"#)
                .unwrap(),
            vec![
                "env",
                "WAYLAND_DISPLAY=1",
                "dbus-run-session",
                "--",
                "sway",
                "--file=",
            ]
        );

        assert_eq!(
            parse_desktop_exec(r#"my\ app --empty "" %k"#).unwrap(),
            vec!["my app", "--empty", ""]
        );

        assert!(matches!(
            parse_desktop_exec(r#"niri "unterminated"#),
            Err(SessionParseError::UnterminatedQuote(_))
        ));
        assert!(matches!(
            parse_desktop_exec("   %U %f  "),
            Err(SessionParseError::EmptyCommand)
        ));
    }

    #[test]
    fn desktop_session_discovery_prefers_niri_and_supports_xsessions_fallback() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = env::temp_dir().join(format!(
            "niridesk-greeter-sessions-{}-{nanos}",
            std::process::id()
        ));
        let wl_dir = base.join("wayland-sessions");
        let x11_dir = base.join("xsessions");
        fs::create_dir_all(&wl_dir).unwrap();
        fs::create_dir_all(&x11_dir).unwrap();

        fs::write(
            wl_dir.join("01-hyprland.desktop"),
            "[Desktop Entry]\nName=Hyprland\nExec=Hyprland %U\nDesktopNames=Hyprland\n",
        )
        .unwrap();
        fs::write(
            wl_dir.join("02-niri.desktop"),
            "[Desktop Entry]\nName=Niri\nComment=Scrollable tiling\nExec=niri-session\nDesktopNames=niri;\n[Desktop Action Extra]\nName=Ignored\nExec=wrong\n",
        )
        .unwrap();
        fs::write(
            wl_dir.join("03-hidden.desktop"),
            "[Desktop Entry]\nName=Hidden\nExec=secret\nHidden=true\n",
        )
        .unwrap();
        fs::write(
            x11_dir.join("openbox.desktop"),
            "[Desktop Entry]\nName=Openbox\nExec=/usr/bin/openbox-session\nDesktopNames=OPENBOX;X11\n",
        )
        .unwrap();

        let sessions = discover_sessions_in_dirs(&[&wl_dir], &[&x11_dir], false);
        assert_eq!(sessions.len(), 3);
        assert_eq!(default_session_index(&sessions), 1);
        assert_eq!(sessions[1].name, "Niri");
        assert_eq!(sessions[1].command, vec!["niri-session"]);
        assert_eq!(
            sessions[1].session_env(),
            vec![
                "XDG_SESSION_TYPE=wayland",
                "XDG_CURRENT_DESKTOP=niri",
                "XDG_SESSION_DESKTOP=niri",
            ]
        );
        assert_eq!(sessions[2].kind, SessionKind::X11);
        assert_eq!(
            sessions[2].session_env(),
            vec![
                "XDG_SESSION_TYPE=x11",
                "XDG_CURRENT_DESKTOP=OPENBOX:X11",
                "XDG_SESSION_DESKTOP=OPENBOX",
            ]
        );

        // Verify `--session` custom override prepends & selects cleanly.
        let (overridden, idx) =
            resolve_sessions_with_override(sessions.clone(), Some("niri --session")).unwrap();
        assert_eq!(idx, 0);
        assert_eq!(overridden[0].command, vec!["niri", "--session"]);
        assert_eq!(overridden[0].name, "Niri");

        // Verify matching existing session name selects it without duplicating.
        let (matched, midx) =
            resolve_sessions_with_override(sessions, Some("Openbox")).unwrap();
        assert_eq!(midx, 2);
        assert_eq!(matched[midx].name, "Openbox");

        // Verify empty directories fall back cleanly to built-in Niri session.
        let empty_fallback =
            discover_sessions_in_dirs(&[&base.join("missing-wl")], &[&base.join("missing-x11")], false);
        assert_eq!(empty_fallback.len(), 1);
        assert_eq!(empty_fallback[0], DesktopSession::default_niri());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn passwd_parser_filters_system_users_and_defaults_to_first_user_or_override() {
        let passwd = "\
root:x:0:0:root:/root:/usr/bin/bash
greeter:x:969:969:greetd greeter:/var/lib/greeter:/usr/bin/nologin
nobody:x:65534:65534:Nobody:/:/usr/bin/nologin
alice:x:1001:1001:Alice Doe,,,:/home/alice:/usr/bin/zsh
bob:x:1000:1000:Bob Example:/home/bob:/usr/bin/bash
servicebot:x:1002:1002:Bot:/srv/bot:/bin/false
";

        let (users, idx) = parse_login_users_from_passwd(passwd, None);
        assert_eq!(users.len(), 2);
        assert_eq!(users[idx].username, "alice");

        let (users_bob, idx_bob) = parse_login_users_from_passwd(passwd, Some("bob"));
        assert_eq!(users_bob.len(), 2);
        assert_eq!(users_bob[idx_bob].username, "bob");

        let (users_custom, idx_custom) = parse_login_users_from_passwd(passwd, Some("guest"));
        assert_eq!(users_custom.len(), 3);
        assert_eq!(idx_custom, 0);
        assert_eq!(users_custom[0].username, "guest");

        let (fallback, fb_idx) = parse_login_users_from_passwd("", None);
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[fb_idx].username, DEFAULT_GREETER_USER);
        assert!(fallback[fb_idx].username.is_empty());
        assert_eq!(fallback[fb_idx].uid, None);

        let system_only = "\
root:x:0:0:root:/root:/usr/bin/bash
greeter:x:969:969:greetd greeter:/var/lib/greeter:/usr/bin/nologin
nobody:x:65534:65534:Nobody:/:/usr/bin/nologin
";
        let (sys_fb, sys_idx) = parse_login_users_from_passwd(system_only, None);
        assert_eq!(sys_fb.len(), 1);
        assert_eq!(sys_fb[sys_idx].username, "");
        assert_eq!(sys_fb[sys_idx].uid, None);
    }

    #[test]
    fn login_defs_and_systemd_homed_nss_enumeration_work_and_deduplicate() {
        let defs = "\
# Comment
UID_MIN 1000
UID_MAX 60000
SYS_UID_MAX 999
";
        assert_eq!(parse_login_defs_uid_range(defs), (1000, 60000));
        let passwd_out = enumerate_nss_passwd_bounded(64).expect("NSS passwd should yield entries");
        assert!(passwd_out.lines().any(|l| l.starts_with("root:")));
        assert_eq!(parse_login_defs_uid_range("UID_MIN 5000\nUID_MAX 100"), (1000, 60000));

        let merged = "\
root:x:0:0:root:/root:/usr/bin/bash
alice:x:1000:1000:Alice:/home/alice:/usr/bin/fish
homeduser:x:60123:60123:Homed User:/home/homeduser:/usr/bin/bash
alice:x:1000:1000:Alice Duplicate:/home/alice:/usr/bin/fish
nobody:x:65534:65534:Nobody:/:/usr/bin/nologin
";
        let (users, idx) = parse_login_users_with_uid_range(merged, (1000, 60000), None);
        assert_eq!(users.len(), 2);
        assert_eq!(users[idx].username, "alice");
        assert_eq!(users[1].username, "homeduser");
        assert_eq!(users[1].uid, Some(60123));

        // Pure username-input fallback when no regular or homed users exist.
        let (empty, empty_idx) = parse_login_users_with_uid_range("root:x:0:0:r:/root:/bin/bash\n", (1000, 60000), None);
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[empty_idx].username, DEFAULT_GREETER_USER);
    }
}
