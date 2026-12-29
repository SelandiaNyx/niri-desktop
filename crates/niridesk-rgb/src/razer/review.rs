//! Reviewed updates for the three mouse controls exposed in Studio.
//! Read the existing values first, including asymmetric X/Y DPI. Only change
//! reviewed fields. Check each result and reverse confirmed changes on error.
//! The same transition in reverse implements undo, with the same conflict checks.

use super::{DpiPair, PollingRate, RazerMouseController, cmd_set_idle_time};
use crate::{HidTransport, RgbError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseSettings {
    pub dpi: DpiPair,
    pub polling: PollingRate,
    pub idle_seconds: u16,
}

impl MouseSettings {
    fn validate(self) -> Result<Self, RgbError> {
        DpiPair::new(self.dpi.x, self.dpi.y)?;
        cmd_set_idle_time(self.idle_seconds)?;
        Ok(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewError {
    /// No write was attempted.
    Invalid,
    /// Device settings could not be confirmed before the first command.
    Unavailable,
    /// The settings differ from the reviewed snapshot. Never overwrite blindly.
    Conflict,
    /// A write failed, but the reviewed values have been read back.
    Restored,
    /// Partial write or external change. The UI must ask for a new reading.
    Unconfirmed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Dpi,
    Polling,
    Idle,
}

impl Field {
    fn copy(self, source: MouseSettings, destination: &mut MouseSettings) {
        match self {
            Self::Dpi => destination.dpi = source.dpi,
            Self::Polling => destination.polling = source.polling,
            Self::Idle => destination.idle_seconds = source.idle_seconds,
        }
    }

    fn matches(self, source: MouseSettings, other: MouseSettings) -> bool {
        let mut changed = other;
        self.copy(source, &mut changed);
        changed == other
    }
}

trait Transport {
    fn read(&mut self) -> Result<MouseSettings, RgbError>;
    fn write(&mut self, field: Field, value: MouseSettings) -> Result<(), RgbError>;
}

impl<T: HidTransport> Transport for RazerMouseController<T> {
    fn read(&mut self) -> Result<MouseSettings, RgbError> {
        self.read_settings()
    }

    fn write(&mut self, field: Field, value: MouseSettings) -> Result<(), RgbError> {
        match field {
            Field::Dpi => self.set_dpi(value.dpi).map(drop),
            Field::Polling => self.set_polling_rate(value.polling).map(drop),
            Field::Idle => self.set_idle_time(value.idle_seconds).map(drop),
        }
    }
}

impl<T: HidTransport> RazerMouseController<T> {
    /// Read only the controls being reviewed. Optional battery/stage support
    /// must not prevent inspecting the settings that can actually be changed.
    pub fn read_settings(&mut self) -> Result<MouseSettings, RgbError> {
        MouseSettings {
            dpi: self.get_dpi()?,
            polling: self.get_polling_rate()?,
            idle_seconds: self.get_idle_time()?,
        }
        .validate()
    }

    pub fn apply_reviewed(
        &mut self,
        expected: MouseSettings,
        requested: MouseSettings,
    ) -> Result<(), ReviewError> {
        transition(self, expected, requested)
    }
}

fn transition(
    io: &mut impl Transport,
    before: MouseSettings,
    desired: MouseSettings,
) -> Result<(), ReviewError> {
    before.validate().map_err(|_| ReviewError::Invalid)?;
    desired.validate().map_err(|_| ReviewError::Invalid)?;
    if io.read().map_err(|_| ReviewError::Unavailable)? != before {
        return Err(ReviewError::Conflict);
    }

    let mut expected = before;
    let mut attempted = Vec::with_capacity(3);
    for field in [Field::Dpi, Field::Polling, Field::Idle] {
        if field.matches(before, desired) {
            continue;
        }
        // Treat even a failed command as possibly applied. Some transports
        // lose the acknowledgement after the device accepted the request.
        attempted.push(field);
        field.copy(desired, &mut expected);
        if io.write(field, desired).is_err() || io.read().ok() != Some(expected) {
            return Err(rollback(io, before, desired, &attempted));
        }
    }
    Ok(())
}

fn rollback(
    io: &mut impl Transport,
    before: MouseSettings,
    desired: MouseSettings,
    fields: &[Field],
) -> ReviewError {
    for &field in fields.iter().rev() {
        // An external program or mouse button may have changed this value.
        // Restore only when it is still exactly the value we requested.
        if let Ok(now) = io.read()
            && field.matches(now, desired)
        {
            let _ = io.write(field, before);
        }
    }
    if io.read().ok() == Some(before) {
        ReviewError::Restored
    } else {
        ReviewError::Unconfirmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGINAL: MouseSettings = MouseSettings {
        dpi: DpiPair { x: 900, y: 1200 },
        polling: PollingRate::Hz125,
        idle_seconds: 120,
    };
    const NEW: MouseSettings = MouseSettings {
        dpi: DpiPair { x: 1600, y: 1600 },
        polling: PollingRate::Hz500,
        idle_seconds: 600,
    };

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Fault {
        None,
        Read,
        LostAck,
        Ignored,
        External,
        Disconnect,
    }

    struct Fixture {
        value: MouseSettings,
        writes: Vec<Field>,
        fault: Fault,
    }

    impl Fixture {
        fn new(fault: Fault) -> Self {
            Self {
                value: ORIGINAL,
                writes: Vec::new(),
                fault,
            }
        }
    }

    impl Transport for Fixture {
        fn read(&mut self) -> Result<MouseSettings, RgbError> {
            if self.fault == Fault::Read
                || self.fault == Fault::Disconnect && self.writes.len() >= 2
            {
                return Err(RgbError::Timeout { timeout_ms: 1 });
            }
            Ok(self.value)
        }

        fn write(&mut self, field: Field, value: MouseSettings) -> Result<(), RgbError> {
            self.writes.push(field);
            if self.writes.len() == 2 && self.fault == Fault::Ignored {
                return Ok(());
            }
            field.copy(value, &mut self.value);
            if self.writes.len() == 2 {
                if self.fault == Fault::LostAck {
                    return Err(RgbError::Timeout { timeout_ms: 1 });
                }
                if self.fault == Fault::External {
                    self.value.dpi.x = 1000;
                }
            }
            Ok(())
        }
    }

    #[test]
    fn preserves_both_axes_and_undo_checks_the_reviewed_values() {
        let mut m = Fixture::new(Fault::None);
        let changed = MouseSettings {
            polling: NEW.polling,
            ..ORIGINAL
        };
        transition(&mut m, ORIGINAL, changed).unwrap();
        assert_eq!(m.value, changed);
        assert_eq!(m.writes, [Field::Polling]);
        transition(&mut m, changed, ORIGINAL).unwrap();
        assert_eq!(m.value, ORIGINAL);
        transition(&mut m, ORIGINAL, NEW).unwrap();
        m.value.idle_seconds = 800;
        assert_eq!(
            transition(&mut m, NEW, ORIGINAL),
            Err(ReviewError::Conflict)
        );
        assert_eq!(m.value.idle_seconds, 800);
        assert_eq!(m.writes.len(), 5);
    }

    #[test]
    fn rejects_invalid_unreadable_changed_and_unchanged_before_writing() {
        let mut m = Fixture::new(Fault::Read);
        assert_eq!(
            transition(&mut m, ORIGINAL, NEW),
            Err(ReviewError::Unavailable)
        );
        m.fault = Fault::None;
        assert_eq!(
            transition(&mut m, NEW, ORIGINAL),
            Err(ReviewError::Conflict)
        );
        let invalid = MouseSettings {
            idle_seconds: 0,
            ..NEW
        };
        assert_eq!(
            transition(&mut m, ORIGINAL, invalid),
            Err(ReviewError::Invalid)
        );
        transition(&mut m, ORIGINAL, ORIGINAL).unwrap();
        assert!(m.writes.is_empty());
    }

    #[test]
    fn restore_handles_lost_ack_and_ignored_writes_without_overwriting_foreign_values() {
        for fault in [Fault::LostAck, Fault::Ignored] {
            let mut m = Fixture::new(fault);
            assert_eq!(
                transition(&mut m, ORIGINAL, NEW),
                Err(ReviewError::Restored)
            );
            assert_eq!(m.value, ORIGINAL);
            assert_eq!(m.writes.last(), Some(&Field::Dpi));
        }
        let mut m = Fixture::new(Fault::External);
        assert_eq!(
            transition(&mut m, ORIGINAL, NEW),
            Err(ReviewError::Unconfirmed)
        );
        assert_eq!(m.value.dpi.x, 1000);
        assert_eq!(m.value.polling, ORIGINAL.polling);
        let mut m = Fixture::new(Fault::Disconnect);
        assert_eq!(
            transition(&mut m, ORIGINAL, NEW),
            Err(ReviewError::Unconfirmed)
        );
        assert_eq!(m.writes.len(), 2);
    }
}
