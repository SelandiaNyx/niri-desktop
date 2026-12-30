//! Exact window capture for both the focused-window shortcut and the
//! interactive picker. Rendering never takes an output screenshot. Only
//! a missing single-window protocol can select the limited IPC path.

mod legacy;
mod niri;

use std::io::Write;
use std::path::PathBuf;

use niridesk_fs::transaction::{PendingStream, StreamIdentity};
use niridesk_wayland::{ScreencopyError, screencopy::capture_toplevel};
use serde::Serialize;
use tokio::runtime::{Builder, Handle};

use crate::{
    CaptureError as Error, CaptureResult, CaptureTheme, DimensionsJson, PinViewState, WindowArgs,
    captured_frame_to_surface, copy_png_to_clipboard, pin_window, resolve_save_path,
    scan_png_bytes_for_qr, surface_to_png_bytes,
};

impl WindowArgs {
    /// Distinct modes let a newer controller reject a mismatched old response.
    pub fn mode(&self) -> &'static str {
        if self.pick { "picked-window" } else { "window" }
    }
}

/// Keep the established screenshot JSON shape. For saved window images
/// include the publication identity so Studio can verify the actual result
/// without opening a possibly replaced file or trusting a returned path.
#[derive(Serialize)]
pub struct WindowReceipt {
    #[serde(flatten)]
    pub capture: CaptureResult,
    #[serde(skip_serializing_if = "Option::is_none")]
    published: Option<Published>,
}

#[derive(Serialize)]
struct Published {
    length: u64,
    device: u64,
    inode: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl From<StreamIdentity> for Published {
    fn from(output: StreamIdentity) -> Self {
        Self {
            length: output.length,
            device: output.stamp.dev,
            inode: output.stamp.ino,
            modified: output.stamp.mtime,
            changed: output.stamp.ctime,
        }
    }
}

struct Image {
    surface: cairo::ImageSurface,
    output: Option<(PathBuf, PendingStream)>,
    compositor_copied: bool,
}

async fn render(args: &WindowArgs) -> Result<Image, Error> {
    let mut target = niri::Target::select(args).await?;
    let display = target.display().await?;

    // Never allocate a file for a cancelled selection. Check for a conflicting
    // destination before the older compositor can change the clipboard.
    let output = if args.save.is_enabled() {
        let name = resolve_save_path(&args.save).ok_or(Error::WindowUnavailable)?;
        let path = std::path::absolute(name)?;
        let target = PendingStream::create(&path)?;
        Some((path, target))
    } else {
        None
    };
    let (surface, compositor_copied) =
        match capture_toplevel(display, target.id(), args.show_cursor) {
            Ok(frame) => (captured_frame_to_surface(&frame)?, false),
            Err(ScreencopyError::MissingGlobal(_)) => (
                legacy::by_id(&mut target, args.copy, args.show_cursor).await?,
                true,
            ),
            Err(_) => return Err(Error::WindowUnavailable),
        };
    target.verify().await?;
    Ok(Image {
        surface,
        output,
        compositor_copied,
    })
}

/// Capture exactly the selected toplevel. The dedicated CLI runs this
/// synchronous entry off Studio's GTK thread, with its own bounded IPC loop.
pub fn execute_window_capture(args: &WindowArgs) -> Result<CaptureResult, Error> {
    capture_window_with_receipt(args).map(|receipt| receipt.capture)
}

/// A completed write remains useful even if the optional clipboard tool
/// subsequently fails. Report the two results separately to front ends.
pub fn capture_window_with_receipt(args: &WindowArgs) -> Result<WindowReceipt, Error> {
    if Handle::try_current().is_ok() {
        return Err(Error::WindowUnavailable);
    }
    let Image {
        surface,
        output,
        compositor_copied,
    } = Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(render(args))?;
    let png = surface_to_png_bytes(&surface)?;
    let size = DimensionsJson {
        width: surface.width() as u32,
        height: surface.height() as u32,
    };
    let (saved_path, published) = if let Some((path, stream)) = output {
        stream.file().write_all(&png)?;
        let identity = stream.publish(png.len() as u64)?;
        (Some(path), Some(identity.into()))
    } else {
        (None, None)
    };

    let copied_image = if args.copy && !compositor_copied {
        match copy_png_to_clipboard(&png) {
            Ok(()) => true,
            Err(_) if saved_path.is_some() => false,
            Err(error) => return Err(error),
        }
    } else {
        compositor_copied
    };

    let mut result = CaptureResult {
        mode: args.mode().into(),
        geometry: None, // a toplevel is not a rectangle in global screen coordinates
        physical_size: Some(size),
        saved_path,
        copied_image,
        ocr_text: None,
        ocr_language: None,
        copied_ocr_text: false,
        qr_text: None,
        qr_kind: None,
        qr_summary: None,
        copied_qr_text: false,
        pinned: false,
        annotations_count: 0,
        cancelled: false,
    };
    if args.qr {
        let qr = scan_png_bytes_for_qr(&png, args.copy_text && !args.copy)?;
        if let Some(primary) = qr.primary() {
            result.qr_text = Some(primary.preferred_copy_text().to_string());
            result.qr_kind = Some(primary.kind_slug().to_string());
            result.qr_summary = Some(primary.summary(CaptureTheme::load_active().locale));
            result.copied_qr_text = qr.copied_to_clipboard;
        }
    }
    if args.pin {
        let pin = pin_window::run_pin_window_with_options(
            surface,
            None,
            PinViewState::default(),
            args.copy_text,
        )?;
        result.pinned = pin.pinned;
    }
    Ok(WindowReceipt {
        capture: result,
        published,
    })
}
