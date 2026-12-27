//! Dynamic `/sys/class/power_supply/*` laptop battery scanning and capacity-weighted aggregation.
//!
//! Skips peripheral batteries (`scope == "Device"`) and empty modular bays (`present == "0"`),
//! returning `None` cleanly on desktop machines with no system battery.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

const MAX_BATTERY_ATTR_BYTES: usize = 4 * 1024;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

/// Coarse charging state aggregated across all system laptop batteries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryChargeState {
    Charging,
    Discharging,
    Full,
    NotCharging,
    Unknown,
}

impl BatteryChargeState {
    fn from_sysfs(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "charging" => Self::Charging,
            "discharging" => Self::Discharging,
            "full" => Self::Full,
            "not charging" => Self::NotCharging,
            _ => Self::Unknown,
        }
    }

    fn priority(self) -> u8 {
        match self {
            Self::Charging => 4,
            Self::Discharging => 3,
            Self::Full => 2,
            Self::NotCharging => 1,
            Self::Unknown => 0,
        }
    }

    /// Return `true` when AC power is actively charging the battery.
    pub const fn is_charging(self) -> bool {
        matches!(self, Self::Charging)
    }

    /// Return `true` when the battery is critically low (`<= 20%`) and not charging.
    pub const fn is_low_warning(self, percent: u8) -> bool {
        percent <= 20 && !matches!(self, Self::Charging | Self::Full)
    }
}

/// Aggregated hardware battery snapshot read from `/sys/class/power_supply/*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatterySnapshot {
    pub percent: u8,
    pub state: BatteryChargeState,
    pub battery_count: usize,
}

impl BatterySnapshot {
    /// Format the compact tabular-numeral readout (e.g. `"84%"`).
    pub fn percent_label(&self) -> String {
        format!("{}%", self.percent.min(100))
    }

    /// Return a pure single-language charging status descriptor (`zh_CN` / `en_US`).
    pub fn status_label(&self, locale: UiLocale) -> &'static str {
        match self.state {
            BatteryChargeState::Charging => tr(locale, "正在充电", "Charging"),
            BatteryChargeState::Discharging => tr(locale, "电池供电", "On Battery"),
            BatteryChargeState::Full => tr(locale, "已充满", "Fully Charged"),
            BatteryChargeState::NotCharging => tr(locale, "已接电源", "Plugged In"),
            BatteryChargeState::Unknown => tr(locale, "电源状态", "Battery"),
        }
    }
}

/// Internal per-battery parsed sysfs record used for single/multi-battery aggregation.
struct RawBatteryEntry {
    capacity: Option<u8>,
    energy_now: Option<u64>,
    energy_full: Option<u64>,
    state: BatteryChargeState,
}

/// Read a small sysfs UTF-8 attribute up to `max_bytes` without `O_NOFOLLOW` or pre-read
/// `metadata().len()` checks (Linux sysfs reports `st_size = 4096`).
fn read_string_bounded(path: &Path, max_bytes: usize) -> io::Result<String> {
    let file = File::open(path)?;
    let limit = (max_bytes as u64).saturating_add(1);
    let mut buf = Vec::new();
    file.take(limit).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds bounded read limit",
        ));
    }
    String::from_utf8(buf).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

fn read_trimmed_file(path: &Path) -> Option<String> {
    read_string_bounded(path, MAX_BATTERY_ATTR_BYTES)
        .ok()
        .map(|s| s.trim().to_string())
}

fn parse_u64_file(path: &Path) -> Option<u64> {
    read_trimmed_file(path)?.parse::<u64>().ok()
}

fn parse_capacity_file(path: &Path) -> Option<u8> {
    let raw = read_trimmed_file(path)?;
    let val = raw.parse::<i64>().ok()?;
    Some(val.clamp(0, 100) as u8)
}

/// Parse all system laptop batteries under `power_supply_root` (normally `/sys/class/power_supply`).
///
/// Skips entries whose `type` is not `"Battery"` or whose `scope` is `"Device"` (wireless mice,
/// keyboards, controllers, headsets) so desktop peripherals never appear as a fake laptop battery.
/// Returns `None` cleanly on desktops or unreadable directories.
pub fn probe_system_battery_in(power_supply_root: &Path) -> Option<BatterySnapshot> {
    let entries = fs::read_dir(power_supply_root).ok()?;
    let mut batteries: Vec<RawBatteryEntry> = Vec::new();

    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(kind) = read_trimmed_file(&dir.join("type")) else {
            continue;
        };
        if !kind.eq_ignore_ascii_case("Battery") {
            continue;
        }
        // Exclude peripheral device batteries (mice, headsets, gamepads, styluses).
        if let Some(scope) = read_trimmed_file(&dir.join("scope"))
            && scope.eq_ignore_ascii_case("Device")
        {
            continue;
        }
        // Respect kernel `present` flag when reported (`0` = empty modular battery bay).
        if let Some(present) = read_trimmed_file(&dir.join("present"))
            && present == "0"
        {
            continue;
        }

        let capacity = parse_capacity_file(&dir.join("capacity"));
        // Prefer a matched `energy_*` (µWh) pair, falling back to a matched `charge_*` (µAh) pair
        // so incompatible physical units are never cross-paired.
        let energy_pair = parse_u64_file(&dir.join("energy_now"))
            .zip(parse_u64_file(&dir.join("energy_full")).filter(|&full| full > 0));
        let charge_pair = parse_u64_file(&dir.join("charge_now"))
            .zip(parse_u64_file(&dir.join("charge_full")).filter(|&full| full > 0));
        let (energy_now, energy_full) = match energy_pair.or(charge_pair) {
            Some((now, full)) => (Some(now), Some(full)),
            None => (None, None),
        };

        // Require at least one valid percentage or energy reading so corrupt entries are skipped.
        if capacity.is_none() && (energy_now.is_none() || energy_full.is_none()) {
            continue;
        }

        let state = read_trimmed_file(&dir.join("status"))
            .map(|s| BatteryChargeState::from_sysfs(&s))
            .unwrap_or(BatteryChargeState::Unknown);

        batteries.push(RawBatteryEntry {
            capacity,
            energy_now,
            energy_full,
            state,
        });
    }

    aggregate_battery_entries(&batteries)
}

/// Probe system laptop batteries from the live Linux `/sys/class/power_supply` hierarchy.
pub fn probe_system_battery() -> Option<BatterySnapshot> {
    probe_system_battery_in(Path::new("/sys/class/power_supply"))
}

fn aggregate_battery_entries(entries: &[RawBatteryEntry]) -> Option<BatterySnapshot> {
    if entries.is_empty() {
        return None;
    }

    let mut weighted_now: u128 = 0;
    let mut weighted_full: u128 = 0;
    let mut fallback_sum: u64 = 0;
    let mut fallback_count: u64 = 0;
    let mut best_state = BatteryChargeState::Unknown;

    for b in entries {
        if b.state.priority() > best_state.priority() {
            best_state = b.state;
        }
        if let (Some(now), Some(full)) = (b.energy_now, b.energy_full)
            && full > 0
        {
            weighted_now += u128::from(now.min(full));
            weighted_full += u128::from(full);
        } else if let Some(cap) = b.capacity {
            fallback_sum += u64::from(cap.min(100));
            fallback_count += 1;
        }
    }

    let percent = if weighted_full > 0 && fallback_count == 0 {
        ((weighted_now * 100 + weighted_full / 2) / weighted_full).min(100) as u8
    } else if weighted_full > 0 {
        // Mixed entries where one exposes energy_full and another only exposes capacity:
        // average the percentage of each battery cleanly so neither is dropped.
        let mut sum: u64 = 0;
        let mut cnt: u64 = 0;
        for b in entries {
            let pct = if let (Some(now), Some(full)) = (b.energy_now, b.energy_full)
                && full > 0
            {
                ((u128::from(now.min(full)) * 100 + u128::from(full) / 2) / u128::from(full))
                    .min(100) as u64
            } else if let Some(cap) = b.capacity {
                u64::from(cap.min(100))
            } else {
                continue;
            };
            sum += pct;
            cnt += 1;
        }
        if cnt == 0 {
            return None;
        }
        ((sum + cnt / 2) / cnt).min(100) as u8
    } else {
        let avg = (fallback_sum + fallback_count / 2).checked_div(fallback_count)?;
        avg.min(100) as u8
    };

    Some(BatterySnapshot {
        percent,
        state: best_state,
        battery_count: entries.len(),
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_temp_dir(tag: &str) -> TempDirGuard {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "niridesk-bat-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        TempDirGuard(dir)
    }

    #[test]
    fn read_string_bounded_enforces_limit_utf8_and_follows_symlinks() {
        let tmp = make_temp_dir("bounded");
        let file = tmp.0.join("capacity");
        fs::write(&file, "85\n").expect("write capacity");
        assert_eq!(read_string_bounded(&file, 3).expect("exact limit"), "85\n");

        let err = read_string_bounded(&file, 2).expect_err("oversize must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        let huge = tmp.0.join("huge");
        fs::write(&huge, vec![b'1'; MAX_BATTERY_ATTR_BYTES + 1]).expect("write huge");
        assert_eq!(read_trimmed_file(&huge), None);

        let bad_utf8 = tmp.0.join("bad_utf8");
        fs::write(&bad_utf8, [0x80, 0x81]).expect("write bad utf8");
        let err = read_string_bounded(&bad_utf8, 16).expect_err("invalid utf8 must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        let link = tmp.0.join("capacity_link");
        symlink(&file, &link).expect("create symlink");
        assert_eq!(read_trimmed_file(&link).as_deref(), Some("85"));
    }
}
