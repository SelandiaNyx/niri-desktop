//! Pure-Rust VESA DDC/CI 1.1 protocol client over Linux `/dev/i2c-<N>` (`ioctl(I2C_SLAVE, 0x37)`).
//!
//! - **What this file owns**:
//!   - Pure packet framing/parsing for MCCS `Get VCP Feature` and `Set VCP Feature`
//!     ([`encode_vcp_get_request`], [`encode_vcp_set_request`], [`parse_vcp_get_reply`]).
//!   - Dynamic `/dev/i2c-<N>` bus enumeration ([`enumerate_i2c_bus_numbers_in`]).
//!   - Per-bus serialized I2C I/O with spec-compliant write→read wait (`45 ms`), inter-command
//!     pacing (`50 ms`), transient retry, and failure/permission cooldown ([`DdcBusGuardState`]).
//! - **Explicitly does NOT own**: `/sys/class/backlight` or `logind` brightness (`mod.rs`),
//!   or any external `ddcutil` CLI process spawning (fully retired in Wave C-2).
//! - **Safety & degradation boundaries**: Missing `/dev/i2c-*` nodes or `EACCES`/`EPERM` permissions
//!   return typed [`BrightnessError`] values and trigger a `30 s` cooldown without crashing or
//!   spamming logs.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::BrightnessError;

/// VESA DDC/CI 7-bit I2C slave address (`0x37`; write byte `0x6E`).
pub const DDC_CI_SLAVE_ADDR: u16 = 0x37;
/// 8-bit shifted write address used as the seed for request XOR checksums (`0x37 << 1`).
const DDC_CI_WRITE_ADDR: u8 = 0x6E;
/// Virtual host source address byte specified by VESA DDC/CI 1.1.
const DDC_CI_HOST_SRC_ADDR: u8 = 0x51;
/// Virtual host address seed for reply XOR checksum validation (`0x50`).
const DDC_CI_REPLY_CHK_SEED: u8 = 0x50;
/// Linux `i2c-dev` `I2C_SLAVE` ioctl request number (`<linux/i2c-dev.h>`).
const I2C_SLAVE_IOCTL: libc::Ioctl = 0x0703;

const DDC_GET_READ_DELAY: Duration = Duration::from_millis(45);
const DDC_MIN_COMMAND_GAP: Duration = Duration::from_millis(50);
const DDC_RETRY_DELAY: Duration = Duration::from_millis(50);
const DDC_MAX_ATTEMPTS: usize = 3;
const DDC_FAILURE_COOLDOWN: Duration = Duration::from_secs(30);
const DDC_FAILURE_THRESHOLD: u8 = 3;
const MAX_I2C_BUSES: usize = 256;

/// Encode a 5-byte VESA DDC/CI `Get VCP Feature` request payload (sent to slave `0x37`).
pub fn encode_vcp_get_request(vcp_code: u8) -> [u8; 5] {
    let chk = DDC_CI_WRITE_ADDR ^ DDC_CI_HOST_SRC_ADDR ^ 0x82 ^ 0x01 ^ vcp_code;
    [DDC_CI_HOST_SRC_ADDR, 0x82, 0x01, vcp_code, chk]
}

/// Encode a 7-byte VESA DDC/CI `Set VCP Feature` request payload (sent to slave `0x37`).
pub fn encode_vcp_set_request(vcp_code: u8, val_h: u8, val_l: u8) -> [u8; 7] {
    let chk = DDC_CI_WRITE_ADDR ^ DDC_CI_HOST_SRC_ADDR ^ 0x84 ^ 0x03 ^ vcp_code ^ val_h ^ val_l;
    [DDC_CI_HOST_SRC_ADDR, 0x84, 0x03, vcp_code, val_h, val_l, chk]
}

/// Parse and XOR-verify an 11-byte VESA DDC/CI `VCP Feature Reply` returning `(cur, max)`.
pub fn parse_vcp_get_reply(buf: &[u8], expected_vcp: u8) -> Result<(u16, u16), BrightnessError> {
    if buf.len() < 11 {
        return Err(BrightnessError::Ddc {
            status: -2,
            target: format!("truncated DDC/CI reply ({} bytes < 11)", buf.len()),
        });
    }
    if buf[0] != DDC_CI_WRITE_ADDR {
        return Err(BrightnessError::Ddc {
            status: -2,
            target: format!("unexpected DDC/CI source byte {:#04x}", buf[0]),
        });
    }
    let payload_len = buf[1] & 0x7F;
    if payload_len < 8 {
        return Err(BrightnessError::Ddc {
            status: -2,
            target: format!("short DDC/CI reply length {payload_len}"),
        });
    }
    let expected_chk = buf[..10]
        .iter()
        .fold(DDC_CI_REPLY_CHK_SEED, |acc, &b| acc ^ b);
    if buf[10] != expected_chk {
        return Err(BrightnessError::Ddc {
            status: -74,
            target: format!(
                "DDC/CI reply XOR checksum mismatch (got {:#04x}, expected {:#04x})",
                buf[10], expected_chk
            ),
        });
    }
    if buf[2] != 0x02 {
        return Err(BrightnessError::Ddc {
            status: -2,
            target: format!("unexpected DDC/CI reply opcode {:#04x}", buf[2]),
        });
    }
    if buf[3] != 0x00 {
        return Err(BrightnessError::Ddc {
            status: -5,
            target: format!("DDC/CI VCP {expected_vcp:#04x} unsupported (rc={:#04x})", buf[3]),
        });
    }
    if buf[4] != expected_vcp {
        return Err(BrightnessError::Ddc {
            status: -2,
            target: format!(
                "DDC/CI reply VCP mismatch (got {:#04x}, expected {expected_vcp:#04x})",
                buf[4]
            ),
        });
    }
    let max_val = u16::from_be_bytes([buf[6], buf[7]]);
    if max_val == 0 {
        return Err(BrightnessError::Ddc {
            status: -2,
            target: "DDC/CI VCP reply reported max=0".into(),
        });
    }
    let cur_val = u16::from_be_bytes([buf[8], buf[9]]);
    Ok((cur_val.min(max_val), max_val))
}

/// Enumerate all numeric `i2c-<N>` bus numbers in `dev_root` (typically `/dev`), sorted ascending.
pub fn enumerate_i2c_bus_numbers_in(dev_root: &Path) -> Vec<i32> {
    let Ok(entries) = fs::read_dir(dev_root) else {
        return Vec::new();
    };
    let mut buses: Vec<i32> = entries
        .flatten()
        .take(4096)
        .filter_map(|entry| {
            let name = entry.file_name();
            let s = name.to_str()?;
            let digits = s.strip_prefix("i2c-")?;
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            digits.parse::<i32>().ok()
        })
        .collect();
    buses.sort_unstable();
    buses.truncate(MAX_I2C_BUSES);
    buses
}

/// Return `true` if `dev_root` contains at least one `i2c-<digits>` device node.
pub fn has_any_i2c_dev_in(dev_root: &Path) -> bool {
    !enumerate_i2c_bus_numbers_in(dev_root).is_empty()
}

pub(crate) fn scale_percent_to_vcp(percent: u8, max_raw: u32) -> (u8, u8) {
    let clamped_pct = u32::from(percent.min(100));
    let effective_max = max_raw.max(100).min(u32::from(u16::MAX));
    let raw = ((clamped_pct * effective_max + 50) / 100).min(effective_max) as u16;
    ((raw >> 8) as u8, (raw & 0xFF) as u8)
}

#[derive(Default)]
pub(crate) struct DdcBusGuardState {
    consecutive_failures: u8,
    cooldown_until: Option<Instant>,
    last_command_at: Option<Instant>,
}

impl DdcBusGuardState {
    pub(crate) fn check_cooldown(&self, now: Instant) -> Result<(), BrightnessError> {
        if let Some(until) = self.cooldown_until
            && now < until
        {
            return Err(BrightnessError::Ddc {
                status: -11,
                target: "DDC/CI I2C bus in failure cooldown".into(),
            });
        }
        Ok(())
    }

    pub(crate) fn pace_before_command(&self) {
        if let Some(last) = self.last_command_at {
            let elapsed = last.elapsed();
            if elapsed < DDC_MIN_COMMAND_GAP {
                std::thread::sleep(DDC_MIN_COMMAND_GAP - elapsed);
            }
        }
    }

    pub(crate) fn mark_command_sent(&mut self) {
        self.last_command_at = Some(Instant::now());
    }

    pub(crate) fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.cooldown_until = None;
    }

    pub(crate) fn record_failure(&mut self, now: Instant, is_permission_denied: bool) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if is_permission_denied || self.consecutive_failures >= DDC_FAILURE_THRESHOLD {
            self.cooldown_until = Some(now + DDC_FAILURE_COOLDOWN);
        }
    }
}

type DdcBusGuard = Arc<Mutex<DdcBusGuardState>>;
type DdcBusGuardMap = Mutex<HashMap<i32, DdcBusGuard>>;

fn ddc_bus_guards() -> &'static DdcBusGuardMap {
    static GUARDS: OnceLock<DdcBusGuardMap> = OnceLock::new();
    GUARDS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ddc_bus_guard(bus: i32) -> Result<DdcBusGuard, BrightnessError> {
    if bus < 0 {
        return Err(BrightnessError::Ddc { status: -libc::EINVAL, target: format!("invalid I2C bus {bus}") });
    }
    let mut map = ddc_bus_guards().lock().map_err(|_| BrightnessError::Ddc {
        status: -1,
        target: "ddc_bus_guards mutex poisoned".into(),
    })?;
    if map.len() >= MAX_I2C_BUSES && !map.contains_key(&bus) {
        return Err(BrightnessError::Ddc { status: -libc::ENOMEM, target: "ddc_bus_guards table full".into() });
    }
    Ok(Arc::clone(
        map.entry(bus)
            .or_insert_with(|| Arc::new(Mutex::new(DdcBusGuardState::default()))),
    ))
}

fn ddc_vcp10_max_cache() -> &'static Mutex<HashMap<i32, u32>> {
    static CACHE: OnceLock<Mutex<HashMap<i32, u32>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ddc_detected_bus_cache() -> &'static Mutex<Option<i32>> {
    static BUS_CACHE: OnceLock<Mutex<Option<i32>>> = OnceLock::new();
    BUS_CACHE.get_or_init(|| Mutex::new(None))
}

fn cache_ddc_vcp10_max(bus: i32, max_raw: u32) {
    if bus >= 0 && let Ok(mut guard) = ddc_vcp10_max_cache().lock() && (guard.len() < MAX_I2C_BUSES || guard.contains_key(&bus)) {
        guard.insert(bus, max_raw.max(100));
    }
}

fn cached_ddc_vcp10_max(bus: i32) -> Option<u32> {
    ddc_vcp10_max_cache()
        .lock()
        .ok()
        .and_then(|guard| guard.get(&bus).copied())
}

fn is_permission_error(err: &io::Error) -> bool {
    matches!(err.kind(), io::ErrorKind::PermissionDenied)
        || matches!(err.raw_os_error(), Some(libc::EACCES | libc::EPERM))
}

fn is_transient_i2c_error(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(libc::EIO | libc::ENXIO | libc::EREMOTEIO | libc::ETIMEDOUT | libc::EAGAIN)
    )
}

fn open_i2c_ddc_file(bus: i32) -> Result<fs::File, (BrightnessError, bool)> {
    if bus < 0 {
        return Err((BrightnessError::Ddc { status: -libc::EINVAL, target: format!("invalid I2C bus {bus}") }, false));
    }
    let path = format!("/dev/i2c-{bus}");
    let file = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NOFOLLOW).open(&path).map_err(|err| {
        let perm = is_permission_error(&err);
        let status = err.raw_os_error().unwrap_or(-1);
        (BrightnessError::Ddc { status, target: format!("open {path}: {err}") }, perm)
    })?;
    if !file.metadata().map(|m| m.file_type().is_char_device()).unwrap_or(false) {
        return Err((BrightnessError::Ddc { status: -libc::EINVAL, target: format!("non-char I2C node {path}") }, false));
    }
    let fd = file.as_raw_fd();
    // SAFETY: `fd` is a live open `/dev/i2c-<N>` descriptor owned by `file`, and `I2C_SLAVE`
    // (`0x0703`) takes a plain integer 7-bit I2C slave address (`0x37`) with no pointer dereference.
    let rc = unsafe { libc::ioctl(fd, I2C_SLAVE_IOCTL, libc::c_ulong::from(DDC_CI_SLAVE_ADDR)) };
    if rc < 0 {
        let err = io::Error::last_os_error();
        let perm = is_permission_error(&err);
        let status = err.raw_os_error().unwrap_or(-1);
        return Err((
            BrightnessError::Ddc {
                status,
                target: format!("ioctl I2C_SLAVE {path}: {err}"),
            },
            perm,
        ));
    }
    Ok(file)
}

fn i2c_get_vcp_once(bus: i32, vcp_code: u8) -> Result<(u16, u16), (BrightnessError, bool, bool)> {
    let mut file = open_i2c_ddc_file(bus).map_err(|(e, perm)| (e, perm, false))?;
    let req = encode_vcp_get_request(vcp_code);
    let mut last_err = None;
    for attempt in 0..DDC_MAX_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(DDC_RETRY_DELAY);
        }
        if let Err(err) = file.write_all(&req) {
            let perm = is_permission_error(&err);
            let transient = is_transient_i2c_error(&err);
            last_err = Some((
                BrightnessError::Ddc {
                    status: err.raw_os_error().unwrap_or(-1),
                    target: format!("write /dev/i2c-{bus}: {err}"),
                },
                perm,
                transient,
            ));
            if perm || !transient {
                break;
            }
            continue;
        }
        std::thread::sleep(DDC_GET_READ_DELAY);
        let mut reply = [0_u8; 11];
        if let Err(err) = file.read_exact(&mut reply) {
            let perm = is_permission_error(&err);
            let transient = is_transient_i2c_error(&err);
            last_err = Some((
                BrightnessError::Ddc {
                    status: err.raw_os_error().unwrap_or(-1),
                    target: format!("read /dev/i2c-{bus}: {err}"),
                },
                perm,
                transient,
            ));
            if perm || !transient {
                break;
            }
            continue;
        }
        match parse_vcp_get_reply(&reply, vcp_code) {
            Ok(pair) => return Ok(pair),
            Err(err) => {
                // Checksum or framing glitches are occasionally transient on DP-Aux bridges.
                last_err = Some((err, false, true));
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        (
            BrightnessError::Ddc {
                status: -1,
                target: format!("DDC/CI Get VCP failed on /dev/i2c-{bus}"),
            },
            false,
            false,
        )
    }))
}

fn i2c_set_vcp_once(bus: i32, vcp_code: u8, val_h: u8, val_l: u8) -> Result<(), (BrightnessError, bool)> {
    let mut file = open_i2c_ddc_file(bus)?;
    let req = encode_vcp_set_request(vcp_code, val_h, val_l);
    let mut last_err = None;
    for attempt in 0..DDC_MAX_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(DDC_RETRY_DELAY);
        }
        match file.write_all(&req) {
            Ok(()) => return Ok(()),
            Err(err) => {
                let perm = is_permission_error(&err);
                let transient = is_transient_i2c_error(&err);
                last_err = Some((
                    BrightnessError::Ddc {
                        status: err.raw_os_error().unwrap_or(-1),
                        target: format!("write /dev/i2c-{bus}: {err}"),
                    },
                    perm,
                ));
                if perm || !transient {
                    break;
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        (
            BrightnessError::Ddc {
                status: -1,
                target: format!("DDC/CI Set VCP failed on /dev/i2c-{bus}"),
            },
            false,
        )
    }))
}

fn resolve_bus_by_probe(i2c_bus: Option<i32>, vcp_code: u8) -> Result<(i32, Option<(u16, u16)>), BrightnessError> {
    if let Some(bus) = i2c_bus {
        return Ok((bus, None));
    }
    if let Ok(guard) = ddc_detected_bus_cache().lock()
        && let Some(cached) = *guard
    {
        return Ok((cached, None));
    }
    let buses = enumerate_i2c_bus_numbers_in(Path::new("/dev"));
    for bus in buses {
        let Ok(guard_arc) = ddc_bus_guard(bus) else {
            continue;
        };
        let Ok(mut state) = guard_arc.lock() else {
            continue;
        };
        if state.check_cooldown(Instant::now()).is_err() {
            continue;
        }
        state.pace_before_command();
        let res = i2c_get_vcp_once(bus, vcp_code);
        state.mark_command_sent();
        match res {
            Ok(pair) => {
                state.record_success();
                cache_ddc_vcp10_max(bus, u32::from(pair.1));
                if let Ok(mut cached) = ddc_detected_bus_cache().lock() {
                    *cached = Some(bus);
                }
                return Ok((bus, Some(pair)));
            }
            Err((_err, perm, _)) => {
                state.record_failure(Instant::now(), perm);
            }
        }
    }
    Err(BrightnessError::NoDisplayAvailable)
}

/// Read VCP `0x10` brightness percentage (`0..=100`) directly over `/dev/i2c-<N>`.
pub(crate) fn ddc_get_brightness_vcp10(i2c_bus: Option<i32>) -> Result<u8, BrightnessError> {
    let (bus, prefetched) = resolve_bus_by_probe(i2c_bus, super::VCP_FEATURE_LUMINANCE)?;
    let (cur, max) = if let Some(pair) = prefetched {
        pair
    } else {
        let guard_arc = ddc_bus_guard(bus)?;
        let mut state = guard_arc.lock().map_err(|_| BrightnessError::Ddc {
            status: -1,
            target: format!("ddc_bus_guard(bus={bus}) poisoned"),
        })?;
        state.check_cooldown(Instant::now())?;
        state.pace_before_command();
        let res = i2c_get_vcp_once(bus, super::VCP_FEATURE_LUMINANCE);
        state.mark_command_sent();
        match res {
            Ok(pair) => {
                state.record_success();
                pair
            }
            Err((err, perm, _)) => {
                state.record_failure(Instant::now(), perm);
                return Err(err);
            }
        }
    };
    cache_ddc_vcp10_max(bus, u32::from(max));
    let pct = ((u64::from(cur) * 100 + u64::from(max) / 2) / u64::from(max).max(1)).min(100) as u8;
    Ok(pct)
}

/// Write VCP `0x10` brightness percentage (`0..=100`) directly over `/dev/i2c-<N>`.
pub(crate) fn ddc_set_brightness_vcp10(i2c_bus: Option<i32>, percent: u8) -> Result<(), BrightnessError> {
    let (bus, _) = resolve_bus_by_probe(i2c_bus, super::VCP_FEATURE_LUMINANCE)?;
    let guard_arc = ddc_bus_guard(bus)?;
    let mut state = guard_arc.lock().map_err(|_| BrightnessError::Ddc {
        status: -1,
        target: format!("ddc_bus_guard(bus={bus}) poisoned"),
    })?;
    state.check_cooldown(Instant::now())?;
    let max_raw = cached_ddc_vcp10_max(bus).unwrap_or(100);
    let (sh, sl) = scale_percent_to_vcp(percent, max_raw);
    state.pace_before_command();
    let res = i2c_set_vcp_once(bus, super::VCP_FEATURE_LUMINANCE, sh, sl);
    state.mark_command_sent();
    match res {
        Ok(()) => {
            state.record_success();
            Ok(())
        }
        Err((err, perm)) => {
            state.record_failure(Instant::now(), perm);
            Err(err)
        }
    }
}
