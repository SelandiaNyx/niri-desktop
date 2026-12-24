//! Pure-Rust Linux `hidraw` FFI (`libc::ioctl` + `std::fs`) and testable transport abstractions.
//!
//! Zero C++, zero Qt, zero `libusb`, zero `hidapi` — talks directly to Linux `/dev/hidraw*`
//! character devices using kernel-standard ioctl definitions from `<linux/hidraw.h>`.

use std::collections::VecDeque;
use std::ffi::CStr;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::RgbError;

/// Maximum HID report descriptor size defined in `<linux/hid.h>` (`HID_MAX_DESCRIPTOR_SIZE`).
pub const HID_MAX_DESCRIPTOR_SIZE: usize = 4096;

/// Maximum length representable in Linux's 14-bit `_IOC` size field (`16_383` bytes), preventing
/// `hidiocsfeature`/`hidiocgfeature` from silently truncating report lengths mod `16_384`.
pub const HIDRAW_MAX_FEATURE_REPORT_LEN: usize = (1 << IOC_SIZEBITS) - 1;

// Linux generic ioctl encoding (`<asm-generic/ioctl.h>`).
const IOC_NRBITS: u32 = 8;
const IOC_TYPEBITS: u32 = 8;
const IOC_SIZEBITS: u32 = 14;

const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = IOC_NRSHIFT + IOC_NRBITS;
const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + IOC_TYPEBITS;
const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + IOC_SIZEBITS;

const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

const HIDRAW_IOCTL_MAGIC: u8 = b'H';

/// Compose a Linux `_IOC(dir, type, nr, size)` ioctl request number.
pub const fn linux_ioc(dir: u32, ty: u8, nr: u8, size: usize) -> libc::Ioctl {
    let raw = (dir << IOC_DIRSHIFT)
        | ((ty as u32) << IOC_TYPESHIFT)
        | ((nr as u32) << IOC_NRSHIFT)
        | (((size as u32) & ((1 << IOC_SIZEBITS) - 1)) << IOC_SIZESHIFT);
    raw as libc::Ioctl
}

/// `_IOR('H', 0x01, int)` — read HID report descriptor byte length.
pub const HIDIOCGRDESCSIZE: libc::Ioctl =
    linux_ioc(IOC_READ, HIDRAW_IOCTL_MAGIC, 0x01, size_of::<libc::c_int>());

/// `_IOR('H', 0x02, struct hidraw_report_descriptor)` — read raw HID report descriptor bytes.
pub const HIDIOCGRDESC: libc::Ioctl = linux_ioc(
    IOC_READ,
    HIDRAW_IOCTL_MAGIC,
    0x02,
    size_of::<RawHidrawReportDescriptor>(),
);

/// `_IOR('H', 0x03, struct hidraw_devinfo)` — read bus type, vendor ID, and product ID.
pub const HIDIOCGRAWINFO: libc::Ioctl = linux_ioc(
    IOC_READ,
    HIDRAW_IOCTL_MAGIC,
    0x03,
    size_of::<RawHidrawDevinfo>(),
);

/// `_IOC(_IOC_READ, 'H', 0x04, len)` — read device product name string.
pub const fn hidiocgrawname(len: usize) -> libc::Ioctl {
    linux_ioc(IOC_READ, HIDRAW_IOCTL_MAGIC, 0x04, len)
}

/// `_IOC(_IOC_READ, 'H', 0x05, len)` — read device physical path string.
pub const fn hidiocgrawphys(len: usize) -> libc::Ioctl {
    linux_ioc(IOC_READ, HIDRAW_IOCTL_MAGIC, 0x05, len)
}

/// `_IOC(_IOC_WRITE | _IOC_READ, 'H', 0x06, len)` — send a HID Feature Report (`buf[0] = report_id`).
pub const fn hidiocsfeature(len: usize) -> libc::Ioctl {
    linux_ioc(IOC_WRITE | IOC_READ, HIDRAW_IOCTL_MAGIC, 0x06, len)
}

/// `_IOC(_IOC_WRITE | _IOC_READ, 'H', 0x07, len)` — get a HID Feature Report (`buf[0] = report_id`).
pub const fn hidiocgfeature(len: usize) -> libc::Ioctl {
    linux_ioc(IOC_WRITE | IOC_READ, HIDRAW_IOCTL_MAGIC, 0x07, len)
}

/// `_IOC(_IOC_READ, 'H', 0x08, len)` — read device unique identifier string.
pub const fn hidiocgrawuniq(len: usize) -> libc::Ioctl {
    linux_ioc(IOC_READ, HIDRAW_IOCTL_MAGIC, 0x08, len)
}

/// `_IOC(_IOC_WRITE | _IOC_READ, 'H', 0x0B, len)` — send a HID Output Report via ioctl.
pub const fn hidiocsoutput(len: usize) -> libc::Ioctl {
    linux_ioc(IOC_WRITE | IOC_READ, HIDRAW_IOCTL_MAGIC, 0x0B, len)
}

/// Kernel `struct hidraw_devinfo` layout from `<linux/hidraw.h>`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct RawHidrawDevinfo {
    pub bustype: u32,
    pub vendor: i16,
    pub product: i16,
}

/// Kernel `struct hidraw_report_descriptor` layout from `<linux/hidraw.h>`.
#[repr(C)]
pub struct RawHidrawReportDescriptor {
    pub size: u32,
    pub value: [u8; HID_MAX_DESCRIPTOR_SIZE],
}

impl Default for RawHidrawReportDescriptor {
    fn default() -> Self {
        Self {
            size: 0,
            value: [0u8; HID_MAX_DESCRIPTOR_SIZE],
        }
    }
}

/// Read-only metadata obtained via safe `O_RDONLY` `hidraw` ioctls (never writes to hardware).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HidrawIoctlInfo {
    pub bustype: u32,
    pub vendor_id: u16,
    pub product_id: u16,
    pub raw_name: Option<String>,
    pub raw_phys: Option<String>,
    pub raw_uniq: Option<String>,
    pub report_descriptor_size: usize,
}

/// Kind of HID transfer recorded in dry-run or mock transports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HidTransferKind {
    OutputReport,
    InputReport,
    SetFeatureReport,
    GetFeatureReport,
}

/// A recorded HID packet (used by `--dry-run` and unit tests).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedPacket {
    pub kind: HidTransferKind,
    pub report_id: u8,
    pub len: usize,
    pub bytes_hex: String,
    #[serde(skip_serializing)]
    pub bytes: Vec<u8>,
}

impl RecordedPacket {
    pub fn new(kind: HidTransferKind, bytes: &[u8]) -> Self {
        let report_id = bytes.first().copied().unwrap_or(0);
        Self {
            kind,
            report_id,
            len: bytes.len(),
            bytes_hex: format_hex_bytes(bytes),
            bytes: bytes.to_vec(),
        }
    }
}

/// Format a byte slice as space-separated lowercase hex (`ec 35 00 ...`).
pub fn format_hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(3));
    for (idx, b) in bytes.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Transport trait decoupling HID protocol drivers from live `/dev/hidraw*` file descriptors.
pub trait HidTransport {
    /// Human-readable device node or virtual endpoint path.
    fn device_path(&self) -> &Path;

    /// Write a HID Output Report (first byte MUST be Report ID, or `0x00` if unnumbered).
    fn write_output_report(&mut self, report: &[u8]) -> Result<usize, RgbError>;

    /// Read a HID Input Report with a `poll(2)` timeout in milliseconds.
    fn read_input_report(&mut self, buf: &mut [u8], timeout_ms: i32) -> Result<usize, RgbError>;

    /// Send a HID Feature Report via `HIDIOCSFEATURE` (first byte MUST be Report ID, or `0x00` if unnumbered).
    fn send_feature_report(&mut self, report: &[u8]) -> Result<usize, RgbError>;

    /// Read a HID Feature Report via `HIDIOCGFEATURE` (`buf[0]` MUST be initialized to the Report ID).
    fn get_feature_report(&mut self, buf: &mut [u8]) -> Result<usize, RgbError>;
}

impl<T: HidTransport + ?Sized> HidTransport for &mut T {
    fn device_path(&self) -> &Path {
        (**self).device_path()
    }

    fn write_output_report(&mut self, report: &[u8]) -> Result<usize, RgbError> {
        (**self).write_output_report(report)
    }

    fn read_input_report(&mut self, buf: &mut [u8], timeout_ms: i32) -> Result<usize, RgbError> {
        (**self).read_input_report(buf, timeout_ms)
    }

    fn send_feature_report(&mut self, report: &[u8]) -> Result<usize, RgbError> {
        (**self).send_feature_report(report)
    }

    fn get_feature_report(&mut self, buf: &mut [u8]) -> Result<usize, RgbError> {
        (**self).get_feature_report(buf)
    }
}

/// Live Linux `/dev/hidraw*` character device handle.
pub struct HidrawDevice {
    path: PathBuf,
    file: File,
}

impl HidrawDevice {
    /// Open `/dev/hidraw*` strictly read-only (`O_RDONLY | O_NONBLOCK | O_NOFOLLOW`) for safe ioctl probing.
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self, RgbError> {
        let path = path.as_ref().to_path_buf();
        let file = OpenOptions::new()
            .read(true)
            .write(false)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(&path)
            .map_err(|err| map_open_err(&path, err))?;
        verify_hidraw_char_device(&path, &file)?;
        Ok(Self { path, file })
    }

    /// Open `/dev/hidraw*` read-write (`O_RDWR | O_NOFOLLOW`) for active hardware commands.
    pub fn open_read_write(path: impl AsRef<Path>) -> Result<Self, RgbError> {
        let path = path.as_ref().to_path_buf();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .map_err(|err| map_open_err(&path, err))?;
        verify_hidraw_char_device(&path, &file)?;
        Ok(Self { path, file })
    }

    /// Query strictly read-only metadata via `HIDIOCGRAWINFO`, `HIDIOCGRDESCSIZE`, and string ioctls.
    /// Never transmits any bytes to the USB device.
    pub fn query_read_only_info(&self) -> Result<HidrawIoctlInfo, RgbError> {
        let fd = self.file.as_raw_fd();

        let mut devinfo = RawHidrawDevinfo::default();
        // SAFETY: `fd` is an open hidraw descriptor and `devinfo` matches kernel `struct hidraw_devinfo`.
        let rc = unsafe { libc::ioctl(fd, HIDIOCGRAWINFO, &mut devinfo) };
        if rc < 0 {
            return Err(RgbError::Ioctl {
                op: "HIDIOCGRAWINFO",
                path: self.path.clone(),
                source: std::io::Error::last_os_error(),
            });
        }

        let mut desc_size: libc::c_int = 0;
        // SAFETY: `fd` is an open hidraw descriptor and `desc_size` matches `int` expected by `HIDIOCGRDESCSIZE`.
        let rc = unsafe { libc::ioctl(fd, HIDIOCGRDESCSIZE, &mut desc_size) };
        if rc < 0 {
            return Err(RgbError::Ioctl {
                op: "HIDIOCGRDESCSIZE",
                path: self.path.clone(),
                source: std::io::Error::last_os_error(),
            });
        }

        let raw_name = query_ioctl_string(fd, hidiocgrawname(256));
        let raw_phys = query_ioctl_string(fd, hidiocgrawphys(256));
        let raw_uniq = query_ioctl_string(fd, hidiocgrawuniq(256));

        Ok(HidrawIoctlInfo {
            bustype: devinfo.bustype,
            vendor_id: devinfo.vendor as u16,
            product_id: devinfo.product as u16,
            raw_name,
            raw_phys,
            raw_uniq,
            report_descriptor_size: usize::try_from(desc_size).unwrap_or(0),
        })
    }

    /// Read the raw HID report descriptor bytes via `HIDIOCGRDESCSIZE` + `HIDIOCGRDESC` (100% read-only).
    pub fn read_report_descriptor_ioctl(&self) -> Result<Vec<u8>, RgbError> {
        let fd = self.file.as_raw_fd();
        let mut desc_size: libc::c_int = 0;
        // SAFETY: `fd` is an open hidraw descriptor and `desc_size` is a valid `c_int`.
        let rc = unsafe { libc::ioctl(fd, HIDIOCGRDESCSIZE, &mut desc_size) };
        if rc < 0 {
            return Err(RgbError::Ioctl {
                op: "HIDIOCGRDESCSIZE",
                path: self.path.clone(),
                source: std::io::Error::last_os_error(),
            });
        }
        let len = usize::try_from(desc_size)
            .unwrap_or(0)
            .min(HID_MAX_DESCRIPTOR_SIZE);
        let mut desc = RawHidrawReportDescriptor {
            size: len as u32,
            value: [0u8; HID_MAX_DESCRIPTOR_SIZE],
        };
        // SAFETY: `fd` is valid and `desc` matches kernel `struct hidraw_report_descriptor`.
        let rc = unsafe { libc::ioctl(fd, HIDIOCGRDESC, &mut desc) };
        if rc < 0 {
            return Err(RgbError::Ioctl {
                op: "HIDIOCGRDESC",
                path: self.path.clone(),
                source: std::io::Error::last_os_error(),
            });
        }
        let actual = (desc.size as usize).min(HID_MAX_DESCRIPTOR_SIZE);
        Ok(desc.value[..actual].to_vec())
    }
}

impl HidTransport for HidrawDevice {
    fn device_path(&self) -> &Path {
        &self.path
    }

    fn write_output_report(&mut self, report: &[u8]) -> Result<usize, RgbError> {
        self.file.write(report).map_err(|source| RgbError::HidIo {
            path: self.path.clone(),
            source,
        })
    }

    fn read_input_report(&mut self, buf: &mut [u8], timeout_ms: i32) -> Result<usize, RgbError> {
        let deadline = (timeout_ms >= 0)
            .then(|| std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms as u64));

        loop {
            let remain_ms = match deadline {
                Some(dl) => {
                    let now = std::time::Instant::now();
                    if now >= dl {
                        return Err(RgbError::Timeout { timeout_ms });
                    }
                    dl.saturating_duration_since(now)
                        .as_millis()
                        .clamp(1, i32::MAX as u128) as i32
                }
                None => -1,
            };

            let mut pfd = libc::pollfd {
                fd: self.file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` is a valid single-element pollfd pointing to our live file descriptor.
            let ready = unsafe { libc::poll(&mut pfd, 1, remain_ms) };
            if ready < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == ErrorKind::Interrupted {
                    continue;
                }
                return Err(RgbError::HidIo {
                    path: self.path.clone(),
                    source: err,
                });
            }
            if ready == 0 {
                return Err(RgbError::Timeout { timeout_ms });
            }
            // Hot-unplug or driver error without readable trailing bytes must fail cleanly
            // instead of spinning or hanging inside `read()`.
            if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0
                && (pfd.revents & libc::POLLIN) == 0
            {
                return Err(RgbError::HidIo {
                    path: self.path.clone(),
                    source: std::io::Error::new(
                        ErrorKind::BrokenPipe,
                        format!("hidraw poll error/hangup (revents={:#x})", pfd.revents),
                    ),
                });
            }
            match self.file.read(buf) {
                Ok(n) => return Ok(n),
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(source) => {
                    return Err(RgbError::HidIo {
                        path: self.path.clone(),
                        source,
                    });
                }
            }
        }
    }

    fn send_feature_report(&mut self, report: &[u8]) -> Result<usize, RgbError> {
        if report.len() < 2 {
            return Err(RgbError::ShortTransfer {
                expected: 2,
                actual: report.len(),
            });
        }
        if report.len() > HIDRAW_MAX_FEATURE_REPORT_LEN {
            return Err(RgbError::OutOfRange {
                name: "hid_feature_report_len",
                value: report.len() as u64,
                min: 2,
                max: HIDRAW_MAX_FEATURE_REPORT_LEN as u64,
            });
        }
        let fd = self.file.as_raw_fd();
        let req = hidiocsfeature(report.len());
        // SAFETY: `fd` is a live hidraw descriptor and `report.as_ptr()` is valid for `report.len()` bytes.
        let rc = unsafe { libc::ioctl(fd, req, report.as_ptr()) };
        if rc < 0 {
            return Err(RgbError::Ioctl {
                op: "HIDIOCSFEATURE",
                path: self.path.clone(),
                source: std::io::Error::last_os_error(),
            });
        }
        Ok(rc as usize)
    }

    fn get_feature_report(&mut self, buf: &mut [u8]) -> Result<usize, RgbError> {
        if buf.len() < 2 {
            return Err(RgbError::ShortTransfer {
                expected: 2,
                actual: buf.len(),
            });
        }
        if buf.len() > HIDRAW_MAX_FEATURE_REPORT_LEN {
            return Err(RgbError::OutOfRange {
                name: "hid_feature_report_len",
                value: buf.len() as u64,
                min: 2,
                max: HIDRAW_MAX_FEATURE_REPORT_LEN as u64,
            });
        }
        let fd = self.file.as_raw_fd();
        let req = hidiocgfeature(buf.len());
        // SAFETY: `fd` is a live hidraw descriptor and `buf.as_mut_ptr()` is writable for `buf.len()` bytes.
        let rc = unsafe { libc::ioctl(fd, req, buf.as_mut_ptr()) };
        if rc < 0 {
            return Err(RgbError::Ioctl {
                op: "HIDIOCGFEATURE",
                path: self.path.clone(),
                source: std::io::Error::last_os_error(),
            });
        }
        Ok(rc as usize)
    }
}

fn verify_hidraw_char_device(path: &Path, file: &File) -> Result<(), RgbError> {
    let meta = file.metadata().map_err(|source| RgbError::HidIo {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.file_type().is_char_device() {
        return Err(RgbError::HidIo {
            path: path.to_path_buf(),
            source: std::io::Error::new(
                ErrorKind::InvalidInput,
                "path is not a hidraw character device",
            ),
        });
    }
    Ok(())
}

fn query_ioctl_string(fd: libc::c_int, req: libc::Ioctl) -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is a 256-byte writable buffer matching `len = 256` encoded in `req`.
    let rc = unsafe { libc::ioctl(fd, req, buf.as_mut_ptr()) };
    if rc <= 0 {
        return None;
    }
    let valid = &buf[..(rc as usize).min(buf.len())];
    let raw = CStr::from_bytes_until_nul(valid)
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_else(|_| String::from_utf8_lossy(valid).into_owned());
    let text = raw.trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn map_open_err(path: &Path, err: std::io::Error) -> RgbError {
    if err.kind() == ErrorKind::PermissionDenied {
        RgbError::PermissionDenied {
            path: path.to_path_buf(),
        }
    } else if err.kind() == ErrorKind::NotFound {
        RgbError::DeviceNotFound(path.display().to_string())
    } else {
        RgbError::HidIo {
            path: path.to_path_buf(),
            source: err,
        }
    }
}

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

#[cfg(test)]
mod tests {
    use std::os::fd::FromRawFd;

    use super::*;

    fn make_pipe_pair() -> (File, File) {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` points to 2 writable integers; `O_CLOEXEC` prevents FD leaks.
        assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
        // SAFETY: `pipe2` returned two fresh owned descriptors.
        unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }
    }

    #[test]
    fn hidraw_poll_handles_data_timeout_and_pollhup_cleanly() {
        let (read_end, mut write_end) = make_pipe_pair();
        let mut dev = HidrawDevice {
            path: PathBuf::from("/dev/null"),
            file: read_end,
        };
        let mut buf = [0_u8; 16];

        // Timeout when no input arrives.
        assert!(matches!(
            dev.read_input_report(&mut buf, 20),
            Err(RgbError::Timeout { timeout_ms: 20 })
        ));

        // Readable input arrives cleanly.
        write_end.write_all(&[1, 2, 3, 4]).unwrap();
        let n = dev.read_input_report(&mut buf, 200).unwrap();
        assert_eq!(&buf[..n], &[1, 2, 3, 4]);

        // Writer hangup (`POLLHUP` without `POLLIN`) fails cleanly with `BrokenPipe` instead of hanging.
        drop(write_end);
        match dev.read_input_report(&mut buf, 200) {
            Err(RgbError::HidIo { source, .. }) => {
                assert_eq!(source.kind(), ErrorKind::BrokenPipe);
            }
            other => panic!("expected BrokenPipe on POLLHUP, got {other:?}"),
        }
    }
}
