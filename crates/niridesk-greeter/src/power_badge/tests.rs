//! Unit tests for `power_badge` probing, unit-safe aggregation, bounds, and localization.
//!
//! Owns:
//! - Temporary sysfs fixtures verifying filtering, unit separation, overflow safety, and caps.
//!
//! Does NOT own:
//! - Production probing or aggregation logic (`probe.rs`, `aggregate.rs`).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::validate_single_language_copy;

use super::probe::{MAX_BATTERIES, MAX_POWER_SUPPLY_ENTRIES, MAX_SYSFS_ATTR_BYTES};
use super::*;

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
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
    write_entry(&tmp, "hidpp_battery_0", &[("type", "Battery\n"), ("scope", "Device\n"), ("capacity", "64\n"), ("status", "Discharging\n")]);
    write_entry(&tmp, "sony_controller_battery", &[("type", "battery\n"), ("scope", "device\n"), ("capacity", "12\n"), ("status", "Discharging\n")]);
    assert_eq!(probe_battery_status_in(&tmp), None);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn present_zero_empty_bay_is_skipped() {
    let tmp = unique_temp_dir("niridesk-greeter-bat-empty-bay");
    write_entry(&tmp, "BAT_EMPTY", &[("type", "Battery\n"), ("present", "0\n"), ("capacity", "0\n"), ("status", "Discharging\n")]);
    assert_eq!(probe_battery_status_in(&tmp), None);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn single_battery_capacity_and_clamping() {
    let tmp = unique_temp_dir("niridesk-greeter-bat-clamp");
    write_entry(&tmp, "BAT0", &[("type", "Battery\n"), ("capacity", "137\n"), ("status", "Full\n")]);
    let st = probe_battery_status_in(&tmp).expect("single battery");
    assert_eq!(st.percent, 100);
    assert!(!st.charging);
    assert!(st.full);
    assert!(!st.low);
    assert_eq!(st.percent_label(), "100%");
    let _ = fs::remove_dir_all(&tmp);

    let tmp_neg = unique_temp_dir("niridesk-greeter-bat-neg");
    write_entry(&tmp_neg, "BAT0", &[("type", "Battery\n"), ("capacity", "-5\n"), ("status", "Discharging\n")]);
    let st_neg = probe_battery_status_in(&tmp_neg).expect("clamped negative battery");
    assert_eq!(st_neg.percent, 0);
    assert!(st_neg.low);
    let _ = fs::remove_dir_all(&tmp_neg);
}

#[test]
fn non_bat0_battery_name_discovered_dynamically() {
    let tmp = unique_temp_dir("niridesk-greeter-bat-custom");
    write_entry(&tmp, "CMB2", &[("type", "Battery\n"), ("scope", "System\n"), ("present", "1\n"), ("capacity", "73\n"), ("status", "Discharging\n")]);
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
    write_entry(&tmp, "BAT0", &[("type", "Battery\n"), ("energy_now", "12000000\n"), ("energy_full", "24000000\n"), ("status", "Full\n")]);
    // 72Wh pack @ 100% (72Wh remaining) — Discharging
    write_entry(&tmp, "BAT1", &[("type", "Battery\n"), ("energy_now", "72000000\n"), ("energy_full", "72000000\n"), ("status", "Discharging\n")]);
    // Empty modular bay — must be ignored
    write_entry(&tmp, "BAT2", &[("type", "Battery\n"), ("present", "0\n"), ("capacity", "0\n")]);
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
    write_entry(&tmp, "BAT_A", &[("type", "Battery\n"), ("charge_now", "1000000\n"), ("charge_full", "4000000\n"), ("status", "Charging\n")]);
    // 6000mAh @ 6000mAh (100%, slight over-read clamped to full) — Full
    write_entry(&tmp, "BAT_B", &[("type", "Battery\n"), ("charge_now", "6200000\n"), ("charge_full", "6000000\n"), ("status", "Full\n")]);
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
    write_entry(&tmp, "BAT_E", &[("type", "Battery\n"), ("energy_now", "20000000\n"), ("energy_full", "50000000\n"), ("status", "Discharging\n")]);
    // Entry 2 exposes only capacity (80%)
    write_entry(&tmp, "BAT_C", &[("type", "Battery\n"), ("capacity", "80\n"), ("status", "Discharging\n")]);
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
    write_entry(&tmp, "BAT_CORRUPT", &[("type", "Battery\n"), ("capacity", "not-a-number\n"), ("energy_now", "oops\n"), ("energy_full", "0\n")]);
    write_entry(&tmp, "BAT_NO_TYPE", &[("capacity", "55\n"), ("status", "Discharging\n")]);
    write_entry(&tmp, "BAT_ZERO_FULL", &[("type", "Battery\n"), ("energy_now", "100\n"), ("energy_full", "0\n")]);
    assert_eq!(probe_battery_status_in(&tmp), None);

    // Adding a valid battery alongside corrupt siblings still succeeds cleanly.
    write_entry(&tmp, "BAT_GOOD", &[("type", "Battery\n"), ("capacity", "corrupt\n"), ("energy_now", "15000000\n"), ("energy_full", "30000000\n"), ("status", "Discharging\n")]);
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

#[test]
fn mixed_energy_and_charge_batteries_never_mix_units_and_handle_u64_max() {
    // 1. Half-pair (energy_now without energy_full + charge_full without charge_now) must never cross-pair.
    let tmp_cross = unique_temp_dir("niridesk-greeter-bat-cross-pair");
    write_entry(&tmp_cross, "BAT_CROSS", &[("type", "Battery\n"), ("energy_now", "5000000\n"), ("charge_full", "10000000\n"), ("status", "Discharging\n")]);
    assert_eq!(probe_battery_status_in(&tmp_cross), None);
    let _ = fs::remove_dir_all(&tmp_cross);

    // 2. EnergyUwh (80Wh @ 20% = 16Wh) + ChargeUah (4Ah @ 80% = 3.2Ah) must average percentages (50%),
    // NOT compute a nonsensical weighted ratio across µWh and µAh.
    let tmp_mixed = unique_temp_dir("niridesk-greeter-bat-mixed-units");
    write_entry(&tmp_mixed, "BAT_WH", &[("type", "Battery\n"), ("energy_now", "16000000\n"), ("energy_full", "80000000\n"), ("status", "Discharging\n")]);
    write_entry(&tmp_mixed, "BAT_AH", &[("type", "Battery\n"), ("charge_now", "3200000\n"), ("charge_full", "4000000\n"), ("status", "Discharging\n")]);
    let st_mixed = probe_battery_status_in(&tmp_mixed).expect("mixed energy and charge");
    assert_eq!(st_mixed.percent, 50);
    let _ = fs::remove_dir_all(&tmp_mixed);

    // 3. Corrupt u64::MAX firmware readings must saturate cleanly with zero panic or wraparound.
    let tmp_max = unique_temp_dir("niridesk-greeter-bat-u64-max");
    let max_s = format!("{}\n", u64::MAX);
    write_entry(&tmp_max, "BAT_MAX0", &[("type", "Battery\n"), ("energy_now", &max_s), ("energy_full", &max_s), ("status", "Full\n")]);
    write_entry(&tmp_max, "BAT_MAX1", &[("type", "Battery\n"), ("energy_now", &max_s), ("energy_full", &max_s), ("status", "Full\n")]);
    let st_max = probe_battery_status_in(&tmp_max).expect("u64::MAX batteries");
    assert_eq!(st_max.percent, 100);
    assert!(st_max.full);
    let _ = fs::remove_dir_all(&tmp_max);
}

#[test]
fn bounded_sysfs_read_skips_oversized_attrs_and_caps_entries() {
    let tmp_big = unique_temp_dir("niridesk-greeter-bat-oversized");
    let oversized_type = format!("Battery{}", "x".repeat(MAX_SYSFS_ATTR_BYTES));
    let oversized_cap = format!("50{}", " ".repeat(MAX_SYSFS_ATTR_BYTES));
    write_entry(&tmp_big, "BAT_BIG_TYPE", &[("type", &oversized_type), ("capacity", "50\n")]);
    write_entry(&tmp_big, "BAT_BIG_CAP", &[("type", "Battery\n"), ("capacity", &oversized_cap)]);
    assert_eq!(probe_battery_status_in(&tmp_big), None);
    let _ = fs::remove_dir_all(&tmp_big);

    // Cap directory enumeration at MAX_POWER_SUPPLY_ENTRIES and battery aggregation at MAX_BATTERIES.
    let tmp_cap = unique_temp_dir("niridesk-greeter-bat-entry-cap");
    for i in 0..(MAX_POWER_SUPPLY_ENTRIES + 8) {
        write_entry(&tmp_cap, &format!("BAT_{i:03}"), &[("type", "Battery\n"), ("capacity", "40\n"), ("status", "Discharging\n")]);
    }
    let st_cap = probe_battery_status_in(&tmp_cap).expect("capped entries");
    assert_eq!(st_cap.percent, 40);
    let _ = fs::remove_dir_all(&tmp_cap);

    // Ensure MAX_BATTERIES strictly bounds how many samples are collected (direct unit check).
    let tmp_bat = unique_temp_dir("niridesk-greeter-bat-max-bat");
    for i in 0..(MAX_BATTERIES + 4) {
        write_entry(&tmp_bat, &format!("BAT_{i:02}"), &[("type", "Battery\n"), ("capacity", "60\n"), ("status", "Discharging\n")]);
    }
    let st_bat = probe_battery_status_in(&tmp_bat).expect("max batteries");
    assert_eq!(st_bat.percent, 60);
    let _ = fs::remove_dir_all(&tmp_bat);

    // Symlinked BAT* directory (matching real /sys/class/power_supply layout) must still be probed.
    let tmp_sym = unique_temp_dir("niridesk-greeter-bat-symlink");
    let target = tmp_sym.join("real_device");
    let sys_root = tmp_sym.join("power_supply");
    fs::create_dir_all(&sys_root).unwrap();
    write_entry(&target, "BAT_REAL", &[("type", "Battery\n"), ("capacity", "82\n"), ("status", "Discharging\n")]);
    std::os::unix::fs::symlink(target.join("BAT_REAL"), sys_root.join("BAT0")).unwrap();
    let st_sym = probe_battery_status_in(&sys_root).expect("symlinked sysfs BAT0");
    assert_eq!(st_sym.percent, 82);
    let _ = fs::remove_dir_all(&tmp_sym);
}
