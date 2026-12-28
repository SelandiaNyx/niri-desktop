//! Bounded Niri preview and compensation. The compositor acknowledges an
//! output request before its idle handler applies it. Require stable readback
//! before starting the countdown. Errors during recovery must never prevent
//! the remaining connected outputs from getting their own inverse commands.

use std::time::Duration;

use tokio::time::{Instant, sleep, timeout, timeout_at};

use super::model::{Checked, DisplayError as Error};
use super::plan::{Outputs, Plan, Targets, same_device};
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

    pub async fn restore(&self) -> Checked<()> {
        if self.attempted == 0 {
            return Ok(());
        }
        timeout(RECOVERY, self.restore_connected())
            .await
            .map_err(|_| Error::RecoveryIncomplete)?
            .map_err(|_| Error::RecoveryIncomplete)
    }

    async fn restore_connected(&self) -> Checked<()> {
        let mut incomplete = false;
        for step in self.plan.steps.iter().take(self.attempted).rev() {
            let Ok(now) = outputs(self.client).await else {
                incomplete = true;
                continue;
            };
            // A connector can be reused while the dialog is open. Do not
            // apply the disconnected monitor's mode to its replacement.
            if !self
                .plan
                .outputs
                .get(&step.name)
                .zip(now.get(&step.name))
                .is_some_and(|(old, new)| same_device(old, new) && new.current_mode.is_some())
            {
                incomplete = true;
                continue;
            }
            if set(self.client, &step.name, &step.restore).await.is_err() {
                incomplete = true;
            }
        }
        // Resizing an output can cause Niri to reposition another one. Only
        // repair a displaced neighbour when the original topology is intact.
        sleep(Duration::from_millis(100)).await;
        let now = outputs(self.client).await?;
        if self.plan.topology_matches(&now) {
            for (name, before) in &self.plan.before {
                if let Some(logical) = now.get(name).and_then(|o| o.logical.as_ref())
                    && (logical.x, logical.y) != before.position
                {
                    let (x, y) = before.position;
                    if set(self.client, name, &NiriOutputAction::Position { x, y })
                        .await
                        .is_err()
                    {
                        incomplete = true;
                    }
                }
            }
        }
        self.verify(&self.plan.before).await?;
        if incomplete {
            Err(Error::RecoveryIncomplete)
        } else {
            Ok(())
        }
    }
}
