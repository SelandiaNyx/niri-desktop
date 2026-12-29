//! Only a reviewed battery percentage or an empty undo body may enter the
//! normal bounded READY/COMMIT channel. No slot path, tmpfiles or shell.

use super::{PkexecError, config};
use niridesk_config::{
    charge::{PRESETS, Request},
    proof::Operation,
};
use std::io;

pub(crate) async fn apply(request: &Request, body: Option<u8>) -> Result<String, PkexecError> {
    let text = match (request.operation, body) {
        (Operation::Save, Some(n)) if PRESETS.contains(&n) => n.to_string(),
        (Operation::Undo, None) => String::new(),
        _ => return Err(io::Error::from(io::ErrorKind::InvalidInput).into()),
    };
    if Request::parse(&request.arguments()).as_ref() != Some(request) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    }
    config::submit(request.arguments(), text.as_bytes()).await
}
