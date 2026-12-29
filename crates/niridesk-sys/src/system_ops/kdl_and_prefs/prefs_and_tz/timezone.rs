//! Read installed TZif data and the current host zone without waking a D-Bus
//! service. Only an explicitly confirmed SystemTimezone::change talks to
//! timedated. Never edit /etc/localtime, /etc/timezone or host locale files.

mod change;
mod files;
#[cfg(test)]
mod tests;

pub use change::TimezoneError;
pub use files::SystemTimezone;
use files::ZoneFiles;

/// Check syntax, canonical containment, regular-file type and TZif payload.
pub fn is_valid_iana_timezone(tz: &str) -> bool {
    files::identifier(tz).is_some_and(|name| ZoneFiles::system().valid(name))
}

/// Unknown is deliberately distinct from UTC. Clock users fall back to
/// local time, while Studio keeps a damaged or copied host file read-only.
pub fn read_system_timezone() -> String {
    SystemTimezone::read().name().unwrap_or_default().to_owned()
}

pub fn list_available_timezones() -> Vec<String> {
    ZoneFiles::system().list()
}
