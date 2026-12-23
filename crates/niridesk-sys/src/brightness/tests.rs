//! Unit tests for the pure-Rust sysfs/logind and `/dev/i2c-*` VESA DDC/CI brightness engine.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::ddcci::{
    DdcBusGuardState, encode_vcp_get_request, encode_vcp_set_request,
    enumerate_i2c_bus_numbers_in, has_any_i2c_dev_in, parse_vcp_get_reply, scale_percent_to_vcp,
};
use super::{
    BrightnessBackend, BrightnessController, VCP_FEATURE_LUMINANCE, detect_brightness_backend,
    read_hardware_brightness_blocking,
};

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
    let tmp = make_temp_dir("niridesk-backlight-test");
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
fn ddcci_vcp_packet_encoding_and_reply_parsing_verify_checksums() {
    // Get VCP 0x10: 0x6E ^ 0x51 ^ 0x82 ^ 0x01 ^ 0x10 == 0xAC
    assert_eq!(
        encode_vcp_get_request(VCP_FEATURE_LUMINANCE),
        [0x51, 0x82, 0x01, 0x10, 0xAC]
    );
    // Set VCP 0x10 = 75 (0x00, 0x4B): 0x6E ^ 0x51 ^ 0x84 ^ 0x03 ^ 0x10 ^ 0x00 ^ 0x4B == 0xE3
    assert_eq!(
        encode_vcp_set_request(VCP_FEATURE_LUMINANCE, 0x00, 0x4B),
        [0x51, 0x84, 0x03, 0x10, 0x00, 0x4B, 0xE3]
    );

    let mut reply = [0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0x00, 0x64, 0x00, 0x4B, 0x00];
    reply[10] = reply[..10].iter().fold(0x50_u8, |acc, &b| acc ^ b);
    assert_eq!(parse_vcp_get_reply(&reply, 0x10).unwrap(), (75, 100));

    // Clamped cur > max
    let mut clamped = [0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0x00, 0x64, 0x00, 0x78, 0x00];
    clamped[10] = clamped[..10].iter().fold(0x50_u8, |acc, &b| acc ^ b);
    assert_eq!(parse_vcp_get_reply(&clamped, 0x10).unwrap(), (100, 100));

    // Bad checksum rejected
    let mut bad_chk = reply;
    bad_chk[10] ^= 0xFF;
    assert!(parse_vcp_get_reply(&bad_chk, 0x10).is_err());

    // Wrong VCP opcode rejected
    assert!(parse_vcp_get_reply(&reply, 0x12).is_err());

    // Truncated packet rejected
    assert!(parse_vcp_get_reply(&reply[..6], 0x10).is_err());

    // Non-zero result code rejected
    let mut err_rc = [0x6E, 0x88, 0x02, 0x01, 0x10, 0x00, 0x00, 0x64, 0x00, 0x4B, 0x00];
    err_rc[10] = err_rc[..10].iter().fold(0x50_u8, |acc, &b| acc ^ b);
    assert!(parse_vcp_get_reply(&err_rc, 0x10).is_err());

    // max == 0 rejected
    let mut zero_max = [0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    zero_max[10] = zero_max[..10].iter().fold(0x50_u8, |acc, &b| acc ^ b);
    assert!(parse_vcp_get_reply(&zero_max, 0x10).is_err());
}

#[test]
fn dynamic_i2c_dev_scan_detects_and_sorts_high_numbered_gpu_buses() {
    let tmp = make_temp_dir("niridesk-i2c-scan");
    assert!(!has_any_i2c_dev_in(&tmp));
    fs::write(tmp.join("i2c-bad"), "").unwrap();
    assert!(!has_any_i2c_dev_in(&tmp));
    fs::write(tmp.join("i2c-29"), "").unwrap();
    fs::write(tmp.join("i2c-3"), "").unwrap();
    assert!(has_any_i2c_dev_in(&tmp));
    assert_eq!(enumerate_i2c_bus_numbers_in(&tmp), vec![3, 29]);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn ddc_bus_guard_enforces_cooldown_on_permission_denied_and_threshold() {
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
}

#[tokio::test]
async fn brightness_step_before_initial_probe_does_not_clobber_hardware_to_95() {
    let tmp = make_temp_dir("niridesk-backlight-step");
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
        let tmp = make_temp_dir("niridesk-bright-burst");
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
