//! A single reviewed operation. Only the worker owns the lease and does
//! disk I/O. Shell executes at most one typed command at a time, then must
//! report its readback. A timeout or crash never resubmits a command.
//! Persist intent before dispatch, and authority to undo only after proof.

use super::{SceneLive, ScenePlan, changed, journal::Entry};
use crate::managed_file::DirectoryLock;
use niridesk_ipc::{
    PerformanceReview, SceneAwake, SceneGoal, SceneNight, ScenePart, ScenePower, SceneReview,
    SceneStage,
};
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneCommand {
    Quiet {
        generation: u64,
        before: bool,
        target: bool,
    },
    Rail {
        generation: u64,
        before: bool,
        target: bool,
    },
    Awake {
        before: SceneAwake,
        target: SceneAwake,
    },
    ReloadTelemetry {
        revision: [u8; 32],
        before: bool,
        target: bool,
    },
    ReloadNight {
        revision: [u8; 32],
        before: SceneNight,
        target: SceneNight,
    },
    Performance {
        revision: [u8; 32],
        target: ScenePower,
        undo: bool,
    },
    Saved,
}

#[derive(Clone, Copy)]
pub enum SceneResult {
    Verified,
    Performance(PerformanceReview),
    Unconfirmed,
}

pub struct SceneTransaction {
    plan: ScenePlan,
    lease: DirectoryLock,
    goal: SceneGoal,
    pending: Option<ScenePart>,
    done: bool,
}

impl SceneTransaction {
    pub fn begin(mut plan: ScenePlan, live: Option<SceneLive>) -> io::Result<Self> {
        plan.verify(live)?;
        let goal = plan.view.goal.ok_or_else(changed)?;
        let absent = plan.journal.was_absent();
        let lease = plan.journal.lease()?;
        // Rebind first-use defaults to the newly created private directory.
        // Do not accept even a byte-identical settings file created meanwhile.
        if absent {
            plan.local = super::local::Local::read(plan.journal.root());
            plan.journal.bind_first_edit()?;
        }
        Ok(Self {
            plan,
            lease,
            goal,
            pending: None,
            done: false,
        })
    }

    pub fn review(&self) -> SceneReview {
        self.plan.view
    }

    pub fn next_command(&mut self) -> io::Result<Option<SceneCommand>> {
        if self.pending.is_some() || self.done {
            return Err(changed());
        }
        let review = self.plan.view;
        let part = review
            .changes
            .iter()
            .find(|&p| !review.confirmed.contains(p));
        let Some(part) = part else {
            self.complete()?;
            return Ok(None);
        };
        self.plan.journal.check(&self.lease)?;
        self.plan.local.check(part)?;
        self.intent(part)?;
        self.pending = Some(part);
        let b = review.before;
        let t = review.target;
        let undo = self.goal == SceneGoal::Undo;
        let command = match part {
            ScenePart::Quiet => SceneCommand::Quiet {
                generation: self.plan.live.ok_or_else(changed)?.quiet_generation,
                before: b.quiet.ok_or_else(changed)?,
                target: t.quiet.ok_or_else(changed)?,
            },
            ScenePart::Rail => SceneCommand::Rail {
                generation: self.plan.live.ok_or_else(changed)?.rail_generation,
                before: b.rail.ok_or_else(changed)?,
                target: t.rail.ok_or_else(changed)?,
            },
            ScenePart::Awake => SceneCommand::Awake {
                before: b.awake.ok_or_else(changed)?,
                target: t.awake.ok_or_else(changed)?,
            },
            ScenePart::Performance if !review.offline => {
                let current = self
                    .plan
                    .live
                    .and_then(|v| v.performance)
                    .ok_or_else(changed)?;
                SceneCommand::Performance {
                    revision: current.revision,
                    target: t.power.ok_or_else(changed)?,
                    undo,
                }
            }
            _ => {
                let revision = self.plan.local.write(part, t, undo)?;
                // Snapshot the proven local write even when a live reload
                // later fails. A future process can undo that exact file.
                self.prove(part, Some(revision))?;
                match part {
                    _ if review.offline => SceneCommand::Saved,
                    ScenePart::Telemetry => SceneCommand::ReloadTelemetry {
                        revision,
                        before: b.telemetry.ok_or_else(changed)?,
                        target: t.telemetry.ok_or_else(changed)?,
                    },
                    ScenePart::Night => SceneCommand::ReloadNight {
                        revision,
                        before: b.night.ok_or_else(changed)?,
                        target: t.night.ok_or_else(changed)?,
                    },
                    _ => return Err(changed()),
                }
            }
        };
        Ok(Some(command))
    }

    pub fn acknowledge(&mut self, result: SceneResult) -> io::Result<()> {
        let part = self.pending.take().ok_or_else(changed)?;
        self.plan.journal.check(&self.lease)?;
        let ok = match (part, result) {
            (ScenePart::Performance, SceneResult::Performance(actual))
                if !self.plan.view.offline =>
            {
                let target = self.plan.view.target.power.ok_or_else(changed)?;
                if actual.saved == target.saved
                    && !actual.temporary_game
                    && actual
                        .power
                        .is_some_and(|p| !p.held_elsewhere && Some(p.active) == target.profile)
                {
                    self.prove(part, Some(actual.revision))?;
                    true
                } else {
                    false
                }
            }
            (ScenePart::Performance, SceneResult::Verified) => self.plan.view.offline,
            (ScenePart::Night | ScenePart::Telemetry, SceneResult::Verified) => {
                self.plan.local.check(part)?;
                true
            }
            (_, SceneResult::Verified) => {
                self.prove(part, None)?;
                true
            }
            _ => false,
        };
        if !ok {
            self.done = true;
            self.plan.view.stage = SceneStage::Incomplete;
            return Err(changed());
        }
        self.plan.view.confirmed.set(part, true);
        Ok(())
    }

    fn intent(&mut self, part: ScenePart) -> io::Result<()> {
        let mut entry = match self.goal {
            SceneGoal::Keep => return Ok(()),
            SceneGoal::Apply(profile) => self.plan.journal.entry.unwrap_or(Entry {
                profile,
                session: self.plan.live.map(|l| l.session),
                quiet_generation: self.plan.live.map_or(0, |s| s.quiet_generation),
                rail_generation: self.plan.live.map_or(0, |s| s.rail_generation),
                before: self.plan.view.before,
                after: self.plan.view.target,
                started: Default::default(),
                finished: Default::default(),
                receipt: [None; 6],
                settled: false,
            }),
            SceneGoal::Undo => self.plan.journal.entry.ok_or_else(changed)?,
        };
        entry.settled = false;
        entry.started.set(part, true);
        entry.finished.set(part, false);
        entry.receipt[part as usize] = None;
        self.update(Some(entry))
    }

    fn prove(&mut self, part: ScenePart, receipt: Option<[u8; 32]>) -> io::Result<()> {
        if self.goal == SceneGoal::Keep {
            return Ok(());
        }
        let mut e = self.plan.journal.entry.ok_or_else(changed)?;
        if self.goal == SceneGoal::Undo {
            e.started.set(part, false);
        } else {
            e.finished.set(part, true);
            e.receipt[part as usize] = receipt;
        }
        self.update(Some(e))
    }

    fn update(&mut self, entry: Option<Entry>) -> io::Result<()> {
        self.plan.journal.save(&self.lease, entry)?;
        self.plan.view.active = entry.map(|e| e.profile);
        self.plan.view.outstanding = entry.map(|e| e.started).unwrap_or_default();
        Ok(())
    }

    fn complete(&mut self) -> io::Result<()> {
        self.done = true;
        let entry = match self.goal {
            SceneGoal::Keep => None,
            SceneGoal::Undo => self.plan.journal.entry.filter(|e| !e.started.is_empty()),
            SceneGoal::Apply(_) => {
                let mut e = self.plan.journal.entry.ok_or_else(changed)?;
                if e.started != self.plan.view.changes || e.finished != e.started {
                    return Err(changed());
                }
                e.settled = true;
                Some(e)
            }
        };
        self.update(entry)?;
        self.plan.view.stage = if self.goal == SceneGoal::Undo && entry.is_some() {
            SceneStage::Incomplete
        } else {
            SceneStage::Completed
        };
        Ok(())
    }
}

impl ScenePlan {
    /// The caller must recheck a *missing* endpoint before each disk edit.
    /// A refused, timed-out, lost or old connection never selects offline.
    pub fn apply_offline(self, absent: impl Fn() -> bool) -> io::Result<SceneReview> {
        if self.live.is_some() || !absent() {
            return Err(changed());
        }
        let mut tx = SceneTransaction::begin(self, None)?;
        loop {
            if !absent() {
                return Err(changed());
            }
            match tx.next_command()? {
                None => return Ok(tx.review()),
                Some(SceneCommand::Saved) => tx.acknowledge(SceneResult::Verified)?,
                Some(_) => return Err(changed()),
            }
        }
    }
}
