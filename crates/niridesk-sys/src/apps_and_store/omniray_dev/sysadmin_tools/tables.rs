//! Bounded offline lookup tables for HTTP status codes (RFC 9110 + WebDAV + proxies),
//! Linux x86_64 `errno` (with POSIX aliases), and Linux x86_64 signals.

use crate::apps_and_store::omniray_eval::OmniEvalResult;

const MAX_LOOKUP_QUERY_BYTES: usize = 64;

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

pub(in crate::apps_and_store::omniray_dev) fn eval_http_status(query: &str) -> Option<OmniEvalResult> {
    if query.is_empty() || query.len() > MAX_LOOKUP_QUERY_BYTES {
        return None;
    }
    let found = if query.len() == 3 && query.bytes().all(|b| b.is_ascii_digit()) {
        let code: u16 = query.parse().ok()?;
        HTTP_STATUS_TABLE.iter().find(|(c, _, _)| *c == code)
    } else if query.len() >= 2 {
        let needle = query.to_ascii_lowercase();
        HTTP_STATUS_TABLE
            .iter()
            .find(|(_, phrase, _)| phrase.to_ascii_lowercase().contains(&needle))
    } else {
        None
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
    (95, "EOPNOTSUPP", "Operation not supported (ENOTSUP)"),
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

pub(in crate::apps_and_store::omniray_dev) fn eval_linux_errno(query: &str) -> Option<OmniEvalResult> {
    if query.is_empty() || query.len() > MAX_LOOKUP_QUERY_BYTES {
        return None;
    }
    let found = if query.bytes().all(|b| b.is_ascii_digit()) {
        let code: i32 = query.parse().ok()?;
        LINUX_ERRNO_TABLE.iter().find(|(n, _, _)| *n == code)
    } else {
        let upper = query.to_ascii_uppercase();
        let canonical = match upper.as_str() {
            "EWOULDBLOCK" | "WOULDBLOCK" => "EAGAIN",
            "ENOTSUP" | "NOTSUP" => "EOPNOTSUPP",
            _ => upper.as_str(),
        };
        let with_e = if canonical.starts_with('E') {
            canonical.to_string()
        } else {
            format!("E{canonical}")
        };
        LINUX_ERRNO_TABLE
            .iter()
            .find(|(_, name, _)| *name == canonical || *name == with_e)
            .or_else(|| {
                if query.len() >= 2 {
                    LINUX_ERRNO_TABLE
                        .iter()
                        .find(|(_, name, _)| name.contains(canonical))
                } else {
                    None
                }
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

pub(in crate::apps_and_store::omniray_dev) fn eval_linux_signal(query: &str) -> Option<OmniEvalResult> {
    if query.is_empty() || query.len() > MAX_LOOKUP_QUERY_BYTES {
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
