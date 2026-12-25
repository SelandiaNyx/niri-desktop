//! Offline sysadmin & encoding reference tools for `omniray_dev`:
//!
//! Decomposed into cohesive submodules:
//! - `cron`: 5-field Vixie Cron humanizer & 8-year next-fire calculator (century leap-year safe).
//! - `tables`: Bounded HTTP status (RFC 9110/WebDAV/proxy), Linux x86_64 `errno` (with POSIX aliases), and signal lookups.
//! - `unicode_utf8`: Unicode codepoint/scalar inspector (safe labels for Bidi/zero-width chars) and UTF-8 hex encoder.
//! - `ports_and_display`: Common TCP/UDP port reference (IANA bands & keyword search) and display aspect/scaling calculator.
//! - `arch_vercmp`: Pure-Rust exact `libalpm`/Arch `vercmp` comparator (`epoch:pkgver-pkgrel`).
//! - `systemd_tools`: Offline POSIX/`sysexits.h`/signal/systemd exit status lookup and `OnCalendar=` calculator.
//! - `tests` & `tests_v5`: Unit tests covering century leap cron, Bidi labels, `errno` aliases, ports, aspects, `vercmp`, exit codes, and `OnCalendar=`.
//!
//! - **Explicitly does NOT own**: Core crypto/encoding/CIDR tools (`core_tools.rs`) or launcher UI.

mod arch_vercmp;
mod cron;
mod ports_and_display;
mod systemd_tools;
mod tables;
mod unicode_utf8;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_v5;

pub(super) use arch_vercmp::eval_arch_vercmp;
pub(super) use cron::eval_cron;
#[cfg(test)]
pub(super) use cron::eval_cron_at;
pub(super) use ports_and_display::{eval_display_aspect, eval_port_lookup};
pub(super) use systemd_tools::{eval_exit_status, eval_oncalendar};
pub(super) use tables::{eval_http_status, eval_linux_errno, eval_linux_signal};
pub(super) use unicode_utf8::{eval_unicode_char, eval_utf8_bytes};
