//! Copy a single queued raw video buffer. Row padding, optional crop borders
//! and descriptor offsets never reach the encoder. All pointers are borrowed
//! only while the client owns a dequeued buffer, without assuming DMA access.

use super::abi::{Buffer, Meta, Plane, SpaBuffer};
use super::format::{Format, MAX_BYTES};
use crate::recorder::source::Frame;

#[derive(Clone, Copy)]
struct Region {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

impl Region {
    fn full(format: Format) -> Self {
        Self {
            x: 0,
            y: 0,
            width: format.width as usize,
            height: format.height as usize,
        }
    }

    fn cropped(self, [x, y, width, height]: [u32; 4]) -> Option<Self> {
        // A zero-filled optional slot is not a crop. Any nonempty
        // descriptor must be usable in full. Negative i32 positions turn
        // into large u32 values and fail the same containment check.
        if [x, y, width, height] == [0; 4] {
            return Some(self);
        }
        if width < 2
            || height < 2
            || x.checked_add(width)? as usize > self.width
            || y.checked_add(height)? as usize > self.height
        {
            return None;
        }
        Some(Self {
            x: x as usize,
            y: y as usize,
            width: width as usize,
            height: height as usize,
        })
    }
}

/// # Safety
/// Each descriptor must point to its declared byte extent while dequeued.
/// # Safety
/// The stream must own this buffer. Its metadata table and the described
/// byte ranges must remain readable until this frame has been copied.
unsafe fn metadata(buf: &SpaBuffer, format: Format) -> Option<Region> {
    let mut region = Region::full(format);
    if buf.metas_len == 0 {
        return Some(region);
    }
    if buf.metas_len > 64 || buf.metas.is_null() {
        return None;
    }
    // SAFETY: The SPA buffer owns metas_len initialized entries, valid
    // throughout this process callback. No descriptor escapes it.
    let entries = unsafe { std::slice::from_raw_parts(buf.metas, buf.metas_len as usize) };
    let mut crop = false;
    for m in entries {
        match m.kind {
            1 => {
                // SAFETY: This checks the header extent before reading flags.
                let [flags] = unsafe { words::<1>(m)? };
                if flags & (2 | 16) != 0 {
                    return None;
                }
            }
            2 => {
                if crop {
                    return None;
                }
                crop = true;
                // SAFETY: SPA_META_VideoCrop stores x, y, width and height.
                region = region.cropped(unsafe { words(m)? })?;
            }
            8 => {
                // SAFETY: SPA_META_VideoTransform contains one unsigned word.
                if unsafe { words::<1>(m)? } != [0] {
                    return None;
                }
            }
            _ => {}
        }
    }
    Some(region)
}

/// # Safety
/// The caller holds a dequeued buffer. A non-null metadata pointer refers
/// to a readable range of at least the size declared in this metadata slot.
unsafe fn words<const N: usize>(meta: &Meta) -> Option<[u32; N]> {
    if meta.data.is_null() || (meta.size as usize) < N * 4 {
        return None;
    }
    // SAFETY: The metadata size covers the copied prefix, which needs
    // no alignment. All bit patterns are valid native-endian integers.
    Some(unsafe { meta.data.cast::<[u32; N]>().read_unaligned() })
}

/// # Safety
/// The buffer must have been dequeued from this stream after negotiating
/// format and be queued back only after this function has returned.
pub(super) unsafe fn copy(buffer: &Buffer, format: Format) -> Option<Frame> {
    // SAFETY: pw_buffer holds its SPA buffer for the full dequeue interval.
    let buf = unsafe { buffer.buffer.as_ref()? };
    if buf.planes_len != 1 {
        return None;
    }
    // SAFETY: The caller holds a live buffer. Reject absent/multiple planes.
    let plane = unsafe { buf.planes.as_ref()? };
    // SAFETY: The metadata and mapped plane share the buffer lifetime.
    unsafe { copy_region(plane, format, metadata(buf, format)?) }
}

/// # Safety
/// A dequeued CPU-readable plane, its chunk and backing bytes remain
/// mapped for this call. The region comes from this buffer's checked crop.
unsafe fn copy_region(p: &Plane, format: Format, region: Region) -> Option<Frame> {
    // SPA_DATA_MemPtr / MemFd only. MAP_BUFFERS already applies map_offset.
    if !matches!(p.kind, 1 | 2)
        || p.data.is_null()
        || p.max_size == 0
        || p.max_size as usize > MAX_BYTES
        || p.flags & 1 == 0
    {
        return None;
    }
    // SAFETY: A live plane has a chunk descriptor. Missing data is refused.
    let chunk = unsafe { p.chunk.as_ref()? };
    let offset = (chunk.offset % p.max_size) as usize;
    let size = chunk.size as usize;
    let stride = usize::try_from(chunk.stride).ok()?;
    let bpp = format.pixel_size as usize;
    // Do not follow wrapped/corrupt chunks or rely on row padding outside
    // the visible image, even if there is extra space in the mapping.
    if chunk.flags != 0
        || offset + size > p.max_size as usize
        || stride < (format.width as usize) * bpp
        || (format.height as usize - 1) * stride + format.width as usize * bpp > size
    {
        return None;
    }

    let len = region.width * region.height * 4;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).ok()?;
    for y in region.y..region.y + region.height {
        let row = offset + y * stride + region.x * bpp;
        // SAFETY: Format limits keep all products in usize. The region
        // lies inside the complete image and the non-wrapping chunk. The
        // producer cannot reuse this plane until we queue the buffer.
        let src = unsafe { std::slice::from_raw_parts(p.data.add(row), region.width * bpp) };
        if !format.red_first && bpp == 4 {
            // FFmpeg bgr0 ignores the last byte, including alpha.
            pixels.extend_from_slice(src);
        } else {
            for c in src.chunks_exact(bpp) {
                let (b, r) = if format.red_first {
                    (c[2], c[0])
                } else {
                    (c[0], c[2])
                };
                pixels.extend_from_slice(&[b, c[1], r, 255]);
            }
        }
    }
    Some(Frame {
        width: region.width as u32,
        height: region.height as u32,
        pixels,
    })
}
