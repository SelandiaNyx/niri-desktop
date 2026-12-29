//! Preserve left/right balance and muted channels during a level change.
//! Clamp the loudest channel, not just the average. A missing or invalid
//! map must never become a fabricated stereo device.

use super::AudioIssue;
use crate::audio::pulse_ffi::{
    PA_CHANNELS_MAX, PA_VOLUME_MAX, PaCVolume, cvolume_avg_safe, pa_volume_to_percent,
    percent_to_pa_volume,
};

#[derive(Clone, Default, Debug, PartialEq, Eq, Hash)]
pub(in crate::audio) struct Levels(Vec<u32>);

impl From<&PaCVolume> for Levels {
    fn from(v: &PaCVolume) -> Self {
        let Some(values) = v.values.get(..usize::from(v.channels)) else {
            return Self::default();
        };
        if values.iter().any(|v| *v > PA_VOLUME_MAX) {
            return Self::default();
        }
        Self(values.to_vec())
    }
}
impl Levels {
    pub(super) fn available(&self) -> bool {
        !self.0.is_empty()
    }
    pub(super) fn scaled(&self, pct: u16, limit: u16) -> Result<(PaCVolume, u16), AudioIssue> {
        let peak = self.0.iter().copied().max().ok_or(AudioIssue::ReadOnly)?;
        let sum = self.0.iter().copied().map(u64::from).sum::<u64>();
        let mut volume = PaCVolume {
            channels: self.0.len() as u8,
            values: [0; PA_CHANNELS_MAX],
        };
        let desired = percent_to_pa_volume(pct.min(limit));
        let ceiling = percent_to_pa_volume(limit);
        let numerator = u64::from(desired) * self.0.len() as u64;
        for (to, from) in volume.values.iter_mut().zip(&self.0) {
            *to = if sum == 0 {
                desired
            } else if numerator * u64::from(peak) > u64::from(ceiling) * sum {
                ((u64::from(*from) * u64::from(ceiling)) / u64::from(peak)) as u32
            } else {
                ((u64::from(*from) * numerator + sum / 2) / sum) as u32
            };
        }
        let expected = pa_volume_to_percent(cvolume_avg_safe(&volume));
        Ok((volume, expected))
    }
}
