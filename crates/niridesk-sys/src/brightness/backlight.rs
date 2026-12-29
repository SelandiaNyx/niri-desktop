//! Display brightness backend discovery and blocking sysfs/`logind` hardware I/O.
//!
//! ## What This Module Owns
//! - Multi-backlight `/sys/class/backlight/*` discovery (selecting the highest positive
//!   `max_brightness` range without hardcoding vendor/device names).
//! - Connected DRM connector `/sys/class/drm/card*-*/ddc` (`i2c-N`) discovery with fallback to
//!   dynamic `/dev/i2c-*` bus enumeration via `ddcci`.
//! - Blocking brightness reads/writes ([`read_hardware_brightness_blocking`],
//!   [`write_hardware_brightness_blocking`]) including direct sysfs writes and unprivileged
//!   `zbus` `org.freedesktop.login1.Session.SetBrightness` fallback on `EACCES`.
//!
//! ## What This Module Does NOT Own
//! - Pure-Rust `/dev/i2c-*` VESA DDC/CI packet framing or ioctls (`ddcci.rs`).
//! - Lock-free `AtomicU8` caching or coalesced background worker scheduling (`controller.rs`).
//! - Shared public types (`types.rs`).
//!
//! ## Degradation & Safety Boundaries
//! - Absent backlights, missing `/dev/i2c-*` nodes, or unreadable sysfs/DRM entries degrade
//!   cleanly to `BrightnessBackend::Unavailable` / `BrightnessError::NoDisplayAvailable`.
//! - Sysfs writes clamp raw values to `>= 1` whenever `percent > 0` so panels never go black
//!   at `1%`; `logind` D-Bus calls enforce a 2 s timeout per step.

use std::env;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::ddcci;
use super::types::{BrightnessBackend, BrightnessError};

/// Kept for public API parity: returns `true` when the pure-Rust DDC/CI engine detects at least
/// one connected DRM `ddc` link or `/dev/i2c-<N>` bus node (zero external `ddcutil` checks).
pub fn ddcutil_cli_available() -> bool {
    detect_drm_ddc_bus(Path::new("/sys/class/drm")).is_some()
        || ddcci::has_any_i2c_dev_in(Path::new("/dev"))
}

/// Discover `/sys/class/backlight/*` first; when empty (desktop workstation), auto-discover
/// connected DRM connectors with `/sys/class/drm/card*-*/ddc` (`i2c-N`) symlinks or `/dev/i2c-*`
/// buses for direct pure-Rust DDC/CI control.
pub fn detect_brightness_backend() -> BrightnessBackend {
    if let Some(sysfs) = detect_sysfs_backlight(Path::new("/sys/class/backlight")) {
        return sysfs;
    }
    if let Some((output_name, i2c_bus)) = detect_drm_ddc_bus(Path::new("/sys/class/drm")) {
        return BrightnessBackend::DdcCi {
            output_name,
            i2c_bus: Some(i2c_bus),
        };
    }
    if ddcci::has_any_i2c_dev_in(Path::new("/dev")) {
        return BrightnessBackend::DdcCi {
            output_name: "External".into(),
            i2c_bus: None,
        };
    }
    BrightnessBackend::Unavailable
}

pub(super) fn detect_sysfs_backlight(backlight_root: &Path) -> Option<BrightnessBackend> {
    let entries = fs::read_dir(backlight_root).ok()?;
    let mut best: Option<(u64, String, PathBuf)> = None;

    for entry in entries.flatten().take(256) {
        let dir = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            continue;
        }
        let max_raw = crate::fs_safe::read_string_bounded_strict(
            &dir.join("max_brightness"),
            4 * 1024,
            false,
        )
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
        if max_raw == 0 {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|(prev_max, _, _)| max_raw > *prev_max)
        {
            best = Some((max_raw, name, dir));
        }
    }

    best.map(
        |(max_raw, device_name, sysfs_dir)| BrightnessBackend::SysfsBacklight {
            device_name,
            sysfs_dir,
            max_raw,
        },
    )
}

pub(super) fn detect_drm_ddc_bus(drm_root: &Path) -> Option<(String, i32)> {
    let entries = fs::read_dir(drm_root).ok()?;
    let mut candidates: Vec<(String, i32)> = Vec::new();

    for entry in entries.flatten().take(256) {
        let raw_name = entry.file_name().to_string_lossy().into_owned();
        // Match `card0-DP-1` / `card1-HDMI-A-1` connector entries without hardcoding names.
        let Some((_card, output_name)) = raw_name.split_once('-') else {
            continue;
        };
        let path = entry.path();
        let status =
            crate::fs_safe::read_string_bounded_strict(&path.join("status"), 4 * 1024, false)
                .unwrap_or_default();
        if status.trim() != "connected" {
            continue;
        }

        if let Ok(ddc_link) = fs::read_link(path.join("ddc"))
            && let Some(i2c_name) = ddc_link.file_name().and_then(|s| s.to_str())
            && let Some(bus_str) = i2c_name.strip_prefix("i2c-")
            && !bus_str.is_empty()
            && bus_str.bytes().all(|b| b.is_ascii_digit())
            && let Ok(bus_no) = bus_str.parse::<i32>()
        {
            candidates.push((output_name.to_string(), bus_no));
        }
    }

    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    candidates.into_iter().next()
}

/// Synchronously read current luminance (`0..=100%`) from `backend` (intended for blocking worker).
pub fn read_hardware_brightness_blocking(
    backend: &BrightnessBackend,
) -> Result<u8, BrightnessError> {
    match backend {
        BrightnessBackend::SysfsBacklight {
            sysfs_dir, max_raw, ..
        } => {
            if *max_raw == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "backlight max_brightness is 0",
                )
                .into());
            }
            let cur: u64 = crate::fs_safe::read_string_bounded_strict(
                &sysfs_dir.join("brightness"),
                4 * 1024,
                false,
            )?
            .trim()
            .parse()
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid backlight brightness value",
                )
            })?;
            let cur_clamped = cur.min(*max_raw);
            let pct = ((u128::from(cur_clamped) * 100 + u128::from(*max_raw) / 2)
                / u128::from(*max_raw))
            .min(100) as u8;
            Ok(pct)
        }
        BrightnessBackend::DdcCi { i2c_bus, .. } => ddcci::ddc_get_brightness_vcp10(*i2c_bus),
        BrightnessBackend::Unavailable => Err(BrightnessError::NoDisplayAvailable),
    }
}

async fn set_backlight_via_logind(device_name: &str, raw: u32) -> Result<(), BrightnessError> {
    let conn = tokio::time::timeout(Duration::from_secs(2), zbus::Connection::system())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "logind connect timed out"))?
        .map_err(|e| io::Error::other(e.to_string()))?;

    let mgr = tokio::time::timeout(
        Duration::from_secs(2),
        zbus::Proxy::new(
            &conn,
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        ),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "logind Manager proxy timed out"))?
    .map_err(|e| io::Error::other(e.to_string()))?;

    let session_path: zbus::OwnedObjectPath = if let Ok(sid) = env::var("XDG_SESSION_ID")
        && !sid.trim().is_empty()
        && let Ok(path) = tokio::time::timeout(
            Duration::from_secs(2),
            mgr.call::<_, _, zbus::OwnedObjectPath>("GetSession", &(sid.as_str(),)),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "logind GetSession timed out"))?
    {
        path
    } else {
        tokio::time::timeout(
            Duration::from_secs(2),
            mgr.call::<_, _, zbus::OwnedObjectPath>("GetSessionByPID", &(std::process::id(),)),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "logind GetSessionByPID timed out"))?
        .map_err(|e| io::Error::other(e.to_string()))?
    };

    let session = tokio::time::timeout(
        Duration::from_secs(2),
        zbus::Proxy::new(
            &conn,
            "org.freedesktop.login1",
            session_path.as_str(),
            "org.freedesktop.login1.Session",
        ),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "logind Session proxy timed out"))?
    .map_err(|e| io::Error::other(e.to_string()))?;

    tokio::time::timeout(
        Duration::from_secs(2),
        session.call::<_, _, ()>("SetBrightness", &("backlight", device_name, raw)),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "logind SetBrightness timed out"))?
    .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(())
}

fn write_backlight_via_logind_blocking(device_name: &str, raw: u32) -> Result<(), BrightnessError> {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.block_on(set_backlight_via_logind(device_name, raw))
    } else {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(set_backlight_via_logind(device_name, raw))
    }
}

fn write_backlight_attr(path: &Path, value: &str) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    file.write_all(value.as_bytes())
}

/// Synchronously write target luminance (`0..=100%`) to `backend` (intended for blocking worker).
pub fn write_hardware_brightness_blocking(
    backend: &BrightnessBackend,
    percent: u8,
) -> Result<(), BrightnessError> {
    let clamped = percent.min(100);
    match backend {
        BrightnessBackend::SysfsBacklight {
            device_name,
            sysfs_dir,
            max_raw,
        } => {
            if *max_raw == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "backlight max_brightness is 0",
                )
                .into());
            }
            // Keep >= 1 raw unit when percent > 0 so laptop panels don't go pitch black at 1%.
            let mut raw = ((u128::from(clamped) * u128::from(*max_raw) + 50) / 100)
                .min(u128::from(*max_raw)) as u64;
            if clamped > 0 && raw == 0 {
                raw = 1;
            }
            match write_backlight_attr(&sysfs_dir.join("brightness"), &raw.to_string()) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                    write_backlight_via_logind_blocking(
                        device_name,
                        raw.min(u32::MAX as u64) as u32,
                    )
                }
                Err(err) => Err(err.into()),
            }
        }
        BrightnessBackend::DdcCi { i2c_bus, .. } => {
            ddcci::ddc_set_brightness_vcp10(*i2c_bus, clamped)
        }
        BrightnessBackend::Unavailable => Err(BrightnessError::NoDisplayAvailable),
    }
}
