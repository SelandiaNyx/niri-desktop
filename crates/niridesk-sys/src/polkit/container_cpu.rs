//! Fixed run-only Docker scheduling protocol. Delegated controls never
//! reach Polkit. Only a still-visible, unchanged review releases COMMIT.

use super::{PkexecError, config};
use niridesk_config::{
    container_cpu::{Limit, Request},
    proof::Operation,
};
use std::io;

pub(crate) async fn apply(
    request: &Request,
    value: Option<&Limit>,
    ready: impl Future<Output = bool> + Send,
) -> Result<String, PkexecError> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let arguments = request.arguments();
    if Request::parse(&arguments).as_ref() != Some(request) {
        return Err(invalid().into());
    }
    let body = match (request.operation, value) {
        (Operation::Save, Some(v)) if Limit::parse(&v.encode()).as_ref() == Some(v) => v.encode(),
        (Operation::Undo, None) => String::new(),
        _ => return Err(invalid().into()),
    };
    config::submit_checked(arguments, body.as_bytes(), Some(Box::pin(ready))).await
}
