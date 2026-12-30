//! Peer-provided chunks can contain cropped pixels, padding and damaged
//! metadata. These byte fixtures never open a display or multimedia server.

use super::abi::{Buffer, Chunk, Meta, Plane, SpaBuffer};
use super::format::Format;
use super::frame;
use crate::recorder::source::Frame;

fn packed(format: Format, data: &[u8], chunk: &Chunk, metas: &[Meta], kind: u32) -> Option<Frame> {
    let plane = Plane {
        kind,
        flags: 1,
        fd: -1,
        map_offset: 0,
        max_size: data.len() as u32,
        data: data.as_ptr(),
        chunk,
    };
    let buf = SpaBuffer {
        metas_len: metas.len() as u32,
        planes_len: 1,
        metas: metas.as_ptr(),
        planes: &plane,
    };
    let buffer = Buffer { buffer: &buf };
    // SAFETY: All descriptors borrow local allocations for this call only.
    // No byte length extends beyond the data referenced by each pointer.
    unsafe { frame::copy(&buffer, format) }
}

fn rgb() -> Format {
    Format {
        width: 3,
        height: 3,
        pixel_size: 3,
        red_first: true,
    }
}

fn sample() -> Chunk {
    Chunk {
        offset: 3,
        size: 33,
        stride: 12,
        flags: 0,
    }
}

fn meta(kind: u32, words: &[u32]) -> Meta {
    Meta {
        kind,
        size: std::mem::size_of_val(words) as u32,
        data: words.as_ptr().cast(),
    }
}

#[test]
fn crop_and_row_padding_never_cross_the_encoder_boundary() {
    let data: Vec<u8> = (0..36).collect();
    let crop = [1, 1, 2, 2];
    let frame = packed(rgb(), &data, &sample(), &[meta(2, &crop)], 2).unwrap();
    assert_eq!((frame.width, frame.height), (2, 2));
    assert_eq!(
        frame.pixels,
        [
            20, 19, 18, 255, 23, 22, 21, 255, 32, 31, 30, 255, 35, 34, 33, 255
        ]
    );
    for spec in [
        [u32::MAX, 0, 2, 2],
        [0, 0, 0, 2],
        [2, 2, 2, 2],
        [1, 1, 3, 2],
        [0, 1, 2, 3],
    ] {
        assert!(packed(rgb(), &data, &sample(), &[meta(2, &spec)], 1).is_none());
    }
    let dup = [meta(2, &crop), meta(2, &crop)];
    assert!(packed(rgb(), &data, &sample(), &dup, 1).is_none());
}

#[test]
fn reject_unmapped_or_damaged_data_and_incomplete_metadata() {
    let data = [1; 36];
    for kind in [0, 3, 4, 5, u32::MAX] {
        assert!(packed(rgb(), &data, &sample(), &[], kind).is_none());
    }
    for chunk in [
        Chunk {
            stride: -12,
            ..sample()
        },
        Chunk {
            stride: 8,
            ..sample()
        },
        Chunk {
            flags: 1,
            ..sample()
        },
        Chunk {
            flags: 2,
            ..sample()
        },
        Chunk {
            offset: 4,
            ..sample()
        },
        Chunk {
            size: 0,
            ..sample()
        },
        Chunk {
            size: 32,
            ..sample()
        },
        Chunk {
            size: 34,
            ..sample()
        },
    ] {
        assert!(packed(rgb(), &data, &chunk, &[], 2).is_none());
    }
    for m in [
        meta(1, &[2]),
        meta(1, &[16]),
        meta(8, &[1]),
        meta(2, &[1, 1, 2]),
        meta(2, &[]),
    ] {
        assert!(packed(rgb(), &data, &sample(), &[m], 1).is_none());
    }
}

#[test]
fn each_negotiated_channel_order_reaches_bgr0() {
    let data = [11, 33, 55, 99, 11, 33, 55, 99].repeat(2);
    for (pixel_size, red_first, bytes) in [
        (4, true, [55, 33, 11]),
        (3, true, [55, 33, 11]),
        (4, false, [11, 33, 55]),
        (3, false, [11, 33, 55]),
    ] {
        let layout = Format {
            width: 2,
            height: 2,
            pixel_size,
            red_first,
        };
        let chunk = Chunk {
            offset: 0,
            stride: 8,
            size: 16,
            flags: 0,
        };
        let frame = packed(layout, &data, &chunk, &[], 1).unwrap();
        assert_eq!(frame.pixels.len(), 16);
        assert_eq!(frame.pixels[..3], bytes);
    }
}
