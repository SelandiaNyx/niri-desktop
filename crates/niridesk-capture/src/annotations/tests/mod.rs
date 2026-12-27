//! Unit tests for annotation geometry, undo/redo history, callout numbering, selection move,
//! Cairo/Pango rendering guards, and irreversible pixelate/blur privacy redaction boxes.
//!
//! Shared synthetic surface and shape helpers live here and are re-exported to the split test
//! submodules (`geometry_and_redact` and `render_and_history`).

use cairo::{Format, ImageSurface};

use super::{AnnotationShape, Rgba};
use crate::niri_snap::RectF;

mod geometry_and_redact;
mod render_and_history;

fn make_checkerboard_surface(w: i32, h: i32) -> ImageSurface {
    let mut surf = ImageSurface::create(Format::ARgb32, w, h).unwrap();
    let stride = surf.stride() as usize;
    {
        let mut data = surf.data().unwrap();
        for y in 0..h as usize {
            for x in 0..w as usize {
                let bright = ((x + y) % 2) == 0;
                let val = if bright { 240_u8 } else { 20_u8 };
                let off = y * stride + x * 4;
                data[off] = val;
                data[off + 1] = val;
                data[off + 2] = val;
                data[off + 3] = 255;
            }
        }
    }
    surf.mark_dirty();
    surf
}

fn read_blue(surf: &mut ImageSurface, x: usize, y: usize) -> u8 {
    let stride = surf.stride() as usize;
    let data = surf.data().unwrap();
    data[y * stride + x * 4]
}

fn make_rect_shape(rect: RectF, filled: bool) -> AnnotationShape {
    AnnotationShape::Rectangle {
        rect,
        color: Rgba::rgb(239, 68, 68),
        stroke_width: 3.0,
        filled,
    }
}
