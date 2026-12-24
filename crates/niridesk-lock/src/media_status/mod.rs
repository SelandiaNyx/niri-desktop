//! Hardware battery sysfs aggregator, privacy-safe MPRIS metadata snapshotter,
//! shared media control hit-box geometry, and non-blocking background status worker
//! for `niridesk-lock`.
//!
//! ## Module Map
//! - `battery`: Dynamic `/sys/class/power_supply/*` laptop battery scanning & weighting.
//! - `mpris_snapshot`: Privacy-safe MPRIS metadata (with Unicode Bidi stripping), env toggles,
//!   and shared Cairo hit-box geometry.
//! - `worker`: Off-thread `LockStatusWorker` with `AtomicBool` immediate post-unlock stop.

mod battery;
mod mpris_snapshot;
mod worker;

#[cfg(test)]
mod tests;

pub use battery::{
    BatteryChargeState, BatterySnapshot, probe_system_battery, probe_system_battery_in,
};
pub use mpris_snapshot::{
    ENV_HIDE_MEDIA, HitRect, MAX_MEDIA_SUBTITLE_CHARS, MAX_MEDIA_TITLE_CHARS, MediaControlAction,
    MediaHitTargets, NowPlayingSnapshot, is_media_hidden_from_env, parse_env_bool,
    resolve_hide_media_setting, sanitize_and_truncate,
};
pub use worker::{LockStatusSnapshot, LockStatusWorker};
