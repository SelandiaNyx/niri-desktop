//! ENE MS-ARGB (`0cf2:7750`) controller over any [`HidTransport`].
//!
//! - **What this file owns**: [`EneArgbController`], transmitting framed 65-byte `0xEC` Output
//!   Reports with short-transfer enforcement, applying lighting modes, and streaming direct frames.
//! - **Does NOT own**: Packet construction (`effects`), protocol constants (`protocol`), or live
//!   `/dev/hidraw*` opening and ioctl handling (`crate::hidraw`).
//! - **Safety boundaries**: Every write verifies `written == ENE_PACKET_LEN` (65 bytes) and returns
//!   [`RgbError::ShortTransfer`] otherwise; hardware access stays behind [`HidTransport`].

use crate::error::RgbError;
use crate::hidraw::HidTransport;

use super::effects::{build_direct_packets, build_set_mode_packets};
use super::protocol::{
    ENE_PACKET_LEN, EneArgbPlan, EnePacket, EnePacketSummary, RgbColor, RgbMode,
};

/// ENE MS-ARGB (`0cf2:7750`) controller over any [`HidTransport`].
pub struct EneArgbController<T: HidTransport> {
    transport: T,
}

impl<T: HidTransport> EneArgbController<T> {
    pub fn new(transport: T) -> Self {
        Self { transport }
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    /// Transmit a single 65-byte ENE `0xEC` HID Output Report.
    pub fn send_packet(&mut self, packet: &EnePacket) -> Result<usize, RgbError> {
        let written = self.transport.write_output_report(&packet.bytes)?;
        if written != ENE_PACKET_LEN {
            return Err(RgbError::ShortTransfer {
                expected: ENE_PACKET_LEN,
                actual: written,
            });
        }
        Ok(written)
    }

    /// Apply a lighting mode (`static`, `breath`, or `off`) and brightness-scaled color on `channel`.
    pub fn apply_mode(
        &mut self,
        channel: u8,
        mode: RgbMode,
        color: RgbColor,
        brightness: u8,
        led_count: u8,
    ) -> Result<EneArgbPlan, RgbError> {
        let (effective_color, packets) =
            build_set_mode_packets(channel, mode, color, brightness, led_count, true)?;
        for pkt in &packets {
            self.send_packet(pkt)?;
        }
        Ok(EneArgbPlan {
            channel,
            mode,
            requested_color: color,
            effective_color,
            brightness,
            led_count,
            dry_run: false,
            device_path: Some(self.transport.device_path().to_path_buf()),
            packets: packets.iter().map(EnePacket::summary).collect(),
        })
    }

    /// Stream per-LED RGB colors on a direct ARGB channel (`0xEC 0x40`).
    pub fn send_direct(
        &mut self,
        direct_channel: u8,
        colors: &[RgbColor],
    ) -> Result<Vec<EnePacketSummary>, RgbError> {
        let packets = build_direct_packets(direct_channel, colors)?;
        for pkt in &packets {
            self.send_packet(pkt)?;
        }
        Ok(packets.iter().map(EnePacket::summary).collect())
    }
}
