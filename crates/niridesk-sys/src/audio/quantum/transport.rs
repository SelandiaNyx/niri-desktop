//! Only an explicitly selected clock operation may query or set a value.
//! Commands use the reviewed socket, a fixed metadata object and a fixed
//! property name. Do not return raw server messages or configuration text.

use super::{ClockIssue, PipeWireServer, Reading};
use crate::polkit::run_command_output_bounded_async;
use ClockIssue::*;
use std::time::Duration;

const MAX: usize = 128 * 1024;

pub(super) trait ClockServer: Clone + Eq {
    async fn read(&self) -> Result<Reading, ClockIssue>;
    async fn set(&self, force: Option<u32>) -> Result<(), ClockIssue>;
}

impl PipeWireServer {
    async fn run(&self, args: &[&str]) -> Result<String, ClockIssue> {
        let mut cmd = self.metadata().await.map_err(|_| Changed)?;
        cmd.args(["-n", "settings", "0"]).args(args);
        let res =
            run_command_output_bounded_async(cmd, Duration::from_secs(4), MAX, "PipeWire clock")
                .await
                .map_err(|_| Unavailable)?;
        if !res.status.success() {
            return Err(Unavailable);
        }
        if res.stdout.len() >= MAX {
            return Err(Invalid);
        }
        if &Self::current().await.map_err(|_| Changed)? != self {
            return Err(Changed);
        }
        String::from_utf8(res.stdout).map_err(|_| Invalid)
    }
}
impl ClockServer for PipeWireServer {
    async fn read(&self) -> Result<Reading, ClockIssue> {
        Reading::parse(&self.run(&[]).await?)
    }
    async fn set(&self, force: Option<u32>) -> Result<(), ClockIssue> {
        self.run(&["clock.force-quantum", &force.unwrap_or(0).to_string()])
            .await?;
        Ok(())
    }
}
