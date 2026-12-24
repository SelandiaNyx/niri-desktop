//! Offline sysadmin & encoding reference tools for `omniray_dev`:
//! 1. **5-field Vixie Cron humanizer & next-fire calculator** (`cron <expr|@macro>`).
//! 2. **HTTP status code lookup** (`http <code|keyword>`, RFC 9110 + WebDAV + reverse proxies).
//! 3. **Linux x86_64 `errno` lookup** (`errno <num|name>`).
//! 4. **Linux x86_64 signal lookup** (`sig|signal <num|name>`).
//! 5. **Unicode codepoint / scalar inspector** (`char|unicode <ch|U+XXXX|0xXXXX>`).
//! 6. **UTF-8 hex byte encoder** (`utf8 <text>`).
//!
//! - **Explicitly does NOT own**: Core crypto/encoding/CIDR tools (`core_tools.rs`) or launcher UI.
//! - **Safety invariants**: Zero network calls, zero subprocess spawns, bounded Cron list/scan
//!   iterations (max 32 comma items per field, max 4-year forward scan), zero `.unwrap()`.

use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::apps_and_store::omniray_eval::{
    OmniEvalResult, days_from_civil, weekday_from_unix_days,
};
use crate::apps_and_store::omniray_snippets::{local_tz_offset_secs, unix_secs_to_ymd_hms};

const MAX_CRON_LIST_ITEMS: usize = 32;
const MAX_UTF8_INPUT_BYTES: usize = 64;
const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const DOW_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

#[derive(Clone)]
struct CronField {
    raw: String,
    restricted: bool,
    bits: u64,
}

impl CronField {
    fn matches(&self, val: u32) -> bool {
        val < 64 && (self.bits & (1_u64 << val)) != 0
    }

    fn single_value(&self) -> Option<u32> {
        if self.bits.count_ones() == 1 {
            Some(self.bits.trailing_zeros())
        } else {
            None
        }
    }
}

fn parse_cron_atom(token: &str, min: u32, max: u32, is_month: bool, is_dow: bool) -> Option<u32> {
    if is_month && token.len() == 3 {
        let lower = token.to_ascii_lowercase();
        let idx = MONTH_NAMES
            .iter()
            .position(|m| m.eq_ignore_ascii_case(&lower))?;
        return Some((idx + 1) as u32);
    }
    if is_dow && token.len() == 3 {
        let lower = token.to_ascii_lowercase();
        let idx = DOW_NAMES
            .iter()
            .position(|d| d.eq_ignore_ascii_case(&lower))?;
        return Some(idx as u32);
    }
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val: u32 = token.parse().ok()?;
    if is_dow && val == 7 {
        return Some(0);
    }
    if val < min || val > max {
        return None;
    }
    Some(val)
}

fn parse_cron_field(raw: &str, min: u32, max: u32, is_month: bool, is_dow: bool) -> Option<CronField> {
    if raw.is_empty() {
        return None;
    }
    let parts: Vec<&str> = raw.split(',').collect();
    if parts.is_empty() || parts.len() > MAX_CRON_LIST_ITEMS {
        return None;
    }
    let mut bits = 0_u64;
    let mut is_wildcard = false;

    for part in parts {
        let (range_part, step) = match part.split_once('/') {
            Some((lhs, rhs)) => {
                if rhs.is_empty() || !rhs.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let s: u32 = rhs.parse().ok()?;
                if s == 0 || s > (max - min + 1) {
                    return None;
                }
                (lhs, s)
            }
            None => (part, 1),
        };

        let (start, end) = if range_part == "*" {
            if step == 1 && raw == "*" {
                is_wildcard = true;
            }
            (min, max)
        } else if let Some((a_str, b_str)) = range_part.split_once('-') {
            let a = parse_cron_atom(a_str, min, max, is_month, is_dow)?;
            // Preserve `7` as upper bound on Sunday-ending ranges like `5-7` (`Fri-Sun`).
            let b_raw = if is_dow && b_str == "7" {
                7
            } else {
                parse_cron_atom(b_str, min, max, is_month, is_dow)?
            };
            if b_raw < a {
                return None;
            }
            (a, b_raw)
        } else {
            let v = parse_cron_atom(range_part, min, max, is_month, is_dow)?;
            (v, v)
        };

        let mut cur = start;
        while cur <= end {
            let bit = if is_dow && cur == 7 { 0 } else { cur };
            bits |= 1_u64 << bit;
            match cur.checked_add(step) {
                Some(next) => cur = next,
                None => break,
            }
        }
    }

    if bits == 0 {
        return None;
    }
    Some(CronField {
        raw: raw.to_string(),
        restricted: !is_wildcard,
        bits,
    })
}

fn expand_cron_macro(expr: &str) -> Option<String> {
    let lower = expr.to_ascii_lowercase();
    let expanded = match lower.as_str() {
        "@yearly" | "@annually" => "0 0 1 1 *",
        "@monthly" => "0 0 1 * *",
        "@weekly" => "0 0 * * 0",
        "@daily" | "@midnight" => "0 0 * * *",
        "@hourly" => "0 * * * *",
        _ => return Some(expr.to_string()),
    };
    Some(expanded.to_string())
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 30,
    }
}

fn next_cron_fire_local(
    min_f: &CronField,
    hr_f: &CronField,
    dom_f: &CronField,
    mon_f: &CronField,
    dow_f: &CronField,
    now_unix_secs: i64,
    tz_offset_secs: i32,
) -> Option<(i64, u32, u32, u32, u32)> {
    // Round strictly up to the next whole minute in local time.
    let base_local = now_unix_secs.saturating_add(i64::from(tz_offset_secs));
    let next_min_local = (base_local.div_euclid(60).saturating_add(1)).saturating_mul(60);
    let (mut year, mut month, mut day, mut hour, mut minute, _) =
        unix_secs_to_ymd_hms(next_min_local);
    let max_year = year.saturating_add(4);

    while year <= max_year {
        if !mon_f.matches(month) {
            month += 1;
            if month > 12 {
                month = 1;
                year += 1;
            }
            day = 1;
            hour = 0;
            minute = 0;
            continue;
        }

        let dim = days_in_month(year, month);
        if day > dim {
            day = 1;
            month += 1;
            if month > 12 {
                month = 1;
                year += 1;
            }
            hour = 0;
            minute = 0;
            continue;
        }

        let dow = weekday_from_unix_days(days_from_civil(year, month, day));
        let day_ok = match (dom_f.restricted, dow_f.restricted) {
            (true, true) => dom_f.matches(day) || dow_f.matches(dow),
            (true, false) => dom_f.matches(day),
            (false, true) => dow_f.matches(dow),
            (false, false) => true,
        };
        if !day_ok {
            day += 1;
            hour = 0;
            minute = 0;
            continue;
        }

        if !hr_f.matches(hour) {
            hour += 1;
            if hour >= 24 {
                hour = 0;
                day += 1;
            }
            minute = 0;
            continue;
        }

        if !min_f.matches(minute) {
            minute += 1;
            if minute >= 60 {
                minute = 0;
                hour += 1;
                if hour >= 24 {
                    hour = 0;
                    day += 1;
                }
            }
            continue;
        }

        return Some((year, month, day, hour, minute));
    }

    None
}

fn format_dow_human(raw: &str, dow_f: &CronField) -> String {
    if let Some(d) = dow_f.single_value() {
        return DOW_NAMES[d as usize].to_string();
    }
    if let Some((a, b)) = raw.split_once('-')
        && let (Some(ai), Some(bi)) = (
            parse_cron_atom(a, 0, 6, false, true),
            parse_cron_atom(b, 0, 6, false, true),
        )
    {
        return format!("{}-{}", DOW_NAMES[ai as usize], DOW_NAMES[bi as usize]);
    }
    raw.to_string()
}

fn describe_cron(
    min_f: &CronField,
    hr_f: &CronField,
    dom_f: &CronField,
    mon_f: &CronField,
    dow_f: &CronField,
) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(4);

    if let (Some(m), Some(h)) = (min_f.single_value(), hr_f.single_value()) {
        parts.push(format!("At {h:02}:{m:02}"));
    } else if !min_f.restricted && !hr_f.restricted {
        parts.push("Every minute".to_string());
    } else if let Some(step) = min_f.raw.strip_prefix("*/")
        && !hr_f.restricted
    {
        parts.push(format!("Every {step} min"));
    } else if let Some(m) = min_f.single_value()
        && !hr_f.restricted
    {
        parts.push(format!("Every hour at :{m:02}"));
    } else {
        if let Some(step) = min_f.raw.strip_prefix("*/") {
            parts.push(format!("Every {step} min"));
        } else {
            parts.push(format!("min {}", min_f.raw));
        }
        if hr_f.restricted {
            if let Some((a, b)) = hr_f.raw.split_once('-')
                && let (Ok(ah), Ok(bh)) = (a.parse::<u32>(), b.parse::<u32>())
            {
                parts.push(format!("{ah:02}:00-{bh:02}:59"));
            } else {
                parts.push(format!("hour {}", hr_f.raw));
            }
        }
    }

    if dom_f.restricted {
        parts.push(format!("day {}", dom_f.raw));
    }
    if mon_f.restricted {
        if let Some(mo) = mon_f.single_value() {
            parts.push(MONTH_NAMES[(mo - 1) as usize].to_string());
        } else {
            parts.push(format!("month {}", mon_f.raw));
        }
    }
    if dow_f.restricted {
        let label = format_dow_human(&dow_f.raw, dow_f);
        if parts.len() == 1 && parts[0].starts_with("At ") {
            parts.push(format!("on {label}"));
            return parts.join(" ");
        }
        parts.push(label);
    }

    parts.join(", ")
}

/// Evaluate a 5-field Vixie Cron expression (or `@daily`/`@hourly`/etc.) against an explicit timestamp.
pub(super) fn eval_cron_at(
    expr: &str,
    now_unix_secs: i64,
    tz_offset_secs: i32,
) -> Option<OmniEvalResult> {
    let expanded = expand_cron_macro(expr.trim())?;
    let fields: Vec<&str> = expanded.split_whitespace().collect();
    if fields.len() != 5 {
        return None;
    }

    let min_f = parse_cron_field(fields[0], 0, 59, false, false)?;
    let hr_f = parse_cron_field(fields[1], 0, 23, false, false)?;
    let dom_f = parse_cron_field(fields[2], 1, 31, false, false)?;
    let mon_f = parse_cron_field(fields[3], 1, 12, true, false)?;
    let dow_f = parse_cron_field(fields[4], 0, 6, false, true)?;

    let (y, mo, d, h, mi) =
        next_cron_fire_local(&min_f, &hr_f, &dom_f, &mon_f, &dow_f, now_unix_secs, tz_offset_secs)?;
    let normalized = fields.join(" ");
    let summary = describe_cron(&min_f, &hr_f, &dom_f, &mon_f, &dow_f);
    Some(OmniEvalResult {
        primary_output: summary,
        subtitle: format!("Cron {normalized} · Next: {y:04}-{mo:02}-{d:02} {h:02}:{mi:02} (LOCAL)"),
        color: None,
    })
}

pub(super) fn eval_cron(expr: &str) -> Option<OmniEvalResult> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    eval_cron_at(expr, now, local_tz_offset_secs())
}

const HTTP_STATUS_TABLE: &[(u16, &str, &str)] = &[
    (100, "Continue", "Headers received; proceed sending request body"),
    (101, "Switching Protocols", "Server switching protocol per Upgrade header"),
    (102, "Processing", "WebDAV request accepted and still processing"),
    (103, "Early Hints", "Preliminary Link headers sent before final response"),
    (200, "OK", "Request succeeded"),
    (201, "Created", "Resource created successfully"),
    (202, "Accepted", "Accepted for asynchronous processing"),
    (203, "Non-Authoritative Information", "Transformed payload returned by proxy"),
    (204, "No Content", "Succeeded with empty response body"),
    (205, "Reset Content", "Succeeded; caller should reset document view"),
    (206, "Partial Content", "Byte-range slice returned"),
    (207, "Multi-Status", "WebDAV XML multi-resource status body"),
    (208, "Already Reported", "WebDAV binding already enumerated"),
    (226, "IM Used", "Instance manipulation delta applied"),
    (300, "Multiple Choices", "Multiple resource representations available"),
    (301, "Moved Permanently", "Canonical URI permanently changed"),
    (302, "Found", "Temporary redirect (GET may replace method)"),
    (303, "See Other", "Redirect to another URI using GET"),
    (304, "Not Modified", "Cached representation is still valid"),
    (307, "Temporary Redirect", "Temporary redirect preserving HTTP method"),
    (308, "Permanent Redirect", "Permanent redirect preserving HTTP method"),
    (400, "Bad Request", "Malformed syntax or invalid parameters"),
    (401, "Unauthorized", "Authentication required or credentials rejected"),
    (402, "Payment Required", "Reserved for payment-gated resources"),
    (403, "Forbidden", "Authenticated or anonymous caller lacks permission"),
    (404, "Not Found", "Target resource does not exist"),
    (405, "Method Not Allowed", "HTTP method unsupported for this resource"),
    (406, "Not Acceptable", "No representation matches Accept headers"),
    (407, "Proxy Authentication Required", "Authenticate with upstream proxy first"),
    (408, "Request Timeout", "Server closed idle request connection"),
    (409, "Conflict", "State conflict with current resource version"),
    (410, "Gone", "Resource permanently removed"),
    (411, "Length Required", "Content-Length header is mandatory"),
    (412, "Precondition Failed", "If-Match / conditional header evaluated false"),
    (413, "Content Too Large", "Request payload exceeds server limit"),
    (414, "URI Too Long", "Request target exceeds server limit"),
    (415, "Unsupported Media Type", "Content-Type format not accepted"),
    (416, "Range Not Satisfiable", "Requested byte range out of bounds"),
    (417, "Expectation Failed", "Expect header cannot be satisfied"),
    (418, "I'm a teapot", "RFC 2324 HTCPCP teapot Easter egg"),
    (421, "Misdirected Request", "Connection not authoritative for this host"),
    (422, "Unprocessable Content", "Semantically invalid request body"),
    (423, "Locked", "WebDAV resource is locked"),
    (424, "Failed Dependency", "Dependent WebDAV operation failed"),
    (425, "Too Early", "Refused replay-sensitive early TLS data"),
    (426, "Upgrade Required", "Switch protocol (e.g. TLS / WebSocket)"),
    (428, "Precondition Required", "Conditional request header required"),
    (429, "Too Many Requests", "Rate limit exceeded; honor Retry-After"),
    (431, "Request Header Fields Too Large", "Request headers exceed server limit"),
    (451, "Unavailable For Legal Reasons", "Blocked due to legal demand"),
    (500, "Internal Server Error", "Unexpected server-side failure"),
    (501, "Not Implemented", "Method or capability unsupported by server"),
    (502, "Bad Gateway", "Invalid response from upstream server"),
    (503, "Service Unavailable", "Overloaded or in maintenance; retry later"),
    (504, "Gateway Timeout", "Upstream server timed out"),
    (505, "HTTP Version Not Supported", "Server does not support HTTP version"),
    (507, "Insufficient Storage", "Server lacks space to store representation"),
    (508, "Loop Detected", "Infinite loop detected while processing"),
    (510, "Not Extended", "Further extensions required to fulfill request"),
    (511, "Network Authentication Required", "Captive portal authentication required"),
];

pub(super) fn eval_http_status(query: &str) -> Option<OmniEvalResult> {
    if query.is_empty() {
        return None;
    }
    let found = if query.len() == 3 && query.bytes().all(|b| b.is_ascii_digit()) {
        let code: u16 = query.parse().ok()?;
        HTTP_STATUS_TABLE.iter().find(|(c, _, _)| *c == code)
    } else {
        let needle = query.to_ascii_lowercase();
        HTTP_STATUS_TABLE
            .iter()
            .find(|(_, phrase, _)| phrase.to_ascii_lowercase().contains(&needle))
    }?;
    let (code, phrase, desc) = *found;
    let class = match code / 100 {
        1 => "1xx Informational",
        2 => "2xx Success",
        3 => "3xx Redirection",
        4 => "4xx Client Error",
        5 => "5xx Server Error",
        _ => "HTTP",
    };
    Some(OmniEvalResult {
        primary_output: format!("{code} {phrase}"),
        subtitle: format!("HTTP {class} · {desc}"),
        color: None,
    })
}

const LINUX_ERRNO_TABLE: &[(i32, &str, &str)] = &[
    (1, "EPERM", "Operation not permitted"),
    (2, "ENOENT", "No such file or directory"),
    (3, "ESRCH", "No such process"),
    (4, "EINTR", "Interrupted system call"),
    (5, "EIO", "Input/output error"),
    (6, "ENXIO", "No such device or address"),
    (7, "E2BIG", "Argument list too long"),
    (8, "ENOEXEC", "Exec format error"),
    (9, "EBADF", "Bad file descriptor"),
    (10, "ECHILD", "No child processes"),
    (11, "EAGAIN", "Resource temporarily unavailable (EWOULDBLOCK)"),
    (12, "ENOMEM", "Cannot allocate memory"),
    (13, "EACCES", "Permission denied"),
    (14, "EFAULT", "Bad address"),
    (16, "EBUSY", "Device or resource busy"),
    (17, "EEXIST", "File exists"),
    (18, "EXDEV", "Invalid cross-device link"),
    (19, "ENODEV", "No such device"),
    (20, "ENOTDIR", "Not a directory"),
    (21, "EISDIR", "Is a directory"),
    (22, "EINVAL", "Invalid argument"),
    (23, "ENFILE", "Too many open files in system"),
    (24, "EMFILE", "Too many open files"),
    (25, "ENOTTY", "Inappropriate ioctl for device"),
    (26, "ETXTBSY", "Text file busy"),
    (27, "EFBIG", "File too large"),
    (28, "ENOSPC", "No space left on device"),
    (29, "ESPIPE", "Illegal seek"),
    (30, "EROFS", "Read-only file system"),
    (31, "EMLINK", "Too many links"),
    (32, "EPIPE", "Broken pipe"),
    (33, "EDOM", "Numerical argument out of domain"),
    (34, "ERANGE", "Numerical result out of range"),
    (35, "EDEADLK", "Resource deadlock avoided"),
    (36, "ENAMETOOLONG", "File name too long"),
    (37, "ENOLCK", "No locks available"),
    (38, "ENOSYS", "Function not implemented"),
    (39, "ENOTEMPTY", "Directory not empty"),
    (40, "ELOOP", "Too many levels of symbolic links"),
    (42, "ENOMSG", "No message of desired type"),
    (43, "EIDRM", "Identifier removed"),
    (71, "EPROTO", "Protocol error"),
    (75, "EOVERFLOW", "Value too large for defined data type"),
    (84, "EILSEQ", "Invalid or incomplete multibyte sequence"),
    (88, "ENOTSOCK", "Socket operation on non-socket"),
    (89, "EDESTADDRREQ", "Destination address required"),
    (90, "EMSGSIZE", "Message too long"),
    (91, "EPROTOTYPE", "Protocol wrong type for socket"),
    (92, "ENOPROTOOPT", "Protocol not available"),
    (93, "EPROTONOSUPPORT", "Protocol not supported"),
    (95, "EOPNOTSUPP", "Operation not supported"),
    (97, "EAFNOSUPPORT", "Address family not supported by protocol"),
    (98, "EADDRINUSE", "Address already in use"),
    (99, "EADDRNOTAVAIL", "Cannot assign requested address"),
    (100, "ENETDOWN", "Network is down"),
    (101, "ENETUNREACH", "Network is unreachable"),
    (103, "ECONNABORTED", "Software caused connection abort"),
    (104, "ECONNRESET", "Connection reset by peer"),
    (105, "ENOBUFS", "No buffer space available"),
    (106, "EISCONN", "Transport endpoint is already connected"),
    (107, "ENOTCONN", "Transport endpoint is not connected"),
    (110, "ETIMEDOUT", "Connection timed out"),
    (111, "ECONNREFUSED", "Connection refused"),
    (112, "EHOSTDOWN", "Host is down"),
    (113, "EHOSTUNREACH", "No route to host"),
    (114, "EALREADY", "Operation already in progress"),
    (115, "EINPROGRESS", "Operation now in progress"),
    (116, "ESTALE", "Stale file handle"),
    (122, "EDQUOT", "Disk quota exceeded"),
    (125, "ECANCELED", "Operation canceled"),
    (130, "EOWNERDEAD", "Owner died"),
    (131, "ENOTRECOVERABLE", "State not recoverable"),
];

pub(super) fn eval_linux_errno(query: &str) -> Option<OmniEvalResult> {
    if query.is_empty() {
        return None;
    }
    let found = if query.bytes().all(|b| b.is_ascii_digit()) {
        let code: i32 = query.parse().ok()?;
        LINUX_ERRNO_TABLE.iter().find(|(n, _, _)| *n == code)
    } else {
        let upper = query.to_ascii_uppercase();
        let with_e = if upper.starts_with('E') {
            upper.clone()
        } else {
            format!("E{upper}")
        };
        LINUX_ERRNO_TABLE
            .iter()
            .find(|(_, name, _)| *name == upper || *name == with_e)
            .or_else(|| {
                LINUX_ERRNO_TABLE
                    .iter()
                    .find(|(_, name, _)| name.contains(&upper))
            })
    }?;
    let (num, name, desc) = *found;
    Some(OmniEvalResult {
        primary_output: format!("{name} ({num})"),
        subtitle: format!("Linux x86_64 errno · {desc}"),
        color: None,
    })
}

const LINUX_SIGNAL_TABLE: &[(i32, &str, &str, &str)] = &[
    (1, "SIGHUP", "Term", "Hangup detected on controlling terminal or reload config"),
    (2, "SIGINT", "Term", "Interrupt from keyboard (Ctrl+C)"),
    (3, "SIGQUIT", "Core", "Quit from keyboard (Ctrl+\\) with core dump"),
    (4, "SIGILL", "Core", "Illegal CPU instruction"),
    (5, "SIGTRAP", "Core", "Trace/breakpoint trap"),
    (6, "SIGABRT", "Core", "Abort signal from abort()"),
    (7, "SIGBUS", "Core", "Bus error (bad memory access)"),
    (8, "SIGFPE", "Core", "Floating-point / arithmetic exception"),
    (9, "SIGKILL", "Term", "Forced termination (cannot be caught or ignored)"),
    (10, "SIGUSR1", "Term", "User-defined signal 1"),
    (11, "SIGSEGV", "Core", "Invalid memory reference"),
    (12, "SIGUSR2", "Term", "User-defined signal 2"),
    (13, "SIGPIPE", "Term", "Write to pipe with no readers"),
    (14, "SIGALRM", "Term", "Timer signal from alarm()"),
    (15, "SIGTERM", "Term", "Graceful termination request"),
    (16, "SIGSTKFLT", "Term", "Stack fault on coprocessor (unused on x86_64)"),
    (17, "SIGCHLD", "Ign", "Child stopped or terminated"),
    (18, "SIGCONT", "Cont", "Continue process if stopped"),
    (19, "SIGSTOP", "Stop", "Stop process (cannot be caught or ignored)"),
    (20, "SIGTSTP", "Stop", "Stop typed at terminal (Ctrl+Z)"),
    (21, "SIGTTIN", "Stop", "Terminal input for background process"),
    (22, "SIGTTOU", "Stop", "Terminal output for background process"),
    (23, "SIGURG", "Ign", "Urgent condition on socket"),
    (24, "SIGXCPU", "Core", "CPU time limit exceeded"),
    (25, "SIGXFSZ", "Core", "File size limit exceeded"),
    (26, "SIGVTALRM", "Term", "Virtual alarm clock"),
    (27, "SIGPROF", "Term", "Profiling timer expired"),
    (28, "SIGWINCH", "Ign", "Window resize signal"),
    (29, "SIGIO", "Term", "I/O now possible (SIGPOLL)"),
    (30, "SIGPWR", "Term", "Power failure"),
    (31, "SIGSYS", "Core", "Bad system call"),
];

pub(super) fn eval_linux_signal(query: &str) -> Option<OmniEvalResult> {
    if query.is_empty() {
        return None;
    }
    let found = if query.bytes().all(|b| b.is_ascii_digit()) {
        let num: i32 = query.parse().ok()?;
        LINUX_SIGNAL_TABLE.iter().find(|(n, _, _, _)| *n == num)
    } else {
        let upper = query.to_ascii_uppercase();
        let with_sig = if upper.starts_with("SIG") {
            upper.clone()
        } else {
            format!("SIG{upper}")
        };
        LINUX_SIGNAL_TABLE
            .iter()
            .find(|(_, name, _, _)| *name == upper || *name == with_sig)
    }?;
    let (num, name, action, desc) = *found;
    Some(OmniEvalResult {
        primary_output: format!("{name} ({num})"),
        subtitle: format!("Default: {action} · {desc}"),
        color: None,
    })
}

fn control_char_label(ch: char) -> &'static str {
    match ch {
        '\0' => "NUL",
        '\t' => "TAB",
        '\n' => "LF",
        '\x0b' => "VT",
        '\x0c' => "FF",
        '\r' => "CR",
        '\x1b' => "ESC",
        '\x7f' => "DEL",
        _ => "CTRL",
    }
}

pub(super) fn eval_unicode_char(arg: &str) -> Option<OmniEvalResult> {
    let ch = if arg.chars().count() == 1 {
        arg.chars().next()?
    } else {
        let trimmed = arg.trim();
        if let Some(hex) = trimmed
            .strip_prefix("U+")
            .or_else(|| trimmed.strip_prefix("u+"))
            .or_else(|| trimmed.strip_prefix("0x"))
            .or_else(|| trimmed.strip_prefix("0X"))
        {
            if hex.is_empty() || hex.len() > 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let cp = u32::from_str_radix(hex, 16).ok()?;
            char::from_u32(cp)?
        } else if trimmed.chars().count() == 1 {
            trimmed.chars().next()?
        } else {
            return None;
        }
    };

    let cp = u32::from(ch);
    let mut utf8_buf = [0_u8; 4];
    let encoded = ch.encode_utf8(&mut utf8_buf).as_bytes();
    let utf8_hex: Vec<String> = encoded.iter().map(|b| format!("{b:02X}")).collect();
    let display = if ch.is_control() {
        control_char_label(ch).to_string()
    } else if ch == ' ' {
        "SPACE".to_string()
    } else {
        ch.to_string()
    };

    Some(OmniEvalResult {
        primary_output: format!("U+{cp:04X} · {display}"),
        subtitle: format!(
            "UTF-8: {} ({} B) · DEC {cp} · HTML &#x{cp:X};",
            utf8_hex.join(" "),
            encoded.len()
        ),
        color: None,
    })
}

pub(super) fn eval_utf8_bytes(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_UTF8_INPUT_BYTES {
        return None;
    }
    let bytes = arg.as_bytes();
    let mut hex_out = String::with_capacity(bytes.len() * 3);
    for (idx, b) in bytes.iter().enumerate() {
        if idx > 0 {
            hex_out.push(' ');
        }
        let _ = write!(hex_out, "{b:02X}");
    }
    let chars: Vec<char> = arg.chars().collect();
    let mut cps: Vec<String> = chars
        .iter()
        .take(8)
        .map(|c| format!("U+{:04X}", u32::from(*c)))
        .collect();
    if chars.len() > 8 {
        cps.push("…".to_string());
    }
    Some(OmniEvalResult {
        primary_output: hex_out,
        subtitle: format!("{} B · {} chars · {}", bytes.len(), chars.len(), cps.join(" ")),
        color: None,
    })
}
