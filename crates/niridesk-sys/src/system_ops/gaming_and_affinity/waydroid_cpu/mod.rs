//! Studio-facing live Waydroid CPU control. Read-only discovery requires no
//! authorization. Every write and undo uses the installed scheduler via polkit.
//! No raw PID list, shell, LXC config, monitor cgroup or systemd service changes.

mod history;
use crate::{polkit::PkexecError, process_ctrl::helper_path, system_ops::command_in_path};
use niridesk_process::AUTH_TIMEOUT_MS;
pub use niridesk_process::waydroid::{Change, Error as Reason, Snapshot, Target};
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum Error {
    #[error(transparent)]
    Control(#[from] Reason),
    #[error("Waydroid not installed")]
    NotInstalled,
    #[error("trusted scheduler or Polkit unavailable")]
    Helper,
    #[error("authorization dismissed")]
    Cancelled,
    #[error("authorization failed")]
    Authorization,
    #[error("authorization or write timed out")]
    TimedOut,
    #[error("cannot safely save undo information")]
    History,
    #[error("unable to verify update")]
    Failed,
}

pub struct View {
    pub current: Snapshot,
    pub undo: Option<Change>,
    pub blocked: Option<Error>,
}

/// Files are hints for choosing an editor, not proof a guest is running. Match
/// Waydroid's own exported Exec exactly and preserve Android package case.
pub fn desktop_target(id: &str, argv: &[String]) -> Option<Target> {
    let (command, args) = argv.split_first()?;
    if !matches!(
        command.as_str(),
        "waydroid" | "/usr/bin/waydroid" | "/usr/local/bin/waydroid"
    ) {
        return None;
    }
    if id.eq_ignore_ascii_case("waydroid.desktop") && (args.is_empty() || args == ["show-full-ui"])
    {
        return Some(Target::Container);
    }
    let [action, launch, pkg] = args else {
        return None;
    };
    let name = id.strip_prefix("waydroid.")?.strip_suffix(".desktop")?;
    if action != "app" || launch != "launch" || name != pkg {
        return None;
    }
    Target::package(name).ok()
}

fn probe(target: &Target, installed: bool) -> Result<Snapshot, Error> {
    if !installed {
        return Err(Error::NotInstalled);
    }
    target.inspect().map_err(Into::into)
}

fn installed_helper() -> Result<&'static str, Error> {
    if crate::cmd_env::resolve_polkit_target("pkexec").is_none() {
        return Err(Error::Helper);
    }
    helper_path().map_err(|_| Error::Helper)
}

/// Worker-only. A missing helper or unusable undo directory leaves the current
/// mask visible and disables changes, while an absent guest needs no UI setup.
pub fn inspect(target: &Target) -> Result<View, Error> {
    let current = probe(target, command_in_path("waydroid"))?;
    // Leave the inherited range visible without staging history or offering
    // a write that this kernel might accept only in the forward direction.
    if current.inherited() && !current.can_reset() {
        return Ok(View {
            current,
            undo: None,
            blocked: Some(Error::Control(Reason::Inheritance)),
        });
    }
    let info = installed_helper().and_then(|_| history::lookup(&current));
    let (undo, blocked) = match info {
        Ok(undo) => (undo, None),
        Err(err) => (None, Some(err)),
    };
    Ok(View {
        current,
        undo,
        blocked,
    })
}

fn classify(err: PkexecError) -> Error {
    match err {
        PkexecError::NotFound => Error::Helper,
        PkexecError::Dismissed => Error::Cancelled,
        PkexecError::AuthOrExecFailed(_) => Error::Authorization,
        PkexecError::TimedOut { .. } => Error::TimedOut,
        // A pre-Waydroid helper rejects the new verb with exit 2. Never retry
        // via a shell, taskset, or an alternate untrusted installation.
        PkexecError::CommandFailed { code: 2, .. } => Error::Helper,
        PkexecError::CommandFailed { code, .. } => {
            Reason::from_code(code).map_or(Error::Failed, Error::Control)
        }
        _ => Error::Failed,
    }
}

/// Verify the exact selection once more before prompting. Keep the private
/// snapshot and lock alive across authorization and the final user-side probe.
pub async fn apply(change: Change) -> Result<(), Error> {
    let (staged, change, helper) = tokio::task::spawn_blocking(move || {
        let helper = installed_helper()?;
        let before = change.before();
        if probe(before.target(), command_in_path("waydroid"))?.ne(before) {
            return Err(Error::Control(Reason::Changed));
        }
        let staged = history::Staged::prepare(&change)?;
        Ok((staged, change, helper))
    })
    .await
    .map_err(|_| Error::Failed)??;
    let mut args = vec![helper.to_owned()];
    args.extend(change.helper_args());
    let result = crate::polkit::run_pkexec_strict_async(
        &args,
        Duration::from_millis(AUTH_TIMEOUT_MS),
        "niridesk-scheduler",
    )
    .await
    .map(drop)
    .map_err(classify);
    tokio::task::spawn_blocking(move || {
        match result {
            Ok(()) => {
                // A successful helper exit is not enough if the guest or its
                // settings changed again before Studio received the answer.
                if change.after().target().inspect().as_ref() != Ok(change.after()) {
                    return Err(Error::Control(Reason::Incomplete));
                }
                staged.commit()
            }
            Err(err) => {
                // On a timeout the process may have written successfully.
                // The pending receipt remains usable only on exact readback.
                if !matches!(
                    err,
                    Error::TimedOut | Error::Failed | Error::Control(Reason::Incomplete)
                ) {
                    staged.discard()?;
                }
                Err(err)
            }
        }
    })
    .await
    .map_err(|_| Error::Failed)?
}

#[cfg(test)]
mod tests;
