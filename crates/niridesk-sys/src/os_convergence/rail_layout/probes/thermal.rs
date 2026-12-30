//! Passive Rail temperatures from sysfs thermal and hwmon classes.
//! Filter on static names first. Temperature reads can send SMART commands,
//! resume an idle device or inhibit suspension even when opened read-only.
//! One capture serves the enabled queries of one polling cycle only.

#[cfg(test)]
mod tests;

use super::{DeclarativeProbeKind, DeclarativeStatusCapsule};
use crate::hardware::sensor_source::{Sensor, Sources};
use crate::os_convergence::rail_layout::is_valid_thermal_zone_query;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Default)]
pub(super) struct Readings {
    peak: BTreeMap<String, Option<(i16, String)>>,
}

impl Readings {
    pub(super) fn capture<'a>(
        root: &Path,
        capsules: impl IntoIterator<Item = &'a DeclarativeStatusCapsule>,
    ) -> Self {
        let mut readings = Self::default();
        for cap in capsules {
            if cap.enabled
                && let DeclarativeProbeKind::SysfsThermal { zone_name, .. } = &cap.probe
                && is_valid_thermal_zone_query(zone_name)
            {
                readings
                    .peak
                    .insert(zone_name.trim().to_ascii_lowercase(), None);
            }
        }
        if readings.peak.is_empty() {
            return readings;
        }
        if let Some(sources) = Sources::open(root) {
            sources.zones(|sensor| readings.consider(&sensor));
            sources.hwmon(|sensor| readings.consider(&sensor));
        }
        readings
    }

    fn consider(&mut self, sensor: &Sensor) {
        let label = sensor.name();
        let lower = label.to_ascii_lowercase();
        if !is_valid_thermal_zone_query(label)
            || !self.peak.keys().any(|query| lower.contains(query))
        {
            return;
        }
        let Some(milli) = sensor
            .millidegrees()
            .filter(|v| (-20_000..=140_000).contains(v))
        else {
            return;
        };
        let degrees = (milli / 1000) as i16;
        for (query, best) in &mut self.peak {
            if lower.contains(query)
                && best
                    .as_ref()
                    .is_none_or(|(previous, _)| degrees > *previous)
            {
                *best = Some((degrees, label.to_owned()));
            }
        }
    }

    pub(super) fn peak(&self, zone: &str) -> Option<(i16, &str)> {
        let (degrees, source) = self.peak.get(&zone.trim().to_ascii_lowercase())?.as_ref()?;
        Some((*degrees, source))
    }
}
