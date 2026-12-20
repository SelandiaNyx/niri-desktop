//! Pure-Rust Wayland client, extension protocol bindings, and zero-helper native desktop engines
//! for Selandia Nyx:
//! - [`clipboard`]: Native `ext-data-control-v1` / `zwlr-data-control-v1` clipboard watcher & publisher
//! - [`virtual_input`]: Native `zwp-virtual-keyboard-v1` auto-paste injector & `zwlr-virtual-pointer-v1` driver
//! - [`idle_and_effects`]: Native `ext-idle-notify-v1` v2 watcher, `zwp-idle-inhibit-v1` handle,
//!   `zwlr-gamma-control-v1` Kelvin Night Light controller, and `ext-background-effect-v1` blur helper.
//! - [`screencopy`]: Native `zwlr_screencopy_manager_v1` + `zxdg_output_manager_v1` `memfd` + `wl_shm`
//!   screen capture engine (replaces `grim`).
//! - [`dmabuf_device`]: `D3cold`-safe DMA-BUF `dev_t` decoder and DRM render-node resolver.
//!
//! All protocol bindings are compiled from embedded XML inside `wayland-protocols`,
//! `wayland-protocols-wlr`, and `wayland-protocols-misc` without requiring
//! `/usr/share/wayland-protocols/*.xml` on disk.

pub use wayland_client;
pub use wayland_client::Proxy;

pub mod clipboard;
pub mod dmabuf_device;
pub mod idle_and_effects;
pub mod screencopy;
pub mod virtual_input;

pub use clipboard::{
    ClipboardContentKind, ClipboardDaemonHandle, ClipboardEngine, ClipboardError, ClipboardEvent,
    DataControlProtocol, MAX_CLIPBOARD_BYTES, PASSWORD_MANAGER_HINT_MIME, is_secret_selection,
    select_preferred_mime,
};
pub use dmabuf_device::{
    DrmRenderNodeInfo, decode_dmabuf_dev_t, encode_dev_t_le, parse_open_drm_render_fds,
    resolve_render_node_for_dev_t, resolve_render_node_in_dir,
};
pub use idle_and_effects::{
    BlurRegionRect, EffectsError, GammaRampTable, IdleEvent, IdlePowerSchedule, IdleStage,
    IdleTimeoutConfig, IdleWatcher, IdleWatcherHandle, MIN_NIGHT_LIGHT_KELVIN,
    NEUTRAL_DAYLIGHT_KELVIN, NightLightController, SurfaceBlurEffect, SurfaceIdleInhibitor,
    compute_kelvin_gamma_ramps, kelvin_to_srgb_multipliers, probe_compositor_blur_support,
};
pub use screencopy::{
    CaptureRegion, CapturedFrame, MAX_SCREENCOPY_BYTES, OutputInfo, OutputTransform,
    ScreencopyClient, ScreencopyError, ShmPixelFormat, apply_output_transform_rgba,
    cairo_argb32_to_rgba, convert_shm_to_bgra, convert_shm_to_rgba, crop_rgba,
    logical_rect_to_physical_crop, rgba_to_bgra, rgba_to_cairo_argb32,
};
pub use virtual_input::{
    PasteChord, ScrollAxis, TERMINAL_APP_IDS, VirtualInputError, VirtualKeyboard, VirtualPointer,
    is_terminal_app_id, paste_chord_for_app,
};

/// Official stable, staging & unstable Wayland protocols (`ext-session-lock-v1`, `ext-idle-notify-v1`,
/// `ext-data-control-v1`, `ext-foreign-toplevel-list-v1`, `ext-workspace-v1`, `ext-background-effect-v1`,
/// `idle-inhibit`, `fractional-scale`, `linux-dmabuf-v1`, `presentation-time`, `viewporter`, `xdg-output`).
pub mod official {
    pub use wayland_protocols::ext::background_effect::v1::client as ext_background_effect_v1;
    pub use wayland_protocols::ext::data_control::v1::client as ext_data_control_v1;
    pub use wayland_protocols::ext::foreign_toplevel_list::v1::client as ext_foreign_toplevel_list_v1;
    pub use wayland_protocols::ext::idle_notify::v1::client as ext_idle_notify_v1;
    pub use wayland_protocols::ext::session_lock::v1::client as ext_session_lock_v1;
    pub use wayland_protocols::ext::workspace::v1::client as ext_workspace_v1;
    pub use wayland_protocols::wp::fractional_scale::v1::client as wp_fractional_scale_v1;
    pub use wayland_protocols::wp::idle_inhibit::zv1::client as zwp_idle_inhibit_v1;
    pub use wayland_protocols::wp::linux_dmabuf::zv1::client as zwp_linux_dmabuf_v1;
    pub use wayland_protocols::wp::presentation_time::client as wp_presentation;
    pub use wayland_protocols::wp::viewporter::client as wp_viewporter;
    pub use wayland_protocols::xdg::xdg_output::zv1::client as zxdg_output_v1;
}

/// wlroots Wayland protocols (`zwlr_layer_shell_v1`, `zwlr_data_control_manager_v1`,
/// `zwlr_screencopy_manager_v1`, `zwlr_foreign_toplevel_manager_v1`, `zwlr_output_manager_v1`,
/// `zwlr_output_power_manager_v1`, `zwlr_gamma_control_manager_v1`, `zwlr_virtual_pointer_manager_v1`).
pub mod wlr {
    pub use wayland_protocols_wlr::data_control::v1::client as zwlr_data_control_v1;
    pub use wayland_protocols_wlr::foreign_toplevel::v1::client as zwlr_foreign_toplevel_v1;
    pub use wayland_protocols_wlr::gamma_control::v1::client as zwlr_gamma_control_v1;
    pub use wayland_protocols_wlr::layer_shell::v1::client as zwlr_layer_shell_v1;
    pub use wayland_protocols_wlr::output_management::v1::client as zwlr_output_management_v1;
    pub use wayland_protocols_wlr::output_power_management::v1::client as zwlr_output_power_v1;
    pub use wayland_protocols_wlr::screencopy::v1::client as zwlr_screencopy_v1;
    pub use wayland_protocols_wlr::virtual_pointer::v1::client as zwlr_virtual_pointer_v1;
}

/// Miscellaneous Wayland protocols (`zwp_virtual_keyboard_v1`, `gtk_primary_selection`).
pub mod misc {
    pub use wayland_protocols_misc::gtk_primary_selection::client as gtk_primary_selection;
    pub use wayland_protocols_misc::zwp_virtual_keyboard_v1::client as zwp_virtual_keyboard_v1;
}

/// Canonical Wayland global interface names required across the desktop suite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolDescriptor {
    pub interface_name: &'static str,
    pub max_known_version: u32,
}

/// Return verified compile-time descriptors for all Wayland protocol managers used by Selandia Nyx.
pub fn supported_protocol_descriptors() -> [ProtocolDescriptor; 15] {
    use wayland_client::Proxy;

    [
        ProtocolDescriptor {
            interface_name: wlr::zwlr_layer_shell_v1::zwlr_layer_shell_v1::ZwlrLayerShellV1::interface().name,
            max_known_version: wlr::zwlr_layer_shell_v1::zwlr_layer_shell_v1::ZwlrLayerShellV1::interface().version,
        },
        ProtocolDescriptor {
            interface_name: official::ext_session_lock_v1::ext_session_lock_manager_v1::ExtSessionLockManagerV1::interface().name,
            max_known_version: official::ext_session_lock_v1::ext_session_lock_manager_v1::ExtSessionLockManagerV1::interface().version,
        },
        ProtocolDescriptor {
            interface_name: official::ext_idle_notify_v1::ext_idle_notifier_v1::ExtIdleNotifierV1::interface().name,
            max_known_version: official::ext_idle_notify_v1::ext_idle_notifier_v1::ExtIdleNotifierV1::interface().version,
        },
        ProtocolDescriptor {
            interface_name: official::zwp_idle_inhibit_v1::zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1::interface().name,
            max_known_version: official::zwp_idle_inhibit_v1::zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1::interface().version,
        },
        ProtocolDescriptor {
            interface_name: official::ext_data_control_v1::ext_data_control_manager_v1::ExtDataControlManagerV1::interface().name,
            max_known_version: official::ext_data_control_v1::ext_data_control_manager_v1::ExtDataControlManagerV1::interface().version,
        },
        ProtocolDescriptor {
            interface_name: wlr::zwlr_data_control_v1::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1::interface().name,
            max_known_version: wlr::zwlr_data_control_v1::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1::interface().version,
        },
        ProtocolDescriptor {
            interface_name: wlr::zwlr_screencopy_v1::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1::interface().name,
            max_known_version: wlr::zwlr_screencopy_v1::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1::interface().version,
        },
        ProtocolDescriptor {
            interface_name: misc::zwp_virtual_keyboard_v1::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1::interface().name,
            max_known_version: misc::zwp_virtual_keyboard_v1::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1::interface().version,
        },
        ProtocolDescriptor {
            interface_name: wlr::zwlr_virtual_pointer_v1::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1::interface().name,
            max_known_version: wlr::zwlr_virtual_pointer_v1::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1::interface().version,
        },
        ProtocolDescriptor {
            interface_name: wlr::zwlr_gamma_control_v1::zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1::interface().name,
            max_known_version: wlr::zwlr_gamma_control_v1::zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1::interface().version,
        },
        ProtocolDescriptor {
            interface_name: official::ext_background_effect_v1::ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1::interface().name,
            max_known_version: official::ext_background_effect_v1::ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1::interface().version,
        },
        ProtocolDescriptor {
            interface_name: official::wp_fractional_scale_v1::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1::interface().name,
            max_known_version: official::wp_fractional_scale_v1::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1::interface().version,
        },
        ProtocolDescriptor {
            interface_name: official::wp_viewporter::wp_viewporter::WpViewporter::interface().name,
            max_known_version: official::wp_viewporter::wp_viewporter::WpViewporter::interface().version,
        },
        ProtocolDescriptor {
            interface_name: official::zwp_linux_dmabuf_v1::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1::interface().name,
            max_known_version: official::zwp_linux_dmabuf_v1::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1::interface().version,
        },
        ProtocolDescriptor {
            interface_name: official::wp_presentation::wp_presentation::WpPresentation::interface().name,
            max_known_version: official::wp_presentation::wp_presentation::WpPresentation::interface().version,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_rust_wayland_protocol_interfaces_match_wire_names() {
        let descriptors = supported_protocol_descriptors();
        let names: Vec<&str> = descriptors.iter().map(|d| d.interface_name).collect();
        assert!(names.contains(&"zwlr_layer_shell_v1"));
        assert!(names.contains(&"ext_session_lock_manager_v1"));
        assert!(names.contains(&"ext_idle_notifier_v1"));
        assert!(names.contains(&"zwp_idle_inhibit_manager_v1"));
        assert!(names.contains(&"ext_data_control_manager_v1"));
        assert!(names.contains(&"zwlr_data_control_manager_v1"));
        assert!(names.contains(&"zwlr_screencopy_manager_v1"));
        assert!(names.contains(&"zwp_virtual_keyboard_manager_v1"));
        assert!(names.contains(&"zwlr_virtual_pointer_manager_v1"));
        assert!(names.contains(&"zwlr_gamma_control_manager_v1"));
        assert!(names.contains(&"ext_background_effect_manager_v1"));
        assert!(names.contains(&"wp_fractional_scale_manager_v1"));
        assert!(names.contains(&"wp_viewporter"));
        assert!(names.contains(&"zwp_linux_dmabuf_v1"));
        assert!(names.contains(&"wp_presentation"));
        assert_eq!(descriptors.len(), 15);
        for d in descriptors {
            assert!(d.max_known_version >= 1);
        }
    }
}
