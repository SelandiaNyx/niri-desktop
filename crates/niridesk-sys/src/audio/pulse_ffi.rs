//! Raw `#[repr(C)]` FFI bindings against installed `libpulse.so` (`-lpulse` linked in `build.rs`),
//! matching `/usr/include/pulse/{volume,channelmap,sample,introspect,def,thread-mainloop,context}.h`.
//!
//! - **What this file owns**: Exact C ABI structs, constants, function imports, and pure
//!   `pa_volume_t` ↔ percentage conversion helpers ([`pa_volume_to_percent`], [`percent_to_pa_volume`]).
//! - **Explicitly does NOT own**: Safe RAII session management (`pulse_client/`), blocking ops /
//!   subscriptions (`pulse_ops.rs`), or Tokio controller logic (`controller.rs`).
//! - **Safety & ABI invariants**: Every struct field order and integer width mirrors the system
//!   `libpulse` 17.x headers directly; opaque handles are never dereferenced in Rust.

use std::ffi::{c_char, c_int, c_void};

pub const PA_CHANNELS_MAX: usize = 32;
pub const PA_VOLUME_NORM: u32 = 0x10000;
pub const PA_VOLUME_MAX: u32 = u32::MAX / 2;
#[cfg(test)]
pub const PA_VOLUME_INVALID: u32 = u32::MAX;
pub const PA_INVALID_INDEX: u32 = u32::MAX;

// pulse/def.h, pa_context_flags_t. A missing server is not a start request.
pub const PA_CONTEXT_NOAUTOSPAWN: c_int = 0x0001;
pub const PA_CONTEXT_READY: c_int = 4;
pub const PA_CONTEXT_FAILED: c_int = 5;
pub const PA_CONTEXT_TERMINATED: c_int = 6;

pub const PA_OPERATION_DONE: c_int = 1;
pub const PA_OPERATION_CANCELLED: c_int = 2;

pub const PA_SINK_RUNNING: c_int = 0;
pub const PA_SINK_IDLE: c_int = 1;
pub const PA_SINK_SUSPENDED: c_int = 2;

pub const PA_SUBSCRIPTION_MASK_SINK: u32 = 0x0001;
pub const PA_SUBSCRIPTION_MASK_SOURCE: u32 = 0x0002;
pub const PA_SUBSCRIPTION_MASK_SINK_INPUT: u32 = 0x0004;
pub const PA_SUBSCRIPTION_MASK_SERVER: u32 = 0x0080;
pub const PA_SUBSCRIPTION_MASK_CARD: u32 = 0x0200;

pub const PA_SUBSCRIPTION_EVENT_FACILITY_MASK: u32 = 0x000F;
pub const PA_SUBSCRIPTION_EVENT_SINK: u32 = 0x0000;
pub const PA_SUBSCRIPTION_EVENT_SOURCE: u32 = 0x0001;
pub const PA_SUBSCRIPTION_EVENT_SINK_INPUT: u32 = 0x0002;
pub const PA_SUBSCRIPTION_EVENT_SERVER: u32 = 0x0007;
pub const PA_SUBSCRIPTION_EVENT_CARD: u32 = 0x0009;

/// Convert a PulseAudio linear `pa_volume_t` value to rounded integer percentage (`0..=65535`).
/// Invalid values (`> PA_VOLUME_MAX`, including `PA_VOLUME_INVALID`) return `0`.
pub fn pa_volume_to_percent(vol: u32) -> u16 {
    if vol > PA_VOLUME_MAX {
        return 0;
    }
    let pct = (u64::from(vol) * 100 + u64::from(PA_VOLUME_NORM / 2)) / u64::from(PA_VOLUME_NORM);
    pct.min(u64::from(u16::MAX)) as u16
}

/// Convert an integer percentage (`0..=150` typical) to PulseAudio `pa_volume_t`.
pub fn percent_to_pa_volume(percent: u16) -> u32 {
    let raw = (u64::from(percent) * u64::from(PA_VOLUME_NORM) + 50) / 100;
    raw.min(u64::from(PA_VOLUME_MAX)) as u32
}

/// Compute average channel volume safely without letting invalid `channels` or out-of-range
/// values (`> PA_VOLUME_MAX` / `PA_VOLUME_INVALID`) trigger `libpulse` assertions or `65535%`.
pub fn cvolume_avg_safe(vol: &PaCVolume) -> u32 {
    let ch = usize::from(vol.channels);
    if ch == 0 || ch > PA_CHANNELS_MAX {
        return 0;
    }
    let active = &vol.values[..ch];
    if active.iter().all(|&v| v <= PA_VOLUME_MAX) {
        // SAFETY: `ch` is within `1..=PA_CHANNELS_MAX` and all active channels are `<= PA_VOLUME_MAX`.
        let avg = unsafe { pa_cvolume_avg(vol) };
        if avg <= PA_VOLUME_MAX {
            return avg;
        }
    }
    let mut sum = 0_u64;
    let mut count = 0_u64;
    for &v in active {
        if v <= PA_VOLUME_MAX {
            sum = sum.saturating_add(u64::from(v));
            count += 1;
        }
    }
    sum.checked_div(count)
        .map_or(0, |avg| avg.min(u64::from(PA_VOLUME_MAX)) as u32)
}

#[repr(C)]
pub struct PaThreadedMainloop {
    _private: [u8; 0],
}
#[repr(C)]
pub struct PaMainloopApi {
    _private: [u8; 0],
}
#[repr(C)]
pub struct PaContext {
    _private: [u8; 0],
}
#[repr(C)]
pub struct PaOperation {
    _private: [u8; 0],
}
#[repr(C)]
pub struct PaProplist {
    _private: [u8; 0],
}
#[repr(C)]
pub struct PaFormatInfo {
    _private: [u8; 0],
}
#[repr(C)]
pub struct PaCardProfileInfo {
    _private: [u8; 0],
}
#[repr(C)]
pub struct PaCardPortInfo {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PaSampleSpec {
    pub format: c_int,
    pub rate: u32,
    pub channels: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PaChannelMap {
    pub channels: u8,
    pub map: [c_int; PA_CHANNELS_MAX],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PaCVolume {
    pub channels: u8,
    pub values: [u32; PA_CHANNELS_MAX],
}

#[repr(C)]
pub struct PaSinkPortInfo {
    pub name: *const c_char,
    pub description: *const c_char,
    pub priority: u32,
    pub available: c_int,
    pub availability_group: *const c_char,
    pub port_type: u32,
}

#[repr(C)]
pub struct PaSinkInfo {
    pub name: *const c_char,
    pub index: u32,
    pub description: *const c_char,
    pub sample_spec: PaSampleSpec,
    pub channel_map: PaChannelMap,
    pub owner_module: u32,
    pub volume: PaCVolume,
    pub mute: c_int,
    pub monitor_source: u32,
    pub monitor_source_name: *const c_char,
    pub latency: u64,
    pub driver: *const c_char,
    pub flags: c_int,
    pub proplist: *const PaProplist,
    pub configured_latency: u64,
    pub base_volume: u32,
    pub state: c_int,
    pub n_volume_steps: u32,
    pub card: u32,
    pub n_ports: u32,
    pub ports: *const *const PaSinkPortInfo,
    pub active_port: *const PaSinkPortInfo,
    pub n_formats: u8,
    pub formats: *const *const PaFormatInfo,
}

#[repr(C)]
pub struct PaSourceInfo {
    pub name: *const c_char,
    pub index: u32,
    pub description: *const c_char,
    pub sample_spec: PaSampleSpec,
    pub channel_map: PaChannelMap,
    pub owner_module: u32,
    pub volume: PaCVolume,
    pub mute: c_int,
    pub monitor_of_sink: u32,
    pub monitor_of_sink_name: *const c_char,
    pub latency: u64,
    pub driver: *const c_char,
    pub flags: c_int,
    pub proplist: *const PaProplist,
    pub configured_latency: u64,
    pub base_volume: u32,
    pub state: c_int,
    pub n_volume_steps: u32,
    pub card: u32,
    pub n_ports: u32,
    pub ports: *const *const PaSinkPortInfo,
    pub active_port: *const PaSinkPortInfo,
    pub n_formats: u8,
    pub formats: *const *const PaFormatInfo,
}

#[repr(C)]
pub struct PaServerInfo {
    pub user_name: *const c_char,
    pub host_name: *const c_char,
    pub server_version: *const c_char,
    pub server_name: *const c_char,
    pub sample_spec: PaSampleSpec,
    pub default_sink_name: *const c_char,
    pub default_source_name: *const c_char,
    pub cookie: u32,
    pub channel_map: PaChannelMap,
}

#[repr(C)]
pub struct PaSinkInputInfo {
    pub index: u32,
    pub name: *const c_char,
    pub owner_module: u32,
    pub client: u32,
    pub sink: u32,
    pub sample_spec: PaSampleSpec,
    pub channel_map: PaChannelMap,
    pub volume: PaCVolume,
    pub buffer_usec: u64,
    pub sink_usec: u64,
    pub resample_method: *const c_char,
    pub driver: *const c_char,
    pub mute: c_int,
    pub proplist: *const PaProplist,
    pub corked: c_int,
    pub has_volume: c_int,
    pub volume_writable: c_int,
    pub format: *const PaFormatInfo,
}

#[repr(C)]
pub struct PaCardProfileInfo2 {
    pub name: *const c_char,
    pub description: *const c_char,
    pub n_sinks: u32,
    pub n_sources: u32,
    pub priority: u32,
    pub available: c_int,
}

#[repr(C)]
pub struct PaCardInfo {
    pub index: u32,
    pub name: *const c_char,
    pub owner_module: u32,
    pub driver: *const c_char,
    pub n_profiles: u32,
    pub profiles: *const PaCardProfileInfo,
    pub active_profile: *const PaCardProfileInfo,
    pub proplist: *const PaProplist,
    pub n_ports: u32,
    pub ports: *const *const PaCardPortInfo,
    pub profiles2: *const *const PaCardProfileInfo2,
    pub active_profile2: *const PaCardProfileInfo2,
}

pub type PaContextNotifyCb = extern "C" fn(c: *mut PaContext, userdata: *mut c_void);
pub type PaContextSuccessCb =
    extern "C" fn(c: *mut PaContext, success: c_int, userdata: *mut c_void);
pub type PaContextSubscribeCb =
    extern "C" fn(c: *mut PaContext, t: u32, idx: u32, userdata: *mut c_void);
pub type PaServerInfoCb =
    extern "C" fn(c: *mut PaContext, info: *const PaServerInfo, userdata: *mut c_void);
pub type PaSinkInfoCb =
    extern "C" fn(c: *mut PaContext, info: *const PaSinkInfo, eol: c_int, userdata: *mut c_void);
pub type PaSourceInfoCb =
    extern "C" fn(c: *mut PaContext, info: *const PaSourceInfo, eol: c_int, userdata: *mut c_void);
pub type PaSinkInputInfoCb = extern "C" fn(
    c: *mut PaContext,
    info: *const PaSinkInputInfo,
    eol: c_int,
    userdata: *mut c_void,
);
pub type PaCardInfoCb =
    extern "C" fn(c: *mut PaContext, info: *const PaCardInfo, eol: c_int, userdata: *mut c_void);

// SAFETY: Declarations match `/usr/include/pulse/*.h` ABI for `libpulse.so.0` on x86_64 Linux.
unsafe extern "C" {
    pub fn pa_get_library_version() -> *const c_char;

    pub fn pa_threaded_mainloop_new() -> *mut PaThreadedMainloop;
    pub fn pa_threaded_mainloop_free(m: *mut PaThreadedMainloop);
    pub fn pa_threaded_mainloop_start(m: *mut PaThreadedMainloop) -> c_int;
    pub fn pa_threaded_mainloop_stop(m: *mut PaThreadedMainloop);
    pub fn pa_threaded_mainloop_lock(m: *mut PaThreadedMainloop);
    pub fn pa_threaded_mainloop_unlock(m: *mut PaThreadedMainloop);
    pub fn pa_threaded_mainloop_signal(m: *mut PaThreadedMainloop, wait_for_accept: c_int);
    pub fn pa_threaded_mainloop_get_api(m: *mut PaThreadedMainloop) -> *mut PaMainloopApi;

    pub fn pa_context_new(mainloop: *mut PaMainloopApi, name: *const c_char) -> *mut PaContext;
    pub fn pa_context_unref(c: *mut PaContext);
    pub fn pa_context_set_state_callback(
        c: *mut PaContext,
        cb: Option<PaContextNotifyCb>,
        userdata: *mut c_void,
    );
    pub fn pa_context_get_state(c: *const PaContext) -> c_int;
    pub fn pa_context_connect(
        c: *mut PaContext,
        server: *const c_char,
        flags: c_int,
        api: *const c_void,
    ) -> c_int;
    pub fn pa_context_disconnect(c: *mut PaContext);

    pub fn pa_context_get_server_info(
        c: *mut PaContext,
        cb: PaServerInfoCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_get_sink_info_list(
        c: *mut PaContext,
        cb: PaSinkInfoCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_get_sink_info_by_name(
        c: *mut PaContext,
        name: *const c_char,
        cb: PaSinkInfoCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_get_source_info_list(
        c: *mut PaContext,
        cb: PaSourceInfoCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_get_source_info_by_name(
        c: *mut PaContext,
        name: *const c_char,
        cb: PaSourceInfoCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_get_sink_input_info_list(
        c: *mut PaContext,
        cb: PaSinkInputInfoCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_get_sink_input_info(
        c: *mut PaContext,
        idx: u32,
        cb: PaSinkInputInfoCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_set_sink_volume_by_name(
        c: *mut PaContext,
        name: *const c_char,
        volume: *const PaCVolume,
        cb: PaContextSuccessCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_set_sink_mute_by_name(
        c: *mut PaContext,
        name: *const c_char,
        mute: c_int,
        cb: PaContextSuccessCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_set_source_volume_by_name(
        c: *mut PaContext,
        name: *const c_char,
        volume: *const PaCVolume,
        cb: PaContextSuccessCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_set_source_mute_by_name(
        c: *mut PaContext,
        name: *const c_char,
        mute: c_int,
        cb: PaContextSuccessCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_set_default_sink(
        c: *mut PaContext,
        name: *const c_char,
        cb: PaContextSuccessCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_set_default_source(
        c: *mut PaContext,
        name: *const c_char,
        cb: PaContextSuccessCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_set_sink_input_volume(
        c: *mut PaContext,
        idx: u32,
        volume: *const PaCVolume,
        cb: PaContextSuccessCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_set_sink_input_mute(
        c: *mut PaContext,
        idx: u32,
        mute: c_int,
        cb: PaContextSuccessCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_move_sink_input_by_name(
        c: *mut PaContext,
        idx: u32,
        sink_name: *const c_char,
        cb: PaContextSuccessCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_get_card_info_list(
        c: *mut PaContext,
        cb: PaCardInfoCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_set_card_profile_by_name(
        c: *mut PaContext,
        name: *const c_char,
        profile: *const c_char,
        cb: PaContextSuccessCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;
    pub fn pa_context_set_subscribe_callback(
        c: *mut PaContext,
        cb: Option<PaContextSubscribeCb>,
        userdata: *mut c_void,
    );
    pub fn pa_context_subscribe(
        c: *mut PaContext,
        m: u32,
        cb: PaContextSuccessCb,
        userdata: *mut c_void,
    ) -> *mut PaOperation;

    pub fn pa_operation_unref(o: *mut PaOperation);
    pub fn pa_operation_get_state(o: *const PaOperation) -> c_int;
    pub fn pa_operation_cancel(o: *mut PaOperation);

    pub fn pa_proplist_gets(p: *const PaProplist, key: *const c_char) -> *const c_char;
    pub fn pa_cvolume_set(a: *mut PaCVolume, channels: u32, v: u32) -> *mut PaCVolume;
    pub fn pa_cvolume_avg(a: *const PaCVolume) -> u32;
}
