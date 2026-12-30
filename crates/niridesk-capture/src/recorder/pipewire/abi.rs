//! Minimal PipeWire 0.3 client ABI on x86_64 Linux. Only the recording
//! helper loads the installed library, and only after checking the symbols.
//! No compiler-generated bindings, DMA-BUF mapping or ambient server fallback.

use libloading::Library;
use std::ffi::{c_char, c_int, c_void};
use std::sync::OnceLock;

pub(super) type Handle = *mut c_void;
pub(super) type Params = *mut *const Pod;

#[repr(C)]
pub(super) struct Pod {
    pub size: u32,
    pub kind: u32,
}

// spa_hook = spa_list + spa_callbacks + removed callback + private data.
// It is initialized by pw_stream_add_listener and pinned until destroy.
#[repr(C)]
#[derive(Default)]
pub(super) struct Hook([usize; 6]);

type Unused = Option<unsafe extern "C" fn()>;

#[repr(C)]
pub(super) struct Events {
    pub version: u32,
    pub destroy: Unused,
    pub state_changed: Option<unsafe extern "C" fn(Handle, c_int, c_int, *const c_char)>,
    pub control_info: Unused,
    pub io_changed: Unused,
    pub param_changed: Option<unsafe extern "C" fn(Handle, u32, *const Pod)>,
    pub add_buffer: Unused,
    pub remove_buffer: Unused,
    pub process: Option<unsafe extern "C" fn(Handle)>,
    pub drained: Unused,
    pub command: Unused,
    pub trigger_done: Unused,
}

/// Only the first member of pw_buffer is needed. Later revisions append
/// time and size fields. Never assume a stride for an array of pw_buffers.
#[repr(C)]
pub(super) struct Buffer {
    pub buffer: *const SpaBuffer,
}

#[repr(C)]
pub(super) struct SpaBuffer {
    pub metas_len: u32,
    pub planes_len: u32,
    pub metas: *const Meta,
    pub planes: *const Plane,
}

#[repr(C)]
pub(super) struct Meta {
    pub kind: u32,
    pub size: u32,
    pub data: *const u8,
}

#[repr(C)]
pub(super) struct Plane {
    pub kind: u32,
    pub flags: u32,
    pub fd: i64,
    pub map_offset: u32,
    pub max_size: u32,
    pub data: *const u8,
    pub chunk: *const Chunk,
}

#[repr(C)]
pub(super) struct Chunk {
    pub offset: u32,
    pub size: u32,
    pub stride: i32,
    pub flags: i32,
}

// Mirror the layouts in pipewire/stream.h, spa/buffer/buffer.h and
// spa/utils/hook.h. Reject accidental ABI changes at compile time.
const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<Hook>() == 48 && size_of::<Events>() == 96);
    assert!(offset_of!(Events, param_changed) == 40 && offset_of!(Events, process) == 64);
    assert!(size_of::<SpaBuffer>() == 24 && offset_of!(SpaBuffer, planes) == 16);
    assert!(size_of::<Plane>() == 40 && offset_of!(Plane, chunk) == 32);
    assert!(size_of::<Meta>() == 16 && size_of::<Chunk>() == 16 && size_of::<Pod>() == 8);
};

macro_rules! api {
    ($($name:ident: ($($arg:ty),*) -> $ret:ty),+ $(,)?) => {
        pub(super) struct Api {
            _library: Library,
            $(pub $name:unsafe extern "C" fn($($arg),*) -> $ret,)+
        }
        impl Api {
            fn load() -> Option<Self> {
                // SAFETY: The process loads the installed client library
                // by its stable SONAME. Every signature below follows the
                // public 0.3 header. The Library outlives all function calls
                // and callbacks, including destruction after failed setup.
                unsafe {
                    let lib=Library::new("libpipewire-0.3.so.0").ok()?;
                    Some(Self {
                        $($name:*lib.get::<unsafe extern "C" fn($($arg),*) -> $ret>(
                            concat!(stringify!($name),"\0").as_bytes()
                        ).ok()?,)+
                        _library:lib,
                    })
                }
            }
        }
    }
}

api! {
    pw_init:(*mut c_int, *mut *mut *mut c_char)->(),
    pw_loop_new:(*const c_void)->Handle,
    pw_loop_enter:(Handle)->(),
    pw_loop_iterate:(Handle,c_int)->c_int,
    pw_loop_leave:(Handle)->(),
    pw_loop_destroy:(Handle)->(),
    pw_context_new:(Handle,Handle,usize)->Handle,
    pw_context_destroy:(Handle)->(),
    pw_context_connect_fd:(Handle,c_int,Handle,usize)->Handle,
    pw_core_disconnect:(Handle)->c_int,
    pw_properties_new_string:(*const c_char)->Handle,
    pw_stream_new:(Handle,*const c_char,Handle)->Handle,
    pw_stream_add_listener:(Handle,*mut Hook,*const Events,Handle)->(),
    pw_stream_connect:(Handle,c_int,u32,u32,Params,u32)->c_int,
    pw_stream_update_params:(Handle,Params,u32)->c_int,
    pw_stream_dequeue_buffer:(Handle)->*mut Buffer,
    pw_stream_queue_buffer:(Handle,*mut Buffer)->c_int,
    pw_stream_destroy:(Handle)->(),
}

pub(super) fn library() -> Option<&'static Api> {
    static LIBRARY: OnceLock<Option<Api>> = OnceLock::new();
    LIBRARY.get_or_init(Api::load).as_ref()
}
