//! Pure-Rust DMA-BUF `dev_t` decoder and `D3cold`-safe DRM render-node resolver.
//!
//! # Responsibilities
//! - Parses Wayland `zwp_linux_dmabuf_feedback_v1::Event::MainDevice` (`dev_t`) byte arrays
//!   safely across both 64-bit (`8`-byte) and 32-bit (`4`-byte) native layouts.
//! - Resolves a compositor-advertised `dev_t` to its corresponding `/dev/dri/renderD*` node
//!   (including mapping a primary `/dev/dri/cardN` node to its sibling render node).
//! - Inspects `/proc/<pid>/fd` symlinks to detect open DRM device descriptors during
//!   self-tests and power-state audits.
//!
//! # Non-Responsibilities
//! - Does NOT open `/dev/dri/*` character devices, issue DRM/KMS ioctls, or initialize
//!   EGL / GBM / Vulkan contexts.
//! - Does NOT hardcode any PCI bus address, GPU vendor, or kernel driver name.
//!
//! # Critical `D3cold` & Rule 1 Invariants
//! - **Never wakes sleeping dGPUs**: resolution relies strictly on `stat()` (`std::fs::metadata`)
//!   and read-only sysfs symlink/file lookups (`dev`, `device/driver`, `device/power/runtime_status`).
//!   Opening `/dev/dri/renderD*` or `/dev/dri/card*` with `open()` can resume a runtime-suspended
//!   hybrid dGPU out of `D3cold`; this module guarantees zero `open()` calls on device nodes.
//! - **Zero hardware hardcoding**: works identically across Intel (`xe`/`i915`), AMD (`amdgpu`),
//!   NVIDIA (`nvidia`/`nouveau`), single-GPU, multi-GPU hybrid, and virtualized DRM setups.

use std::path::{Path, PathBuf};

/// Resolved DRM render-node metadata gathered strictly via `stat()` and read-only sysfs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrmRenderNodeInfo {
    /// Raw Linux `dev_t` identifier for the resolved render node.
    pub dev_t: u64,
    /// DRM device major number (typically `226` on Linux).
    pub major: u32,
    /// DRM device minor number (typically `128+` for render nodes).
    pub minor: u32,
    /// Filesystem path to the resolved render node (e.g. `/dev/dri/renderD128`).
    pub render_node_path: PathBuf,
    /// Sibling primary card node name if discoverable via sysfs (e.g. `card0` / `card1`).
    pub card_name: Option<String>,
    /// Bound kernel DRM driver basename from sysfs `device/driver` symlink (e.g. `xe`, `amdgpu`).
    pub driver: Option<String>,
    /// Runtime PM status from sysfs `device/power/runtime_status` (e.g. `active`, `suspended`).
    pub runtime_status: Option<String>,
}

/// Decode a Wayland `zwp_linux_dmabuf_feedback_v1::Event::MainDevice` `dev_t` payload.
///
/// Accepts 8-byte (64-bit native `dev_t`) and 4-byte (32-bit native `dev_t`) arrays; returns
/// `None` for empty, truncated, or oversized payloads without panicking.
pub fn decode_dmabuf_dev_t(bytes: &[u8]) -> Option<u64> {
    match bytes.len() {
        8 => Some(u64::from_ne_bytes(bytes.try_into().ok()?)),
        4 => Some(u64::from(u32::from_ne_bytes(bytes.try_into().ok()?))),
        _ => None,
    }
}

/// Encode a `dev_t` value as an 8-byte little-endian payload (for protocol fixtures & tests).
pub const fn encode_dev_t_le(dev_t: u64) -> [u8; 8] {
    dev_t.to_le_bytes()
}

/// Resolve a compositor-reported `dev_t` against `/dev/dri` and `/sys/class/drm` without opening
/// any DRM device node (`D3cold`-safe).
pub fn resolve_render_node_for_dev_t(dev_t: u64) -> Option<DrmRenderNodeInfo> {
    resolve_render_node_in_dir(dev_t, Path::new("/dev/dri"), Path::new("/sys/class/drm"))
}

/// Testable resolver operating against caller-supplied `dri_dir` and `sys_drm_dir`.
///
/// Strictly avoids `open()` on any file inside `dri_dir` (uses only `std::fs::metadata` /
/// `read_dir`) and reads metadata from sysfs files (`dev`, `device/driver`,
/// `device/power/runtime_status`, `device/drm/*`).
pub fn resolve_render_node_in_dir(
    dev_t: u64,
    dri_dir: &Path,
    sys_drm_dir: &Path,
) -> Option<DrmRenderNodeInfo> {
    let target_major = libc::major(dev_t);
    let target_minor = libc::minor(dev_t);

    let matched_name = find_matching_drm_name_in_dri_dir(dev_t, dri_dir)
        .or_else(|| find_matching_drm_name_in_sysfs(target_major, target_minor, sys_drm_dir))?;

    let (render_name, card_name, is_direct_render_match) = if is_render_node_name(&matched_name) {
        let sibling_card =
            find_sibling_drm_node(&sys_drm_dir.join(&matched_name).join("device/drm"), true);
        (matched_name, sibling_card, true)
    } else if is_card_node_name(&matched_name) {
        // Primary card node -> map cleanly to its sibling renderD* node on the same PCI device.
        let sibling_render =
            find_sibling_drm_node(&sys_drm_dir.join(&matched_name).join("device/drm"), false)?;
        (sibling_render, Some(matched_name), false)
    } else {
        return None;
    };

    let render_node_path = dri_dir.join(&render_name);
    let (final_dev_t, final_major, final_minor) = if is_direct_render_match {
        (dev_t, target_major, target_minor)
    } else {
        resolve_node_dev_t(&render_node_path, &sys_drm_dir.join(&render_name))?
    };

    let dev_dir = sys_drm_dir.join(&render_name).join("device");
    let mut driver = read_driver_basename(&dev_dir.join("driver"));
    let mut runtime_status = read_trimmed_non_empty(&dev_dir.join("power/runtime_status"));

    // Only consult host `/sys/dev/char` when running against real `/sys/class/drm` so temp-dir
    // unit tests remain strictly isolated from host GPU state.
    if sys_drm_dir == Path::new("/sys/class/drm")
        && (driver.is_none() || runtime_status.is_none())
    {
        let char_dev_dir =
            PathBuf::from(format!("/sys/dev/char/{final_major}:{final_minor}/device"));
        if driver.is_none() {
            driver = read_driver_basename(&char_dev_dir.join("driver"));
        }
        if runtime_status.is_none() {
            runtime_status = read_trimmed_non_empty(&char_dev_dir.join("power/runtime_status"));
        }
    }

    Some(DrmRenderNodeInfo {
        dev_t: final_dev_t,
        major: final_major,
        minor: final_minor,
        render_node_path,
        card_name,
        driver,
        runtime_status,
    })
}

/// Scan a `/proc/<pid>/fd`-style directory using `readlink` and return all open DRM descriptors
/// pointing to `/dev/dri/renderD*` or `/dev/dri/card*`, sorted by FD number ascending.
pub fn parse_open_drm_render_fds(proc_fd_dir: &Path) -> Vec<(i32, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(proc_fd_dir) else {
        return Vec::new();
    };
    let mut results = Vec::new();
    for entry in entries.flatten() {
        let Some(fd) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
            .filter(|&fd| fd >= 0)
        else {
            continue;
        };
        let Ok(target) = std::fs::read_link(entry.path()) else {
            continue;
        };
        let target_str = target.to_string_lossy();
        if target_str.starts_with("/dev/dri/renderD") || target_str.starts_with("/dev/dri/card") {
            results.push((fd, target));
        }
    }
    results.sort_by_key(|(fd, _)| *fd);
    results
}

fn is_render_node_name(name: &str) -> bool {
    name.strip_prefix("renderD")
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn is_card_node_name(name: &str) -> bool {
    name.strip_prefix("card")
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn find_matching_drm_name_in_dri_dir(dev_t: u64, dri_dir: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;

    let entries = std::fs::read_dir(dri_dir).ok()?;
    let mut card_match = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_render_node_name(&name) && !is_card_node_name(&name) {
            continue;
        }
        // `stat()` only — NEVER `open()` a `/dev/dri/*` node or we may wake a D3cold GPU!
        let Ok(meta) = std::fs::metadata(entry.path()) else {
            continue;
        };
        if meta.rdev() == dev_t {
            if is_render_node_name(&name) {
                return Some(name);
            }
            card_match = Some(name);
        }
    }
    card_match
}

fn find_matching_drm_name_in_sysfs(
    target_major: u32,
    target_minor: u32,
    sys_drm_dir: &Path,
) -> Option<String> {
    let entries = std::fs::read_dir(sys_drm_dir).ok()?;
    let mut card_match = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_render_node_name(&name) && !is_card_node_name(&name) {
            continue;
        }
        if parse_sysfs_dev_file(&entry.path().join("dev")) == Some((target_major, target_minor)) {
            if is_render_node_name(&name) {
                return Some(name);
            }
            card_match = Some(name);
        }
    }
    card_match
}

fn resolve_node_dev_t(node_path: &Path, sysfs_node_dir: &Path) -> Option<(u64, u32, u32)> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    if let Ok(meta) = std::fs::metadata(node_path)
        && meta.file_type().is_char_device()
    {
        let dev_t = meta.rdev();
        return Some((dev_t, libc::major(dev_t), libc::minor(dev_t)));
    }
    let (major, minor) = parse_sysfs_dev_file(&sysfs_node_dir.join("dev"))?;
    Some((libc::makedev(major, minor), major, minor))
}

fn find_sibling_drm_node(device_drm_dir: &Path, want_card: bool) -> Option<String> {
    let entries = std::fs::read_dir(device_drm_dir).ok()?;
    let mut matches: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            if want_card {
                is_card_node_name(name)
            } else {
                is_render_node_name(name)
            }
        })
        .collect();
    matches.sort();
    matches.into_iter().next()
}

fn read_sysfs_bounded(path: &Path, max_bytes: u64) -> Option<String> {
    use std::io::Read;
    // Do not set `O_NOFOLLOW` on `/sys/*` paths; skip pre-read `st_size` checks since sysfs reports 4096.
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(64);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn parse_sysfs_dev_file(path: &Path) -> Option<(u32, u32)> {
    let text = read_sysfs_bounded(path, 4 * 1024)?;
    let (maj_str, min_str) = text.trim().split_once(':')?;
    Some((maj_str.parse::<u32>().ok()?, min_str.parse::<u32>().ok()?))
}

fn read_driver_basename(driver_symlink: &Path) -> Option<String> {
    let target = std::fs::read_link(driver_symlink).ok()?;
    target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

fn read_trimmed_non_empty(path: &Path) -> Option<String> {
    let text = read_sysfs_bounded(path, 4 * 1024)?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-dmabuf-test-{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn linux_makedev(major: u32, minor: u32) -> u64 {
        libc::makedev(major, minor)
    }

    #[test]
    fn decode_dmabuf_dev_t_handles_8b_4b_and_invalid_lengths() {
        let dev64 = linux_makedev(226, 128);
        assert_eq!(decode_dmabuf_dev_t(&encode_dev_t_le(dev64)), Some(dev64));
        assert_eq!(decode_dmabuf_dev_t(&dev64.to_ne_bytes()), Some(dev64));

        let dev32: u32 = 0x0000_E280;
        assert_eq!(
            decode_dmabuf_dev_t(&dev32.to_ne_bytes()),
            Some(u64::from(dev32))
        );

        assert_eq!(decode_dmabuf_dev_t(&[]), None);
        assert_eq!(decode_dmabuf_dev_t(&[1, 2, 3]), None);
        assert_eq!(decode_dmabuf_dev_t(&[0; 5]), None);
        assert_eq!(decode_dmabuf_dev_t(&[0; 7]), None);
        assert_eq!(decode_dmabuf_dev_t(&[0; 9]), None);
        assert_eq!(decode_dmabuf_dev_t(&[0; 16]), None);
    }

    #[test]
    fn resolve_render_node_in_dir_resolves_render_and_maps_card_to_sibling_render_node() {
        let root = make_temp_dir("sysfs-map");
        let dri_dir = root.join("dev-dri");
        let sys_drm = root.join("sys-class-drm");
        let pci_dev = root.join("pci-0000-03-00.0");
        let driver_target = root.join("drivers/amdgpu");
        fs::create_dir_all(&dri_dir).unwrap();
        fs::create_dir_all(pci_dev.join("drm/renderD129")).unwrap();
        fs::create_dir_all(pci_dev.join("drm/card1")).unwrap();
        fs::create_dir_all(pci_dev.join("power")).unwrap();
        fs::create_dir_all(&driver_target).unwrap();

        fs::write(pci_dev.join("power/runtime_status"), "suspended\n").unwrap();
        symlink(&driver_target, pci_dev.join("driver")).unwrap();

        // Set up sysfs class/drm entries pointing to the fake PCI device.
        let sys_card = sys_drm.join("card1");
        let sys_render = sys_drm.join("renderD129");
        fs::create_dir_all(&sys_card).unwrap();
        fs::create_dir_all(&sys_render).unwrap();
        fs::write(sys_card.join("dev"), "226:1\n").unwrap();
        fs::write(sys_render.join("dev"), "226:129\n").unwrap();
        symlink(&pci_dev, sys_card.join("device")).unwrap();
        symlink(&pci_dev, sys_render.join("device")).unwrap();

        // Direct renderD129 dev_t lookup.
        let render_dev_t = linux_makedev(226, 129);
        let from_render =
            resolve_render_node_in_dir(render_dev_t, &dri_dir, &sys_drm).expect("renderD129");
        assert_eq!(from_render.dev_t, render_dev_t);
        assert_eq!(from_render.major, 226);
        assert_eq!(from_render.minor, 129);
        assert_eq!(from_render.render_node_path, dri_dir.join("renderD129"));
        assert_eq!(from_render.card_name.as_deref(), Some("card1"));
        assert_eq!(from_render.driver.as_deref(), Some("amdgpu"));
        assert_eq!(from_render.runtime_status.as_deref(), Some("suspended"));

        // Primary card1 dev_t lookup must map cleanly to sibling renderD129!
        let card_dev_t = linux_makedev(226, 1);
        let from_card =
            resolve_render_node_in_dir(card_dev_t, &dri_dir, &sys_drm).expect("card1->renderD129");
        assert_eq!(from_card, from_render);

        // Unknown dev_t returns None gracefully.
        assert_eq!(
            resolve_render_node_in_dir(linux_makedev(226, 250), &dri_dir, &sys_drm),
            None
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parse_open_drm_render_fds_filters_and_sorts_descriptors() {
        let fd_dir = make_temp_dir("proc-fd");
        symlink("/dev/dri/renderD128", fd_dir.join("14")).unwrap();
        symlink("/dev/dri/card0", fd_dir.join("7")).unwrap();
        symlink("/dev/null", fd_dir.join("0")).unwrap();
        symlink("socket:[12345]", fd_dir.join("3")).unwrap();
        symlink("/dev/dri/renderD129 (deleted)", fd_dir.join("9")).unwrap();
        fs::write(fd_dir.join("not-an-fd"), "").unwrap();

        let found = parse_open_drm_render_fds(&fd_dir);
        assert_eq!(
            found,
            vec![
                (7, PathBuf::from("/dev/dri/card0")),
                (9, PathBuf::from("/dev/dri/renderD129 (deleted)")),
                (14, PathBuf::from("/dev/dri/renderD128")),
            ]
        );

        let _ = fs::remove_dir_all(&fd_dir);
    }

    #[test]
    fn live_host_read_only_render_node_smoke_test() {
        use std::os::unix::fs::MetadataExt;

        let dri_dir = Path::new("/dev/dri");
        let Ok(entries) = fs::read_dir(dri_dir) else {
            return;
        };
        let Some(first_render_dev_t) = entries.flatten().find_map(|entry| {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("renderD") {
                fs::metadata(entry.path()).ok().map(|m| m.rdev())
            } else {
                None
            }
        }) else {
            return;
        };

        let info = resolve_render_node_for_dev_t(first_render_dev_t)
            .expect("live renderD node should resolve via stat()+sysfs");
        assert_eq!(info.dev_t, first_render_dev_t);
        assert_eq!(info.render_node_path.parent(), Some(Path::new("/dev/dri")));
        assert!(
            info.render_node_path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("renderD"))
        );
    }
}
