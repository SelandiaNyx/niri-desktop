//! Isolated runtime ZRAM readback and configuration validation. No battery,
//! service, USB or system policy depends on reading swap information.

use crate::fs_safe::transaction::PrivateStage;
use super::super::{ZRAM_GENERATOR_DROPIN_PATH, power_probe::probe_zram0_runtime_in};
use crate::system_ops::validate_ini_or_conf_text;
use std::fs;

#[test]
fn runtime_zram_does_not_fall_back_to_the_next_boot_configuration() {
    let tmp_guard = PrivateStage::in_runtime("power").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let zram0_sys = tmp.join("zram0");
    assert_eq!(probe_zram0_runtime_in(&zram0_sys), (None, None));
    fs::create_dir_all(&zram0_sys).unwrap();
    fs::write(zram0_sys.join("disksize"), "17179869184\n").unwrap();
    assert_eq!(
        probe_zram0_runtime_in(&zram0_sys),
        (Some(17_179_869_184), None)
    );
    for value in ["zstd lz4", "[bad\u{202E}algo] zstd", "[]", "[lz!4]"] {
        fs::write(zram0_sys.join("comp_algorithm"), value).unwrap();
        assert_eq!(
            probe_zram0_runtime_in(&zram0_sys),
            (Some(17_179_869_184), None)
        );
    }
    fs::write(zram0_sys.join("comp_algorithm"), "zstd [lz4]\n").unwrap();
    assert_eq!(
        probe_zram0_runtime_in(&zram0_sys),
        (Some(17_179_869_184), Some("lz4".to_owned()))
    );
    for value in ["0", "broken", "-1"] {
        fs::write(zram0_sys.join("disksize"), value).unwrap();
        assert_eq!(probe_zram0_runtime_in(&zram0_sys), (None, None));
    }
}

#[test]
fn zram_config_validation_is_independent_of_runtime_availability() {
    assert_eq!(
        ZRAM_GENERATOR_DROPIN_PATH,
        niridesk_config::zram::DROPIN_PATH
    );
    let zram_rendered =
        niridesk_config::zram::patch_dropin("", "min(ram / 2, 16384)", "zstd").unwrap();
    validate_ini_or_conf_text(&zram_rendered).unwrap();
    // ZRAM validation rejects arbitrary shell/code and unsupported algos
    assert!(niridesk_config::zram::patch_dropin("", "16384", "lz4").is_ok());
    assert!(niridesk_config::zram::patch_dropin("", "ram / 2", "lzo-rle").is_ok());
    assert!(niridesk_config::zram::patch_dropin("", "16384; rm -rf /", "zstd").is_err());
    assert!(niridesk_config::zram::patch_dropin("", "128", "zstd").is_err());
    assert!(niridesk_config::zram::patch_dropin("", "ram / 2", "gzip").is_err());

    let zram_bidi_err = niridesk_config::zram::patch_dropin("", "ram\u{202E}/2", "zstd")
        .unwrap_err()
        .to_string();
    assert!(!zram_bidi_err.contains('\u{202E}'));
    assert!(zram_bidi_err.contains("control/bidi"));

    for ok_expr in [
        "256",
        "262144",
        " 4096 ",
        "ram",
        "ram * 2",
        "max(min(ram, 8192), 4096)",
    ] {
        let out = niridesk_config::zram::patch_dropin("", ok_expr, " zstd ").unwrap();
        validate_ini_or_conf_text(&out).unwrap();
    }
    let long_zram = "ram+1".repeat(13);
    for bad_expr in [
        "",
        "   ",
        "0",
        "255",
        "262145",
        "999999999",
        "min(4096, 8192)",
        "min(ram / 2, 8192",
        "ram / 2)",
        ")ram(",
        "foo(ram)",
        "ram / cpu",
        "ram_1",
        "1.5 * ram",
        "ram\nExec=sh",
        "ram$(id)",
        "ram`id`",
        "ram\0",
        long_zram.as_str(),
    ] {
        assert!(
            niridesk_config::zram::patch_dropin("", bad_expr, "zstd").is_err(),
            "must reject {bad_expr:?}"
        );
    }
    let algo_err = niridesk_config::zram::patch_dropin("", "ram / 2", "zstd\u{202E}")
        .unwrap_err()
        .to_string();
    assert!(!algo_err.contains('\u{202E}'));
}
