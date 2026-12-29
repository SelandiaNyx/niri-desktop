//! Narrow editor for per-app Flatpak GKeyFiles. Preserve unknown sections,
//! comments, newline style and the exact spelling of unrelated list entries.
//! No shell, no file access and no wholesale reserialization of the keyfile.

use super::{FlatpakError as Error, FlatpakPermission as Permission};

// A semicolon quoted with an odd number of backslashes belongs to a path.
// Splitting it naively could grant a permission hidden inside that path.
pub(super) fn tokens(value: &str) -> impl Iterator<Item = &str> {
    let mut escaped = false;
    value.split(move |c| {
        let boundary = c == ';' && !escaped;
        escaped = c == '\\' && !escaped;
        boundary
    })
}

fn field(perm: Permission) -> (&'static str, &'static str) {
    use Permission::*;
    match perm {
        Network => ("shared", "network"),
        Ipc => ("shared", "ipc"),
        Wayland => ("sockets", "wayland"),
        X11 => ("sockets", "x11"),
        PulseAudio => ("sockets", "pulseaudio"),
        DriGpu => ("devices", "dri"),
        AllDevices => ("devices", "all"),
        Bluetooth => ("features", "bluetooth"),
        FsHome => ("filesystems", "home"),
        FsHost => ("filesystems", "host"),
    }
}

fn matches_field(perm: Permission, raw: &str) -> bool {
    let token = raw.strip_prefix('!').unwrap_or(raw);
    if perm == Permission::X11 && token == "fallback-x11" {
        return true;
    }
    let (name, mode) = token.split_once(':').unwrap_or((token, ""));
    // A reset discards inherited filesystem grants, including unrelated
    // paths. Never treat !host:reset as an ordinary !host setting.
    name == field(perm).1
        && (mode.is_empty()
            || (matches!(perm, Permission::FsHome | Permission::FsHost)
                && matches!(mode, "rw" | "ro" | "create")))
}

fn edit(raw: &str, perm: Permission, allow: Option<bool>) -> Result<String, Error> {
    let (key, token) = field(perm);
    let mut seen = false;
    let mut context = false;
    let mut insertion = None;
    let mut entry = None;
    let mut pos = 0;
    for raw_line in raw.split_inclusive('\n') {
        let line = raw_line.trim_end_matches('\n').trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            if !trimmed.ends_with(']')
                || trimmed.len() < 3
                || trimmed[1..trimmed.len() - 1].contains(['[', ']'])
            {
                return Err(Error::UnsafeOverride);
            }
            context = trimmed == "[Context]";
            if context && seen {
                return Err(Error::UnsafeOverride);
            }
            seen |= context;
        } else if !trimmed.is_empty() && !trimmed.starts_with('#') {
            let (name, value) = line.split_once('=').ok_or(Error::UnsafeOverride)?;
            if name.trim().is_empty() {
                return Err(Error::UnsafeOverride);
            }
            if context && name.trim() == key {
                if entry.is_some() {
                    return Err(Error::UnsafeOverride);
                }
                let val = value.trim_start_matches([' ', '\t']);
                let start = pos + line.len() - val.len();
                entry = Some((pos..pos + raw_line.len(), start..pos + line.len(), val));
            }
        }
        pos += raw_line.len();
        if context {
            insertion = Some(pos);
        }
    }
    let mut result = raw.to_owned();
    let add = match allow {
        Some(true) => format!("{token};"),
        Some(false) if perm == Permission::X11 => "!x11;!fallback-x11;".into(),
        Some(false) => format!("!{token};"),
        None => String::new(),
    };
    if let Some((whole, range, old)) = entry {
        let mut values = Vec::new();
        let mut removed = false;
        for item in tokens(old) {
            if matches_field(perm, item) {
                removed = true;
            } else {
                if matches_field(perm, item.trim())
                    || item.chars().rev().take_while(|c| *c == '\\').count() % 2 != 0
                {
                    return Err(Error::UnsafeOverride);
                }
                values.push(item);
            }
        }
        if !removed && add.is_empty() {
            return Ok(result);
        }
        let mut updated = values.join(";");
        // An escaped final semicolon is part of a path, not a delimiter.
        if !updated.is_empty()
            && values.last().is_some_and(|last| !last.is_empty())
            && !add.is_empty()
        {
            updated.push(';')
        }
        updated.push_str(&add);
        if updated.trim_matches(';').is_empty() {
            result.replace_range(whole, "");
        } else {
            result.replace_range(range, &updated);
        }
    } else if !add.is_empty() {
        let at = insertion.unwrap_or(raw.len());
        let nl = if raw.contains("\r\n") { "\r\n" } else { "\n" };
        let mut block = String::new();
        if at != 0 && !raw[..at].ends_with('\n') {
            block.push_str(nl)
        }
        if !seen {
            block.push_str("[Context]");
            block.push_str(nl)
        }
        block.push_str(&format!("{key}={add}{nl}"));
        result.insert_str(at, &block);
    }
    Ok(result)
}

pub(super) fn patch(raw: &str, change: Option<(Permission, bool)>) -> Result<String, Error> {
    if raw
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
        || raw.split('\r').skip(1).any(|s| !s.starts_with('\n'))
    {
        return Err(Error::UnsafeOverride);
    }
    match change {
        Some((perm, allow)) => edit(raw, perm, Some(allow)),
        None => Permission::ALL
            .into_iter()
            .try_fold(raw.to_string(), |text, perm| edit(&text, perm, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appending_after_a_literal_final_semicolon_keeps_the_path_intact() {
        let text = "[Context]\nfilesystems=/dir\\;";
        assert_eq!(
            patch(text, Some((Permission::FsHome, false))).unwrap(),
            "[Context]\nfilesystems=/dir\\;;!home;"
        );
    }

    #[test]
    fn changes_one_field_preserving_customizations_and_escaped_separators() {
        let raw = "# keep\r\n[Context]\r\nshared = ipc;network;\r\nfilesystems=/one\\;home;host-os:ro;!host:reset;home:ro;\r\nsockets=fallback-x11;wayland;\r\n[Environment]\r\nAPI_KEY=custom\r\n";
        let toggled = patch(raw, Some((Permission::Network, false))).unwrap();
        assert_eq!(toggled, raw.replace("ipc;network;", "ipc;!network;"));
        let cleared = patch(raw, None).unwrap();
        assert_eq!(
            cleared,
            "# keep\r\n[Context]\r\nfilesystems=/one\\;home;host-os:ro;!host:reset;\r\n[Environment]\r\nAPI_KEY=custom\r\n"
        );
        assert_eq!(
            patch(raw, Some((Permission::X11, false))).unwrap(),
            raw.replace("fallback-x11;wayland;", "wayland;!x11;!fallback-x11;")
        );
    }

    #[test]
    fn inserts_without_replacing_other_sections_or_ambiguous_input() {
        let raw = "[Environment]\nX=1";
        let p = Some((Permission::Bluetooth, true));
        assert_eq!(
            patch(raw, p).unwrap(),
            "[Environment]\nX=1\n[Context]\nfeatures=bluetooth;\n"
        );
        assert_eq!(
            patch("[Context]\n[Environment]\nX=1", p).unwrap(),
            "[Context]\nfeatures=bluetooth;\n[Environment]\nX=1"
        );
        for text in [
            "[Context]\n[Context]\n",
            "[Context] residual",
            "[Context]\nfeatures=bluetooth;\nfeatures=devel;",
            "x\0y",
            "[Context]\nfeatures=broken\\",
        ] {
            assert_eq!(patch(text, p), Err(Error::UnsafeOverride));
        }
    }
}
