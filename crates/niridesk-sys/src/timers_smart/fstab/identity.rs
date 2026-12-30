//! Match raw mount keys before formatting. No stat, open or realpath on
//! sources, swapfiles, mountpoints or network paths. The only filesystem
//! lookup allowed here is a single readlink in a known local device alias
//! directory. A missing alias cannot establish a match or a mismatch.

use std::path::{Component, Path, PathBuf};

use crate::window_rules::is_bidi_format_char;

const TAGS: [(&str, &str); 4] = [
    ("UUID=", "by-uuid"),
    ("PARTUUID=", "by-partuuid"),
    ("LABEL=", "by-label"),
    ("PARTLABEL=", "by-partlabel"),
];

fn tag(s: &str) -> Option<(&str, &str)> {
    TAGS.iter().find_map(|&(prefix, dir)| {
        let id = s.strip_prefix(prefix)?;
        Some((
            dir,
            id.strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(id),
        ))
    })
}

fn segment(s: &str) -> bool {
    !matches!(s, "" | "." | "..") && !s.contains('/') && !s.chars().any(char::is_control)
}

fn clean(s: &str) -> String {
    s.chars()
        .filter(|&c| !c.is_control() && !is_bidi_format_char(c))
        .take(512)
        .collect()
}

pub(super) fn target(s: &str) -> String {
    if s == "none" || (s.starts_with('/') && !s.starts_with("//") && !s.contains(['?', '=', '#'])) {
        clean(s)
    } else {
        "…".into()
    }
}

pub(super) fn source(s: &str, swap: bool) -> String {
    // Allow only ordinary device names, tags, swap files and pseudo
    // filesystems. A remote URL can contain a password in *any* segment.
    let label = tag(s).is_some_and(|(_, id)| segment(&clean(id)) && !id.contains('='));
    if !s.contains(['@', ':', '?', '#'])
        && (label
            || (!s.contains('=')
                && (s.starts_with("/dev/") || swap && s.starts_with('/') && !s.starts_with("//")))
            || matches!(
                s,
                "tmpfs" | "proc" | "devpts" | "none" | "sysfs" | "overlay"
            ))
    {
        clean(s)
    } else {
        "…".into()
    }
}

pub(super) fn kind(s: &str) -> String {
    if s.len() <= 48
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.+".contains(&c))
    {
        s.to_owned()
    } else {
        "…".into()
    }
}

pub(super) fn mount_key(s: &str) -> &str {
    let key = s.trim_end_matches('/');
    if key.is_empty() && s.starts_with('/') {
        "/"
    } else {
        key
    }
}

fn device_link(link: &Path, dev: &Path) -> Option<String> {
    let raw = std::fs::read_link(link).ok()?;
    // Typical udev links contain ../../. Resolve them lexically, never
    // dereference the target. Outside-device and chained links do not
    // identify a disk in this snapshot.
    let mut out = PathBuf::new();
    for part in link.parent()?.join(raw).components() {
        match part {
            Component::ParentDir if !out.pop() => return None,
            Component::ParentDir | Component::CurDir => (),
            _ => out.push(part.as_os_str()),
        }
    }
    if out.parent()? != dev {
        return None;
    }
    out.to_str().map(str::to_owned)
}

pub(super) fn alias(s: &str, disk: Option<&Path>) -> Option<String> {
    let disk = disk?;
    let dev = disk.parent()?;
    let link = if let Some((dir, value)) = tag(s) {
        if !segment(value) {
            return None;
        }
        // udev encodes spaces in /dev/disk/by-label and by-partlabel.
        let encoded = value.replace(' ', "\\x20");
        disk.join(dir).join(encoded)
    } else if let Some(id) = s.strip_prefix("/dev/mapper/") {
        if !segment(id) {
            return None;
        }
        dev.join("mapper").join(id)
    } else {
        let id = s.strip_prefix("/dev/disk/")?;
        let (dir, name) = id.split_once('/')?;
        if !matches!(
            dir,
            "by-id" | "by-path" | "by-uuid" | "by-label" | "by-partuuid" | "by-partlabel"
        ) || !segment(name)
        {
            return None;
        }
        disk.join(dir).join(name)
    };
    device_link(&link, dev)
}

fn direct(s: &str) -> bool {
    s.strip_prefix("/dev/").is_some_and(segment)
}

pub(super) fn same(config: &str, live: &str, disk: Option<&Path>) -> Option<bool> {
    if [config, live].into_iter().any(|s| {
        s.is_empty()
            || s.contains(['\0', '\u{fffd}'])
            || s.split('/').any(|p| matches!(p, "." | ".."))
    }) {
        return None;
    }
    if config == live {
        return Some(true);
    }
    let expected = alias(config, disk);
    let actual = alias(live, disk);
    let a = expected.as_deref().unwrap_or(config);
    let b = actual.as_deref().unwrap_or(live);
    if a == b {
        Some(true)
    } else if direct(a) && direct(b) || tag(a).zip(tag(b)).is_some_and(|((x, _), (y, _))| x == y) {
        Some(false)
    } else {
        // Bind paths, remotes, unresolved aliases and filesystem-specific
        // source rewrites are not proven by the mountpoint alone.
        None
    }
}
