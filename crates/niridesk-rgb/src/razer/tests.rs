//! Unit tests for Razer report framing, XOR CRC-8, DPI/stage/polling/power bounds, busy retry,
//! and echoed response-header validation.

use std::time::Duration;

use crate::error::RgbError;
use crate::hidraw::MockHidTransport;

use super::{
    DpiPair, DpiStages, LowBatteryThreshold, PollingRate, RAZER_ARGS_LEN, RAZER_CLASS_DPI,
    RAZER_CLASS_MISC, RAZER_CMD_GET_DPI_STAGES, RAZER_CMD_SET_DPI_STAGES, RAZER_CMD_SET_DPI_XY,
    RAZER_CMD_SET_POLLING_RATE, RAZER_HIDRAW_BUF_LEN, RAZER_MAX_DPI, RAZER_MAX_DPI_STAGES,
    RAZER_MAX_IDLE_SECS, RAZER_MAX_LOW_BATT_PCT, RAZER_MAX_LOW_BATT_RAW, RAZER_MIN_DPI,
    RAZER_MIN_IDLE_SECS, RAZER_MIN_LOW_BATT_PCT, RAZER_MIN_LOW_BATT_RAW, RAZER_NOSTORE,
    RAZER_PROTOCOL_TYPE, RAZER_REPORT_LEN, RAZER_TX_ID_DA_V3_HS, RAZER_VARSTORE,
    RazerMouseController, RazerReport, RazerStatus, cmd_get_battery_level, cmd_get_charging_status,
    cmd_get_dpi, cmd_get_dpi_stages, cmd_get_idle_time, cmd_get_low_battery_threshold,
    cmd_get_polling_rate, cmd_set_dpi, cmd_set_dpi_stages, cmd_set_idle_time,
    cmd_set_low_battery_threshold, cmd_set_polling_rate, parse_battery_level,
    parse_charging_status, parse_dpi, parse_dpi_stages, parse_idle_time,
    parse_low_battery_threshold, parse_polling_rate,
};

fn ok_reply(mut req: RazerReport) -> RazerReport {
    req.status = RazerStatus::Successful.to_byte();
    req.finalize_crc();
    req
}

#[test]
fn report_framing_clamps_data_size_and_round_trips_hidraw_buffer() {
    let mut r = RazerReport::new(
        RAZER_TX_ID_DA_V3_HS,
        RAZER_CLASS_DPI,
        RAZER_CMD_SET_DPI_XY,
        250,
    );
    assert_eq!(r.status, RazerStatus::NewCommand.to_byte());
    assert_eq!(r.protocol_type, RAZER_PROTOCOL_TYPE);
    assert_eq!(r.data_size, RAZER_ARGS_LEN as u8);
    assert_eq!(r.remaining_packets, 0);
    assert_eq!(r.reserved, 0);
    assert!(r.verify_crc());

    r.remaining_packets = 0x0102;
    r.arguments[0] = 0xAA;
    r.arguments[RAZER_ARGS_LEN - 1] = 0x55;
    r.reserved = 0xFE; // Wire serializer must always zero reserved byte 89.
    r.crc = 0x00; // Deliberately stale; to_bytes() must recompute byte 88.

    let raw = r.to_bytes();
    assert_eq!(raw.len(), RAZER_REPORT_LEN);
    assert_eq!(raw[2], 0x01);
    assert_eq!(raw[3], 0x02);
    assert_eq!(raw[8], 0xAA);
    assert_eq!(raw[87], 0x55);
    assert_eq!(raw[89], 0x00);

    let expected_xor = raw[2..88].iter().fold(0u8, |acc, &b| acc ^ b);
    assert_eq!(raw[88], expected_xor);

    let parsed = RazerReport::from_bytes(&raw);
    assert!(parsed.verify_crc());
    assert_eq!(parsed.remaining_packets, 0x0102);
    assert_eq!(parsed.arguments[0], 0xAA);
    assert_eq!(parsed.arguments[RAZER_ARGS_LEN - 1], 0x55);
    assert_eq!(parsed.reserved, 0x00);

    // 91-byte hidraw buffer prepends Report ID 0x00 and strips it on parse even if non-zero.
    let mut hidraw = r.to_hidraw_buffer();
    assert_eq!(hidraw.len(), RAZER_HIDRAW_BUF_LEN);
    assert_eq!(hidraw[0], 0x00);
    assert_eq!(&hidraw[1..], &raw[..]);
    hidraw[0] = 0x07;
    assert_eq!(RazerReport::from_hidraw_buffer(&hidraw), parsed);

    // Preview exposes only active data_size bytes in args_hex.
    let mut short = RazerReport::new(RAZER_TX_ID_DA_V3_HS, RAZER_CLASS_MISC, 0x85, 2);
    short.arguments[0] = 0x08;
    short.arguments[1] = 0xAB;
    short.arguments[2] = 0xCD;
    let preview = short.preview("poll");
    assert_eq!(preview.description, "poll");
    assert_eq!(preview.hidraw_buf_len, RAZER_HIDRAW_BUF_LEN);
    assert_eq!(preview.crc, short.to_bytes()[88]);
    assert_eq!(preview.args_hex, "08 ab");
}

#[test]
fn crc_covers_bytes_2_to_88_only_and_status_enum_round_trips() {
    let base = cmd_get_battery_level();
    let crc = base.crc;

    // status (byte 0), transaction_id (byte 1), and reserved (byte 89) are excluded from CRC.
    let mut header_tweaked = base.clone();
    header_tweaked.status = RazerStatus::Successful.to_byte();
    header_tweaked.transaction_id = 0x99;
    header_tweaked.reserved = 0x77;
    assert_eq!(header_tweaked.compute_crc(), crc);
    assert!(header_tweaked.verify_crc());
    header_tweaked.finalize_crc();
    assert_eq!(header_tweaked.reserved, 0x00);

    // Every field inside bytes 2..88 invalidates the XOR checksum when flipped.
    for mutate in [
        (|r: &mut RazerReport| r.remaining_packets ^= 0x0001) as fn(&mut RazerReport),
        |r| r.protocol_type ^= 0x01,
        |r| r.data_size ^= 0x01,
        |r| r.command_class ^= 0x01,
        |r| r.command_id ^= 0x01,
        |r| r.arguments[0] ^= 0x80,
        |r| r.arguments[RAZER_ARGS_LEN - 1] ^= 0x01,
    ] {
        let mut copy = base.clone();
        mutate(&mut copy);
        assert!(!copy.verify_crc());
        let updated = copy.finalize_crc();
        assert_eq!(updated, copy.crc);
        assert!(copy.verify_crc());
    }

    for (byte, expected, name) in [
        (0x00, RazerStatus::NewCommand, "new_command"),
        (0x01, RazerStatus::Busy, "busy"),
        (0x02, RazerStatus::Successful, "successful"),
        (0x03, RazerStatus::Failure, "failure"),
        (0x04, RazerStatus::Timeout, "timeout"),
        (0x05, RazerStatus::NotSupported, "not_supported"),
        (0x7F, RazerStatus::Unknown(0x7F), "unknown"),
    ] {
        let status = RazerStatus::from_byte(byte);
        assert_eq!(status, expected);
        assert_eq!(status.to_byte(), byte);
        assert_eq!(status.as_str(), name);
    }
}

#[test]
fn transact_rejects_mismatched_command_class_id_or_tx_id_even_with_valid_crc() {
    // 1. Stale charging-status reply returned for a battery-level request (command_id mismatch).
    let mut wrong_cmd = cmd_get_charging_status();
    wrong_cmd.status = RazerStatus::Successful.to_byte();
    wrong_cmd.arguments[1] = 1;
    wrong_cmd.finalize_crc();

    let mut mock_cmd = MockHidTransport::new("/dev/hidraw-mock-razer");
    mock_cmd.push_feature_reply(wrong_cmd.to_hidraw_buffer().to_vec());
    let mut ctrl_cmd =
        RazerMouseController::new(&mut mock_cmd).with_timing(Duration::ZERO, Duration::ZERO, 2);
    assert!(matches!(
        ctrl_cmd.get_battery(),
        Err(RgbError::RazerMalformedResponse(_))
    ));

    // 2. Mismatched command_class with matching tx_id, matching command_id, and valid CRC.
    let mut wrong_class = cmd_get_battery_level();
    wrong_class.command_class = RAZER_CLASS_DPI;
    wrong_class.status = RazerStatus::Successful.to_byte();
    wrong_class.arguments[1] = 128;
    wrong_class.finalize_crc();

    let mut mock_class = MockHidTransport::new("/dev/hidraw-mock-razer");
    mock_class.push_feature_reply(wrong_class.to_hidraw_buffer().to_vec());
    let mut ctrl_class =
        RazerMouseController::new(&mut mock_class).with_timing(Duration::ZERO, Duration::ZERO, 2);
    assert!(matches!(
        ctrl_class.get_battery(),
        Err(RgbError::RazerMalformedResponse(_))
    ));

    // 3. Mismatched transaction_id with valid CRC and matching class/id.
    let mut wrong_tx = cmd_get_battery_level();
    wrong_tx.transaction_id = 0xFF;
    wrong_tx.status = RazerStatus::Successful.to_byte();
    wrong_tx.arguments[1] = 128;
    wrong_tx.finalize_crc();

    let mut mock_tx = MockHidTransport::new("/dev/hidraw-mock-razer");
    mock_tx.push_feature_reply(wrong_tx.to_hidraw_buffer().to_vec());
    let mut ctrl_tx =
        RazerMouseController::new(&mut mock_tx).with_timing(Duration::ZERO, Duration::ZERO, 2);
    assert!(matches!(
        ctrl_tx.get_battery(),
        Err(RgbError::RazerMalformedResponse(_))
    ));
}

#[test]
fn transact_validates_crc_data_size_busy_retries_status_and_transfer_length() {
    let req = cmd_get_polling_rate();

    // 1. Corrupted CRC on Successful reply.
    let mut bad_crc = ok_reply(req.clone());
    bad_crc.arguments[0] = PollingRate::Hz1000.wire_code();
    let mut bad_crc_buf = bad_crc.to_hidraw_buffer();
    bad_crc_buf[89] ^= 0xFF; // Byte 89 in hidraw buffer is report byte 88 (CRC).
    let mut mock = MockHidTransport::new("/dev/hidraw-mock-razer");
    mock.push_feature_reply(bad_crc_buf.to_vec());
    let mut ctrl =
        RazerMouseController::new(&mut mock).with_timing(Duration::ZERO, Duration::ZERO, 2);
    assert!(matches!(
        ctrl.transact(&req),
        Err(RgbError::RazerCrcMismatch { .. })
    ));

    // 2. data_size > RAZER_ARGS_LEN (80) on wire with valid CRC.
    let mut oversized = ok_reply(req.clone());
    oversized.data_size = (RAZER_ARGS_LEN as u8) + 1;
    oversized.finalize_crc();
    let mut mock = MockHidTransport::new("/dev/hidraw-mock-razer");
    mock.push_feature_reply(oversized.to_hidraw_buffer().to_vec());
    let mut ctrl =
        RazerMouseController::new(&mut mock).with_timing(Duration::ZERO, Duration::ZERO, 1);
    assert!(matches!(
        ctrl.transact(&req),
        Err(RgbError::RazerMalformedResponse(_))
    ));

    // 3. Busy retry succeeds when a later reply is Successful.
    let mut busy = req.clone();
    busy.status = RazerStatus::Busy.to_byte();
    let mut ok = ok_reply(req.clone());
    ok.arguments[0] = PollingRate::Hz500.wire_code();
    ok.finalize_crc();
    let mut mock = MockHidTransport::new("/dev/hidraw-mock-razer");
    mock.push_feature_reply(busy.to_hidraw_buffer().to_vec());
    mock.push_feature_reply(ok.to_hidraw_buffer().to_vec());
    let mut ctrl =
        RazerMouseController::new(&mut mock).with_timing(Duration::ZERO, Duration::ZERO, 3);
    assert_eq!(ctrl.get_polling_rate().unwrap(), PollingRate::Hz500);

    // 4. Exhausted Busy retries; max_busy_retries=0 clamps to 1 attempt.
    let mut mock = MockHidTransport::new("/dev/hidraw-mock-razer");
    mock.push_feature_reply(busy.to_hidraw_buffer().to_vec());
    let mut ctrl =
        RazerMouseController::new(&mut mock).with_timing(Duration::ZERO, Duration::ZERO, 0);
    assert!(matches!(
        ctrl.transact(&req),
        Err(RgbError::RazerBusy { attempts: 1 })
    ));

    // 5. Device error statuses propagate class/id/status string.
    for (byte, label) in [
        (0x03, "failure"),
        (0x04, "timeout"),
        (0x05, "not_supported"),
        (0xEE, "unknown"),
    ] {
        let mut err_rep = req.clone();
        err_rep.status = byte;
        let mut mock = MockHidTransport::new("/dev/hidraw-mock-razer");
        mock.push_feature_reply(err_rep.to_hidraw_buffer().to_vec());
        let mut ctrl =
            RazerMouseController::new(&mut mock).with_timing(Duration::ZERO, Duration::ZERO, 1);
        assert!(matches!(
            ctrl.transact(&req),
            Err(RgbError::RazerCommandError {
                class: RAZER_CLASS_MISC,
                id: 0x85,
                status,
            }) if status == label
        ));
    }

    // Length includes the leading zero report byte for unnumbered HID.
    let mut mock = MockHidTransport::new("/dev/hidraw-mock-razer");
    mock.push_feature_reply(ok.to_hidraw_buffer()[..RAZER_REPORT_LEN - 1].to_vec());
    let mut ctrl =
        RazerMouseController::new(&mut mock).with_timing(Duration::ZERO, Duration::ZERO, 1);
    assert!(matches!(
        ctrl.transact(&req),
        Err(RgbError::ShortTransfer {
            expected: RAZER_HIDRAW_BUF_LEN,
            actual: 89,
        })
    ));

    let mut mock = MockHidTransport::new("/dev/hidraw-mock-razer");
    mock.push_feature_reply(ok.to_hidraw_buffer()[..RAZER_REPORT_LEN].to_vec());
    let mut ctrl =
        RazerMouseController::new(&mut mock).with_timing(Duration::ZERO, Duration::ZERO, 1);
    assert!(matches!(
        ctrl.get_polling_rate(),
        Err(RgbError::ShortTransfer { actual: 90, .. })
    ));
    for unexpected in 0..3 {
        let mut reply = ok.clone();
        match unexpected {
            1 => reply.protocol_type = 1,
            2 => reply.remaining_packets = 1,
            _ => {}
        }
        reply.finalize_crc();
        let mut bytes = reply.to_hidraw_buffer();
        if unexpected == 0 {
            bytes[0] = 1;
        }
        let mut mock = MockHidTransport::new("/dev/hidraw-mock-razer");
        mock.push_feature_reply(bytes.to_vec());
        let mut ctrl =
            RazerMouseController::new(&mut mock).with_timing(Duration::ZERO, Duration::ZERO, 1);
        assert!(matches!(
            ctrl.get_polling_rate(),
            Err(RgbError::RazerMalformedResponse(_))
        ));
    }
}

#[test]
fn dpi_pair_and_stages_enforce_bounds_and_round_trip() {
    // DpiPair bounds: 100..=26000 on both axes independently.
    assert!(DpiPair::uniform(RAZER_MIN_DPI).is_ok());
    assert!(DpiPair::uniform(RAZER_MAX_DPI).is_ok());
    assert!(matches!(
        DpiPair::new(RAZER_MIN_DPI - 1, 800),
        Err(RgbError::OutOfRange { name: "dpi_x", .. })
    ));
    assert!(matches!(
        DpiPair::new(800, RAZER_MAX_DPI + 1),
        Err(RgbError::OutOfRange { name: "dpi_y", .. })
    ));
    assert!(matches!(
        cmd_set_dpi(RAZER_VARSTORE, DpiPair { x: 0, y: 800 }),
        Err(RgbError::OutOfRange { name: "dpi_x", .. })
    ));

    let pair = DpiPair::new(1600, 3200).unwrap();
    let set_dpi = cmd_set_dpi(RAZER_NOSTORE, pair).unwrap();
    assert_eq!(set_dpi.command_class, RAZER_CLASS_DPI);
    assert_eq!(set_dpi.command_id, RAZER_CMD_SET_DPI_XY);
    assert_eq!(set_dpi.data_size, 0x07);
    assert_eq!(set_dpi.arguments[0], RAZER_NOSTORE);
    assert!(set_dpi.verify_crc());
    assert_eq!(parse_dpi(&set_dpi).unwrap(), pair);

    let mut short_dpi = cmd_get_dpi(RAZER_VARSTORE);
    short_dpi.data_size = 4;
    assert!(matches!(
        parse_dpi(&short_dpi),
        Err(RgbError::RazerMalformedResponse(_))
    ));

    // DpiStages construction bounds.
    assert!(matches!(
        DpiStages::new(1, Vec::new()),
        Err(RgbError::InvalidDpiStages(_))
    ));
    let six = vec![pair; RAZER_MAX_DPI_STAGES + 1];
    assert!(matches!(
        DpiStages::new(1, six),
        Err(RgbError::InvalidDpiStages(_))
    ));
    assert!(matches!(
        DpiStages::new(0, vec![pair]),
        Err(RgbError::InvalidDpiStages(_))
    ));
    assert!(matches!(
        DpiStages::new(2, vec![pair]),
        Err(RgbError::InvalidDpiStages(_))
    ));
    assert!(matches!(
        DpiStages::new(1, vec![DpiPair { x: 50, y: 800 }]),
        Err(RgbError::OutOfRange {
            name: "stage.x",
            ..
        })
    ));

    // Full 5-stage command build and parse round-trip.
    let five = DpiStages::new(
        5,
        vec![
            DpiPair::uniform(400).unwrap(),
            DpiPair::uniform(800).unwrap(),
            DpiPair::new(1200, 1600).unwrap(),
            DpiPair::uniform(3200).unwrap(),
            DpiPair::uniform(RAZER_MAX_DPI).unwrap(),
        ],
    )
    .unwrap();
    let set_stages = cmd_set_dpi_stages(RAZER_VARSTORE, &five).unwrap();
    assert_eq!(set_stages.command_class, RAZER_CLASS_DPI);
    assert_eq!(set_stages.command_id, RAZER_CMD_SET_DPI_STAGES);
    assert_eq!(set_stages.data_size, 0x26);
    assert!(set_stages.verify_crc());
    assert_eq!(parse_dpi_stages(&set_stages).unwrap(), five);
}

#[test]
fn parse_dpi_stages_rejects_empty_truncated_and_out_of_bounds_active_stage() {
    let mut empty = cmd_get_dpi_stages(1);
    empty.arguments[1] = 1;
    empty.arguments[2] = 0;
    assert!(matches!(
        parse_dpi_stages(&empty),
        Err(RgbError::RazerMalformedResponse(_))
    ));

    let mut tiny = cmd_get_dpi_stages(1);
    tiny.data_size = 2;
    assert!(matches!(
        parse_dpi_stages(&tiny),
        Err(RgbError::RazerMalformedResponse(_))
    ));

    // data_size=5 cannot fit even stage 0 (offset 3 + 5 > 5).
    let mut no_fit = cmd_get_dpi_stages(1);
    no_fit.data_size = 5;
    no_fit.arguments[1] = 1;
    no_fit.arguments[2] = 1;
    assert!(matches!(
        parse_dpi_stages(&no_fit),
        Err(RgbError::RazerMalformedResponse(_))
    ));

    let make_two_stage_report = |active_stage: u8| -> RazerReport {
        let mut r = cmd_get_dpi_stages(1);
        r.arguments[1] = active_stage;
        r.arguments[2] = 2;
        // Stage 0: 800x800
        r.arguments[3] = 0;
        r.arguments[4..6].copy_from_slice(&800u16.to_be_bytes());
        r.arguments[6..8].copy_from_slice(&800u16.to_be_bytes());
        // Stage 1: 1600x1600
        r.arguments[10] = 1;
        r.arguments[11..13].copy_from_slice(&1600u16.to_be_bytes());
        r.arguments[13..15].copy_from_slice(&1600u16.to_be_bytes());
        r.finalize_crc();
        r
    };

    assert!(matches!(
        parse_dpi_stages(&make_two_stage_report(0)),
        Err(RgbError::RazerMalformedResponse(_))
    ));
    assert!(matches!(
        parse_dpi_stages(&make_two_stage_report(5)),
        Err(RgbError::RazerMalformedResponse(_))
    ));
    assert_eq!(
        parse_dpi_stages(&make_two_stage_report(2))
            .expect("valid 2-stage reply")
            .active_stage,
        2
    );

    // Truncated 2-stage reply (only stage 0 fits in data_size=10).
    let mut trunc_ok = make_two_stage_report(1);
    trunc_ok.data_size = 10;
    assert!(parse_dpi_stages(&trunc_ok).is_err());
    let mut trunc_oob = make_two_stage_report(2);
    trunc_oob.data_size = 10;
    assert!(matches!(
        parse_dpi_stages(&trunc_oob),
        Err(RgbError::RazerMalformedResponse(_))
    ));

    // Never treat a truncated or inflated table as an undo snapshot.
    let mut clamped = cmd_get_dpi_stages(1);
    clamped.command_id = RAZER_CMD_GET_DPI_STAGES;
    clamped.arguments[1] = 1;
    clamped.arguments[2] = 9;
    clamped.finalize_crc();
    assert!(parse_dpi_stages(&clamped).is_err());
    let mut reordered = make_two_stage_report(1);
    reordered.arguments[10] = 0;
    assert!(parse_dpi_stages(&reordered).is_err());
    let mut invalid = make_two_stage_report(1);
    invalid.arguments[4..6].copy_from_slice(&0u16.to_be_bytes());
    assert!(parse_dpi_stages(&invalid).is_err());
}

#[test]
fn polling_rate_and_power_commands_validate_wire_codes_and_bounds() {
    for (hz, code, rate) in [
        (125, 0x08, PollingRate::Hz125),
        (500, 0x02, PollingRate::Hz500),
        (1000, 0x01, PollingRate::Hz1000),
    ] {
        assert_eq!(PollingRate::from_hz(hz).unwrap(), rate);
        assert_eq!(rate.as_hz(), hz);
        assert_eq!(rate.wire_code(), code);
        assert_eq!(PollingRate::from_wire_code(code).unwrap(), rate);

        let cmd = cmd_set_polling_rate(rate);
        assert_eq!(cmd.command_class, RAZER_CLASS_MISC);
        assert_eq!(cmd.command_id, RAZER_CMD_SET_POLLING_RATE);
        assert_eq!(cmd.data_size, 0x01);
        assert!(cmd.verify_crc());
        assert_eq!(parse_polling_rate(&cmd).unwrap(), rate);
    }

    for unsupported in [0, 250, 2000, 4000, 8000] {
        assert!(matches!(
            PollingRate::from_hz(unsupported),
            Err(RgbError::UnsupportedPollingRate(v)) if v == unsupported
        ));
    }
    for bad_code in [0x00, 0x04, 0xFF] {
        assert!(matches!(
            PollingRate::from_wire_code(bad_code),
            Err(RgbError::RazerMalformedResponse(_))
        ));
    }

    let mut poll_zero = cmd_get_polling_rate();
    poll_zero.data_size = 0;
    assert!(matches!(
        parse_polling_rate(&poll_zero),
        Err(RgbError::RazerMalformedResponse(_))
    ));

    // Battery & charging parsers reject data_size < 2.
    let mut batt = cmd_get_battery_level();
    batt.arguments[1] = 128;
    assert_eq!(parse_battery_level(&batt).unwrap(), (128, 50));
    batt.arguments[1] = 255;
    assert_eq!(parse_battery_level(&batt).unwrap(), (255, 100));
    batt.data_size = 1;
    assert!(matches!(
        parse_battery_level(&batt),
        Err(RgbError::RazerMalformedResponse(_))
    ));

    let mut chg = cmd_get_charging_status();
    assert!(!parse_charging_status(&chg).unwrap());
    chg.arguments[1] = 1;
    assert!(parse_charging_status(&chg).unwrap());
    chg.arguments[1] = 2;
    assert!(parse_charging_status(&chg).is_err());
    chg.arguments[1] = 1;
    chg.data_size = 1;
    assert!(matches!(
        parse_charging_status(&chg),
        Err(RgbError::RazerMalformedResponse(_))
    ));

    // Idle sleep timeout bounds: 60..=900s.
    assert!(cmd_set_idle_time(RAZER_MIN_IDLE_SECS - 1).is_err());
    assert!(cmd_set_idle_time(RAZER_MAX_IDLE_SECS + 1).is_err());
    let idle_cmd = cmd_set_idle_time(RAZER_MAX_IDLE_SECS).unwrap();
    assert!(idle_cmd.verify_crc());
    assert_eq!(parse_idle_time(&idle_cmd).unwrap(), RAZER_MAX_IDLE_SECS);
    let mut idle_short = cmd_get_idle_time();
    idle_short.data_size = 1;
    assert!(matches!(
        parse_idle_time(&idle_short),
        Err(RgbError::RazerMalformedResponse(_))
    ));

    // Low-battery threshold bounds: 5..=25% <-> raw 0x0C..=0x3F.
    assert!(LowBatteryThreshold::from_percent(RAZER_MIN_LOW_BATT_PCT - 1).is_err());
    assert!(LowBatteryThreshold::from_percent(RAZER_MAX_LOW_BATT_PCT + 1).is_err());
    assert_eq!(
        LowBatteryThreshold::from_percent(RAZER_MIN_LOW_BATT_PCT)
            .unwrap()
            .raw,
        0x0D
    );
    assert_eq!(
        LowBatteryThreshold::from_percent(RAZER_MAX_LOW_BATT_PCT)
            .unwrap()
            .raw,
        RAZER_MAX_LOW_BATT_RAW
    );
    assert!(
        cmd_set_low_battery_threshold(LowBatteryThreshold::from_raw(RAZER_MIN_LOW_BATT_RAW - 1))
            .is_err()
    );
    assert!(
        cmd_set_low_battery_threshold(LowBatteryThreshold::from_raw(RAZER_MAX_LOW_BATT_RAW + 1))
            .is_err()
    );
    let low_cmd =
        cmd_set_low_battery_threshold(LowBatteryThreshold::from_raw(RAZER_MAX_LOW_BATT_RAW))
            .unwrap();
    assert!(low_cmd.verify_crc());
    assert_eq!(parse_low_battery_threshold(&low_cmd).unwrap().percent, 25);
    let mut low_zero = cmd_get_low_battery_threshold();
    low_zero.data_size = 0;
    assert!(matches!(
        parse_low_battery_threshold(&low_zero),
        Err(RgbError::RazerMalformedResponse(_))
    ));
}

#[test]
fn query_status_assembles_full_validated_snapshot() {
    let mut batt = ok_reply(cmd_get_battery_level());
    batt.arguments[1] = 204; // ~80%
    batt.finalize_crc();

    let mut chg = ok_reply(cmd_get_charging_status());
    chg.arguments[1] = 1;
    chg.finalize_crc();

    let mut dpi = ok_reply(cmd_get_dpi(RAZER_NOSTORE));
    dpi.arguments[1..3].copy_from_slice(&1600u16.to_be_bytes());
    dpi.arguments[3..5].copy_from_slice(&1600u16.to_be_bytes());
    dpi.finalize_crc();

    let mut stages = ok_reply(cmd_get_dpi_stages(RAZER_VARSTORE));
    stages.arguments[1] = 1;
    stages.arguments[2] = 1;
    stages.arguments[4..6].copy_from_slice(&1600u16.to_be_bytes());
    stages.arguments[6..8].copy_from_slice(&1600u16.to_be_bytes());
    stages.finalize_crc();

    let mut poll = ok_reply(cmd_get_polling_rate());
    poll.arguments[0] = PollingRate::Hz1000.wire_code();
    poll.finalize_crc();

    let mut idle = ok_reply(cmd_get_idle_time());
    idle.arguments[0..2].copy_from_slice(&300u16.to_be_bytes());
    idle.finalize_crc();

    let mut low = ok_reply(cmd_get_low_battery_threshold());
    low.arguments[0] = 0x19; // ~10%
    low.finalize_crc();

    let mut mock = MockHidTransport::new("/dev/hidraw-mock-razer");
    for rep in [batt, chg, dpi, stages, poll, idle, low] {
        mock.push_feature_reply(rep.to_hidraw_buffer().to_vec());
    }

    let mut ctrl =
        RazerMouseController::new(&mut mock).with_timing(Duration::ZERO, Duration::ZERO, 2);
    let status = ctrl.query_status().expect("full status snapshot");
    assert_eq!(status.battery.raw_level, 204);
    assert_eq!(status.battery.percent, 80);
    assert!(status.battery.charging);
    assert_eq!(status.dpi, DpiPair::uniform(1600).unwrap());
    assert_eq!(status.dpi_stages.active_stage, 1);
    assert_eq!(status.dpi_stages.stages.len(), 1);
    assert_eq!(status.polling_rate_hz, 1000);
    assert_eq!(status.idle_sleep_seconds, 300);
    assert_eq!(status.low_battery_threshold.raw, 0x19);
    assert_eq!(status.low_battery_threshold.percent, 10);
    assert_eq!(
        mock.sent[2].bytes,
        cmd_get_dpi(RAZER_NOSTORE).to_hidraw_buffer()
    );
    assert_eq!(
        mock.sent[3].bytes,
        cmd_get_dpi_stages(RAZER_VARSTORE).to_hidraw_buffer()
    );
}
