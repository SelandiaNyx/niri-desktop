//! Read one bounded local file once for a managed reservation. A loader may
//! produce a progressive preview of truncated input. Require a complete file
//! and a successful close before we can attach that image to a presentation.

use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::io::Read;
use std::path::Path;
use std::ptr;

use super::{
    DecodedImage, MAX_COMPRESSED_IMAGE_BYTES, MAX_DECODED_PIXELS, copy_pixels,
    open_regular_nonblocking, pixbuf, precheck_header_dimensions,
};

fn complete(bytes: &[u8]) -> bool {
    if bytes.starts_with(b"\xff\xd8") {
        return bytes.windows(2).rev().any(|pair| pair == b"\xff\xd9");
    }
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return !bytes.is_empty();
    }
    let mut chunks = &bytes[8..];
    if chunks.get(4..8) != Some(&b"IHDR"[..]) {
        return false;
    }
    while let Some(chunk) = chunks.get(..12) {
        let size = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as usize;
        let Some(rest) = chunks.get((12 + size)..) else {
            return false;
        };
        if &chunk[4..8] == b"IEND" {
            return size == 0;
        }
        chunks = rest;
    }
    false
}

/// Never unwind across GLib's C callback.
///
/// # Safety
/// The live loader invokes this callback synchronously on its worker, with
/// a non-null pointer to a `Cell<bool>` that outlives the loader.
unsafe extern "C" fn check_size(
    loader: *mut pixbuf::GdkPixbufLoader,
    width: c_int,
    height: c_int,
    data: *mut c_void,
) {
    if width <= 0 || height <= 0 || (width as u64) * (height as u64) > MAX_DECODED_PIXELS as u64 {
        // SAFETY: Registered only by decode_candidate, with a live Cell and
        // this loader's own synchronous size-prepared signal.
        unsafe {
            (*data.cast::<Cell<bool>>()).set(true);
            pixbuf::gdk_pixbuf_loader_set_size(loader, 1, 1);
        }
    }
}

struct Loader(*mut pixbuf::GdkPixbufLoader);

impl Drop for Loader {
    fn drop(&mut self) {
        // SAFETY: This guard exclusively owns the loader's initial reference.
        unsafe { pixbuf::g_object_unref(self.0.cast()) };
    }
}

pub(crate) fn decode_candidate(path: &Path) -> Option<DecodedImage> {
    let (file, length) = open_regular_nonblocking(path).ok()?;
    if !(1..=MAX_COMPRESSED_IMAGE_BYTES).contains(&length) {
        return None;
    }
    let mut bytes = Vec::with_capacity(length as usize);
    file.take(length + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() != length as usize
        || !complete(&bytes)
        || precheck_header_dimensions(&bytes).is_err()
    {
        return None;
    }
    let rejected = Cell::new(false);
    // SAFETY: The constructor takes no arguments and returns an owned reference.
    let raw = unsafe { pixbuf::gdk_pixbuf_loader_new() };
    if raw.is_null() {
        return None;
    }
    let loader = Loader(raw);
    // SAFETY: The typed handler matches the size-prepared ABI. No signal
    // escapes the synchronous loader lifetime. rejected is dropped last.
    let connected = unsafe {
        pixbuf::connect_size_prepared(
            loader.0,
            c"size-prepared".as_ptr(),
            check_size,
            ptr::from_ref(&rejected).cast_mut().cast(),
            None,
            0,
        )
    };
    let wrote = connected != 0
        && bytes.chunks(32 * 1024).all(|part| {
            if rejected.get() {
                return false;
            }
            // SAFETY: The live loader borrows exactly this slice for the call.
            // The optional GError return pointer is unused on all paths.
            unsafe {
                pixbuf::gdk_pixbuf_loader_write(
                    loader.0,
                    part.as_ptr(),
                    part.len(),
                    ptr::null_mut(),
                ) != 0
            }
        });
    // SAFETY: Close exactly once, even after a rejected chunk or size.
    let closed = unsafe { pixbuf::gdk_pixbuf_loader_close(loader.0, ptr::null_mut()) };
    if !wrote || closed == 0 || rejected.get() {
        return None;
    }
    // SAFETY: The loader stays alive while the borrowed buffer is copied.
    let pb = unsafe { pixbuf::gdk_pixbuf_loader_get_pixbuf(loader.0) };
    if pb.is_null() {
        return None;
    }
    // SAFETY: The closed loader holds the complete non-null pixbuf.
    unsafe { copy_pixels(pb) }.ok()
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd;

    use super::*;
    use crate::image_decode::build_test_png_2x2;
    use niridesk_wayland::virtual_input::create_memfd_with_bytes;

    fn decode(bytes: &[u8]) -> Option<DecodedImage> {
        let fd = create_memfd_with_bytes(c"candidate", bytes).unwrap();
        let path = format!("/proc/self/fd/{}", fd.as_raw_fd());
        decode_candidate(Path::new(&path))
    }

    #[test]
    fn only_complete_bounded_pixbuf_input_can_produce_an_image_receipt() {
        let mut bytes = build_test_png_2x2();
        let image = decode(&bytes).unwrap();
        assert_eq!((image.width, image.height, image.rgba.len()), (2, 2, 16));
        for data in [
            &bytes[..0],
            &bytes[..bytes.len() - 12],
            &bytes[..30],
            b"\xff\xd8partial",
            b"garbage",
        ] {
            assert!(decode(data).is_none());
        }
        bytes[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(decode(&bytes).is_none());
    }
}
