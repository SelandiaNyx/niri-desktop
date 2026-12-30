//! Private CPUFreq helper channel. The key is a typed field and a canonical
//! policy number. Supply exactly one value from the live choices, or no
//! value for undo. A fresh veto precedes the commit frame.

use super::{PkexecError, config};
use niridesk_config::{cpu::Request, proof::Operation};
use std::io;

pub(crate) async fn apply(
    request: &Request,
    body: Option<&str>,
    ready: impl Future<Output = bool> + Send,
) -> Result<String, PkexecError> {
    let value = match (request.operation, body) {
        (Operation::Save, Some(text)) if request.key.selectable(text) => text,
        (Operation::Undo, None) => "",
        _ => return Err(io::Error::from(io::ErrorKind::InvalidInput).into()),
    };
    let arguments = request.arguments();
    if Request::parse(&arguments).as_ref() != Some(request) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    }
    config::submit_checked(arguments, value.as_bytes(), Some(Box::pin(ready))).await
}
