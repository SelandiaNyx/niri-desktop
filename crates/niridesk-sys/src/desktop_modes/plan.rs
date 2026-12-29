//! Build the exact review shown by Studio. No lock, directory creation,
//! profile switch, device request or state repair during inspection.

use super::{
    SceneLive, changed,
    journal::{Entry, Journal},
    local::Local,
    profiles, scene_nonce,
};
use niridesk_ipc::{SceneAwake, SceneGoal, ScenePart, SceneReview, SceneStage};
use std::{io, path::Path};

pub struct ScenePlan {
    pub(super) journal: Journal,
    pub(super) local: Local,
    pub(super) live: Option<SceneLive>,
    pub(super) view: SceneReview,
}

impl ScenePlan {
    pub fn inspect_in(
        root: &Path,
        live: Option<SceneLive>,
        goal: Option<SceneGoal>,
    ) -> io::Result<Self> {
        let journal = Journal::read(root)?;
        let local = Local::read(root);
        let before = local.observe(live);
        let mut view = SceneReview {
            active: journal.entry.map(|e| e.profile),
            offline: live.is_none(),
            legacy: journal.legacy,
            before,
            goal,
            ..Default::default()
        };
        if let Some(e) = journal.entry {
            view.outstanding = e.started;
            if !e.settled {
                view.stage = SceneStage::Incomplete;
                view.confirmed = e.finished;
            }
        }
        match goal {
            None => {}
            Some(SceneGoal::Apply(_)) if journal.entry.is_some() => {
                view.stage = SceneStage::RestoreFirst
            }
            Some(SceneGoal::Apply(profile)) => {
                view.target = profiles::target(profile, before, view.offline);
                for p in ScenePart::ALL {
                    if !view.target.known(p) || before.agrees(view.target, p) {
                        continue;
                    }
                    // A manual inhibitor is never ours to release or assume.
                    // Only an explicit transition from Available is valid.
                    let supported = before.known(p)
                        && match p {
                            ScenePart::Awake => {
                                before.awake == Some(SceneAwake::Available)
                                    && view.target.awake == Some(SceneAwake::Scene)
                            }
                            ScenePart::Performance => live.is_none_or(|l| {
                                let status = l.performance.and_then(|v| v.power);
                                status.is_some_and(|s| {
                                    s.supports(s.active)
                                        && view
                                            .target
                                            .power
                                            .and_then(|v| v.profile)
                                            .is_some_and(|v| s.supports(v))
                                })
                            }),
                            _ => true,
                        };
                    view.changes.set(p, supported);
                    view.skipped.set(p, !supported);
                }
                view.stage = ready(view);
            }
            Some(SceneGoal::Undo) => {
                if let Some(e) = journal.entry {
                    plan_undo(&mut view, e, live, &local);
                } else {
                    view.stage = SceneStage::NoChange;
                }
            }
            Some(SceneGoal::Keep) => {
                view.target = before;
                view.stage = if journal.entry.is_some() {
                    SceneStage::Ready
                } else {
                    SceneStage::NoChange
                };
                if before.awake == Some(SceneAwake::Scene) {
                    // Keep the existing inhibitor, but transfer it to the
                    // user's manual switch before forgetting the receipt.
                    view.target.awake = Some(SceneAwake::Manual);
                    view.changes.set(ScenePart::Awake, true);
                }
            }
        }
        if view.stage == SceneStage::Ready {
            view.revision = scene_nonce()?;
            view.confirmed = Default::default();
        }
        Ok(Self {
            journal,
            local,
            live,
            view,
        })
    }

    pub fn review(&self) -> SceneReview {
        self.view
    }

    pub(super) fn verify(&self, live: Option<SceneLive>) -> io::Result<()> {
        if self.view.stage != SceneStage::Ready
            || live.map(|s| s.session) != self.live.map(|s| s.session)
        {
            return Err(changed());
        }
        if let (Some(old), Some(current)) = (self.live, live)
            && ((self.view.changes.contains(ScenePart::Quiet)
                && old.quiet_generation != current.quiet_generation)
                || (self.view.changes.contains(ScenePart::Rail)
                    && old.rail_generation != current.rail_generation))
        {
            return Err(changed());
        }
        let current = Self::inspect_in(self.journal.root(), live, self.view.goal)?;
        if !self.journal.same(&current.journal)
            || (SceneReview {
                revision: self.view.revision,
                ..current.view
            }) != self.view
            || self.view.changes.contains(ScenePart::Performance)
                && live.and_then(|s| s.performance) != self.live.and_then(|s| s.performance)
        {
            return Err(changed());
        }
        for part in self.view.changes.iter() {
            self.local.check(part)?;
        }
        Ok(())
    }
}

fn plan_undo(view: &mut SceneReview, e: Entry, live: Option<SceneLive>, local: &Local) {
    view.target = e.before;
    let mut installed = e.after;
    if e.session.is_none()
        && let Some(current) = view.before.power
    {
        // A preferences-only edit cannot authorize a power-profile switch
        // when the next session opens. Preserve its current active profile.
        if let Some(v) = installed.power.as_mut() {
            v.profile = current.profile
        }
        if let Some(v) = view.target.power.as_mut() {
            v.profile = current.profile
        }
    }
    for p in e.started.iter() {
        let allowed = e.finished.contains(p)
            && view.before.agrees(installed, p)
            && local.reversible(p, e, live);
        view.changes.set(p, allowed);
        view.skipped.set(p, !allowed);
    }
    view.stage = ready(*view);
}

fn ready(review: SceneReview) -> SceneStage {
    if !review.changes.is_empty() {
        SceneStage::Ready
    } else if !review.skipped.is_empty() {
        SceneStage::Unavailable
    } else {
        SceneStage::NoChange
    }
}
