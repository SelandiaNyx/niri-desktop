//! Universal `x86_64` Arch Linux Input Hardware Inspector, Fcitx5 Live Diagnostics & Safe Restart,
//! and Extended XDG MIME Default Applications (`input_devices`).
//!
//! - **What this module owns**: Thin re-export facade joining:
//!   1. `proc_input`: zero-subprocess `/proc/bus/input/devices` parser & classifier.
//!   2. `fcitx5`: live `Fcitx5` diagnostics, `/proc` PID probe, safe detached restart & config launcher.
//!   3. `mime_roles`: extended XDG MIME default application categories (`xdg-mime` query/set).
//! - **Explicitly does NOT touch**: Never alters `system_ops::kdl_and_prefs::DefaultAppRole`,
//!   never writes `/etc`, never executes `pkexec`, never renders GTK UI, and never runs mutating
//!   commands inside unit tests or read-only probes.
//! - **Fault-isolation & safety boundaries**: Bounded reads (`1 MiB` procfs, `256 KiB` text files),
//!   validated `.desktop` IDs, timed subprocesses, and graceful degradation when optional tools
//!   are absent.

mod fcitx5;
mod mime_roles;
mod proc_input;
#[cfg(test)]
mod tests;

/// Match the canonical 17 invisible Unicode Bidi/ZWSP/BOM format characters.
pub(super) const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip control and canonical 17 Bidi/ZWSP/BOM chars, capped safely at a UTF-8 char boundary.
pub(super) fn strip_bidi_and_control_capped(raw: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    for c in raw.chars() {
        if c.is_control() || is_bidi_format_char(c) {
            continue;
        }
        if out.len() + c.len_utf8() > max_bytes {
            break;
        }
        out.push(c);
    }
    out.trim().to_string()
}

pub use fcitx5::{
    Fcitx5Diagnostics, Fcitx5GroupInfo, Fcitx5InputMethodItem, Fcitx5ProfileSummary,
    default_fcitx5_profile_path, open_fcitx5_config, parse_fcitx5_profile,
    probe_fcitx5_diagnostics, probe_fcitx5_diagnostics_in, probe_fcitx5_pid_in,
    resolve_fcitx5_configtool_binary, restart_fcitx5,
};
pub use mime_roles::{
    ExtendedMimeRole, build_xdg_mime_set_args, categories_match_extended_role,
    collect_extended_role_candidate_ids, desktop_entry_supports_extended_role,
    parse_desktop_mime_types, query_extended_default_apps, set_extended_default_app,
    validate_desktop_entry_id,
};
pub use proc_input::{
    InputBusType, InputDeviceCategory, InputDeviceInfo, parse_proc_bus_input_devices,
    probe_input_devices, probe_input_devices_from,
};
