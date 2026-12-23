//! Integration and unit test suite facade extracted from `crates/niridesk-ctl/src/lib.rs`.
//!
//! - **Owns**: Test submodule declarations for CLI parsing, actions/locale, monkey/RPC, and v0.2.0
//!   IPC/command coverage.
//! - **Does NOT own**: Production CLI code (`actions.rs`, `cli/`, `doctor/`, `monkey/`).
//! - **Safety boundary**: Isolated mock harnesses and temp directories only.

mod actions_and_locale;
mod cli_parsing;
mod ipc_and_v020;
mod monkey_and_rpc;
