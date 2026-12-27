//! PipeWire 0.3 / SPA 0.2 ABI structs, layout assertions, and safe `spa_pod` format parser.
//!
//! # Responsibilities
//! - Defines `#[repr(C)]` layouts matching `/usr/include/pipewire-0.3/` and `/usr/include/spa-0.2/`
//!   verified by compile-time `size_of` and `offset_of!` assertions.
//! - Constructs the `F32LE` enum-format pod ([`build_f32le_enum_format_pod`]).
//! - Parses `SPA_PARAM_FORMAT` pod bodies safely in pure Rust ([`parse_audio_format_pod_body`])
//!   with checked arithmetic against truncated or malformed property sizes.
//!
//! # Non-Responsibilities
//! - Does NOT perform `dlopen`, invoke PipeWire callbacks, or allocate heap memory.

use std::ffi::{c_char, c_int, c_void};

// SPA / PipeWire ABI constants verified against `/usr/include/pipewire-0.3/` and `/usr/include/spa-0.2/`.
pub(super) const PW_ID_ANY: u32 = 0xFFFF_FFFF;
pub(super) const PW_DIRECTION_INPUT: c_int = 0;
pub(super) const PW_VERSION_STREAM_EVENTS: u32 = 2;
pub(super) const PW_STREAM_FLAG_AUTOCONNECT: u32 = 1 << 0;
pub(super) const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 1 << 2;
pub(super) const PW_STREAM_FLAG_RT_PROCESS: u32 = 1 << 4;

pub(super) const SPA_TYPE_ID: u32 = 3;
pub(super) const SPA_TYPE_OBJECT: u32 = 15;
pub(super) const SPA_TYPE_OBJECT_FORMAT: u32 = 262_147;
pub(super) const SPA_PARAM_ENUM_FORMAT: u32 = 3;
pub(super) const SPA_PARAM_FORMAT: u32 = 4;
pub(super) const SPA_MEDIA_TYPE_AUDIO: u32 = 1;
pub(super) const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;
pub(super) const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
pub(super) const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
pub(super) const SPA_FORMAT_AUDIO_FORMAT: u32 = 65_537;
pub(super) const SPA_FORMAT_AUDIO_CHANNELS: u32 = 65_540;
pub(super) const SPA_AUDIO_FORMAT_F32_LE: u32 = 283;
pub(super) const SPA_AUDIO_FORMAT_F32P: u32 = 518;
pub(super) const SPA_DATA_MEM_PTR: u32 = 1;
pub(super) const SPA_DATA_MEM_FD: u32 = 2;

#[repr(C)]
pub(super) struct spa_dict_item {
    pub(super) key: *const c_char,
    pub(super) value: *const c_char,
}

#[repr(C)]
pub(super) struct spa_dict {
    pub(super) flags: u32,
    pub(super) n_items: u32,
    pub(super) items: *const spa_dict_item,
}

#[repr(C)]
pub(super) struct spa_chunk {
    pub(super) offset: u32,
    pub(super) size: u32,
    pub(super) stride: i32,
    pub(super) flags: i32,
}

#[repr(C)]
pub(super) struct spa_data {
    pub(super) r#type: u32,
    pub(super) flags: u32,
    pub(super) fd: i64,
    pub(super) mapoffset: u32,
    pub(super) maxsize: u32,
    pub(super) data: *mut c_void,
    pub(super) chunk: *mut spa_chunk,
}

#[repr(C)]
pub(super) struct spa_buffer {
    pub(super) n_metas: u32,
    pub(super) n_datas: u32,
    pub(super) metas: *mut c_void,
    pub(super) datas: *mut spa_data,
}

#[repr(C)]
pub(super) struct pw_buffer {
    pub(super) buffer: *mut spa_buffer,
    pub(super) user_data: *mut c_void,
    pub(super) size: u64,
    pub(super) requested: u64,
    pub(super) time: u64,
}

#[repr(C)]
pub(super) struct pw_stream_events {
    pub(super) version: u32,
    pub(super) destroy: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub(super) state_changed: Option<
        unsafe extern "C" fn(data: *mut c_void, old: c_int, state: c_int, error: *const c_char),
    >,
    pub(super) control_info:
        Option<unsafe extern "C" fn(data: *mut c_void, id: u32, control: *const c_void)>,
    pub(super) io_changed:
        Option<unsafe extern "C" fn(data: *mut c_void, id: u32, area: *mut c_void, size: u32)>,
    pub(super) param_changed:
        Option<unsafe extern "C" fn(data: *mut c_void, id: u32, param: *const spa_pod)>,
    pub(super) add_buffer: Option<unsafe extern "C" fn(data: *mut c_void, buffer: *mut pw_buffer)>,
    pub(super) remove_buffer: Option<unsafe extern "C" fn(data: *mut c_void, buffer: *mut pw_buffer)>,
    pub(super) process: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub(super) drained: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub(super) command: Option<unsafe extern "C" fn(data: *mut c_void, command: *const c_void)>,
    pub(super) trigger_done: Option<unsafe extern "C" fn(data: *mut c_void)>,
}

#[repr(C)]
pub(super) struct spa_pod {
    pub(super) size: u32,
    pub(super) r#type: u32,
}

#[repr(C)]
pub(super) struct spa_pod_object_body {
    pub(super) r#type: u32,
    pub(super) id: u32,
}

#[repr(C)]
pub(super) struct spa_pod_prop_id {
    pub(super) key: u32,
    pub(super) flags: u32,
    pub(super) value_size: u32,
    pub(super) value_type: u32,
    pub(super) id: u32,
    pub(super) _pad: u32,
}

#[repr(C, align(8))]
pub(super) struct AudioFormatPod {
    pub(super) pod: spa_pod,
    pub(super) body: spa_pod_object_body,
    pub(super) media_type: spa_pod_prop_id,
    pub(super) media_subtype: spa_pod_prop_id,
    pub(super) audio_format: spa_pod_prop_id,
}

const _: () = assert!(std::mem::size_of::<spa_dict_item>() == 16);
const _: () = assert!(std::mem::size_of::<spa_dict>() == 16);
const _: () = assert!(std::mem::size_of::<spa_chunk>() == 16);
const _: () = assert!(std::mem::size_of::<spa_data>() == 40);
const _: () = assert!(std::mem::size_of::<spa_buffer>() == 24);
const _: () = assert!(std::mem::size_of::<pw_buffer>() == 40);
const _: () = assert!(std::mem::size_of::<pw_stream_events>() == 96);
const _: () = assert!(std::mem::offset_of!(pw_stream_events, param_changed) == 40);
const _: () = assert!(std::mem::offset_of!(pw_stream_events, process) == 64);

pub(super) fn build_f32le_enum_format_pod() -> AudioFormatPod {
    AudioFormatPod {
        pod: spa_pod {
            size: (std::mem::size_of::<spa_pod_object_body>()
                + 3 * std::mem::size_of::<spa_pod_prop_id>()) as u32,
            r#type: SPA_TYPE_OBJECT,
        },
        body: spa_pod_object_body {
            r#type: SPA_TYPE_OBJECT_FORMAT,
            id: SPA_PARAM_ENUM_FORMAT,
        },
        media_type: spa_pod_prop_id {
            key: SPA_FORMAT_MEDIA_TYPE,
            flags: 0,
            value_size: 4,
            value_type: SPA_TYPE_ID,
            id: SPA_MEDIA_TYPE_AUDIO,
            _pad: 0,
        },
        media_subtype: spa_pod_prop_id {
            key: SPA_FORMAT_MEDIA_SUBTYPE,
            flags: 0,
            value_size: 4,
            value_type: SPA_TYPE_ID,
            id: SPA_MEDIA_SUBTYPE_RAW,
            _pad: 0,
        },
        audio_format: spa_pod_prop_id {
            key: SPA_FORMAT_AUDIO_FORMAT,
            flags: 0,
            value_size: 4,
            value_type: SPA_TYPE_ID,
            id: SPA_AUDIO_FORMAT_F32_LE,
            _pad: 0,
        },
    }
}

/// Safely parse `(audio_channels, is_planar_f32p)` from a `SPA_TYPE_OBJECT` pod body slice.
/// Requires the 8-byte object header to match `(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_FORMAT)`,
/// rejects truncated or overflowing `value_size` fields without panicking or over-reading, and
/// requires `value_type == SPA_TYPE_ID` before decoding `SPA_FORMAT_AUDIO_FORMAT`.
pub(super) fn parse_audio_format_pod_body(body: &[u8]) -> (Option<u32>, Option<bool>) {
    let header_len = std::mem::size_of::<spa_pod_object_body>();
    if body.len() < header_len {
        return (None, None);
    }
    let obj_type = u32::from_ne_bytes([body[0], body[1], body[2], body[3]]);
    let obj_id = u32::from_ne_bytes([body[4], body[5], body[6], body[7]]);
    if obj_type != SPA_TYPE_OBJECT_FORMAT || obj_id != SPA_PARAM_FORMAT {
        return (None, None);
    }
    let mut channels = None;
    let mut planar = None;
    let mut offset = header_len;
    while offset + 16 <= body.len() {
        let key = u32::from_ne_bytes([
            body[offset],
            body[offset + 1],
            body[offset + 2],
            body[offset + 3],
        ]);
        let val_size = u32::from_ne_bytes([
            body[offset + 8],
            body[offset + 9],
            body[offset + 10],
            body[offset + 11],
        ]) as usize;
        let value_type = u32::from_ne_bytes([
            body[offset + 12],
            body[offset + 13],
            body[offset + 14],
            body[offset + 15],
        ]);
        let payload_off = offset + 16;
        if val_size >= 4
            && let Some(payload_end) = payload_off.checked_add(val_size)
            && payload_end <= body.len()
        {
            let val = u32::from_ne_bytes([
                body[payload_off],
                body[payload_off + 1],
                body[payload_off + 2],
                body[payload_off + 3],
            ]);
            if key == SPA_FORMAT_AUDIO_CHANNELS && (1..=16).contains(&val) {
                channels = Some(val);
            } else if key == SPA_FORMAT_AUDIO_FORMAT && value_type == SPA_TYPE_ID {
                planar = Some(val == SPA_AUDIO_FORMAT_F32P);
            }
        }
        let Some(padded) = val_size.checked_add(7).map(|n| n & !7) else {
            break;
        };
        let Some(next) = payload_off.checked_add(padded) else {
            break;
        };
        if next <= offset {
            break;
        }
        offset = next;
    }
    (channels, planar)
}
