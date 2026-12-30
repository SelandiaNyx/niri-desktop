//! Single-open decoder shared by preflight and local GTK previews. Decode
//! only on a background worker. Keep valid wallpaper symlinks, reject
//! oversized inputs before reading and refuse incomplete or oversized images.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use gtk4::gdk_pixbuf::PixbufLoader;
use gtk4::gdk_pixbuf::prelude::PixbufLoaderExt;
use niridesk_sys::fs_safe::read_bytes_bounded_strict;

pub(super) const MAX_WALLPAPER_FILE_BYTES: usize = 64 * 1024 * 1024;
const MAX_PIXELS: u64 = 64_000_000;

fn valid_size(width: i32, height: i32) -> bool {
    width > 0 && height > 0 && (width as u64) * (height as u64) <= MAX_PIXELS
}

/// Some progressive readers return a usable preview from a truncated PNG.
/// Walk the chunk lengths before entering the decoder. Require a complete
/// terminal chunk and reject excessive IHDR dimensions even before scaling.
fn png_complete(bytes: &[u8]) -> Option<()> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(());
    }
    let mut chunks = bytes.get(8..)?;
    if chunks.get(4..8)? != b"IHDR"
        || !valid_size(
            i32::from_be_bytes(chunks.get(8..12)?.try_into().ok()?),
            i32::from_be_bytes(chunks.get(12..16)?.try_into().ok()?),
        )
    {
        return None;
    }
    loop {
        let size = u32::from_be_bytes(chunks.get(..4)?.try_into().ok()?) as usize;
        let kind = chunks.get(4..8)?;
        chunks = chunks.get(12usize.checked_add(size)?..)?;
        if kind == b"IEND" {
            return (size == 0).then_some(());
        }
    }
}

pub(crate) fn decode_wallpaper_texture_bounded(path: &Path) -> Option<gdk4::Texture> {
    let bytes = read_bytes_bounded_strict(path, MAX_WALLPAPER_FILE_BYTES, false).ok()?;
    png_complete(&bytes)?;
    if bytes.is_empty()
        || (bytes.starts_with(b"\xff\xd8") && !bytes.windows(2).rev().any(|b| b == b"\xff\xd9"))
    {
        return None;
    }
    let loader = PixbufLoader::new();
    let oversized = Rc::new(Cell::new(false));
    let reject = Rc::clone(&oversized);
    loader.connect_size_prepared(move |source, width, height| {
        if !valid_size(width, height) {
            reject.set(true);
            // Ask the loader for the smallest target before it allocates
            // the displayed frame. The reduced frame is never accepted.
            source.set_size(1, 1);
        }
    });
    let complete = bytes
        .chunks(32 * 1024)
        .all(|chunk| !oversized.get() && loader.write(chunk).is_ok());
    // Always close the loader, including after an error or aborted input.
    if loader.close().is_err() || !complete || oversized.get() {
        return None;
    }
    let pixels = loader.pixbuf()?;
    valid_size(pixels.width(), pixels.height()).then(|| gdk4::Texture::for_pixbuf(&pixels))
}
