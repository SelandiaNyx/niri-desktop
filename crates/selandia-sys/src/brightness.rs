//! Universal display brightness engine (`BrightnessController`, `BrightnessBackend`) for internal panels & DDC/CI monitors.
//!
//! Dynamically probes `/sys/class/backlight/*` first, then connected `/sys/class/drm/card*-*/ddc` (`i2c-N`)
//! links or `/dev/i2c-*` buses via direct `libddcutil.so.5` FFI (`VCP_FEATURE_LUMINANCE = 0x10`) without
//! hardcoding connector names (`eDP-*`/`DP-*`), coalescing rapid writes on a background worker.
//! Does NOT own Niri display layouts (`niri.rs`) or gamma/power profiles (`dbus_services.rs`).
//! Degradation invariant: missing backlights or unreadable I2C buses cleanly resolve to `Unavailable` /
//! `NoDisplayAvailable`, while laptop panels clamp raw writes to `>= 1` when `percent > 0`.

use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI16, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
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
    fn ddca_init2(
        libopts: *const std::ffi::c_char,
        syslog_level_arg: c_int,
        opts: c_int,
        infomsg_loc: *mut *mut *mut std::ffi::c_char,
    ) -> DdcaStatus;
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

/// Initialize `libddcutil` once with `DDCA_SYSLOG_ERROR` (`3`) and
/// `DDCA_INIT_OPTIONS_DISABLE_CONFIG_FILE` (`1`) before any display lookup so `libddcutil 3.x`
/// never spams `ddca_get_display_ref called before ddca_init2()` warnings into `journald`.
fn ensure_ddcutil_initialized() {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        const DDCA_SYSLOG_ERROR: c_int = 3;
        const DDCA_INIT_OPTIONS_DISABLE_CONFIG_FILE: c_int = 1;
        // SAFETY: `ddca_init2` accepts NULL `libopts` and NULL `infomsg_loc` per `ddcutil_c_api.h`.
        unsafe {
            let _ = ddca_init2(
                ptr::null(),
                DDCA_SYSLOG_ERROR,
                DDCA_INIT_OPTIONS_DISABLE_CONFIG_FILE,
                ptr::null_mut(),
            );
        }
    });
}

fn resolve_ddc_dref(i2c_bus: Option<i32>) -> Result<DdcaDisplayRef, BrightnessError> {
    ensure_ddcutil_initialized();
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

fn ddc_vcp10_max_cache() -> &'static Mutex<HashMap<Option<i32>, u32>> {
    static CACHE: OnceLock<Mutex<HashMap<Option<i32>, u32>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_ddc_vcp10_max(i2c_bus: Option<i32>, max_raw: u32) {
    if let Ok(mut guard) = ddc_vcp10_max_cache().lock() {
        guard.insert(i2c_bus, max_raw.max(100));
    }
}

fn cached_ddc_vcp10_max(i2c_bus: Option<i32>) -> Option<u32> {
    ddc_vcp10_max_cache()
        .lock()
        .ok()
        .and_then(|guard| guard.get(&i2c_bus).copied())
}

fn scale_percent_to_vcp(percent: u8, max_raw: u32) -> (u8, u8) {
    let clamped_pct = u32::from(percent.min(100));
    let effective_max = max_raw.max(100).min(u32::from(u16::MAX));
    let raw = ((clamped_pct * effective_max + 50) / 100).min(effective_max) as u16;
    ((raw >> 8) as u8, (raw & 0xFF) as u8)
}

struct CachedDdcSlot {
    dh: DdcaDisplayHandle,
}

// SAFETY: Every `CachedDdcSlot` lives behind a per-bus `Mutex` and its `DdcaDisplayHandle`
// is exclusively passed to `libddcutil` while that mutex is held.
unsafe impl Send for CachedDdcSlot {}

#[derive(Default)]
struct CachedDdcState {
    slot: Option<CachedDdcSlot>,
    last_used: Option<std::time::Instant>,
    reaper_armed: bool,
}

type DdcBusSlot = Arc<Mutex<CachedDdcState>>;
type DdcHandleMap = Mutex<HashMap<Option<i32>, DdcBusSlot>>;

fn ddc_handle_cache() -> &'static DdcHandleMap {
    static HANDLE_CACHE: OnceLock<DdcHandleMap> = OnceLock::new();
    HANDLE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ddc_slot_mutex(i2c_bus: Option<i32>) -> Result<DdcBusSlot, BrightnessError> {
    let mut map = ddc_handle_cache().lock().map_err(|_| BrightnessError::Ddc {
        status: -1,
        target: "ddc_handle_cache mutex poisoned".into(),
    })?;
    Ok(Arc::clone(
        map.entry(i2c_bus)
            .or_insert_with(|| Arc::new(Mutex::new(CachedDdcState::default()))),
    ))
}

static DDC_SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static DDC_EXIT_HOOK_ONCE: std::sync::Once = std::sync::Once::new();

extern "C" fn flush_all_ddc_handles_on_exit() {
    DDC_SHUTTING_DOWN.store(true, Ordering::SeqCst);
    let slots: Vec<DdcBusSlot> = {
        let Ok(map) = ddc_handle_cache().lock() else {
            return;
        };
        map.values().map(Arc::clone).collect()
    };
    // Lock each per-bus slot so any in-flight `libddcutil` C call (`tuned_sleep_with_trace`)
    // exits cleanly and all open handles close BEFORE glibc runs `libddcutil`'s `.fini` destructor.
    for slot_lock in slots {
        if let Ok(mut state) = slot_lock.lock()
            && let Some(slot) = state.slot.take()
        {
            state.reaper_armed = false;
            close_ddc_slot(slot);
        }
    }
}

fn ensure_ddc_exit_hook() {
    DDC_EXIT_HOOK_ONCE.call_once(|| {
        // SAFETY: `flush_all_ddc_handles_on_exit` is a static `extern "C" fn()` registered once via `atexit`.
        unsafe {
            let _ = libc::atexit(flush_all_ddc_handles_on_exit);
        }
    });
}

fn flush_ddc_bus_slot(i2c_bus: Option<i32>) {
    let slot_lock = {
        let Ok(map) = ddc_handle_cache().lock() else {
            return;
        };
        map.get(&i2c_bus).map(Arc::clone)
    };
    if let Some(lock) = slot_lock
        && let Ok(mut state) = lock.lock()
        && let Some(slot) = state.slot.take()
    {
        state.reaper_armed = false;
        close_ddc_slot(slot);
    }
}

fn open_ddc_slot(i2c_bus: Option<i32>) -> Result<CachedDdcSlot, BrightnessError> {
    if DDC_SHUTTING_DOWN.load(Ordering::Acquire) {
        return Err(BrightnessError::Ddc {
            status: -1,
            target: "ddcutil shutting down".into(),
        });
    }
    ensure_ddc_exit_hook();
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
    Ok(CachedDdcSlot { dh })
}

fn close_ddc_slot(slot: CachedDdcSlot) {
    // SAFETY: `slot.dh` is an open `DDCA_Display_Handle` owned uniquely by the slot mutex.
    unsafe {
        let _ = ddca_close_display(slot.dh);
    }
}

const DDC_HANDLE_IDLE_TTL: Duration = Duration::from_secs(2);

fn pop_expired_ddc_slot(slot_lock: &Mutex<CachedDdcState>) -> Result<Option<CachedDdcSlot>, Duration> {
    let Ok(mut state) = slot_lock.lock() else {
        return Ok(None);
    };
    if DDC_SHUTTING_DOWN.load(Ordering::Acquire) {
        state.reaper_armed = false;
        return Ok(state.slot.take());
    }
    let Some(last_used) = state.last_used else {
        state.reaper_armed = false;
        return Ok(None);
    };
    if state.slot.is_none() {
        state.reaper_armed = false;
        return Ok(None);
    }
    let elapsed = last_used.elapsed();
    if elapsed >= DDC_HANDLE_IDLE_TTL {
        state.reaper_armed = false;
        return Ok(state.slot.take());
    }
    Err(DDC_HANDLE_IDLE_TTL - elapsed)
}

fn arm_ddc_idle_reaper(slot_lock: &Arc<Mutex<CachedDdcState>>) {
    let lock_ref = Arc::clone(slot_lock);
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        rt.spawn(async move {
            let mut wait_for = DDC_HANDLE_IDLE_TTL;
            loop {
                tokio::time::sleep(wait_for).await;
                let check_ref = Arc::clone(&lock_ref);
                match tokio::task::spawn_blocking(move || pop_expired_ddc_slot(&check_ref)).await {
                    Ok(Ok(Some(slot))) => {
                        let _ = tokio::task::spawn_blocking(move || close_ddc_slot(slot)).await;
                        break;
                    }
                    Ok(Ok(None)) | Err(_) => break,
                    Ok(Err(remaining)) => wait_for = remaining,
                }
            }
        });
    } else {
        let _ = std::thread::Builder::new()
            .name("selandia-ddc-idle".into())
            .spawn(move || {
                let mut wait_for = DDC_HANDLE_IDLE_TTL;
                loop {
                    std::thread::sleep(wait_for);
                    match pop_expired_ddc_slot(&lock_ref) {
                        Ok(Some(slot)) => {
                            close_ddc_slot(slot);
                            break;
                        }
                        Ok(None) => break,
                        Err(remaining) => wait_for = remaining,
                    }
                }
            });
    }
}

fn with_cached_slot_mode<H, T, OpenFn, CloseFn, OpFn>(
    slot: &mut Option<H>,
    keep_cached: bool,
    mut open: OpenFn,
    mut close: CloseFn,
    mut op: OpFn,
) -> Result<T, BrightnessError>
where
    OpenFn: FnMut() -> Result<H, BrightnessError>,
    CloseFn: FnMut(H),
    OpFn: FnMut(&H) -> Result<T, BrightnessError>,
{
    let was_cached = slot.is_some();
    let res = {
        let handle = match slot.as_ref() {
            Some(existing) => existing,
            None => slot.insert(open()?),
        };
        op(handle)
    };
    match res {
        Ok(val) => {
            if !keep_cached && !was_cached && let Some(temp) = slot.take() {
                close(temp);
            }
            Ok(val)
        }
        Err(first_err) => {
            if let Some(old) = slot.take() {
                close(old);
            }
            if !was_cached {
                return Err(first_err);
            }
            // Cached handle may have gone stale after monitor sleep / hotplug: reopen once and retry.
            let fresh = open()?;
            match op(&fresh) {
                Ok(val) => {
                    if keep_cached {
                        *slot = Some(fresh);
                    } else {
                        close(fresh);
                    }
                    Ok(val)
                }
                Err(retry_err) => {
                    close(fresh);
                    Err(retry_err)
                }
            }
        }
    }
}

#[cfg(test)]
fn with_cached_slot<H, T, OpenFn, CloseFn, OpFn>(
    slot: &mut Option<H>,
    open: OpenFn,
    close: CloseFn,
    op: OpFn,
) -> Result<T, BrightnessError>
where
    OpenFn: FnMut() -> Result<H, BrightnessError>,
    CloseFn: FnMut(H),
    OpFn: FnMut(&H) -> Result<T, BrightnessError>,
{
    with_cached_slot_mode(slot, true, open, close, op)
}

fn with_cached_ddc_handle<T>(
    i2c_bus: Option<i32>,
    keep_cached: bool,
    mut op: impl FnMut(DdcaDisplayHandle) -> Result<T, BrightnessError>,
) -> Result<T, BrightnessError> {
    if DDC_SHUTTING_DOWN.load(Ordering::Acquire) {
        return Err(BrightnessError::Ddc {
            status: -1,
            target: "ddcutil shutting down".into(),
        });
    }
    let slot_lock = ddc_slot_mutex(i2c_bus)?;
    let (res, should_arm_reaper) = {
        let mut state = slot_lock.lock().map_err(|_| BrightnessError::Ddc {
            status: -1,
            target: format!("ddc_slot_mutex(bus={i2c_bus:?}) poisoned"),
        })?;
        if DDC_SHUTTING_DOWN.load(Ordering::Acquire) {
            if let Some(old) = state.slot.take() {
                close_ddc_slot(old);
            }
            return Err(BrightnessError::Ddc {
                status: -1,
                target: "ddcutil shutting down".into(),
            });
        }
        let res = with_cached_slot_mode(
            &mut state.slot,
            keep_cached,
            || open_ddc_slot(i2c_bus),
            close_ddc_slot,
            |s| op(s.dh),
        );
        let should_arm = if state.slot.is_some() {
            state.last_used = Some(std::time::Instant::now());
            if !state.reaper_armed {
                state.reaper_armed = true;
                true
            } else {
                false
            }
        } else {
            false
        };
        (res, should_arm)
    };
    if should_arm_reaper {
        arm_ddc_idle_reaper(&slot_lock);
    }
    res
}

fn ddc_get_brightness_vcp10(i2c_bus: Option<i32>) -> Result<u8, BrightnessError> {
    // One-shot reads must not keep `/dev/i2c-N` open unless a rapid write drag already owns it.
    let val = with_cached_ddc_handle(i2c_bus, false, |dh| {
        let mut val = DdcaNonTableVcpValue::default();
        // SAFETY: `dh` is an open `DDCA_Display_Handle` and `val` is a valid `DDCA_Non_Table_Vcp_Value`.
        let rc_get =
            unsafe { ddca_get_non_table_vcp_value(dh, VCP_FEATURE_LUMINANCE, &raw mut val) };
        if rc_get != 0 {
            return Err(BrightnessError::Ddc {
                status: rc_get,
                target: "ddca_get_non_table_vcp_value(0x10)".into(),
            });
        }
        Ok(val)
    })?;

    let cur = (u64::from(val.sh) << 8) | u64::from(val.sl);
    let max_u32 = ((u32::from(val.mh) << 8) | u32::from(val.ml)).max(100);
    let max = u64::from(max_u32);
    cache_ddc_vcp10_max(i2c_bus, max_u32);
    let pct = ((cur * 100 + max / 2) / max).min(100) as u8;
    Ok(pct)
}

fn ddc_set_brightness_vcp10(i2c_bus: Option<i32>, percent: u8) -> Result<(), BrightnessError> {
    let cached_max = cached_ddc_vcp10_max(i2c_bus);
    with_cached_ddc_handle(i2c_bus, true, |dh| {
        let max_raw = if let Some(cached) = cached_max {
            cached
        } else {
            let mut val = DdcaNonTableVcpValue::default();
            // SAFETY: `dh` is an open `DDCA_Display_Handle` and `val` is a valid `DDCA_Non_Table_Vcp_Value`.
            let rc_get =
                unsafe { ddca_get_non_table_vcp_value(dh, VCP_FEATURE_LUMINANCE, &raw mut val) };
            if rc_get == 0 {
                let max = ((u32::from(val.mh) << 8) | u32::from(val.ml)).max(100);
                cache_ddc_vcp10_max(i2c_bus, max);
                max
            } else {
                100
            }
        };
        let (sh, sl) = scale_percent_to_vcp(percent, max_raw);

        // `ddca_set_non_table_vcp_value2` skips slow post-write verification (`--noverify`).
        // SAFETY: `dh` is an open `DDCA_Display_Handle`.
        let rc_set =
            unsafe { ddca_set_non_table_vcp_value2(dh, VCP_FEATURE_LUMINANCE, sh, sl) };
        if rc_set != 0 {
            return Err(BrightnessError::Ddc {
                status: rc_set,
                target: format!("ddca_set_non_table_vcp_value2(0x10, {percent})"),
            });
        }
        Ok(())
    })
}

struct BrightnessShutdownGuard {
    backend: Arc<BrightnessBackend>,
    stopped: Arc<AtomicBool>,
}

impl Drop for BrightnessShutdownGuard {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let BrightnessBackend::DdcCi { i2c_bus, .. } = *self.backend {
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn_blocking(move || flush_ddc_bus_slot(i2c_bus));
            } else {
                flush_ddc_bus_slot(i2c_bus);
            }
        }
    }
}

/// Non-blocking brightness controller with `<1ms` (`AtomicU8`) state cache and single-slot
/// coalesced background worker so 160Hz GTK4 slider drags never block on I2C DDC/CI transactions.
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
            backend: Arc::clone(&backend_arc),
            cached_percent: Arc::new(AtomicU8::new(100)),
            initialized: Arc::new(AtomicBool::new(true)),
            pending_delta: Arc::new(AtomicI16::new(0)),
            write_tx,
            percent_tx,
            _shutdown_guard: Arc::new(BrightnessShutdownGuard {
                backend: backend_arc,
                stopped,
            }),
        }
    }

    /// Create and spawn the background hardware probe + coalesced write worker.
    pub fn spawn_auto() -> Self {
        Self::spawn_with_backend(detect_brightness_backend(), Duration::from_millis(85))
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
                if stopped_probe.load(Ordering::Acquire) || DDC_SHUTTING_DOWN.load(Ordering::Acquire) {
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
                // Only seed cache if user hasn't already sent an absolute `set_percent()` before probe completed.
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
                    if stopped_writer.load(Ordering::Acquire)
                        || DDC_SHUTTING_DOWN.load(Ordering::Acquire)
                    {
                        break;
                    }
                    if !coalesce_window.is_zero() {
                        tokio::time::sleep(coalesce_window).await;
                    }
                    if stopped_writer.load(Ordering::Acquire)
                        || DDC_SHUTTING_DOWN.load(Ordering::Acquire)
                    {
                        break;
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
            backend: Arc::clone(&backend_arc),
            cached_percent,
            initialized,
            pending_delta,
            write_tx,
            percent_tx,
            _shutdown_guard: Arc::new(BrightnessShutdownGuard {
                backend: backend_arc,
                stopped,
            }),
        }
    }

    /// Subscribe to real-time cached brightness percentage updates (fires as soon as initial
    /// background sysfs/DDC hardware probing resolves and on every subsequent set/step/refresh).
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
    /// If the initial hardware probe has not finished yet, queues the relative delta until the
    /// real hardware luminance is known instead of clobbering it relative to `100%`.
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
            // Re-check in case initial read finished concurrently with `fetch_update`.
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
            .map_err(|e| std::io::Error::other(e.to_string()))??;
        self.pending_delta.store(0, Ordering::Release);
        self.initialized.store(true, Ordering::Release);
        self.cached_percent.store(pct, Ordering::Release);
        let _ = self.percent_tx.send(pct);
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

    #[test]
    fn ddc_vcp10_scaling_handles_100_255_1000_and_65535_maxima() {
        assert_eq!(scale_percent_to_vcp(0, 100), (0, 0));
        assert_eq!(scale_percent_to_vcp(100, 100), (0, 100));
        assert_eq!(scale_percent_to_vcp(100, 255), (0, 255));
        assert_eq!(scale_percent_to_vcp(50, 1000), (0x01, 0xF4)); // 500 = 0x01F4
        assert_eq!(scale_percent_to_vcp(100, 1000), (0x03, 0xE8)); // 1000 = 0x03E8
        assert_eq!(scale_percent_to_vcp(100, 65535), (0xFF, 0xFF));
        assert_eq!(scale_percent_to_vcp(250, 255), (0, 255));
    }

    #[tokio::test]
    async fn brightness_step_before_initial_probe_does_not_clobber_hardware_to_95() {
        let tmp = std::env::temp_dir().join(format!(
            "selandia-backlight-step-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
        fs::write(tmp.join("max_brightness"), "1000\n").unwrap();
        fs::write(tmp.join("brightness"), "400\n").unwrap(); // 40%

        let backend = BrightnessBackend::SysfsBacklight {
            device_name: "intel_backlight".into(),
            sysfs_dir: tmp.clone(),
            max_raw: 1000,
        };
        let ctrl = BrightnessController::spawn_with_backend(backend, Duration::from_millis(15));
        let _ = ctrl.step(-5);

        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(ctrl.get_percent(), 35);
        assert_eq!(fs::read_to_string(tmp.join("brightness")).unwrap().trim(), "350");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ddc_cached_slot_reuses_handle_and_reopens_once_on_transient_error() {
        let mut slot: Option<u32> = None;
        let mut opens = 0_u32;
        let mut closes = 0_u32;
        let mut fail_handle_1 = true;

        // 1. Initial call opens handle #1; subsequent rapid call reuses handle #1 (0 extra opens)
        for _ in 0..3 {
            let h = with_cached_slot(
                &mut slot,
                || {
                    opens += 1;
                    Ok(opens)
                },
                |_| closes += 1,
                |h| Ok(*h),
            )
            .unwrap();
            assert_eq!(h, 1);
        }
        assert_eq!(opens, 1);
        assert_eq!(closes, 0);

        // 2. Transient error on cached handle #1 closes it, opens #2 once, and succeeds on retry
        let h2 = with_cached_slot(
            &mut slot,
            || {
                opens += 1;
                Ok(opens)
            },
            |_| closes += 1,
            |h| {
                if *h == 1 && fail_handle_1 {
                    fail_handle_1 = false;
                    Err(BrightnessError::Ddc {
                        status: -3030,
                        target: "stale-test".into(),
                    })
                } else {
                    Ok(*h)
                }
            },
        )
        .unwrap();
        assert_eq!(h2, 2);
        assert_eq!(opens, 2);
        assert_eq!(closes, 1);
        assert_eq!(slot, Some(2));

        // 3. Failure on uncached slot does not double-open and clears cache
        let mut fresh_slot: Option<u32> = None;
        let mut fresh_opens = 0_u32;
        let mut fresh_closes = 0_u32;
        let err = with_cached_slot(
            &mut fresh_slot,
            || {
                fresh_opens += 1;
                Ok(fresh_opens)
            },
            |_| fresh_closes += 1,
            |_| -> Result<(), BrightnessError> { Err(BrightnessError::NoDisplayAvailable) },
        )
        .unwrap_err();
        assert!(matches!(err, BrightnessError::NoDisplayAvailable));
        assert_eq!(fresh_opens, 1);
        assert_eq!(fresh_closes, 1);
        assert!(fresh_slot.is_none());

        // 4. One-shot probe (`keep_cached == false`) closes freshly opened handle immediately
        let mut oneshot_slot: Option<u32> = None;
        let mut os_opens = 0_u32;
        let mut os_closes = 0_u32;
        let val = with_cached_slot_mode(
            &mut oneshot_slot,
            false,
            || {
                os_opens += 1;
                Ok(os_opens)
            },
            |_| os_closes += 1,
            |h| Ok(*h),
        )
        .unwrap();
        assert_eq!(val, 1);
        assert_eq!(os_opens, 1);
        assert_eq!(os_closes, 1);
        assert!(oneshot_slot.is_none());

        // 5. `BrightnessController::unavailable()` works safely outside Tokio runtime
        let unavail = BrightnessController::unavailable();
        assert!(matches!(unavail.backend(), BrightnessBackend::Unavailable));
        assert_eq!(unavail.get_percent(), 100);

        // 6. Concurrent rapid wheel-scroll bursts serialize atomically without lost steps or overflow
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let tmp = std::env::temp_dir().join(format!("selandia-bright-burst-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&tmp);
            std::fs::create_dir_all(&tmp).unwrap();
            std::fs::write(tmp.join("max_brightness"), "1000\n").unwrap();
            std::fs::write(tmp.join("brightness"), "500\n").unwrap();

            let ctrl = Arc::new(BrightnessController::spawn_with_backend(
                BrightnessBackend::SysfsBacklight {
                    device_name: "intel_backlight".into(),
                    sysfs_dir: tmp.clone(),
                    max_raw: 1000,
                },
                Duration::from_millis(5),
            ));
            ctrl.set_percent(20);

            let mut handles = Vec::new();
            for _ in 0..8 {
                let c = Arc::clone(&ctrl);
                handles.push(std::thread::spawn(move || {
                    for _ in 0..5 {
                        c.step(1);
                    }
                }));
            }
            for h in handles {
                h.join().unwrap();
            }
            assert_eq!(ctrl.get_percent(), 60, "40 concurrent +1 steps from 20 must equal 60");
            assert_eq!(ctrl.step(i16::MAX), 100);
            assert_eq!(ctrl.step(i16::MIN), 0);

            drop(ctrl);
            let _ = std::fs::remove_dir_all(&tmp);
        });
    }
}
