//! Exact package configuration policies shared by Studio and niridesk-admin.
//! The helper takes a target ID and reviewed bytes, never a filename, a
//! command, or a repository supplied by the caller. Unknown includes, mixed
//! directives and nonpublic files are preview-only.

mod binding;
mod mirrors;
pub mod options;
mod source;

pub use crate::privacy::has_private_package_fields as has_private_fields;
pub use binding::{PackageSource, PrivateFields, SourceIssue, public_stamp, read_public};
pub use mirrors::{Layout, Server, validate_change};
pub use source::repositories;

pub const MIRROR_PATH: &str = "/etc/pacman.d/mirrorlist";
pub const CONFIG_PATH: &str = "/etc/pacman.conf";
pub const MAX_BYTES: usize = 512 * 1024;
pub const MAX_ROWS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorIssue {
    Missing,
    UnsafeFile,
    UnsupportedConfig,
    NotIncluded,
    UnsupportedList,
    NoActiveHttps,
}

fn checked_line(line: &str) -> bool {
    line.len()<=4096 && line.chars().all(|c|
        c=='\t'|| (!c.is_control() && !matches!(c,
            '\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{2069}'|'\u{feff}')))
}

#[cfg(test)]
mod tests;
