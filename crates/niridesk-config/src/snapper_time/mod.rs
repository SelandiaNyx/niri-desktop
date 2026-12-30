//! Fixed Snapper timeline timer drop-in. The privileged contract accepts only
//! byte-identical output from this renderer. No arbitrary calendars, shell
//! commands, service names, cleanup rules or timer starts are authorized.

mod sources;
pub use sources::{Context, read_public};

pub const PATH: &str = "/etc/systemd/system/snapper-timeline.timer.d/70-niridesk-time.conf";
pub const LIMIT: usize = 512;

const HEADER: &str = "# NiriDesk Snapper timeline v1\n";
const RESET: &str = "[Timer]\nOnCalendar=\nOnCalendar=";
// A regular Save must never unlink a file. A comment-only fragment hands
// scheduling back to the vendor. Only undo of first creation removes it.
const INHERIT: &str = "# NiriDesk Snapper timeline v1\n# Use the packaged calendar.\n";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Schedule {
    Default,
    Hourly {
        minute: u8,
    },
    Daily {
        hour: u8,
        minute: u8,
    },
    Weekly {
        weekday: Weekday,
        hour: u8,
        minute: u8,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl Weekday {
    pub const ALL: [Self; 7] = [
        Self::Monday,
        Self::Tuesday,
        Self::Wednesday,
        Self::Thursday,
        Self::Friday,
        Self::Saturday,
        Self::Sunday,
    ];
    fn token(self) -> &'static str {
        ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][self as usize]
    }
}

impl Schedule {
    /// Wall time in the system timezone. Seconds are fixed to zero. Unit
    /// precision and power state can still delay the actual trigger.
    pub fn calendar(self) -> Option<String> {
        match self {
            Self::Hourly { minute } if minute < 60 => Some(format!("*-*-* *:{minute:02}:00")),
            Self::Daily { hour, minute } if hour < 24 && minute < 60 => {
                Some(format!("*-*-* {hour:02}:{minute:02}:00"))
            }
            Self::Weekly {
                weekday,
                hour,
                minute,
            } if hour < 24 && minute < 60 => Some(format!(
                "{} *-*-* {hour:02}:{minute:02}:00",
                weekday.token()
            )),
            _ => None,
        }
    }

    pub fn from_calendar(value: &str) -> Option<Self> {
        if value.len() > 22 {
            return None;
        }
        let (day, time) = value.split_once("*-*-* ")?;
        let (hour, minute) = time.strip_suffix(":00")?.split_once(':')?;
        let minute = minute.parse().ok()?;
        let parsed = match (day, hour) {
            ("", "*") => Self::Hourly { minute },
            ("", _) => Self::Daily {
                hour: hour.parse().ok()?,
                minute,
            },
            _ => Self::Weekly {
                weekday: Weekday::ALL
                    .into_iter()
                    .find(|d| d.token() == day.strip_suffix(' ').unwrap_or(""))?,
                hour: hour.parse().ok()?,
                minute,
            },
        };
        (parsed.calendar().as_deref() == Some(value)).then_some(parsed)
    }

    pub fn render(self) -> Option<String> {
        if self == Self::Default {
            return Some(INHERIT.into());
        }
        Some(format!("{HEADER}{RESET}{}\n", self.calendar()?))
    }
}

pub fn inspect(text: Option<&str>) -> Option<Schedule> {
    match text {
        None | Some(INHERIT) => Some(Schedule::Default),
        Some(data) if data.len() <= LIMIT => {
            let expression = data
                .strip_prefix(HEADER)?
                .strip_prefix(RESET)?
                .strip_suffix('\n')?;
            Schedule::from_calendar(expression)
        }
        _ => None,
    }
}

pub(crate) fn validate(before: Option<&str>, after: Option<&str>) -> Result<(), String> {
    match (inspect(before), inspect(after)) {
        (Some(old), Some(new)) if old != new => Ok(()),
        _ => Err("unrecognized or unchanged Snapper calendar".into()),
    }
}

#[cfg(test)]
mod tests;
