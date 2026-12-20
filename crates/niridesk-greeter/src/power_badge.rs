//! Dynamic multi-battery sysfs probe (`power_badge`) for `niridesk-greeter`.
//!
//! Owns:
//! - Scanning `/sys/class/power_supply/*` dynamically at login time with ZERO hardcoded battery
//!   names (`BAT0`/`BAT1`), filtering strictly for `type == "Battery"`, skipping peripheral
//!   batteries (`scope == "Device"` such as wireless mice/headsets/gamepads) and empty modular
//!   bays (`present == "0"`).
//! - Energy-weighted (`energy_*` µWh) or charge-weighted (`charge_*` µAh) aggregation across 1+
//!   laptop batteries with graceful fallback to `capacity` percentages and mixed-entry averaging.
//! - Clean display-ready [`BatteryStatus`] flags (`percent`, `charging`, `full`, `low`) and pure
//!   single-language (`zh_CN` / `en_US`) status descriptors.
//!
//! Does NOT own:
//! - System power actions like reboot or poweroff (`power.rs`).
//! - Cairo/Pango badge rendering (`renderer.rs`) or Wayland loop scheduling (`wayland_greeter.rs`).
//! - Any background thread, daemon process, D-Bus connection, PAM secret, or `greetd` IPC state.
//!
//! Safety & degradation invariants:
//! - On desktops (no system battery), unreadable sysfs trees, or corrupt/zero-full kernel files,
//!   returns `None` cleanly so the badge stays hidden without errors or panics.
//! - Zero extra crates and 0.00 MiB persistent daemon cost.

use std::fs;
use std::path::Path;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

/// Default Linux sysfs root for power supply devices.
const DEFAULT_POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";

/// Discharging percentage at or below which the greeter displays a low-battery warning tint.
pub const LOW_BATTERY_THRESHOLD: u8 = 20;

/// Coarse charging state read from a sysfs battery `status` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChargeState {
    Charging,
    Discharging,
    Full,
    NotCharging,
    Unknown,
}

impl ChargeState {
    fn from_sysfs(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "charging" => Self::Charging,
            "discharging" => Self::Discharging,
            "full" => Self::Full,
            "not charging" => Self::NotCharging,
            _ => Self::Unknown,
        }
    }

    /// Precedence when aggregating multiple laptop batteries (matches `niridesk-lock`):
    /// actively `Charging` dominates `Discharging`, which dominates `Full` / `NotCharging`.
    const fn priority(self) -> u8 {
        match self {
            Self::Charging => 4,
            Self::Discharging => 3,
            Self::Full => 2,
            Self::NotCharging => 1,
            Self::Unknown => 0,
        }
    }
}

/// Aggregated hardware battery status rendered as the top-right frosted pill in `niridesk-greeter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryStatus {
    /// Aggregated charge percentage clamped to `0..=100`.
    pub percent: u8,
    /// `true` when at least one system battery reports `Charging`.
    pub charging: bool,
    /// `true` when the aggregated battery state is `Full` (and not actively charging).
    pub full: bool,
    /// `true` when `percent <= LOW_BATTERY_THRESHOLD` and neither charging nor full.
    pub low: bool,
}

impl BatteryStatus {
    /// Construct a normalized [`BatteryStatus`] for tests or `--render-preview` overrides.
    pub const fn from_percent(percent: u8, charging: bool) -> Self {
        let clamped = if percent > 100 { 100 } else { percent };
        let full = !charging && clamped == 100;
        let low = !charging && !full && clamped <= LOW_BATTERY_THRESHOLD;
        Self {
            percent: clamped,
            charging,
            full,
            low,
        }
    }

    /// Format the compact tabular-numeral percentage label (e.g. `"84%"`).
    pub fn percent_label(&self) -> String {
        format!("{}%", self.percent.min(100))
    }

    /// Return a pure single-language descriptor (`zh_CN` / `en_US`) for copy checks and tooling.
    pub fn status_label(&self, locale: UiLocale) -> &'static str {
        if self.charging {
            tr(locale, "正在充电", "Charging")
        } else if self.full {
            tr(locale, "已充满", "Fully Charged")
        } else if self.low {
            tr(locale, "电量较低", "Low Battery")
        } else {
            tr(locale, "电池供电", "On Battery")
        }
    }
}

struct RawBatterySample {
    capacity: Option<u8>,
    energy_now: Option<u64>,
    energy_full: Option<u64>,
    state: ChargeState,
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn parse_u64_file(path: &Path) -> Option<u64> {
    read_trimmed(path)?.parse::<u64>().ok()
}

fn parse_capacity_file(path: &Path) -> Option<u8> {
    let raw = read_trimmed(path)?;
    // Parse as signed integer first so negative corrupt kernel readings clamp to 0 rather than
    // silently rejecting an otherwise readable battery directory or panicking.
    let val = raw.parse::<i64>().ok()?;
    Some(val.clamp(0, 100) as u8)
}

/// Probe system laptop batteries from the live Linux `/sys/class/power_supply` hierarchy.
/// Returns `None` cleanly on desktops or when no readable system battery exists.
pub fn probe_battery_status() -> Option<BatteryStatus> {
    probe_battery_status_in(Path::new(DEFAULT_POWER_SUPPLY_ROOT))
}

/// Probe and aggregate all system laptop batteries under `power_supply_root`.
///
/// Filtering invariants:
/// - Keeps only entries with `type == "Battery"` (case-insensitive).
/// - Skips entries with `scope == "Device"` so wireless mice/keyboards/headsets on desktops
///   never masquerade as a laptop battery.
/// - Skips entries with `present == "0"` (empty hot-swap / modular battery bays).
/// - Skips entries lacking both a valid `capacity` and a valid `(energy_now, energy_full)` or
///   `(charge_now, charge_full)` pair (`full > 0`).
pub fn probe_battery_status_in(power_supply_root: &Path) -> Option<BatteryStatus> {
    let entries = fs::read_dir(power_supply_root).ok()?;
    let mut samples: Vec<RawBatterySample> = Vec::new();

    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(kind) = read_trimmed(&dir.join("type")) else {
            continue;
        };
        if !kind.eq_ignore_ascii_case("Battery") {
            continue;
        }
        if let Some(scope) = read_trimmed(&dir.join("scope"))
            && scope.eq_ignore_ascii_case("Device")
        {
            continue;
        }
        if let Some(present) = read_trimmed(&dir.join("present"))
            && present == "0"
        {
            continue;
        }

        let capacity = parse_capacity_file(&dir.join("capacity"));
        // Prefer `energy_*` (µWh), falling back to `charge_*` (µAh) for capacity-weighted average.
        let energy_now = parse_u64_file(&dir.join("energy_now"))
            .or_else(|| parse_u64_file(&dir.join("charge_now")));
        let energy_full = parse_u64_file(&dir.join("energy_full"))
            .or_else(|| parse_u64_file(&dir.join("charge_full")))
            .filter(|&full| full > 0);

        // Require at least one valid percentage or complete energy/charge pair.
        if capacity.is_none() && (energy_now.is_none() || energy_full.is_none()) {
            continue;
        }

        let state = read_trimmed(&dir.join("status"))
            .map(|s| ChargeState::from_sysfs(&s))
            .unwrap_or(ChargeState::Unknown);

        samples.push(RawBatterySample {
            capacity,
            energy_now,
            energy_full,
            state,
        });
    }

    aggregate_samples(&samples)
}

fn aggregate_samples(samples: &[RawBatterySample]) -> Option<BatteryStatus> {
    if samples.is_empty() {
        return None;
    }

    let mut weighted_now: u128 = 0;
    let mut weighted_full: u128 = 0;
    let mut cap_sum: u64 = 0;
    let mut cap_count: u64 = 0;
    let mut best_state = ChargeState::Unknown;

    for sample in samples {
        if sample.state.priority() > best_state.priority() {
            best_state = sample.state;
        }
        if let (Some(now), Some(full)) = (sample.energy_now, sample.energy_full)
            && full > 0
        {
            // Clamp `now` to `full` so slightly over-calibrated firmware never exceeds 100%.
            weighted_now += u128::from(now.min(full));
            weighted_full += u128::from(full);
        } else if let Some(cap) = sample.capacity {
            cap_sum += u64::from(cap.min(100));
            cap_count += 1;
        }
    }

    let percent = if weighted_full > 0 && cap_count == 0 {
        ((weighted_now * 100 + weighted_full / 2) / weighted_full).min(100) as u8
    } else if weighted_full > 0 {
        // Mixed entries (one reports energy_full, another only capacity): average percentages
        // equally across readable batteries so neither entry is silently dropped.
        let mut sum: u64 = 0;
        let mut count: u64 = 0;
        for sample in samples {
            let pct = if let (Some(now), Some(full)) = (sample.energy_now, sample.energy_full)
                && full > 0
            {
                ((u128::from(now.min(full)) * 100 + u128::from(full) / 2) / u128::from(full))
                    .min(100) as u64
            } else if let Some(cap) = sample.capacity {
                u64::from(cap.min(100))
            } else {
                continue;
            };
            sum += pct;
            count += 1;
        }
        if count == 0 {
            return None;
        }
        ((sum + count / 2) / count).min(100) as u8
    } else {
        let avg = (cap_sum + cap_count / 2).checked_div(cap_count)?;
        avg.min(100) as u8
    };

    let charging = matches!(best_state, ChargeState::Charging);
    let full = matches!(best_state, ChargeState::Full);
    let low = !charging && !full && percent <= LOW_BATTERY_THRESHOLD;

    Some(BatteryStatus {
        percent,
        charging,
        full,
        low,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use niridesk_design::validate_single_language_copy;

    use super::*;

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()))
    }

    fn write_entry(root: &Path, name: &str, files: &[(&str, &str)]) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        for (k, v) in files {
            fs::write(dir.join(k), v).unwrap();
        }
    }

    #[test]
    fn desktop_only_ac_adapter_returns_none() {
        let tmp = unique_temp_dir("niridesk-greeter-bat-ac");
        write_entry(&tmp, "AC0", &[("type", "Mains\n"), ("online", "1\n")]);
        write_entry(&tmp, "USBPD", &[("type", "USB\n"), ("online", "0\n")]);
        assert_eq!(probe_battery_status_in(&tmp), None);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn missing_sysfs_directory_returns_none() {
        assert_eq!(
            probe_battery_status_in(Path::new("/nonexistent/niridesk-greeter-power-supply")),
            None
        );
    }

    #[test]
    fn peripheral_scope_device_is_skipped() {
        let tmp = unique_temp_dir("niridesk-greeter-bat-mouse");
        write_entry(
            &tmp,
            "hidpp_battery_0",
            &[
                ("type", "Battery\n"),
                ("scope", "Device\n"),
                ("capacity", "64\n"),
                ("status", "Discharging\n"),
            ],
        );
        write_entry(
            &tmp,
            "sony_controller_battery",
            &[
                ("type", "battery\n"),
                ("scope", "device\n"),
                ("capacity", "12\n"),
                ("status", "Discharging\n"),
            ],
        );
        assert_eq!(probe_battery_status_in(&tmp), None);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn present_zero_empty_bay_is_skipped() {
        let tmp = unique_temp_dir("niridesk-greeter-bat-empty-bay");
        write_entry(
            &tmp,
            "BAT_EMPTY",
            &[
                ("type", "Battery\n"),
                ("present", "0\n"),
                ("capacity", "0\n"),
                ("status", "Discharging\n"),
            ],
        );
        assert_eq!(probe_battery_status_in(&tmp), None);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn single_battery_capacity_and_clamping() {
        let tmp = unique_temp_dir("niridesk-greeter-bat-clamp");
        write_entry(
            &tmp,
            "BAT0",
            &[
                ("type", "Battery\n"),
                ("capacity", "137\n"),
                ("status", "Full\n"),
            ],
        );
        let st = probe_battery_status_in(&tmp).expect("single battery");
        assert_eq!(st.percent, 100);
        assert!(!st.charging);
        assert!(st.full);
        assert!(!st.low);
        assert_eq!(st.percent_label(), "100%");
        let _ = fs::remove_dir_all(&tmp);

        let tmp_neg = unique_temp_dir("niridesk-greeter-bat-neg");
        write_entry(
            &tmp_neg,
            "BAT0",
            &[
                ("type", "Battery\n"),
                ("capacity", "-5\n"),
                ("status", "Discharging\n"),
            ],
        );
        let st_neg = probe_battery_status_in(&tmp_neg).expect("clamped negative battery");
        assert_eq!(st_neg.percent, 0);
        assert!(st_neg.low);
        let _ = fs::remove_dir_all(&tmp_neg);
    }

    #[test]
    fn non_bat0_battery_name_discovered_dynamically() {
        let tmp = unique_temp_dir("niridesk-greeter-bat-custom");
        write_entry(
            &tmp,
            "CMB2",
            &[
                ("type", "Battery\n"),
                ("scope", "System\n"),
                ("present", "1\n"),
                ("capacity", "73\n"),
                ("status", "Discharging\n"),
            ],
        );
        let st = probe_battery_status_in(&tmp).expect("custom ACPI battery name");
        assert_eq!(st.percent, 73);
        assert!(!st.charging);
        assert!(!st.full);
        assert!(!st.low);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn multi_battery_energy_weighted_aggregation() {
        let tmp = unique_temp_dir("niridesk-greeter-bat-energy");
        // 24Wh pack @ 50% (12Wh remaining) — Full
        write_entry(
            &tmp,
            "BAT0",
            &[
                ("type", "Battery\n"),
                ("energy_now", "12000000\n"),
                ("energy_full", "24000000\n"),
                ("status", "Full\n"),
            ],
        );
        // 72Wh pack @ 100% (72Wh remaining) — Discharging
        write_entry(
            &tmp,
            "BAT1",
            &[
                ("type", "Battery\n"),
                ("energy_now", "72000000\n"),
                ("energy_full", "72000000\n"),
                ("status", "Discharging\n"),
            ],
        );
        // Empty modular bay — must be ignored
        write_entry(
            &tmp,
            "BAT2",
            &[
                ("type", "Battery\n"),
                ("present", "0\n"),
                ("capacity", "0\n"),
            ],
        );
        // Weighted: (12 + 72) / (24 + 72) = 84/96 = 87.5% -> 88%
        let st = probe_battery_status_in(&tmp).expect("multi battery energy");
        assert_eq!(st.percent, 88);
        assert!(!st.charging);
        assert!(!st.full);
        assert!(!st.low);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn multi_battery_charge_fallback_weighted_aggregation() {
        let tmp = unique_temp_dir("niridesk-greeter-bat-charge");
        // 4000mAh @ 1000mAh (25%) — Charging
        write_entry(
            &tmp,
            "BAT_A",
            &[
                ("type", "Battery\n"),
                ("charge_now", "1000000\n"),
                ("charge_full", "4000000\n"),
                ("status", "Charging\n"),
            ],
        );
        // 6000mAh @ 6000mAh (100%, slight over-read clamped to full) — Full
        write_entry(
            &tmp,
            "BAT_B",
            &[
                ("type", "Battery\n"),
                ("charge_now", "6200000\n"),
                ("charge_full", "6000000\n"),
                ("status", "Full\n"),
            ],
        );
        // Weighted: (1 + 6) / (4 + 6) = 70%
        let st = probe_battery_status_in(&tmp).expect("charge weighted");
        assert_eq!(st.percent, 70);
        assert!(st.charging);
        assert!(!st.full);
        assert!(!st.low);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn multi_battery_mixed_energy_and_capacity_aggregation() {
        let tmp = unique_temp_dir("niridesk-greeter-bat-mixed");
        // Entry 1 exposes energy (40%)
        write_entry(
            &tmp,
            "BAT_E",
            &[
                ("type", "Battery\n"),
                ("energy_now", "20000000\n"),
                ("energy_full", "50000000\n"),
                ("status", "Discharging\n"),
            ],
        );
        // Entry 2 exposes only capacity (80%)
        write_entry(
            &tmp,
            "BAT_C",
            &[
                ("type", "Battery\n"),
                ("capacity", "80\n"),
                ("status", "Discharging\n"),
            ],
        );
        // Average: (40 + 80) / 2 = 60%
        let st = probe_battery_status_in(&tmp).expect("mixed aggregation");
        assert_eq!(st.percent, 60);
        assert!(!st.charging);
        assert!(!st.full);
        assert!(!st.low);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn corrupt_and_zero_full_files_are_gracefully_skipped() {
        let tmp = unique_temp_dir("niridesk-greeter-bat-corrupt");
        write_entry(
            &tmp,
            "BAT_CORRUPT",
            &[
                ("type", "Battery\n"),
                ("capacity", "not-a-number\n"),
                ("energy_now", "oops\n"),
                ("energy_full", "0\n"),
            ],
        );
        write_entry(
            &tmp,
            "BAT_NO_TYPE",
            &[("capacity", "55\n"), ("status", "Discharging\n")],
        );
        write_entry(
            &tmp,
            "BAT_ZERO_FULL",
            &[
                ("type", "Battery\n"),
                ("energy_now", "100\n"),
                ("energy_full", "0\n"),
            ],
        );
        assert_eq!(probe_battery_status_in(&tmp), None);

        // Adding a valid battery alongside corrupt siblings still succeeds cleanly.
        write_entry(
            &tmp,
            "BAT_GOOD",
            &[
                ("type", "Battery\n"),
                ("capacity", "corrupt\n"),
                ("energy_now", "15000000\n"),
                ("energy_full", "30000000\n"),
                ("status", "Discharging\n"),
            ],
        );
        let st = probe_battery_status_in(&tmp).expect("good sibling must succeed");
        assert_eq!(st.percent, 50);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn charging_full_low_and_discharging_state_flags() {
        let low_dis = BatteryStatus::from_percent(18, false);
        assert!(low_dis.low && !low_dis.charging && !low_dis.full);

        let low_chg = BatteryStatus::from_percent(12, true);
        assert!(!low_chg.low && low_chg.charging && !low_chg.full);

        let full = BatteryStatus::from_percent(100, false);
        assert!(full.full && !full.charging && !full.low);

        let full_chg = BatteryStatus::from_percent(100, true);
        assert!(full_chg.charging && !full_chg.full && !full_chg.low);

        let mid = BatteryStatus::from_percent(55, false);
        assert!(!mid.low && !mid.charging && !mid.full);

        let edge_low = BatteryStatus::from_percent(LOW_BATTERY_THRESHOLD, false);
        assert!(edge_low.low);
        let edge_ok = BatteryStatus::from_percent(LOW_BATTERY_THRESHOLD + 1, false);
        assert!(!edge_ok.low);
    }

    #[test]
    fn status_labels_pass_strict_single_language_validation() {
        let samples = [
            BatteryStatus::from_percent(42, true),
            BatteryStatus::from_percent(100, false),
            BatteryStatus::from_percent(14, false),
            BatteryStatus::from_percent(67, false),
        ];
        for locale in UiLocale::ALL {
            for st in samples {
                let pct = st.percent_label();
                let desc = st.status_label(locale);
                assert_eq!(validate_single_language_copy(locale, &pct), Ok(()));
                assert_eq!(validate_single_language_copy(locale, desc), Ok(()));
            }
        }
    }
}
