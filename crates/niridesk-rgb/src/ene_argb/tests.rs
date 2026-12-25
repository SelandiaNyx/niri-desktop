//! Unit tests for ENE MS-ARGB (`0cf2:7750`) framing, brightness scaling, 20-LED chunking, and controller I/O.
//!
//! - **What this file owns**: Isolated unit tests covering `protocol`, `effects`, and `controller`.
//! - **Does NOT own**: Live `/dev/hidraw*` hardware access or end-to-end CLI dry-run checks.
//! - **Safety boundaries**: Uses only in-memory mock transports; never opens or writes to hardware.

use std::path::{Path, PathBuf};

use crate::error::RgbError;
use crate::hidraw::{HidTransport, MockHidTransport};

use super::{
    ENE_CMD_COMMIT, ENE_CMD_COMMIT_MAGIC, ENE_CMD_DIRECT, ENE_CMD_QUERY_CONFIG,
    ENE_CMD_QUERY_FIRMWARE, ENE_DIRECT_APPLY_FLAG, ENE_DIRECT_OVERFLOW_FLAG, ENE_PACKET_LEN,
    ENE_REPORT_ID, EneArgbController, RgbColor, RgbMode, build_commit_packet,
    build_config_table_query_packet, build_direct_packets, build_effect_color_packet,
    build_firmware_query_packet, build_set_mode_packets, effect_led_mask, plan_set_mode_dry_run,
};

struct ShortWriteTransport {
    path: PathBuf,
    written: usize,
}

impl HidTransport for ShortWriteTransport {
    fn device_path(&self) -> &Path {
        &self.path
    }

    fn write_output_report(&mut self, _report: &[u8]) -> Result<usize, RgbError> {
        Ok(self.written)
    }

    fn read_input_report(&mut self, _buf: &mut [u8], timeout_ms: i32) -> Result<usize, RgbError> {
        Err(RgbError::Timeout { timeout_ms })
    }

    fn send_feature_report(&mut self, report: &[u8]) -> Result<usize, RgbError> {
        Ok(report.len())
    }

    fn get_feature_report(&mut self, _buf: &mut [u8]) -> Result<usize, RgbError> {
        Err(RgbError::Timeout { timeout_ms: 0 })
    }
}

#[test]
fn color_hex_and_brightness_scaling_round_and_validate_bounds() {
    let parsed = RgbColor::from_hex(" #Ff8040 ").expect("valid hex color");
    assert_eq!(parsed, RgbColor::new(0xFF, 0x80, 0x40));
    assert_eq!(parsed.to_hex(), "#ff8040");
    assert!(RgbColor::from_hex("#12345").is_err());
    assert!(RgbColor::from_hex("zz0000").is_err());
    assert!(RgbColor::from_hex("#ééé").is_err());

    assert_eq!(
        parsed.scale_brightness(50).expect("50% brightness"),
        RgbColor::new(128, 64, 32)
    );
    assert_eq!(
        parsed.scale_brightness(0).expect("0% brightness"),
        RgbColor::OFF
    );
    assert!(matches!(
        parsed.scale_brightness(101),
        Err(RgbError::OutOfRange {
            name: "brightness",
            ..
        })
    ));

    assert_eq!(RgbMode::from_slug("SOLID"), Some(RgbMode::Static));
    assert_eq!(RgbMode::from_slug("pulse"), Some(RgbMode::Breath));
    assert_eq!(RgbMode::from_slug("disabled"), Some(RgbMode::Off));
    assert_eq!(RgbMode::from_slug("direct"), Some(RgbMode::Direct));
    assert_eq!(RgbMode::from_slug("unknown"), None);
}

#[test]
fn query_commit_and_effect_color_framing_enforce_65_byte_bounds() {
    let fw = build_firmware_query_packet();
    assert_eq!(fw.bytes.len(), ENE_PACKET_LEN);
    assert_eq!(fw.report_id(), ENE_REPORT_ID);
    assert_eq!(fw.command(), ENE_CMD_QUERY_FIRMWARE);

    let cfg = build_config_table_query_packet();
    assert_eq!(cfg.command(), ENE_CMD_QUERY_CONFIG);

    let commit = build_commit_packet();
    assert_eq!(
        commit.bytes[..3],
        [ENE_REPORT_ID, ENE_CMD_COMMIT, ENE_CMD_COMMIT_MAGIC]
    );

    assert_eq!(effect_led_mask(0, 16), 0xFFFF);
    assert_eq!(effect_led_mask(16, 1), 0);
    assert_eq!(effect_led_mask(4, 0), 0);
    assert_eq!(effect_led_mask(14, 5), 0xC000);

    let pkt = build_effect_color_packet(2, 2, RgbColor::new(1, 2, 3), true).expect("valid slice");
    assert_eq!(pkt.bytes[2..5], [0x00, 0x0C, 0x01]);
    assert_eq!(pkt.bytes[11..17], [1, 2, 3, 1, 2, 3]);
    assert!(build_effect_color_packet(0, 0, RgbColor::OFF, false).is_err());
    assert!(build_effect_color_packet(15, 2, RgbColor::OFF, false).is_err());
}

#[test]
fn direct_packets_chunk_by_20_and_set_overflow_and_apply_flags() {
    assert!(build_direct_packets(0x01, &[]).is_err());
    assert!(build_direct_packets(0x01, &vec![RgbColor::OFF; 513]).is_err());

    let leds = vec![RgbColor::new(0x11, 0x22, 0x33); 270];
    let pkts = build_direct_packets(0x02, &leds).expect("270-LED direct sequence");
    assert_eq!(pkts.len(), 14);
    assert_eq!(pkts[0].command(), ENE_CMD_DIRECT);
    assert_eq!(pkts[0].bytes[2..5], [0x02, 0, 20]);
    assert_eq!(pkts[12].bytes[2..5], [0x02, 240, 20]);
    assert_eq!(
        pkts[13].bytes[2..5],
        [0x02 | ENE_DIRECT_OVERFLOW_FLAG | ENE_DIRECT_APPLY_FLAG, 4, 10]
    );
    assert_eq!(pkts[13].bytes[5..8], [0x11, 0x22, 0x33]);
}

#[test]
fn controller_verifies_full_65_byte_transfers_and_skips_color_packet_in_direct_mode() {
    let mut mock = MockHidTransport::new("/dev/hidraw-mock-ene");
    let mut ctrl = EneArgbController::new(&mut mock);
    let plan = ctrl
        .apply_mode(0, RgbMode::Direct, RgbColor::new(200, 100, 50), 50, 4)
        .expect("direct mode apply");
    assert!(!plan.dry_run);
    assert_eq!(plan.effective_color, RgbColor::new(100, 50, 25));
    assert_eq!(plan.packets.len(), 2);
    assert_eq!(mock.sent.len(), 2);
    assert!(mock.sent.iter().all(|p| p.len == ENE_PACKET_LEN));

    let dry = plan_set_mode_dry_run(0, RgbMode::Static, RgbColor::new(255, 0, 0), 100, 1, None)
        .expect("dry run plan");
    assert!(dry.dry_run);
    assert_eq!(dry.packets.len(), 3);

    let (_, mode_pkts) =
        build_set_mode_packets(0, RgbMode::Static, RgbColor::new(10, 20, 30), 100, 1, false)
            .expect("mode packets");
    assert_eq!(mode_pkts.len(), 2);

    let mut short = EneArgbController::new(ShortWriteTransport {
        path: PathBuf::from("/dev/hidraw-short"),
        written: ENE_PACKET_LEN - 1,
    });
    assert!(matches!(
        short.send_packet(&mode_pkts[0]),
        Err(RgbError::ShortTransfer {
            expected: 65,
            actual: 64
        })
    ));
}
