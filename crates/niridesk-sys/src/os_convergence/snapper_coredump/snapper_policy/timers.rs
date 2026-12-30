//! Read only the two loaded systemd timers via GetUnit. Neither a unit load
//! nor an enable/restart belongs to this editor. The reported cadence is
//! advisory; unusual calendars and missing properties are never called hourly.

use std::time::Duration;
use zbus::{Connection, OwnedObjectPath, fdo::DBusProxy};

use super::read;
use crate::dbus_services::passive::Service;
use niridesk_config::snapper_time::Schedule;

#[derive(Default, Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cadence {
    #[default]
    Unknown,
    Stopped,
    Hourly,
    Calendar(Schedule),
    IntervalMinutes(u64),
    Custom,
}

#[derive(Default, Clone, Copy)]
pub struct Timers {
    pub timeline: Cadence,
    pub cleanup: Cadence,
    pub next_timeline_unix: Option<i64>,
}

type Calendar = (String, String, u64);
type Interval = (String, u64, u64);

pub(super) fn cadence(calendar: &[Calendar], interval: &[Interval]) -> Cadence {
    if let [(key, value, _)] = calendar
        && key == "OnCalendar"
        && interval.is_empty()
    {
        return match value.as_str() {
            "hourly" | "*-*-* *:00:00" => Cadence::Hourly,
            _ => Schedule::from_calendar(value).map_or(Cadence::Custom, Cadence::Calendar),
        };
    }
    // Snapper's cleanup timer has a boot trigger plus a recurring interval.
    // Avoid guessing the period of a combination of repeating events.
    if calendar.is_empty() {
        let mut repeat = interval.iter().filter(|(name, _, _)| name != "OnBootUSec");
        if let Some((name, micros, _)) = repeat.next()
            && name == "OnUnitActiveUSec"
            && repeat.next().is_none()
            && *micros > 0
            && *micros != u64::MAX
            && *micros % 60_000_000 == 0
        {
            return Cadence::IntervalMinutes(micros / 60_000_000);
        }
    }
    Cadence::Custom
}

async fn query(conn: &Connection, base: &str) -> Option<(Cadence, Option<i64>)> {
    let service = Service::existing(conn, "org.freedesktop.systemd1")
        .await
        .ok()?;
    let manager = service
        .proxy(
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
        )
        .await
        .ok()?;
    if DBusProxy::new(conn)
        .await
        .ok()?
        .get_connection_unix_user(manager.destination().clone())
        .await
        .ok()?
        != 0
    {
        return None;
    }
    let name = format!("{base}.timer");
    let path: OwnedObjectPath = manager.call("GetUnit", &(name.as_str(),)).await.ok()?;
    let unit = service
        .proxy(path.as_str(), "org.freedesktop.systemd1.Unit")
        .await
        .ok()?;
    let timer = service
        .proxy(path.as_str(), "org.freedesktop.systemd1.Timer")
        .await
        .ok()?;
    if unit.get_property::<String>("Id").await.ok()? != name
        || timer.get_property::<String>("Unit").await.ok()? != format!("{base}.service")
    {
        return None;
    }
    let status = unit.get_property::<String>("ActiveState").await.ok()?;
    if status != "active" {
        service.verify().await.ok()?;
        return Some((Cadence::Stopped, None));
    }
    let calendar: Vec<Calendar> = timer.get_property("TimersCalendar").await.ok()?;
    let interval: Vec<Interval> = timer.get_property("TimersMonotonic").await.ok()?;
    let next = timer
        .get_property::<u64>("NextElapseUSecRealtime")
        .await
        .ok()
        .filter(|n| *n > 0 && *n != u64::MAX)
        .and_then(|n| i64::try_from(n / 1_000_000).ok());
    let frequency = if timer.get_property::<bool>("OnClockChange").await.ok()?
        || timer.get_property::<bool>("OnTimezoneChange").await.ok()?
    {
        Cadence::Custom
    } else {
        cadence(&calendar, &interval)
    };
    service.verify().await.ok()?;
    Some((frequency, next))
}

pub async fn inspect() -> Timers {
    // A restricted or absent service manager must not block Snapper edits.
    let Ok(Some(status)) = tokio::time::timeout(Duration::from_secs(3), async {
        let conn = read::connect().await.ok()?;
        let (timeline, cleanup) = tokio::join!(
            query(&conn, "snapper-timeline"),
            query(&conn, "snapper-cleanup")
        );
        let (timeline, next_timeline_unix) = timeline.unwrap_or_default();
        Some(Timers {
            timeline,
            cleanup: cleanup.unwrap_or_default().0,
            next_timeline_unix,
        })
    })
    .await
    else {
        return Timers::default();
    };
    status
}
