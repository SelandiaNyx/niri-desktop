//! One display preview at a time. Prepare and validate before any IPC
//! mutation. Hold a domain lock until the user has either kept a verified
//! change or the compositor has acknowledged and shown the original layout.

use super::files::{Paths, Store};
use super::live::{self, Live};
use super::model::{
    Checked, DisplayContext, DisplayError as Error, PreviewOutcome, PreviewRequest,
};
use super::plan::{Outputs, Plan};
use super::reload::Reload;
use crate::managed_file::Image;
use crate::niri::{NiriClient, NiriOutput, cast_review::socket::Socket};

/// Read on a background thread. No directories or undo records are created.
pub fn display_context(outputs: &[NiriOutput]) -> Checked<DisplayContext> {
    let map = outputs
        .iter()
        .map(|o| (o.name.clone(), o.clone()))
        .collect();
    Store::open(Paths::discover()?, false)?.context(&map)
}

struct Prepared {
    store: Store,
    plan: Plan,
    desired: Option<Image>,
    undo: bool,
}

impl Prepared {
    fn build(paths: Paths, outputs: Outputs, request: PreviewRequest) -> Checked<Self> {
        let store = Store::open(paths, true)?;
        let before = store.targets(&outputs)?;
        let (plan, desired, undo) = match request {
            PreviewRequest::Apply { edits, revision } => {
                if revision != store.revision() {
                    return Err(Error::Conflict);
                }
                let plan = Plan::new(outputs, before, edits)?;
                let text = store.merge(&plan)?;
                let desired = store.desired(text);
                if plan.steps.is_empty() && desired == store.original {
                    return Err(Error::Unsupported);
                }
                (plan, desired, false)
            }
            PreviewRequest::Undo { revision } => {
                if revision != store.revision() {
                    return Err(Error::Conflict);
                }
                let (plan, original) = store.undo(&outputs, &before)?;
                (plan, original, true)
            }
        };
        Ok(Self {
            store,
            plan,
            desired,
            undo,
        })
    }
}

pub(super) async fn run<F, Fut>(
    paths: Paths,
    client: &NiriClient,
    request: PreviewRequest,
    decide: F,
) -> Checked<PreviewOutcome>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    // NIRI_SOCKET may be reused while the confirmation dialog is open.
    // Even recovery must talk only to the peer whose state we captured.
    // Keep its descriptor alive until the final restoration check.
    let session = Socket::pin(client.socket_path().to_owned())
        .await
        .map_err(|_| Error::Unavailable)?;
    let client = &session.client();
    let outputs = live::outputs(client).await?;
    let Prepared {
        mut store,
        plan,
        desired,
        undo,
    } = tokio::task::spawn_blocking(move || Prepared::build(paths, outputs, request))
        .await
        .map_err(|_| Error::Configuration)??;
    store.validate(desired.as_ref()).await?;
    let mut live = Live {
        plan: &plan,
        client,
        attempted: 0,
    };
    // A successful readback gives us a precise boundary for detecting
    // external changes during the countdown. While a write or reload is
    // in flight, even an unrelated-looking value can be due to our action.
    let mut in_trial = false;
    let result = async {
        session.check().await.map_err(|_| Error::Changed)?;
        live.apply().await?;
        in_trial = true;
        session.check().await.map_err(|_| Error::Changed)?;
        if !decide().await {
            return Ok(PreviewOutcome::Reverted);
        }
        // Keep is approval of the same reviewed graph. A changed peer,
        // even a formerly missing optional one, requires a fresh trial.
        // The proposal stays immutable. Recheck every original byte and
        // identity without spending the recovery deadline rerunning Niri.
        store.unchanged()?;
        let actual = live.verify(&plan.after).await?;
        let edits = plan.undo_edits(&actual)?;
        let mut watch = Reload::before(client, store.original != desired).await?;
        session.check().await.map_err(|_| Error::Changed)?;
        in_trial = false;
        let record = store.save(&desired, edits, &plan.after, undo)?;
        // Niri also watches includes. A syntactically valid file could select
        // a different rule after reload. Never report success for that case.
        if watch.observed().await.is_err()
            || live
                .verify(&plan.after)
                .await
                .and_then(|outputs| store.check_publication(&desired, &record, &outputs, undo))
                .is_err()
            || session.check().await.is_err()
        {
            // If the first stream disappeared, open a fresh observer for
            // rollback. Never let a failure to observe block restoration.
            let second = Reload::before(client, watch.needed()).await;
            store
                .reverse_publication(&desired, record)
                .map_err(|_| Error::RecoveryIncomplete)?;
            let mut second = second.map_err(|_| Error::RecoveryIncomplete)?;
            second
                .observed()
                .await
                .map_err(|_| Error::RecoveryIncomplete)?;
            return Err(Error::Unverified);
        }
        Ok(if undo {
            PreviewOutcome::Undone
        } else {
            PreviewOutcome::Saved
        })
    }
    .await;
    if !matches!(result, Ok(PreviewOutcome::Saved | PreviewOutcome::Undone)) {
        live.restore(in_trial).await?;
    }
    result
}
