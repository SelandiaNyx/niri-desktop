//! Unit tests for `flatpak_containers` covering validators, Flatpak, Docker/Podman, and Waydroid.
//!
//! - **Owns**: Test module layout for `flatpak_containers`.
//! - **Does NOT own**: Live daemon mutations or host Flatpak/container state.
//! - **Safety boundary**: Zero host mutations; temp directories are cleaned up at the end of each test.

mod containers_and_waydroid;
mod flatpak_overrides;
