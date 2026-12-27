//! Single-language UI copy validator enforcing pure `zh_CN` / `en_US` strings.
//!
//! Validates tokens against [`super::allowlist`], numeric technical units, keychords,
//! sysctl/config filenames, and IANA timezone names. Does NOT own locale parsing
//! ([`super::locale`]) or static word lists ([`super::allowlist`]).

use std::borrow::Cow;

use crate::tokens::is_bidi_format_char;

use super::allowlist::{
    ALLOWED_ZH_LATIN_PROPER_NOUNS, FORBIDDEN_META_ASCII_LOWER, FORBIDDEN_META_CJK,
};
use super::locale::{CopyViolation, IntoUiLocale, UiLocale, contains_cjk};

fn is_numeric_unit_or_version(token: &str) -> bool {
    if let Some(rest) = token.strip_prefix('v').or_else(|| token.strip_prefix('V'))
        && !rest.is_empty()
        && rest.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return true;
    }

    // Screen resolutions like `3840x2160` or scale factors like `1.25x`.
    if let Some((lhs, rhs)) = token.split_once('x').or_else(|| token.split_once('X'))
        && !lhs.is_empty()
        && lhs.chars().any(|c| c.is_ascii_digit())
        && lhs.chars().all(|c| c.is_ascii_digit() || c == '.')
        && rhs.chars().all(|c| c.is_ascii_digit())
    {
        return true;
    }

    // Function keys `F1`..`F24` (require strict numeric suffix so `Fn`/`FA`/`FB` are rejected).
    if let Some(rest) = token.strip_prefix('F')
        && !rest.is_empty()
        && rest.chars().all(|c| c.is_ascii_digit())
        && matches!(rest.parse::<u8>(), Ok(1..=24))
    {
        return true;
    }

    // Output connector IDs & Linux device nodes like `DP-6`, `HDMI-A-1`, `eDP-1`, `card0`.
    for prefix in ["DP-", "HDMI-", "eDP-", "DVI-", "USB-", "card", "renderD", "nvme"] {
        if let Some(rest) = token.strip_prefix(prefix)
            && !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_digit() || c == '-' || c == 'A' || c == 'B' || c == 'n' || c == 'p')
        {
            return true;
        }
    }

    // Standard 6-byte colon-separated MAC addresses (`6C:2F:80:90:A3:7A`).
    if token.contains(':') {
        let octets: Vec<&str> = token.split(':').collect();
        if octets.len() == 6
            && octets
                .iter()
                .all(|o| o.len() == 2 && o.chars().all(|c| c.is_ascii_hexdigit()))
        {
            return true;
        }
    }

    // Numeric measurements with technical units (`160Hz`, `48kHz`, `512MiB`, `14ms`, `65°C`, `4K`, `1080p`).
    let num_end = token
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+'))
        .unwrap_or(token.len());
    if num_end == 0 || !token[..num_end].chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    let unit = token[num_end..].trim_start_matches('°');
    matches!(
        unit,
        "Hz" | "kHz"
            | "MHz"
            | "GHz"
            | "ms"
            | "us"
            | "ns"
            | "s"
            | "m"
            | "h"
            | "px"
            | "pt"
            | "B"
            | "KB"
            | "KiB"
            | "MB"
            | "MiB"
            | "GB"
            | "GiB"
            | "TB"
            | "TiB"
            | "B/s"
            | "K/s"
            | "M/s"
            | "G/s"
            | "KB/s"
            | "MB/s"
            | "GB/s"
            | "KiB/s"
            | "MiB/s"
            | "GiB/s"
            | "M"
            | "G"
            | "bps"
            | "Kbps"
            | "Mbps"
            | "Gbps"
            | "W"
            | "Wh"
            | "mW"
            | "V"
            | "mV"
            | "A"
            | "mA"
            | "C"
            | "K"
            | "p"
            | "x"
    )
}

fn is_keychord_token(token: &str) -> bool {
    let parts: Vec<&str> = token.split('+').collect();
    if parts.len() < 2 || parts.iter().any(|p| p.is_empty()) {
        return false;
    }
    let has_modifier = parts[..parts.len() - 1]
        .iter()
        .all(|m| matches!(*m, "Mod" | "Super" | "Ctrl" | "Alt" | "Shift" | "XF86"));
    if !has_modifier {
        return false;
    }
    let key = parts[parts.len() - 1];
    // Final key segment must be a single ASCII alphanumeric/symbol key, F1..F24, known keycap,
    // or XF86 media/hardware keysym (never arbitrary English prose like `Super+hello`).
    (key.len() == 1 && key.bytes().all(|b| b.is_ascii_graphic()))
        || is_numeric_unit_or_version(key)
        || matches_allowed_proper_noun(key)
        || parts.contains(&"XF86")
        || matches!(
            key,
            "Left" | "Right" | "Up" | "Down" | "Wheel" | "Scroll" | "Click" | "Slash" | "Minus"
                | "Equal" | "Comma" | "Period" | "BackSpace" | "Page_Up" | "Page_Down"
        )
}

fn matches_allowed_proper_noun(candidate: &str) -> bool {
    ALLOWED_ZH_LATIN_PROPER_NOUNS
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(candidate))
}

fn is_technical_filename_or_sysctl(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();

    // Kernel sysctl keys (e.g. `vm.swappiness`, `kernel.yama.ptrace_scope`, `fs.inotify.max_user_watches`).
    for prefix in ["vm.", "kernel.", "fs.", "net.", "xe."] {
        if let Some(rest) = lower.strip_prefix(prefix)
            && !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        {
            return true;
        }
    }

    // Technical config, systemd unit, shared library, and data filenames (e.g. `config.kdl`, `libpam.so.0`).
    const ALLOWED_FILE_EXTS: &[&str] = &[
        ".kdl",
        ".json",
        ".toml",
        ".yaml",
        ".yml",
        ".conf",
        ".css",
        ".ini",
        ".theme",
        ".fish",
        ".lua",
        ".rules",
        ".service",
        ".target",
        ".timer",
        ".socket",
        ".desktop",
        ".so",
        ".traineddata",
        ".db",
        ".sqlite",
        ".pacnew",
        ".pacsave",
        ".bak",
        ".tar.gz",
    ];
    for ext in ALLOWED_FILE_EXTS {
        if let Some(stem) = lower.strip_suffix(ext)
            && !stem.is_empty()
            && stem
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '@'))
        {
            return true;
        }
    }
    if let Some((stem, ver)) = lower.split_once(".so.")
        && !stem.is_empty()
        && !ver.is_empty()
        && ver.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return true;
    }

    false
}

fn is_allowed_zh_latin_token(raw_token: &str) -> bool {
    let trimmed = raw_token.trim_matches(|c: char| {
        matches!(
            c,
            ',' | '.' | ':' | ';' | '!' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\''
        )
    });
    if trimmed.is_empty() || !trimmed.chars().any(|c| c.is_ascii_alphabetic()) {
        return true;
    }
    // User handles (`@archuser`), hex colors (`#39c5bb`), and POSIX paths (`/etc/...`, `~/.config/...`).
    if trimmed.starts_with('@') && trimmed.len() > 1 {
        return true;
    }
    if let Some(hex) = trimmed.strip_prefix('#')
        && matches!(hex.len(), 6 | 8)
        && hex.chars().all(|c| c.is_ascii_hexdigit())
    {
        return true;
    }
    if trimmed.starts_with('/') || trimmed.starts_with("~/") {
        return true;
    }
    if is_keychord_token(trimmed)
        || is_numeric_unit_or_version(trimmed)
        || is_technical_filename_or_sysctl(trimmed)
    {
        return true;
    }
    if matches_allowed_proper_noun(trimmed) {
        return true;
    }
    // Slash-joined proper nouns such as `GTK3/GTK4`, `VA-API/Vulkan`, `SSH/Tailscale`.
    if trimmed.contains('/')
        && trimmed
            .split('/')
            .all(|part| !part.is_empty() && matches_allowed_proper_noun(part))
    {
        return true;
    }
    // Canonical IANA timezone identifiers (`Asia/Shanghai`, `America/New_York`, `UTC`, `UTC+8`, etc.).
    if is_iana_timezone_token(trimmed) {
        return true;
    }
    false
}

fn is_iana_timezone_token(token: &str) -> bool {
    if matches!(token, "UTC" | "GMT" | "IANA" | "NTP") {
        return true;
    }
    if let Some(rest) = token.strip_prefix("UTC").or_else(|| token.strip_prefix("GMT"))
        && (rest.starts_with('+') || rest.starts_with('-'))
        && rest.len() >= 2
        && rest[1..].chars().all(|c| c.is_ascii_digit() || c == ':')
    {
        return true;
    }
    const IANA_REGIONS: &[&str] = &[
        "Africa",
        "America",
        "Antarctica",
        "Arctic",
        "Asia",
        "Atlantic",
        "Australia",
        "Etc",
        "Europe",
        "Indian",
        "Pacific",
    ];
    if let Some((region, rest)) = token.split_once('/')
        && IANA_REGIONS.contains(&region)
        && !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '/'))
    {
        return true;
    }
    false
}

/// Validate that a user-facing UI string strictly obeys single-language rules for `locale`
/// and contains zero engineering report / comparison meta-copy.
pub fn validate_single_language_copy(
    locale: impl IntoUiLocale,
    text: &str,
) -> Result<(), CopyViolation> {
    let loc = locale.into_ui_locale();

    // Strip canonical 17 Bidi/invisible format chars and control chars before meta-phrase checks
    // so injected zero-width/control scalars cannot split and evade substring matching.
    let meta_sanitized: Cow<'_, str> =
        if text.chars().any(|c| c.is_control() || is_bidi_format_char(c)) {
            Cow::Owned(
                text.chars()
                    .filter(|&c| !c.is_control() && !is_bidi_format_char(c))
                    .collect(),
            )
        } else {
            Cow::Borrowed(text)
        };

    for &phrase in FORBIDDEN_META_CJK {
        if meta_sanitized.contains(phrase) {
            return Err(CopyViolation::ForbiddenMetaPhrase {
                phrase,
                text: text.to_string(),
            });
        }
    }

    let lower = meta_sanitized.to_ascii_lowercase();
    for &phrase in FORBIDDEN_META_ASCII_LOWER {
        if lower.contains(phrase) {
            return Err(CopyViolation::ForbiddenMetaPhrase {
                phrase,
                text: text.to_string(),
            });
        }
    }

    match loc {
        UiLocale::EnUs => {
            if contains_cjk(text) {
                return Err(CopyViolation::CjkInEnglishCopy {
                    text: text.to_string(),
                });
            }
            Ok(())
        }
        UiLocale::ZhCn => {
            // Detect side-by-side `" · "` or `" | "` bilingual concatenation where one side has CJK
            // and another side is non-CJK English prose.
            for sep in ['·', '|'] {
                if text.contains(sep) {
                    let parts: Vec<&str> = text.split(sep).map(str::trim).collect();
                    let any_cjk = parts.iter().any(|p| contains_cjk(p));
                    if any_cjk {
                        for part in &parts {
                            if !part.is_empty()
                                && !contains_cjk(part)
                                && part.chars().any(|c| c.is_ascii_alphabetic())
                                && !part
                                    .split_whitespace()
                                    .all(is_allowed_zh_latin_token)
                            {
                                return Err(CopyViolation::BilingualConcatenation {
                                    text: text.to_string(),
                                });
                            }
                        }
                    }
                }
            }

            // Every ASCII word inside `zh_CN` copy MUST be a genuine proper noun, technical acronym,
            // keycap/keychord, handle, hex color, path, or numeric unit!
            let mut token = String::new();
            for ch in text.chars() {
                if ch.is_ascii_alphanumeric()
                    || matches!(ch, '_' | '+' | '-' | '/' | '.' | '@' | '#' | ':' | '°')
                {
                    token.push(ch);
                } else if !token.is_empty() {
                    if !is_allowed_zh_latin_token(&token) {
                        return Err(CopyViolation::DisallowedEnglishInChinese {
                            token,
                            text: text.to_string(),
                        });
                    }
                    token.clear();
                }
            }
            if !token.is_empty() && !is_allowed_zh_latin_token(&token) {
                return Err(CopyViolation::DisallowedEnglishInChinese {
                    token,
                    text: text.to_string(),
                });
            }

            Ok(())
        }
    }
}
