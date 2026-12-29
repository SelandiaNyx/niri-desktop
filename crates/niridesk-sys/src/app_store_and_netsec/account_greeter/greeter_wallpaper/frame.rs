//! Cheap, bounded preflight for the isolated decoder. Parse only enough
//! PNG, JPEG and WebP framing to constrain allocations before any codec.
//! Animated containers are refused. This never makes input publishable.

use super::source::GreeterImageFormat;
use niridesk_config::greeter::{MAX_EDGE, MAX_PIXELS, Size};

const INPUT_EDGE: usize = 16_384;
const INPUT_PIXELS: usize = 40_000_000;
const SEGMENTS: usize = 16_384;

fn big(bytes: &[u8]) -> Option<usize> {
    Some(u32::from_be_bytes(bytes.try_into().ok()?) as usize)
}

fn little(bytes: &[u8]) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.try_into().ok()?) as usize)
}

fn png(data: &[u8]) -> Option<(usize, usize)> {
    let mut rest = data.get(8..)?;
    if rest.get(..8)? != b"\0\0\0\rIHDR" {
        return None;
    }
    let dims = (big(rest.get(8..12)?)?, big(rest.get(12..16)?)?);
    let mut pixels = false;
    for _ in 0..SEGMENTS {
        let len = big(rest.get(..4)?)?;
        match rest.get(4..8)? {
            b"acTL" | b"fcTL" | b"fdAT" => return None,
            b"IDAT" => pixels = true,
            b"IEND" => return (pixels && len == 0 && rest.len() == 12).then_some(dims),
            _ => {}
        }
        rest = rest.get((12 + len)..)?;
    }
    None
}

fn jpeg(data: &[u8]) -> Option<(usize, usize)> {
    if !data.ends_with(b"\xff\xd9") {
        return None;
    }
    let mut rest = data.get(2..)?;
    for _ in 0..SEGMENTS {
        if *rest.first()? != 0xff {
            return None;
        }
        let kind = *rest.get(1)?;
        if kind == 0xff {
            rest = rest.get(1..)?;
            continue;
        }
        if matches!(kind, 0xda | 0xd9) {
            return None;
        }
        rest = rest.get(2..)?;
        let n = |at| Some(u16::from_be_bytes(rest.get(at..at + 2)?.try_into().ok()?) as usize);
        let len = n(0)?;
        if len < 2 || rest.len() < len {
            return None;
        }
        if matches!(kind, 0xc0..=0xc2) && len >= 8 {
            return Some((n(5)?, n(3)?));
        }
        rest = rest.get(len..)?;
    }
    None
}

fn webp(data: &[u8]) -> Option<(usize, usize)> {
    if little(data.get(4..8)?)? != data.len().checked_sub(8)? {
        return None;
    }
    let mut rest = data.get(12..)?;
    let mut frame = None;
    let mut canvas = None;
    for _ in 0..SEGMENTS {
        if rest.is_empty() {
            return frame.filter(|f| canvas.is_none_or(|c| c == *f));
        }
        let len = little(rest.get(4..8)?)?;
        let body = rest.get(8..8 + len)?;
        match rest.get(..4)? {
            b"ANIM" | b"ANMF" => return None,
            b"VP8X" => {
                if len != 10 || body[0] & 2 != 0 || canvas.is_some() || frame.is_some() {
                    return None;
                }
                let n = |at: usize| {
                    usize::from(body[at])
                        + (usize::from(body[at + 1]) << 8)
                        + (usize::from(body[at + 2]) << 16)
                        + 1
                };
                canvas = Some((n(4), n(7)));
            }
            b"VP8 " if frame.is_none() && body.get(3..6)? == b"\x9d\x01\x2a" => {
                let packed = little(body.get(6..10)?)?;
                frame = Some((packed & 0x3fff, (packed >> 16) & 0x3fff));
            }
            b"VP8L" if frame.is_none() && body.first() == Some(&0x2f) => {
                let packed = little(body.get(1..5)?)?;
                frame = Some(((packed & 0x3fff) + 1, ((packed >> 14) & 0x3fff) + 1));
            }
            b"VP8 " | b"VP8L" => return None,
            _ => {}
        }
        rest = rest.get(8 + len.next_multiple_of(2)..)?;
    }
    None
}

#[derive(Clone, Copy)]
pub struct Frame {
    pub format: &'static str,
    pub width: i32,
    pub height: i32,
}

impl Frame {
    pub fn parse(data: &[u8]) -> Option<Self> {
        let kind = GreeterImageFormat::detect_magic(data)?;
        let (w, h) = match kind {
            GreeterImageFormat::Png => png(data)?,
            GreeterImageFormat::Jpeg => jpeg(data)?,
            GreeterImageFormat::Webp => webp(data)?,
        };
        ((1..=INPUT_EDGE).contains(&w) && (1..=INPUT_EDGE).contains(&h) && w * h <= INPUT_PIXELS)
            .then_some(Self {
                format: kind.label(),
                width: w as i32,
                height: h as i32,
            })
    }

    pub fn fitted(self, w: i32, h: i32) -> Option<Size> {
        if (w, h) != (self.width, self.height) && (h, w) != (self.width, self.height) {
            return None;
        }
        let (w, h) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
        if !(1..=INPUT_EDGE).contains(&w) || !(1..=INPUT_EDGE).contains(&h) {
            return None;
        }
        let factor = 1.0_f64
            .min(MAX_EDGE as f64 / w.max(h) as f64)
            .min((MAX_PIXELS as f64 / (w * h) as f64).sqrt());
        Size::new(
            ((w as f64 * factor) as usize).max(1),
            ((h as f64 * factor) as usize).max(1),
        )
        .ok()
    }
}
