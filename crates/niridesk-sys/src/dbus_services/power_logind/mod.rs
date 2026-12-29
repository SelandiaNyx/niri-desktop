//! Pure `zbus` async clients for `PowerProfiles` / `PerfOrchestrator` and `systemd-logind`.
//!
//! - **What this module owns**:
//!   - `power_profiles`: `PowerProfilesClient` (`org.freedesktop.UPower.PowerProfiles` with
//!     `net.hadess.PowerProfiles` fallback).
//!   - `perf_orchestrator`: `PerfTransitionOutcome`, `matches_gaming_window`,
//!     and the 4-stage `PerfOrchestrator` (`Eco`, `Balanced`, `Performance`, `Gaming`).
//!   - `logind`: `InhibitGuard` RAII inhibitor FD wrapper and `LogindManager`
//!     (`org.freedesktop.login1.Manager` / `Session`).
//! - **Explicitly does NOT own**: NetworkManager (`network_manager.rs`), BlueZ (`bluez.rs`),
//!   MPRIS (`mpris_client.rs`), Polkit agent registration (`polkit_agent/`), or PipeWire CLI
//!   internals (`crate::audio`).
//! - **Degradation invariant**: Missing optional system daemons surface typed `DbusServiceError`
//!   values; `PerfOrchestrator` does not claim a live power change when its owner is absent.

mod logind;
mod perf_orchestrator;
mod power_profiles;

#[cfg(test)]
mod tests;

pub use logind::{InhibitGuard, LogindManager};
pub(crate) use perf_orchestrator::PerformanceDocument;
pub use perf_orchestrator::{
    PerformanceWallpaper,
    PerfOrchestrator, PerfTransitionOutcome, matches_gaming_window,
};
pub use power_profiles::PowerProfilesClient;
