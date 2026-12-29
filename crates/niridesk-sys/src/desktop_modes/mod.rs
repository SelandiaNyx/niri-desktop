//! One reviewed scene at a time. The caller supplies only live observations
//! or an explicitly offline scope. Every edit uses the typed owner of that
//! preference. No generic request list, system bus fallback or device I/O.
//! The private v2 journal never interprets legacy snapshots as instructions.

mod journal;
mod local;
mod plan;
mod profiles;
mod transaction;

#[cfg(test)]
mod tests;

pub use plan::ScenePlan;
pub use transaction::{SceneCommand, SceneResult, SceneTransaction};

use niridesk_ipc::{PerformanceReview, SceneAwake, SceneNight};
use ring::rand::{SecureRandom, SystemRandom};
use std::io;

/// Shell-only observation. The session ID prevents transient rail, DND and
/// idle claims surviving a restart. Never store window titles or paths here.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SceneLive {
    // Manual/API changes invalidate just that volatile field, even when
    // the user later toggles back to exactly the scene's projected value.
    pub quiet_generation: u64,
    pub rail_generation: u64,
    pub session: [u8; 32],
    pub quiet: bool,
    pub rail: bool,
    pub telemetry: bool,
    pub night: SceneNight,
    pub awake: Option<SceneAwake>,
    pub performance: Option<PerformanceReview>,
}

pub fn scene_nonce() -> io::Result<[u8; 32]> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("scene ticket unavailable"))?;
    Ok(bytes)
}

fn changed() -> io::Error {
    io::ErrorKind::AlreadyExists.into()
}
