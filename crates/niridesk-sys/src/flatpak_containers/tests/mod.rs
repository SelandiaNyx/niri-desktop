//! Unit tests for `flatpak_containers` covering validators, Flatpak, Docker/Podman, and Waydroid.
//!
//! - **Owns**: Test module layout and shared temp-directory helper for `flatpak_containers`.
//! - **Does NOT own**: Live daemon mutations or host Flatpak/container state.
//! - **Safety boundary**: Zero host mutations; temp directories are cleaned up at the end of each test.

use std::env;
use std::fs;
use std::path::PathBuf;

use crate::system_ops::current_unix_ms;

mod containers_and_waydroid;
mod flatpak_overrides;

fn make_temp_dir(prefix: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "{prefix}-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}
