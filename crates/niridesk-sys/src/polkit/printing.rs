//! Permit only a parsed CUPS queue operation and an exact receipt. Use
//! the installed administrator's existing two-phase empty-body channel.
//! User jobs have no corresponding privileged operation.

use super::{PkexecError, config};
use niridesk_config::cups::Request;
use std::io::{Error, ErrorKind};

pub(crate) async fn apply(
    request: &Request,
    gate: impl Future<Output = bool> + Send,
) -> Result<(), PkexecError> {
    let arguments = request.arguments();
    if Request::parse(&arguments).as_ref() != Some(request) {
        return Err(Error::from(ErrorKind::InvalidInput).into());
    }
    let installed = config::submit_checked(arguments, &[], Some(Box::pin(gate))).await?;
    if installed != request.token() {
        return Err(Error::from(ErrorKind::InvalidData).into());
    }
    Ok(())
}
