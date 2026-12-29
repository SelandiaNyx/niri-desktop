//! Disposable decoder of a single static login image, invoked before GTK
//! startup in an unprivileged sandbox. Read only stdin. Output is canonical
//! visible pixels, with no path, private metadata, or original file bytes.

use gtk4::gdk_pixbuf::{
    Colorspace, InterpType, Pixbuf, PixbufLoader,
    prelude::{PixbufAnimationExt, PixbufLoaderExt},
};
use niridesk_sys::greeter_wallpaper::{Bitmap, Frame, Size, decoder};
use std::{cell::Cell, io::Write, rc::Rc};

fn read(loader: PixbufLoader, data: &[u8], width: i32, height: i32) -> Option<Pixbuf> {
    let checked = Rc::new(Cell::new(None));
    let signal = Rc::clone(&checked);
    loader.connect_size_prepared(move |loader, w, h| {
        let valid = (w, h) == (width, height) && signal.get().is_none();
        signal.set(Some(valid));
        if !valid {
            loader.set_size(1, 1);
        }
    });
    let submitted = loader.write(data);
    let closed = loader.close();
    submitted.ok()?;
    closed.ok()?;
    if checked.get() != Some(true) || !loader.animation()?.is_static_image() {
        return None;
    }
    let image = loader.pixbuf()?;
    (image.width() == width && image.height() == height).then_some(image)
}

fn pixels(image: &Pixbuf, size: Size) -> Option<Bitmap> {
    if image.colorspace() != Colorspace::Rgb
        || image.bits_per_sample() != 8
        || image.n_channels() != if image.has_alpha() { 4 } else { 3 }
        || image.width() != size.width() as i32
        || image.height() != size.height() as i32
    {
        return None;
    }
    Bitmap::from_pixels(
        size,
        &image.read_pixel_bytes(),
        image.n_channels() as usize,
        image.rowstride().try_into().ok()?,
    )
    .ok()
}

fn normalize(frame: Frame, bytes: &[u8]) -> Option<Bitmap> {
    let image = read(
        PixbufLoader::with_type(frame.format).ok()?,
        bytes,
        frame.width,
        frame.height,
    )?
    .apply_embedded_orientation()?;
    let size = frame.fitted(image.width(), image.height())?;
    let (width, height) = (size.width() as i32, size.height() as i32);
    let image = if image.width() != width || image.height() != height {
        image.scale_simple(width, height, InterpType::Bilinear)?
    } else {
        image
    };
    pixels(&image, size)
}

pub(crate) fn run() -> i32 {
    let Some((frame, bytes)) = decoder::input() else {
        return 2;
    };
    let Some(image) = normalize(frame, &bytes) else {
        return 2;
    };
    drop(bytes);
    // Use the same auto-detect loader as the older greeter. A missing BMP
    // module must be discovered before offering a public change.
    let size = image.size();
    let result = read(
        PixbufLoader::new(),
        image.bytes(),
        size.width() as i32,
        size.height() as i32,
    )
    .and_then(|decoded| pixels(&decoded, size));
    if result.as_ref() != Some(&image) || std::io::stdout().lock().write_all(image.bytes()).is_err()
    {
        return 1;
    }
    0
}
