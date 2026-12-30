//! Passive CPU and memory temperature policy. Studio displays only CPU
//! telemetry. The Rail additionally needs DIMMs. Neither needs to issue
//! a disk SMART command or read the identity of a storage controller.

#[cfg(test)]
mod tests;

use super::sensor_source::{Sensor, Sources};
use super::types::{ThermalSensor, millidegrees_to_celsius};
use std::path::Path;

#[derive(Default)]
pub(super) struct Sampler {
    package: Option<Sensor>,
}

#[derive(Default)]
pub(super) struct Temperatures {
    pub package: Option<f32>,
    pub memory: Vec<ThermalSensor>,
}

fn temperature(sensor: &Sensor) -> Option<f32> {
    millidegrees_to_celsius(sensor.millidegrees()?)
}

impl Sampler {
    pub(super) fn sample(&mut self, root: &Path, include_memory: bool) -> Temperatures {
        let mut result = Temperatures::default();
        // The CPU-only dashboard should not enumerate every hwmon sensor
        // at each refresh. The cached directory is revalidated on each read.
        if !include_memory && let Some(value) = self.package.as_ref().and_then(temperature) {
            result.package = Some(value);
            return result;
        }
        self.package = None;
        let Some(sources) = Sources::open(root) else {
            return result;
        };
        let mut candidates = Vec::new();
        sources.hwmon(|sensor| match sensor.name() {
            "coretemp" | "k10temp" | "zenpower" => candidates.push((0, sensor)),
            "cpu_thermal" | "cpu-thermal" | "x86_pkg_temp" | "x86_pkg" => {
                candidates.push((1, sensor))
            }
            "acpitz" => candidates.push((2, sensor)),
            "spd5118" | "jc42" if include_memory => {
                if let Some(temp_c) = temperature(&sensor) {
                    result.memory.push(ThermalSensor {
                        subsystem: sensor.name().to_owned(),
                        label: sensor.label(),
                        temp_c,
                    });
                }
            }
            _ => {}
        });

        // Prefer direct package sensors over general thermal zones, but
        // a missing, inaccessible or invalid reading must allow a fallback.
        candidates.sort_by_key(|(rank, _)| *rank);
        for (rank, sensor) in candidates {
            if let Some(value) = temperature(&sensor) {
                // A thermal-zone fallback must not permanently hide a
                // package sensor that comes back after a driver reload.
                if rank == 0 {
                    self.package = Some(sensor);
                }
                result.package = Some(value);
                break;
            }
        }
        result.memory.sort_by(|a, b| a.label.cmp(&b.label));
        result
    }
}
