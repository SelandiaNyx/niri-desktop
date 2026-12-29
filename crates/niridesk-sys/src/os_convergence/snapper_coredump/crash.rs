//! Worker-thread facade for a single corroborated external dump. Require
//! both a receipt for the precise version and an independent absence check.
//! Do not repeat an operation on a missing reply or expose stderr or paths.

use crate::polkit::{self, PkexecError};
pub use niridesk_config::coredump::{Entry as CoredumpEntry, Inventory as CoredumpInventory};
use std::io::ErrorKind;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoredumpError {
    Missing,
    Unavailable,
    TooMany,
    Changed,
    Cancelled,
    AuthFailed,
    HelperMissing,
    Unconfirmed,
}

pub fn scan_coredump_dir() -> Result<CoredumpInventory, CoredumpError> {
    niridesk_config::coredump::scan().map_err(|error| match error.kind() {
        ErrorKind::NotFound => CoredumpError::Missing,
        ErrorKind::FileTooLarge => CoredumpError::TooMany,
        _ => CoredumpError::Unavailable,
    })
}

fn verify_response(
    token: &str,
    response: Result<String, PkexecError>,
    absent: bool,
) -> Result<(), CoredumpError> {
    use CoredumpError::*;
    match response {
        Ok(returned) if returned == token && absent => Ok(()),
        Err(PkexecError::NotFound) => Err(HelperMissing),
        Err(PkexecError::Dismissed) => Err(Cancelled),
        Err(PkexecError::AuthOrExecFailed(_)) => Err(AuthFailed),
        Err(PkexecError::CommandFailed { code: 4, .. }) if !absent => Err(Changed),
        _ => Err(Unconfirmed),
    }
}

pub async fn remove_coredump(entry: &CoredumpEntry) -> Result<(), CoredumpError> {
    entry.verify().map_err(|_| CoredumpError::Changed)?;
    let response = polkit::remove_dump(entry.version()).await;
    verify_response(entry.version(), response, entry.verify_removed().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_the_receipt_and_readback_even_when_auth_succeeded() {
        use CoredumpError::*;
        assert_eq!(verify_response("a", Ok("b".into()), true), Err(Unconfirmed));
        assert_eq!(
            verify_response("a", Ok("a".into()), false),
            Err(Unconfirmed)
        );
        assert_eq!(verify_response("a", Ok("a".into()), true), Ok(()));
        assert_eq!(
            verify_response("a", Err(PkexecError::Dismissed), false),
            Err(Cancelled)
        );
        assert_eq!(
            verify_response("a", Err(PkexecError::AuthOrExecFailed("bad".into())), false),
            Err(AuthFailed)
        );
        assert_eq!(
            verify_response(
                "a",
                Err(PkexecError::TimedOut {
                    timeout_secs: 1,
                    label: "test".into()
                }),
                true
            ),
            Err(Unconfirmed)
        );
    }
}
