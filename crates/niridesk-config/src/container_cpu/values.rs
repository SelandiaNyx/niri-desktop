//! Canonical kernel values, not shell arguments. Quotas use integral μs
//! and are compared as rational numbers, even with different parent periods.
//! Do not round a time slice up or manufacture indices for sparse machines.

use super::LIMIT;

pub(super) fn number<T: std::str::FromStr + ToString>(s: &str) -> Option<T> {
    let value = s.parse::<T>().ok()?;
    (s.bytes().all(|b| b.is_ascii_digit()) && value.to_string() == s).then_some(value)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Mask {
    pub text: String,
    pub ids: Vec<u32>,
}

impl Mask {
    pub fn parse(text: &str) -> Option<Self> {
        // Bound expansion before allocating ranges. Linux prints a canonical
        // list of ascending, non-overlapping runs, with no leading zeroes.
        if text.len() > LIMIT - 8 {
            return None;
        }
        let mut ids: Vec<u32> = Vec::new();
        for part in text.split(',') {
            let (start, end) = match part.split_once('-') {
                Some((a, b)) => {
                    let (a, b) = (number::<u32>(a)?, number::<u32>(b)?);
                    if a >= b {
                        return None;
                    }
                    (a, b)
                }
                None => {
                    let a = number::<u32>(part)?;
                    (a, a)
                }
            };
            if end >= 1_048_576
                || ids.last().is_some_and(|previous| start <= previous + 1)
                || end - start + 1 > 65536 - ids.len() as u32
            {
                return None;
            }
            ids.extend(start..=end);
        }
        Some(Self {
            text: text.to_owned(),
            ids,
        })
    }

    pub fn within(&self, ceiling: &Self) -> bool {
        self.ids
            .iter()
            .all(|i| ceiling.ids.binary_search(i).is_ok())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Quota {
    pub micros: Option<u64>,
    pub period: u64,
}

impl Quota {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let (raw, period) = text.split_once(' ')?;
        let period = number(period)?;
        if !(1000..=1_000_000).contains(&period) {
            return None;
        }
        let micros = match raw {
            "max" => None,
            _ => Some(number(raw).filter(|x| *x >= 1000 && *x <= i64::MAX as u64 / 1000)?),
        };
        Some(Self { micros, period })
    }

    pub(super) fn less(&self, other: &Self) -> bool {
        match (self.micros, other.micros) {
            (Some(a), Some(b)) => {
                u128::from(a) * u128::from(other.period) < u128::from(b) * u128::from(self.period)
            }
            (Some(_), None) => true,
            _ => false,
        }
    }
}

/// Empty cores means inheritance, not the empty set. Unlimited and inherited
/// values can only be restored from the successfully installed receipt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Limit {
    Cores(String),
    Time(Option<u64>),
}

impl Limit {
    pub fn encode(&self) -> String {
        match self {
            Self::Cores(list) => format!("cpus:{list}"),
            Self::Time(None) => "time:max".into(),
            Self::Time(Some(n)) => format!("time:{n}"),
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > LIMIT {
            return None;
        }
        match text.split_once(':')? {
            ("cpus", "") => Some(Self::Cores(String::new())),
            ("cpus", s) => Some(Self::Cores(Mask::parse(s)?.text)),
            ("time", "max") => Some(Self::Time(None)),
            ("time", micros) => Some(Self::Time(Some(number(micros)?))),
            _ => None,
        }
    }

    pub(super) fn field(&self) -> &'static str {
        match self {
            Self::Cores(_) => "cpuset.cpus",
            Self::Time(_) => "cpu.max",
        }
    }

    pub(super) fn write_value(&self) -> String {
        // cpu.max accepts a single first token, preserving the live period.
        // A single newline clears an inherited cpuset request.
        match self {
            Self::Cores(raw) => format!("{raw}\n"),
            Self::Time(Some(raw)) => format!("{raw}\n"),
            Self::Time(None) => "max\n".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_aliases_partial_ranges_injection_and_pathological_expansion() {
        assert!(
            Mask::parse("2,5-7")
                .unwrap()
                .within(&Mask::parse("0-3,5-8").unwrap())
        );
        for s in [
            "",
            "1-1",
            "1,2",
            "0-3,2",
            "4-2",
            "1-",
            "-1",
            "001",
            "1\n",
            "0-4194304",
            "+2",
            "0-65536",
            "0:2",
            "0-4294967295",
        ] {
            assert!(Mask::parse(s).is_none(), "{s:?}");
        }
        assert!(Limit::parse("time:2000 10000").is_none());
        assert!(Limit::parse("cpus:0\ncpu.max").is_none());
        assert_eq!(Limit::parse("cpus:").unwrap().write_value(), "\n");
        assert_eq!(Limit::parse("time:max").unwrap().write_value(), "max\n");
    }

    #[test]
    fn finite_ancestor_and_leaf_with_distinct_periods_compare_without_rounding() {
        let parse = |s| Quota::parse(s).unwrap();
        assert!(parse("1000 3001").less(&parse("33334 100000")));
        assert!(!parse("1000 3000").less(&parse("33333 100000")));
        assert!(parse("100000 100000").less(&parse("max 10000")));
        assert!(!parse("max 100000").less(&parse("max 10000")));
        for raw in [
            "0 1000",
            "max 2000000",
            "max 999",
            "-1 1000",
            "999 1000",
            "max",
            "2000 1000 extra",
            "1000  1000",
        ] {
            assert!(Quota::parse(raw).is_none(), "{raw}");
        }
    }
}
