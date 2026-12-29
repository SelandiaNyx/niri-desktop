//! Read-only hardware security probes (TPM 2.0, HID FIDO2 `0xF1D0`, `/dev/uhid`, `fprintd`)
//! and `org.freedesktop.secrets` D-Bus master-key wrapper.
//!
//! - **What this file owns**:
//!   - [`MasterKeyBackend`], [`FidoHidDeviceInfo`], [`PasskeySecurityStatus`].
//!   - `posture` separates passive service discovery from explicit inspection.
//!     Only the existing key store/load functions can open a secret session.
//!   - Dynamic, non-destructive probes accepting injectable roots (`*_in`) for unit tests.
//!   - Secret Service (`org.freedesktop.secrets`) master-key store/load (`application = "niridesk-passkey"`).
//! - **Explicitly does NOT own**: Opening `/dev/hidraw*` for writes, TPM NV writes, or browser keyrings.
//! - **Safety & degradation invariants**: Missing TPM2, `uhid`, `fprintd`, or keyring always
//!   degrades cleanly without errors or panics.

use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zbus::{Connection, OwnedObjectPath, OwnedVariant as OwnedValue, Proxy, Variant as Value};

use super::PasskeyError;
use super::crypto::SensitiveBytes;

mod posture;
pub use posture::*;

const MAX_HID_DESC_BYTES: u64 = 4_096;
const SECRET_SERVICE_TIMEOUT: Duration = Duration::from_millis(800);
const SECRET_APP_TAG: &str = "niridesk-passkey";
const SECRET_LABEL: &str = "NiriDesk Passkey Vault Master Key";

/// Protection backend recorded in the passkey vault envelope header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MasterKeyBackend {
    Tpm2,
    SecretService,
    Argon2idPassphrase,
}

/// Discovered USB/Bluetooth FIDO2 security key exposing HID Usage Page `0xF1D0`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FidoHidDeviceInfo {
    pub hidraw_name: String,
    pub product_name: String,
    pub vendor_id: u16,
    pub product_id: u16,
}

fn check_rw_access(path: &Path) -> bool {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_char_device()) {
        return false;
    }
    let Ok(cpath) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `cpath` is a valid NUL-terminated path passed to read-only `access(2)`.
    let rc = unsafe { libc::access(cpath.as_ptr(), libc::R_OK | libc::W_OK) };
    rc == 0
}

/// Probe TPM 2.0 presence via sysfs and read/write device accessibility.
pub fn probe_tpm2_in(sys_tpm_root: &Path, dev_tpmrm0: &Path, dev_tpm0: &Path) -> (bool, bool) {
    find_tpm2(sys_tpm_root, |_| {
        check_rw_access(dev_tpmrm0) || check_rw_access(dev_tpm0)
    })
}

/// Associate a TPM version with its own device nodes. Multi-TPM systems
/// can expose a 1.x chip at index zero and a 2.x chip at a later index.
fn find_tpm2(sys_root: &Path, has_access: impl Fn(u32) -> bool) -> (bool, bool) {
    let mut present = false;
    if let Ok(entries) = fs::read_dir(sys_root) {
        for entry in entries.take(256).flatten() {
            let Some(index) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix("tpm"))
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            let version = entry.path().join("tpm_version_major");
            if crate::fs_safe::read_string_bounded_strict(&version, 4 * 1024, false)
                .is_ok_and(|s| s.trim() == "2")
            {
                present = true;
                if has_access(index) {
                    return (true, true);
                }
            }
        }
    }
    (present, false)
}

/// Probe `/dev/uhid` existence and read/write accessibility.
pub fn probe_uhid_access(dev_uhid: &Path) -> (bool, bool) {
    if !dev_uhid.exists() {
        return (false, false);
    }
    (true, check_rw_access(dev_uhid))
}

/// Parse an HID report descriptor strictly looking for Global Usage Page `0xF1D0` (FIDO Alliance).
pub fn descriptor_has_fido_usage_page(desc: &[u8]) -> bool {
    let mut i = 0;
    while i < desc.len() {
        let prefix = desc[i];
        if prefix == 0xFE {
            // Long item: [0xFE, data_size, tag, data...]
            let Some(&data_size) = desc.get(i + 1) else {
                break;
            };
            i = i.saturating_add(3 + usize::from(data_size));
            continue;
        }
        let size = match prefix & 0x03 {
            0 => 0,
            1 => 1,
            2 => 2,
            _ => 4,
        };
        let item_type = (prefix >> 2) & 0x03;
        let tag = (prefix >> 4) & 0x0F;
        if item_type == 1
            && tag == 0
            && size == 2
            && let Some(payload) = desc.get(i + 1..i + 3)
            && u16::from_le_bytes([payload[0], payload[1]]) == 0xF1D0
        {
            return true;
        }
        i = i.saturating_add(1 + size);
    }
    false
}

fn parse_hid_uevent(uevent: &str) -> (String, u16, u16) {
    let mut name = String::new();
    let mut vid = 0_u16;
    let mut pid = 0_u16;
    for line in uevent.lines() {
        if let Some(v) = line.strip_prefix("HID_NAME=") {
            name = super::sanitize_label_text(v, 128);
        } else if let Some(v) = line.strip_prefix("HID_ID=") {
            // Format: BUS:VVVVVVVV:PPPPPPPP
            let mut parts = v.trim().split(':');
            let _bus = parts.next();
            if let Some(vs) = parts.next() {
                vid = u16::from_str_radix(vs.trim_start_matches('0'), 16)
                    .or_else(|_| u16::from_str_radix(vs, 16))
                    .unwrap_or(0);
            }
            if let Some(ps) = parts.next() {
                pid = u16::from_str_radix(ps.trim_start_matches('0'), 16)
                    .or_else(|_| u16::from_str_radix(ps, 16))
                    .unwrap_or(0);
            }
        }
    }
    (name, vid, pid)
}

/// Strictly read-only scan of `/sys/class/hidraw` for FIDO2 (`0xF1D0`) devices (never opens `/dev/hidraw*`).
pub fn scan_fido_hid_devices_in(sys_hidraw_root: &Path) -> Vec<FidoHidDeviceInfo> {
    inspect_fido_in(sys_hidraw_root).0
}

// Inventory can retain partial results. A numeric posture tile, however,
// must distinguish an incomplete scan from zero devices.
fn inspect_fido_in(sys_hidraw_root: &Path) -> (Vec<FidoHidDeviceInfo>, bool) {
    let Ok(entries) = fs::read_dir(sys_hidraw_root) else {
        return (Vec::new(), false);
    };
    let mut out = Vec::new();
    let mut complete = true;
    for (index, entry) in entries.take(257).enumerate() {
        if index == 256 {
            complete = false;
            break;
        }
        let Ok(entry) = entry else {
            complete = false;
            continue;
        };
        let hidraw_name = super::sanitize_label_text(&entry.file_name().to_string_lossy(), 64);
        if !hidraw_name
            .strip_prefix("hidraw")
            .is_some_and(|n| n.parse::<u32>().is_ok())
        {
            complete = false;
            continue;
        }
        let dev_dir = entry.path().join("device");
        let desc_path = dev_dir.join("report_descriptor");
        let Ok(file) = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(desc_path)
        else {
            complete = false;
            continue;
        };
        let mut desc = Vec::new();
        if !file.metadata().is_ok_and(|metadata| metadata.is_file())
            || file
                .take(MAX_HID_DESC_BYTES + 1)
                .read_to_end(&mut desc)
                .is_err()
            || desc.is_empty()
            || desc.len() as u64 > MAX_HID_DESC_BYTES
        {
            complete = false;
            continue;
        }
        if !descriptor_has_fido_usage_page(&desc) {
            continue;
        }
        let uevent =
            crate::fs_safe::read_string_bounded_strict(&dev_dir.join("uevent"), 64 * 1024, false)
                .unwrap_or_default();
        let (mut product_name, vendor_id, product_id) = parse_hid_uevent(&uevent);
        if product_name.is_empty() {
            product_name = hidraw_name.clone();
        }
        out.push(FidoHidDeviceInfo {
            hidraw_name,
            product_name,
            vendor_id,
            product_id,
        });
    }
    out.sort_by(|a, b| a.hidraw_name.cmp(&b.hidraw_name));
    (out, complete)
}

async fn open_secret_service() -> Result<(Connection, OwnedObjectPath, OwnedObjectPath), PasskeyError> {
    let conn = tokio::time::timeout(SECRET_SERVICE_TIMEOUT, Connection::session())
        .await
        .map_err(|_| PasskeyError::KeyringUnavailable("D-Bus connect timed out".into()))?
        .map_err(|e| PasskeyError::KeyringUnavailable(e.to_string()))?;
    let svc = tokio::time::timeout(
        SECRET_SERVICE_TIMEOUT,
        Proxy::new(
            &conn,
            "org.freedesktop.secrets",
            "/org/freedesktop/secrets",
            "org.freedesktop.Secret.Service",
        ),
    )
    .await
    .map_err(|_| PasskeyError::KeyringUnavailable("Service proxy timed out".into()))?
    .map_err(|e| PasskeyError::KeyringUnavailable(e.to_string()))?;
    let (_out_param, session_path): (OwnedValue, OwnedObjectPath) = tokio::time::timeout(
        SECRET_SERVICE_TIMEOUT,
        svc.call("OpenSession", &("plain", Value::from(""))),
    )
    .await
    .map_err(|_| PasskeyError::KeyringUnavailable("OpenSession timed out".into()))?
    .map_err(|e| PasskeyError::KeyringUnavailable(e.to_string()))?;
    let col_path: OwnedObjectPath = tokio::time::timeout(
        SECRET_SERVICE_TIMEOUT,
        svc.call("ReadAlias", &("default",)),
    )
    .await
    .map_err(|_| PasskeyError::KeyringUnavailable("ReadAlias timed out".into()))?
    .map_err(|e| PasskeyError::KeyringUnavailable(e.to_string()))?;
    if col_path.as_str() == "/" {
        return Err(PasskeyError::KeyringUnavailable("no default collection".into()));
    }
    let col = tokio::time::timeout(
        SECRET_SERVICE_TIMEOUT,
        Proxy::new(
            &conn,
            "org.freedesktop.secrets",
            col_path.as_str(),
            "org.freedesktop.Secret.Collection",
        ),
    )
    .await
    .map_err(|_| PasskeyError::KeyringUnavailable("Collection proxy timed out".into()))?
    .map_err(|e| PasskeyError::KeyringUnavailable(e.to_string()))?;
    let locked = tokio::time::timeout(SECRET_SERVICE_TIMEOUT, col.get_property::<bool>("Locked"))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(true);
    if locked {
        return Err(PasskeyError::KeyringLocked);
    }
    Ok((conn, session_path, col_path))
}

/// Store the base64-encoded vault master key in the unlocked session Secret Service keyring.
pub async fn store_master_key_secret_service(key_b64: &str) -> Result<(), PasskeyError> {
    let (conn, session_path, col_path) = open_secret_service().await?;
    let col = tokio::time::timeout(
        SECRET_SERVICE_TIMEOUT,
        Proxy::new(
            &conn,
            "org.freedesktop.secrets",
            col_path.as_str(),
            "org.freedesktop.Secret.Collection",
        ),
    )
    .await
    .map_err(|_| PasskeyError::KeyringUnavailable("Collection proxy timed out".into()))?
    .map_err(|e| PasskeyError::KeyringUnavailable(e.to_string()))?;
    let mut attrs: HashMap<&str, &str> = HashMap::new();
    attrs.insert("application", SECRET_APP_TAG);
    let mut props: HashMap<&str, Value<'_>> = HashMap::new();
    props.insert("org.freedesktop.Secret.Item.Label", Value::from(SECRET_LABEL));
    props.insert("org.freedesktop.Secret.Item.Attributes", Value::from(attrs));
    let secret = (
        session_path,
        Vec::<u8>::new(),
        key_b64.as_bytes().to_vec(),
        "text/plain",
    );
    let (_item, _prompt): (OwnedObjectPath, OwnedObjectPath) = tokio::time::timeout(
        SECRET_SERVICE_TIMEOUT,
        col.call("CreateItem", &(props, secret, true)),
    )
    .await
    .map_err(|_| PasskeyError::KeyringUnavailable("CreateItem timed out".into()))?
    .map_err(|e| PasskeyError::KeyringUnavailable(e.to_string()))?;
    Ok(())
}

/// Load the base64-encoded vault master key from the unlocked session Secret Service keyring.
pub async fn load_master_key_secret_service() -> Result<Option<SensitiveBytes>, PasskeyError> {
    let (conn, session_path, _col_path) = open_secret_service().await?;
    let svc = tokio::time::timeout(
        SECRET_SERVICE_TIMEOUT,
        Proxy::new(
            &conn,
            "org.freedesktop.secrets",
            "/org/freedesktop/secrets",
            "org.freedesktop.Secret.Service",
        ),
    )
    .await
    .map_err(|_| PasskeyError::KeyringUnavailable("Service proxy timed out".into()))?
    .map_err(|e| PasskeyError::KeyringUnavailable(e.to_string()))?;
    let mut attrs: HashMap<&str, &str> = HashMap::new();
    attrs.insert("application", SECRET_APP_TAG);
    let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = tokio::time::timeout(
        SECRET_SERVICE_TIMEOUT,
        svc.call("SearchItems", &(attrs,)),
    )
    .await
    .map_err(|_| PasskeyError::KeyringUnavailable("SearchItems timed out".into()))?
    .map_err(|e| PasskeyError::KeyringUnavailable(e.to_string()))?;
    let Some(item_path) = unlocked.first() else {
        if !locked.is_empty() {
            return Err(PasskeyError::KeyringLocked);
        }
        return Ok(None);
    };
    let item = tokio::time::timeout(
        SECRET_SERVICE_TIMEOUT,
        Proxy::new(
            &conn,
            "org.freedesktop.secrets",
            item_path.as_str(),
            "org.freedesktop.Secret.Item",
        ),
    )
    .await
    .map_err(|_| PasskeyError::KeyringUnavailable("Item proxy timed out".into()))?
    .map_err(|e| PasskeyError::KeyringUnavailable(e.to_string()))?;
    let (_sess, _params, value, _ct): (OwnedObjectPath, Vec<u8>, Vec<u8>, String) =
        tokio::time::timeout(SECRET_SERVICE_TIMEOUT, item.call("GetSecret", &(session_path,)))
            .await
            .map_err(|_| PasskeyError::KeyringUnavailable("GetSecret timed out".into()))?
            .map_err(|e| PasskeyError::KeyringUnavailable(e.to_string()))?;
    Ok(Some(SensitiveBytes::new(value)))
}
