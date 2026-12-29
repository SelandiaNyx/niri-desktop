//! Universal `x86_64` Arch Linux system identity probing, RFC-1123 hostname / NTP sync
//! controls, and validated custom Niri keybind management inside `conf/custom-binds.kdl`
//! (with seamless legacy read/migration from `conf/local.kdl`).
//!
//! Designed to work across all Arch Linux derivatives (Arch, EndeavourOS, CachyOS, Garuda,
//! Manjaro) and hardware setups with graceful fallback when optional system services
//! (`systemd-timedated`, `systemd-hostnamed`, `niri`) are unavailable.
//!
//! Submodules:
//! - [`identity_probe`]: OS/locale/kernel probing, `timedate1` NTP queries, and RFC-1123
//!   `hostname1`/`timedate1` mutation helpers.
//! - [`keybinds_codec`]: Strict chord/argv validation, marker-block KDL parser/renderer,
//!   and legacy `conf/local.kdl` read fallback.
//! - [`keybinds_save`]: `0o700` staging, `niri validate` preflight, atomic writes, and
//!   legacy block stripping transaction.

mod identity_probe;
pub(crate) mod timedated;
pub use timedated::request_ntp_status;
mod keybinds_codec;
mod keybinds_save;

#[cfg(test)]
mod tests;

pub use identity_probe::{
    SystemIdentityInfo, build_set_hostname_invocation, build_set_ntp_invocation,
    parse_locale_conf, parse_os_release_pretty_name, parse_timedatectl_show_ntp,
    probe_system_identity, set_ntp_sync, set_system_hostname, validate_rfc1123_hostname,
};
pub use keybinds_codec::{
    CUSTOM_BINDS_BEGIN_MARKER, CUSTOM_BINDS_END_MARKER, CustomKeybindEntry, load_custom_keybinds,
    parse_custom_keybinds_from_local_kdl, split_command_args, upsert_custom_keybinds_in_local_kdl,
    validate_custom_keybind_chord,
};
pub use keybinds_save::save_custom_keybinds_validated;
