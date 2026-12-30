//! Bounded Niri preview and compensation. The compositor acknowledges an
//! output request before its idle handler applies it. Require stable readback
//! before starting the countdown. Errors during recovery must never prevent
//! the remaining connected outputs from getting their own inverse commands.

use std::time::Duration;

use tokio::time::{Instant, sleep, timeout, timeout_at};

use super::model::{Checked, DisplayError as Error};
use super::plan::{Outputs, Plan, Targets};
use super::recovery::Recovery;
use crate::niri::{NiriClient, NiriOutputAction};

const CALL: Duration = Duration::from_millis(800);
const APPLY_WINDOW: Duration = Duration::from_secs(5);
const SETTLE: Duration = Duration::from_millis(1200);
const RECOVERY: Duration = Duration::from_secs(6);

pub(super) async fn outputs(client: &NiriClient) -> Checked<Outputs> {
    timeout(CALL, client.outputs())
        .await
        .map_err(|_| Error::Unavailable)?
        .map_err(|_| Error::Unavailable)
}

/// A dropped read-only snapshot must not strand all otherwise reachable
/// displays. Retry a read once under the shared recovery deadline. Never
/// resend a write after an ambiguous acknowledgment.
async fn recovery_outputs(client: &NiriClient) -> Checked<Outputs> {
    if let Ok(frame) = outputs(client).await {
        return Ok(frame);
    }
    sleep(Duration::from_millis(40)).await;
    outputs(client).await
}

async fn set(client: &NiriClient, name: &str, action: &NiriOutputAction) -> Checked<()> {
    timeout(CALL, client.output_action(name, action.clone()))
        .await
        .map_err(|_| Error::Unavailable)?
        .map(|_| ())
        .map_err(|_| Error::Rejected)
}

pub(super) struct Live<'a> {
    pub plan: &'a Plan,
    pub client: &'a NiriClient,
    pub attempted: usize,
}

impl Live<'_> {
    pub async fn apply(&mut self) -> Checked<Outputs> {
        let deadline = Instant::now() + APPLY_WINDOW;
        timeout_at(deadline, async {
            let fresh = outputs(self.client).await?;
            if !self.plan.matches(&fresh, &self.plan.before) {
                return Err(Error::Changed);
            }
            for (idx, step) in self.plan.steps.iter().enumerate() {
                if idx != 0 && !self.plan.topology_matches(&outputs(self.client).await?) {
                    return Err(Error::Changed);
                }
                // Even a lost acknowledgement may mean a write reached Niri.
                // Enroll in rollback before awaiting any part of the operation.
                self.attempted = idx + 1;
                set(self.client, &step.name, &step.apply).await?;
            }
            self.verify(&self.plan.after).await
        })
        .await
        .map_err(|_| Error::Unverified)?
    }

    pub async fn verify(&self, target: &Targets) -> Checked<Outputs> {
        timeout(SETTLE, async {
            let mut matched = false;
            loop {
                let now = outputs(self.client).await?;
                if !self.plan.topology_matches(&now) {
                    return Err(Error::Changed);
                }
                if self.plan.matches(&now, target) {
                    if matched {
                        return Ok(now);
                    }
                    matched = true;
                } else {
                    matched = false;
                }
                sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .map_err(|_| Error::Unverified)?
    }

    pub async fn restore(&self, in_trial: bool) -> Checked<()> {
        if self.attempted == 0 {
            return Ok(());
        }
        match timeout(RECOVERY, self.restore_connected(in_trial)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(Error::ExternalLayout)) => Err(Error::ExternalLayout),
            _ => Err(Error::RecoveryIncomplete),
        }
    }

    async fn restore_connected(&self, in_trial: bool) -> Checked<()> {
        let mut incomplete = false;
        let settled = if in_trial {
            Some(recovery_outputs(self.client).await?)
        } else {
            None
        };
        let mut recovery = Recovery::start(self.plan, settled.as_ref());
        for step in self.plan.steps.iter().take(self.attempted).rev() {
            let Ok(now) = recovery_outputs(self.client).await else {
                incomplete = true;
                continue;
            };
            match recovery.send_inverse(step, &now) {
                Some(true) => {}
                Some(false) => continue,
                None => {
                    incomplete = true;
                    continue;
                }
            }
            if set(self.client, &step.name, &step.restore).await.is_err() {
                incomplete = true;
            }
        }
        // Niri recalculates automatic placement when the geometry changes.
        // A positional command for a neighbour would turn its automatic
        // placement into an explicit override, or erase a late manual drag.
        // Only undo position commands we actually issued. An unexplained
        // layout after settling warrants a warning, never a second write.
        sleep(Duration::from_millis(100)).await;
        self.verify(&recovery.targets).await?;
        if incomplete {
            Err(Error::RecoveryIncomplete)
        } else if recovery.external {
            Err(Error::ExternalLayout)
        } else {
            Ok(())
        }
    }
}
