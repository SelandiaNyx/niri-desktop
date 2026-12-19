//! Native Wayland `greetd` login greeter (`selandia-greeter`) with 100% Selandia Nyx 4K
//! triangular-dithered frosted-glass visual unity, reusing `selandia-lock`'s security hardening,
//! volatile-zeroized password buffer, `libxkbcommon` keyboard state, and `selandia-design`'s
//! 18 WCAG AAA theme presets.

pub mod config;
pub mod ipc;
pub mod power;
pub mod power_badge;
pub mod renderer;
pub mod session;
pub mod wayland_greeter;

pub use config::{
    GreeterConfigOptions, GreeterVisualConfig, SYSTEM_GREETER_CONFIG_DIRS, load_greeter_config,
};
pub use ipc::{
    AuthFlowOutcome, AuthMessageType, ErrorType, GREETD_SOCK_ENV, GreetdClient, GreetdIpcError,
    GreetdRequest, GreetdResponse, MAX_FRAME_BYTES, MAX_PAM_ROUNDS, MockGreetdConfig,
    MockGreetdServer, MockGreetdTranscript, cancel_active_session, drive_challenge_response,
    drive_initial_login, read_wire_message, write_wire_message,
};
pub use power::{PowerAction, PowerError, execute_power_action};
pub use power_badge::{
    BatteryStatus, LOW_BATTERY_THRESHOLD, probe_battery_status, probe_battery_status_in,
};
pub use renderer::{
    GreeterAuthVisualState, GreeterBackdropCache, GreeterFocus, GreeterFrameParams, GreeterHitMap,
    HitRect, HoveredTarget, PamBanner, collect_greeter_copy, compute_error_shake_px,
    paint_greeter_frame, render_greeter_into_shm_buffer, render_greeter_preview_png,
};
pub use session::{
    DEFAULT_GREETER_USER, DesktopSession, LoginUser, SessionKind, SessionParseError,
    WAYLAND_SESSIONS_DIR, X11_SESSIONS_DIR, default_session_index, discover_login_users,
    discover_sessions, discover_sessions_in_dirs, parse_desktop_exec, parse_desktop_file_str,
    parse_login_users_from_passwd, resolve_sessions_with_override,
};
pub use wayland_greeter::{GreeterRunConfig, WaylandGreeterError, run_wayland_greeter};

// Direct public re-exports from `selandia-lock` reused by `selandia-greeter`.
pub use selandia_lock::security::{
    MAX_PASSWORD_BYTES, SecretPasswordBuffer, harden_locker_process, is_process_dumpable,
    volatile_zeroize,
};
pub use selandia_lock::state_loader::ClockSnapshot;
pub use selandia_lock::xkb::{KeyPressAction, XkbKeyboardState};
