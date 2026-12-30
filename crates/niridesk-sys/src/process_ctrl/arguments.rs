//! Live, opt-in argument previews for a verified process. Only the active
//! viewer retains an exit subscription. The backend never exposes a pidfd,
//! records an argument string in diagnostics or makes an authorization request.

use rustix::process::{Pid, PidfdFlags, pidfd_open};
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::oneshot,
};

use super::{ProcessTarget, TargetError, proc_inspect::read_arguments};

/// The receiver closes on task exit or on any watcher failure. Dropping it
/// cancels the watcher. Keep the sensitive text out of Debug and serde.
pub struct ArgumentPreview {
    pub text: String,
    pub truncated: bool,
    pub exited: oneshot::Receiver<()>,
}

/// Observe only the selected task. Opening the pidfd before the bounded
/// reads and revalidating the pinned process directory throughout prevents
/// an exit or PID reuse from silently transferring the subscription.
/// Run inside Studio's Tokio runtime with the I/O driver enabled.
pub async fn inspect_argument_preview(
    target: ProcessTarget,
    wanted: impl Fn() -> bool + Send + 'static,
) -> Result<ArgumentPreview, TargetError> {
    let (exit, text, truncated) = tokio::task::spawn_blocking(move || {
        if !wanted() {
            return Err(TargetError::Changed);
        }
        target.verify()?;
        let pid = Pid::from_raw(target.pid()).ok_or(TargetError::Invalid)?;
        let exit = pidfd_open(pid, PidfdFlags::empty())?;
        let (text, truncated) = read_arguments(target, &wanted)?;
        if !wanted() {
            return Err(TargetError::Changed);
        }
        Ok((exit, text, truncated))
    })
    .await
    .map_err(|_| TargetError::Unsupported)??;
    // SAFETY: pidfd_open returned an exclusive OwnedFd. It is moved into
    // AsyncFd, never taken out or replaced, and no raw descriptor escapes.
    // All readiness checks use that same descriptor through deregistration.
    let exit = unsafe { AsyncFd::register_with_interest(exit, Interest::READABLE) }
        .map_err(|error| TargetError::from(error.into_parts().1))?;
    let (mut signal, exited) = oneshot::channel();
    // Register on Tokio before crossing to the GTK queue. A reply that
    // arrives after exit can already be rejected without touching procfs.
    // The task owns only a descriptor and a sender, never the preview.
    tokio::spawn(async move {
        tokio::select! {
            _ = signal.closed() => (),
            _ = exit.readable() => { let _ = signal.send(()); }
        }
    });
    Ok(ArgumentPreview {
        text,
        truncated,
        exited,
    })
}

#[cfg(test)]
mod tests {
    use super::super::proc_inspect::{argument_preview, display_arguments, read_proc_cmdline};
    use std::cell::Cell;

    #[test]
    fn exact_fit_short_utf8_and_empty_display_are_distinct() {
        let root = crate::fs_safe::sockets::SocketWorkspace::new().unwrap();
        let path = root.path().join("cmdline");
        std::fs::write(&path, [b'a'; 4096]).unwrap();
        let full = read_proc_cmdline(&path).unwrap();
        assert_eq!(display_arguments(&full), ("a".repeat(4096), false));
        let mut long = vec![b'a'; 4095];
        long.extend_from_slice("雪".repeat(50_000).as_bytes());
        std::fs::write(&path, long).unwrap();
        let prefix = read_proc_cmdline(&path).unwrap();
        assert_eq!(prefix.len(), 4097);
        assert_eq!(display_arguments(&prefix), ("a".repeat(4095), true));
        let calls = Cell::new(0);
        let bytes = argument_preview(
            || Ok(()),
            || {
                calls.set(calls.get() + 1);
                Ok(vec![0, 7])
            },
        )
        .unwrap();
        assert_eq!(calls.get(), 1);
        assert_eq!(display_arguments(&bytes), (String::new(), false));
    }
}
