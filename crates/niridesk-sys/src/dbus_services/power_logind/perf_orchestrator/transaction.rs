//! Review, compare, switch, publish and verify. A reviewed cookie binds
//! both the precise document and the same running power-service owner.
//! Without proof of the prior live profile an undo restores settings only.
//! An ambiguous reply never causes a second unconditional hardware write.

use super::{
    CHANGED, Observation, PerfOrchestrator, PerformanceReview, PowerProfile, Result, Reviewed,
    RuntimeUndo, STORAGE, UNAVAILABLE, UNKNOWN, disk,
};
use crate::dbus_services::PerformanceDocument;
use niridesk_ipc::{PerfMode, PerformanceAction, PerformanceUndo};

fn nonce() -> Result<[u8; 32]> {
    let value = niridesk_config::proof::new_nonce().map_err(|_| STORAGE)?;
    value
        .as_bytes()
        .get(..32)
        .and_then(|value| value.try_into().ok())
        .ok_or(STORAGE)
}

enum Edit {
    Set(Option<PerfMode>, Option<bool>),
    Undo,
    PowerOnly,
}

impl Edit {
    fn commit(self, doc: PerformanceDocument) -> std::io::Result<PerformanceDocument> {
        match self {
            Self::Set(mode, auto) => doc.set(mode, auto),
            Self::Undo => doc.undo(),
            Self::PowerOnly => {
                doc.check_current()?;
                Ok(doc)
            }
        }
    }
}

impl PerfOrchestrator {
    fn undo_preview(
        &mut self,
        doc: &PerformanceDocument,
        power: Option<&Observation>,
    ) -> Option<PerformanceUndo> {
        // A temporary hold has a separately verified baseline. A missing
        // owner, competing hold or concurrent profile change ends our live
        // undo authority even if the label happens to change back later.
        let baseline = self.hold.as_ref().map(|h| h.prior()).or(power);
        if self.runtime_undo.as_ref().is_some_and(|u| {
            !u.doc.same(doc)
                || Some(&u.installed) != baseline
                || !u.installed.status.supports(u.previous)
        }) {
            self.runtime_undo = None;
        }
        let live = self.runtime_undo.as_ref();
        let saved = if live.is_some_and(|u| u.only_power) {
            doc.saved()
        } else {
            doc.undo_saved()?
        };
        Some(PerformanceUndo {
            saved,
            restore_power: live.map(|u| u.previous),
        })
    }

    pub async fn inspect(&mut self) -> Result<PerformanceReview> {
        self.reload().await?;
        let doc = self.doc.clone().ok_or(STORAGE)?;
        let mut power = self.observe().await;
        if self
            .hold
            .as_ref()
            .is_some_and(|hold| power.as_ref().is_none_or(|v| !hold.verified(v)))
        {
            self.service_changed(true).await;
            power = self.observe().await;
        }
        let mut view = PerformanceReview {
            revision: [0; 32],
            saved: doc.saved(),
            power: power.as_ref().map(|value| value.status),
            temporary_game: self.hold.is_some(),
            undo: self.undo_preview(&doc, power.as_ref()),
        };
        if view.temporary_game
            && let Some(status) = &mut view.power
        {
            status.held_elsewhere = false;
        }
        if let Some(old) = &self.review {
            view.revision = old.view.revision;
            // Multiple open panels can review the same revision. Retain
            // the originally issued document, including its history nonce.
            if old.doc.same(&doc) && old.power == power && old.view == view {
                return Ok(old.view);
            }
        }
        view.revision = nonce()?;
        self.review = Some(Reviewed { doc, power, view });
        Ok(view)
    }

    /// A legacy combined PerfSet is still one request. Only its caller
    /// supplies a simultaneous auto preference. Other actions have no
    /// implicit policy change and never copy an auto-focus mode to disk.
    pub async fn request(
        &mut self,
        action: PerformanceAction,
        combined_auto: Option<bool>,
    ) -> Result<PerformanceReview> {
        let revision = match action {
            PerformanceAction::Inspect => return self.inspect().await,
            PerformanceAction::SetMode { revision, .. }
            | PerformanceAction::SetAuto { revision, .. }
            | PerformanceAction::Undo { revision } => revision,
        };
        if self
            .review
            .as_ref()
            .is_none_or(|old| old.view.revision != revision)
            || self.inspect().await?.revision != revision
        {
            return Err(CHANGED);
        }
        let reviewed = self.review.as_ref().ok_or(CHANGED)?;
        let doc = reviewed.doc.clone();
        let mut power = reviewed.power.clone();
        let view = reviewed.view;
        let (edit, target, enable) = match action {
            PerformanceAction::Inspect => return Err(CHANGED),
            PerformanceAction::SetMode { mode, .. } => (
                Edit::Set(Some(mode), combined_auto),
                Some(PowerProfile::for_mode(mode)),
                combined_auto,
            ),
            PerformanceAction::SetAuto { enabled, .. } => {
                (Edit::Set(None, Some(enabled)), None, Some(enabled))
            }
            PerformanceAction::Undo { .. } => {
                let undo = view.undo.ok_or(CHANGED)?;
                let power_only = self.runtime_undo.as_ref().is_some_and(|u| u.only_power);
                (
                    if power_only {
                        Edit::PowerOnly
                    } else {
                        Edit::Undo
                    },
                    undo.restore_power,
                    None,
                )
            }
        };
        if enable == Some(true)
            && !view.saved.auto_enabled
            && view
                .power
                .is_none_or(|v| !v.performance || v.held_elsewhere)
        {
            return Err(UNAVAILABLE);
        }
        if let Some(target) = target
            && view
                .power
                .is_none_or(|v| !v.supports(target) || v.held_elsewhere)
        {
            return Err(UNAVAILABLE);
        }
        self.review = None;
        let current = doc.clone();
        disk(move || current.check_current()).await?;
        // Do not set ActiveProfile over an application request, even our
        // own. Resolve the original active value before a manual change.
        if let Some(hold) = &self.hold
            && (target.is_some() || enable != Some(true))
        {
            let prior = hold.prior().clone();
            self.release().await;
            power = self.observe().await;
            if target.is_some() && power.as_ref() != Some(&prior) {
                return Err(CHANGED);
            }
        }
        let change = if let Some(target) = target {
            let before = power.ok_or(UNAVAILABLE)?;
            let after = self
                .ppd
                .as_ref()
                .ok_or(UNAVAILABLE)?
                .switch(&before, target)
                .await
                .map_err(|_| UNKNOWN)?;
            Some((before, after))
        } else {
            None
        };
        let original = doc.clone();
        let saved = match disk(move || edit.commit(original)).await {
            Ok(next) => next,
            Err(error) => {
                // Only compensate a switch for which the original caller
                // still observes our exact installed result and owner.
                if let Some((before, after)) = change
                    && before.status.active != after.status.active
                    && self
                        .ppd
                        .as_ref()
                        .ok_or(UNKNOWN)?
                        .switch(&after, before.status.active)
                        .await
                        .is_err()
                {
                    return Err(UNKNOWN);
                }
                return Err(error);
            }
        };
        let same = saved.same(&doc);
        if !same || matches!(action, PerformanceAction::Undo { .. }) {
            self.runtime_undo = None;
        }
        if !matches!(action, PerformanceAction::Undo { .. })
            && let Some((before, after)) = &change
            && before.status.active != after.status.active
        {
            self.runtime_undo = Some(RuntimeUndo {
                doc: saved.clone(),
                installed: after.clone(),
                previous: before.status.active,
                only_power: same,
            });
        }
        self.doc = Some(saved.clone());
        let view = self.inspect().await.map_err(|_| UNKNOWN)?;
        if self.doc.as_ref().is_none_or(|doc| !doc.same(&saved))
            || change.as_ref().is_some_and(|(_, after)| {
                self.review.as_ref().and_then(|r| r.power.as_ref()) != Some(after)
            })
        {
            return Err(UNKNOWN);
        }
        Ok(view)
    }
}
