//! Single-timer edits in power.json. The compositor interprets a zero
//! timeout as disabled and uses u32 milliseconds for nonzero timers. Keep
//! unrelated manual durations intact. This layer never talks to logind.

use super::{Document, File};
use crate::apps_and_store::MigratedPowerState as State;
use std::{
    io::{self, ErrorKind},
    path::Path,
};

const FIELDS: &[&str] = &["lock_minutes", "screen_minutes", "suspend_minutes"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerTimer {
    Lock,
    Screen,
    Suspend,
}

impl PowerTimer {
    pub const ALL: [Self; 3] = [Self::Lock, Self::Screen, Self::Suspend];
    /// Wayland idle-notify uses unsigned milliseconds. Never silently round a
    /// longer request down to a different timeout when registering a timer.
    pub const MAX_MINUTES: u32 = u32::MAX / 60_000;

    pub fn minutes(self, state: State) -> u32 {
        match self {
            Self::Lock => state.lock_minutes,
            Self::Screen => state.screen_minutes,
            Self::Suspend => state.suspend_minutes,
        }
    }

    pub fn presets(self) -> &'static [u32] {
        &[15, 30, 60, 0]
    }

    fn name(self) -> &'static str {
        match self {
            Self::Lock => FIELDS[0],
            Self::Screen => FIELDS[1],
            Self::Suspend => FIELDS[2],
        }
    }
}

pub(super) fn decode(text: &str) -> io::Result<State> {
    let values: State = serde_json::from_str(text).map_err(|_| ErrorKind::InvalidData)?;
    if PowerTimer::ALL
        .iter()
        .any(|k| k.minutes(values) > PowerTimer::MAX_MINUTES)
    {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(values)
}

#[derive(Clone)]
pub struct PowerTimersDocument {
    current: Document,
    values: State,
    undo: Option<State>,
}

impl PowerTimersDocument {
    pub fn open_in(root: &Path) -> io::Result<Self> {
        Self::read(Document::open_in(root, File::Power)?)
    }

    fn read(doc: Document) -> io::Result<Self> {
        let values = decode(doc.raw())?;
        let undo = doc
            .undo_preview()
            .filter(|_| doc.undo_changes_only(FIELDS))
            .and_then(|src| decode(src).ok());
        Ok(Self {
            current: doc,
            values,
            undo,
        })
    }

    pub fn values(&self) -> State {
        self.values
    }

    pub fn undo_preview(&self) -> Option<State> {
        self.undo
    }

    pub fn check_root(&self, root: &Path) -> io::Result<()> {
        if self.current.root != root {
            return Err(ErrorKind::AlreadyExists.into());
        }
        Ok(())
    }

    pub fn check_current(&self) -> io::Result<()> {
        self.current.check_current()
    }

    pub fn set(&self, timer: PowerTimer, minutes: u32) -> io::Result<Self> {
        // Presets are a presentation choice. Zero disables this timer only,
        // and every positive duration we can read must also be writable.
        if minutes > PowerTimer::MAX_MINUTES {
            return Err(ErrorKind::InvalidInput.into());
        }
        if timer.minutes(self.values) == minutes {
            self.check_current()?;
            return Ok(self.clone());
        }
        Self::read(self.current.patch(&[(timer.name(), minutes.to_string())])?)
    }

    pub fn undo(&self) -> io::Result<Self> {
        self.undo.ok_or(ErrorKind::NotFound)?;
        Self::read(self.current.undo()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;
    use std::fs;

    #[test]
    fn power_timer_uses_independent_history_and_does_not_rebase_other_keys() {
        let root = SocketWorkspace::new().unwrap();
        let path = root.join("power.json");
        let original = "{\"opaque\": [1.200,999999999999999999999999], \"lock_minutes\": 7, \"screen_minutes\": 0}\n";
        fs::write(&path, original).unwrap();
        fs::write(root.join("night-light.json"), "{broken").unwrap();
        let doc = PowerTimersDocument::open_in(&root).unwrap();
        assert_eq!(doc.values().lock_minutes, 7);
        let saved = doc.set(PowerTimer::Lock, 10).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            original.replace(": 7,", ": 10,")
        );
        assert_eq!(saved.undo_preview(), Some(doc.values()));
        assert!(doc.set(PowerTimer::Suspend, 0).is_err());
        let after = saved.undo().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert!(after.undo().is_err());
        assert!(saved.undo().is_err());
        assert_eq!(
            fs::read_to_string(root.join("night-light.json")).unwrap(),
            "{broken"
        );
        let newer = after.set(PowerTimer::Suspend, 0).unwrap();
        fs::write(&path, "{}").unwrap();
        assert!(newer.undo().is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "{}");
    }

    #[test]
    fn power_timer_first_create_can_be_removed_and_overflow_is_never_normalized() {
        let dir = SocketWorkspace::new().unwrap();
        let root = dir.join("state/niridesk");
        let path = root.join("power.json");
        let doc = PowerTimersDocument::open_in(&root).unwrap();
        assert_eq!(doc.values(), State::default());
        for timer in PowerTimer::ALL {
            for invalid in [PowerTimer::MAX_MINUTES + 1, u32::MAX] {
                assert_eq!(
                    doc.set(timer, invalid).err().unwrap().kind(),
                    ErrorKind::InvalidInput
                );
            }
        }
        doc.set(PowerTimer::Suspend, 30).unwrap();
        assert!(!root.exists());
        doc.set(PowerTimer::Suspend, 0).unwrap().undo().unwrap();
        assert!(!path.exists());
        for value in [
            "-1",
            "1.2",
            "null",
            "71583",
            "4294967295",
            "30,\"lock_minutes\":9",
        ] {
            let text = format!("{{\"lock_minutes\":{value}}}");
            fs::write(&path, &text).unwrap();
            assert!(PowerTimersDocument::open_in(&root).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn power_timer_presets_custom_minutes_and_disable_are_independent_and_reversible() {
        let root = SocketWorkspace::new().unwrap();
        let path = root.join("power.json");
        let original =
            r#"{"lock_minutes":7,"screen_minutes":13,"suspend_minutes":89,"manual":1.200}"#;
        fs::write(&path, original).unwrap();
        for timer in PowerTimer::ALL {
            assert_eq!(timer.presets(), &[15, 30, 60, 0]);
            for minutes in [0, 1, 5, 10, 15, 30, 60, 123, PowerTimer::MAX_MINUTES] {
                let before = PowerTimersDocument::open_in(&root).unwrap();
                let saved = before.set(timer, minutes).unwrap();
                let current = PowerTimersDocument::open_in(&root).unwrap();
                assert_eq!(current.values(), saved.values());
                assert_eq!(current.undo_preview(), Some(before.values()));
                for key in PowerTimer::ALL {
                    let expected = if timer == key {
                        minutes
                    } else {
                        key.minutes(before.values())
                    };
                    assert_eq!(key.minutes(current.values()), expected);
                }
                assert!(
                    fs::read_to_string(&path)
                        .unwrap()
                        .contains("\"manual\":1.200")
                );
                current.undo().unwrap();
                assert_eq!(fs::read_to_string(&path).unwrap(), original);
            }
        }
    }
}
