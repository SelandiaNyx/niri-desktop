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
use crate::niri::{NiriClient, NiriOutput, kdl_snapshot::validate_kdl_change};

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
    let outputs = live::outputs(client).await?;
    let Prepared {
        mut store,
        plan,
        desired,
        undo,
    } = tokio::task::spawn_blocking(move || Prepared::build(paths, outputs, request))
        .await
        .map_err(|_| Error::Configuration)??;
    validate(&store, &desired).await?;
    store.unchanged()?;
    let mut live = Live {
        plan: &plan,
        client,
        attempted: 0,
    };
    let result = async {
        live.apply().await?;
        if !decide().await {
            return Ok(PreviewOutcome::Reverted);
        }
        // The user may have edited any included file while the overlay was
        // open. Validate the current include tree and recheck live devices.
        store.unchanged()?;
        validate(&store, &desired).await?;
        let actual = live.verify(&plan.after).await?;
        let edits = plan.undo_edits(&actual)?;
        let mut watch = Reload::before(client, store.original != desired).await?;
        let record = store.save(&desired, edits, &plan.after, undo)?;
        // Niri also watches includes. A syntactically valid file could select
        // a different rule after reload. Never report success for that case.
        if watch.observed().await.is_err()
            || live
                .verify(&plan.after)
                .await
                .and_then(|outputs| store.check_publication(&desired, &record, &outputs, undo))
                .is_err()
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
        live.restore().await?;
    }
    result
}

async fn validate(store: &Store, desired: &Option<Image>) -> Checked<()> {
    validate_kdl_change(
        store.root_path(),
        store.target_path(),
        desired.as_ref().map(|i| i.text.as_str()),
    )
    .await
    .map_err(|_| Error::Configuration)
}
