//! Authorize one current-user login shell transition. The common account
//! lock serializes this with group changes. External tools use their own
//! locks, so recheck public policy immediately before the native tool and
//! require a complete readback. Never run a compensating change blindly.

use super::{Refusal, begin, command, no_pending_edits, state};
use niridesk_config::accounts::{
    LoginShellCatalog, LoginShellRequest, authorization_tick, trusted_chsh,
};

fn check(
    snapshot: &LoginShellCatalog,
    request: &LoginShellRequest,
    actor: u32,
) -> Result<(), Refusal> {
    if request.uid() != actor || snapshot.account().uid != actor {
        return Err(Refusal::Caller);
    }
    request.validate(snapshot).map_err(|_| Refusal::Changed)
}

fn postcondition(
    before: &LoginShellCatalog,
    request: &LoginShellRequest,
    result: Result<(), Refusal>,
    after: &LoginShellCatalog,
    private: Result<(), Refusal>,
) -> Result<(), Refusal> {
    if private.is_err() {
        return Err(Refusal::Unverified);
    }
    if let Err(error) = result {
        return if before == after {
            Err(error)
        } else {
            Err(Refusal::Unverified)
        };
    }
    request
        .verify(before, after)
        .map_err(|_| Refusal::Unverified)
}

pub(super) fn authorized(request: &LoginShellRequest, issued: i64) -> Result<(), Refusal> {
    let (uid, _slot) = begin(issued, Some(request.uid()))?;
    if !trusted_chsh() {
        return Err(Refusal::Unavailable);
    }
    let snapshot = LoginShellCatalog::read(uid).map_err(|_| Refusal::Changed)?;
    check(&snapshot, request, uid)?;
    state::authorize_login(&snapshot)?;
    let latest = LoginShellCatalog::read(uid).map_err(|_| Refusal::Changed)?;
    check(&latest, request, uid)?;
    if snapshot != latest || !trusted_chsh() || !no_pending_edits() {
        return Err(Refusal::Changed);
    }
    if !command::timely(issued, authorization_tick()) {
        return Err(Refusal::TimedOut);
    }
    let result = command::run_login(request);
    let after = LoginShellCatalog::read(uid).map_err(|_| Refusal::Unverified)?;
    let private = state::authorize_login(&after);
    postcondition(&snapshot, request, result, &after, private)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(shell: &str) -> LoginShellCatalog {
        LoginShellCatalog::parse(
            1301,
            &format!("reader:x:1301:1301::/home/reader:{shell}\n"),
            "reader:x:1301:\n",
            "",
            "/bin/sh\n/usr/bin/fish\n",
            "passwd: files\ngroup: files\n",
        )
        .unwrap()
    }

    #[test]
    fn only_pkexec_actor_can_change_the_registered_shell() {
        let before = fixture("/bin/sh");
        let request = before.prepare("/usr/bin/fish").unwrap();
        for uid in [0, 1000, 1302, u32::MAX] {
            assert_eq!(check(&before, &request, uid), Err(Refusal::Caller));
        }
        assert_eq!(check(&before, &request, 1301), Ok(()));
        let after = fixture("/usr/bin/fish");
        assert_eq!(check(&after, &request, 1301), Err(Refusal::Changed));
        assert_eq!(
            postcondition(&before, &request, Ok(()), &before, Ok(())),
            Err(Refusal::Unverified)
        );
        assert_eq!(
            postcondition(&before, &request, Ok(()), &after, Err(Refusal::Locked)),
            Err(Refusal::Unverified)
        );
        assert_eq!(
            postcondition(&before, &request, Err(Refusal::TimedOut), &after, Ok(())),
            Err(Refusal::Unverified)
        );
        assert_eq!(
            postcondition(&before, &request, Err(Refusal::Write), &before, Ok(())),
            Err(Refusal::Write)
        );
        assert_eq!(
            postcondition(&before, &request, Ok(()), &after, Ok(())),
            Ok(())
        );
    }
}
