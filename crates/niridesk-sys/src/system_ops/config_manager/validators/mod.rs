//! Pure-Rust LCS unified diff generator and strict syntax validators for `config_manager`.
//!
//! - **What this facade owns**: Thin re-exports uniting `diff` (unified diff), `structured`
//!   (JSONC, PipeWire SPA-JSON, strict TOML & INI), and `env_and_kernel` (staged Polkit guard,
//!   `environment.d` drop-ins, `modules-load.d`, and `modprobe.d`).
//! - **Explicitly does NOT touch**: Disk writes, Polkit staging (`backups.rs`), or catalog entries (`catalog.rs`).
//! - **Safety invariants**: Rejects NUL bytes, oversized payloads, owner/mode mismatches on staged
//!   Polkit files, unescaped interior quotes, and protected kernel modules.

mod diff;
mod env_and_kernel;
mod structured;

#[cfg(test)]
mod tests;

pub use diff::generate_unified_diff;
pub(crate) use env_and_kernel::{
    validate_proxy_env_dropin_text, validate_staged_polkit_file, validate_user_env_dropin_text,
};
pub(super) use env_and_kernel::{validate_modprobe_blacklist_text, validate_modules_load_text};
pub(crate) use structured::{validate_ini_or_conf_text, validate_jsonc_text};
pub(super) use structured::{validate_spa_json_text, validate_toml_or_ini};
