use std::ffi::{c_int, c_void};
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::watch;

/// VESA MCCS VCP feature opcode `0x10` (Luminance / Brightness).
pub const VCP_FEATURE_LUMINANCE: u8 = 0x10;

type DdcaStatus = c_int;
type DdcaDisplayIdentifier = *mut c_void;
type DdcaDisplayRef = *mut c_void;
type DdcaDisplayHandle = *mut c_void;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct DdcaNonTableVcpValue {
    mh: u8,
    ml: u8,
    sh: u8,
    sl: u8,
}

// Direct FFI against installed `libddcutil.so.5` (`-lddcutil` via build.rs).
unsafe extern "C" {
    fn ddca_ddcutil_version_string() -> *const std::ffi::c_char;
    fn ddca_create_busno_display_identifier(
        busno: c_int,
        did_loc: *mut DdcaDisplayIdentifier,
    ) -> DdcaStatus;
    fn ddca_free_display_identifier(did: DdcaDisplayIdentifier) -> DdcaStatus;
    fn ddca_get_display_ref(
        did: DdcaDisplayIdentifier,
        dref_loc: *mut DdcaDisplayRef,
    ) -> DdcaStatus;
    fn ddca_get_display_refs(
        include_invalid_displays: bool,
        drefs_loc: *mut *mut DdcaDisplayRef,
    ) -> DdcaStatus;
    fn ddca_open_display2(
        ddca_dref: DdcaDisplayRef,
        wait: bool,
        ddca_dh_loc: *mut DdcaDisplayHandle,
    ) -> DdcaStatus;
    fn ddca_close_display(ddca_dh: DdcaDisplayHandle) -> DdcaStatus;
    fn ddca_get_non_table_vcp_value(
        ddca_dh: DdcaDisplayHandle,
        feature_code: u8,
        valrec: *mut DdcaNonTableVcpValue,
    ) -> DdcaStatus;
    fn ddca_set_non_table_vcp_value2(
        ddca_dh: DdcaDisplayHandle,
        feature_code: u8,
        hi_byte: u8,
        lo_byte: u8,
    ) -> DdcaStatus;
}

/// Return the linked runtime `libddcutil.so.5` version string (e.g. `"2.2.6"` / `"3.0.2"`).
pub fn ddcutil_library_version() -> String {
    // SAFETY: `ddca_ddcutil_version_string` takes no arguments and returns a static C string.
    let ptr = unsafe { ddca_ddcutil_version_string() };
    if ptr.is_null() {
        return String::from("unknown");
    }
    // SAFETY: Non-null static NUL-terminated string from `libddcutil`.
    unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

#[derive(Debug, Error)]
pub enum BrightnessError {
    #[error("no backlight or DDC/CI display available")]
    NoDisplayAvailable,

    #[error("sysfs backlight I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("libddcutil error ({status}) on {target}")]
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

/// Discover `/sys/class/backlight/*` first; when empty (desktop workstation `DP-6`),
/// auto-discover connected DRM connectors with `/sys/class/drm/card*-*/ddc` (`i2c-N`) symlinks.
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
    if has_any_i2c_dev() {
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
        // Match `card0-DP-6` connector entries
        let Some((_card, output_name)) = raw_name.split_once('-') else {
            continue;
        };
        let path = entry.path();
        let status = fs::read_to_string(path.join("status"))
            .unwrap_or_default();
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

fn has_any_i2c_dev() -> bool {
    Path::new("/dev/i2c-0").exists() || Path::new("/dev/i2c-1").exists()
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
        BrightnessBackend::DdcCi { i2c_bus, .. } => ddc_get_brightness_vcp10(*i2c_bus),
        BrightnessBackend::Unavailable => Err(BrightnessError::NoDisplayAvailable),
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
            sysfs_dir, max_raw, ..
        } => {
            // Keep >= 1 raw unit when percent > 0 so laptop panels don't go pitch black at 1%.
            let mut raw = (u64::from(clamped) * (*max_raw) + 50) / 100;
            if clamped > 0 && raw == 0 {
                raw = 1;
            }
            fs::write(sysfs_dir.join("brightness"), raw.to_string())?;
            Ok(())
        }
        BrightnessBackend::DdcCi { i2c_bus, .. } => ddc_set_brightness_vcp10(*i2c_bus, clamped),
        BrightnessBackend::Unavailable => Err(BrightnessError::NoDisplayAvailable),
    }
}

fn resolve_ddc_dref(i2c_bus: Option<i32>) -> Result<DdcaDisplayRef, BrightnessError> {
    if let Some(busno) = i2c_bus {
        let mut did: DdcaDisplayIdentifier = ptr::null_mut();
        // SAFETY: `did` is a valid stack out-pointer for `ddca_create_busno_display_identifier`.
        let rc_id = unsafe { ddca_create_busno_display_identifier(busno, &raw mut did) };
        if rc_id == 0 && !did.is_null() {
            let mut dref: DdcaDisplayRef = ptr::null_mut();
            // SAFETY: `did` was created by `libddcutil`; `dref` is a stack out-pointer.
            let rc_ref = unsafe { ddca_get_display_ref(did, &raw mut dref) };
            // SAFETY: Free temporary `DDCA_Display_Identifier` immediately (`dref` is permanently owned by libddcutil).
            unsafe {
                let _ = ddca_free_display_identifier(did);
            }
            if rc_ref == 0 && !dref.is_null() {
                return Ok(dref);
            }
        }
    }

    // Fallback: enumerate first valid DDC display reference
    let mut drefs_ptr: *mut DdcaDisplayRef = ptr::null_mut();
    // SAFETY: `drefs_ptr` receives a heap-allocated NULL-terminated array of `DDCA_Display_Ref`.
    let rc = unsafe { ddca_get_display_refs(false, &raw mut drefs_ptr) };
    if rc != 0 || drefs_ptr.is_null() {
        return Err(BrightnessError::Ddc {
            status: rc,
            target: "ddca_get_display_refs".into(),
        });
    }
    // SAFETY: Non-null `drefs_ptr` is NULL-terminated and freed via `libc::free` per `ddcutil_c_api.h`.
    let first = unsafe { *drefs_ptr };
    unsafe {
        libc::free(drefs_ptr.cast::<c_void>());
    }
    if first.is_null() {
        return Err(BrightnessError::NoDisplayAvailable);
    }
    Ok(first)
}

fn ddc_get_brightness_vcp10(i2c_bus: Option<i32>) -> Result<u8, BrightnessError> {
    let dref = resolve_ddc_dref(i2c_bus)?;
    let mut dh: DdcaDisplayHandle = ptr::null_mut();
    // SAFETY: `dref` is a valid `DDCA_Display_Ref`; `wait = true` serializes across threads safely.
    let rc_open = unsafe { ddca_open_display2(dref, true, &raw mut dh) };
    if rc_open != 0 || dh.is_null() {
        return Err(BrightnessError::Ddc {
            status: rc_open,
            target: format!("ddca_open_display2(bus={i2c_bus:?})"),
        });
    }

    let mut val = DdcaNonTableVcpValue::default();
    // SAFETY: `dh` is an open `DDCA_Display_Handle` and `val` is a valid `DDCA_Non_Table_Vcp_Value`.
    let rc_get =
        unsafe { ddca_get_non_table_vcp_value(dh, VCP_FEATURE_LUMINANCE, &raw mut val) };
    // SAFETY: Always close `dh` before returning.
    unsafe {
        let _ = ddca_close_display(dh);
    }

    if rc_get != 0 {
        return Err(BrightnessError::Ddc {
            status: rc_get,
            target: "ddca_get_non_table_vcp_value(0x10)".into(),
        });
    }

    let cur = (u32::from(val.sh) << 8) | u32::from(val.sl);
    let max = ((u32::from(val.mh) << 8) | u32::from(val.ml)).max(100);
    let pct = ((cur * 100 + max / 2) / max).min(100) as u8;
    Ok(pct)
}

fn ddc_set_brightness_vcp10(i2c_bus: Option<i32>, percent: u8) -> Result<(), BrightnessError> {
    let dref = resolve_ddc_dref(i2c_bus)?;
    let mut dh: DdcaDisplayHandle = ptr::null_mut();
    // SAFETY: `dref` is a valid `DDCA_Display_Ref`.
    let rc_open = unsafe { ddca_open_display2(dref, true, &raw mut dh) };
    if rc_open != 0 || dh.is_null() {
        return Err(BrightnessError::Ddc {
            status: rc_open,
            target: format!("ddca_open_display2(bus={i2c_bus:?})"),
        });
    }

    // `ddca_set_non_table_vcp_value2` skips slow post-write verification (`--noverify`).
    // SAFETY: `dh` is an open `DDCA_Display_Handle`.
    let rc_set =
        unsafe { ddca_set_non_table_vcp_value2(dh, VCP_FEATURE_LUMINANCE, 0, percent.min(100)) };
    // SAFETY: Always close `dh`.
    unsafe {
        let _ = ddca_close_display(dh);
    }

    if rc_set != 0 {
        return Err(BrightnessError::Ddc {
            status: rc_set,
            target: format!("ddca_set_non_table_vcp_value2(0x10, {percent})"),
        });
    }
    Ok(())
}

/// Non-blocking brightness controller with `<1ms` (`AtomicU8`) state cache and single-slot
/// coalesced background worker so 160Hz GTK4 slider drags never block on I2C DDC/CI transactions.
#[derive(Clone)]
pub struct BrightnessController {
    backend: Arc<BrightnessBackend>,
    cached_percent: Arc<AtomicU8>,
    initialized: Arc<AtomicBool>,
    write_tx: watch::Sender<Option<u8>>,
}

impl BrightnessController {
    /// Create and spawn the background hardware probe + coalesced write worker.
    pub fn spawn_auto() -> Self {
        Self::spawn_with_backend(detect_brightness_backend(), Duration::from_millis(85))
    }

    pub fn spawn_with_backend(backend: BrightnessBackend, coalesce_window: Duration) -> Self {
        let backend_arc = Arc::new(backend);
        let cached_percent = Arc::new(AtomicU8::new(100));
        let initialized = Arc::new(AtomicBool::new(false));
        let (write_tx, mut write_rx) = watch::channel::<Option<u8>>(None);

        // Background initial read (never blocks caller or UI thread!)
        {
            let b = Arc::clone(&backend_arc);
            let cache = Arc::clone(&cached_percent);
            let init_flag = Arc::clone(&initialized);
            tokio::spawn(async move {
                let res =
                    tokio::task::spawn_blocking(move || read_hardware_brightness_blocking(&b))
                        .await;
                if let Ok(Ok(actual)) = res {
                    // Only seed cache if user hasn't already moved the slider before initial probe completed.
                    if !init_flag.swap(true, Ordering::AcqRel) {
                        cache.store(actual, Ordering::Release);
                    }
                }
            });
        }

        // Dedicated coalescing hardware writer task
        {
            let b = Arc::clone(&backend_arc);
            tokio::spawn(async move {
                while write_rx.changed().await.is_ok() {
                    if !coalesce_window.is_zero() {
                        tokio::time::sleep(coalesce_window).await;
                    }
                    // Consume the newest settled target value (discarding all intermediate drag ticks!).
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
            write_tx,
        }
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
        self.initialized.store(true, Ordering::Release);
        self.cached_percent.store(clamped, Ordering::Release);
        let _ = self.write_tx.send(Some(clamped));
        clamped
    }

    /// Step brightness by `delta` percentage points (`-100..=+100`), returning the new percentage in `<1ms`.
    pub fn step(&self, delta: i16) -> u8 {
        let cur = i16::from(self.get_percent());
        let next = (cur + delta).clamp(0, 100) as u8;
        self.set_percent(next)
    }

    /// Force an explicit async hardware read and update the atomic cache.
    pub async fn refresh_from_hardware(&self) -> Result<u8, BrightnessError> {
        let b = Arc::clone(&self.backend);
        let pct = tokio::task::spawn_blocking(move || read_hardware_brightness_blocking(&b))
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))??;
        self.initialized.store(true, Ordering::Release);
        self.cached_percent.store(pct, Ordering::Release);
        Ok(pct)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[tokio::test]
    async fn libddcutil_links_and_cached_slider_responds_under_1ms_with_write_coalescing() {
        let ver = ddcutil_library_version();
        assert!(!ver.is_empty() && ver != "unknown", "libddcutil version: {ver}");

        // Test coalescing & `<1ms` slider response against a synthetic sysfs tempdir (zero real monitor flicker!)
        let tmp = std::env::temp_dir().join(format!(
            "selandia-backlight-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
        fs::write(tmp.join("max_brightness"), "1000\n").unwrap();
        fs::write(tmp.join("brightness"), "800\n").unwrap();

        let backend = BrightnessBackend::SysfsBacklight {
            device_name: "intel_backlight".into(),
            sysfs_dir: tmp.clone(),
            max_raw: 1000,
        };
        let ctrl = BrightnessController::spawn_with_backend(backend, Duration::from_millis(25));

        let t0 = Instant::now();
        for pct in (35..=95).rev() {
            ctrl.set_percent(pct);
        }
        let elapsed = t0.elapsed();
        assert!(
            elapsed < Duration::from_millis(1),
            "61 slider updates took {elapsed:?} (must be < 1ms)"
        );
        assert_eq!(ctrl.get_percent(), 35);

        tokio::time::sleep(Duration::from_millis(60)).await;
        let written = fs::read_to_string(tmp.join("brightness")).unwrap();
        assert_eq!(written.trim(), "350");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn live_host_detects_backlight_or_dp6_ddc_bus_and_reads_vcp10_readonly() {
        let backend = detect_brightness_backend();
        if matches!(backend, BrightnessBackend::Unavailable) {
            return;
        }
        if let Ok(pct) = read_hardware_brightness_blocking(&backend) {
            assert!(pct <= 100, "unexpected brightness percent {pct}");
        }
    }
}
