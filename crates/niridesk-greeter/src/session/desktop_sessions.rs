//! FreeDesktop `.desktop` session discovery (`/usr/share/wayland-sessions` & `/usr/share/xsessions`),
//! spec-compliant `Exec=` command parser (quotes, escapes, field codes), and default selection.
//!
//! - **Does NOT own**: Login account discovery (`login_users.rs`).

use std::collections::HashSet;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use thiserror::Error;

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
