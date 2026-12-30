//! Network cards for cached Wi-Fi, wired interfaces, DNS and saved profiles.
//! The VPN view reuses the saved-profile controller and its undo record.
//! Modal reviews belong to a mapped visit. Missing services disable only
//! the affected controls, and a preview never sends a network request.

mod helpers;
mod list_builders;
mod prompt;
#[cfg(test)]
mod review_tests;
pub(super) mod saved_profiles;
mod wifi_actions;
mod wifi_card;

#[cfg(test)]
pub(in crate::domains::network_remote) use self::helpers::{
    connection_type_label, dns_preset_button_label, dns_preset_tooltip,
    format_profiles_count_badge, iface_label_prefixes, interface_kind_label, security_badge_str,
};
pub(in crate::domains::network_remote) use self::saved_profiles::build_saved_profiles_card;
pub(in crate::domains::network_remote) use self::wifi_card::build_wifi_and_interfaces_card;
