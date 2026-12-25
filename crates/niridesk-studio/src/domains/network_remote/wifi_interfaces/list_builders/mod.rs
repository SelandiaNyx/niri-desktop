//! Active interface row builder and Wi-Fi AP list builder for `network_remote::wifi_interfaces`.
//!
//! - **Submodules**:
//!   - `mod.rs`: Thin module facade exporting [`rebuild_interface_list`] and [`rebuild_wifi_list`].
//!   - `helpers.rs`: Display caps, Bidi/control sanitization, icon/band/IPv4 helpers, and localized
//!     error/overflow copy formatters.
//!   - `interface_list.rs`: Active network interface rows with `.nd-user-content` tagging and IPv4
//!     clipboard copy action.
//!   - `wifi_list.rs`: Visible Wi-Fi AP card list, signal/security badges, expandable PSK entry, and
//!     `read_only_mode` gating.
//!   - `wifi_row_actions.rs`: Weak-ref-safe connect/disconnect/PSK click handlers and shared state
//!     refresh hook dispatch.
//!   - `tests.rs`: Focused unit tests for Bidi sanitization, SSID fallback, and single-language copy.
//! - **Does NOT own**: Card `"net-wifi"` shell or DNS presets (`wifi_card/`), top-level radio/scan
//!   controls (`wifi_actions.rs`), saved profiles (`saved_profiles.rs`), or NM D-Bus backends.
//! - **Safety & isolation**: Untrusted SSIDs, interface/connection names, addresses, MACs, and D-Bus
//!   errors are sanitized for display only; raw SSIDs go to `NetworkManagerClient::connect_wifi`,
//!   and raw IPv4 values (CIDR-stripped) go to the clipboard. All renderer callbacks hold only
//!   `NetUiRendererWeakSlot` (`Weak`) references.

mod helpers;
mod interface_list;
mod wifi_list;
mod wifi_row_actions;

#[cfg(test)]
mod tests;

pub(super) use self::interface_list::rebuild_interface_list;
pub(super) use self::wifi_list::rebuild_wifi_list;
