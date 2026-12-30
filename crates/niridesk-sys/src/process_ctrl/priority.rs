//! Priority action boundary. A preset click preflights the complete
//! selected thread set. Only the separate acceptance of that immutable
//! review can start Polkit. Missing or old helpers never trigger a prompt.

use std::time::Duration;

use niridesk_process::{
    AUTH_TIMEOUT_MS, PRIORITY_PROTOCOL_PROBE, PriorityRequest, PriorityReview, ProcessTarget,
};
use tokio::process::Command;

use super::{
    PriorityError,
    control::{classify, helper_path},
};
use crate::polkit;

#[derive(Debug)]
pub enum PriorityStep {
    Applied,
    Unchanged,
    NeedsAuthorization(PriorityReview),
}

pub async fn begin_priority(
    target: ProcessTarget,
    nice: i32,
) -> Result<PriorityStep, PriorityError> {
    let step = tokio::task::spawn_blocking(move || {
        let review = PriorityRequest::new(target, nice)?.preflight()?;
        if review.requires_authorization() {
            return Ok::<_, PriorityError>(PriorityStep::NeedsAuthorization(review));
        }
        let result = review.apply_unprivileged()?;
        Ok(if result.updated == 0 {
            PriorityStep::Unchanged
        } else {
            PriorityStep::Applied
        })
    })
    .await
    .map_err(|_| PriorityError::Failed)??;
    if matches!(step, PriorityStep::NeedsAuthorization(_)) {
        check_helper().await?;
    }
    Ok(step)
}

/// Probe a trusted installed binary without elevation. An old helper has
/// no version probe and rejects the unknown, non-mutating single argument.
async fn check_helper() -> Result<&'static str, PriorityError> {
    let path = tokio::task::spawn_blocking(helper_path)
        .await
        .map_err(|_| PriorityError::Failed)??;
    let mut cmd = Command::new(path);
    cmd.arg(PRIORITY_PROTOCOL_PROBE)
        .env_clear()
        .env("PATH", polkit::SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C");
    let result = polkit::run_command_output_bounded_async(
        cmd,
        Duration::from_secs(2),
        1024,
        "niridesk-scheduler",
    )
    .await
    .map_err(|_| PriorityError::HelperUnavailable)?;
    if !result.status.success() {
        return Err(PriorityError::IncompatibleHelper);
    }
    Ok(path)
}

/// Consume the review. Revalidate process, credentials, threads and old
/// priorities after the user confirms, then ask exactly once. In particular
/// a cancellation, a timeout or a partial write must never cause a retry.
pub async fn authorize_priority(review: PriorityReview) -> Result<(), PriorityError> {
    // The helper package may have changed while the review was open.
    // Do not launch Polkit against a newly installed, older protocol.
    let helper = check_helper().await?;
    let (review, args) = tokio::task::spawn_blocking(move || {
        let mut args = vec![helper.to_owned()];
        args.extend(review.authorization_args()?);
        Ok::<_, PriorityError>((review, args))
    })
    .await
    .map_err(|_| PriorityError::Failed)??;
    polkit::run_pkexec_strict_async(
        &args,
        Duration::from_millis(AUTH_TIMEOUT_MS),
        "niridesk-scheduler",
    )
    .await
    .map_err(classify)?;
    // A successful helper exit is insufficient evidence if the app
    // restarted or a different set of workers is now visible.
    tokio::task::spawn_blocking(move || review.verify_result())
        .await
        .map_err(|_| PriorityError::Incomplete)?
        .map_err(|_| PriorityError::Incomplete)
}
