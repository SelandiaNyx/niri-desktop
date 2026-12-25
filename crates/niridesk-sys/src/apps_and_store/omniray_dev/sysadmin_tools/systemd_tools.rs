//! Offline Linux/systemd exit status lookup and `OnCalendar=` schedule calculator.
//!
//! - **What this file owns**:
//!   - `eval_exit_status`: POSIX/Bash (`0,1,2,126,127,128,255`), `sysexits.h` (`64..=78`), signal
//!     exits (`128 + N` for `N in 1..=64`), and systemd `EXIT_*` (`200..=243`), numeric & keyword.
//!   - `eval_oncalendar` / `eval_oncalendar_at`: `systemd.time(7)` `OnCalendar=` humanizer and
//!     bounded 8-year next-fire calculator (shorthands, ISO weekdays `Mon=1..Sun=7`, `*`, `..`, `/`, `,`).
//! - **Explicitly does NOT own**: Spawning `systemd-analyze`, unit file I/O, or launcher UI.
//! - **Reuse & invariants**: Reuses `omniray_eval::{days_from_civil, weekday_from_unix_days}` and
//!   `omniray_snippets::unix_secs_to_ymd_hms` (crate's `civil_from_days`). Zero panics/`unsafe`.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::apps_and_store::omniray_eval::{
    OmniEvalResult, days_from_civil, weekday_from_unix_days,
};
use crate::apps_and_store::omniray_snippets::{local_tz_offset_secs, unix_secs_to_ymd_hms};

const MAX_EXIT_QUERY_BYTES: usize = 64;
const MAX_ONCAL_BYTES: usize = 128;
const MAX_ONCAL_LIST: usize = 32;
const ISO_DOW: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

// Verified against `/usr/include/sysexits.h` and `systemd-analyze exit-status`.
const STANDARD_EXITS: &[(u16, &str, &str, &str)] = &[
    (0, "OK", "POSIX / libc", "Successful termination"), (1, "FAILURE", "POSIX / Bash", "General catchall error"),
    (2, "INVALIDARGUMENT", "Bash / LSB", "Misuse of shell builtins or invalid argument"),
    (64, "EX_USAGE", "sysexits.h", "Command line usage error"), (65, "EX_DATAERR", "sysexits.h", "Data format error"),
    (66, "EX_NOINPUT", "sysexits.h", "Cannot open input"), (67, "EX_NOUSER", "sysexits.h", "Addressee unknown"),
    (68, "EX_NOHOST", "sysexits.h", "Host name unknown"), (69, "EX_UNAVAILABLE", "sysexits.h", "Service unavailable"),
    (70, "EX_SOFTWARE", "sysexits.h", "Internal software error"), (71, "EX_OSERR", "sysexits.h", "System error (cannot fork)"),
    (72, "EX_OSFILE", "sysexits.h", "Critical OS file missing"), (73, "EX_CANTCREAT", "sysexits.h", "Cannot create output file"),
    (74, "EX_IOERR", "sysexits.h", "Input/output error"), (75, "EX_TEMPFAIL", "sysexits.h", "Temporary failure; retry"),
    (76, "EX_PROTOCOL", "sysexits.h", "Remote protocol error"), (77, "EX_NOPERM", "sysexits.h", "Permission denied"),
    (78, "EX_CONFIG", "sysexits.h", "Configuration error"),
    (126, "NOT_EXECUTABLE", "POSIX / Bash", "Command invoked cannot execute"),
    (127, "NOT_FOUND", "POSIX / Bash", "Command not found"),
    (128, "INVALID_EXIT", "Bash", "Invalid argument to exit"),
    (255, "EXCEPTION", "Bash / systemd", "Exit status out of range or uncaught exception"),
];

const SYSTEMD_EXITS: &[(u16, &str, &str)] = &[
    (200, "CHDIR", "Failed to change WorkingDirectory="), (201, "NICE", "Failed to set process Nice="),
    (202, "FDS", "Failed to close unwanted file descriptors"), (203, "EXEC", "Failed to execute command"),
    (204, "MEMORY", "Failed to set up memory parameters"), (205, "LIMITS", "Failed to apply Limit*="),
    (206, "OOM_ADJUST", "Failed to apply OOMScoreAdjust="), (207, "SIGNAL_MASK", "Failed to set signal mask"),
    (208, "STDIN", "Failed to set up StandardInput="), (209, "STDOUT", "Failed to set up StandardOutput="),
    (210, "CHROOT", "Failed to change RootDirectory="), (211, "IOPRIO", "Failed to set I/O priority"),
    (212, "TIMERSLACK", "Failed to set timer slack"), (213, "SECUREBITS", "Failed to set kernel securebits"),
    (214, "SETSCHEDULER", "Failed to set CPU scheduler"), (215, "CPUAFFINITY", "Failed to set CPU affinity"),
    (216, "GROUP", "Failed to set Group="), (217, "USER", "Failed to set User="),
    (218, "CAPABILITIES", "Failed to apply Linux capabilities"), (219, "CGROUP", "Failed to set up cgroup"),
    (220, "SETSID", "Failed to create a new session"), (221, "CONFIRM", "Aborted by user confirmation"),
    (222, "STDERR", "Failed to set up StandardError="), (224, "PAM", "Failed to open PAMName= session"),
    (225, "NETWORK", "Failed to set up network namespace"), (226, "NAMESPACE", "Failed to set up mount namespace"),
    (227, "NO_NEW_PRIVILEGES", "Failed to apply NoNewPrivileges="), (228, "SECCOMP", "Failed to apply seccomp filter"),
    (229, "SELINUX_CONTEXT", "Failed to apply SELinux context"), (230, "PERSONALITY", "Failed to set personality"),
    (231, "APPARMOR", "Failed to apply AppArmor profile"), (232, "ADDRESS_FAMILIES", "Failed to apply address families"),
    (233, "RUNTIME_DIRECTORY", "Failed to set up RuntimeDirectory="), (235, "CHOWN", "Failed to chown paths"),
    (236, "SMACK_PROCESS_LABEL", "Failed to apply SMACK label"), (237, "KEYRING", "Failed to set up keyring"),
    (238, "STATE_DIRECTORY", "Failed to set up StateDirectory="), (239, "CACHE_DIRECTORY", "Failed to set up CacheDirectory="),
    (240, "LOGS_DIRECTORY", "Failed to set up LogsDirectory="), (241, "CONFIGURATION_DIRECTORY", "Failed to set up ConfigurationDirectory="),
    (242, "NUMA_POLICY", "Failed to apply NUMAPolicy="), (243, "CREDENTIALS", "Failed to set up LoadCredential="),
];

const SIGNAL_EXITS: &[(u16, &str, &str)] = &[
    (1, "SIGHUP", "Hangup / terminal closed"), (2, "SIGINT", "Interrupted from keyboard (Ctrl+C)"),
    (3, "SIGQUIT", "Quit with core dump"), (4, "SIGILL", "Illegal CPU instruction"),
    (5, "SIGTRAP", "Trace/breakpoint trap"), (6, "SIGABRT", "Aborted via abort()"),
    (7, "SIGBUS", "Bus error"), (8, "SIGFPE", "Floating-point exception"),
    (9, "SIGKILL", "Killed forcibly (often OOM Killer)"), (10, "SIGUSR1", "User-defined signal 1"),
    (11, "SIGSEGV", "Segmentation fault"), (12, "SIGUSR2", "User-defined signal 2"),
    (13, "SIGPIPE", "Broken pipe"), (14, "SIGALRM", "Alarm timer expired"),
    (15, "SIGTERM", "Graceful termination request"), (16, "SIGSTKFLT", "Coprocessor stack fault"),
    (17, "SIGCHLD", "Child stopped or terminated"), (18, "SIGCONT", "Continued after stop"),
    (19, "SIGSTOP", "Stopped forcibly"), (20, "SIGTSTP", "Stopped from terminal (Ctrl+Z)"),
    (21, "SIGTTIN", "Background terminal read"), (22, "SIGTTOU", "Background terminal write"),
    (23, "SIGURG", "Urgent socket condition"), (24, "SIGXCPU", "CPU time limit exceeded"),
    (25, "SIGXFSZ", "File size limit exceeded"), (26, "SIGVTALRM", "Virtual timer expired"),
    (27, "SIGPROF", "Profiling timer expired"), (28, "SIGWINCH", "Terminal window resize"),
    (29, "SIGIO", "I/O now possible"), (30, "SIGPWR", "Power failure"),
    (31, "SIGSYS", "Bad system call (seccomp)"),
];

fn fmt_exit(code: u16, name: &str, src: &str, desc: &str) -> OmniEvalResult {
    let display = if src == "systemd" { format!("EXIT_{name}") } else { name.to_string() };
    OmniEvalResult {
        primary_output: format!("{code} · {display}"),
        subtitle: format!("{src} exit status · {desc}"),
        color: None,
    }
}

fn fmt_sig_exit(sig: u16) -> Option<OmniEvalResult> {
    if !(1..=64).contains(&sig) { return None; }
    let code = 128 + sig;
    if let Some((_, name, desc)) = SIGNAL_EXITS.iter().find(|(n, _, _)| *n == sig) {
        return Some(OmniEvalResult {
            primary_output: format!("{code} · {name} (128+{sig})"),
            subtitle: format!("Signal exit (128 + {sig}) · {desc}"),
            color: None,
        });
    }
    let (name, desc) = match sig {
        32 | 33 => ("NPTL_RESERVED".to_string(), "Reserved glibc/NPTL internal real-time signal"),
        34 => ("SIGRTMIN".to_string(), "Minimum POSIX real-time signal"),
        64 => ("SIGRTMAX".to_string(), "Maximum POSIX real-time signal"),
        _ => (format!("SIGRTMIN+{}", sig - 34), "POSIX real-time signal"),
    };
    Some(OmniEvalResult {
        primary_output: format!("{code} · {name} (128+{sig})"),
        subtitle: format!("Signal exit (128 + {sig}) · {desc}"),
        color: None,
    })
}

/// Evaluate `exit <code>` / `exit <keyword>` offline.
pub(in crate::apps_and_store::omniray_dev) fn eval_exit_status(arg: &str) -> Option<OmniEvalResult> {
    let q = arg.trim();
    if q.is_empty() || q.len() > MAX_EXIT_QUERY_BYTES { return None; }
    if q.bytes().all(|b| b.is_ascii_digit()) {
        let code: u16 = q.parse().ok()?;
        if code > 255 { return None; }
        if let Some((c, n, s, d)) = STANDARD_EXITS.iter().find(|(c, _, _, _)| *c == code) {
            return Some(fmt_exit(*c, n, s, d));
        }
        if let Some((c, n, d)) = SYSTEMD_EXITS.iter().find(|(c, _, _)| *c == code) {
            return Some(fmt_exit(*c, n, "systemd", d));
        }
        return if (129..=192).contains(&code) { fmt_sig_exit(code - 128) } else { None };
    }

    let up = q.to_ascii_uppercase();
    let norm = up.strip_prefix("EXIT_").or_else(|| up.strip_prefix("EX_")).unwrap_or(&up);
    if norm == "OOM" { return fmt_sig_exit(9); }
    let with_sig = if up.starts_with("SIG") { up.clone() } else { format!("SIG{up}") };
    if let Some((c, n, s, d)) = STANDARD_EXITS.iter().find(|(_, n, _, _)| *n == up || n.strip_prefix("EX_").unwrap_or(n) == norm) {
        return Some(fmt_exit(*c, n, s, d));
    }
    if let Some((c, n, d)) = SYSTEMD_EXITS.iter().find(|(_, n, _)| *n == norm) {
        return Some(fmt_exit(*c, n, "systemd", d));
    }
    if let Some((sig, _, _)) = SIGNAL_EXITS.iter().find(|(_, n, _)| *n == up || *n == with_sig) {
        return fmt_sig_exit(*sig);
    }
    if let Some((c, n, d)) = SYSTEMD_EXITS.iter().find(|(_, n, _)| n.contains(norm)) {
        return Some(fmt_exit(*c, n, "systemd", d));
    }
    if let Some((c, n, s, d)) = STANDARD_EXITS.iter().find(|(_, n, _, _)| n.contains(norm)) {
        return Some(fmt_exit(*c, n, s, d));
    }
    if let Some((sig, _, _)) = SIGNAL_EXITS.iter().find(|(_, n, _)| n.contains(&up)) {
        return fmt_sig_exit(*sig);
    }
    let low = q.to_ascii_lowercase();
    if let Some((c, n, d)) = SYSTEMD_EXITS.iter().find(|(_, _, d)| d.to_ascii_lowercase().contains(&low)) {
        return Some(fmt_exit(*c, n, "systemd", d));
    }
    if let Some((c, n, s, d)) = STANDARD_EXITS.iter().find(|(_, _, _, d)| d.to_ascii_lowercase().contains(&low)) {
        return Some(fmt_exit(*c, n, s, d));
    }
    SIGNAL_EXITS.iter().find(|(_, _, d)| d.to_ascii_lowercase().contains(&low)).and_then(|(s, _, _)| fmt_sig_exit(*s))
}

struct OnCalSpec {
    dow_raw: String,
    dow_bits: u64,
    year_raw: String,
    year_atoms: Vec<(u32, u32, u32)>,
    month: (String, u64),
    day: (String, u64),
    hour: (String, u64),
    minute: (String, u64),
    second: (String, u64),
    label: Option<&'static str>,
}

fn bit_match(bits: u64, val: u32) -> bool { val < 64 && (bits & (1_u64 << val)) != 0 }

fn parse_u32_in(tok: &str, min: u32, max: u32) -> Option<u32> {
    if tok.is_empty() || !tok.bytes().all(|b| b.is_ascii_digit()) { return None; }
    let v: u32 = tok.parse().ok()?;
    (v >= min && v <= max).then_some(v)
}

fn parse_spec_atoms(raw: &str, min: u32, max: u32, max_items: usize) -> Option<Vec<(u32, u32, u32)>> {
    let parts: Vec<&str> = raw.split(',').collect();
    if parts.is_empty() || parts.len() > max_items { return None; }
    let max_step = max.checked_sub(min)?.checked_add(1)?;
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        let (lhs, step) = match part.split_once('/') {
            Some((l, r)) => (l, parse_u32_in(r, 1, max_step)?),
            None => (part, 1),
        };
        let (s, e) = if lhs == "*" {
            (min, max)
        } else if let Some((a, b)) = lhs.split_once("..") {
            let (sa, sb) = (parse_u32_in(a, min, max)?, parse_u32_in(b, min, max)?);
            if sa > sb { return None; }
            (sa, sb)
        } else {
            let v = parse_u32_in(lhs, min, max)?;
            // In `systemd.time(7)`, `00/4` starts at 0 and repeats through `max`.
            (v, if part.contains('/') { max } else { v })
        };
        out.push((s, e, step));
    }
    Some(out)
}

fn parse_bitfield(raw: &str, min: u32, max: u32) -> Option<(String, u64)> {
    let mut bits = 0_u64;
    for (s, e, step) in parse_spec_atoms(raw, min, max, MAX_ONCAL_LIST)? {
        let mut cur = s;
        while cur <= e {
            bits |= 1_u64 << cur;
            match cur.checked_add(step) { Some(n) => cur = n, None => break }
        }
    }
    (bits != 0).then(|| (raw.to_string(), bits))
}

fn parse_dow_field(raw: &str) -> Option<(String, u64)> {
    let dow_id = |t: &str| match t.to_ascii_lowercase().as_str() {
        "mon" | "monday" => Some(1_u32), "tue" | "tuesday" => Some(2),
        "wed" | "wednesday" => Some(3), "thu" | "thursday" => Some(4),
        "fri" | "friday" => Some(5), "sat" | "saturday" => Some(6),
        "sun" | "sunday" => Some(7), _ => None,
    };
    let parts: Vec<&str> = raw.split(',').collect();
    if parts.is_empty() || parts.len() > MAX_ONCAL_LIST { return None; }
    let mut bits = 0_u64;
    for p in parts {
        if let Some((a, b)) = p.split_once("..") {
            let (s, e) = (dow_id(a)?, dow_id(b)?);
            if s > e { return None; }
            for d in s..=e { bits |= 1_u64 << d; }
        } else {
            bits |= 1_u64 << dow_id(p)?;
        }
    }
    (bits != 0).then(|| (raw.to_string(), bits))
}

fn expand_shorthand(raw: &str) -> Option<(&'static str, &'static str)> {
    match raw.to_ascii_lowercase().as_str() {
        "minutely" => Some(("*-*-* *:*:00", "Every minute")),
        "hourly" => Some(("*-*-* *:00:00", "Every hour")),
        "daily" => Some(("*-*-* 00:00:00", "Daily at 00:00:00")),
        "weekly" => Some(("Mon *-*-* 00:00:00", "Weekly (Mon) at 00:00:00")),
        "monthly" => Some(("*-*-01 00:00:00", "Monthly (day 01) at 00:00:00")),
        "quarterly" => Some(("*-01,04,07,10-01 00:00:00", "Quarterly (Jan/Apr/Jul/Oct 1)")),
        "semiannually" | "semi-annually" => Some(("*-01,07-01 00:00:00", "Semiannually (Jan/Jul 1)")),
        "yearly" | "annually" => Some(("*-01-01 00:00:00", "Yearly (Jan 1) at 00:00:00")),
        _ => None,
    }
}

fn parse_oncalendar(input: &str) -> Option<OnCalSpec> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ONCAL_BYTES { return None; }
    let (expr, label) = match expand_shorthand(trimmed) {
        Some((e, l)) => (e, Some(l)),
        None => (trimmed, None),
    };
    let toks: Vec<&str> = expr.split_whitespace().collect();
    let (dow_s, date_s, time_s) = match toks.as_slice() {
        [x] if x.contains(':') => (None, "*-*-*", *x),
        [x] if x.contains('-') => (None, *x, "00:00:00"),
        [x] => (Some(*x), "*-*-*", "00:00:00"),
        [a, b] if !a.contains(':') && b.contains(':') && a.contains('-') => (None, *a, *b),
        [a, b] if !a.contains(':') && b.contains(':') => (Some(*a), "*-*-*", *b),
        [a, b] if !a.contains(':') && b.contains('-') && !b.contains(':') => (Some(*a), *b, "00:00:00"),
        [a, b, c] if !a.contains(':') && !a.contains('-') && b.contains('-') && c.contains(':') => (Some(*a), *b, *c),
        _ => return None,
    };
    let (dow_raw, dow_bits) = match dow_s { Some(s) => parse_dow_field(s)?, None => (String::new(), 0b1111_1110) };
    let mut dp = date_s.split('-');
    let year_raw = dp.next()?.to_string();
    let year_atoms = parse_spec_atoms(&year_raw, 1, 9999, 16)?;
    let month = parse_bitfield(dp.next()?, 1, 12)?;
    let day = parse_bitfield(dp.next()?, 1, 31)?;
    if dp.next().is_some() { return None; }
    let mut tp = time_s.split(':');
    let hour = parse_bitfield(tp.next()?, 0, 23)?;
    let minute = parse_bitfield(tp.next()?, 0, 59)?;
    let second = match tp.next() { Some(s) => parse_bitfield(s, 0, 59)?, None => ("00".to_string(), 1) };
    if tp.next().is_some() { return None; }
    Some(OnCalSpec { dow_raw, dow_bits, year_raw, year_atoms, month, day, hour, minute, second, label })
}

fn days_in_month(y: i64, mo: u32) -> u32 {
    let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
    match mo { 1 | 3 | 5 | 7 | 8 | 10 | 12 => 31, 4 | 6 | 9 | 11 => 30, 2 if leap => 29, 2 => 28, _ => 0 }
}

fn next_oncal_fire(spec: &OnCalSpec, now_utc: i64, tz_off: i64) -> Option<(i64, u32, u32, u32, u32, u32, u32)> {
    let (mut y, mut mo, mut d, mut h, mut mi, mut s) =
        unix_secs_to_ymd_hms(now_utc.saturating_add(tz_off).saturating_add(1));
    let max_year = y.saturating_add(8); // Skips century non-leap years (2096-03-01 -> 2104-02-29).
    while y <= max_year {
        let y_ok = (1..=9999).contains(&y)
            && spec.year_atoms.iter().any(|&(a, b, step)| { let yu = y as u32; yu >= a && yu <= b && (yu - a).is_multiple_of(step) });
        if !y_ok { y = y.saturating_add(1); (mo, d, h, mi, s) = (1, 1, 0, 0, 0); continue; }
        if !bit_match(spec.month.1, mo) || d > days_in_month(y, mo) {
            mo += 1;
            if mo > 12 { mo = 1; y = y.saturating_add(1); }
            (d, h, mi, s) = (1, 0, 0, 0);
            continue;
        }
        let raw_dow = weekday_from_unix_days(days_from_civil(y, mo, d));
        let iso_dow = if raw_dow == 0 { 7 } else { raw_dow };
        if !bit_match(spec.day.1, d) || !bit_match(spec.dow_bits, iso_dow) { d += 1; (h, mi, s) = (0, 0, 0); continue; }
        if !bit_match(spec.hour.1, h) { h += 1; if h >= 24 { h = 0; d += 1; } (mi, s) = (0, 0); continue; }
        if !bit_match(spec.minute.1, mi) {
            mi += 1; if mi >= 60 { mi = 0; h += 1; if h >= 24 { h = 0; d += 1; } }
            s = 0; continue;
        }
        if !bit_match(spec.second.1, s) {
            s += 1; if s >= 60 { s = 0; mi += 1; if mi >= 60 { mi = 0; h += 1; if h >= 24 { h = 0; d += 1; } } }
            continue;
        }
        return Some((y, mo, d, h, mi, s, iso_dow));
    }
    None
}

fn eval_oncalendar_impl(arg: &str, now_utc: i64, tz_off: i64) -> Option<OmniEvalResult> {
    let sp = parse_oncalendar(arg)?;
    let (y, mo, d, h, mi, s, iso_dow) = next_oncal_fire(&sp, now_utc, tz_off)?;
    let dow_name = ISO_DOW.get(iso_dow.saturating_sub(1) as usize)?;
    let primary = if let Some(lbl) = sp.label {
        lbl.to_string()
    } else {
        let mut p = Vec::with_capacity(3);
        if !sp.dow_raw.is_empty() { p.push(sp.dow_raw.replace("..", "-")); }
        if !(sp.year_raw == "*" && sp.month.0 == "*" && sp.day.0 == "*") {
            if sp.year_raw == "*" && sp.month.1.count_ones() == 1 && sp.day.1.count_ones() == 1
                && let Some(mn) = MONTHS.get(sp.month.1.trailing_zeros().saturating_sub(1) as usize)
            {
                p.push(format!("{mn} {:02}", sp.day.1.trailing_zeros()));
            } else {
                p.push(format!("{}-{}-{}", sp.year_raw, sp.month.0, sp.day.0));
            }
        }
        p.push(format!("at {}:{}:{}", sp.hour.0, sp.minute.0, sp.second.0));
        p.join(" ")
    };
    let dt = format!("{}-{}-{} {}:{}:{}", sp.year_raw, sp.month.0, sp.day.0, sp.hour.0, sp.minute.0, sp.second.0);
    let norm = if sp.dow_raw.is_empty() { dt } else { format!("{} {dt}", sp.dow_raw) };
    Some(OmniEvalResult {
        primary_output: primary,
        subtitle: format!("OnCalendar {norm} · Next: {dow_name} {y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} (LOCAL)"),
        color: None,
    })
}

/// Evaluate a systemd `OnCalendar=` spec against an explicit UTC timestamp and timezone offset.
#[cfg(test)]
pub(super) fn eval_oncalendar_at(arg: &str, now_utc_secs: i64, tz_offset_secs: i64) -> Option<OmniEvalResult> {
    eval_oncalendar_impl(arg, now_utc_secs, tz_offset_secs)
}

/// Evaluate a systemd `OnCalendar=` spec against the current wall-clock time.
pub(in crate::apps_and_store::omniray_dev) fn eval_oncalendar(arg: &str) -> Option<OmniEvalResult> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    eval_oncalendar_impl(arg, now, i64::from(local_tz_offset_secs()))
}
