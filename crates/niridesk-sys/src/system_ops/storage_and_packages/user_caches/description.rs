//! Accept only recognizable, self-contained freedesktop home trash metadata.
//! Never resolve, retain or expose the original path. Missing or ambiguous
//! fields leave both files untouched, including unknown date formats.

pub(super) fn valid(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut lines = text.lines();
    if lines.next() != Some("[Trash Info]") {
        return false;
    }
    let (mut path, mut date) = (false, false);
    for line in lines.filter(|s| !s.is_empty() && !s.starts_with('#')) {
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        match key {
            "Path" if !path && absolute(value.as_bytes()) => path = true,
            "DeletionDate" if !date && timestamp(value.as_bytes()) => date = true,
            "Path" | "DeletionDate" => return false,
            _ if key.is_empty()
                || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                || value.chars().any(char::is_control) =>
            {
                return false;
            }
            _ => {}
        }
    }
    path && date
}

fn absolute(mut path: &[u8]) -> bool {
    if path.len() < 2 || !path.starts_with(b"/") {
        return false;
    }
    while let Some((&b, rest)) = path.split_first() {
        if b == b'%' {
            let [hi, lo, tail @ ..] = rest else {
                return false;
            };
            if !hi.is_ascii_hexdigit() || !lo.is_ascii_hexdigit() || (*hi, *lo) == (b'0', b'0') {
                return false;
            }
            path = tail;
        } else if !b.is_ascii_graphic() {
            return false;
        } else {
            path = rest;
        }
    }
    true
}

fn timestamp(s: &[u8]) -> bool {
    // Home trash stores wall-clock time without a zone. Validate the fixed
    // form conservatively. No date sorting or time-zone conversion is needed.
    if !matches!(
        s,
        [
            _,
            _,
            _,
            _,
            b'-',
            _,
            _,
            b'-',
            _,
            _,
            b'T',
            _,
            _,
            b':',
            _,
            _,
            b':',
            _,
            _
        ]
    ) || !s
        .iter()
        .enumerate()
        .all(|(i, b)| matches!(i, 4 | 7 | 10 | 13 | 16) || b.is_ascii_digit())
    {
        return false;
    }
    let pair = |i: usize| u32::from(s[i] - b'0') * 10 + u32::from(s[i + 1] - b'0');
    let year = pair(0) * 100 + pair(2);
    let days = match pair(5) {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(400) || (year.is_multiple_of(4) && !year.is_multiple_of(100)) => {
            29
        }
        2 => 28,
        _ => return false,
    };
    year > 0 && (1..=days).contains(&pair(8)) && pair(11) < 24 && pair(14) < 60 && pair(17) < 60
}

#[test]
fn paired_header_and_unique_escaped_absolute_path_are_required() {
    let ok = "[Trash Info]\r\nPath=/var/file%20%A2\r\nDeletionDate=2024-02-29T01:33:08\r\n";
    assert!(valid(ok.as_bytes()));
    for sample in [
        format!("{ok}Path=/other"),
        format!("{ok}DeletionDate=2024-02-29T01:33:08"),
        ok.replace("2024", "2023"),
        ok.replace("Trash Info", "Other"),
        ok.replace("/var/", ""),
        ok.replace("%20", "%00"),
        ok.replace("%A2", "%"),
        ok.replace("01:33", "24:59"),
        ok.replace("file", "f\0ile"),
        ok.replace("Path", "Path "),
    ] {
        assert!(!valid(sample.as_bytes()));
    }
}
