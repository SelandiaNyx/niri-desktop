//! A single portal-granted PipeWire remote. The recorder thread owns the
//! event loop. No default remote, real-time callback, camera selection or
//! automatic target replacement. Dropping even a partial setup closes it.

mod abi;
mod format;
mod frame;

use super::portal::PortalStreamInfo;
use super::source::Frame;
use crate::error::CaptureError;
use abi::{Api, Events, Handle, Hook, Pod};
use std::cell::{Cell, UnsafeCell};
use std::ffi::{CString, c_char, c_int};
use std::os::fd::{IntoRawFd, OwnedFd};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::Once;

pub(super) fn available() -> bool {
    abi::library().is_some()
}

fn failure() -> CaptureError {
    CaptureError::CommandFailed("authorized video stream unavailable".into())
}

struct Callbacks {
    api: &'static Api,
    stream: Cell<Handle>,
    hook: UnsafeCell<Hook>,
    streaming: Cell<bool>,
    ended: Cell<bool>,
    format: Cell<Option<format::Format>>,
    frame: Cell<Option<Frame>>,
}

static EVENTS: Events = Events {
    version: 2,
    state_changed: Some(state_changed),
    param_changed: Some(param_changed),
    process: Some(process),
    destroy: None,
    control_info: None,
    io_changed: None,
    add_buffer: None,
    remove_buffer: None,
    drained: None,
    command: None,
    trigger_done: None,
};

/// # Safety
/// PipeWire must pass the live listener's callback pointer on the owning
/// non-RT loop. The state integer is copied and the error pointer is unused.
unsafe extern "C" fn state_changed(data: Handle, _: c_int, state: c_int, _: *const c_char) {
    // SAFETY: Events are registered with Rc::as_ptr on the owning loop,
    // with no RT callbacks. The allocation outlives pw_stream_destroy.
    let cb = unsafe { &*data.cast::<Callbacks>() };
    let was_live = cb.streaming.replace(state == 3);
    // A suspended or removed target must never keep sending stale video.
    // Initial negotiation has one expected PAUSED -> STREAMING transition.
    if state <= 0 || (was_live && state != 3) {
        cb.ended.set(true);
    }
}

/// # Safety
/// The listener's data must outlive this call. A non-null parameter is a
/// complete, immutable SPA POD valid until this loop callback returns.
unsafe extern "C" fn param_changed(data: Handle, id: u32, param: *const Pod) {
    if id != format::PARAM_FORMAT {
        return;
    }
    // SAFETY: Same listener lifetime and loop affinity as state_changed.
    let cb = unsafe { &*data.cast::<Callbacks>() };
    cb.frame.set(None);
    if param.is_null() {
        if cb.format.take().is_some() {
            cb.ended.set(true);
        }
        return;
    }
    // SAFETY: This callback borrows the entire negotiated POD until return.
    let Some(layout) = (unsafe { format::read(param) }) else {
        cb.ended.set(true);
        return;
    };
    if cb
        .format
        .replace(Some(layout))
        .is_some_and(|old| old != layout)
    {
        cb.ended.set(true);
        return;
    }
    let storage = format::buffers();
    let mut params = storage.each_ref().map(|v| v.as_ptr().cast::<Pod>());
    // SAFETY: The live stream consumes this table synchronously. Every POD
    // and its aligned storage outlives the call. No mutable borrow is held
    // across the call, even if a parameter callback is re-entered.
    if unsafe {
        (cb.api.pw_stream_update_params)(cb.stream.get(), params.as_mut_ptr(), params.len() as u32)
    } < 0
    {
        cb.ended.set(true);
    }
}

/// # Safety
/// Run only on the owning loop of the registered stream. Each dequeued
/// buffer, its metadata and the mapped region must live until requeue.
unsafe extern "C" fn process(data: Handle) {
    // SAFETY: Real-time processing was intentionally left disabled, so
    // this callback only runs on the recorder's loop with the Rc alive.
    let cb = unsafe { &*data.cast::<Callbacks>() };
    let stream = cb.stream.get();
    // SAFETY: Only consume completed buffers for the current live stream.
    // Always return ownership exactly once, including malformed frames.
    unsafe {
        let mut latest = (cb.api.pw_stream_dequeue_buffer)(stream);
        if latest.is_null() {
            return;
        }
        // If the compositor is faster than the requested FPS, skip older
        // frames. Keep a bound even if more buffers arrive while queueing.
        for _ in 0..32 {
            let other = (cb.api.pw_stream_dequeue_buffer)(stream);
            if other.is_null() {
                break;
            }
            if (cb.api.pw_stream_queue_buffer)(stream, latest) < 0 {
                cb.ended.set(true);
            }
            latest = other;
        }
        if !cb.ended.get()
            && let Some(layout) = cb.format.get()
        {
            match frame::copy(&*latest, layout) {
                Some(v) => cb.frame.set(Some(v)),
                None => cb.ended.set(true),
            }
        }
        if (cb.api.pw_stream_queue_buffer)(stream, latest) < 0 {
            cb.ended.set(true);
        }
    }
}

pub(super) struct Stream {
    cb: Rc<Callbacks>,
    event_loop: Handle,
    context: Handle,
    core: Handle,
    last: Option<Frame>,
}

impl Stream {
    pub fn new(fd: OwnedFd, source: &PortalStreamInfo, fps: u32) -> Result<Self, CaptureError> {
        let api = abi::library().ok_or_else(failure)?;
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            // SAFETY: pw_init permits null argument vectors. The library
            // remains loaded through process exit, including worker joins.
            unsafe { (api.pw_init)(null_mut(), null_mut()) }
        });

        let mut this = Self {
            cb: Rc::new(Callbacks {
                api,
                stream: Cell::new(null_mut()),
                hook: UnsafeCell::new(Hook::default()),
                streaming: Cell::new(false),
                ended: Cell::new(false),
                format: Cell::new(None),
                frame: Cell::new(None),
            }),
            event_loop: null_mut(),
            context: null_mut(),
            core: null_mut(),
            last: None,
        };

        // PipeWire 0.3 stream.h and the ScreenCast v6 protocol prefer
        // object.serial over a reusable node id. Older brokers supply only
        // the id on the session-restricted connection. In both cases forbid
        // policy fallback and reconnection if the requested node disappears.
        let mut props = String::from(
            "media.type=Video media.category=Capture media.role=Screen node.dont-reconnect=true node.dont-fallback=true node.dont-move=true",
        );
        let target = if let Some(serial) = source.serial {
            props.push_str(&format!(" target.object={serial}"));
            u32::MAX
        } else {
            source.node_id
        };
        let props = CString::new(props).map_err(|_| failure())?;
        let dimensions = source.width.zip(source.height);
        let storage = format::formats(dimensions, fps);
        let mut params = storage.each_ref().map(|v| v.as_ptr().cast::<Pod>());

        // SAFETY: Every newly owned object is stored and null-checked
        // before use. connect_fd takes even a failing connection's fd.
        // pw_stream_new takes the property list. No stream uses a global
        // connection or holds the borrowed temporary format list.
        unsafe {
            this.event_loop = (api.pw_loop_new)(null());
            if this.event_loop.is_null() {
                return Err(failure());
            }
            (api.pw_loop_enter)(this.event_loop);
            this.context = (api.pw_context_new)(this.event_loop, null_mut(), 0);
            if this.context.is_null() {
                return Err(failure());
            }
            this.core = (api.pw_context_connect_fd)(this.context, fd.into_raw_fd(), null_mut(), 0);
            if this.core.is_null() {
                return Err(failure());
            }
            let properties = (api.pw_properties_new_string)(props.as_ptr());
            if properties.is_null() {
                return Err(failure());
            }
            let stream = (api.pw_stream_new)(this.core, c"NiriDesk".as_ptr(), properties);
            if stream.is_null() {
                return Err(failure());
            }
            this.cb.stream.set(stream);
            (api.pw_stream_add_listener)(
                stream,
                this.cb.hook.get(),
                &EVENTS,
                Rc::as_ptr(&this.cb).cast_mut().cast(),
            );
            // INPUT + AUTOCONNECT | MAP_BUFFERS | DONT_RECONNECT. Events
            // stay on this loop and may use Cell without cross-thread data.
            if (api.pw_stream_connect)(
                stream,
                0,
                target,
                1 | 4 | 128,
                params.as_mut_ptr(),
                params.len() as u32,
            ) < 0
            {
                return Err(failure());
            }
        }
        Ok(this)
    }

    pub fn poll(&mut self, ms: u8) -> bool {
        if !self.cb.ended.get() {
            // SAFETY: We entered the loop on this thread and no other
            // thread can access it. Callbacks share no mutable references.
            let rc = unsafe { (self.cb.api.pw_loop_iterate)(self.event_loop, i32::from(ms)) };
            if rc < 0 && rc != -libc::EINTR {
                self.cb.ended.set(true);
            }
        }
        if self.cb.ended.get() {
            self.last = None;
            return false;
        }
        if let Some(frame) = self.cb.frame.take() {
            self.last = Some(frame);
        }
        true
    }

    pub fn current(&self) -> Option<&Frame> {
        // Static windows may only deliver damage. Reuse the last valid
        // frame while this exact stream is still live and authorized.
        self.last
            .as_ref()
            .filter(|_| self.cb.streaming.get() && !self.cb.ended.get())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let api = self.cb.api;
        self.cb.ended.set(true);
        // SAFETY: Destroy in reverse acquisition order. The event table,
        // hook and callback data remain valid throughout the teardown.
        unsafe {
            let stream = self.cb.stream.get();
            if !stream.is_null() {
                (api.pw_stream_destroy)(stream);
            }
            if !self.core.is_null() {
                let _ = (api.pw_core_disconnect)(self.core);
            }
            if !self.context.is_null() {
                (api.pw_context_destroy)(self.context);
            }
            if !self.event_loop.is_null() {
                (api.pw_loop_leave)(self.event_loop);
                (api.pw_loop_destroy)(self.event_loop);
            }
        }
    }
}

#[cfg(test)]
mod tests;
