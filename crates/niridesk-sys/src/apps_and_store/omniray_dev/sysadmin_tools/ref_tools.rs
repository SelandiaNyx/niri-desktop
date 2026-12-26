//! Pure-Rust offline reference tools for Omni-Ray (`omniray_dev`):
//!
//! - **What this file owns**:
//!   - `eval_mime` (`mime <ext|mime>`): Bidirectional MIME type <-> file extension lookup across
//!     common dev, config, web, document, media, font, archive, and Linux desktop types, with
//!     category labels and common MIME alias matching.
//!   - `eval_ascii` (`ascii <char|dec|0xhex|0ooct|name>`): ASCII `0..=127` code inspector showing
//!     safe mnemonic/printable label, decimal, `0x` hex, octal, and 8-bit binary. Bare ASCII digits
//!     `0..=127` parse as decimal codes (use `'0'`..`'9'` for digit characters).
//!   - `eval_semver` (`semver <v1> <v2>`): Strict SemVer 2.0.0 comparator (§9–§11) with optional
//!     single leading `v`/`V`, overflow-free numeric comparison, prerelease precedence, and
//!     ignored `+build` metadata (distinct from Arch `vercmp`).
//! - **Explicitly does NOT own**: Arch `libalpm` version comparison (`arch_vercmp.rs`), full
//!   Unicode/UTF-8 inspection (`unicode_utf8.rs`), host `/etc/mime.types` reads, or launcher UI.
//! - **Safety & anti-hijack invariants**:
//!   - Zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()`/`expect()`, zero
//!     panics, bounded input lengths (`<= MAX_DEV_INPUT_BYTES`).
//!   - `eval_ascii` NEVER emits raw control bytes (`0x00..=0x1F` or `0x7F`) in output strings.
//!   - Callers enforce `<cmd> <non-empty arg>` so bare words (`mime`, `ascii`, `semver`) never
//!     hijack desktop app search.

use std::cmp::Ordering;

use crate::apps_and_store::omniray_eval::OmniEvalResult;

const MAX_MIME_INPUT_BYTES: usize = 128;
const MAX_ASCII_INPUT_BYTES: usize = 32;
const MAX_SEMVER_INPUT_BYTES: usize = 256;
const MAX_SEMVER_TOKEN_BYTES: usize = 128;

/// `(canonical_mime, category, extensions, mime_aliases)`.
type MimeRow = (&'static str, &'static str, &'static [&'static str], &'static [&'static str]);

const MIME_TABLE: &[MimeRow] = &[
    // Web & data
    ("text/html", "Web", &["html", "htm"], &[]),
    ("text/css", "Web", &["css"], &[]),
    ("text/javascript", "Web", &["js", "mjs", "cjs"], &["application/javascript", "application/x-javascript"]),
    ("application/wasm", "Web", &["wasm"], &[]),
    ("application/json", "Data", &["json", "map"], &["text/json"]),
    ("application/xml", "Data", &["xml", "xsl"], &["text/xml"]),
    ("text/csv", "Data", &["csv"], &[]),
    ("text/tab-separated-values", "Data", &["tsv"], &[]),
    ("application/sql", "Data", &["sql"], &["text/x-sql"]),
    ("application/vnd.sqlite3", "Data", &["db", "sqlite", "sqlite3"], &["application/x-sqlite3"]),
    ("application/protobuf", "Data", &["proto"], &["application/x-protobuf"]),
    ("text/plain", "Text", &["txt", "log", "text"], &[]),
    ("text/markdown", "Text", &["md", "markdown"], &["text/x-markdown"]),
    // Code & config
    ("text/rust", "Code", &["rs"], &["text/x-rust"]),
    ("text/x-c", "Code", &["c", "h"], &["text/x-csrc"]),
    ("text/x-c++", "Code", &["cpp", "cc", "cxx", "hpp", "hh"], &["text/x-c++src"]),
    ("text/x-python", "Code", &["py", "pyi"], &["application/x-python-code"]),
    ("text/x-shellscript", "Code", &["sh", "bash", "zsh"], &["application/x-sh", "application/x-shellscript"]),
    ("text/x-go", "Code", &["go"], &[]),
    ("text/x-java", "Code", &["java"], &[]),
    ("text/x-kotlin", "Code", &["kt", "kts"], &[]),
    ("text/x-zig", "Code", &["zig"], &[]),
    ("text/x-lua", "Code", &["lua"], &[]),
    ("text/x-typescript", "Code", &["ts", "mts", "cts"], &["application/typescript"]),
    ("text/x-diff", "Code", &["diff", "patch"], &[]),
    ("application/toml", "Config", &["toml"], &["text/x-toml"]),
    ("application/yaml", "Config", &["yaml", "yml"], &["text/yaml", "application/x-yaml"]),
    ("text/x-kdl", "Config", &["kdl"], &[]),
    ("text/x-ini", "Config", &["ini", "cfg", "conf"], &[]),
    // Documents
    ("application/pdf", "Document", &["pdf"], &[]),
    ("application/epub+zip", "Document", &["epub"], &[]),
    ("application/rtf", "Document", &["rtf"], &["text/rtf"]),
    ("application/vnd.oasis.opendocument.text", "Document", &["odt"], &[]),
    ("application/vnd.openxmlformats-officedocument.wordprocessingml.document", "Document", &["docx"], &[]),
    // Images
    ("image/png", "Image", &["png"], &[]),
    ("image/jpeg", "Image", &["jpg", "jpeg"], &[]),
    ("image/webp", "Image", &["webp"], &[]),
    ("image/avif", "Image", &["avif"], &[]),
    ("image/svg+xml", "Image", &["svg", "svgz"], &[]),
    ("image/gif", "Image", &["gif"], &[]),
    ("image/jxl", "Image", &["jxl"], &[]),
    ("image/x-icon", "Image", &["ico"], &["image/vnd.microsoft.icon"]),
    ("image/bmp", "Image", &["bmp"], &[]),
    ("image/tiff", "Image", &["tif", "tiff"], &[]),
    // Audio
    ("audio/flac", "Audio", &["flac"], &["audio/x-flac"]),
    ("audio/opus", "Audio", &["opus"], &[]),
    ("audio/ogg", "Audio", &["ogg", "oga"], &[]),
    ("audio/mpeg", "Audio", &["mp3"], &[]),
    ("audio/wav", "Audio", &["wav"], &["audio/x-wav", "audio/vnd.wave"]),
    ("audio/aac", "Audio", &["aac"], &[]),
    ("audio/mp4", "Audio", &["m4a"], &["audio/x-m4a"]),
    // Video
    ("video/mp4", "Video", &["mp4", "m4v"], &[]),
    ("video/x-matroska", "Video", &["mkv"], &[]),
    ("video/webm", "Video", &["webm"], &[]),
    ("video/quicktime", "Video", &["mov"], &[]),
    // Fonts
    ("font/woff2", "Font", &["woff2"], &[]),
    ("font/woff", "Font", &["woff"], &[]),
    ("font/ttf", "Font", &["ttf"], &["application/x-font-ttf"]),
    ("font/otf", "Font", &["otf"], &["application/x-font-opentype"]),
    // Archives & compression
    ("application/zip", "Archive", &["zip"], &["application/x-zip-compressed"]),
    ("application/x-tar", "Archive", &["tar"], &[]),
    ("application/gzip", "Archive", &["gz"], &["application/x-gzip"]),
    ("application/zstd", "Archive", &["zst"], &["application/x-zstd"]),
    ("application/x-xz", "Archive", &["xz"], &[]),
    ("application/x-bzip2", "Archive", &["bz2"], &[]),
    ("application/x-7z-compressed", "Archive", &["7z"], &[]),
    ("application/x-compressed-tar", "Archive", &["tar.gz", "tgz"], &[]),
    ("application/x-zstd-compressed-tar", "Archive", &["tar.zst", "tzst"], &[]),
    ("application/x-xz-compressed-tar", "Archive", &["tar.xz", "txz"], &[]),
    ("application/x-bzip-compressed-tar", "Archive", &["tar.bz2", "tbz2"], &[]),
    // Linux, security & binary
    ("application/x-desktop", "Linux", &["desktop"], &[]),
    ("application/x-elf", "Linux", &["elf", "so"], &[]),
    ("application/vnd.flatpak", "Linux", &["flatpak"], &[]),
    ("application/x-iso9660-image", "Linux", &["iso"], &[]),
    ("application/x-pem-file", "Security", &["pem", "crt"], &[]),
    ("application/octet-stream", "Binary", &["bin", "img"], &[]),
];

/// Evaluate `mime <ext|mime>` bidirectionally (strips one leading `.` and lowercases).
pub(in crate::apps_and_store::omniray_dev) fn eval_mime(arg: &str) -> Option<OmniEvalResult> {
    let raw = arg.trim();
    if raw.is_empty() || raw.len() > MAX_MIME_INPUT_BYTES || raw.contains(char::is_whitespace) {
        return None;
    }

    let stripped = raw.strip_prefix('.').unwrap_or(raw);
    if stripped.is_empty()
        || stripped.starts_with('.')
        || !stripped.bytes().all(|b| b.is_ascii_graphic())
    {
        return None;
    }
    let query = stripped.to_ascii_lowercase();

    if query.contains('/') {
        let &(mime, category, exts, _aliases) = MIME_TABLE
            .iter()
            .find(|&&(m, _, _, al)| m == query || al.contains(&query.as_str()))?;
        let ext_list = exts.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(" ");
        let subtitle = if mime == query {
            format!("{category} · {mime}")
        } else {
            format!("{category} · {mime} (alias {query})")
        };
        return Some(OmniEvalResult { primary_output: ext_list, subtitle, color: None });
    }

    let &(mime, category, exts, aliases) = MIME_TABLE
        .iter()
        .find(|&&(_, _, es, _)| es.contains(&query.as_str()))?;
    let ext_list = exts.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", ");
    let subtitle = if aliases.is_empty() {
        format!("{category} · {ext_list}")
    } else {
        format!("{category} · {ext_list} · aliases: {}", aliases.join(", "))
    };
    Some(OmniEvalResult { primary_output: mime.to_string(), subtitle, color: None })
}

/// C0 control table indexed by byte `0x00..=0x1F`: `(mnemonic, description, escaped_c_literal)`.
const C0_CONTROLS: [(&str, &str, &str); 32] = [
    ("NUL", "Null", "\\0"), ("SOH", "Start of Heading", ""),
    ("STX", "Start of Text", ""), ("ETX", "End of Text", ""),
    ("EOT", "End of Transmission", ""), ("ENQ", "Enquiry", ""),
    ("ACK", "Acknowledge", ""), ("BEL", "Bell", "\\a"),
    ("BS", "Backspace", "\\b"), ("HT", "Horizontal Tab", "\\t"),
    ("LF", "Line Feed", "\\n"), ("VT", "Vertical Tab", "\\v"),
    ("FF", "Form Feed", "\\f"), ("CR", "Carriage Return", "\\r"),
    ("SO", "Shift Out", ""), ("SI", "Shift In", ""),
    ("DLE", "Data Link Escape", ""), ("DC1", "Device Control 1", ""),
    ("DC2", "Device Control 2", ""), ("DC3", "Device Control 3", ""),
    ("DC4", "Device Control 4", ""), ("NAK", "Negative Acknowledge", ""),
    ("SYN", "Synchronous Idle", ""), ("ETB", "End of Transmission Block", ""),
    ("CAN", "Cancel", ""), ("EM", "End of Medium", ""),
    ("SUB", "Substitute", ""), ("ESC", "Escape", "\\e"),
    ("FS", "File Separator", ""), ("GS", "Group Separator", ""),
    ("RS", "Record Separator", ""), ("US", "Unit Separator", ""),
];

fn lookup_ascii_name(lower: &str) -> Option<u8> {
    match lower {
        "tab" => Some(9),
        "nl" | "newline" => Some(10),
        "return" => Some(13),
        "xon" => Some(17),
        "xoff" => Some(19),
        "escape" => Some(27),
        "sp" | "space" => Some(32),
        "del" | "delete" => Some(127),
        _ => C0_CONTROLS
            .iter()
            .position(|&(abbr, _, _)| abbr.eq_ignore_ascii_case(lower))
            .and_then(|idx| u8::try_from(idx).ok()),
    }
}

fn parse_ascii_code(raw: &str) -> Option<u8> {
    if raw.is_empty() || raw.len() > MAX_ASCII_INPUT_BYTES {
        return None;
    }
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        if hex.is_empty() || hex.len() > 2 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let val = u8::from_str_radix(hex, 16).ok()?;
        return val.is_ascii().then_some(val);
    }
    if let Some(oct) = raw.strip_prefix("0o").or_else(|| raw.strip_prefix("0O")) {
        if oct.is_empty() || oct.len() > 3 || !oct.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
            return None;
        }
        let val = u8::from_str_radix(oct, 8).ok()?;
        return val.is_ascii().then_some(val);
    }
    // Quoted single ASCII byte (e.g. `'0'` -> 48, `' '` -> 32).
    let bytes = raw.as_bytes();
    if bytes.len() == 3 && bytes[0] == b'\'' && bytes[2] == b'\'' && bytes[1].is_ascii() {
        return Some(bytes[1]);
    }
    if raw.contains(char::is_whitespace) {
        return None;
    }
    // Bare ASCII digits parse as decimal 0..=127 (reject leading zeros on multi-digit inputs).
    if bytes.iter().all(|b| b.is_ascii_digit()) {
        if bytes.len() > 1 && bytes[0] == b'0' {
            return None;
        }
        let val: u8 = raw.parse().ok()?;
        return val.is_ascii().then_some(val);
    }
    if let Some(code) = lookup_ascii_name(&raw.to_ascii_lowercase()) {
        return Some(code);
    }
    (bytes.len() == 1 && bytes[0].is_ascii()).then_some(bytes[0])
}

/// Evaluate `ascii <char|dec|0xhex|0ooct|name>` strictly within `0..=127` with safe labels.
pub(in crate::apps_and_store::omniray_dev) fn eval_ascii(arg: &str) -> Option<OmniEvalResult> {
    let code = parse_ascii_code(arg.trim())?;
    let (label, detail) = if code <= 31 {
        let &(abbr, desc, esc) = C0_CONTROLS.get(usize::from(code))?;
        let d = if esc.is_empty() {
            format!("Control ({desc})")
        } else {
            format!("Control ({desc}) · {esc}")
        };
        (abbr.to_string(), d)
    } else if code == 32 {
        ("SPACE".to_string(), "Whitespace (Space)".to_string())
    } else if code == 127 {
        ("DEL".to_string(), "Control (Delete)".to_string())
    } else {
        let ch = char::from(code);
        let cat = match code {
            b'0'..=b'9' => "Digit",
            b'A'..=b'Z' => "Uppercase",
            b'a'..=b'z' => "Lowercase",
            _ => "Punctuation",
        };
        (format!("'{ch}'"), cat.to_string())
    };

    Some(OmniEvalResult {
        primary_output: format!("{label} · {code} · 0x{code:02X}"),
        subtitle: format!(
            "{detail} · DEC {code} · HEX 0x{code:02X} · OCT 0o{code:03o} · BIN {code:08b}"
        ),
        color: None,
    })
}

struct SemVer<'a> {
    major: &'a str,
    minor: &'a str,
    patch: &'a str,
    prerelease: Option<&'a str>,
    has_build: bool,
}

fn is_strict_uint(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s.len() == 1 || !s.starts_with('0'))
}

fn is_semver_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

fn cmp_numeric_str(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.as_bytes().cmp(b.as_bytes()))
}

fn parse_semver(raw: &str) -> Option<SemVer<'_>> {
    if raw.is_empty() || raw.len() > MAX_SEMVER_TOKEN_BYTES || !raw.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    let body = raw.strip_prefix('v').or_else(|| raw.strip_prefix('V')).unwrap_or(raw);

    // Split `+build` before `-prerelease` so hyphens inside build metadata stay valid (SemVer §10).
    let (before_build, build) = match body.split_once('+') {
        Some((left, meta)) => (left, Some(meta)),
        None => (body, None),
    };
    if let Some(meta) = build
        && (meta.is_empty()
            || meta
                .split('.')
                .any(|id| id.is_empty() || !id.bytes().all(is_semver_ident_char)))
    {
        return None;
    }

    let (core, prerelease) = match before_build.split_once('-') {
        Some((left, pre)) => (left, Some(pre)),
        None => (before_build, None),
    };
    if let Some(pre) = prerelease {
        for id in pre.split('.') {
            if id.is_empty() || !id.bytes().all(is_semver_ident_char) {
                return None;
            }
            if id.bytes().all(|b| b.is_ascii_digit()) && !is_strict_uint(id) {
                return None;
            }
        }
    }

    let mut core_parts = core.split('.');
    let major = core_parts.next()?;
    let minor = core_parts.next()?;
    let patch = core_parts.next()?;
    if core_parts.next().is_some()
        || !is_strict_uint(major)
        || !is_strict_uint(minor)
        || !is_strict_uint(patch)
    {
        return None;
    }

    Some(SemVer {
        major,
        minor,
        patch,
        prerelease,
        has_build: build.is_some(),
    })
}

fn cmp_prerelease(a: Option<&str>, b: Option<&str>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (Some(pa), Some(pb)) => {
            let mut ia = pa.split('.');
            let mut ib = pb.split('.');
            loop {
                match (ia.next(), ib.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(xa), Some(xb)) => {
                        let a_num = xa.bytes().all(|c| c.is_ascii_digit());
                        let b_num = xb.bytes().all(|c| c.is_ascii_digit());
                        let ord = match (a_num, b_num) {
                            (true, true) => cmp_numeric_str(xa, xb),
                            (true, false) => Ordering::Less,
                            (false, true) => Ordering::Greater,
                            (false, false) => xa.as_bytes().cmp(xb.as_bytes()),
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                }
            }
        }
    }
}

/// Evaluate `semver <v1> <v2>` per strict SemVer 2.0.0 precedence rules.
pub(in crate::apps_and_store::omniray_dev) fn eval_semver(arg: &str) -> Option<OmniEvalResult> {
    let trimmed = arg.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SEMVER_INPUT_BYTES {
        return None;
    }

    let mut parts = trimmed.split_whitespace();
    let v1 = parts.next()?;
    let v2 = parts.next()?;
    if parts.next().is_some() {
        return None;
    }

    let a = parse_semver(v1)?;
    let b = parse_semver(v2)?;
    let maj_ord = cmp_numeric_str(a.major, b.major);
    let min_ord = cmp_numeric_str(a.minor, b.minor);
    let pat_ord = cmp_numeric_str(a.patch, b.patch);
    let pre_ord = cmp_prerelease(a.prerelease, b.prerelease);

    let (ord, decided) = if maj_ord != Ordering::Equal {
        (maj_ord, "major")
    } else if min_ord != Ordering::Equal {
        (min_ord, "minor")
    } else if pat_ord != Ordering::Equal {
        (pat_ord, "patch")
    } else if pre_ord != Ordering::Equal {
        (pre_ord, "prerelease")
    } else if a.has_build || b.has_build {
        (Ordering::Equal, "equal, build ignored")
    } else {
        (Ordering::Equal, "equal")
    };

    let sym = match ord {
        Ordering::Less => "<",
        Ordering::Equal => "=",
        Ordering::Greater => ">",
    };
    let build_note = if decided != "equal, build ignored" && (a.has_build || b.has_build) {
        " · +build ignored"
    } else {
        ""
    };

    Some(OmniEvalResult {
        primary_output: format!("{v1} {sym} {v2}"),
        subtitle: format!("SemVer 2.0.0 ({decided}){build_note}"),
        color: None,
    })
}
