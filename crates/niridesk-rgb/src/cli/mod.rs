//! Pure-Rust zero-dependency CLI facade for `niridesk-rgb`.
//!
//! - **What this module owns**: Thin re-export surface joining typed CLI command models
//!   (`types`), argument parsing (`parse`), command execution & human formatting (`execute`),
//!   and the zero-write headless self-test suite (`self_test`).
//! - **Does NOT own**: Low-level `hidraw` transport, protocol framing, or sysfs probing
//!   (those live in sibling modules `hidraw`, `ene_argb`, `razer`, `descriptor`, and `probe`).
//! - **Safety boundaries**: All mutating hardware commands support `--dry-run`; `self_test`
//!   never writes a single byte to live `/dev/hidraw*` nodes.

mod execute;
mod parse;
mod sanitize;
mod self_test;
mod types;

pub use execute::execute_cli;
pub use parse::parse_cli;
pub use self_test::run_self_test;
pub use types::{
    CliCommand, DesktopModeOutput, HELP_TEXT, MouseWriteOutput, SelfTestCheck, SelfTestReport,
    ThemeSyncOutput,
};
