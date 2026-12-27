//! Unit tests for `niridesk_backdrop::wallpaper` decoding bounds, dithering, blur guards,
//! grayscale/RGBA conversion, and headless offscreen rendering regressions.

use cairo::{Context, Format, ImageSurface};
use gdk_pixbuf::{Colorspace, Pixbuf};

mod blur_and_dither;
mod cache_and_render;

pub(super) fn surface_pixels(surface: &ImageSurface) -> Vec<u8> {
    let mut copy =
        ImageSurface::create(Format::Rgb24, surface.width(), surface.height()).expect("copy");
    let cr = Context::new(&copy).expect("context");
    cr.set_source_surface(surface, 0.0, 0.0).expect("source");
    cr.paint().expect("paint");
    drop(cr);
    copy.flush();
    copy.data().expect("pixels").to_vec()
}

pub(super) fn synthetic_checkerboard_pixbuf(w: i32, h: i32) -> Pixbuf {
    let stride = (w * 3) as usize;
    let mut raw = vec![0_u8; stride * (h as usize)];
    for y in 0..h {
        for x in 0..w {
            let checker = ((x / 8) + (y / 8)) % 2 == 0;
            let off = (y as usize) * stride + (x as usize) * 3;
            raw[off] = if checker { 220 } else { (x * 3) as u8 };
            raw[off + 1] = if checker { (y * 3) as u8 } else { 190 };
            raw[off + 2] = if checker { 80 } else { 230 };
        }
    }
    Pixbuf::from_bytes(
        &glib::Bytes::from_owned(raw),
        Colorspace::Rgb,
        false,
        8,
        w,
        h,
        stride as i32,
    )
}
