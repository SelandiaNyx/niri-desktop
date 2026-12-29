//! Parse the fixed "settings" object produced by pw-metadata -n settings 0.
//! Only complete, unambiguous integer fields can authorize a change. In
//! particular, a missing force setting does not mean "automatic".
use super::ClockIssue;
use ClockIssue::Invalid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Reading {
    pub id: u32,
    pub rate: u32,
    pub force_rate: Option<u32>,
    pub quantum: u32,
    pub min: u32,
    pub max: u32,
    pub forced: Option<u32>,
}

fn number(s: &str) -> Result<u32, ClockIssue> {
    let n = s.parse::<u32>().map_err(|_| Invalid)?;
    if n.to_string() != s {
        return Err(Invalid);
    }
    Ok(n)
}

fn forced(n: u32) -> Option<u32> {
    (n != 0).then_some(n)
}

impl Reading {
    pub fn accepts(self, quantum: Option<u32>) -> bool {
        quantum.is_none_or(|n| (self.min..=self.max).contains(&n))
    }

    pub fn with(self, forced: Option<u32>) -> Self {
        Self { forced, ..self }
    }

    pub fn parse(raw: &str) -> Result<Self, ClockIssue> {
        let mut lines = raw.lines();
        let id = number(
            lines
                .next()
                .and_then(|s| s.strip_prefix("Found \"settings\" metadata "))
                .ok_or(Invalid)?,
        )?;
        let mut values = [None; 6];
        for line in lines {
            // CLI strings are printed without quoting embedded newlines.
            // Reject non-records, unrelated IDs and duplicate clock keys,
            // including a second metadata object named "settings".
            let (key, rest) = line
                .strip_prefix("update: id:0 key:'")
                .and_then(|s| s.split_once("' value:'"))
                .ok_or(Invalid)?;
            let (value, ty) = rest.split_once("' type:'").ok_or(Invalid)?;
            let ty = ty.strip_suffix('\'').ok_or(Invalid)?;
            if key.is_empty()
                || !key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                || value.contains('\'')
                || ty.contains('\'')
                || line.chars().any(char::is_control)
            {
                return Err(Invalid);
            }
            let index = match key {
                "clock.rate" => 0,
                "clock.force-rate" => 1,
                "clock.quantum" => 2,
                "clock.force-quantum" => 3,
                "clock.min-quantum" => 4,
                "clock.max-quantum" => 5,
                _ => continue,
            };
            if !matches!(ty, "" | "(null)") || values[index].replace(number(value)?).is_some() {
                return Err(Invalid);
            }
        }
        let [
            Some(rate),
            Some(force_rate),
            Some(quantum),
            Some(force),
            Some(min),
            Some(max),
        ] = values
        else {
            return Err(Invalid);
        };
        let reading = Self {
            id,
            rate,
            force_rate: forced(force_rate),
            quantum,
            min,
            max,
            forced: forced(force),
        };
        // PipeWire uses signed ints internally. Preserve non-preset values
        // for undo, but never accept an original we could not restore.
        if rate == 0
            || min == 0
            || [rate, force_rate, max]
                .into_iter()
                .any(|n| n > i32::MAX as u32)
            || !reading.accepts(Some(quantum))
            || !reading.accepts(reading.forced)
        {
            return Err(Invalid);
        }
        Ok(reading)
    }
}
