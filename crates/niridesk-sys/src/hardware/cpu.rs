//! /proc/stat deltas, keyed by logical CPU number across online changes.
//! Only the first eight counters contribute. Guest time is already charged
//! to user/nice. A new or reset counter has no interval to report yet.
//! No affinity, topology assumptions, persistent state or device writes.

use super::types::CpuTicks;
use std::{collections::BTreeMap, io, path::Path};

#[derive(Default)]
pub(super) struct Counters {
    total: CpuTicks,
    cores: BTreeMap<u32, CpuTicks>,
}

impl Counters {
    pub(super) fn read() -> io::Result<Self> {
        // /proc/stat also contains IRQ lines. Leave room for large CPU
        // sets without trusting an input identifier as a buffer length.
        let stat = crate::fs_safe::read_string_bounded_strict(
            Path::new("/proc/stat"),
            4 * 1024 * 1024,
            true,
        )?;
        Self::parse(&stat)
    }

    fn parse(stat: &str) -> io::Result<Self> {
        let mut summary = None;
        let mut cores = BTreeMap::new();
        for line in stat.lines() {
            let Some(rest) = line.strip_prefix("cpu") else {
                continue;
            };
            let Some((number, fields)) = rest.split_once(char::is_whitespace) else {
                continue;
            };
            if number.is_empty() {
                if summary.is_some() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                summary = Some(ticks(fields).ok_or(io::ErrorKind::InvalidData)?);
            } else if number.bytes().all(|c| c.is_ascii_digit())
                && let (Ok(id), Some(value)) = (number.parse::<u32>(), ticks(fields))
                && cores.insert(id, value).is_some()
            {
                // Conflicting IDs cannot participate in the next interval.
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Ok(Self {
            total: summary.ok_or(io::ErrorKind::InvalidData)?,
            cores,
        })
    }

    pub(super) fn advance(&mut self, next: Self) -> (f32, Vec<f32>, bool) {
        let usage = if self.total.total == 0 {
            0.0
        } else {
            compute_cpu_delta_pct(self.total, next.total)
        };
        let changed = self.cores.keys().ne(next.cores.keys());
        // Keep the public vector compact and ordered, but do the lookup
        // using the real kernel ID. An unplugged CPU leaves no baseline.
        let per_core = next
            .cores
            .iter()
            .map(|(id, current)| {
                self.cores
                    .get(id)
                    .map_or(0.0, |old| compute_cpu_delta_pct(*old, *current))
            })
            .collect();
        *self = next;
        (usage, per_core, changed)
    }
}

fn ticks(fields: &str) -> Option<CpuTicks> {
    let mut values = [0_u64; 8];
    let mut parts = fields.split_ascii_whitespace();
    for (index, value) in values.iter_mut().enumerate() {
        let Some(field) = parts.next() else {
            if index < 4 {
                return None;
            }
            break;
        };
        // Never use filter_map here. A malformed time cannot shift the
        // next field into idle or iowait.
        *value = field.parse().ok()?;
    }
    let total = values.into_iter().try_fold(0_u64, u64::checked_add)?;
    Some(CpuTicks {
        active: total - values[3] - values[4],
        total,
    })
}

pub(super) fn compute_cpu_delta_pct(prev: CpuTicks, cur: CpuTicks) -> f32 {
    let d_total = cur.total.saturating_sub(prev.total);
    if d_total == 0 {
        return 0.0;
    }
    // Linux iowait can move backwards. Limit its effect to this interval.
    let d_active = cur.active.saturating_sub(prev.active);
    ((d_active as f64 / d_total as f64) * 100.0).clamp(0.0, 100.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unplug_reorder_and_sparse_ids_never_reuse_a_neighbor() {
        let mut base = Counters::parse("cpu  30 0 0 70\ncpu30 20 0 0 30\ncpu2 10 0 0 40").unwrap();
        let now = Counters::parse("cpu 40 0 0 80\ncpu30 25 0 0 45\ncpu4294967295 1 0 0 0").unwrap();
        let (usage, cores, changed) = base.advance(now);
        assert_eq!(usage, 50.0);
        assert!(changed);
        assert_eq!(cores, [25.0, 0.0]);
        let again = Counters::parse("cpu 42 0 0 88\ncpu30 26 0 0 54\ncpu2 88 0 0 99").unwrap();
        assert_eq!(base.advance(again).1, [0.0, 10.0]);
        let reordered = Counters::parse("cpu 44 0 0 96\ncpu30 26 0 0 55\ncpu2 89 0 0 100").unwrap();
        assert!(!base.advance(reordered).2);
    }

    #[test]
    fn preserve_positions_and_never_double_count_guest_or_overflow() {
        let got = ticks("10 20 30 40 50 60 70 80 90 100").unwrap();
        assert_eq!((got.active, got.total), (270, 360));
        assert!(ticks("10 broken 30 40 50 60").is_none());
        assert!(ticks("18446744073709551615 1 1 2").is_none());
        assert!(Counters::parse("cpu1 11 22 33 44").is_err());
        assert!(Counters::parse("cpu 0 0 0 1\ncpu4 0 0 0 1\ncpu4 0 0 0 1").is_err());
        let got = Counters::parse("cpu\t2 4 4 1\ncpu7 1 b 3 4\ncpu10 1 2 3 4").unwrap();
        assert_eq!(got.cores.keys().copied().collect::<Vec<_>>(), [10]);
    }
}
