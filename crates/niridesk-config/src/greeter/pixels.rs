//! Canonical opaque 24-bit BMP accepted by both older and newer greeters.
//! The fixed header is reconstructed, never interpreted as arbitrary image
//! metadata. There is no compression, color table, profile or trailer. Rows
//! are bottom-up BGR padded with zeroes. No external codec enters the helper.

use std::{io, sync::Arc};

use super::invalid;

const HEADER: usize = 54;
pub const MAX_EDGE: usize = 4096;
pub const MAX_PIXELS: usize = 4 * 1024 * 1024;
pub const LIMIT: usize = HEADER + MAX_PIXELS * 3 + MAX_EDGE * 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    width: usize,
    height: usize,
}

impl Size {
    pub fn new(width: usize, height: usize) -> io::Result<Self> {
        if !(1..=MAX_EDGE).contains(&width)
            || !(1..=MAX_EDGE).contains(&height)
            || width * height > MAX_PIXELS
        {
            return Err(invalid());
        }
        Ok(Self { width, height })
    }

    pub fn width(self) -> usize {
        self.width
    }
    pub fn height(self) -> usize {
        self.height
    }
    fn stride(self) -> usize {
        (self.width * 3).next_multiple_of(4)
    }
    fn len(self) -> usize {
        HEADER + self.stride() * self.height
    }

    fn header(self) -> [u8; HEADER] {
        // BITMAPFILEHEADER + BITMAPINFOHEADER. The only variable fields are
        // dimensions and their derived exact byte counts, bounded above.
        let mut data = [0; HEADER];
        data[..2].copy_from_slice(b"BM");
        let mut set = |at: usize, value: usize| {
            data[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes())
        };
        set(2, self.len());
        set(10, HEADER);
        set(14, 40);
        set(18, self.width);
        set(22, self.height);
        set(34, self.len() - HEADER);
        data[26] = 1;
        data[28] = 24;
        data
    }
}

pub fn inspect(data: &[u8]) -> io::Result<Size> {
    if !(HEADER..=LIMIT).contains(&data.len()) {
        return Err(invalid());
    }
    let n = |at: usize| -> io::Result<usize> {
        Ok(u32::from_le_bytes(data[at..at + 4].try_into().map_err(|_| invalid())?) as usize)
    };
    let size = Size::new(n(18)?, n(22)?)?;
    if data.len() != size.len()
        || data[..HEADER] != size.header()
        || data[HEADER..]
            .chunks_exact(size.stride())
            .any(|row| row[3 * size.width..].iter().any(|v| *v != 0))
    {
        return Err(invalid());
    }
    Ok(size)
}

/// Immutable after construction. Confirmation and publication share the
/// same allocation. In particular a user file is never reopened for Save.
#[derive(Clone, PartialEq, Eq)]
pub struct Bitmap {
    size: Size,
    bytes: Arc<Vec<u8>>,
}

impl Bitmap {
    pub fn parse(bytes: Vec<u8>) -> io::Result<Self> {
        Ok(Self {
            size: inspect(&bytes)?,
            bytes: Arc::new(bytes),
        })
    }

    /// RGB(A) input may omit the last row's padding. Discard all padding and
    /// blend transparency over black so transparent RGB cannot be exposed.
    pub fn from_pixels(
        size: Size,
        data: &[u8],
        channels: usize,
        stride: usize,
    ) -> io::Result<Self> {
        let width = size.width;
        if !matches!(channels, 3 | 4)
            || stride < width * channels
            || stride
                .checked_mul(size.height - 1)
                .and_then(|start| start.checked_add(width * channels))
                .is_none_or(|end| end > data.len())
        {
            return Err(invalid());
        }
        let mut bytes = vec![0; size.len()];
        bytes[..HEADER].copy_from_slice(&size.header());
        for (input, out) in data
            .chunks(stride)
            .take(size.height)
            .zip(bytes[HEADER..].chunks_exact_mut(size.stride()).rev())
        {
            for (src, dst) in input
                .chunks_exact(channels)
                .zip(out[..width * 3].as_chunks_mut::<3>().0)
            {
                let alpha = u16::from(src.get(3).copied().unwrap_or(255));
                for (v, target) in src[..3].iter().rev().zip(dst) {
                    *target = ((u16::from(*v) * alpha + 127) / 255) as u8;
                }
            }
        }
        Self::parse(bytes)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn size(&self) -> Size {
        self.size
    }

    /// Top-down packed RGB for a local review or a compositor. This does
    /// not invoke a codec and cannot follow a path or read embedded metadata.
    pub fn rgb(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.size.width * self.size.height * 3);
        for row in self.bytes[HEADER..].chunks_exact(self.size.stride()).rev() {
            for bgr in row[..self.size.width * 3].as_chunks::<3>().0 {
                out.extend_from_slice(&[bgr[2], bgr[1], bgr[0]]);
            }
        }
        out
    }
}
