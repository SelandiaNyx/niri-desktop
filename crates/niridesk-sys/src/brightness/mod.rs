//! Universal pure-Rust display brightness engine (`BrightnessController`, `BrightnessBackend`)
//! for internal laptop backlights (`/sys/class/backlight/*` + unprivileged `org.freedesktop.login1`
//! `SetBrightness` fallback) and external DDC/CI monitors (direct `/dev/i2c-*` VESA MCCS ioctls,
//! zero `ddcutil` CLI or `libddcutil.so.*` dependency).
//!
//! ## What This Module Owns
//! - Hardware discovery: `/sys/class/backlight/*` first (L1), then connected
//!   `/sys/class/drm/card*-*/ddc` (`i2c-N`) links or dynamic `/dev/i2c-*` enumeration (L2).
//! - Direct sysfs writes with automatic `zbus` `org.freedesktop.login1.Session.SetBrightness`
//!   fallback on `EACCES`.
//! - Pure-Rust `/dev/i2c-<N>` DDC/CI VCP `0x10` read/write delegated to [`ddcci`].
//! - Lock-free `<1ms` (`AtomicU8`) state cache and single-slot coalesced background writer
//!   (`BrightnessController`) so rapid 160Hz slider drags and media keys never stall the UI thread.
//!
//! ## What This Module Does NOT Own
//! - Niri display layout configuration (`niri.rs`) or hardware gamma/night-light LUTs (`niridesk-wayland`).
//!
//! ## Degradation & Safety Boundaries
//! - Absent backlights, missing `/dev/i2c-*` nodes, or unreadable I2C permissions cleanly degrade to
//!   `BrightnessBackend::Unavailable` / `BrightnessError::NoDisplayAvailable` without panicking.
//! - Laptop sysfs writes clamp raw values to `>= 1` whenever `percent > 0` so panels never go black
//!   at `1%`.

mod ddcci;

#[cfg(test)]
mod tests;

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI16, AtomicU8, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::watch;

pub use ddcci::{
    DDC_CI_SLAVE_ADDR, encode_vcp_get_request, encode_vcp_set_request,
    enumerate_i2c_bus_numbers_in, has_any_i2c_dev_in, parse_vcp_get_reply,
};

/// VESA MCCS VCP feature opcode `0x10` (Luminance / Brightness).
pub const VCP_FEATURE_LUMINANCE: u8 = 0x10;

#[derive(Debug, Error)]
pub enum BrightnessError {
    #[error("no backlight or DDC/CI display available")]
    NoDisplayAvailable,

    #[error("sysfs backlight I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("DDC/CI I2C error ({status}) on {target}")]
    Ddc { status: i32, target: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrightnessBackend {
    SysfsBacklight {
        device_name: String,
        sysfs_dir: PathBuf,
        max_raw: u64,
    },
    DdcCi {
        output_name: String,
        i2c_bus: Option<i32>,
    },
    Unavailable,
}

impl BrightnessBackend {
    pub fn output_name(&self) -> Option<&str> {
        match self {
            Self::SysfsBacklight { device_name, .. } => Some(device_name.as_str()),
            Self::DdcCi { output_name, .. } => Some(output_name.as_str()),
            Self::Unavailable => None,
        }
    }
}

/// Kept for public API parity: returns `true` when the pure-Rust DDC/CI engine detects at least
/// one connected DRM `ddc` link or `/dev/i2c-<N>` bus node (zero external `ddcutil` checks).
pub fn ddcutil_cli_available() -> bool {
    detect_drm_ddc_bus(Path::new("/sys/class/drm")).is_some()
        || has_any_i2c_dev_in(Path::new("/dev"))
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
    if has_any_i2c_dev_in(Path::new("/dev")) {
        return BrightnessBackend::DdcCi {
            output_name: "External".into(),
            i2c_bus: None,
        };
    }
    BrightnessBackend::Unavailable
}

fn detect_sysfs_backlight(backlight_root: &Path) -> Option<BrightnessBackend> {
    let entries = fs::read_dir(backlight_root).ok()?;
    let mut best: Option<(u64, String, PathBuf)> = None;

    for entry in entries.flatten() {
        let dir = entry.path();
        let max_raw = fs::read_to_string(dir.join("max_brightness"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        if max_raw == 0 {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if best.as_ref().is_none_or(|(prev_max, _, _)| max_raw > *prev_max) {
            best = Some((max_raw, name, dir));
        }
    }

    best.map(|(max_raw, device_name, sysfs_dir)| BrightnessBackend::SysfsBacklight {
        device_name,
        sysfs_dir,
        max_raw,
    })
}

fn detect_drm_ddc_bus(drm_root: &Path) -> Option<(String, i32)> {
    let entries = fs::read_dir(drm_root).ok()?;
    let mut candidates: Vec<(String, i32)> = Vec::new();

    for entry in entries.flatten() {
        let raw_name = entry.file_name().to_string_lossy().into_owned();
        // Match `card0-DP-1` / `card1-HDMI-A-1` connector entries without hardcoding names.
        let Some((_card, output_name)) = raw_name.split_once('-') else {
            continue;
        };
        let path = entry.path();
        let status = fs::read_to_string(path.join("status")).unwrap_or_default();
        if status.trim() != "connected" {
            continue;
        }

        if let Ok(ddc_link) = fs::read_link(path.join("ddc"))
            && let Some(i2c_name) = ddc_link.file_name().and_then(|s| s.to_str())
            && let Some(bus_str) = i2c_name.strip_prefix("i2c-")
            && let Ok(bus_no) = bus_str.parse::<i32>()
        {
            candidates.push((output_name.to_string(), bus_no));
        }
    }

    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    candidates.into_iter().next()
}

/// Synchronously read current luminance (`0..=100%`) from `backend` (intended for blocking worker).
pub fn read_hardware_brightness_blocking(backend: &BrightnessBackend) -> Result<u8, BrightnessError> {
    match backend {
        BrightnessBackend::SysfsBacklight {
            sysfs_dir, max_raw, ..
        } => {
            let cur: u64 = fs::read_to_string(sysfs_dir.join("brightness"))?
                .trim()
                .parse()
                .unwrap_or(*max_raw);
            let pct = ((cur.saturating_mul(100) + (*max_raw / 2)) / (*max_raw).max(1)).min(100);
            Ok(pct as u8)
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

    let mgr = zbus::Proxy::new(
        &conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await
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

    let session = zbus::Proxy::new(
        &conn,
        "org.freedesktop.login1",
        session_path.as_str(),
        "org.freedesktop.login1.Session",
    )
    .await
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
            // Keep >= 1 raw unit when percent > 0 so laptop panels don't go pitch black at 1%.
            let mut raw = (u64::from(clamped) * (*max_raw) + 50) / 100;
            if clamped > 0 && raw == 0 {
                raw = 1;
            }
            match fs::write(sysfs_dir.join("brightness"), raw.to_string()) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                    write_backlight_via_logind_blocking(device_name, raw.min(u32::MAX as u64) as u32)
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

struct BrightnessShutdownGuard {
    stopped: Arc<AtomicBool>,
}

impl Drop for BrightnessShutdownGuard {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}

/// Non-blocking brightness controller with `<1ms` (`AtomicU8`) state cache and single-slot
/// coalesced background worker so 160Hz GTK4 slider drags never block on sysfs or I2C DDC/CI calls.
#[derive(Clone)]
pub struct BrightnessController {
    backend: Arc<BrightnessBackend>,
    cached_percent: Arc<AtomicU8>,
    initialized: Arc<AtomicBool>,
    pending_delta: Arc<AtomicI16>,
    write_tx: watch::Sender<Option<u8>>,
    percent_tx: watch::Sender<u8>,
    _shutdown_guard: Arc<BrightnessShutdownGuard>,
}

impl BrightnessController {
    /// Return a no-op unavailable controller (safe for read-only / self-test runs without I2C probes).
    pub fn unavailable() -> Self {
        let backend_arc = Arc::new(BrightnessBackend::Unavailable);
        let stopped = Arc::new(AtomicBool::new(true));
        let (write_tx, _write_rx) = watch::channel::<Option<u8>>(None);
        let (percent_tx, _percent_rx) = watch::channel::<u8>(100);
        Self {
            backend: backend_arc,
            cached_percent: Arc::new(AtomicU8::new(100)),
            initialized: Arc::new(AtomicBool::new(true)),
            pending_delta: Arc::new(AtomicI16::new(0)),
            write_tx,
            percent_tx,
            _shutdown_guard: Arc::new(BrightnessShutdownGuard { stopped }),
        }
    }

    /// Create and spawn the background hardware probe + coalesced write worker.
    pub fn spawn_auto() -> Self {
        let backend = detect_brightness_backend();
        let coalesce = match backend {
            BrightnessBackend::DdcCi { .. } => Duration::from_millis(120),
            BrightnessBackend::SysfsBacklight { .. } => Duration::from_millis(50),
            BrightnessBackend::Unavailable => Duration::ZERO,
        };
        Self::spawn_with_backend(backend, coalesce)
    }

    pub fn spawn_with_backend(backend: BrightnessBackend, coalesce_window: Duration) -> Self {
        if matches!(backend, BrightnessBackend::Unavailable) {
            return Self::unavailable();
        }
        let backend_arc = Arc::new(backend);
        let cached_percent = Arc::new(AtomicU8::new(100));
        let initialized = Arc::new(AtomicBool::new(false));
        let pending_delta = Arc::new(AtomicI16::new(0));
        let stopped = Arc::new(AtomicBool::new(false));
        let (write_tx, mut write_rx) = watch::channel::<Option<u8>>(None);
        let (percent_tx, _percent_rx) = watch::channel::<u8>(100);

        // Background initial read (never blocks caller or UI thread!)
        {
            let b = Arc::clone(&backend_arc);
            let cache = Arc::clone(&cached_percent);
            let init_flag = Arc::clone(&initialized);
            let pending = Arc::clone(&pending_delta);
            let stopped_probe = Arc::clone(&stopped);
            let tx = write_tx.clone();
            let pct_tx = percent_tx.clone();
            tokio::spawn(async move {
                if stopped_probe.load(Ordering::Acquire) {
                    return;
                }
                let res =
                    tokio::task::spawn_blocking(move || read_hardware_brightness_blocking(&b))
                        .await;
                if stopped_probe.load(Ordering::Acquire) {
                    return;
                }
                let base_pct = match res {
                    Ok(Ok(actual)) => actual,
                    _ => 100,
                };
                if !init_flag.swap(true, Ordering::AcqRel) {
                    let queued_delta = pending.swap(0, Ordering::AcqRel);
                    let resolved = (i16::from(base_pct) + queued_delta).clamp(0, 100) as u8;
                    cache.store(resolved, Ordering::Release);
                    let _ = pct_tx.send(resolved);
                    if queued_delta != 0 {
                        let _ = tx.send(Some(resolved));
                    }
                }
            });
        }

        // Dedicated coalescing hardware writer task
        {
            let b = Arc::clone(&backend_arc);
            let stopped_writer = Arc::clone(&stopped);
            tokio::spawn(async move {
                while write_rx.changed().await.is_ok() {
                    if stopped_writer.load(Ordering::Acquire) {
                        break;
                    }
                    if !coalesce_window.is_zero() {
                        tokio::time::sleep(coalesce_window).await;
                    }
                    if stopped_writer.load(Ordering::Acquire) {
                        break;
                    }
                    let target = *write_rx.borrow_and_update();
                    let Some(pct) = target else {
                        continue;
                    };
                    let b_clone = Arc::clone(&b);
                    let res = tokio::task::spawn_blocking(move || {
                        write_hardware_brightness_blocking(&b_clone, pct)
                    })
                    .await;
                    if let Ok(Err(err)) = res {
                        tracing::debug!(?err, pct, "hardware brightness write failed");
                    }
                }
            });
        }

        Self {
            backend: backend_arc,
            cached_percent,
            initialized,
            pending_delta,
            write_tx,
            percent_tx,
            _shutdown_guard: Arc::new(BrightnessShutdownGuard { stopped }),
        }
    }

    /// Subscribe to real-time cached brightness percentage updates.
    pub fn subscribe_percent(&self) -> watch::Receiver<u8> {
        self.percent_tx.subscribe()
    }

    pub fn backend(&self) -> &BrightnessBackend {
        &self.backend
    }

    pub fn output_name(&self) -> Option<&str> {
        self.backend.output_name()
    }

    /// Sub-microsecond (`<1ms`) lock-free cached brightness percentage (`0..=100`).
    pub fn get_percent(&self) -> u8 {
        self.cached_percent.load(Ordering::Acquire)
    }

    /// Update the `<1ms` atomic cache immediately and enqueue a coalesced async hardware write.
    pub fn set_percent(&self, percent: u8) -> u8 {
        let clamped = percent.min(100);
        self.pending_delta.store(0, Ordering::Release);
        self.initialized.store(true, Ordering::Release);
        self.cached_percent.store(clamped, Ordering::Release);
        let _ = self.percent_tx.send(clamped);
        let _ = self.write_tx.send(Some(clamped));
        clamped
    }

    /// Step brightness by `delta` percentage points (`-100..=+100`), returning the new percentage in `<1ms`.
    pub fn step(&self, delta: i16) -> u8 {
        if !self.initialized.load(Ordering::Acquire) {
            let next_pending;
            let mut cur = self.pending_delta.load(Ordering::Acquire);
            loop {
                let clamped = cur.saturating_add(delta).clamp(-100, 100);
                match self.pending_delta.compare_exchange_weak(
                    cur,
                    clamped,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        next_pending = clamped;
                        break;
                    }
                    Err(actual) => cur = actual,
                }
            }
            if !self.initialized.load(Ordering::Acquire) {
                let base = i16::from(self.get_percent());
                return (base + next_pending).clamp(0, 100) as u8;
            }
            let remaining = self.pending_delta.swap(0, Ordering::AcqRel);
            if remaining == 0 {
                return self.get_percent();
            }
            let cur = i16::from(self.get_percent());
            let next = (cur + remaining).clamp(0, 100) as u8;
            return self.set_percent(next);
        }
        let mut cur = self.cached_percent.load(Ordering::Acquire);
        let next = loop {
            let target = i16::from(cur).saturating_add(delta).clamp(0, 100) as u8;
            match self.cached_percent.compare_exchange_weak(
                cur,
                target,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break target,
                Err(actual) => cur = actual,
            }
        };
        self.pending_delta.store(0, Ordering::Release);
        let _ = self.percent_tx.send(next);
        let _ = self.write_tx.send(Some(next));
        next
    }

    /// Force an explicit async hardware read and update the atomic cache.
    pub async fn refresh_from_hardware(&self) -> Result<u8, BrightnessError> {
        let b = Arc::clone(&self.backend);
        let pct = tokio::task::spawn_blocking(move || read_hardware_brightness_blocking(&b))
            .await
            .map_err(|e| io::Error::other(e.to_string()))??;
        self.pending_delta.store(0, Ordering::Release);
        self.initialized.store(true, Ordering::Release);
        self.cached_percent.store(pct, Ordering::Release);
        let _ = self.percent_tx.send(pct);
        Ok(pct)
    }
}
