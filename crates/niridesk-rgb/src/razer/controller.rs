//! Razer DeathAdder V3 HyperSpeed [`HidTransport`] controller with busy retry (`0x01`),
//! CRC verification, and strict echoed `(transaction_id, command_class, command_id)` matching.

use std::thread;
use std::time::Duration;

use crate::error::RgbError;
use crate::hidraw::HidTransport;

use super::commands::{
    cmd_get_battery_level, cmd_get_charging_status, cmd_get_dpi, cmd_get_dpi_stages,
    cmd_get_idle_time, cmd_get_low_battery_threshold, cmd_get_polling_rate, cmd_set_dpi,
    cmd_set_dpi_stages, cmd_set_idle_time, cmd_set_low_battery_threshold, cmd_set_polling_rate,
    parse_battery_level, parse_charging_status, parse_dpi, parse_dpi_stages, parse_idle_time,
    parse_low_battery_threshold, parse_polling_rate,
};
use super::protocol::{
    BatteryStatus, DpiPair, DpiStages, LowBatteryThreshold, MouseStatus, PollingRate,
    RAZER_ARGS_LEN, RAZER_DEFAULT_BUSY_RETRY_WAIT, RAZER_DEFAULT_MAX_BUSY_RETRIES,
    RAZER_DEFAULT_WAIT, RAZER_HIDRAW_BUF_LEN, RAZER_NOSTORE, RAZER_VARSTORE, RazerReport,
    RazerStatus,
};

/// Razer DeathAdder V3 HyperSpeed controller over any [`HidTransport`].
pub struct RazerMouseController<T: HidTransport> {
    transport: T,
    command_wait: Duration,
    busy_retry_wait: Duration,
    max_busy_retries: u8,
}

impl<T: HidTransport> RazerMouseController<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            command_wait: RAZER_DEFAULT_WAIT,
            busy_retry_wait: RAZER_DEFAULT_BUSY_RETRY_WAIT,
            max_busy_retries: RAZER_DEFAULT_MAX_BUSY_RETRIES,
        }
    }

    /// Override timing & busy-retry settings (use `Duration::ZERO` in deterministic unit tests).
    pub fn with_timing(
        mut self,
        command_wait: Duration,
        busy_retry_wait: Duration,
        max_busy_retries: u8,
    ) -> Self {
        self.command_wait = command_wait;
        self.busy_retry_wait = busy_retry_wait;
        self.max_busy_retries = max_busy_retries.max(1);
        self
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    /// Execute one Razer Feature Report request/response exchange with busy (`0x01`) retry
    /// handling, CRC verification, and echoed request-header validation.
    pub fn transact(&mut self, request: &RazerReport) -> Result<RazerReport, RgbError> {
        let tx_buf = request.to_hidraw_buffer();
        let sent = self.transport.send_feature_report(&tx_buf)?;
        // Linux usbhid counts the leading zero byte even for unnumbered
        // reports. A 90-byte transfer would omit the final payload byte.
        if sent != RAZER_HIDRAW_BUF_LEN {
            return Err(RgbError::ShortTransfer {
                expected: RAZER_HIDRAW_BUF_LEN,
                actual: sent,
            });
        }

        if !self.command_wait.is_zero() {
            thread::sleep(self.command_wait);
        }

        for attempt in 1..=self.max_busy_retries {
            let mut rx_buf = [0u8; RAZER_HIDRAW_BUF_LEN];
            rx_buf[0] = 0x00; // Report ID 0x00 for unnumbered feature report
            let received = self.transport.get_feature_report(&mut rx_buf)?;
            if received != RAZER_HIDRAW_BUF_LEN {
                return Err(RgbError::ShortTransfer {
                    expected: RAZER_HIDRAW_BUF_LEN,
                    actual: received,
                });
            }

            let resp = RazerReport::from_hidraw_buffer(&rx_buf);
            if rx_buf[0] != 0
                || resp.protocol_type != request.protocol_type
                || resp.remaining_packets != 0
            {
                return Err(RgbError::RazerMalformedResponse(
                    "unexpected report ID, protocol or continuation".into(),
                ));
            }
            match resp.status_enum() {
                RazerStatus::Busy => {
                    if attempt == self.max_busy_retries {
                        return Err(RgbError::RazerBusy { attempts: attempt });
                    }
                    if !self.busy_retry_wait.is_zero() {
                        thread::sleep(self.busy_retry_wait);
                    }
                }
                RazerStatus::Successful => {
                    let expected_crc = resp.compute_crc();
                    if resp.crc != expected_crc {
                        return Err(RgbError::RazerCrcMismatch {
                            expected: expected_crc,
                            actual: resp.crc,
                        });
                    }
                    if usize::from(resp.data_size) > RAZER_ARGS_LEN {
                        return Err(RgbError::RazerMalformedResponse(format!(
                            "response data_size {} exceeds max {}",
                            resp.data_size, RAZER_ARGS_LEN
                        )));
                    }
                    // Reject stale wireless dongle buffers belonging to a different command/tx.
                    if resp.transaction_id != request.transaction_id
                        || resp.command_class != request.command_class
                        || resp.command_id != request.command_id
                    {
                        return Err(RgbError::RazerMalformedResponse(format!(
                            "response header mismatch: expected tx=0x{:02x} cmd=0x{:02x}/0x{:02x}, got tx=0x{:02x} cmd=0x{:02x}/0x{:02x}",
                            request.transaction_id,
                            request.command_class,
                            request.command_id,
                            resp.transaction_id,
                            resp.command_class,
                            resp.command_id
                        )));
                    }
                    return Ok(resp);
                }
                other => {
                    return Err(RgbError::RazerCommandError {
                        class: request.command_class,
                        id: request.command_id,
                        status: other.as_str(),
                    });
                }
            }
        }

        Err(RgbError::RazerBusy {
            attempts: self.max_busy_retries,
        })
    }

    /// Query battery level (`0x07/0x80`) and charging state (`0x07/0x84`).
    pub fn get_battery(&mut self) -> Result<BatteryStatus, RgbError> {
        let lvl_resp = self.transact(&cmd_get_battery_level())?;
        let (raw_level, percent) = parse_battery_level(&lvl_resp)?;
        let chg_resp = self.transact(&cmd_get_charging_status())?;
        let charging = parse_charging_status(&chg_resp)?;
        Ok(BatteryStatus {
            raw_level,
            percent,
            charging,
        })
    }

    /// Read current DPI X/Y (`0x04/0x85`, `NOSTORE`).
    pub fn get_dpi(&mut self) -> Result<DpiPair, RgbError> {
        let resp = self.transact(&cmd_get_dpi(RAZER_NOSTORE))?;
        parse_dpi(&resp)
    }

    /// Set DPI X/Y (`0x04/0x05`, `NOSTORE`, `100..=26000`).
    pub fn set_dpi(&mut self, dpi: DpiPair) -> Result<DpiPair, RgbError> {
        let req = cmd_set_dpi(RAZER_NOSTORE, dpi)?;
        let _ = self.transact(&req)?;
        Ok(dpi)
    }

    /// Read onboard DPI stages (`0x04/0x86`, `VARSTORE`).
    pub fn get_dpi_stages(&mut self) -> Result<DpiStages, RgbError> {
        let resp = self.transact(&cmd_get_dpi_stages(RAZER_VARSTORE))?;
        parse_dpi_stages(&resp)
    }

    /// Write onboard DPI stages (`0x04/0x06`, `VARSTORE`, 1..=5 stages).
    pub fn set_dpi_stages(&mut self, stages: &DpiStages) -> Result<(), RgbError> {
        let req = cmd_set_dpi_stages(RAZER_VARSTORE, stages)?;
        let _ = self.transact(&req)?;
        Ok(())
    }

    /// Read current USB polling rate (`0x00/0x85`).
    pub fn get_polling_rate(&mut self) -> Result<PollingRate, RgbError> {
        let resp = self.transact(&cmd_get_polling_rate())?;
        parse_polling_rate(&resp)
    }

    /// Set USB polling rate (`0x00/0x05`: 125, 500, or 1000 Hz).
    pub fn set_polling_rate(&mut self, rate: PollingRate) -> Result<PollingRate, RgbError> {
        let req = cmd_set_polling_rate(rate);
        let _ = self.transact(&req)?;
        Ok(rate)
    }

    /// Read wireless idle sleep timeout in seconds (`0x07/0x83`).
    pub fn get_idle_time(&mut self) -> Result<u16, RgbError> {
        let resp = self.transact(&cmd_get_idle_time())?;
        parse_idle_time(&resp)
    }

    /// Set wireless idle sleep timeout in seconds (`0x07/0x03`, `60..=900`).
    pub fn set_idle_time(&mut self, seconds: u16) -> Result<u16, RgbError> {
        let req = cmd_set_idle_time(seconds)?;
        let _ = self.transact(&req)?;
        Ok(seconds)
    }

    /// Read low-battery warning threshold (`0x07/0x81`).
    pub fn get_low_battery_threshold(&mut self) -> Result<LowBatteryThreshold, RgbError> {
        let resp = self.transact(&cmd_get_low_battery_threshold())?;
        parse_low_battery_threshold(&resp)
    }

    /// Set low-battery warning threshold (`0x07/0x01`, 5%..=25% / `0x0C..=0x3F`).
    pub fn set_low_battery_threshold(
        &mut self,
        threshold: LowBatteryThreshold,
    ) -> Result<LowBatteryThreshold, RgbError> {
        let req = cmd_set_low_battery_threshold(threshold)?;
        let _ = self.transact(&req)?;
        Ok(threshold)
    }

    /// Query full wireless status snapshot (battery, charging, DPI, stages, polling, sleep, low-power).
    pub fn query_status(&mut self) -> Result<MouseStatus, RgbError> {
        let battery = self.get_battery()?;
        let dpi = self.get_dpi()?;
        let dpi_stages = self.get_dpi_stages()?;
        let polling_rate = self.get_polling_rate()?;
        let idle_sleep_seconds = self.get_idle_time()?;
        let low_battery_threshold = self.get_low_battery_threshold()?;
        Ok(MouseStatus {
            device_path: self.transport.device_path().to_path_buf(),
            model: "Razer DeathAdder V3 HyperSpeed".into(),
            battery,
            dpi,
            dpi_stages,
            polling_rate_hz: polling_rate.as_hz(),
            idle_sleep_seconds,
            low_battery_threshold,
        })
    }
}
