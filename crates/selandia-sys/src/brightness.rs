//! Universal display brightness engine (`BrightnessController`, `BrightnessBackend`) for internal
//! laptop backlights (`/sys/class/backlight/*`) and external DDC/CI monitors (on-demand `ddcutil`
//! CLI fallback, zero `libddcutil.so.*` SONAME coupling).
//!
//! ## What This Module Owns
//! - Hardware discovery: `/sys/class/backlight/*` first (L1, zero external binaries), then
//!   connected `/sys/class/drm/card*-*/ddc` (`i2c-N`) links or dynamic `/dev/i2c-*` scan gated on
//!   a zero-spawn `PATH` lookup for `ddcutil` (L2).
//! - Bounded-timeout, zombie-safe on-demand `ddcutil` CLI invocations (`--noconfig --syslog=NEVER`
//!   with `--terse`, `--bus`, `--skip-ddc-checks`, `--noverify`, `--sleep-multiplier`), serialized
//!   per bus with failure/permission cooldown backoff so sleeping/MST monitors never spam `journald`
//!   or leak zombie processes.
//! - Lock-free `<1ms` (`AtomicU8`) state cache and single-slot coalesced background writer
//!   (`BrightnessController`) so rapid 160Hz slider drags and media keys never stall the UI thread.
//!
//! ## What This Module Does NOT Own
//! - Niri display layout configuration (`niri.rs`) or hardware gamma/night-light LUTs (`selandia-wayland`).
//! - Raw `/dev/i2c-N` userspace MCCS I2C ioctls (explicitly deferred out of Phase 1 slim scope).
//!
//! ## Degradation & Safety Boundaries
//! - Missing `ddcutil` binary, absent backlights, or unreadable I2C permissions cleanly degrade to
//!   `BrightnessBackend::Unavailable` / `BrightnessError::NoDisplayAvailable` without panicking or
//!   blocking shell/Studio startup.
//! - Laptop sysfs writes clamp raw values to `>= 1` whenever `percent > 0` so panels never go black
//!   at `1%`.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI16, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::watch;

/// VESA MCCS VCP feature opcode `0x10` (Luminance / Brightness).
pub const VCP_FEATURE_LUMINANCE: u8 = 0x10;

/// Maximum bytes drained from `ddcutil` stdout/stderr per invocation (prevents unbounded growth).
const MAX_CLI_CAPTURE_BYTES: usize = 64 * 1024;
const DDC_DETECT_TIMEOUT: Duration = Duration::from_millis(3_000);
const DDC_GET_FAST_TIMEOUT: Duration = Duration::from_millis(2_500);
const DDC_GET_FULL_TIMEOUT: Duration = Duration::from_millis(3_000);
const DDC_SET_TIMEOUT: Duration = Duration::from_millis(1_500);
const DDC_FAILURE_COOLDOWN: Duration = Duration::from_secs(30);
const DDC_FAILURE_THRESHOLD: u8 = 3;

#[derive(Debug, Error)]
pub enum BrightnessError {
    #[error("no backlight or DDC/CI display available")]
    NoDisplayAvailable,

    #[error("sysfs backlight I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("ddcutil CLI error ({status}) on {target}")]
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

/// Return `true` if the `ddcutil` CLI binary is executable in the current `PATH` (zero subprocesses).
pub fn ddcutil_cli_available() -> bool {
    find_ddcutil_bin().is_some()
}

/// Zero-spawn lookup for an executable `ddcutil` binary along `$PATH`.
fn find_ddcutil_bin() -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join("ddcutil");
        if let Ok(meta) = fs::metadata(&candidate)
            && meta.is_file()
            && (meta.permissions().mode() & 0o111) != 0
        {
            return Some(candidate);
        }
    }
    None
}

/// Discover `/sys/class/backlight/*` first; when empty (desktop workstation), auto-discover
/// connected DRM connectors with `/sys/class/drm/card*-*/ddc` (`i2c-N`) symlinks or `/dev/i2c-*`
/// buses if the on-demand `ddcutil` CLI is installed.
pub fn detect_brightness_backend() -> BrightnessBackend {
    if let Some(sysfs) = detect_sysfs_backlight(Path::new("/sys/class/backlight")) {
        return sysfs;
    }
    if find_ddcutil_bin().is_none() {
        return BrightnessBackend::Unavailable;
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

/// Dynamically scan `dev_root` (normally `/dev`) for any `i2c-<digits>` node (including high GPU
/// I2C buses like `/dev/i2c-29`, not just `i2c-0`/`i2c-1`).
fn has_any_i2c_dev_in(dev_root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dev_root) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(s) = name.to_str()
            && let Some(digits) = s.strip_prefix("i2c-")
            && !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    false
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

fn ddc_detected_bus_cache() -> &'static Mutex<Option<i32>> {
    static BUS_CACHE: OnceLock<Mutex<Option<i32>>> = OnceLock::new();
    BUS_CACHE.get_or_init(|| Mutex::new(None))
}

fn scale_percent_to_vcp(percent: u8, max_raw: u32) -> (u8, u8) {
    let clamped_pct = u32::from(percent.min(100));
    let effective_max = max_raw.max(100).min(u32::from(u16::MAX));
    let raw = ((clamped_pct * effective_max + 50) / 100).min(effective_max) as u16;
    ((raw >> 8) as u8, (raw & 0xFF) as u8)
}

#[derive(Default)]
struct DdcBusGuardState {
    consecutive_failures: u8,
    cooldown_until: Option<Instant>,
}

impl DdcBusGuardState {
    fn check_cooldown(&self, now: Instant) -> Result<(), BrightnessError> {
        if let Some(until) = self.cooldown_until
            && now < until
        {
            return Err(BrightnessError::Ddc {
                status: -11,
                target: "ddcutil bus in failure cooldown".into(),
            });
        }
        Ok(())
    }

    fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.cooldown_until = None;
    }

    fn record_failure(&mut self, now: Instant, is_permission_denied: bool) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if is_permission_denied || self.consecutive_failures >= DDC_FAILURE_THRESHOLD {
            self.cooldown_until = Some(now + DDC_FAILURE_COOLDOWN);
        }
    }
}

type DdcBusGuard = Arc<Mutex<DdcBusGuardState>>;
type DdcBusGuardMap = Mutex<HashMap<Option<i32>, DdcBusGuard>>;

fn ddc_bus_guards() -> &'static DdcBusGuardMap {
    static GUARDS: OnceLock<DdcBusGuardMap> = OnceLock::new();
    GUARDS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ddc_bus_guard(i2c_bus: Option<i32>) -> Result<DdcBusGuard, BrightnessError> {
    let mut map = ddc_bus_guards().lock().map_err(|_| BrightnessError::Ddc {
        status: -1,
        target: "ddc_bus_guards mutex poisoned".into(),
    })?;
    Ok(Arc::clone(
        map.entry(i2c_bus)
            .or_insert_with(|| Arc::new(Mutex::new(DdcBusGuardState::default()))),
    ))
}

struct CliRunOutput {
    status_code: i32,
    stdout: String,
    stderr: String,
}

fn read_bounded(mut reader: impl Read) -> String {
    let mut buf = Vec::new();
    let mut limited = reader.by_ref().take(MAX_CLI_CAPTURE_BYTES as u64);
    let _ = limited.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

fn kill_process_group_and_reap(child: &mut std::process::Child) {
    let pid = child.id() as libc::pid_t;
    if pid > 0 {
        // SAFETY: Child was spawned with `.process_group(0)`, so `-pid` targets only the isolated
        // subprocess group (the child plus any descendants holding stdout/stderr pipes open).
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Spawn `bin` with `args`, bounded stdout/stderr draining, and strict timeout kill + reap.
fn run_ddcutil_cli(
    bin: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<CliRunOutput, BrightnessError> {
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                BrightnessError::NoDisplayAvailable
            } else {
                BrightnessError::Ddc {
                    status: err.raw_os_error().unwrap_or(-1),
                    target: format!("spawn {}: {err}", bin.display()),
                }
            }
        })?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_handle = std::thread::spawn(move || stdout_pipe.map(read_bounded).unwrap_or_default());
    let stderr_handle = std::thread::spawn(move || stderr_pipe.map(read_bounded).unwrap_or_default());

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(exit_status)) => break exit_status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_process_group_and_reap(&mut child);
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(BrightnessError::Ddc {
                        status: -110,
                        target: format!("ddcutil timed out after {}ms", timeout.as_millis()),
                    });
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                kill_process_group_and_reap(&mut child);
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(BrightnessError::Ddc {
                    status: err.raw_os_error().unwrap_or(-1),
                    target: format!("wait ddcutil: {err}"),
                });
            }
        }
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    let status_code = status.code().unwrap_or(-1);
    Ok(CliRunOutput {
        status_code,
        stdout,
        stderr,
    })
}

fn output_is_permission_denied(stdout: &str, stderr: &str) -> bool {
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    combined.contains("permission denied")
        || combined.contains("eacces")
        || combined.contains("not accessible")
}

/// Parse the first `/dev/i2c-<N>` bus number from `ddcutil detect [--terse]` output.
fn parse_ddcutil_detect_bus(stdout: &str) -> Option<i32> {
    for line in stdout.lines() {
        let Some(pos) = line.find("/dev/i2c-") else {
            continue;
        };
        let rest = &line[pos + "/dev/i2c-".len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(bus) = digits.parse::<i32>() {
            return Some(bus);
        }
    }
    None
}

/// Parse `ddcutil --terse getvcp 10` output: `VCP 10 C <cur> <max>`.
fn parse_ddcutil_vcp10_terse(stdout: &str) -> Option<(u32, u32)> {
    for line in stdout.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 5 {
            continue;
        }
        if !tokens[0].eq_ignore_ascii_case("VCP") {
            continue;
        }
        let code = tokens[1]
            .trim_start_matches("0x")
            .trim_start_matches("0X");
        if !code.eq_ignore_ascii_case("10") {
            continue;
        }
        if !tokens[2].eq_ignore_ascii_case("C") {
            continue;
        }
        let cur = tokens[3].parse::<u32>().ok()?;
        let max = tokens[4].parse::<u32>().ok()?;
        if max == 0 {
            return None;
        }
        return Some((cur.min(max), max));
    }
    None
}

fn ddc_resolve_bus(bin: &Path, i2c_bus: Option<i32>) -> Result<i32, BrightnessError> {
    if let Some(bus) = i2c_bus {
        return Ok(bus);
    }
    if let Ok(guard) = ddc_detected_bus_cache().lock()
        && let Some(cached) = *guard
    {
        return Ok(cached);
    }
    let out = run_ddcutil_cli(
        bin,
        &["--noconfig", "--syslog=NEVER", "--terse", "detect"],
        DDC_DETECT_TIMEOUT,
    )?;
    if out.status_code != 0 {
        return Err(BrightnessError::Ddc {
            status: out.status_code,
            target: format!("ddcutil detect: {}", out.stderr.trim()),
        });
    }
    let bus = parse_ddcutil_detect_bus(&out.stdout).ok_or(BrightnessError::NoDisplayAvailable)?;
    if let Ok(mut guard) = ddc_detected_bus_cache().lock() {
        *guard = Some(bus);
    }
    Ok(bus)
}

fn ddc_get_brightness_vcp10(i2c_bus: Option<i32>) -> Result<u8, BrightnessError> {
    let bin = find_ddcutil_bin().ok_or(BrightnessError::NoDisplayAvailable)?;
    let guard_arc = ddc_bus_guard(i2c_bus)?;
    let mut state = guard_arc.lock().map_err(|_| BrightnessError::Ddc {
        status: -1,
        target: format!("ddc_bus_guard(bus={i2c_bus:?}) poisoned"),
    })?;
    let now = Instant::now();
    state.check_cooldown(now)?;

    let bus = match ddc_resolve_bus(&bin, i2c_bus) {
        Ok(b) => b,
        Err(err) => {
            state.record_failure(Instant::now(), false);
            return Err(err);
        }
    };
    let bus_str = bus.to_string();
    let fast_args = [
        "--noconfig",
        "--syslog=NEVER",
        "--bus",
        bus_str.as_str(),
        "--terse",
        "--skip-ddc-checks",
        "--sleep-multiplier=0.5",
        "getvcp",
        "10",
    ];
    let first = run_ddcutil_cli(&bin, &fast_args, DDC_GET_FAST_TIMEOUT);
    let out = match first {
        Ok(res) if res.status_code == 0 => res,
        Ok(res) if output_is_permission_denied(&res.stdout, &res.stderr) => {
            state.record_failure(Instant::now(), true);
            return Err(BrightnessError::Ddc {
                status: res.status_code,
                target: format!("ddcutil getvcp 10 (bus {bus}): {}", res.stderr.trim()),
            });
        }
        Ok(_) | Err(_) => {
            // Retry once with standard DDC checks/timings for picky DP-Aux/MST monitors.
            let full_args = [
                "--noconfig",
                "--syslog=NEVER",
                "--bus",
                bus_str.as_str(),
                "--terse",
                "getvcp",
                "10",
            ];
            match run_ddcutil_cli(&bin, &full_args, DDC_GET_FULL_TIMEOUT) {
                Ok(res) => res,
                Err(err) => {
                    state.record_failure(Instant::now(), false);
                    return Err(err);
                }
            }
        }
    };

    if out.status_code != 0 {
        let perm = output_is_permission_denied(&out.stdout, &out.stderr);
        state.record_failure(Instant::now(), perm);
        return Err(BrightnessError::Ddc {
            status: out.status_code,
            target: format!("ddcutil getvcp 10 (bus {bus}): {}", out.stderr.trim()),
        });
    }

    let Some((cur, max)) = parse_ddcutil_vcp10_terse(&out.stdout) else {
        state.record_failure(Instant::now(), false);
        return Err(BrightnessError::Ddc {
            status: -2,
            target: format!("unexpected ddcutil getvcp 10 output: {}", out.stdout.trim()),
        });
    };

    state.record_success();
    cache_ddc_vcp10_max(i2c_bus, max);
    cache_ddc_vcp10_max(Some(bus), max);
    let pct = ((u64::from(cur) * 100 + u64::from(max) / 2) / u64::from(max)).min(100) as u8;
    Ok(pct)
}

fn ddc_set_brightness_vcp10(i2c_bus: Option<i32>, percent: u8) -> Result<(), BrightnessError> {
    let bin = find_ddcutil_bin().ok_or(BrightnessError::NoDisplayAvailable)?;
    let guard_arc = ddc_bus_guard(i2c_bus)?;
    let mut state = guard_arc.lock().map_err(|_| BrightnessError::Ddc {
        status: -1,
        target: format!("ddc_bus_guard(bus={i2c_bus:?}) poisoned"),
    })?;
    let now = Instant::now();
    state.check_cooldown(now)?;

    let bus = match ddc_resolve_bus(&bin, i2c_bus) {
        Ok(b) => b,
        Err(err) => {
            state.record_failure(Instant::now(), false);
            return Err(err);
        }
    };
    let max_raw = cached_ddc_vcp10_max(i2c_bus)
        .or_else(|| cached_ddc_vcp10_max(Some(bus)))
        .unwrap_or(100);
    let (sh, sl) = scale_percent_to_vcp(percent, max_raw);
    let raw_val = (u16::from(sh) << 8) | u16::from(sl);
    let bus_str = bus.to_string();
    let val_str = raw_val.to_string();

    let args = [
        "--noconfig",
        "--syslog=NEVER",
        "--bus",
        bus_str.as_str(),
        "--noverify",
        "--sleep-multiplier=0.2",
        "setvcp",
        "10",
        val_str.as_str(),
    ];
    let out = match run_ddcutil_cli(&bin, &args, DDC_SET_TIMEOUT) {
        Ok(res) => res,
        Err(err) => {
            state.record_failure(Instant::now(), false);
            return Err(err);
        }
    };
    if out.status_code != 0 {
        let perm = output_is_permission_denied(&out.stdout, &out.stderr);
        state.record_failure(Instant::now(), perm);
        return Err(BrightnessError::Ddc {
            status: out.status_code,
            target: format!(
                "ddcutil setvcp 10 {raw_val} (bus {bus}): {}",
                out.stderr.trim()
            ),
        });
    }
    state.record_success();
    Ok(())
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
/// coalesced background worker so 160Hz GTK4 slider drags never block on sysfs or `ddcutil` CLI calls.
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
                    if stopped_writer.load(Ordering::Acquire) {
                        break;
                    }
                    if !coalesce_window.is_zero() {
                        tokio::time::sleep(coalesce_window).await;
                    }
                    if stopped_writer.load(Ordering::Acquire) {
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
            backend: backend_arc,
            cached_percent,
            initialized,
            pending_delta,
            write_tx,
            percent_tx,
            _shutdown_guard: Arc::new(BrightnessShutdownGuard { stopped }),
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
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn cached_slider_responds_under_1ms_with_write_coalescing() {
        let tmp = make_temp_dir("selandia-backlight-test");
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
    fn live_host_detects_backlight_or_ddc_bus_and_reads_vcp10_readonly() {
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
        assert_eq!(scale_percent_to_vcp(50, 1000), (0x01, 0xF4));
        assert_eq!(scale_percent_to_vcp(100, 1000), (0x03, 0xE8));
        assert_eq!(scale_percent_to_vcp(100, 65535), (0xFF, 0xFF));
        assert_eq!(scale_percent_to_vcp(250, 255), (0, 255));
    }

    #[test]
    fn ddcutil_terse_and_detect_parsers_handle_valid_and_malformed_lines() {
        assert_eq!(parse_ddcutil_vcp10_terse("VCP 10 C 75 100\n"), Some((75, 100)));
        assert_eq!(
            parse_ddcutil_vcp10_terse("VCP 0x10 C 420 1000\n"),
            Some((420, 1000))
        );
        assert_eq!(parse_ddcutil_vcp10_terse("VCP 10 C 120 100\n"), Some((100, 100)));
        assert_eq!(parse_ddcutil_vcp10_terse("VCP 10 C 50 0\n"), None);
        assert_eq!(parse_ddcutil_vcp10_terse("VCP 10 ERR\n"), None);
        assert_eq!(parse_ddcutil_vcp10_terse("VCP 12 C 50 100\n"), None);
        assert_eq!(parse_ddcutil_vcp10_terse("Unsupported feature code\n"), None);

        let detect_out = "\
Display 1
   I2C bus:             /dev/i2c-29
   DRM connector:       card0-DP-1
   Monitor:             DEL:Dell U2723QE:XYZ
";
        assert_eq!(parse_ddcutil_detect_bus(detect_out), Some(29));
        assert_eq!(parse_ddcutil_detect_bus("No displays found\n"), None);
    }

    #[test]
    fn dynamic_i2c_dev_scan_detects_high_numbered_gpu_buses() {
        let tmp = make_temp_dir("selandia-i2c-scan");
        assert!(!has_any_i2c_dev_in(&tmp));
        fs::write(tmp.join("i2c-bad"), "").unwrap();
        assert!(!has_any_i2c_dev_in(&tmp));
        fs::write(tmp.join("i2c-29"), "").unwrap();
        assert!(has_any_i2c_dev_in(&tmp));
        let _ = fs::remove_dir_all(&tmp);
    }

    fn write_executable_script(path: &Path, contents: &str) {
        use std::io::Write;
        let mut file = fs::File::create(path).expect("create fake ddcutil script");
        file.write_all(contents.as_bytes())
            .expect("write fake ddcutil script");
        file.sync_all().expect("sync fake ddcutil script");
        drop(file);
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .expect("chmod fake ddcutil script");
    }

    fn run_ddcutil_cli_retry_etxtbsy(
        bin: &Path,
        args: &[&str],
        timeout: Duration,
    ) -> Result<CliRunOutput, BrightnessError> {
        const MAX_TRIES: usize = 5;
        for attempt in 0..MAX_TRIES {
            match run_ddcutil_cli(bin, args, timeout) {
                Err(BrightnessError::Ddc { status, .. })
                    if status == libc::ETXTBSY && attempt + 1 < MAX_TRIES =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                other => return other,
            }
        }
        unreachable!("loop returns on final attempt")
    }

    #[test]
    fn ddcutil_cli_runner_handles_happy_path_timeout_reap_missing_binary_and_cooldown() {
        let tmp = make_temp_dir("selandia-ddc-cli");
        let ok_script = tmp.join("fake-ddcutil-ok.sh");
        write_executable_script(&ok_script, "#!/bin/sh\necho 'VCP 10 C 64 100'\n");

        let res = run_ddcutil_cli_retry_etxtbsy(
            &ok_script,
            &["--terse", "getvcp", "10"],
            Duration::from_secs(2),
        )
        .expect("fake ddcutil ok");
        assert_eq!(res.status_code, 0);
        assert_eq!(parse_ddcutil_vcp10_terse(&res.stdout), Some((64, 100)));

        let slow_script = tmp.join("fake-ddcutil-hang.sh");
        write_executable_script(&slow_script, "#!/bin/sh\nsleep 10\n");
        let t0 = Instant::now();
        let err = run_ddcutil_cli_retry_etxtbsy(&slow_script, &[], Duration::from_millis(80))
            .err()
            .expect("hanging script must time out");
        assert!(matches!(err, BrightnessError::Ddc { status: -110, .. }));
        assert!(t0.elapsed() < Duration::from_secs(2));

        let missing_err = run_ddcutil_cli_retry_etxtbsy(
            &tmp.join("does-not-exist"),
            &[],
            Duration::from_millis(100),
        )
        .err()
        .expect("missing binary must return NoDisplayAvailable");
        assert!(matches!(missing_err, BrightnessError::NoDisplayAvailable));

        // Cooldown backoff activates immediately on EACCES and after 3 consecutive transient errors.
        let mut guard = DdcBusGuardState::default();
        let t = Instant::now();
        assert!(guard.check_cooldown(t).is_ok());
        guard.record_failure(t, false);
        guard.record_failure(t, false);
        assert!(guard.check_cooldown(t).is_ok());
        guard.record_failure(t, false);
        assert!(guard.check_cooldown(t).is_err());
        guard.record_success();
        assert!(guard.check_cooldown(t).is_ok());
        guard.record_failure(t, true);
        assert!(guard.check_cooldown(t).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn brightness_step_before_initial_probe_does_not_clobber_hardware_to_95() {
        let tmp = make_temp_dir("selandia-backlight-step");
        fs::write(tmp.join("max_brightness"), "1000\n").unwrap();
        fs::write(tmp.join("brightness"), "400\n").unwrap();

        let backend = BrightnessBackend::SysfsBacklight {
            device_name: "intel_backlight".into(),
            sysfs_dir: tmp.clone(),
            max_raw: 1000,
        };
        let ctrl = BrightnessController::spawn_with_backend(backend, Duration::from_millis(15));
        let _ = ctrl.step(-5);

        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(ctrl.get_percent(), 35);
        assert_eq!(
            fs::read_to_string(tmp.join("brightness")).unwrap().trim(),
            "350"
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unavailable_controller_and_concurrent_bursts_work_safely() {
        let unavail = BrightnessController::unavailable();
        assert!(matches!(unavail.backend(), BrightnessBackend::Unavailable));
        assert_eq!(unavail.get_percent(), 100);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let tmp = make_temp_dir("selandia-bright-burst");
            fs::write(tmp.join("max_brightness"), "1000\n").unwrap();
            fs::write(tmp.join("brightness"), "500\n").unwrap();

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
            assert_eq!(
                ctrl.get_percent(),
                60,
                "40 concurrent +1 steps from 20 must equal 60"
            );
            assert_eq!(ctrl.step(i16::MAX), 100);
            assert_eq!(ctrl.step(i16::MIN), 0);

            drop(ctrl);
            let _ = fs::remove_dir_all(&tmp);
        });
    }
}
