//! Unit tests for `power_badge` probing, unit-safe aggregation, bounds, and localization.
//!
//! Owns:
//! - RAII temporary sysfs fixtures verifying filtering, unit separation, overflow safety, caps,
//!   malformed/Unicode/non-UTF-8 inputs, FIFO non-blocking safety, and single-language copy.
//!
//! Does NOT own:
//! - Production probing or aggregation logic (`probe.rs`, `aggregate.rs`).

use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::validate_single_language_copy;

use super::aggregate::aggregate_samples;
use super::probe::{MAX_BATTERIES, MAX_POWER_SUPPLY_ENTRIES, MAX_SYSFS_ATTR_BYTES};
use super::*;

/// 17 Unicode Bidi/invisible formatting characters.
const BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// 18 non-control non-ASCII Unicode `White_Space` characters (excluding ASCII space/controls).
const NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_c0_c1_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for b in 0x00u8..=0x1Fu8 {
        out.push(b as char);
    }
    out.push(0x7Fu8 as char);
    for b in 0x80u8..=0x9Fu8 {
        out.push(char::from_u32(u32::from(b)).expect("valid C1 scalar"));
    }
    assert_eq!(out.len(), 65);
    out
}

/// RAII temp directory keyed by PID and monotonic `AtomicU64` so panics never leak fixtures.
struct TempSysfs(PathBuf);

impl TempSysfs {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-greeter-bat-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp sysfs root");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempSysfs {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_entry(root: &Path, name: &str, files: &[(&str, &str)]) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).expect("create entry dir");
    for (k, v) in files {
        fs::write(dir.join(k), v).expect("write sysfs fixture file");
    }
}

#[test]
fn desktop_only_ac_adapter_returns_none() {
    let tmp = TempSysfs::new("ac");
    write_entry(tmp.path(), "AC0", &[("type", "Mains\n"), ("online", "1\n")]);
    write_entry(tmp.path(), "USBPD", &[("type", "USB\n"), ("online", "0\n")]);
    assert_eq!(probe_battery_status_in(tmp.path()), None);
}

#[test]
fn missing_sysfs_directory_returns_none() {
    let tmp = TempSysfs::new("missing");
    assert_eq!(probe_battery_status_in(&tmp.path().join("does-not-exist")), None);
}

#[test]
fn peripheral_scope_device_is_skipped() {
    let tmp = TempSysfs::new("mouse");
    write_entry(
        tmp.path(),
        "hidpp_battery_0",
        &[("type", "Battery\n"), ("scope", "Device\n"), ("capacity", "64\n"), ("status", "Discharging\n")],
    );
    write_entry(
        tmp.path(),
        "sony_controller_battery",
        &[("type", "battery\n"), ("scope", "device\n"), ("capacity", "12\n"), ("status", "Discharging\n")],
    );
    assert_eq!(probe_battery_status_in(tmp.path()), None);
}

#[test]
fn present_zero_empty_bay_is_skipped() {
    let tmp = TempSysfs::new("empty-bay");
    write_entry(
        tmp.path(),
        "BAT_EMPTY",
        &[("type", "Battery\n"), ("present", "0\n"), ("capacity", "0\n"), ("status", "Discharging\n")],
    );
    assert_eq!(probe_battery_status_in(tmp.path()), None);

    for (idx, raw) in ["0\n", "00\n", "+0\n", "0000\n", "false\n", "FALSE\n", "False\n"]
        .into_iter()
        .enumerate()
    {
        let tmp_absent = TempSysfs::new(&format!("present-absent-{idx}"));
        write_entry(
            tmp_absent.path(),
            "BAT_ABSENT",
            &[("type", "Battery\n"), ("present", raw), ("capacity", "55\n"), ("status", "Discharging\n")],
        );
        assert_eq!(
            probe_battery_status_in(tmp_absent.path()),
            None,
            "expected present={raw:?} to be skipped as absent"
        );
    }
    let tmp_present = TempSysfs::new("present-one");
    write_entry(
        tmp_present.path(),
        "BAT_OK",
        &[("type", "Battery\n"), ("present", "01\n"), ("capacity", "55\n"), ("status", "Discharging\n")],
    );
    assert_eq!(probe_battery_status_in(tmp_present.path()).map(|s| s.percent), Some(55));
}

#[test]
fn single_battery_capacity_and_clamping() {
    let tmp = TempSysfs::new("clamp-high");
    write_entry(tmp.path(), "BAT0", &[("type", "Battery\n"), ("capacity", "137\n"), ("status", "Full\n")]);
    let st = probe_battery_status_in(tmp.path()).expect("single battery");
    assert_eq!(st.percent, 100);
    assert!(!st.charging && st.full && !st.low);
    assert_eq!(st.percent_label(), "100%");

    let tmp_neg = TempSysfs::new("clamp-neg");
    write_entry(tmp_neg.path(), "BAT0", &[("type", "Battery\n"), ("capacity", "-5\n"), ("status", "Discharging\n")]);
    let st_neg = probe_battery_status_in(tmp_neg.path()).expect("clamped negative battery");
    assert_eq!(st_neg.percent, 0);
    assert!(st_neg.low);
}

#[test]
fn capacity_parsing_handles_sign_boundaries_and_i64_overflow() {
    let cases = [
        ("+55\n", Some(55)),
        ("0\n", Some(0)),
        ("100\n", Some(100)),
        ("-1\n", Some(0)),
        ("9223372036854775807\n", Some(100)), // i64::MAX
        ("-9223372036854775808\n", Some(0)),  // i64::MIN
        ("9223372036854775808\n", None),      // i64::MAX + 1 overflows parse::<i64>()
        ("12.5\n", None),
        ("", None),
    ];
    for (idx, (raw, expected)) in cases.iter().enumerate() {
        let tmp = TempSysfs::new(&format!("cap-edge-{idx}"));
        write_entry(
            tmp.path(),
            "BAT0",
            &[("type", "Battery\n"), ("capacity", raw), ("status", "Discharging\n")],
        );
        assert_eq!(
            probe_battery_status_in(tmp.path()).map(|s| s.percent),
            *expected,
            "unexpected result for capacity={raw:?}"
        );
    }
}

#[test]
fn non_bat0_battery_name_discovered_dynamically() {
    let tmp = TempSysfs::new("custom-name");
    write_entry(
        tmp.path(),
        "CMB2",
        &[("type", "Battery\n"), ("scope", "System\n"), ("present", "1\n"), ("capacity", "73\n"), ("status", "Discharging\n")],
    );
    let st = probe_battery_status_in(tmp.path()).expect("custom ACPI battery name");
    assert_eq!(st.percent, 73);
    assert!(!st.charging && !st.full && !st.low);
}

#[test]
fn multi_battery_energy_weighted_aggregation() {
    let tmp = TempSysfs::new("energy-weighted");
    write_entry(tmp.path(), "BAT0", &[("type", "Battery\n"), ("energy_now", "12000000\n"), ("energy_full", "24000000\n"), ("status", "Full\n")]);
    write_entry(tmp.path(), "BAT1", &[("type", "Battery\n"), ("energy_now", "72000000\n"), ("energy_full", "72000000\n"), ("status", "Discharging\n")]);
    write_entry(tmp.path(), "BAT2", &[("type", "Battery\n"), ("present", "0\n"), ("capacity", "0\n")]);
    // Weighted: (12 + 72) / (24 + 72) = 84/96 = 87.5% -> 88%
    let st = probe_battery_status_in(tmp.path()).expect("multi battery energy");
    assert_eq!(st.percent, 88);
    assert!(!st.charging && !st.full && !st.low);
}

#[test]
fn multi_battery_charge_fallback_weighted_aggregation() {
    let tmp = TempSysfs::new("charge-weighted");
    write_entry(tmp.path(), "BAT_A", &[("type", "Battery\n"), ("charge_now", "1000000\n"), ("charge_full", "4000000\n"), ("status", "Charging\n")]);
    write_entry(tmp.path(), "BAT_B", &[("type", "Battery\n"), ("charge_now", "6200000\n"), ("charge_full", "6000000\n"), ("status", "Full\n")]);
    // Weighted: (1 + 6) / (4 + 6) = 70%
    let st = probe_battery_status_in(tmp.path()).expect("charge weighted");
    assert_eq!(st.percent, 70);
    assert!(st.charging && !st.full && !st.low);
}

#[test]
fn multi_battery_mixed_energy_and_capacity_aggregation() {
    let tmp = TempSysfs::new("mixed-energy-cap");
    write_entry(tmp.path(), "BAT_E", &[("type", "Battery\n"), ("energy_now", "20000000\n"), ("energy_full", "50000000\n"), ("status", "Discharging\n")]);
    write_entry(tmp.path(), "BAT_C", &[("type", "Battery\n"), ("capacity", "80\n"), ("status", "Discharging\n")]);
    let st = probe_battery_status_in(tmp.path()).expect("mixed aggregation");
    assert_eq!(st.percent, 60);
    assert!(!st.charging && !st.full && !st.low);
}

#[test]
fn metric_precedence_and_atomic_fallback_within_single_battery() {
    // Valid energy_* beats valid charge_* and capacity.
    let t1 = TempSysfs::new("prec-energy");
    write_entry(
        t1.path(),
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("energy_now", "25\n"),
            ("energy_full", "100\n"),
            ("charge_now", "80\n"),
            ("charge_full", "100\n"),
            ("capacity", "95\n"),
        ],
    );
    assert_eq!(probe_battery_status_in(t1.path()).map(|s| s.percent), Some(25));

    // Invalid energy_full=0 falls back to valid charge_*.
    let t2 = TempSysfs::new("prec-charge");
    write_entry(
        t2.path(),
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("energy_now", "99\n"),
            ("energy_full", "0\n"),
            ("charge_now", "40\n"),
            ("charge_full", "100\n"),
            ("capacity", "95\n"),
        ],
    );
    assert_eq!(probe_battery_status_in(t2.path()).map(|s| s.percent), Some(40));

    // Half energy pair + invalid charge pair falls back to capacity.
    let t3 = TempSysfs::new("prec-cap");
    write_entry(
        t3.path(),
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("energy_full", "100\n"),
            ("charge_now", "40\n"),
            ("charge_full", "0\n"),
            ("capacity", "61\n"),
        ],
    );
    assert_eq!(probe_battery_status_in(t3.path()).map(|s| s.percent), Some(61));
}

#[test]
fn corrupt_and_zero_full_files_are_gracefully_skipped() {
    let tmp = TempSysfs::new("corrupt");
    write_entry(tmp.path(), "BAT_CORRUPT", &[("type", "Battery\n"), ("capacity", "not-a-number\n"), ("energy_now", "oops\n"), ("energy_full", "0\n")]);
    write_entry(tmp.path(), "BAT_NO_TYPE", &[("capacity", "55\n"), ("status", "Discharging\n")]);
    write_entry(tmp.path(), "BAT_ZERO_FULL", &[("type", "Battery\n"), ("energy_now", "100\n"), ("energy_full", "0\n")]);
    assert_eq!(probe_battery_status_in(tmp.path()), None);

    write_entry(
        tmp.path(),
        "BAT_GOOD",
        &[("type", "Battery\n"), ("capacity", "corrupt\n"), ("energy_now", "15000000\n"), ("energy_full", "30000000\n"), ("status", "Discharging\n")],
    );
    let st = probe_battery_status_in(tmp.path()).expect("good sibling must succeed");
    assert_eq!(st.percent, 50);
}

#[test]
fn charge_state_from_sysfs_case_whitespace_and_priority() {
    assert_eq!(ChargeState::from_sysfs("CHARGING\r\n"), ChargeState::Charging);
    assert_eq!(ChargeState::from_sysfs("  discharging\t"), ChargeState::Discharging);
    assert_eq!(ChargeState::from_sysfs("Full"), ChargeState::Full);
    assert_eq!(ChargeState::from_sysfs("\u{00A0}Not charging\u{3000}"), ChargeState::NotCharging);
    assert_eq!(ChargeState::from_sysfs("Not  charging"), ChargeState::Unknown);
    assert_eq!(ChargeState::from_sysfs(""), ChargeState::Unknown);
    assert_eq!(ChargeState::from_sysfs("Turbo"), ChargeState::Unknown);

    assert!(ChargeState::Charging.priority() > ChargeState::Discharging.priority());
    assert!(ChargeState::Discharging.priority() > ChargeState::Full.priority());
    assert!(ChargeState::Full.priority() > ChargeState::NotCharging.priority());
    assert!(ChargeState::NotCharging.priority() > ChargeState::Unknown.priority());
}

#[test]
fn aggregate_samples_edge_cases_and_state_precedence() {
    assert_eq!(aggregate_samples(&[]), None);

    let all_zero_full = [
        RawBatterySample { metric: BatteryMetric::EnergyUwh { now: 10, full: 0 }, state: ChargeState::Charging },
        RawBatterySample { metric: BatteryMetric::ChargeUah { now: 5, full: 0 }, state: ChargeState::Full },
    ];
    assert_eq!(aggregate_samples(&all_zero_full), None);

    // Invalid full==0 sample must not lend its higher-priority Charging state.
    let zero_plus_valid = [
        RawBatterySample { metric: BatteryMetric::EnergyUwh { now: 10, full: 0 }, state: ChargeState::Charging },
        RawBatterySample { metric: BatteryMetric::CapacityOnly(45), state: ChargeState::Discharging },
    ];
    let st = aggregate_samples(&zero_plus_valid).expect("valid sibling");
    assert_eq!(st.percent, 45);
    assert!(!st.charging && !st.full && !st.low);

    // Over-read now > full must clamp per-battery before summing.
    let clamped_pair = [
        RawBatterySample { metric: BatteryMetric::EnergyUwh { now: 100, full: 10 }, state: ChargeState::Discharging },
        RawBatterySample { metric: BatteryMetric::EnergyUwh { now: 0, full: 10 }, state: ChargeState::Full },
    ];
    let st_clamp = aggregate_samples(&clamped_pair).expect("clamped pair");
    assert_eq!(st_clamp.percent, 50);
    assert!(!st_clamp.full && !st_clamp.charging);

    // Full + NotCharging -> full=true; NotCharging at 100% -> full=false.
    let full_nc = aggregate_samples(&[
        RawBatterySample { metric: BatteryMetric::CapacityOnly(100), state: ChargeState::Full },
        RawBatterySample { metric: BatteryMetric::CapacityOnly(100), state: ChargeState::NotCharging },
    ])
    .expect("full + not charging");
    assert!(full_nc.full && !full_nc.charging && !full_nc.low);

    let only_nc = aggregate_samples(&[RawBatterySample {
        metric: BatteryMetric::CapacityOnly(100),
        state: ChargeState::NotCharging,
    }])
    .expect("not charging");
    assert!(!only_nc.full && !only_nc.charging && !only_nc.low);

    let unknown_low = aggregate_samples(&[RawBatterySample {
        metric: BatteryMetric::CapacityOnly(LOW_BATTERY_THRESHOLD),
        state: ChargeState::Unknown,
    }])
    .expect("unknown low");
    assert!(unknown_low.low && !unknown_low.charging && !unknown_low.full);

    let full_low_firmware = aggregate_samples(&[RawBatterySample {
        metric: BatteryMetric::CapacityOnly(10),
        state: ChargeState::Full,
    }])
    .expect("quirky full firmware");
    assert!(full_low_firmware.full && !full_low_firmware.low);

    // Out-of-range CapacityOnly(>100) clamps safely in mixed averaging.
    let over_cap = aggregate_samples(&[
        RawBatterySample { metric: BatteryMetric::CapacityOnly(250), state: ChargeState::Discharging },
        RawBatterySample { metric: BatteryMetric::CapacityOnly(50), state: ChargeState::Discharging },
    ])
    .expect("over capacity");
    assert_eq!(over_cap.percent, 75);
}

#[test]
fn charging_full_low_and_discharging_state_flags() {
    let low_dis = BatteryStatus::from_percent(18, false);
    assert!(low_dis.low && !low_dis.charging && !low_dis.full);

    let low_chg = BatteryStatus::from_percent(12, true);
    assert!(!low_chg.low && low_chg.charging && !low_chg.full);

    let zero_dis = BatteryStatus::from_percent(0, false);
    assert!(zero_dis.low && !zero_dis.charging && !zero_dis.full);

    let zero_chg = BatteryStatus::from_percent(0, true);
    assert!(!zero_chg.low && zero_chg.charging && !zero_chg.full);

    let full = BatteryStatus::from_percent(100, false);
    assert!(full.full && !full.charging && !full.low);

    let full_chg = BatteryStatus::from_percent(255, true);
    assert_eq!(full_chg.percent, 100);
    assert!(full_chg.charging && !full_chg.full && !full_chg.low);

    let mid = BatteryStatus::from_percent(55, false);
    assert!(!mid.low && !mid.charging && !mid.full);

    assert!(BatteryStatus::from_percent(LOW_BATTERY_THRESHOLD, false).low);
    assert!(!BatteryStatus::from_percent(LOW_BATTERY_THRESHOLD + 1, false).low);

    let raw_over = BatteryStatus { percent: 150, charging: true, full: true, low: true };
    assert_eq!(raw_over.percent_label(), "100%");
    assert_eq!(raw_over.status_label(UiLocale::EnUs), "Charging");
}

#[test]
fn status_labels_pass_strict_single_language_validation_and_are_distinct() {
    let controls = all_c0_c1_controls();
    let samples = [
        BatteryStatus::from_percent(42, true),
        BatteryStatus::from_percent(100, false),
        BatteryStatus::from_percent(14, false),
        BatteryStatus::from_percent(67, false),
    ];
    for locale in UiLocale::ALL {
        let mut seen = Vec::new();
        for st in samples {
            let pct = st.percent_label();
            let desc = st.status_label(locale);
            assert_eq!(validate_single_language_copy(locale, &pct), Ok(()));
            assert_eq!(validate_single_language_copy(locale, desc), Ok(()));
            assert!(!desc.chars().any(|c| BIDI_CHARS.contains(&c) || controls.contains(&c)));
            seen.push(desc);
        }
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 4, "all 4 state labels must be distinct in {locale:?}");
    }
}

#[test]
fn unicode_bidi_controls_and_non_control_ws_in_sysfs_attrs() {
    let controls = all_c0_c1_controls();
    for ch in NON_CONTROL_UNICODE_WS {
        assert!(ch.is_whitespace() && !ch.is_control(), "expected non-control WS: U+{:04X}", ch as u32);
    }

    // 17 Bidi characters injected into type/capacity must never spoof a valid battery;
    // injected into status must degrade to Unknown.
    for (i, ch) in BIDI_CHARS.iter().enumerate() {
        let tmp = TempSysfs::new(&format!("bidi-{i}"));
        let type_v = format!("{ch}Battery\n");
        write_entry(tmp.path(), "BAT_T", &[("type", &type_v), ("capacity", "50\n")]);
        assert_eq!(probe_battery_status_in(tmp.path()), None);

        let status_v = format!("Charging{ch}\n");
        assert_eq!(ChargeState::from_sysfs(&status_v), ChargeState::Unknown);
    }

    // 65 C0+C1 controls: non-WS controls must reject type/capacity and yield Unknown status.
    for (i, ch) in controls.iter().enumerate() {
        let tmp = TempSysfs::new(&format!("ctrl-{i}"));
        let cap_v = format!("50{ch}\n");
        write_entry(tmp.path(), "BAT_C", &[("type", "Battery\n"), ("capacity", &cap_v)]);
        let res = probe_battery_status_in(tmp.path());
        if ch.is_whitespace() {
            assert_eq!(res.map(|s| s.percent), Some(50));
        } else {
            assert_eq!(res, None, "non-WS control U+{:04X} must not parse as capacity", *ch as u32);
            assert_eq!(ChargeState::from_sysfs(&format!("{ch}Charging")), ChargeState::Unknown);
        }
    }

    // 18 non-control non-ASCII Unicode whitespace chars are trimmed cleanly by `str::trim()`.
    for (i, ch) in NON_CONTROL_UNICODE_WS.iter().enumerate() {
        let tmp = TempSysfs::new(&format!("uws-{i}"));
        let type_v = format!("{ch}Battery{ch}");
        let cap_v = format!("{ch}55{ch}");
        let status_v = format!("{ch}Charging{ch}");
        write_entry(tmp.path(), "BAT_W", &[("type", &type_v), ("capacity", &cap_v), ("status", &status_v)]);
        let st = probe_battery_status_in(tmp.path()).expect("trimmed non-control Unicode WS");
        assert_eq!(st.percent, 55);
        assert!(st.charging);
    }
}

#[test]
fn non_utf8_dir_attr_regular_file_dangling_symlink_and_fifo_are_skipped() {
    let tmp = TempSysfs::new("special-fs");
    let root = tmp.path();

    // Regular file directly under power_supply_root.
    fs::write(root.join("NOT_A_DIR"), "Battery\n").expect("write regular file");
    // Dangling symlink under power_supply_root.
    std::os::unix::fs::symlink(root.join("missing_target"), root.join("BAT_DANGLING"))
        .expect("create dangling symlink");

    // Non-UTF-8 bytes in `type` and `capacity`.
    let bad_type = root.join("BAT_BAD_UTF8_TYPE");
    fs::create_dir_all(&bad_type).expect("mkdir");
    fs::write(bad_type.join("type"), [0xFFu8, 0xFEu8, 0x80u8]).expect("write invalid utf8");
    fs::write(bad_type.join("capacity"), "50\n").expect("write cap");

    let bad_cap = root.join("BAT_BAD_UTF8_CAP");
    fs::create_dir_all(&bad_cap).expect("mkdir");
    fs::write(bad_cap.join("type"), "Battery\n").expect("write type");
    fs::write(bad_cap.join("capacity"), [0xC3u8, 0x28u8]).expect("write invalid utf8");

    // Subdirectory masquerading as attribute file (`!meta.is_file()`).
    let dir_attr = root.join("BAT_DIR_ATTR");
    fs::create_dir_all(dir_attr.join("capacity")).expect("mkdir attr");
    fs::write(dir_attr.join("type"), "Battery\n").expect("write type");

    // Hostile FIFO attribute must never block login (`O_NONBLOCK` + `!meta.is_file()`).
    let fifo_dir = root.join("BAT_FIFO");
    fs::create_dir_all(&fifo_dir).expect("mkdir fifo");
    fs::write(fifo_dir.join("type"), "Battery\n").expect("write type");
    let fifo_path = fifo_dir.join("capacity");
    let c_fifo = CString::new(fifo_path.as_os_str().as_bytes()).expect("fifo CString");
    // SAFETY: `c_fifo` is a valid NUL-terminated path in our private RAII temp directory.
    let rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
    assert_eq!(rc, 0, "mkfifo must succeed in temp dir");

    assert_eq!(probe_battery_status_in(root), None);
}

#[test]
fn mixed_energy_and_charge_batteries_never_mix_units_and_handle_u64_max() {
    let tmp_cross = TempSysfs::new("cross-pair");
    write_entry(tmp_cross.path(), "BAT_CROSS", &[("type", "Battery\n"), ("energy_now", "5000000\n"), ("charge_full", "10000000\n"), ("status", "Discharging\n")]);
    assert_eq!(probe_battery_status_in(tmp_cross.path()), None);

    let tmp_mixed = TempSysfs::new("mixed-units");
    write_entry(tmp_mixed.path(), "BAT_WH", &[("type", "Battery\n"), ("energy_now", "16000000\n"), ("energy_full", "80000000\n"), ("status", "Discharging\n")]);
    write_entry(tmp_mixed.path(), "BAT_AH", &[("type", "Battery\n"), ("charge_now", "3200000\n"), ("charge_full", "4000000\n"), ("status", "Discharging\n")]);
    let st_mixed = probe_battery_status_in(tmp_mixed.path()).expect("mixed energy and charge");
    assert_eq!(st_mixed.percent, 50);

    let tmp_max = TempSysfs::new("u64-max");
    let max_s = format!("{}\n", u64::MAX);
    write_entry(tmp_max.path(), "BAT_MAX0", &[("type", "Battery\n"), ("energy_now", &max_s), ("energy_full", &max_s), ("status", "Full\n")]);
    write_entry(tmp_max.path(), "BAT_MAX1", &[("type", "Battery\n"), ("energy_now", &max_s), ("energy_full", &max_s), ("status", "Full\n")]);
    let st_max = probe_battery_status_in(tmp_max.path()).expect("u64::MAX batteries");
    assert_eq!(st_max.percent, 100);
    assert!(st_max.full);
}

#[test]
fn bounded_sysfs_read_exact_limit_caps_and_symlink_dir() {
    // Exactly MAX_SYSFS_ATTR_BYTES bytes is accepted; +1 byte is rejected.
    let tmp_exact = TempSysfs::new("exact-cap");
    let exact_cap = format!("{}{}", " ".repeat(MAX_SYSFS_ATTR_BYTES - 2), "42");
    assert_eq!(exact_cap.len(), MAX_SYSFS_ATTR_BYTES);
    write_entry(tmp_exact.path(), "BAT_EXACT", &[("type", "Battery\n"), ("capacity", &exact_cap)]);
    assert_eq!(probe_battery_status_in(tmp_exact.path()).map(|s| s.percent), Some(42));

    let tmp_big = TempSysfs::new("oversized");
    let oversized_type = format!("Battery{}", "x".repeat(MAX_SYSFS_ATTR_BYTES));
    let oversized_cap = format!("50{}", " ".repeat(MAX_SYSFS_ATTR_BYTES));
    write_entry(tmp_big.path(), "BAT_BIG_TYPE", &[("type", &oversized_type), ("capacity", "50\n")]);
    write_entry(tmp_big.path(), "BAT_BIG_CAP", &[("type", "Battery\n"), ("capacity", &oversized_cap)]);
    assert_eq!(probe_battery_status_in(tmp_big.path()), None);

    let tmp_cap = TempSysfs::new("entry-cap");
    for i in 0..(MAX_POWER_SUPPLY_ENTRIES + 8) {
        write_entry(tmp_cap.path(), &format!("BAT_{i:03}"), &[("type", "Battery\n"), ("capacity", "40\n"), ("status", "Discharging\n")]);
    }
    assert_eq!(probe_battery_status_in(tmp_cap.path()).map(|s| s.percent), Some(40));

    let tmp_bat = TempSysfs::new("max-bat");
    for i in 0..(MAX_BATTERIES + 4) {
        write_entry(tmp_bat.path(), &format!("BAT_{i:02}"), &[("type", "Battery\n"), ("capacity", "60\n"), ("status", "Discharging\n")]);
    }
    assert_eq!(probe_battery_status_in(tmp_bat.path()).map(|s| s.percent), Some(60));

    // Symlinked BAT* directory (matching real /sys/class/power_supply layout) must still be probed.
    let tmp_sym = TempSysfs::new("symlink");
    let target = tmp_sym.path().join("real_device");
    let sys_root = tmp_sym.path().join("power_supply");
    fs::create_dir_all(&sys_root).expect("mkdir sys_root");
    write_entry(&target, "BAT_REAL", &[("type", "Battery\n"), ("capacity", "82\n"), ("status", "Discharging\n")]);
    std::os::unix::fs::symlink(target.join("BAT_REAL"), sys_root.join("BAT0")).expect("symlink BAT0");
    assert_eq!(probe_battery_status_in(&sys_root).map(|s| s.percent), Some(82));
}
