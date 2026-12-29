//! Bounded read-only sysfs readers, uevent/HID_ID parsers, Bidi sanitizer, and ACL checks.
//!
//! Security & kernel-compatibility boundaries:
//! - [`read_sysfs_bytes_bounded`] opens with `O_NONBLOCK` and intentionally WITHOUT `O_NOFOLLOW`
//!   so kernel `/sys/*` symlinks resolve cleanly while `is_file()` rejects FIFOs, directories,
//!   and device nodes and `take(max_bytes + 1)` enforces hard read limits.
//! - [`sanitize_sysfs_text`] collapses whitespace (including `\r`/`\n`/`\t`/`\u{0085}`) before
//!   filtering `is_control()` and strips Bidi/format controls to prevent spoofing.
//! - [`inspect_permissions`] performs read-only `access(2)` and `getxattr(2)` queries only.

use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use super::types::{AccessStatus, DevicePermissions};

/// Hard cap for reading `/sys/class/hidraw/*/device/uevent`.
pub(super) const MAX_SYSFS_UEVENT_BYTES: u64 = 16 * 1024;
/// Hard cap for reading small sysfs attributes (`manufacturer`, `product`, `bInterface*`).
pub(super) const MAX_SYSFS_ATTR_BYTES: u64 = 4096;

pub(super) fn read_sysfs_bytes_bounded(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    // Open with `O_NONBLOCK` and intentionally WITHOUT `O_NOFOLLOW` so kernel `/sys/*`
    // symlinks resolve cleanly while `is_file()` rejects FIFOs, dirs, and device nodes.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    Some(buf)
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct UeventFields {
    pub(super) driver: Option<String>,
    pub(super) hid_id: Option<String>,
    pub(super) hid_name: Option<String>,
    pub(super) hid_phys: Option<String>,
    pub(super) hid_uniq: Option<String>,
    pub(super) modalias: Option<String>,
}

pub(super) fn parse_uevent(text: &str) -> UeventFields {
    let mut out = UeventFields::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        let val = if v.is_empty() {
            None
        } else {
            Some(v.to_string())
        };
        match k.trim() {
            "DRIVER" => out.driver = val,
            "HID_ID" => out.hid_id = val,
            "HID_NAME" => out.hid_name = val,
            "HID_PHYS" => out.hid_phys = val,
            "HID_UNIQ" => out.hid_uniq = val,
            "MODALIAS" => out.modalias = val,
            _ => {}
        }
    }
    out
}

/// Parse `HID_ID=BBBB:VVVVVVVV:PPPPPPPP` (e.g. `0003:00000CF2:00007750`).
pub fn parse_hid_id(raw: &str) -> Option<(u16, u16, u16)> {
    let mut parts = raw.trim().split(':');
    let bus = u16::from_str_radix(parts.next()?, 16).ok()?;
    let vid = u16::from_str_radix(parts.next()?, 16).ok()?;
    let pid = u16::from_str_radix(parts.next()?, 16).ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((bus, vid, pid))
}

pub(super) fn parse_phys_input_index(phys: Option<&str>) -> Option<u8> {
    let phys = phys?;
    let (_, idx) = phys.rsplit_once("/input")?;
    idx.parse::<u8>().ok()
}

/// Collapse whitespace (including `\r`/`\n`/`\t`/`\u{0085}`) BEFORE filtering `is_control()`,
/// strip Bidi/format and control characters, and trim outer whitespace.
pub(super) fn sanitize_sysfs_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_SYSFS_ATTR_BYTES as usize));
    let mut prev_ws = true;
    for ch in raw.chars() {
        if crate::sanitize::is_bidi_or_invisible_format(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        out.push(ch);
        prev_ws = false;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn read_trimmed(path: &Path) -> Option<String> {
    let bytes = read_sysfs_bytes_bounded(path, MAX_SYSFS_ATTR_BYTES)?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let clean = sanitize_sysfs_text(text);
    if clean.is_empty() { None } else { Some(clean) }
}

pub(super) fn read_hex_u8(path: &Path) -> Option<u8> {
    let raw = read_trimmed(path)?;
    let hex = raw
        .strip_prefix("0x")
        .or_else(|| raw.strip_prefix("0X"))
        .unwrap_or(&raw);
    u8::from_str_radix(hex, 16).ok()
}

pub(super) fn inspect_permissions(dev_path: &Path) -> DevicePermissions {
    let Ok(meta) = fs::symlink_metadata(dev_path).and_then(|meta| {
        if meta.is_symlink() {
            Err(std::io::ErrorKind::InvalidInput.into())
        } else {
            Ok(meta)
        }
    }) else {
        return DevicePermissions {
            mode_octal: None,
            has_posix_acl: false,
            readable: false,
            writable: false,
            status: AccessStatus::MissingNode,
        };
    };

    let mode = meta.permissions().mode() & 0o777;
    let mode_octal = Some(format!("{mode:04o}"));

    let c_path = CString::new(dev_path.as_os_str().as_bytes()).ok();
    let (readable, writable, has_posix_acl) = if let Some(ref cp) = c_path {
        // SAFETY: `cp` is a valid NUL-terminated C string; `access(2)` is a read-only metadata query.
        let r = unsafe { libc::access(cp.as_ptr(), libc::R_OK) == 0 };
        // SAFETY: `cp` is a valid NUL-terminated C string; `access(2)` is a read-only metadata query.
        let w = unsafe { libc::access(cp.as_ptr(), libc::W_OK) == 0 };
        let acl_name = c"system.posix_acl_access";
        // SAFETY: `cp` and `acl_name` are valid NUL-terminated C strings; zero-length `getxattr(2)` queries size without writing.
        let acl_len =
            unsafe { libc::lgetxattr(cp.as_ptr(), acl_name.as_ptr(), std::ptr::null_mut(), 0) };
        (r, w, acl_len > 0)
    } else {
        (false, false, false)
    };

    let status = if readable && writable {
        AccessStatus::ReadWrite
    } else if readable {
        AccessStatus::ReadOnly
    } else {
        AccessStatus::RootOnlyNeedsUdev
    };

    DevicePermissions {
        mode_octal,
        has_posix_acl,
        readable,
        writable,
        status,
    }
}
