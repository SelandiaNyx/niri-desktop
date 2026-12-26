//! Strict CLI argument parser for `niridesk-ctl` (`0`-dependency, no clap bloat).
//!
//! Thin facade coordinating `types`, `parse_core`, `parse_osd_theme`, `parse_monkey`,
//! `parse_cast_workspace`, `parse_hw_media`, `parse_misc_tools`, `parse_subcommand`, and `help`.
//! Does NOT execute Unix socket RPCs or spawn subprocesses.

mod help;
mod parse_cast_workspace;
mod parse_core;
mod parse_hw_media;
mod parse_misc_tools;
mod parse_monkey;
mod parse_osd_theme;
mod parse_subcommand;
mod types;

pub use help::{HELP_TEXT, HELP_TEXT_ZH, help_text_for_locale};
pub use parse_core::{parse_cli, parse_cli_request, resolve_studio_tab_alias};
pub use types::{
    CliCommand, CliInvocation, CliParseError, ColorFormat, DoctorCliArgs, LaunchCategory,
    MonkeyCliArgs, OutputFormat,
};
pub(crate) use types::{is_bidi_format_char, sanitize_terminal_text};
