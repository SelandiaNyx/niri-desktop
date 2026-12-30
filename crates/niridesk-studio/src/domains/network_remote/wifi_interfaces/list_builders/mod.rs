//! Shared interface rows and lazy Wi-Fi rendering. Per-radio click
//! handlers capture an opaque target. Secrets exist only inside the
//! dedicated first-connection dialog and its single-use request.

mod helpers;
mod interface_list;
mod wifi_list;
mod wifi_row_actions;

#[cfg(test)]
mod tests;

pub(super) use self::helpers::{WifiErrorKind, format_wifi_error};
pub(super) use self::interface_list::rebuild_interface_list;
pub(super) use self::wifi_list::rebuild_wifi_list;
pub(super) use self::wifi_row_actions::present_review;
