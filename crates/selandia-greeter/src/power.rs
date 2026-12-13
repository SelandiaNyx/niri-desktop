//! System power actions (`systemctl reboot` / `systemctl poweroff`) triggered from the greeter.

use std::io;
use std::process::{Command, Stdio};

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

/// Spawn `systemctl reboot` or `systemctl poweroff` cleanly without a shell.
pub fn execute_power_action(action: PowerAction) -> Result<(), PowerError> {
    let (program, args) = action.command_argv();
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|source| PowerError::Spawn { program, source })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_action_command_vectors_match_systemctl_contract() {
        assert_eq!(PowerAction::Reboot.command_argv(), ("systemctl", &["reboot"][..]));
        assert_eq!(
            PowerAction::PowerOff.command_argv(),
            ("systemctl", &["poweroff"][..])
        );
    }
}
