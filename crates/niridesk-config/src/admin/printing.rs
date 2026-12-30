//! Privileged queue changes only. Authorize one exact digest, receive
//! the empty commitment and reconstruct the target from the local daemon.
//! No job, queue name, path, credential or document can cross this channel.

use super::channel;
use niridesk_config::{
    cups::{self, Issue, Request},
    proof::Operation,
};
use std::io::{self, ErrorKind};

pub(super) fn apply(args: &[String], actor: u32) -> io::Result<()> {
    let request = Request::parse(args).ok_or(ErrorKind::InvalidInput)?;
    if channel::receive_parts(Operation::Undo, 0)?.is_some() {
        return Err(ErrorKind::InvalidData.into());
    }
    cups::apply_admin(&request, actor).map_err(|issue| match issue {
        Issue::Account | Issue::Denied => ErrorKind::PermissionDenied,
        Issue::Changed
        | Issue::NotFound
        | Issue::Busy
        | Issue::Unsafe
        | Issue::Unavailable
        | Issue::Stopped
        | Issue::NoDefault
        | Issue::Incomplete => ErrorKind::AlreadyExists,
        Issue::Timeout => ErrorKind::TimedOut,
        Issue::Unverified => ErrorKind::Other,
        Issue::Unsupported | Issue::Invalid => ErrorKind::InvalidData,
    })?;
    channel::confirm(request.token())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privileged_channel_rejects_arbitrary_targets_before_readiness() {
        let digest = niridesk_config::proof::content("fixture", Some("job"));
        for args in [
            vec!["cups-v1", "cancel", &digest],
            vec!["cups-v1", "print", &digest],
            vec!["cups-v1", "pause", "Office"],
            vec!["cups-v1", "default", &digest, "/socket"],
        ] {
            let values = args.into_iter().map(str::to_owned).collect::<Vec<_>>();
            assert_eq!(
                apply(&values, 1001).unwrap_err().kind(),
                ErrorKind::InvalidInput
            );
        }
    }
}
