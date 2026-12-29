//! Unit tests for the pure-Rust sysfs/logind and `/dev/i2c-*` VESA DDC/CI brightness engine.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::backlight::{detect_drm_ddc_bus, detect_sysfs_backlight};
use super::ddcci::{
    DdcBusGuardState, ddc_get_brightness_vcp10, ddc_set_brightness_vcp10, encode_vcp_get_request,
    encode_vcp_set_request, enumerate_i2c_bus_numbers_in, has_any_i2c_dev_in, parse_vcp_get_reply,
    scale_percent_to_vcp,
};
use super::{
    BrightnessBackend, BrightnessController, BrightnessError, DDC_CI_SLAVE_ADDR,
    VCP_FEATURE_LUMINANCE, read_hardware_brightness_blocking, write_hardware_brightness_blocking,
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

// Coalescing finishes in a worker. A fixed sleep may observe a truncated
// fixture or expire before that worker was scheduled on a loaded builder.
async fn wait_for_level(dir: &std::path::Path, expected: &str) {
    let path = dir.join("brightness");
    tokio::time::timeout(Duration::from_secs(2), async {
        while !fs::read_to_string(&path).is_ok_and(|value| value.trim() == expected) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("brightness update did not converge");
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

    wait_for_level(&tmp, "350").await;
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn synthetic_backlight_discovery_ignores_incomplete_entries() {
    let root = make_temp_dir("niridesk-backlight-probe");
    fs::create_dir(root.join("incomplete")).unwrap();
    assert!(detect_sysfs_backlight(&root).is_none());
    let panel = root.join("panel");
    fs::create_dir(&panel).unwrap();
    fs::write(panel.join("max_brightness"), "500\n").unwrap();
    fs::write(panel.join("brightness"), "125\n").unwrap();
    let backend = detect_sysfs_backlight(&root).unwrap();
    assert_eq!(read_hardware_brightness_blocking(&backend).unwrap(), 25);
    fs::remove_dir_all(root).unwrap();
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

    let mut reply = [
        0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0x00, 0x64, 0x00, 0x4B, 0x00,
    ];
    reply[10] = reply[..10].iter().fold(0x50_u8, |acc, &b| acc ^ b);
    assert_eq!(parse_vcp_get_reply(&reply, 0x10).unwrap(), (75, 100));

    // Clamped cur > max
    let mut clamped = [
        0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0x00, 0x64, 0x00, 0x78, 0x00,
    ];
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
    let mut err_rc = [
        0x6E, 0x88, 0x02, 0x01, 0x10, 0x00, 0x00, 0x64, 0x00, 0x4B, 0x00,
    ];
    err_rc[10] = err_rc[..10].iter().fold(0x50_u8, |acc, &b| acc ^ b);
    assert!(parse_vcp_get_reply(&err_rc, 0x10).is_err());

    // max == 0 rejected
    let mut zero_max = [
        0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    zero_max[10] = zero_max[..10].iter().fold(0x50_u8, |acc, &b| acc ^ b);
    assert!(parse_vcp_get_reply(&zero_max, 0x10).is_err());
}

#[test]
fn dynamic_i2c_dev_scan_detects_and_sorts_high_numbered_gpu_buses() {
    let tmp = make_temp_dir("niridesk-i2c-scan");
    assert!(!has_any_i2c_dev_in(&tmp));
    fs::write(tmp.join("i2c-bad"), "").unwrap();
    fs::write(tmp.join("i2c--1"), "").unwrap();
    fs::write(tmp.join("i2c-+3"), "").unwrap();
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

    wait_for_level(&tmp, "350").await;
    assert_eq!(ctrl.get_percent(), 35);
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

#[test]
fn sysfs_backlight_rejects_zero_max_and_avoids_u64_overflow() {
    let tmp = make_temp_dir("niridesk-backlight-bounds");
    fs::write(tmp.join("brightness"), "0\n").unwrap();

    let zero_backend = BrightnessBackend::SysfsBacklight {
        device_name: "zero_bl".into(),
        sysfs_dir: tmp.clone(),
        max_raw: 0,
    };
    assert!(read_hardware_brightness_blocking(&zero_backend).is_err());
    assert!(write_hardware_brightness_blocking(&zero_backend, 50).is_err());
    assert_eq!(
        fs::read_to_string(tmp.join("brightness")).unwrap().trim(),
        "0"
    );

    let huge_backend = BrightnessBackend::SysfsBacklight {
        device_name: "huge_bl".into(),
        sysfs_dir: tmp.clone(),
        max_raw: u64::MAX,
    };
    write_hardware_brightness_blocking(&huge_backend, 50).unwrap();
    assert_eq!(
        fs::read_to_string(tmp.join("brightness")).unwrap().trim(),
        "9223372036854775808"
    );
    assert_eq!(
        read_hardware_brightness_blocking(&huge_backend).unwrap(),
        50
    );

    fs::write(tmp.join("brightness"), "not-a-number\n").unwrap();
    assert!(read_hardware_brightness_blocking(&huge_backend).is_err());
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn write_hardware_brightness_rejects_symlink_target() {
    let tmp = make_temp_dir("niridesk-backlight-symlink");
    let real = tmp.join("real_brightness");
    fs::write(&real, "500\n").unwrap();
    std::os::unix::fs::symlink(&real, tmp.join("brightness")).unwrap();

    let backend = BrightnessBackend::SysfsBacklight {
        device_name: "sym_bl".into(),
        sysfs_dir: tmp.clone(),
        max_raw: 1000,
    };
    assert!(write_hardware_brightness_blocking(&backend, 10).is_err());
    assert_eq!(fs::read_to_string(&real).unwrap().trim(), "500");
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn ddcci_and_drm_bus_validation_reject_invalid_bus_numbers() {
    assert!(ddc_get_brightness_vcp10(Some(-1)).is_err());
    assert!(ddc_set_brightness_vcp10(Some(-1), 50).is_err());

    let tmp = make_temp_dir("niridesk-drm-ddc-validate");
    let conn_dir = tmp.join("card0-DP-1");
    fs::create_dir_all(&conn_dir).unwrap();
    fs::write(conn_dir.join("status"), "connected\n").unwrap();

    let ddc_link = conn_dir.join("ddc");
    std::os::unix::fs::symlink("i2c--1", &ddc_link).unwrap();
    assert!(detect_drm_ddc_bus(&tmp).is_none());

    fs::remove_file(&ddc_link).unwrap();
    std::os::unix::fs::symlink("i2c-+3", &ddc_link).unwrap();
    assert!(detect_drm_ddc_bus(&tmp).is_none());

    fs::remove_file(&ddc_link).unwrap();
    std::os::unix::fs::symlink("i2c-7", &ddc_link).unwrap();
    assert_eq!(detect_drm_ddc_bus(&tmp), Some(("DP-1".to_string(), 7)));
    let _ = fs::remove_dir_all(&tmp);
}

fn finalize_vcp_reply(mut frame: [u8; 11]) -> [u8; 11] {
    frame[10] = frame[..10].iter().fold(0x50_u8, |acc, &b| acc ^ b);
    frame
}

fn assert_ddc_status(err: BrightnessError, expected_status: i32) {
    match err {
        BrightnessError::Ddc { status, .. } => assert_eq!(status, expected_status),
        other => panic!("expected BrightnessError::Ddc({expected_status}), got {other:?}"),
    }
}

#[test]
fn ddcci_request_framing_xor_invariant_holds_across_all_opcodes_and_extremes() {
    assert_eq!(DDC_CI_SLAVE_ADDR, 0x37);

    // Known reference vectors.
    assert_eq!(encode_vcp_get_request(0x12), [0x51, 0x82, 0x01, 0x12, 0xAE]);
    assert_eq!(
        encode_vcp_set_request(VCP_FEATURE_LUMINANCE, 0x00, 0x00),
        [0x51, 0x84, 0x03, 0x10, 0x00, 0x00, 0xA8]
    );
    assert_eq!(
        encode_vcp_set_request(VCP_FEATURE_LUMINANCE, 0xFF, 0xFF),
        [0x51, 0x84, 0x03, 0x10, 0xFF, 0xFF, 0xA8]
    );
    assert_eq!(
        encode_vcp_set_request(0x12, 0x01, 0xF4),
        [0x51, 0x84, 0x03, 0x12, 0x01, 0xF4, 0x5F]
    );

    // Exhaustive XOR checksum invariant for all 256 VCP opcodes.
    for vcp in 0x00_u8..=0xFF {
        let get_pkt = encode_vcp_get_request(vcp);
        assert_eq!(get_pkt[0], 0x51);
        assert_eq!(get_pkt[1], 0x82);
        assert_eq!(get_pkt[2], 0x01);
        assert_eq!(get_pkt[3], vcp);
        assert_eq!(
            get_pkt.iter().fold(0x6E_u8, |acc, &b| acc ^ b),
            0,
            "get XOR invariant failed for opcode {vcp:#04x}"
        );

        for (hi, lo) in [(0x00, 0x00), (0x00, 0xFF), (0x01, 0xF4), (0xFF, 0xFF)] {
            let set_pkt = encode_vcp_set_request(vcp, hi, lo);
            assert_eq!(set_pkt[0], 0x51);
            assert_eq!(set_pkt[1], 0x84);
            assert_eq!(set_pkt[2], 0x03);
            assert_eq!(set_pkt[3], vcp);
            assert_eq!(set_pkt[4], hi);
            assert_eq!(set_pkt[5], lo);
            assert_eq!(
                set_pkt.iter().fold(0x6E_u8, |acc, &b| acc ^ b),
                0,
                "set XOR invariant failed for opcode {vcp:#04x}"
            );
        }
    }
}

#[test]
fn ddcci_parse_vcp_reply_rejects_truncation_corrupt_headers_and_bitflips() {
    let valid = finalize_vcp_reply([
        0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0x00, 0x64, 0x00, 0x4B, 0x00,
    ]);

    // Every truncated length 0..=10 must fail with framing status -2.
    for len in 0..=10 {
        let err = parse_vcp_get_reply(&valid[..len], VCP_FEATURE_LUMINANCE).unwrap_err();
        assert_ddc_status(err, -2);
    }

    // Wrong source address bytes.
    for bad_src in [0x00, 0x50, 0x51, 0x6F, 0xFF] {
        let mut frame = valid;
        frame[0] = bad_src;
        let frame = finalize_vcp_reply(frame);
        assert_ddc_status(parse_vcp_get_reply(&frame, 0x10).unwrap_err(), -2);
    }

    // Short payload lengths (after masking off the 0x80 framing bit).
    for bad_len in [0x00, 0x07, 0x80, 0x87] {
        let mut frame = valid;
        frame[1] = bad_len;
        let frame = finalize_vcp_reply(frame);
        assert_ddc_status(parse_vcp_get_reply(&frame, 0x10).unwrap_err(), -2);
    }

    // Length 8 without the 0x80 bit is accepted by the parser.
    let mut len_no_msb = valid;
    len_no_msb[1] = 0x08;
    let len_no_msb = finalize_vcp_reply(len_no_msb);
    assert_eq!(parse_vcp_get_reply(&len_no_msb, 0x10).unwrap(), (75, 100));

    // Single-bit flip in any byte of the 11-byte frame must fail validation.
    for idx in 0..11 {
        let mut corrupted = valid;
        corrupted[idx] ^= 0x01;
        let err = parse_vcp_get_reply(&corrupted, 0x10).unwrap_err();
        // Flipping byte 0 fails source-byte check (-2) before checksum; all others fail XOR (-74).
        let expected = if idx == 0 { -2 } else { -74 };
        assert_ddc_status(err, expected);
    }

    // Unexpected reply opcode (with valid checksum).
    for bad_op in [0x00, 0x01, 0x03, 0xFF] {
        let mut frame = valid;
        frame[2] = bad_op;
        let frame = finalize_vcp_reply(frame);
        assert_ddc_status(parse_vcp_get_reply(&frame, 0x10).unwrap_err(), -2);
    }

    // Non-zero result code (unsupported VCP) reports status -5.
    for bad_rc in [0x01, 0x02, 0xFF] {
        let mut frame = valid;
        frame[3] = bad_rc;
        let frame = finalize_vcp_reply(frame);
        assert_ddc_status(parse_vcp_get_reply(&frame, 0x10).unwrap_err(), -5);
    }

    // VCP opcode mismatch reports status -2.
    assert_ddc_status(parse_vcp_get_reply(&valid, 0x12).unwrap_err(), -2);

    // Extra trailing bytes after a valid 11-byte reply are ignored cleanly.
    let mut extended = valid.to_vec();
    extended.push(0xAA);
    assert_eq!(parse_vcp_get_reply(&extended, 0x10).unwrap(), (75, 100));

    // Boundary 16-bit values and cur > max clamping.
    let zero_cur = finalize_vcp_reply([
        0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0x00, 0x64, 0x00, 0x00, 0x00,
    ]);
    assert_eq!(parse_vcp_get_reply(&zero_cur, 0x10).unwrap(), (0, 100));

    let full_u16 = finalize_vcp_reply([
        0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x00,
    ]);
    assert_eq!(
        parse_vcp_get_reply(&full_u16, 0x10).unwrap(),
        (65535, 65535)
    );

    let mid_u16 = finalize_vcp_reply([
        0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0xFF, 0xFF, 0x80, 0x00, 0x00,
    ]);
    assert_eq!(parse_vcp_get_reply(&mid_u16, 0x10).unwrap(), (32768, 65535));

    let over_max = finalize_vcp_reply([
        0x6E, 0x88, 0x02, 0x00, 0x10, 0x00, 0x03, 0xE8, 0x05, 0xDC, 0x00,
    ]);
    assert_eq!(parse_vcp_get_reply(&over_max, 0x10).unwrap(), (1000, 1000));
}

#[test]
fn ddcci_scaling_cooldown_expiry_and_invalid_i2c_dir_edge_cases() {
    assert_eq!(scale_percent_to_vcp(0, 0), (0x00, 0x00));
    assert_eq!(scale_percent_to_vcp(50, 0), (0x00, 0x32));
    assert_eq!(scale_percent_to_vcp(100, 0), (0x00, 0x64));
    assert_eq!(scale_percent_to_vcp(50, 50), (0x00, 0x32));
    assert_eq!(scale_percent_to_vcp(1, 100), (0x00, 0x01));
    assert_eq!(scale_percent_to_vcp(1, 1000), (0x00, 0x0A));
    assert_eq!(scale_percent_to_vcp(99, 65535), (0xFD, 0x70));
    assert_eq!(scale_percent_to_vcp(101, 100), (0x00, 0x64));
    assert_eq!(scale_percent_to_vcp(255, 65535), (0xFF, 0xFF));
    assert_eq!(scale_percent_to_vcp(50, 100_000), (0x80, 0x00));

    // Cooldown triggers at 3 non-permission failures (or immediately on EACCES) and expires at 30 s.
    let mut guard = DdcBusGuardState::default();
    let t0 = Instant::now();
    guard.record_failure(t0, false);
    guard.record_failure(t0, false);
    assert!(guard.check_cooldown(t0).is_ok());
    guard.record_failure(t0, false);
    assert_ddc_status(guard.check_cooldown(t0).unwrap_err(), -11);
    assert_ddc_status(
        guard
            .check_cooldown(t0 + Duration::from_secs(29))
            .unwrap_err(),
        -11,
    );
    assert!(guard.check_cooldown(t0 + Duration::from_secs(30)).is_ok());

    // Success resets consecutive failure streak.
    guard.record_success();
    guard.record_failure(t0, false);
    guard.record_failure(t0, false);
    assert!(guard.check_cooldown(t0).is_ok());

    // Non-existent /dev root and malformed bus names degrade cleanly.
    let missing = PathBuf::from("/nonexistent-niridesk-i2c-test-dir");
    assert!(enumerate_i2c_bus_numbers_in(&missing).is_empty());
    assert!(!has_any_i2c_dev_in(&missing));

    let tmp = make_temp_dir("niridesk-i2c-edge");
    fs::write(tmp.join("i2c-"), "").unwrap();
    fs::write(tmp.join("i2c-1a"), "").unwrap();
    fs::write(tmp.join("i2c-99999999999999999999"), "").unwrap();
    assert!(!has_any_i2c_dev_in(&tmp));
    fs::write(tmp.join("i2c-0"), "").unwrap();
    assert_eq!(enumerate_i2c_bus_numbers_in(&tmp), vec![0]);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn sysfs_backlight_clamps_floor_percent_overflow_and_rejects_negative_or_nan_text() {
    // Small max_raw values must keep raw >= 1 whenever percent > 0, and raw == 0 at 0%.
    for max_raw in [1_u64, 10, 49, 50, 100] {
        let tmp = make_temp_dir("niridesk-backlight-floor");
        fs::write(tmp.join("brightness"), "0\n").unwrap();
        let backend = BrightnessBackend::SysfsBacklight {
            device_name: "floor_bl".into(),
            sysfs_dir: tmp.clone(),
            max_raw,
        };
        write_hardware_brightness_blocking(&backend, 1).unwrap();
        assert_eq!(
            fs::read_to_string(tmp.join("brightness")).unwrap().trim(),
            "1",
            "max_raw={max_raw} at 1% must stay lit"
        );
        write_hardware_brightness_blocking(&backend, 0).unwrap();
        assert_eq!(
            fs::read_to_string(tmp.join("brightness")).unwrap().trim(),
            "0"
        );
        write_hardware_brightness_blocking(&backend, 255).unwrap();
        assert_eq!(
            fs::read_to_string(tmp.join("brightness")).unwrap().trim(),
            max_raw.to_string()
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    // u64::MAX clamping without overflow on writes above 100% and reads above max_raw.
    let tmp = make_temp_dir("niridesk-backlight-parse");
    fs::write(tmp.join("brightness"), "0\n").unwrap();
    let huge = BrightnessBackend::SysfsBacklight {
        device_name: "huge_bl".into(),
        sysfs_dir: tmp.clone(),
        max_raw: u64::MAX,
    };
    write_hardware_brightness_blocking(&huge, 150).unwrap();
    assert_eq!(
        fs::read_to_string(tmp.join("brightness")).unwrap().trim(),
        u64::MAX.to_string()
    );
    assert_eq!(read_hardware_brightness_blocking(&huge).unwrap(), 100);
    write_hardware_brightness_blocking(&huge, 1).unwrap();
    assert_eq!(
        fs::read_to_string(tmp.join("brightness")).unwrap().trim(),
        "184467440737095516"
    );

    // cur > max_raw clamps cleanly to 100%.
    let small = BrightnessBackend::SysfsBacklight {
        device_name: "small_bl".into(),
        sysfs_dir: tmp.clone(),
        max_raw: 1000,
    };
    fs::write(tmp.join("brightness"), "1500\n").unwrap();
    assert_eq!(read_hardware_brightness_blocking(&small).unwrap(), 100);

    // Negative, NaN, inf, empty, and >u64::MAX sysfs text values must return Err.
    for bad in [
        "-1\n",
        "-100\n",
        "NaN\n",
        "nan\n",
        "inf\n",
        "-inf\n",
        "50.5\n",
        "",
        "   \n",
        "99999999999999999999999999999\n",
    ] {
        fs::write(tmp.join("brightness"), bad).unwrap();
        assert!(
            read_hardware_brightness_blocking(&small).is_err(),
            "expected parse error for {bad:?}"
        );
    }
    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn brightness_controller_clamps_out_of_bounds_percent_and_negative_step_deltas() {
    // Public percent API is strictly unsigned `u8` (NaN/negative floats are unrepresentable),
    // while `step(i16)` accepts negative deltas and saturates at `0..=100`.
    let unavail = BrightnessController::unavailable();
    assert_eq!(unavail.output_name(), None);
    assert_eq!(unavail.set_percent(255), 100);
    assert_eq!(unavail.step(-150), 0);
    assert_eq!(unavail.step(-1), 0);
    assert_eq!(unavail.step(i16::MIN), 0);
    assert_eq!(unavail.step(i16::MAX), 100);
    assert!(matches!(
        unavail.refresh_from_hardware().await,
        Err(BrightnessError::NoDisplayAvailable)
    ));
}
