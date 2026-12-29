//! Typed runtime USB requests only. The authenticated helper independently
//! reopens the reviewed instance after READY. Undo sends only the receipt
//! identifiers in argv, never a path, command or proposed prior setting.

use super::{PkexecError, config};
use niridesk_config::{
    proof::Operation,
    usb::{Request, Value},
};
use std::io;

pub(crate) async fn apply(request: &Request, body: Option<Value>) -> Result<String, PkexecError> {
    let valid = match (request.operation, body) {
        (Operation::Undo, None) => true,
        (Operation::Save, Some(value)) => request.key.field().parse(value.text()) == Some(value),
        _ => false,
    };
    if !valid || Request::parse(&request.arguments()).as_ref() != Some(request) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    }
    config::submit(request.arguments(), body.map_or("", Value::text).as_bytes()).await
}
