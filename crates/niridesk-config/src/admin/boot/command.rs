//! The sole firmware mutation permitted by niridesk-admin. A fixed
//! trusted binary receives exactly one verified ID, or the empty value
//! for a confirmed undo. Never run a shell, change BootOrder or reboot.
//! No diagnostic text or inherited descriptors are sent to the client.

use niridesk_config::boot::BOOTCTL;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, getpid, pidfd_open};
use std::{
    io,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct KillOnDrop(Child);
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl KillOnDrop {
    fn wait(mut self) -> io::Result<()> {
        let started = Instant::now();
        let handle = pidfd_open(Pid::from_child(&self.0), PidfdFlags::empty())?;
        let mut ready = [PollFd::new(&handle, PollFlags::IN)];
        loop {
            let left = Duration::from_secs(8)
                .checked_sub(started.elapsed())
                .ok_or(io::ErrorKind::TimedOut)?;
            let timeout = Timespec::try_from(left).map_err(|_| io::ErrorKind::TimedOut)?;
            match poll(&mut ready, Some(&timeout)) {
                Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
                Err(rustix::io::Errno::INTR) => continue,
                Ok(_) if ready[0].revents().contains(PollFlags::IN) => break,
                _ => return Err(io::Error::other("boot tool wait failed")),
            }
        }
        if self.0.wait()?.success() {
            Ok(())
        } else {
            Err(io::Error::other("boot tool failed"))
        }
    }
}

fn build(value: Option<&str>) -> io::Result<Command> {
    if let Some(id) = value
        && (!id.ends_with(".conf")
            || id.starts_with(['.', '-'])
            || id.contains("..")
            || id.len() > 180
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-._".contains(&b)))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut command = Command::new(BOOTCTL);
    command
        .args(["set-default", value.unwrap_or_default()])
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

pub(super) fn write(value: Option<&str>) -> io::Result<()> {
    let _available = pidfd_open(getpid(), PidfdFlags::empty())?;
    KillOnDrop(build(value)?.spawn()?).wait()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_literal_entries_or_a_verified_clear_are_buildable() {
        for value in [Some("arch-lts.conf"), None] {
            let command = build(value).unwrap();
            assert_eq!(command.get_program(), "/usr/bin/bootctl");
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                ["set-default", value.unwrap_or_default()]
            );
            assert_eq!(command.get_current_dir(), Some(std::path::Path::new("/")));
            assert_eq!(command.get_envs().count(), 2);
        }
        for bad in [
            "",
            "--help",
            "*.conf",
            "../item.conf",
            "@current",
            "a\n.conf",
            "a+3.conf",
            "-v.conf",
            "other.efi",
        ] {
            assert!(build(Some(bad)).is_err());
        }
    }
}
