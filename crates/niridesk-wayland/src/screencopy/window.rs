//! One Wayland frame from a specific foreign toplevel. The caller must
//! first bind this connection and the selected IPC ID to the same Niri
//! instance. Never fall back to a title match, focus, or an output crop.
//! A dedicated connection keeps late events private and is dropped on error.

use std::time::Instant;

use wayland_client::protocol::{wl_buffer, wl_callback, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop, event_created_child,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self as handle, ExtForeignToplevelHandleV1 as Handle},
    ext_foreign_toplevel_list_v1::{self as list, ExtForeignToplevelListV1 as List},
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1 as SourceManager,
    ext_image_capture_source_v1::ExtImageCaptureSourceV1 as Source,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self as frame, ExtImageCopyCaptureFrameV1 as Frame},
    ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1 as Manager, Options},
    ext_image_copy_capture_session_v1::{self as session, ExtImageCopyCaptureSessionV1 as Session},
};

use super::client::dispatch_until;
use super::pixel_ops::{
    apply_output_transform_rgba, cairo_argb32_to_rgba, convert_shm_to_rgba,
    validate_shm_buffer_dims,
};
use super::shm_and_dispatch::ShmBufferMem;
use super::types::{
    CapturedFrame, OutputTransform, SCREENCOPY_FRAME_TIMEOUT, ScreencopyError as Error,
    ShmPixelFormat,
};

#[derive(Default)]
struct State {
    desired: String,
    shm: Option<wl_shm::WlShm>,
    list: Option<List>,
    sources: Option<SourceManager>,
    manager: Option<Manager>,
    synced: bool,
    selected: Option<Handle>,
    identified: bool,
    size: Option<(u32, u32)>,
    format: Option<ShmPixelFormat>,
    negotiated: bool,
    transform: Option<OutputTransform>,
    ready: bool,
    failed: bool,
}

impl State {
    fn wait(
        &mut self,
        connection: &Connection,
        queue: &mut EventQueue<Self>,
        deadline: Instant,
        until: impl Fn(&Self) -> bool,
    ) -> Result<(), Error> {
        while !self.failed && !until(self) {
            dispatch_until(connection, queue, self, deadline)?;
        }
        if self.failed {
            Err(Error::FrameFailed)
        } else {
            Ok(())
        }
    }

    fn sync(
        &mut self,
        connection: &Connection,
        queue: &mut EventQueue<Self>,
        deadline: Instant,
    ) -> Result<(), Error> {
        self.synced = false;
        connection.display().sync(&queue.handle(), ());
        self.wait(connection, queue, deadline, |s| s.synced)
    }
}

/// Capture a single frame in window-local pixels. Niri uses its mapped
/// window ID in decimal for ext_foreign_toplevel_handle_v1.identifier.
/// No desktop coordinates or application metadata are inferred from it.
pub fn capture_toplevel(
    connection: Connection,
    id: u64,
    cursor: bool,
) -> Result<CapturedFrame, Error> {
    let deadline = Instant::now() + SCREENCOPY_FRAME_TIMEOUT;
    let mut state = State {
        desired: id.to_string(),
        ..State::default()
    };
    let mut queue = connection.new_event_queue();
    let qh = queue.handle();
    let _registry = connection.display().get_registry(&qh, ());
    state.sync(&connection, &mut queue, deadline)?;
    // Only a missing protocol allows an explicitly requested independent
    // legacy path. Missing handles, stopped sessions and bad frames never do.
    let shm = state.shm.take().ok_or(Error::MissingGlobal("wl_shm"))?;
    let manager = state
        .manager
        .take()
        .ok_or(Error::MissingGlobal("ext_image_copy_capture_manager_v1"))?;
    let sources = state.sources.take().ok_or(Error::MissingGlobal(
        "ext_foreign_toplevel_image_capture_source_manager_v1",
    ))?;
    let _list = state
        .list
        .take()
        .ok_or(Error::MissingGlobal("ext_foreign_toplevel_list_v1"))?;
    // The registry bindings were queued while processing the first sync.
    // This second boundary includes every initial toplevel and its identifier.
    state.sync(&connection, &mut queue, deadline)?;
    let handle = state
        .selected
        .as_ref()
        .filter(|_| state.identified)
        .ok_or(Error::FrameFailed)?;
    let source = sources.create_source(handle, &qh, ());
    let options = if cursor {
        Options::PaintCursors
    } else {
        Options::empty()
    };
    let session = manager.create_session(&source, options, &qh, ());
    state.wait(&connection, &mut queue, deadline, |s| s.negotiated)?;

    let (w, h) = state.size.ok_or(Error::FrameFailed)?;
    let format = state.format.ok_or(Error::NoSupportedFormat)?;
    let (stride, length) = layout(w, h)?;
    let mem = ShmBufferMem::allocate(c"niridesk-window", length)?;
    // layout() verifies all signed protocol limits and the shared allocation cap.
    let pool = shm.create_pool(mem.as_fd(), length as i32, &qh, ());
    let buffer = pool.create_buffer(
        0,
        w as i32,
        h as i32,
        stride as i32,
        format.to_wl_shm(),
        &qh,
        (),
    );
    pool.destroy();
    let frame = session.create_frame(&qh, ());
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, w as i32, h as i32);
    frame.capture();
    state.wait(&connection, &mut queue, deadline, |s| s.ready)?;
    let transform = state.transform.ok_or(Error::FrameFailed)?;
    frame.destroy();
    session.destroy();
    source.destroy();
    buffer.destroy();

    // Wayland ARGB is premultiplied. Treating those channels as straight
    // would multiply the alpha a second time in the PNG encoder.
    let pixels = if format == ShmPixelFormat::Argb8888 {
        cairo_argb32_to_rgba(mem.as_slice())
    } else {
        convert_shm_to_rgba(mem.as_slice(), w, h, stride, format, false)?
    };
    let (rgba, width, height) = if transform == OutputTransform::Normal {
        (pixels, w, h)
    } else {
        apply_output_transform_rgba(&pixels, w, h, transform)?
    };
    Ok(CapturedFrame {
        width,
        height,
        rgba,
        logical_x: 0,
        logical_y: 0,
        logical_width: width,
        logical_height: height,
        scale: 1.0,
        output_name: None,
        source_format: format,
        y_inverted: false,
        transform,
    })
}

fn layout(w: u32, h: u32) -> Result<(u32, usize), Error> {
    let stride = w.checked_mul(4).ok_or(Error::FrameFailed)?;
    let (_, _, _, length) = validate_shm_buffer_dims(w, h, stride)?;
    Ok((stride, length))
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        s: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        if version == 0 {
            return;
        }
        if interface == wl_shm::WlShm::interface().name && s.shm.is_none() {
            s.shm = Some(registry.bind(name, 1, qh, ()));
        } else if interface == List::interface().name && s.list.is_none() {
            s.list = Some(registry.bind(name, 1, qh, ()));
        } else if interface == SourceManager::interface().name && s.sources.is_none() {
            s.sources = Some(registry.bind(name, 1, qh, ()));
        } else if interface == Manager::interface().name && s.manager.is_none() {
            s.manager = Some(registry.bind(name, 1, qh, ()));
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        s: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        s.synced = true;
    }
}

impl Dispatch<List, ()> for State {
    fn event(
        s: &mut Self,
        _: &List,
        event: list::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, list::Event::Finished) {
            s.failed = true;
        }
    }

    event_created_child!(State, List, [
        list::EVT_TOPLEVEL_OPCODE => (Handle, ()),
    ]);
}

impl Dispatch<Handle, ()> for State {
    fn event(
        s: &mut Self,
        h: &Handle,
        event: handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            handle::Event::Identifier { identifier } if identifier == s.desired => {
                if s.selected.is_some() {
                    s.failed = true;
                }
                s.selected = Some(h.clone());
            }
            handle::Event::Done if s.selected.as_ref() == Some(h) => s.identified = true,
            handle::Event::Closed if s.selected.as_ref() == Some(h) => s.failed = true,
            _ => {}
        }
    }
}

impl Dispatch<Session, ()> for State {
    fn event(
        s: &mut Self,
        _: &Session,
        event: session::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            // A resize during capture invalidates the old allocation. Do not
            // stitch a frame across different constraint sets or retry selection.
            session::Event::BufferSize { width, height } => {
                s.failed |= s.negotiated || s.size.is_some() || layout(width, height).is_err();
                s.size = Some((width, height));
            }
            session::Event::ShmFormat { format } => match ShmPixelFormat::from_wl_shm(format) {
                Some(ShmPixelFormat::Argb8888) => s.format = Some(ShmPixelFormat::Argb8888),
                Some(ShmPixelFormat::Xrgb8888) if s.format.is_none() => {
                    s.format = Some(ShmPixelFormat::Xrgb8888)
                }
                _ => {}
            },
            session::Event::Done => s.negotiated = true,
            session::Event::Stopped => s.failed = true,
            _ => {}
        }
    }
}

impl Dispatch<Frame, ()> for State {
    fn event(
        s: &mut Self,
        _: &Frame,
        event: frame::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            frame::Event::Transform {
                transform: transform @ WEnum::Value(_),
            } => {
                s.transform = Some(OutputTransform::from_wl_transform(transform));
            }
            frame::Event::Ready => s.ready = true,
            frame::Event::Failed { .. } | frame::Event::Transform { .. } => s.failed = true,
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore SourceManager);
delegate_noop!(State: ignore Source);
delegate_noop!(State: ignore Manager);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_buffers_validate_wire_and_memory_limits_before_allocating() {
        assert_eq!(layout(3, 4).unwrap(), (12, 48));
        for (w, h) in [(0, 3), (1, 0), (u32::MAX, 1), (3, u32::MAX), (32768, 32768)] {
            assert!(layout(w, h).is_err());
        }
    }
}
