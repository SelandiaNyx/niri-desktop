//! Overflow-safe, allocation-bounded parser and compact formatter for Linux kernel cpulist
//! strings (e.g. `"0-7,12,14-15"`).
//!
//! - **What this file owns**: Pure string <-> `Vec<u32>` conversion for cpulist notation.
//! - **Explicitly does NOT own**: Sysfs reads, topology classification, or `sched_setaffinity`.
//! - **Safety invariant**: Bounds both individual range spans (`<= 4096`) and total emitted CPU
//!   entries (`<= 8192`) so malformed or repeated ranges cannot exhaust memory or overflow.

const MAX_CPULIST_RANGE_SPAN: u32 = 4096;
const MAX_CPULIST_ENTRIES: usize = 8192;

/// Parse a Linux kernel cpulist string (e.g. `"0-7,12,14-15"`) into sorted unique CPU IDs.
pub fn parse_linux_cpulist(spec: &str) -> Vec<u32> {
    let mut out = Vec::new();
    for part in spec.trim().split(',').take(MAX_CPULIST_ENTRIES) {
        if out.len() >= MAX_CPULIST_ENTRIES {
            break;
        }
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        if let Some((a, b)) = p.split_once('-') {
            if let (Ok(start), Ok(end)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>())
                && start <= end
                && end.saturating_sub(start) <= MAX_CPULIST_RANGE_SPAN
            {
                let remaining = MAX_CPULIST_ENTRIES.saturating_sub(out.len());
                for id in (start..=end).take(remaining) {
                    out.push(id);
                }
            }
        } else if let Ok(single) = p.parse::<u32>() {
            out.push(single);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Format CPU IDs into compact Linux cpulist notation (e.g. `&[0,1,2,3,8,9]` -> `"0-3,8-9"`).
pub fn format_linux_cpulist(cpus: &[u32]) -> String {
    let mut sorted = cpus.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    let Some((&first, rest)) = sorted.split_first() else {
        return String::new();
    };

    let mut ranges: Vec<String> = Vec::new();
    let mut start = first;
    let mut prev = first;
    for &id in rest {
        if id == prev.saturating_add(1) && id != prev {
            prev = id;
        } else {
            push_range(&mut ranges, start, prev);
            start = id;
            prev = id;
        }
    }
    push_range(&mut ranges, start, prev);
    ranges.join(",")
}

fn push_range(ranges: &mut Vec<String>, start: u32, end: u32) {
    if start == end {
        ranges.push(start.to_string());
    } else {
        ranges.push(format!("{start}-{end}"));
    }
}
