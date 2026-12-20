//! Production native `ext-session-lock-v1` + Linux-PAM (`libpam.so`) + `libxkbcommon` +
//! Cairo/Pango 4K fractional-scale-aware Wayland session locker (`niridesk-lock`).

pub mod media_status;
pub mod renderer;
pub mod security;
pub mod state_loader;
pub mod wayland_locker;
pub mod xkb;

use niridesk_sys::pam_strerror;
use niridesk_wayland::Proxy;
use niridesk_wayland::official::ext_session_lock_v1::ext_session_lock_manager_v1::ExtSessionLockManagerV1;

pub use media_status::{
    BatteryChargeState, BatterySnapshot, ENV_HIDE_MEDIA, HitRect, LockStatusSnapshot,
    LockStatusWorker, MediaControlAction, MediaHitTargets, NowPlayingSnapshot,
    is_media_hidden_from_env, probe_system_battery, probe_system_battery_in,
    resolve_hide_media_setting, sanitize_and_truncate,
};
pub use renderer::{
    AuthVisualState, BackdropCache, LockFrameExtras, LockFrameParams, RenderError,
    collect_lockscreen_copy, paint_lockscreen_frame, paint_lockscreen_frame_full,
    render_into_shm_buffer, render_into_shm_buffer_full, render_offscreen_preview_png,
};
pub use security::{
    LockAuthError, MAX_PASSWORD_BYTES, PAM_SERVICE_CANDIDATES, SecretPasswordBuffer,
    authenticate_current_user, candidate_pam_services, current_unix_username,
    harden_locker_process, is_process_dumpable, resolve_pam_service, volatile_zeroize,
};
pub use state_loader::{
    ClockSnapshot, LockVisualConfig, load_visual_config, load_visual_config_from_dir,
    load_visual_config_from_dir_with_corner_profile, load_visual_config_with_locale,
    load_visual_config_with_overrides,
};
pub use wayland_locker::{
    SessionLockError, run_wayland_session_locker, run_wayland_session_locker_with_locale,
};
pub use xkb::{KeyPressAction, XkbKeyboardState};

/// Verified toolkit & protocol re-exports for workspace integration.
pub mod deps {
    pub use {
        cairo, gdk_pixbuf, glib, pango, niridesk_design, niridesk_ipc, tokio, wayland_client,
        wayland_protocols,
    };
}

/// Return the exact Wayland global name used to lock the session (`"ext_session_lock_manager_v1"`).
pub fn session_lock_protocol_name() -> &'static str {
    ExtSessionLockManagerV1::interface().name
}

/// Verify `libpam` linkage from `niridesk-lock`.
pub fn pam_ready_banner() -> String {
    pam_strerror(niridesk_sys::pam::PAM_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_lock_protocol_username_and_pam_service() {
        assert_eq!(session_lock_protocol_name(), "ext_session_lock_manager_v1");
        let user = current_unix_username().expect("must resolve current uid username");
        assert!(!user.is_empty());

        let service = resolve_pam_service();
        assert!(PAM_SERVICE_CANDIDATES.contains(&service));
        assert!(pam_ready_banner().to_ascii_lowercase().contains("success"));
    }
}
