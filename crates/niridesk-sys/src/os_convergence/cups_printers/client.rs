//! Background-only CUPS orchestration. A policy prompt can take time,
//! so repeat the same user-side checks after READY. The administrator
//! then independently reconstructs and rereads the selected local queue.
//! A job cancellation must never invoke Polkit or an external utility.

use super::*;
use crate::polkit::{self, PkexecError};
use std::time::Duration;

static WRITER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const WINDOW: Duration = Duration::from_secs(60);

async fn worker<T: Send + 'static>(run: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(run)
        .await
        .map_err(|_| PrintError::Service(CupsIssue::Unverified))?
}

pub async fn probe_cups_snapshot() -> Result<CupsSnapshot> {
    worker(|| {
        Ok(CupsSnapshot {
            data: niridesk_config::cups::inspect()?,
            admin: polkit::config_helper_available(),
        })
    })
    .await
}

impl PrintRequest {
    pub async fn review(self) -> Result<PrintReview> {
        worker(move || {
            match &self.0 {
                Intent::Cancel(cancel) => cancel.recheck()?,
                Intent::Queue(plan) => {
                    if !polkit::config_helper_available() {
                        return Err(PrintError::MissingHelper);
                    }
                    plan.recheck()?;
                }
            }
            Ok(PrintReview {
                request: self,
                reviewed: Instant::now(),
            })
        })
        .await
    }
}

pub(super) fn classify(error: PkexecError) -> PrintError {
    match error {
        PkexecError::NotFound => PrintError::MissingHelper,
        PkexecError::Dismissed => PrintError::Dismissed,
        PkexecError::AuthOrExecFailed(_) => PrintError::Authorization,
        PkexecError::CommandFailed { code: 4, .. } => CupsIssue::Changed.into(),
        PkexecError::CommandFailed { code: 5, .. } => CupsIssue::Denied.into(),
        PkexecError::CommandFailed { code: 2, .. } => CupsIssue::Unsupported.into(),
        PkexecError::CommandFailed { code: 6, .. } => CupsIssue::Timeout.into(),
        _ => CupsIssue::Unverified.into(),
    }
}

impl PrintReview {
    pub async fn apply(self) -> Result<PrintReceipt> {
        let lock = WRITER.try_lock().map_err(|_| PrintError::InProgress)?;
        let reviewed = self.reviewed;
        if reviewed.elapsed() >= WINDOW {
            return Err(CupsIssue::Changed.into());
        }
        match self.request.0 {
            Intent::Cancel(cancel) => {
                worker(move || {
                    // Keep the lease even if the requesting task closes while
                    // a bounded, already authorized blocking call completes.
                    let _guard = lock;
                    if reviewed.elapsed() >= WINDOW {
                        return Err(CupsIssue::Changed.into());
                    }
                    cancel.cancel(reviewed + WINDOW)?;
                    Ok(PrintReceipt { inverse: None })
                })
                .await
            }
            Intent::Queue(plan) => {
                let request = plan.request().clone();
                let guard = plan.clone();
                let gate = async move {
                    if reviewed.elapsed() >= WINDOW {
                        return false;
                    }
                    worker(move || guard.recheck().map_err(Into::into))
                        .await
                        .is_ok()
                        && reviewed.elapsed() < WINDOW
                };
                polkit::printing::apply(&request, gate)
                    .await
                    .map_err(classify)?;
                worker(move || {
                    let _guard = lock;
                    let inverse = plan
                        .readback()?
                        .map(|next| PrintRequest(Intent::Queue(Box::new(next))));
                    Ok(PrintReceipt { inverse })
                })
                .await
            }
        }
    }
}
