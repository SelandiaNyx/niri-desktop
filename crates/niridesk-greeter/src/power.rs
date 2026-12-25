//! System power actions (`systemctl reboot` / `systemctl poweroff`) triggered from the greeter.

use std::io;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use thiserror::Error;

/// System power transitions exposed by the greeter action dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerAction {
    Reboot,
    PowerOff,
}

impl PowerAction {
    /// Return the direct executable and argument slice (never invoked through a shell).
    pub const fn command_argv(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Reboot => ("systemctl", &["reboot"]),
            Self::PowerOff => ("systemctl", &["poweroff"]),
        }
    }
}

#[derive(Debug, Error)]
pub enum PowerError {
    #[error("failed to spawn '{program}': {source}")]
    Spawn {
        program: &'static str,
        #[source]
        source: io::Error,
    },
}

/// Spawn `systemctl reboot` or `systemctl poweroff` cleanly without a shell, reaping the child
/// process in a detached thread (or synchronously if spawning the reaper fails) so the greeter
/// never leaks zombie processes.
pub fn execute_power_action(action: PowerAction) -> Result<(), PowerError> {
    let (program, args) = action.command_argv();
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|source| PowerError::Spawn { program, source })?;
    reap_spawned_child(child);
    Ok(())
}

/// Reap `child` on a tiny detached thread so the Wayland UI loop is never stalled waiting on
/// systemd inhibitors, falling back to a direct `wait()` on the exact same `Child` if thread
/// creation fails (guaranteed zero zombie leak even under `EAGAIN`).
fn reap_spawned_child(child: Child) {
    let slot = Arc::new(Mutex::new(Some(child)));
    let worker_slot = Arc::clone(&slot);
    if let Err(err) = thread::Builder::new()
        .name("niridesk-power-reap".to_string())
        .spawn(move || {
            let taken = worker_slot.lock().ok().and_then(|mut g| g.take());
            if let Some(mut c) = taken {
                let _ = c.wait();
            }
        })
    {
        tracing::warn!(error = %err, "failed to spawn power reaper thread; waiting synchronously");
        let taken = slot.lock().ok().and_then(|mut g| g.take());
        if let Some(mut c) = taken {
            let _ = c.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Read;
    use std::path::Path;

    use super::*;

    const MAX_PROC_STAT_BYTES: usize = 64 * 1024;

    /// Read a procfs/text file up to `max_bytes` without `O_NOFOLLOW` or pre-read `metadata().len()`
    /// checks (Linux procfs reports `st_size = 0`).
    fn read_string_bounded(path: &Path, max_bytes: usize) -> io::Result<String> {
        let file = File::open(path)?;
        let limit = (max_bytes as u64).saturating_add(1);
        let mut buf = Vec::new();
        file.take(limit).read_to_end(&mut buf)?;
        if buf.len() > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "file exceeds bounded read limit",
            ));
        }
        String::from_utf8(buf).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
    }

    #[test]
    fn power_action_command_vectors_match_systemctl_contract() {
        assert_eq!(PowerAction::Reboot.command_argv(), ("systemctl", &["reboot"][..]));
        assert_eq!(
            PowerAction::PowerOff.command_argv(),
            ("systemctl", &["poweroff"][..])
        );
    }

    #[test]
    fn reap_spawned_child_reaps_process_without_leaving_zombie() {
        let child = Command::new("true")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn /usr/bin/true");
        let pid = child.id();
        reap_spawned_child(child);

        // Give the tiny reaper thread a brief window to call `waitpid`.
        let mut reaped = false;
        for _ in 0..50 {
            let proc_stat = format!("/proc/{pid}/stat");
            match read_string_bounded(Path::new(&proc_stat), MAX_PROC_STAT_BYTES) {
                Err(_) => {
                    reaped = true;
                    break;
                }
                Ok(text) => {
                    // Zombie state is `'Z'` immediately after `(comm) `.
                    if let Some((_, rest)) = text.rsplit_once(") ")
                        && !rest.starts_with('Z')
                    {
                        thread::sleep(std::time::Duration::from_millis(10));
                        continue;
                    }
                    thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
        assert!(reaped, "child pid {pid} should be reaped cleanly");
    }
}
