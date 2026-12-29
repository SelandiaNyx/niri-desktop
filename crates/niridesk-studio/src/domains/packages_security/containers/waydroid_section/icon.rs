//! Load only standard per-package PNG exports on a bounded worker. Never
//! dereference arbitrary .desktop icon paths from GTK. Old search results
//! release their image widgets and cannot install a late response.

use super::Pane;
use niridesk_sys::{default_waydroid_icons_dir, fs_safe};
use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

const LIMIT: usize = 512 * 1024;
const EDGE: i32 = 48;

struct Pixels {
    rgba: Vec<u8>,
    width: i32,
    height: i32,
}

type ImageRef = glib::WeakRef<gtk4::Image>;

fn bounded_png(data: &[u8]) -> bool {
    if data.len() < 33 || data.len() > LIMIT || !data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
    {
        return false;
    }
    let dimension = |start: usize| {
        u32::from_be_bytes([
            data[start],
            data[start + 1],
            data[start + 2],
            data[start + 3],
        ])
    };
    if !(1..=1024).contains(&dimension(16)) || !(1..=1024).contains(&dimension(20)) {
        return false;
    }
    let mut offset = 8;
    // Bound ancillary payloads as well as the final raster. Embedded profiles,
    // compressed text and animated images are not needed for a launcher.
    while offset + 12 <= data.len() {
        let length = dimension(offset) as usize;
        let end = offset + 12 + length;
        if end > data.len() {
            return false;
        }
        match &data[offset + 4..offset + 8] {
            b"IEND" => return end == data.len() && length == 0,
            b"IHDR" if offset == 8 => {}
            b"PLTE" | b"tRNS" | b"IDAT" | b"sRGB" | b"gAMA" | b"pHYs" | b"cHRM" | b"bKGD"
            | b"sBIT" => {}
            _ => return false,
        }
        offset = end;
    }
    false
}

fn read(directory: &Path, package: &str, path: &Path) -> Option<Pixels> {
    if path != directory.join(format!("{package}.png")) || path.canonicalize().ok()? != path {
        return None;
    }
    let bytes = fs_safe::read_bytes_bounded_strict(path, LIMIT, true).ok()?;
    if !bounded_png(&bytes) {
        return None;
    }
    let input = gtk4::gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
    let icon = gtk4::gdk_pixbuf::Pixbuf::from_stream_at_scale(
        &input,
        EDGE,
        EDGE,
        true,
        gtk4::gio::Cancellable::NONE,
    )
    .ok()?;
    let (width, height) = (icon.width(), icon.height());
    if !(1..=EDGE).contains(&width) || !(1..=EDGE).contains(&height) || icon.bits_per_sample() != 8
    {
        return None;
    }
    let channels = usize::try_from(icon.n_channels()).ok()?;
    if !matches!(channels, 3 | 4) {
        return None;
    }
    let stride = usize::try_from(icon.rowstride()).ok()?;
    let bytes = icon.read_pixel_bytes();
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height as usize {
        let row = bytes
            .as_ref()
            .get(y * stride..y * stride + width as usize * channels)?;
        for pixel in row.chunks_exact(channels) {
            rgba.extend_from_slice(&pixel[..3]);
            rgba.push(pixel.get(3).copied().unwrap_or(255));
        }
    }
    Some(Pixels {
        width,
        height,
        rgba,
    })
}

pub(super) fn load(pane: &Rc<Pane>, icons: Vec<(ImageRef, String, PathBuf)>) {
    if icons.is_empty() || pane.rt.read_only_mode {
        return;
    }
    let (widgets, paths): (Vec<_>, Vec<_>) = icons
        .into_iter()
        .map(|(image, pkg, path)| (image, (pkg, path)))
        .unzip();
    let semaphore = pane.icons.clone();
    let revision = pane.revision.get();
    let weak = Rc::downgrade(pane);
    pane.coord.spawn_scoped(
        &pane.rt,
        async move {
            let permit = semaphore.acquire_owned().await.ok()?;
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let dir = default_waydroid_icons_dir()?;
                Some(
                    paths
                        .into_iter()
                        .map(|(pkg, path)| read(&dir, &pkg, &path))
                        .collect::<Vec<_>>(),
                )
            })
            .await
            .ok()
            .flatten()
        },
        move |pixels| {
            if weak
                .upgrade()
                .is_none_or(|pane| pane.revision.get() != revision)
            {
                return;
            }
            let Some(pixels) = pixels else {
                return;
            };
            for (widget, raw) in widgets.into_iter().zip(pixels) {
                let (Some(widget), Some(raw)) = (widget.upgrade(), raw) else {
                    continue;
                };
                let texture = gdk4::MemoryTexture::new(
                    raw.width,
                    raw.height,
                    gdk4::MemoryFormat::R8g8b8a8,
                    &glib::Bytes::from_owned(raw.rgba),
                    raw.width as usize * 4,
                );
                widget.set_paintable(Some(&texture));
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn huge_non_png_and_compressed_metadata_are_refused_before_decoding() {
        assert!(!bounded_png(b"<svg>"));
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x08\0\0\0\x08".to_vec();
        bytes.resize(33, 0);
        bytes.extend_from_slice(b"\0\0\0\0IEND\0\0\0\0");
        assert!(bounded_png(&bytes));
        bytes[16] = 1;
        assert!(!bounded_png(&bytes));
        bytes[16] = 0;
        bytes[37..41].copy_from_slice(b"iCCP");
        assert!(!bounded_png(&bytes));
    }
}
