//! Passive Linux runtime PM checks shared by sysfs clients and diagnostics.
//! Read the cached PM attributes only. Even a read of PCI max_link_width
//! can acquire a runtime PM reference. Never use a negative sleep test as
//! permission to query a device. These observations cannot pin power state.

use crate::read_string_bounded_strict;
use std::{io::ErrorKind, path::Path};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    Active,
    Suspended,
    #[default]
    Unknown,
}

impl State {
    /// A missing PM file, an I/O error and a transition are not evidence of
    /// activity. Some non-PCI devices do not export power_state at all.
    /// "unsupported" means runtime PM disabled, not necessarily powered.
    pub fn read(device: &Path) -> Self {
        let runtime =
            read_string_bounded_strict(&device.join("power/runtime_status"), 16_384, true);
        let pci = read_string_bounded_strict(&device.join("power_state"), 16_384, true);
        if runtime
            .as_deref()
            .is_ok_and(|s| matches!(s.trim(), "suspended" | "suspending"))
            || pci
                .as_deref()
                .is_ok_and(|s| matches!(s.trim(), "D3hot" | "D3cold"))
        {
            return Self::Suspended;
        }
        let Ok(status) = runtime else {
            return Self::Unknown;
        };
        match (status.trim(), pci) {
            ("active" | "unsupported", Ok(power)) if power.trim() == "D0" => Self::Active,
            ("active", Err(err)) if err.kind() == ErrorKind::NotFound => Self::Active,
            _ => Self::Unknown,
        }
    }

    /// Preserve the legacy JSON boolean when known. Null must not be
    /// displayed as either an idle card or zero watts.
    pub fn suspended(self) -> Option<bool> {
        match self {
            Self::Active => Some(false),
            Self::Suspended => Some(true),
            Self::Unknown => None,
        }
    }
}

pub fn may_sample(device: &Path) -> bool {
    State::read(device) == State::Active
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn missing_disabled_transitional_and_conflicting_power_signals() {
        let path = crate::sockets::SocketWorkspace::new().unwrap();
        fs::create_dir(path.join("power")).unwrap();
        let rt = path.join("power/runtime_status");
        let pci = path.join("power_state");
        assert_eq!(State::read(&path).suspended(), None);
        for status in [
            "",
            "resuming",
            "unsupported",
            "active extra",
            "error",
            "ACTIVE",
        ] {
            fs::write(&rt, status).unwrap();
            assert!(!may_sample(&path));
        }
        fs::write(&rt, "active\n").unwrap();
        assert!(may_sample(&path));
        fs::write(&pci, "D0\n").unwrap();
        assert_eq!(State::read(&path).suspended(), Some(false));
        fs::write(&rt, "unsupported\n").unwrap();
        assert!(may_sample(&path));
        fs::write(&rt, "error").unwrap();
        assert!(!may_sample(&path));
        for status in ["suspending", "suspended"] {
            fs::write(&rt, status).unwrap();
            assert_eq!(State::read(&path), State::Suspended);
        }
        fs::write(&rt, "active").unwrap();
        for status in ["D3hot", "D3cold", "D2", "unknown"] {
            fs::write(&pci, status).unwrap();
            assert!(!may_sample(&path));
        }
        fs::remove_file(&pci).unwrap();
        symlink(&rt, &pci).unwrap();
        assert!(!may_sample(&path));
    }
}
