//! Restricted Boot Loader Specification type #1 records. Keep titles and
//! versions for display. Kernel options are deliberately never returned.
//! A counted, multi-profile, or non-Linux entry is not an ordinary default.

use super::{Checked, Issue};
use Issue::{Default as Unknown, Entries as Bad};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub version: Option<String>,
    pub linux: String,
    pub initrds: Vec<String>,
}

fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'
        |'\u{2060}'..='\u{206f}'|'\u{feff}')
}

pub(super) fn component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 180
        && !value.starts_with(['.', '-'])
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

pub(super) fn id(name: &str) -> bool {
    component(name) && name.ends_with(".conf") && name == name.to_ascii_lowercase()
}

fn path(value: &str) -> Checked<String> {
    let relative = value.strip_prefix('/').ok_or(Bad)?;
    if value.len() > 512 || relative.split('/').count() > 8 || !relative.split('/').all(component) {
        return Err(Bad);
    }
    Ok(value.to_owned())
}

fn fields(line: &str) -> Checked<Option<(&str, &str)>> {
    let line = line.trim_matches([' ', '\t']);
    if line.is_empty() || line.starts_with('#') {
        return Ok(None);
    }
    let (key, value) = line.split_once([' ', '\t']).ok_or(Bad)?;
    let value = value.trim_start_matches([' ', '\t']);
    if value.is_empty() || value.chars().any(hidden) || line.len() > 8192 {
        return Err(Bad);
    }
    Ok(Some((key, value)))
}

/// Validates all path components before the system reader can resolve one.
/// Display data alone is insufficient to prove that an entry exists on
/// the selected volume or that the current firmware discovered this ID.
pub fn parse_entry(name: &str, raw: &str) -> Checked<Entry> {
    if !id(name) || raw.len() > 64 * 1024 || raw.contains('\0') {
        return Err(Bad);
    }
    let mut seen = BTreeSet::new();
    let mut title = None;
    let mut version = None;
    let mut linux = None;
    let mut initrds = Vec::new();
    for line in raw.lines() {
        let Some((key, value)) = fields(line)? else {
            continue;
        };
        if !matches!(key, "options" | "initrd") && !seen.insert(key) {
            return Err(Bad);
        }
        match key {
            "title" if value.len() <= 320 => title = Some(value.to_owned()),
            "version" if value.len() <= 128 => version = Some(value.to_owned()),
            "linux" => linux = Some(path(value)?),
            "initrd" if initrds.len() < 16 => {
                let item = path(value)?;
                if initrds.contains(&item) {
                    return Err(Bad);
                }
                initrds.push(item);
            }
            "architecture" if value == "x64" => {}
            "machine-id" if value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit()) => {}
            "sort-key" if component(value) => {}
            "options" => {}
            _ => return Err(Bad),
        }
    }
    let linux = linux.ok_or(Bad)?;
    if initrds.is_empty() || initrds.contains(&linux) {
        return Err(Bad);
    }
    Ok(Entry {
        id: name.to_owned(),
        title: title.unwrap_or_else(|| name.to_owned()),
        version,
        linux,
        initrds,
    })
}

/// A persistent EFI choice overrides loader.conf. The preferred selector,
/// saved-selection mode and counted entries have separate semantics.
/// A single unambiguous star is accepted only for the file fallback.
pub(super) fn fallback(raw: Option<&str>, names: &[String]) -> Checked<Option<String>> {
    let mut choice = None;
    let Some(text) = raw else {
        return Ok(None);
    };
    if text.len() > 64 * 1024 || text.contains('\0') {
        return Err(Unknown);
    }
    for line in text.lines() {
        let Some((key, value)) = fields(line).map_err(|_| Unknown)? else {
            continue;
        };
        match key {
            "default" if choice.is_none() => {
                if value == "@saved" {
                    return Err(Issue::Override);
                }
                if !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"*-._".contains(&b))
                    || value.matches('*').count() > 1
                {
                    return Err(Unknown);
                }
                let value = value.to_ascii_lowercase();
                let mut found = names.iter().filter(|name| {
                    if let Some((head, tail)) = value.split_once('*') {
                        name.len() >= head.len() + tail.len()
                            && name.starts_with(head)
                            && name.ends_with(tail)
                    } else {
                        name.as_str() == value
                    }
                });
                let Some(first) = found.next().filter(|s| id(s)) else {
                    return Err(Unknown);
                };
                if found.next().is_some() {
                    return Err(Unknown);
                }
                choice = Some(first.clone());
            }
            "preferred" | "sysfail" => return Err(Issue::Override),
            "timeout"
            | "console-mode"
            | "editor"
            | "auto-entries"
            | "auto-firmware"
            | "beep"
            | "secure-boot-enroll"
            | "reboot-for-bitlocker"
            | "boot-assessment"
            | "random-seed-mode" => {}
            _ => return Err(Unknown),
        }
    }
    Ok(choice)
}

#[cfg(test)]
mod tests {
    use super::*;
    const MENU: &str = "title Arch Linux\nversion 6.9\nlinux /vmlinuz-linux\ninitrd /intel-ucode.img\ninitrd /initramfs-linux.img\noptions root=secret rw\n";
    #[test]
    fn same_title_is_distinguished_by_exact_id_and_options_do_not_escape() {
        let one = parse_entry("arch.conf", MENU).unwrap();
        let two = parse_entry("arch-lts.conf", &MENU.replace("-linux", "-linux-lts")).unwrap();
        assert_eq!(one.title, two.title);
        assert_ne!(one.id, two.id);
        assert_ne!(one.linux, two.linux);
        assert_eq!(one.initrds.len(), 2);
        assert!(!format!("{one:?}").contains("secret"));
        assert_eq!(
            parse_entry("arch.conf", &MENU.replace('\n', "\r\n")).unwrap(),
            one
        );
    }
    #[test]
    fn invalid_paths_controls_and_ambiguous_entries_are_never_authority() {
        for id in [
            "../a.conf",
            "arch+2.conf",
            "arch.conf\n",
            "a.efi",
            "@saved",
            "Boot.conf",
            "--entry.conf",
            "x..y.conf",
        ] {
            assert!(parse_entry(id, MENU).is_err());
        }
        for extra in [
            "title duplicate",
            "linux /other",
            "uki /other",
            "architecture arm64",
            "initrd /../outside",
            "initrd /bad path",
            "initrd /boot/./item",
            "efi /EFI/other.efi",
            "options \u{001b}[32m",
            "initrd /intel-ucode.img",
        ] {
            assert!(parse_entry("arch.conf", &format!("{MENU}{extra}\n")).is_err());
        }
        for bad in [
            "/../bad",
            "//evil",
            "/root\\bad",
            "rel",
            "/path/",
            "/abc/../../evil",
            "/wrong\u{202e}.img",
        ] {
            assert!(
                parse_entry("arch.conf", &MENU.replace("/vmlinuz-linux", bad)).is_err(),
                "{bad}"
            );
        }
        assert!(parse_entry("arch.conf", "linux /vmlinuz-linux\n").is_err());
    }
    #[test]
    fn fallback_is_explicit_and_unique_never_filename_order() {
        let ids = vec![
            "arch.conf".into(),
            "arch-lts.conf".into(),
            "auto-windows".into(),
        ];
        for correct in [
            "default arch.conf",
            "default arch.c*",
            "default ARCH.CONF\neditor no",
        ] {
            assert_eq!(
                fallback(Some(correct), &ids).unwrap().as_deref(),
                Some("arch.conf")
            );
        }
        for incorrect in [
            "default arch*",
            "default *",
            "default @saved",
            "default missing.conf",
            "preferred arch.conf",
            "default arch.conf\ndefault arch.conf",
            "default auto-windows",
            "default a**h.conf",
            "default arch.conf # ignore",
        ] {
            assert!(fallback(Some(incorrect), &ids).is_err());
        }
        assert_eq!(fallback(None, &ids), Ok(None));
        assert_eq!(fallback(Some("timeout 5"), &ids), Ok(None));
    }
}
