//! Offline sysadmin & encoding reference tools for `omniray_dev`:
//!
//! Decomposed into cohesive submodules:
//! - `cron`: 5-field Vixie Cron humanizer & 8-year next-fire calculator (century leap-year safe).
//! - `tables`: Bounded HTTP status (RFC 9110/WebDAV/proxy), Linux x86_64 `errno` (with POSIX aliases), and signal lookups.
//! - `unicode_utf8`: Unicode codepoint/scalar inspector (safe labels for Bidi/zero-width chars) and UTF-8 hex encoder.
//! - `ports_and_display`: Common TCP/UDP port reference (IANA bands & keyword search) and display aspect/scaling calculator.
//! - `tests`: Century non-leap cron, oversized input, Bidi label, `errno` alias, port, and aspect unit tests.
//!
//! - **Explicitly does NOT own**: Core crypto/encoding/CIDR tools (`core_tools.rs`) or launcher UI.

mod cron;
mod ports_and_display;
mod tables;
mod unicode_utf8;

#[cfg(test)]
mod tests;

pub(super) use cron::eval_cron;
#[cfg(test)]
pub(super) use cron::eval_cron_at;
pub(super) use ports_and_display::{eval_display_aspect, eval_port_lookup};
pub(super) use tables::{eval_http_status, eval_linux_errno, eval_linux_signal};
pub(super) use unicode_utf8::{eval_unicode_char, eval_utf8_bytes};
