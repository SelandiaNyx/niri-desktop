//! Compare a reviewed installation and device value before a single write.
//! The v2 API has no compare-and-set or row revision. create=false protects
//! the resource only. If another client deletes or changes this app's value
//! between the last GetPermission and SetPermission, the set can recreate or
//! overwrite that row. Never replay a timeout or attempt a blind rollback.

use super::{
    Applied, Device, Issue, Report, Review, Target, Undo, fresh,
    identity::{Deployments, Identity, Local},
    service::{Provider, Store},
};
use crate::apps_and_store::DesktopAppEntry;
use std::time::{Duration, Instant};
use tokio::{sync::Mutex, time::timeout};

const BUDGET: Duration = Duration::from_secs(10);
static WRITER: Mutex<()> = Mutex::const_new(());

pub async fn inspect(launcher: &DesktopAppEntry) -> Result<Report, Issue> {
    inspect_with(launcher, &Local, Provider::Desktop).await
}

pub(super) async fn inspect_with(
    launcher: &DesktopAppEntry,
    deployments: &impl Deployments,
    provider: Provider,
) -> Result<Report, Issue> {
    timeout(BUDGET, async {
        // Verify an unambiguous installation before disclosing its ID even
        // to the running store. There is no free-form lookup by app ID.
        let identity = deployments.verify(launcher).await?;
        let store = Store::open(provider, None).await?;
        read(&store, identity).await
    })
    .await
    .map_err(|_| Issue::Unavailable)?
}

async fn read(store: &Store, identity: Identity) -> Result<Report, Issue> {
    store.check_owner().await?;
    let inspected = Instant::now();
    let id = &identity.installed.app_id;
    // A missing or denied microphone record must not mask a valid camera.
    let (camera, microphone) = tokio::join!(
        store.get(id, Device::Camera),
        store.get(id, Device::Microphone)
    );
    store.check().await?;
    Ok(Report {
        target: Target {
            identity,
            authority: store.authority.clone(),
        },
        camera,
        microphone,
        inspected,
    })
}

impl Review {
    pub async fn submit(self) -> Result<Applied, Issue> {
        self.submit_with(&Local, Provider::Desktop).await
    }

    pub(super) async fn submit_with(
        self,
        deployments: &impl Deployments,
        provider: Provider,
    ) -> Result<Applied, Issue> {
        // Both Studio entry points can review the same app. Never queue an
        // older decision behind another write from this process.
        let _writer = WRITER.try_lock().map_err(|_| Issue::Busy)?;
        let selected = &self.target.identity;
        let id = &selected.installed.app_id;
        let store = timeout(BUDGET, async {
            fresh(self.inspected)?;
            if deployments.verify(&selected.launcher).await? != *selected {
                return Err(Issue::Changed);
            }
            let store = Store::open(provider, Some(&self.target.authority)).await?;
            store.check().await?;
            if store.get(id, self.device).await? != self.before {
                return Err(Issue::Changed);
            }
            store.check_owner().await?;
            fresh(self.inspected)?;
            Ok(store)
        })
        .await
        .map_err(|_| Issue::Unavailable)??;

        // From this point a transport failure can mean a committed change.
        // No second send and no inverse until the same owner, exact device
        // and installation have all been verified.
        let report = timeout(BUDGET, async {
            store.set(id, self.device, self.after).await?;
            let next = deployments
                .verify(&selected.launcher)
                .await
                .map_err(|_| Issue::Unverified)?;
            if next != *selected {
                return Err(Issue::Unverified);
            }
            let report = read(&store, next).await.map_err(|_| Issue::Unverified)?;
            if report.preference(self.device) != Ok(self.after) {
                return Err(Issue::Unverified);
            }
            Ok(report)
        })
        .await
        .map_err(|_| Issue::Unverified)??;
        let undo = (!self.restoring).then(|| Undo {
            authority: self.target.authority,
            installation: self.target.identity.installation(),
            device: self.device,
            current: self.after,
        });
        Ok(Applied { report, undo })
    }
}

#[cfg(test)]
pub(super) fn occupy_writer() -> tokio::sync::MutexGuard<'static, ()> {
    WRITER.try_lock().unwrap()
}
