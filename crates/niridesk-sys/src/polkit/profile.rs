//! One visible firmware choice or a bodyless undo. The privileged
//! command receives a closed request and a fresh user-side veto before
//! COMMIT. It independently reconstructs all kernel and policy evidence.

use super::{PkexecError, config};
use niridesk_config::{
    profile::{Request, selectable},
    proof::Operation,
};
use std::io;

pub(crate) async fn apply(
    request: &Request,
    body: Option<&str>,
    ready: impl Future<Output = bool> + Send,
) -> Result<String, PkexecError> {
    let choice = match (request.operation, body) {
        (Operation::Save, Some(value)) if selectable(value) => value,
        (Operation::Undo, None) => "",
        _ => return Err(io::Error::from(io::ErrorKind::InvalidInput).into()),
    };
    if Request::parse(&request.arguments()).as_ref() != Some(request) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    }
    config::submit_checked(
        request.arguments(),
        choice.as_bytes(),
        Some(Box::pin(ready)),
    )
    .await
}
