//! Unit tests for Razer response-header validation and DPI stage bounds enforcement.

use std::time::Duration;

use crate::error::RgbError;
use crate::hidraw::MockHidTransport;

use super::{
    RazerMouseController, RazerReport, RazerStatus, cmd_get_battery_level, cmd_get_charging_status,
    cmd_get_dpi_stages, parse_dpi_stages,
};

#[test]
fn transact_rejects_mismatched_command_class_id_or_tx_id_even_with_valid_crc() {
    // 1. Stale charging-status reply returned for a battery-level request.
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

    // 2. Mismatched transaction_id with valid CRC and matching class/id.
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
fn parse_dpi_stages_rejects_empty_and_out_of_bounds_active_stage() {
    let mut empty = cmd_get_dpi_stages(1);
    empty.arguments[1] = 1;
    empty.arguments[2] = 0;
    assert!(matches!(
        parse_dpi_stages(&empty),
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
}
