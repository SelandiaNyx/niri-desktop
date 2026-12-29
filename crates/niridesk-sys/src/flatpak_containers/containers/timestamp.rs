//! Compare RFC3339 timestamps returned by Docker and Podman. CLI JSON uses
//! variable fractional precision, log stamps are padded to nanoseconds. Treat
//! offset-only or rendering changes as the same instant, never a restart.
//! This is not a general date parser. Reject unknown shapes and leap seconds.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Moment {
    seconds: i64,
    nanos: u32,
}

fn number(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || bytes.len() > 9 || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(bytes.iter().fold(0, |n, &b| n * 10 + u32::from(b - b'0')))
}

impl Moment {
    pub fn is_zero(self) -> bool {
        self.seconds == 0 && self.nanos == 0
    }

    pub fn parse(text: &str) -> Option<Self> {
        let b = text.as_bytes();
        if b.len() < 20
            || b[4] != b'-'
            || b[7] != b'-'
            || b[10] != b'T'
            || b[13] != b':'
            || b[16] != b':'
        {
            return None;
        }
        let year = number(&b[..4])?;
        let month = number(&b[5..7])?;
        let day = number(&b[8..10])?;
        let hour = number(&b[11..13])?;
        let minute = number(&b[14..16])?;
        let second = number(&b[17..19])?;
        if year == 0 || !(1..=12).contains(&month) || hour >= 24 || minute >= 60 || second >= 60 {
            return None;
        }
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let days_in_month = [
            31,
            28 + u32::from(leap),
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ];
        let index = month as usize - 1;
        if day == 0 || day > days_in_month[index] {
            return None;
        }

        let suffix = &b[19..];
        let (fraction, offset) = if let Some(fraction) = suffix.strip_suffix(b"Z") {
            (fraction, 0)
        } else {
            let (fraction, zone) = suffix.split_at_checked(suffix.len().checked_sub(6)?)?;
            let sign = match zone[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let hours = number(&zone[1..3])?;
            let minutes = number(&zone[4..])?;
            if zone[3] != b':' || hours >= 24 || minutes >= 60 {
                return None;
            }
            (fraction, sign * i64::from(hours * 3600 + minutes * 60))
        };
        let nanos = if fraction.is_empty() {
            0
        } else {
            let digits = fraction.strip_prefix(b".")?;
            number(digits)? * 10_u32.pow(9 - digits.len() as u32)
        };
        // Go's time.Time zero is Gregorian 0001-01-01T00:00:00Z. Counts fit
        // comfortably in u32 for the four-digit years accepted above.
        let y = year - 1;
        let days =
            365 * y + y / 4 - y / 100 + y / 400 + days_in_month[..index].iter().sum::<u32>() + day
                - 1;
        let seconds =
            i64::from(days) * 86400 + i64::from(hour * 3600 + minute * 60 + second) - offset;
        (seconds >= 0).then_some(Self { seconds, nanos })
    }
}

#[cfg(test)]
mod tests {
    use super::Moment;

    #[test]
    fn equivalent_offsets_fractions_and_rollovers_do_not_fake_a_restart() {
        let first = Moment::parse("2024-03-01T00:00:00.000000000Z").unwrap();
        assert_eq!(Moment::parse("2024-02-29T19:00:00-05:00"), Some(first));
        assert_eq!(Moment::parse("2024-03-01T08:00:00.0+08:00"), Some(first));
        assert!(Moment::parse("2024-03-01T00:00:00.000000001Z").unwrap() > first);
        assert!(Moment::parse("0001-01-01T00:00:00Z").unwrap().is_zero());
        for bad in [
            "",
            "0",
            "2024-02-30T01:00:00Z",
            "2023-02-29T01:00:00Z",
            "2024-02-29T01:00:00.",
            "2024-02-29T01:00:00.Z",
            "2024-02-29T01:00:00.0000000000Z",
            "2024-02-29T01:00:00+25:00",
            "2024-02-29T25:00:00Z",
            "2024-02-29T01:00:00x",
        ] {
            assert_eq!(Moment::parse(bad), None, "{bad:?}");
        }
    }
}
