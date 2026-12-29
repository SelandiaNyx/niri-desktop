//! Canonical CPU lists shared by the read-only probe and the typed helper.
//! Sparse CPU numbers stay intact. Reject oversized hosts, overlaps, clipping
//! and unavailable CPUs before a write. An empty *configured* list means inherit.

use super::Error;
use rustix::thread::CpuSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Mask(pub(super) Vec<u32>);

fn index(s: &str) -> Result<u32, Error> {
    let id = crate::priority::number::<u32>(s).map_err(|_| Error::Invalid)?;
    if id as usize >= CpuSet::MAX_CPU {
        return Err(Error::Unsupported);
    }
    Ok(id)
}

impl Mask {
    pub(super) fn parse(spec: &str) -> Result<Self, Error> {
        if spec.is_empty() || spec.len() > 4095 {
            return Err(Error::Invalid);
        }
        let mut ids = Vec::new();
        for run in spec.split(',') {
            let (first, last) = if let Some((a, b)) = run.split_once('-') {
                let (lo, hi) = (index(a)?, index(b)?);
                if lo >= hi {
                    return Err(Error::Invalid);
                }
                (lo, hi)
            } else {
                let id = index(run)?;
                (id, id)
            };
            if ids.last().is_some_and(|&n| n >= first) {
                return Err(Error::Invalid);
            }
            ids.extend(first..=last);
        }
        Ok(Self(ids))
    }

    pub(super) fn select(ids: &[u32], allowed: &[u32]) -> Result<Self, Error> {
        if ids.is_empty()
            || ids.len() > CpuSet::MAX_CPU
            || ids
                .iter()
                .any(|&id| id as usize >= CpuSet::MAX_CPU || allowed.binary_search(&id).is_err())
            || ids.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(Error::Restricted);
        }
        Ok(Self(ids.to_vec()))
    }

    pub(super) fn text(&self) -> String {
        let mut runs = Vec::new();
        let mut ids = self.0.iter().copied().peekable();
        while let Some(start) = ids.next() {
            let mut end = start;
            while ids.peek() == Some(&(end + 1)) {
                ids.next();
                end += 1;
            }
            runs.push(if start == end {
                start.to_string()
            } else {
                format!("{start}-{end}")
            });
        }
        runs.join(",")
    }

    pub(super) fn set(&self) -> CpuSet {
        let mut set = CpuSet::new();
        for &id in &self.0 {
            // parse/select validate the libc bound before constructing Mask.
            set.set(id as usize);
        }
        set
    }
}
