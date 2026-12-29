//! Single authenticated external-dump retirement. No pathname, PID, wildcard,
//! user ID or file data from the requester. A missing final frame cancels
//! authorization before the privileged process examines the directory.

use niridesk_config::{
    coredump,
    proof::{self, Operation},
};
use std::io;

pub(super) fn token(args: &[String]) -> Option<&str> {
    let [version, action, id] = args else {
        return None;
    };
    (version == "coredump-v1" && action == "remove" && proof::is_token(id)).then_some(id.as_str())
}

pub(super) fn remove(args: &[String], actor: u32) -> io::Result<()> {
    let id = token(args).ok_or(io::ErrorKind::InvalidInput)?;
    // Undo is the channel's empty-body operation. Never read attachment data.
    if super::channel::receive_parts(Operation::Undo, 0)?.is_some() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    coredump::remove_for_caller(actor, id)?;
    super::channel::confirm(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_extra_command_path_or_cross_protocol_arguments() {
        let mut valid = vec!["coredump-v1".into(), "remove".into(), "a".repeat(64)];
        assert_eq!(token(&valid), Some(valid[2].as_str()));
        for (index, value) in [
            (0, "live-v1"),
            (0, "v1"),
            (1, "purge"),
            (2, "/example"),
            (2, "*"),
            (2, "31498"),
        ] {
            let mut bad = valid.clone();
            bad[index] = value.to_owned();
            assert!(token(&bad).is_none());
        }
        valid.push("other".into());
        assert!(token(&valid).is_none());
    }
}
