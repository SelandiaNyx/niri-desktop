//! Safe POSIX filesystem, trusted identity lookup, XDG resolution, atomic file writes, and
//! image magic-byte validation primitives shared by all binaries and re-exported as `niridesk_sys::fs_safe`.
//!
//! - **What this module owns**:
//!   - `cpufreq`: read-only policy paths shared by diagnostics and live CPU sampling.
//!   - `probe`: private test bus paths and paired Unix peer credentials, no protocol parsing.
//!   - `runtime_power`: passive sysfs checks shared by device probes and the doctor CLI.
//!   - `identity`: `getpwuid_r`-backed trusted user/home lookup and strict XDG resolution
//!     (never trusting `$USER`/`$LOGNAME` and never falling back to shared `/tmp`).
//!   - `private_dirs`: `0o700` UID-verified directory creation and private runtime/temp fallback.
//!   - `io`: Atomic `O_CREAT | O_EXCL | O_NOFOLLOW` + `sync_all` writes and single-open
//!     `O_NONBLOCK` + `fstat` bounded reads (zero TOCTOU window).
//!   - `magic`: PNG, JPEG, and WebP leading magic-byte header verification.
//!   - `cpuset`: read-only populated cgroup2 inheritance checks.
//! - **Explicitly does NOT touch**: Privilege elevation (`polkit.rs`), Niri IPC, D-Bus, or UI code.
//! - **Safety & fault-isolation invariants**: Rejects non-regular files and symlinks where
//!   configured, bounds `getpwuid_r` buffer growth at 1 MiB, and never silently widens file modes.

pub mod cpufreq;
pub mod cpuset;
mod identity;
mod io;
mod magic;
mod private_dirs;
pub mod probe;
pub mod runtime_power;
pub mod sockets;
pub mod transaction;

pub use identity::{
    TrustedPasswdInfo, current_username_trusted, effective_uid, lookup_effective_user_passwd,
    lookup_user_passwd, real_uid, resolve_home_dir_trusted, resolve_xdg_dir_strict,
};
pub use io::{
    atomic_write_after_check, atomic_write_bytes_strict, read_bytes_bounded_strict,
    read_bytes_with_metadata_bounded_strict, read_exact_file_strict, read_string_bounded_strict,
    read_string_with_metadata_bounded_strict,
};
pub use magic::has_valid_image_magic;
pub use private_dirs::{
    ensure_owned_private_dir, private_runtime_or_temp_dir, resolve_xdg_dir_private_fallback,
};

#[cfg(test)]
mod tests;
