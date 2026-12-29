//! Live Linux `/dev/hidraw*` character device handle and safe ioctl/poll transport.
//!
//! - **What this file owns**: [`HidrawDevice`] open guards, read-only metadata and report
//!   descriptor ioctl queries, and the [`HidTransport`] implementation backed by `poll(2)`,
//!   `read(2)`, `write(2)`, and `HIDIOC{S,G}FEATURE`.
//! - **Does NOT own**: `/sys/class/hidraw` directory traversal (handled in `probe`, where dir
//!   symlinks must NOT use `O_NOFOLLOW`) or in-memory test transports (`mock`).
//! - **Safety boundaries**:
//!   - Both `open_read_only` and `open_read_write` pass `O_NOFOLLOW | O_NONBLOCK` so symlinks fail
//!     immediately with `ELOOP` and hostile FIFOs cannot block `open(2)` or `read(2)`.
//!   - After opening, `verify_hidraw_char_device` requires `is_char_device()` via `fstat(2)` on
//!     the open descriptor (eliminating path-based TOCTOU races).
//!   - Feature report ioctls validate `2..=HIDRAW_MAX_FEATURE_REPORT_LEN`; descriptor sizes clamp to
//!     `HID_MAX_DESCRIPTOR_SIZE`; ioctl strings validate `_IOC_SIZE` against the 256-byte buffer
//!     and sanitize control/Bidi characters.

use std::ffi::CStr;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::RgbError;

use super::ioctl::{
    HID_IOCTL_STRING_BUF_LEN, HID_MAX_DESCRIPTOR_SIZE, HIDIOCGRAWINFO, HIDIOCGRDESC,
    HIDIOCGRDESCSIZE, HidrawIoctlInfo, RawHidrawDevinfo, RawHidrawReportDescriptor, hidiocgfeature,
    hidiocgrawname, hidiocgrawphys, hidiocgrawuniq, hidiocsfeature, ioc_size, sanitize_hid_string,
    validate_feature_report_len,
};
use super::transport::HidTransport;

/// Live Linux `/dev/hidraw*` character device handle.
pub struct HidrawDevice {
    pub(super) path: PathBuf,
    pub(super) file: File,
}

impl HidrawDevice {
    /// Bind the reviewed inode to the actual open file, not another lookup of its path.
    pub(crate) fn metadata(&self) -> std::io::Result<std::fs::Metadata> {
        self.file.metadata()
    }

    /// Serialize participating CLI and Studio transactions without blocking workers.
    /// Closing the descriptor releases this advisory lock, including error returns.
    pub(crate) fn lock_transaction(&self) -> Result<(), RgbError> {
        self.file.try_lock().map_err(|err| RgbError::HidIo {
            path: self.path.clone(),
            source: err.into(),
        })
    }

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

    /// Open `/dev/hidraw*` read-write (`O_RDWR | O_NONBLOCK | O_NOFOLLOW`) for active hardware commands.
    pub fn open_read_write(path: impl AsRef<Path>) -> Result<Self, RgbError> {
        let path = path.as_ref().to_path_buf();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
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

        let raw_name = query_ioctl_string(fd, hidiocgrawname(HID_IOCTL_STRING_BUF_LEN));
        let raw_phys = query_ioctl_string(fd, hidiocgrawphys(HID_IOCTL_STRING_BUF_LEN));
        let raw_uniq = query_ioctl_string(fd, hidiocgrawuniq(HID_IOCTL_STRING_BUF_LEN));

        Ok(HidrawIoctlInfo {
            bustype: devinfo.bustype,
            vendor_id: devinfo.vendor as u16,
            product_id: devinfo.product as u16,
            raw_name,
            raw_phys,
            raw_uniq,
            report_descriptor_size: usize::try_from(desc_size)
                .unwrap_or(0)
                .min(HID_MAX_DESCRIPTOR_SIZE),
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
        if desc_size < 0 {
            return Err(RgbError::Ioctl {
                op: "HIDIOCGRDESCSIZE",
                path: self.path.clone(),
                source: std::io::Error::new(
                    ErrorKind::InvalidData,
                    format!("negative report descriptor size: {desc_size}"),
                ),
            });
        }
        let len = (desc_size as usize).min(HID_MAX_DESCRIPTOR_SIZE);
        if len == 0 {
            return Ok(Vec::new());
        }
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
        let actual = (desc.size as usize).min(len).min(HID_MAX_DESCRIPTOR_SIZE);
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
        let deadline =
            (timeout_ms > 0).then(|| Instant::now() + Duration::from_millis(timeout_ms as u64));
        // `timeout_ms == 0` requests a single non-blocking `poll(fd, 1, 0)` probe; handling it
        // separately ensures queued readable bytes are not skipped by `now >= deadline` while
        // preventing spurious `WouldBlock` wakeups or `EINTR` from looping indefinitely.
        let mut zero_timeout_polled = false;

        loop {
            let remain_ms = match deadline {
                Some(dl) => {
                    let now = Instant::now();
                    if now >= dl {
                        return Err(RgbError::Timeout { timeout_ms });
                    }
                    dl.saturating_duration_since(now)
                        .as_millis()
                        .clamp(1, i32::MAX as u128) as i32
                }
                None if timeout_ms == 0 => {
                    if zero_timeout_polled {
                        return Err(RgbError::Timeout { timeout_ms });
                    }
                    zero_timeout_polled = true;
                    0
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
                // Because devices open with `O_NONBLOCK`, a spurious readiness wakeup can yield
                // `WouldBlock` and must loop back into `poll(2)` until the deadline expires.
                Err(err)
                    if matches!(err.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) =>
                {
                    continue;
                }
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
        validate_feature_report_len(report.len())?;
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
        validate_feature_report_len(buf.len())?;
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
    let mut buf = [0u8; HID_IOCTL_STRING_BUF_LEN];
    let encoded_len = ioc_size(req);
    if encoded_len == 0 || encoded_len > buf.len() {
        return None;
    }
    // SAFETY: `buf` is a 256-byte writable buffer and `encoded_len` was verified to be in `1..=256`.
    let rc = unsafe { libc::ioctl(fd, req, buf.as_mut_ptr()) };
    if rc <= 0 {
        return None;
    }
    let valid = &buf[..(rc as usize).min(encoded_len)];
    let raw = CStr::from_bytes_until_nul(valid)
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_else(|_| String::from_utf8_lossy(valid).into_owned());
    sanitize_hid_string(&raw)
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
