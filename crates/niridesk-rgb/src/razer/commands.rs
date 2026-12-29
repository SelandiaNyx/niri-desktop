//! Pure Razer DeathAdder V3 HyperSpeed command builders and validated response parsers.
//!
//! No I/O is performed here; every parser validates `data_size` and semantic invariants (such as
//! non-empty DPI stages and 1-based `active_stage` bounds) before constructing domain types.

use crate::error::RgbError;

use super::protocol::{
    DpiPair, DpiStages, LowBatteryThreshold, PollingRate, RAZER_ARGS_LEN, RAZER_CLASS_DPI,
    RAZER_CLASS_MISC, RAZER_CLASS_POWER, RAZER_CMD_GET_BATTERY_LEVEL,
    RAZER_CMD_GET_CHARGING_STATUS, RAZER_CMD_GET_DPI_STAGES, RAZER_CMD_GET_DPI_XY,
    RAZER_CMD_GET_IDLE_TIME, RAZER_CMD_GET_LOW_BATTERY_THRESHOLD, RAZER_CMD_GET_POLLING_RATE,
    RAZER_CMD_SET_DPI_STAGES, RAZER_CMD_SET_DPI_XY, RAZER_CMD_SET_IDLE_TIME,
    RAZER_CMD_SET_LOW_BATTERY_THRESHOLD, RAZER_CMD_SET_POLLING_RATE, RAZER_MAX_DPI_STAGES,
    RAZER_MAX_IDLE_SECS, RAZER_MAX_LOW_BATT_RAW, RAZER_MIN_IDLE_SECS, RAZER_MIN_LOW_BATT_RAW,
    RAZER_TX_ID_DA_V3_HS, RazerReport, validate_dpi,
};

/// Build `0x07/0x80` query battery level report (`tx_id = 0x1F`, `data_size = 0x02`).
pub fn cmd_get_battery_level() -> RazerReport {
    RazerReport::new(
        RAZER_TX_ID_DA_V3_HS,
        RAZER_CLASS_POWER,
        RAZER_CMD_GET_BATTERY_LEVEL,
        0x02,
    )
}

/// Parse battery raw level (`0..=255`) and percentage (`0..=100`) from `0x07/0x80` response.
pub fn parse_battery_level(resp: &RazerReport) -> Result<(u8, u8), RgbError> {
    if resp.data_size < 2 {
        return Err(RgbError::RazerMalformedResponse(format!(
            "battery response data_size={} < 2",
            resp.data_size
        )));
    }
    let raw = resp.arguments[1];
    let pct = ((u16::from(raw) * 100 + 127) / 255) as u8;
    Ok((raw, pct))
}

/// Build `0x07/0x84` query charging state report (`tx_id = 0x1F`, `data_size = 0x02`).
pub fn cmd_get_charging_status() -> RazerReport {
    RazerReport::new(
        RAZER_TX_ID_DA_V3_HS,
        RAZER_CLASS_POWER,
        RAZER_CMD_GET_CHARGING_STATUS,
        0x02,
    )
}

/// Parse charging boolean from `0x07/0x84` response (only 0 and 1 are defined).
pub fn parse_charging_status(resp: &RazerReport) -> Result<bool, RgbError> {
    if resp.data_size < 2 {
        return Err(RgbError::RazerMalformedResponse(format!(
            "charging response data_size={} < 2",
            resp.data_size
        )));
    }
    match resp.arguments[1] {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(RgbError::RazerMalformedResponse(
            "charging flag is not boolean".into(),
        )),
    }
}

/// Build `0x04/0x85` get DPI X/Y report (`tx_id = 0x1F`, `data_size = 0x07`).
pub fn cmd_get_dpi(varstore: u8) -> RazerReport {
    let mut r = RazerReport::new(
        RAZER_TX_ID_DA_V3_HS,
        RAZER_CLASS_DPI,
        RAZER_CMD_GET_DPI_XY,
        0x07,
    );
    r.arguments[0] = varstore;
    r.finalize_crc();
    r
}

/// Build `0x04/0x05` set DPI X/Y report (`tx_id = 0x1F`, `data_size = 0x07`, validated `100..=26000`).
pub fn cmd_set_dpi(varstore: u8, dpi: DpiPair) -> Result<RazerReport, RgbError> {
    validate_dpi("dpi_x", dpi.x)?;
    validate_dpi("dpi_y", dpi.y)?;
    let mut r = RazerReport::new(
        RAZER_TX_ID_DA_V3_HS,
        RAZER_CLASS_DPI,
        RAZER_CMD_SET_DPI_XY,
        0x07,
    );
    let x_be = dpi.x.to_be_bytes();
    let y_be = dpi.y.to_be_bytes();
    r.arguments[0] = varstore;
    r.arguments[1] = x_be[0];
    r.arguments[2] = x_be[1];
    r.arguments[3] = y_be[0];
    r.arguments[4] = y_be[1];
    r.arguments[5] = 0x00;
    r.arguments[6] = 0x00;
    r.finalize_crc();
    Ok(r)
}

/// Parse DPI X/Y pair from `0x04/0x85` response.
pub fn parse_dpi(resp: &RazerReport) -> Result<DpiPair, RgbError> {
    if resp.data_size < 5 {
        return Err(RgbError::RazerMalformedResponse(format!(
            "DPI response data_size={} < 5",
            resp.data_size
        )));
    }
    let x = u16::from_be_bytes([resp.arguments[1], resp.arguments[2]]);
    let y = u16::from_be_bytes([resp.arguments[3], resp.arguments[4]]);
    Ok(DpiPair { x, y })
}

/// Build `0x04/0x86` get DPI stages report (`tx_id = 0x1F`, `data_size = 0x26`).
pub fn cmd_get_dpi_stages(varstore: u8) -> RazerReport {
    let mut r = RazerReport::new(
        RAZER_TX_ID_DA_V3_HS,
        RAZER_CLASS_DPI,
        RAZER_CMD_GET_DPI_STAGES,
        0x26,
    );
    r.arguments[0] = varstore;
    r.finalize_crc();
    r
}

/// Build `0x04/0x06` set DPI stages report (`tx_id = 0x1F`, `data_size = 0x26`).
pub fn cmd_set_dpi_stages(varstore: u8, stages: &DpiStages) -> Result<RazerReport, RgbError> {
    let validated = DpiStages::new(stages.active_stage, stages.stages.clone())?;
    let mut r = RazerReport::new(
        RAZER_TX_ID_DA_V3_HS,
        RAZER_CLASS_DPI,
        RAZER_CMD_SET_DPI_STAGES,
        0x26,
    );
    r.arguments[0] = varstore;
    r.arguments[1] = validated.active_stage;
    r.arguments[2] = validated.stages.len() as u8;

    for (idx, pair) in validated.stages.iter().enumerate() {
        let offset = 3 + idx * 7;
        let x_be = pair.x.to_be_bytes();
        let y_be = pair.y.to_be_bytes();
        r.arguments[offset] = idx as u8;
        r.arguments[offset + 1] = x_be[0];
        r.arguments[offset + 2] = x_be[1];
        r.arguments[offset + 3] = y_be[0];
        r.arguments[offset + 4] = y_be[1];
        r.arguments[offset + 5] = 0x00;
        r.arguments[offset + 6] = 0x00;
    }
    r.finalize_crc();
    Ok(r)
}

/// Parse DPI stages table from `0x04/0x86` response, rejecting empty tables or out-of-bounds
/// 1-based `active_stage` indices.
pub fn parse_dpi_stages(resp: &RazerReport) -> Result<DpiStages, RgbError> {
    let limit = usize::from(resp.data_size).min(RAZER_ARGS_LEN);
    if limit < 3 {
        return Err(RgbError::RazerMalformedResponse(format!(
            "DPI stages response data_size={limit} < 3"
        )));
    }
    let active_stage = resp.arguments[1];
    // Truncated or inflated tables cannot stand in for a complete onboard
    // snapshot. The original slot count is needed to recover after failure.
    let count = usize::from(resp.arguments[2]);
    if !(1..=RAZER_MAX_DPI_STAGES).contains(&count) || limit < 3 + 7 * count {
        return Err(RgbError::RazerMalformedResponse(
            "incomplete DPI stages".into(),
        ));
    }
    let mut stages = Vec::with_capacity(count);
    for idx in 0..count {
        let offset = 3 + idx * 7;
        if usize::from(resp.arguments[offset]) != idx {
            return Err(RgbError::RazerMalformedResponse(
                "unexpected DPI stage index".into(),
            ));
        }
        let x = u16::from_be_bytes([resp.arguments[offset + 1], resp.arguments[offset + 2]]);
        let y = u16::from_be_bytes([resp.arguments[offset + 3], resp.arguments[offset + 4]]);
        stages.push(DpiPair { x, y });
    }
    DpiStages::new(active_stage, stages)
        .map_err(|_| RgbError::RazerMalformedResponse("invalid DPI stages".into()))
}

/// Build `0x00/0x85` get polling rate report (`tx_id = 0x1F`, `data_size = 0x01`).
pub fn cmd_get_polling_rate() -> RazerReport {
    RazerReport::new(
        RAZER_TX_ID_DA_V3_HS,
        RAZER_CLASS_MISC,
        RAZER_CMD_GET_POLLING_RATE,
        0x01,
    )
}

/// Build `0x00/0x05` set polling rate report (`tx_id = 0x1F`, `data_size = 0x01`).
pub fn cmd_set_polling_rate(rate: PollingRate) -> RazerReport {
    let mut r = RazerReport::new(
        RAZER_TX_ID_DA_V3_HS,
        RAZER_CLASS_MISC,
        RAZER_CMD_SET_POLLING_RATE,
        0x01,
    );
    r.arguments[0] = rate.wire_code();
    r.finalize_crc();
    r
}

/// Parse polling rate from `0x00/0x85` response.
pub fn parse_polling_rate(resp: &RazerReport) -> Result<PollingRate, RgbError> {
    if resp.data_size < 1 {
        return Err(RgbError::RazerMalformedResponse(
            "polling rate response data_size=0".into(),
        ));
    }
    PollingRate::from_wire_code(resp.arguments[0])
}

/// Build `0x07/0x83` get wireless idle sleep timeout report (`tx_id = 0x1F`, `data_size = 0x02`).
pub fn cmd_get_idle_time() -> RazerReport {
    RazerReport::new(
        RAZER_TX_ID_DA_V3_HS,
        RAZER_CLASS_POWER,
        RAZER_CMD_GET_IDLE_TIME,
        0x02,
    )
}

/// Build `0x07/0x03` set wireless idle sleep timeout report (`60..=900` seconds).
pub fn cmd_set_idle_time(seconds: u16) -> Result<RazerReport, RgbError> {
    if !(RAZER_MIN_IDLE_SECS..=RAZER_MAX_IDLE_SECS).contains(&seconds) {
        return Err(RgbError::OutOfRange {
            name: "sleep_seconds",
            value: u64::from(seconds),
            min: u64::from(RAZER_MIN_IDLE_SECS),
            max: u64::from(RAZER_MAX_IDLE_SECS),
        });
    }
    let mut r = RazerReport::new(
        RAZER_TX_ID_DA_V3_HS,
        RAZER_CLASS_POWER,
        RAZER_CMD_SET_IDLE_TIME,
        0x02,
    );
    let be = seconds.to_be_bytes();
    r.arguments[0] = be[0];
    r.arguments[1] = be[1];
    r.finalize_crc();
    Ok(r)
}

/// Parse idle sleep timeout seconds from `0x07/0x83` response.
pub fn parse_idle_time(resp: &RazerReport) -> Result<u16, RgbError> {
    if resp.data_size < 2 {
        return Err(RgbError::RazerMalformedResponse(format!(
            "idle time response data_size={} < 2",
            resp.data_size
        )));
    }
    Ok(u16::from_be_bytes([resp.arguments[0], resp.arguments[1]]))
}

/// Build `0x07/0x81` get low-battery warning threshold report (`tx_id = 0x1F`, `data_size = 0x01`).
pub fn cmd_get_low_battery_threshold() -> RazerReport {
    RazerReport::new(
        RAZER_TX_ID_DA_V3_HS,
        RAZER_CLASS_POWER,
        RAZER_CMD_GET_LOW_BATTERY_THRESHOLD,
        0x01,
    )
}

/// Build `0x07/0x01` set low-battery warning threshold report (`0x0C..=0x3F`, 5%..=25%).
pub fn cmd_set_low_battery_threshold(
    threshold: LowBatteryThreshold,
) -> Result<RazerReport, RgbError> {
    if !(RAZER_MIN_LOW_BATT_RAW..=RAZER_MAX_LOW_BATT_RAW).contains(&threshold.raw) {
        return Err(RgbError::OutOfRange {
            name: "low_battery_threshold_raw",
            value: u64::from(threshold.raw),
            min: u64::from(RAZER_MIN_LOW_BATT_RAW),
            max: u64::from(RAZER_MAX_LOW_BATT_RAW),
        });
    }
    let mut r = RazerReport::new(
        RAZER_TX_ID_DA_V3_HS,
        RAZER_CLASS_POWER,
        RAZER_CMD_SET_LOW_BATTERY_THRESHOLD,
        0x01,
    );
    r.arguments[0] = threshold.raw;
    r.finalize_crc();
    Ok(r)
}

/// Parse low-battery threshold from `0x07/0x81` response.
pub fn parse_low_battery_threshold(resp: &RazerReport) -> Result<LowBatteryThreshold, RgbError> {
    if resp.data_size < 1 {
        return Err(RgbError::RazerMalformedResponse(
            "low-battery threshold response data_size=0".into(),
        ));
    }
    Ok(LowBatteryThreshold::from_raw(resp.arguments[0]))
}
