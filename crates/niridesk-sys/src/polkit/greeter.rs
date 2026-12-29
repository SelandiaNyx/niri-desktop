//! A canonical bitmap or empty Undo over the typed admin pipe. Reject
//! malformed requests before prompting. No user path enters argv.

use super::{PkexecError, config};
use niridesk_config::{
    greeter::{Bitmap, Request, content},
    proof::Operation,
};
use std::io;

pub(crate) async fn apply(
    request: &Request,
    image: Option<&Bitmap>,
    check: impl Future<Output = bool> + Send,
) -> Result<String, PkexecError> {
    let valid = match (request.operation, image) {
        (Operation::Undo, None) => true,
        (Operation::Save, Some(_)) => content(image) == request.desired,
        _ => false,
    };
    if !valid || Request::parse(&request.arguments()).as_ref() != Some(request) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
    }
    config::submit_checked(
        request.arguments(),
        image.map_or(&[], Bitmap::bytes),
        Some(Box::pin(check)),
    )
    .await
}
