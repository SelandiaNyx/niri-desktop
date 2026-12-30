//! Raw, packed RGB negotiation with the portal's PipeWire node. SPA POD
//! uses native-endian 32-bit fields and eight-byte aligned property starts.
//! This encoder emits a fixed schema and the decoder accepts only a fixed
//! negotiated format. Never map DMA-BUF or guess a pixel layout by size.

use super::abi::Pod;

const ID: u32 = 3;
const INT: u32 = 4;
const RECTANGLE: u32 = 10;
const FRACTION: u32 = 11;
const OBJECT: u32 = 15;
const CHOICE: u32 = 19;
const FORMAT: u32 = 0x40003;
const BUFFERS: u32 = 0x40004;
const META: u32 = 0x40005;
const VIDEO_FORMAT: u32 = 0x20001;
const MODIFIER: u32 = 0x20002;
const SIZE: u32 = 0x20003;
const RATE: u32 = 0x20004;
pub(super) const PARAM_FORMAT: u32 = 4;

pub(super) const MAX_BYTES: usize = 192 * 1024 * 1024;
const LIMIT: u32 = 16384;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Format {
    pub width: u32,
    pub height: u32,
    pub pixel_size: u32,
    pub red_first: bool,
}

impl Format {
    fn from_fields(width: u32, height: u32, format: u32) -> Option<Self> {
        if !(2..=LIMIT).contains(&width)
            || !(2..=LIMIT).contains(&height)
            || width as usize * height as usize * 4 > MAX_BYTES
        {
            return None;
        }
        // spa/param/video/raw.h. Ignore the unused alpha channel. Three
        // byte RGB is supported by software sources such as videotestsrc.
        let (pixel_size, red_first) = match format {
            7 | 11 => (4, true),
            8 | 12 => (4, false),
            15 => (3, true),
            16 => (3, false),
            _ => return None,
        };
        Some(Self {
            width,
            height,
            pixel_size,
            red_first,
        })
    }
}

fn pair(a: u32, b: u32) -> u64 {
    u64::from(a) | (u64::from(b) << 32)
}

struct Object(Vec<u64>);

impl Object {
    fn new(kind: u32, param: u32) -> Self {
        Self(vec![0, pair(kind, param)])
    }

    fn scalar(&mut self, key: u32, kind: u32, value: u32) {
        self.0.extend([pair(key, 0), pair(4, kind), pair(value, 0)]);
    }

    fn range(&mut self, key: u32, kind: u32, default: u64, low: u64, high: u64) {
        // SPA_CHOICE_Range, followed by a single child header and three
        // packed rectangles or fractions. The body size excludes the POD.
        self.0.extend([
            pair(key, 0),
            pair(40, CHOICE),
            pair(1, 0),
            pair(8, kind),
            default,
            low,
            high,
        ]);
    }

    fn finish(mut self) -> Vec<u64> {
        self.0[0] = pair(((self.0.len() - 1) * 8) as u32, OBJECT);
        self.0
    }
}

pub(super) fn formats(size: Option<(u32, u32)>, fps: u32) -> [Vec<u64>; 6] {
    [8, 12, 7, 11, 15, 16].map(|pixel| {
        let mut obj = Object::new(FORMAT, 3); // SPA_PARAM_EnumFormat
        obj.scalar(1, ID, 2); // video
        obj.scalar(2, ID, 1); // raw
        obj.scalar(VIDEO_FORMAT, ID, pixel);
        // With no advisory size, leave the choice to the source.
        if let Some((w, h)) = size {
            obj.range(
                SIZE,
                RECTANGLE,
                pair(w.clamp(2, LIMIT), h.clamp(2, LIMIT)),
                pair(2, 2),
                pair(LIMIT, LIMIT),
            );
        }
        // Static window streams may negotiate 0/1 and only send damage.
        obj.range(
            RATE,
            FRACTION,
            pair(fps.clamp(1, 240), 1),
            pair(0, 1),
            pair(1000, 1),
        );
        obj.finish()
    })
}

pub(super) fn buffers() -> [Vec<u64>; 3] {
    let mut memory = Object::new(BUFFERS, 5);
    // Only MemPtr + MemFd (SPA_PARAM_BUFFERS_dataType). Selection of a
    // DMA-BUF-only source must fail before any pixel is read.
    memory.scalar(6, INT, (1 << 1) | (1 << 2));
    let mut header = Object::new(META, 6);
    header.scalar(1, ID, 1);
    header.scalar(2, INT, 32);
    let mut crop = Object::new(META, 6);
    crop.scalar(1, ID, 2);
    crop.scalar(2, INT, 16);
    [memory.finish(), header.finish(), crop.finish()]
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

// spa_pod_object_fixate can retain a None choice container. Only the
// first child is current. Do not decode a still-negotiable range or enum.
fn fixed(kind: u32, data: &[u8]) -> Option<(u32, &[u8])> {
    if kind != CHOICE {
        return Some((kind, data));
    }
    if u32_at(data, 0)? != 0 {
        return None;
    }
    let length = u32_at(data, 8)? as usize;
    let inner = u32_at(data, 12)?;
    let values = data.get(16..)?;
    if length == 0 || !values.len().is_multiple_of(length) {
        return None;
    }
    Some((inner, values.get(..length)?))
}

fn decode(bytes: &[u8]) -> Option<Format> {
    if bytes.len() < 8 || u32_at(bytes, 0)? != FORMAT || u32_at(bytes, 4)? != PARAM_FORMAT {
        return None;
    }
    let mut pos = 8;
    let (mut media, mut subtype, mut layout, mut size) = (None, None, None, None);
    while pos < bytes.len() {
        let key = u32_at(bytes, pos)?;
        let length = u32_at(bytes, pos + 8)? as usize;
        let kind = u32_at(bytes, pos + 12)?;
        let start = pos + 16;
        let value = bytes.get(start..start.checked_add(length)?)?;
        pos = start + length.next_multiple_of(8);
        if !matches!(key, 1 | 2 | VIDEO_FORMAT | SIZE | MODIFIER) {
            continue;
        }
        let (kind, value) = fixed(kind, value)?;
        let length = value.len();
        match key {
            MODIFIER => return None,
            1 | 2 | VIDEO_FORMAT => {
                if length != 4 || kind != ID {
                    return None;
                }
                let slot = match key {
                    1 => &mut media,
                    2 => &mut subtype,
                    _ => &mut layout,
                };
                if slot.replace(u32_at(value, 0)?).is_some() {
                    return None;
                }
            }
            SIZE => {
                if length != 8 || kind != RECTANGLE || size.is_some() {
                    return None;
                }
                size = Some((u32_at(value, 0)?, u32_at(value, 4)?));
            }
            _ => {}
        }
    }
    if pos != bytes.len() || media != Some(2) || subtype != Some(1) {
        return None;
    }
    let (w, h) = size?;
    Format::from_fields(w, h, layout?)
}

/// # Safety
/// The pointer must be a live SPA param_changed argument. The callback
/// borrows the pod and its body only for the duration of this call.
pub(super) unsafe fn read(pod: *const Pod) -> Option<Format> {
    // SAFETY: PipeWire supplies a complete immutable POD in this callback.
    let header = unsafe { pod.as_ref()? };
    if header.kind != OBJECT || header.size > 64 * 1024 {
        return None;
    }
    // SAFETY: Header and body are contiguous, borrowed until callback return.
    let bytes = unsafe { std::slice::from_raw_parts(pod.add(1).cast(), header.size as usize) };
    decode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiated_none_choices_are_fixed_even_with_trailing_proposals() {
        let body = [0_u32, 0, 4, ID, 15, 15, 15]
            .into_iter()
            .flat_map(u32::to_ne_bytes)
            .collect::<Vec<_>>();
        assert_eq!(fixed(CHOICE, &body), Some((ID, &body[16..20])));
        for n in 0..20 {
            assert_eq!(fixed(CHOICE, &body[..n]), None);
        }
        let mut range = body.clone();
        range[0] = 1;
        assert_eq!(fixed(CHOICE, &range), None);
        let mut invalid = body.clone();
        invalid[8] = 0;
        assert_eq!(fixed(CHOICE, &invalid), None);
        assert_eq!(fixed(CHOICE, &body[..22]), None);
    }

    #[test]
    fn require_a_fixed_format_within_pixel_budget() {
        for (pixel, accepted) in [(7, true), (8, true), (12, true), (15, true), (1, false)] {
            let mut obj = Object::new(FORMAT, PARAM_FORMAT);
            obj.scalar(1, ID, 2);
            obj.scalar(2, ID, 1);
            obj.scalar(VIDEO_FORMAT, ID, pixel);
            obj.0
                .extend([pair(SIZE, 0), pair(8, RECTANGLE), pair(32, 48)]);
            let data = obj.finish();
            let bytes: Vec<u8> = data[1..].iter().flat_map(|v| v.to_ne_bytes()).collect();
            assert_eq!(decode(&bytes).is_some(), accepted);
            for n in 0..bytes.len() {
                assert_eq!(decode(&bytes[..n]), None);
            }
        }
        assert_eq!(Format::from_fields(16000, 16000, 8), None);
        assert_eq!(Format::from_fields(0, 40, 8), None);
    }
}
