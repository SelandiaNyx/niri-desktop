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
    ENE_CMD_QUERY_FIRMWARE, ENE_CMD_SET_EFFECT, ENE_CMD_SET_EFFECT_COLOR, ENE_DIRECT_APPLY_FLAG,
    ENE_DIRECT_OVERFLOW_FLAG, ENE_LEDS_PER_DIRECT_PACKET, ENE_MAX_EFFECT_LEDS, ENE_MS_ARGB_PID,
    ENE_PACKET_LEN, ENE_PAYLOAD_LEN, ENE_REPORT_ID, ENE_USAGE, ENE_USAGE_PAGE, ENE_VID,
    EneArgbController, EneArgbPlan, EnePacket, RgbColor, RgbMode, build_commit_packet,
    build_config_table_query_packet, build_direct_packets, build_effect_color_packet,
    build_effect_packet, build_firmware_query_packet, build_set_mode_packets, effect_led_mask,
    plan_set_mode_dry_run,
};

type HexParseCase = (&'static str, Option<RgbColor>);
type MaskCase = (u8, u8, u16);
type DirectChunkCase = (usize, usize, u8, u8, u8);

/// Canonical 17 Bidi / zero-width / invisible formatting codepoints (`niridesk_design::tokens`).
const BIDI_AND_INVISIBLE: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Representative Unicode whitespace characters stripped by `str::trim()`.
const UNICODE_WHITESPACE: [char; 8] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2003}', '\u{2009}', '\u{202F}', '\u{205F}', '\u{3000}',
];

/// Canonical 65 C0 (`0x00..=0x1F`), DEL (`0x7F`), and C1 (`0x80..=0x9F`) control characters.
const fn c0_del_c1_controls() -> [char; 65] {
    let mut out = ['\0'; 65];
    let mut i = 0;
    while i < 0x20 {
        out[i] = i as u8 as char;
        i += 1;
    }
    out[0x20] = '\x7F';
    let mut j = 0;
    while j < 0x20 {
        out[0x21 + j] = (0x80 + j as u8) as char;
        j += 1;
    }
    out
}

const _: () = {
    assert!(ENE_VID == 0x0CF2);
    assert!(ENE_MS_ARGB_PID == 0x7750);
    assert!(ENE_USAGE_PAGE == 0xFF72);
    assert!(ENE_USAGE == 0x00A1);
    assert!(ENE_REPORT_ID == 0xEC);
    assert!(ENE_PAYLOAD_LEN == 64);
    assert!(ENE_PACKET_LEN == 65);
    assert!(ENE_PACKET_LEN == 1 + ENE_PAYLOAD_LEN);
    assert!(ENE_CMD_SET_EFFECT == 0x35);
    assert!(ENE_CMD_SET_EFFECT_COLOR == 0x36);
    assert!(ENE_CMD_COMMIT == 0x3F);
    assert!(ENE_CMD_COMMIT_MAGIC == 0x55);
    assert!(ENE_CMD_DIRECT == 0x40);
    assert!(ENE_CMD_QUERY_FIRMWARE == 0x82);
    assert!(ENE_CMD_QUERY_CONFIG == 0xB0);
    assert!(ENE_DIRECT_APPLY_FLAG == 0x80);
    assert!(ENE_DIRECT_OVERFLOW_FLAG == 0x10);
    assert!(ENE_LEDS_PER_DIRECT_PACKET == 20);
    assert!(ENE_MAX_EFFECT_LEDS == 16);
    // 5-byte header + 20 * 3-byte RGB triplets fits exactly inside the 65-byte report.
    assert!(5 + ENE_LEDS_PER_DIRECT_PACKET * 3 == ENE_PACKET_LEN);
    // 5-byte header + 16 * 3-byte RGB triplets fits within the 65-byte report.
    assert!(5 + (ENE_MAX_EFFECT_LEDS as usize) * 3 <= ENE_PACKET_LEN);
    assert!(RgbMode::Off.wire_code() == 0x00);
    assert!(RgbMode::Static.wire_code() == 0x01);
    assert!(RgbMode::Breath.wire_code() == 0x02);
    assert!(RgbMode::Direct.wire_code() == 0xFF);
    assert!(RgbColor::OFF.r == 0 && RgbColor::OFF.g == 0 && RgbColor::OFF.b == 0);
};

struct FixedWriteTransport {
    path: PathBuf,
    written: usize,
}

impl HidTransport for FixedWriteTransport {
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

struct FailingWriteTransport {
    path: PathBuf,
    fail_on_call: usize,
    calls: usize,
}

impl HidTransport for FailingWriteTransport {
    fn device_path(&self) -> &Path {
        &self.path
    }

    fn write_output_report(&mut self, report: &[u8]) -> Result<usize, RgbError> {
        self.calls += 1;
        if self.calls == self.fail_on_call {
            return Err(RgbError::PermissionDenied {
                path: self.path.clone(),
            });
        }
        Ok(report.len())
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
    let cases: [HexParseCase; 14] = [
        (" #Ff8040 ", Some(RgbColor::new(0xFF, 0x80, 0x40))),
        ("000000", Some(RgbColor::OFF)),
        ("abcdef", Some(RgbColor::new(0xAB, 0xCD, 0xEF))),
        ("#ABCDEF", Some(RgbColor::new(0xAB, 0xCD, 0xEF))),
        ("", None),
        ("#", None),
        ("##112233", None),
        ("#12345", None),
        ("#1234567", None),
        ("#11223344", None),
        ("0x112233", None),
        ("zz0000", None),
        ("#ff 000", None),
        ("#ééé", None),
    ];
    for (input, expected) in cases {
        assert_eq!(
            RgbColor::from_hex(input).ok(),
            expected,
            "hex parse mismatch for {input:?}"
        );
    }

    let parsed = RgbColor::from_hex(" #Ff8040 ").expect("valid hex color");
    assert_eq!(parsed.to_hex(), "#ff8040");
    assert_eq!(parsed.to_string(), "#ff8040");

    // `u8::from_str_radix` accepts a leading ASCII `'+'` sign in Rust std; `from_hex` must
    // reject any non-hex ASCII byte (signs, separators, fullwidth digits, etc.) up front.
    for invalid_hex in [
        "+a+b+c",
        "+1+2+3",
        "#+a0b0c",
        "-1-2-3",
        "+00000",
        "#00+000",
        "0000+a",
        "#0000+f",
        "#11\t223",
        "#11\n223",
        "１２３４５６",
        "#11223#",
        "112233#",
    ] {
        assert!(
            RgbColor::from_hex(invalid_hex).is_err(),
            "expected invalid hex rejection for {invalid_hex:?}"
        );
    }

    assert_eq!(
        parsed.scale_brightness(50).expect("50% brightness"),
        RgbColor::new(128, 64, 32)
    );
    assert_eq!(
        parsed.scale_brightness(0).expect("0% brightness"),
        RgbColor::OFF
    );
    assert_eq!(parsed.scale_brightness(100).expect("100%"), parsed);
    assert_eq!(
        RgbColor::new(255, 1, 2)
            .scale_brightness(1)
            .expect("1% rounding"),
        RgbColor::new(3, 0, 0)
    );
    assert_eq!(
        RgbColor::new(1, 255, 100)
            .scale_brightness(50)
            .expect("half-up"),
        RgbColor::new(1, 128, 50)
    );
    assert_eq!(
        RgbColor::new(255, 255, 255)
            .scale_brightness(99)
            .expect("99%"),
        RgbColor::new(252, 252, 252)
    );
    for invalid in [101u8, 128, 255] {
        assert!(matches!(
            parsed.scale_brightness(invalid),
            Err(RgbError::OutOfRange {
                name: "brightness",
                value,
                min: 0,
                max: 100,
            }) if value == u64::from(invalid)
        ));
    }

    // Scaling must be monotonically non-decreasing across 0..=100.
    let mut prev = 0u8;
    for pct in 0..=100 {
        let cur = RgbColor::new(255, 255, 255)
            .scale_brightness(pct)
            .expect("valid brightness")
            .r;
        assert!(cur >= prev, "brightness monotonicity broke at {pct}%");
        prev = cur;
    }

    let design_rgb: niridesk_design::Rgb = parsed.into();
    assert_eq!(RgbColor::from(design_rgb), parsed);
    let json = serde_json::to_string(&parsed).expect("serialize color");
    assert_eq!(
        serde_json::from_str::<RgbColor>(&json).expect("deserialize color"),
        parsed
    );
}

#[test]
fn color_hex_and_mode_slug_reject_bidi_controls_and_handle_unicode_whitespace() {
    for ws in UNICODE_WHITESPACE {
        let color_s = format!("{ws}#12AbCd{ws}");
        assert_eq!(
            RgbColor::from_hex(&color_s).expect("trimmed unicode ws hex"),
            RgbColor::new(0x12, 0xAB, 0xCD)
        );
        let mode_s = format!("{ws}BREATHING{ws}");
        assert_eq!(RgbMode::from_slug(&mode_s), Some(RgbMode::Breath));
    }

    // Soft hyphen (U+00AD) is also non-hex and must be rejected alongside canonical 17 Bidi.
    for ch in BIDI_AND_INVISIBLE.into_iter().chain(['\u{00AD}']) {
        let prefix = format!("{ch}#112233");
        let suffix = format!("#112233{ch}");
        let inner = format!("#11{ch}2233");
        assert!(RgbColor::from_hex(&prefix).is_err(), "bidi prefix U+{:04X}", ch as u32);
        assert!(RgbColor::from_hex(&suffix).is_err(), "bidi suffix U+{:04X}", ch as u32);
        assert!(RgbColor::from_hex(&inner).is_err(), "bidi inner U+{:04X}", ch as u32);

        if ch != '\u{00AD}' {
            assert_eq!(RgbMode::from_slug(&format!("{ch}static")), None);
            assert_eq!(RgbMode::from_slug(&format!("static{ch}")), None);
            assert_eq!(RgbMode::from_slug(&format!("sta{ch}tic")), None);
        }
    }

    for ch in c0_del_c1_controls() {
        let inner_color = format!("#11{ch}2233");
        assert!(
            RgbColor::from_hex(&inner_color).is_err(),
            "control inner U+{:04X}",
            ch as u32
        );
        let inner_mode = format!("sta{ch}tic");
        assert_eq!(RgbMode::from_slug(&inner_mode), None);

        // Rust's `str::trim()` strips `char::is_whitespace` controls (HT/LF/VT/FF/CR/NEL).
        let is_trimmed_ws = ch.is_whitespace();
        let bounded_color = format!("{ch}#112233{ch}");
        assert_eq!(
            RgbColor::from_hex(&bounded_color).is_ok(),
            is_trimmed_ws,
            "control boundary U+{:04X}",
            ch as u32
        );
        let bounded_mode = format!("{ch}solid{ch}");
        assert_eq!(
            RgbMode::from_slug(&bounded_mode),
            is_trimmed_ws.then_some(RgbMode::Static),
            "mode boundary U+{:04X}",
            ch as u32
        );
    }

    assert_eq!(RgbMode::default(), RgbMode::Static);
    for (slug, expected) in [
        ("off", Some(RgbMode::Off)),
        ("disabled", Some(RgbMode::Off)),
        ("static", Some(RgbMode::Static)),
        ("SOLID", Some(RgbMode::Static)),
        ("breath", Some(RgbMode::Breath)),
        ("breathing", Some(RgbMode::Breath)),
        ("pulse", Some(RgbMode::Breath)),
        ("direct", Some(RgbMode::Direct)),
        ("", None),
        ("rainbow", None),
        ("static ", Some(RgbMode::Static)),
    ] {
        assert_eq!(RgbMode::from_slug(slug), expected, "slug {slug:?}");
    }
    for mode in [
        RgbMode::Off,
        RgbMode::Static,
        RgbMode::Breath,
        RgbMode::Direct,
    ] {
        let json = serde_json::to_string(&mode).expect("serialize mode");
        assert_eq!(
            serde_json::from_str::<RgbMode>(&json).expect("deserialize mode"),
            mode
        );
        assert_eq!(RgbMode::from_slug(mode.as_str()), Some(mode));
    }
}

#[test]
fn query_commit_effect_and_effect_color_framing_enforce_65_byte_bounds() {
    let fw = build_firmware_query_packet();
    assert_eq!(fw.bytes.len(), ENE_PACKET_LEN);
    assert_eq!(fw.report_id(), ENE_REPORT_ID);
    assert_eq!(fw.command(), ENE_CMD_QUERY_FIRMWARE);
    assert!(fw.bytes[2..].iter().all(|&b| b == 0));

    let cfg = build_config_table_query_packet();
    assert_eq!(cfg.report_id(), ENE_REPORT_ID);
    assert_eq!(cfg.command(), ENE_CMD_QUERY_CONFIG);
    assert!(cfg.bytes[2..].iter().all(|&b| b == 0));

    let commit = build_commit_packet();
    assert_eq!(
        commit.bytes[..3],
        [ENE_REPORT_ID, ENE_CMD_COMMIT, ENE_CMD_COMMIT_MAGIC]
    );
    assert!(commit.bytes[3..].iter().all(|&b| b == 0));

    for mode in [
        RgbMode::Off,
        RgbMode::Static,
        RgbMode::Breath,
        RgbMode::Direct,
    ] {
        for shutdown in [false, true] {
            let eff = build_effect_packet(3, mode, shutdown);
            assert_eq!(eff.report_id(), ENE_REPORT_ID);
            assert_eq!(eff.command(), ENE_CMD_SET_EFFECT);
            assert_eq!(
                eff.bytes[2..6],
                [3, 0x00, u8::from(shutdown), mode.wire_code()]
            );
            assert!(eff.bytes[6..].iter().all(|&b| b == 0));
        }
    }

    let mask_cases: [MaskCase; 7] = [
        (0, 16, 0xFFFF),
        (0, 1, 0x0001),
        (15, 1, 0x8000),
        (16, 1, 0x0000),
        (4, 0, 0x0000),
        (14, 5, 0xC000),
        (255, 255, 0x0000),
    ];
    for (start, count, expected) in mask_cases {
        assert_eq!(
            effect_led_mask(start, count),
            expected,
            "mask({start}, {count})"
        );
    }

    let pkt = build_effect_color_packet(2, 2, RgbColor::new(1, 2, 3), true).expect("valid slice");
    assert_eq!(pkt.bytes[0..5], [ENE_REPORT_ID, ENE_CMD_SET_EFFECT_COLOR, 0x00, 0x0C, 0x01]);
    assert!(pkt.bytes[5..11].iter().all(|&b| b == 0));
    assert_eq!(pkt.bytes[11..17], [1, 2, 3, 1, 2, 3]);
    assert!(pkt.bytes[17..].iter().all(|&b| b == 0));

    let full = build_effect_color_packet(0, 16, RgbColor::new(9, 8, 7), false).expect("full 16");
    assert_eq!(full.bytes[2..5], [0xFF, 0xFF, 0x00]);
    assert!(full.bytes[53..].iter().all(|&b| b == 0));

    for (start, count, expected_name) in [
        (0, 0, "led_count"),
        (0, 17, "led_count"),
        (0, u8::MAX, "led_count"),
        (15, 2, "start_led + led_count"),
        (16, 1, "start_led + led_count"),
        (250, 10, "start_led + led_count"),
    ] {
        assert!(matches!(
            build_effect_color_packet(start, count, RgbColor::OFF, false),
            Err(RgbError::OutOfRange { name, .. }) if name == expected_name
        ));
    }

    let summary = pkt.summary();
    assert_eq!(summary.len, ENE_PACKET_LEN);
    assert_eq!(summary.hex, pkt.format_hex());
    assert_eq!(summary.hex.split(' ').count(), ENE_PACKET_LEN);
}

#[test]
fn direct_packets_chunk_by_20_and_set_overflow_and_apply_flags() {
    assert!(matches!(
        build_direct_packets(0x01, &[]),
        Err(RgbError::OutOfRange {
            name: "colors.len",
            value: 0,
            min: 1,
            max: 512,
        })
    ));
    assert!(matches!(
        build_direct_packets(0x01, &vec![RgbColor::OFF; 513]),
        Err(RgbError::OutOfRange {
            name: "colors.len",
            value: 513,
            min: 1,
            max: 512,
        })
    ));

    // (total_leds, expected_pkts, last_flags, last_offset, last_chunk_len)
    let cases: [DirectChunkCase; 7] = [
        (1, 1, 0x02 | ENE_DIRECT_APPLY_FLAG, 0, 1),
        (20, 1, 0x02 | ENE_DIRECT_APPLY_FLAG, 0, 20),
        (21, 2, 0x02 | ENE_DIRECT_APPLY_FLAG, 20, 1),
        (255, 13, 0x02 | ENE_DIRECT_APPLY_FLAG, 240, 15),
        (256, 13, 0x02 | ENE_DIRECT_APPLY_FLAG, 240, 16),
        (
            270,
            14,
            0x02 | ENE_DIRECT_OVERFLOW_FLAG | ENE_DIRECT_APPLY_FLAG,
            4,
            10,
        ),
        (
            512,
            26,
            0x02 | ENE_DIRECT_OVERFLOW_FLAG | ENE_DIRECT_APPLY_FLAG,
            244,
            12,
        ),
    ];
    for (total, expected_pkts, last_flags, last_offset, last_count) in cases {
        let leds: Vec<RgbColor> = (0..total)
            .map(|i| RgbColor::new((i & 0xFF) as u8, ((i >> 1) & 0xFF) as u8, 0x5A))
            .collect();
        let pkts = build_direct_packets(0x02, &leds).expect("valid direct sequence");
        assert_eq!(pkts.len(), expected_pkts, "total={total}");

        let mut decoded = Vec::with_capacity(total);
        for (idx, pkt) in pkts.iter().enumerate() {
            assert_eq!(pkt.report_id(), ENE_REPORT_ID);
            assert_eq!(pkt.command(), ENE_CMD_DIRECT);
            let is_last = idx + 1 == pkts.len();
            assert_eq!(
                pkt.bytes[2] & ENE_DIRECT_APPLY_FLAG != 0,
                is_last,
                "apply flag mismatch total={total} idx={idx}"
            );
            let chunk = usize::from(pkt.bytes[4]);
            for i in 0..chunk {
                let base = 5 + i * 3;
                decoded.push(RgbColor::new(
                    pkt.bytes[base],
                    pkt.bytes[base + 1],
                    pkt.bytes[base + 2],
                ));
            }
            assert!(
                pkt.bytes[5 + chunk * 3..].iter().all(|&b| b == 0),
                "trailing bytes not zeroed total={total} idx={idx}"
            );
        }
        assert_eq!(decoded, leds, "payload round-trip mismatch total={total}");
        let last = pkts.last().expect("non-empty");
        assert_eq!(last.bytes[2..5], [last_flags, last_offset, last_count]);
    }
}

#[test]
fn set_mode_sequences_cover_all_modes_commit_and_error_paths() {
    for mode in [
        RgbMode::Off,
        RgbMode::Static,
        RgbMode::Breath,
        RgbMode::Direct,
    ] {
        for commit in [false, true] {
            let (effective, pkts) =
                build_set_mode_packets(1, mode, RgbColor::new(200, 100, 50), 50, 4, commit)
                    .expect("valid mode packets");
            let expected_effective = if mode == RgbMode::Off {
                RgbColor::OFF
            } else {
                RgbColor::new(100, 50, 25)
            };
            assert_eq!(effective, expected_effective);
            let expected_len = 1 + usize::from(mode != RgbMode::Direct) + usize::from(commit);
            assert_eq!(pkts.len(), expected_len);
            assert_eq!(pkts[0].command(), ENE_CMD_SET_EFFECT);
            if commit {
                assert_eq!(pkts.last().map(EnePacket::command), Some(ENE_CMD_COMMIT));
            }
        }
        assert!(matches!(
            build_set_mode_packets(0, mode, RgbColor::OFF, 101, 4, false),
            Err(RgbError::OutOfRange {
                name: "brightness", ..
            })
        ));
    }

    // Direct mode skips `0x36` effect color packets, so `led_count` is not checked against `1..=16`.
    let (_, direct_zero) =
        build_set_mode_packets(0, RgbMode::Direct, RgbColor::OFF, 100, 0, false)
            .expect("direct skips 0x36");
    assert_eq!(direct_zero.len(), 1);
}

#[test]
fn controller_verifies_full_65_byte_transfers_and_propagates_errors() {
    let mut mock = MockHidTransport::new("/dev/hidraw-mock-ene");
    let mut ctrl = EneArgbController::new(&mut mock);
    let plan = ctrl
        .apply_mode(0, RgbMode::Direct, RgbColor::new(200, 100, 50), 50, 4)
        .expect("direct mode apply");
    assert!(!plan.dry_run);
    assert_eq!(plan.device_path, Some(PathBuf::from("/dev/hidraw-mock-ene")));
    assert_eq!(plan.effective_color, RgbColor::new(100, 50, 25));
    assert_eq!(plan.packets.len(), 2);
    assert_eq!(ctrl.transport().sent.len(), 2);
    assert!(ctrl.transport().sent.iter().all(|p| p.len == ENE_PACKET_LEN));

    let direct_leds = vec![RgbColor::new(1, 2, 3); 21];
    let summaries = ctrl
        .send_direct(0x03, &direct_leds)
        .expect("direct stream send");
    assert_eq!(summaries.len(), 2);
    let recovered = ctrl.into_transport();
    assert_eq!(recovered.sent.len(), 4);

    let dry = plan_set_mode_dry_run(
        0,
        RgbMode::Static,
        RgbColor::new(255, 0, 0),
        100,
        1,
        Some(PathBuf::from("/dev/hidraw-dry")),
    )
    .expect("dry run plan");
    assert!(dry.dry_run);
    assert_eq!(dry.packets.len(), 3);
    let plan_json = serde_json::to_string(&dry).expect("serialize plan");
    assert_eq!(
        serde_json::from_str::<EneArgbPlan>(&plan_json).expect("deserialize plan"),
        dry
    );

    let (_, mode_pkts) =
        build_set_mode_packets(0, RgbMode::Static, RgbColor::new(10, 20, 30), 100, 1, false)
            .expect("mode packets");
    for bad_len in [0usize, ENE_PACKET_LEN - 1, ENE_PACKET_LEN + 1] {
        let mut bad = EneArgbController::new(FixedWriteTransport {
            path: PathBuf::from("/dev/hidraw-bad-len"),
            written: bad_len,
        });
        assert!(matches!(
            bad.send_packet(&mode_pkts[0]),
            Err(RgbError::ShortTransfer {
                expected: ENE_PACKET_LEN,
                actual,
            }) if actual == bad_len
        ));
    }

    let mut failing = EneArgbController::new(FailingWriteTransport {
        path: PathBuf::from("/dev/hidraw-denied"),
        fail_on_call: 2,
        calls: 0,
    });
    assert!(matches!(
        failing.apply_mode(0, RgbMode::Static, RgbColor::new(10, 20, 30), 100, 1),
        Err(RgbError::PermissionDenied { .. })
    ));
    assert_eq!(failing.into_transport().calls, 2);
}
