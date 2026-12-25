//! In-memory mock / dry-run implementation of [`HidTransport`].
//!
//! - **What this file owns**: [`MockHidTransport`] for recording outgoing HID packets and playing
//!   back scripted Input/Feature Report replies without touching hardware.
//! - **Does NOT own**: Real Linux `/dev/hidraw*` file descriptors or ioctl encoding.
//! - **Safety boundaries**: Pure safe Rust; never opens or writes to any device node.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use crate::error::RgbError;

use super::transport::{HidTransferKind, HidTransport, RecordedPacket};

/// In-memory mock / dry-run HID transport that records every packet and returns scripted replies.
/// Never touches any `/dev/hidraw*` file.
#[derive(Debug, Default)]
pub struct MockHidTransport {
    path: PathBuf,
    pub sent: Vec<RecordedPacket>,
    pub input_replies: VecDeque<Vec<u8>>,
    pub feature_replies: VecDeque<Vec<u8>>,
}

impl MockHidTransport {
    pub fn new(virtual_path: impl Into<PathBuf>) -> Self {
        Self {
            path: virtual_path.into(),
            sent: Vec::new(),
            input_replies: VecDeque::new(),
            feature_replies: VecDeque::new(),
        }
    }

    pub fn push_input_reply(&mut self, reply: Vec<u8>) {
        self.input_replies.push_back(reply);
    }

    pub fn push_feature_reply(&mut self, reply: Vec<u8>) {
        self.feature_replies.push_back(reply);
    }
}

impl HidTransport for MockHidTransport {
    fn device_path(&self) -> &Path {
        &self.path
    }

    fn write_output_report(&mut self, report: &[u8]) -> Result<usize, RgbError> {
        self.sent
            .push(RecordedPacket::new(HidTransferKind::OutputReport, report));
        Ok(report.len())
    }

    fn read_input_report(&mut self, buf: &mut [u8], timeout_ms: i32) -> Result<usize, RgbError> {
        let Some(reply) = self.input_replies.pop_front() else {
            return Err(RgbError::Timeout { timeout_ms });
        };
        let n = reply.len().min(buf.len());
        buf[..n].copy_from_slice(&reply[..n]);
        Ok(n)
    }

    fn send_feature_report(&mut self, report: &[u8]) -> Result<usize, RgbError> {
        self.sent.push(RecordedPacket::new(
            HidTransferKind::SetFeatureReport,
            report,
        ));
        Ok(report.len())
    }

    fn get_feature_report(&mut self, buf: &mut [u8]) -> Result<usize, RgbError> {
        let Some(reply) = self.feature_replies.pop_front() else {
            return Err(RgbError::Timeout { timeout_ms: 0 });
        };
        let n = reply.len().min(buf.len());
        buf[..n].copy_from_slice(&reply[..n]);
        Ok(n)
    }
}
