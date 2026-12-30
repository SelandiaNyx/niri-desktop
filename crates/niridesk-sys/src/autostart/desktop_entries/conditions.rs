//! XDG autostart applicability and safe copying of a launcher's conditions.
//! Called only from workers. No candidate binary, condition helper, service or
//! application is executed. Desktop extensions can defer a decision to login.
//! The first effective file always supplies the whole policy.

use super::{AutostartRestriction, io_and_paths::is_bidi_or_format_char};
use rustix::fs::{Access, access};
use std::{collections::HashMap, env, fs, path::Path};

type Fields = HashMap<String, String>;

// Copy only the supported main-section conditions. Never copy desktop actions
// or turn a D-Bus activation or terminal session into its fallback Exec.
const CONDITIONS: [&str; 7] = [
    "OnlyShowIn",
    "NotShowIn",
    "TryExec",
    "X-systemd-skip",
    "AutostartCondition",
    "X-KDE-autostart-condition",
    "X-GNOME-Autostart-Phase",
];

pub(super) fn desktop() -> String {
    env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()
}

fn valid_list(raw: &str) -> bool {
    let list = raw.strip_suffix(';').unwrap_or(raw);
    !list.is_empty()
        && list.split(';').all(|item| {
            !item.is_empty()
                && !item.contains([':', '\\'])
                && !item.chars().any(char::is_whitespace)
        })
}

fn ambiguous_desktop(fields: &Fields) -> bool {
    fields.contains_key("OnlyShowIn") && fields.contains_key("NotShowIn")
        || ["OnlyShowIn", "NotShowIn"]
            .iter()
            .any(|key| fields.get(*key).is_some_and(|v| !valid_list(v)))
}

fn ambiguous(fields: &Fields) -> bool {
    ambiguous_desktop(fields)
        || fields
            .get("X-systemd-skip")
            .is_some_and(|s| !matches!(s.as_str(), "true" | "false"))
        || fields.get("TryExec").is_some_and(|s| {
            s.is_empty() || s.contains('\\') || s.contains('/') && !Path::new(s).is_absolute()
        })
        || CONDITIONS.iter().any(|key| {
            fields.get(*key).is_some_and(|s| {
                s.is_empty()
                    || s.ends_with('\\')
                    || s.chars()
                        .any(|c| c.is_control() || is_bidi_or_format_char(c))
            })
        })
}

/// A new rule must never widen an unrecognized autostart policy. Existing
/// hand-written rules retain their own bytes and are toggled separately.
pub(super) fn copy_checks(fields: &Fields) -> Result<String, &'static str> {
    if fields.get("Terminal").is_some_and(|v| v == "true") {
        return Err("autostart-terminal");
    }
    if fields.get("DBusActivatable").is_some_and(|v| v == "true") {
        return Err("autostart-bus");
    }
    if ambiguous(fields)
        || ["DBusActivatable", "Terminal", "Hidden"]
            .iter()
            .any(|key| fields.get(*key).is_some_and(|s| s != "false"))
        || fields
            .get("X-GNOME-Autostart-enabled")
            .is_some_and(|s| s != "true")
        || fields.keys().any(|key| {
            key.to_ascii_lowercase().contains("autostart")
                && key != "X-GNOME-Autostart-enabled"
                && !CONDITIONS.contains(&key.as_str())
        })
    {
        return Err("autostart-activation");
    }
    let mut lines = String::new();
    for key in CONDITIONS {
        if let Some(value) = fields.get(key) {
            lines.push_str(key);
            lines.push('=');
            lines.push_str(value);
            lines.push('\n');
        }
    }
    Ok(lines)
}

fn available(bin: &str) -> bool {
    let executable = |path: &Path| {
        fs::metadata(path).is_ok_and(|m| m.is_file()) && access(path, Access::EXEC_OK).is_ok()
    };
    let path = Path::new(bin);
    if path.is_absolute() {
        return executable(path);
    }
    if bin.is_empty() || matches!(bin, "." | "..") || bin.contains(['/', '\0']) {
        return false;
    }
    env::var_os("PATH").is_some_and(|value| {
        env::split_paths(&value)
            .filter(|dir| dir.is_absolute())
            .any(|dir| executable(&dir.join(bin)))
    })
}

/// Parse only an unambiguous program token. Never promote a later argument
/// into the visible program when a leading field code, quote or escape fails.
pub(super) fn program(exec: &str) -> Option<&str> {
    let exec = exec.trim_start();
    let value = if let Some(quoted) = exec.strip_prefix('"') {
        let (file, rest) = quoted.split_once('"')?;
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        file
    } else {
        exec.split_whitespace().next()?
    };
    if value.is_empty()
        || value.starts_with('-')
        || value.contains(['\\', '"', '%', '='])
        || value
            .chars()
            .any(|c| c.is_control() || is_bidi_or_format_char(c))
    {
        return None;
    }
    Some(value)
}

pub(super) fn login_restriction(fields: &Fields, desktop: &str) -> Option<AutostartRestriction> {
    use AutostartRestriction::*;
    if !fields.contains_key("Type") {
        return Some(MissingType);
    }
    if fields
        .get("X-systemd-skip")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    {
        return Some(SkippedByGenerator);
    }
    // A missing desktop does not imply any specific compositor. Existing
    // hand-written rules with both lists also depend on the evaluator and
    // desktop order. Never promise exclusion or activation for either case.
    if ambiguous_desktop(fields)
        || !desktop.split(':').any(|d| !d.is_empty())
            && (fields.contains_key("OnlyShowIn") || fields.contains_key("NotShowIn"))
    {
        return Some(Conditional);
    }
    let matches_session = |list: &String| {
        list.split(';')
            .filter(|v| !v.is_empty())
            .any(|item| desktop.split(':').any(|d| d == item))
    };
    if fields
        .get("OnlyShowIn")
        .is_some_and(|list| !matches_session(list))
        || fields.get("NotShowIn").is_some_and(matches_session)
    {
        return Some(OtherDesktop);
    }
    if fields
        .get("TryExec")
        .is_some_and(|bin| !bin.is_empty() && !bin.contains('\\') && !available(bin))
    {
        return Some(MissingExecutable);
    }
    if let Some(exec) = fields.get("Exec") {
        let Some(bin) = program(exec) else {
            return Some(Conditional);
        };
        if !available(bin) {
            return Some(MissingExecutable);
        }
    }
    // Unlike the XDG keys, desktops and systemd releases differ in their
    // handling of these helpers and startup phases. Never claim execution.
    if ambiguous(fields)
        || [
            "AutostartCondition",
            "X-KDE-autostart-condition",
            "X-GNOME-Autostart-Phase",
        ]
        .iter()
        .any(|key| fields.contains_key(*key))
        || ["DBusActivatable", "Terminal"]
            .iter()
            .any(|key| fields.get(*key).is_some_and(|v| v != "false"))
    {
        return Some(Conditional);
    }
    None
}
