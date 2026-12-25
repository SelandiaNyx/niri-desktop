//! Linux `<linux/hidraw.h>` ioctl encoding, raw kernel structs, length guards, and string
//! sanitization.
//!
//! - **What this file owns**: `_IOC(...)` request builders, `HIDIOC*` constants, `#[repr(C)]`
//!   kernel layouts (`RawHidrawDevinfo`, `RawHidrawReportDescriptor`), [`HidrawIoctlInfo`],
//!   buffer-length validation helpers, and Bidi/control-safe HID string sanitization.
//! - **Does NOT own**: Opening `/dev/hidraw*` nodes or issuing `libc::ioctl` calls (see `device`).
//! - **Safety boundaries**: `validate_feature_report_len` prevents silent 14-bit `_IOC` size
//!   truncation modulo `16_384`; `ioc_size` lets `device::query_ioctl_string` verify encoded
//!   kernel write sizes against its fixed stack buffer; `sanitize_hid_string` strips control and
//!   Unicode Bidi format characters to prevent UI/log spoofing.

use serde::{Deserialize, Serialize};

use crate::error::RgbError;

/// Maximum HID report descriptor size defined in `<linux/hid.h>` (`HID_MAX_DESCRIPTOR_SIZE`).
pub const HID_MAX_DESCRIPTOR_SIZE: usize = 4096;

/// Maximum length representable in Linux's 14-bit `_IOC` size field (`16_383` bytes), preventing
/// `hidiocsfeature`/`hidiocgfeature` from silently truncating report lengths mod `16_384`.
pub const HIDRAW_MAX_FEATURE_REPORT_LEN: usize = (1 << IOC_SIZEBITS) - 1;

/// Fixed stack buffer size used for `HIDIOCGRAW{NAME,PHYS,UNIQ}` string ioctls.
pub(super) const HID_IOCTL_STRING_BUF_LEN: usize = 256;

/// Maximum character count retained after sanitizing a `hidraw` ioctl metadata string.
pub(super) const MAX_HID_STRING_CHARS: usize = 255;

// Linux generic ioctl encoding (`<asm-generic/ioctl.h>`).
const IOC_NRBITS: u32 = 8;
const IOC_TYPEBITS: u32 = 8;
const IOC_SIZEBITS: u32 = 14;

const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = IOC_NRSHIFT + IOC_NRBITS;
const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + IOC_TYPEBITS;
const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + IOC_SIZEBITS;

const IOC_SIZE_MASK: u32 = (1 << IOC_SIZEBITS) - 1;

const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

const HIDRAW_IOCTL_MAGIC: u8 = b'H';

/// Compose a Linux `_IOC(dir, type, nr, size)` ioctl request number.
pub const fn linux_ioc(dir: u32, ty: u8, nr: u8, size: usize) -> libc::Ioctl {
    let raw = (dir << IOC_DIRSHIFT)
        | ((ty as u32) << IOC_TYPESHIFT)
        | ((nr as u32) << IOC_NRSHIFT)
        | (((size as u32) & IOC_SIZE_MASK) << IOC_SIZESHIFT);
    raw as libc::Ioctl
}

/// Extract the 14-bit buffer size field encoded inside a Linux `_IOC` request number.
pub(super) const fn ioc_size(req: libc::Ioctl) -> usize {
    (((req as u32) >> IOC_SIZESHIFT) & IOC_SIZE_MASK) as usize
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

/// Validate that a `HIDIOCSFEATURE`/`HIDIOCGFEATURE` buffer length fits safely in `[2, 16_383]`.
///
/// Linux encodes the buffer length in a 14-bit `_IOC` field, so unvalidated lengths `>= 16_384`
/// would wrap silently modulo `16_384` and cause short or mismatched kernel transfers.
pub(super) fn validate_feature_report_len(len: usize) -> Result<(), RgbError> {
    if len < 2 {
        return Err(RgbError::ShortTransfer {
            expected: 2,
            actual: len,
        });
    }
    if len > HIDRAW_MAX_FEATURE_REPORT_LEN {
        return Err(RgbError::OutOfRange {
            name: "hid_feature_report_len",
            value: len as u64,
            min: 2,
            max: HIDRAW_MAX_FEATURE_REPORT_LEN as u64,
        });
    }
    Ok(())
}

/// Match invisible Unicode format/Bidi override and isolate characters used in spoofing.
fn is_bidi_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip Unicode control and Bidi characters from untrusted device metadata strings, collapse
/// whitespace runs, trim, and cap length. Returns `None` when nothing printable remains.
pub(super) fn sanitize_hid_string(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws && count < MAX_HID_STRING_CHARS {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if count >= MAX_HID_STRING_CHARS {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    if out.is_empty() { None } else { Some(out) }
}
