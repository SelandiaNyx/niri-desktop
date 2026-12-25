//! Pure-Rust Linux `hidraw` FFI (`libc::ioctl` + `std::fs`) and testable transport abstractions.
//!
//! - **What this module owns**: Linux `<linux/hidraw.h>` ioctl encoding and buffer-length guards,
//!   Bidi/control-safe ioctl string sanitization, the [`HidTransport`] abstraction, the live
//!   `/dev/hidraw*` handle [`HidrawDevice`], and the in-memory [`MockHidTransport`].
//! - **Does NOT own**: `/sys/class/hidraw` discovery or report descriptor decoding (those live
//!   in sibling modules `probe` and `descriptor`), nor vendor packet protocols (`ene_argb`, `razer`).
//! - **Safety boundaries**:
//!   - Live device opens always set `O_NOFOLLOW | O_NONBLOCK` and verify `is_char_device()` via
//!     `fstat(2)` on the opened descriptor before any ioctl or I/O runs.
//!   - Feature report ioctls enforce `2..=HIDRAW_MAX_FEATURE_REPORT_LEN` so the 14-bit `_IOC` size
//!     field can never truncate lengths modulo `16_384`.
//!   - Ioctl string reads validate the encoded `_IOC` buffer length against the stack buffer and
//!     strip Unicode control and Bidi override/isolate characters.
//!   - Unit tests never write to live `/dev/hidraw*` hardware.

mod device;
mod ioctl;
mod mock;
mod transport;

#[cfg(test)]
mod tests;

pub use self::device::HidrawDevice;
pub use self::ioctl::{
    HID_MAX_DESCRIPTOR_SIZE, HIDIOCGRAWINFO, HIDIOCGRDESC, HIDIOCGRDESCSIZE,
    HIDRAW_MAX_FEATURE_REPORT_LEN, HidrawIoctlInfo, RawHidrawDevinfo, RawHidrawReportDescriptor,
    hidiocgfeature, hidiocgrawname, hidiocgrawphys, hidiocgrawuniq, hidiocsfeature, hidiocsoutput,
    linux_ioc,
};
pub use self::mock::MockHidTransport;
pub use self::transport::{HidTransferKind, HidTransport, RecordedPacket, format_hex_bytes};
