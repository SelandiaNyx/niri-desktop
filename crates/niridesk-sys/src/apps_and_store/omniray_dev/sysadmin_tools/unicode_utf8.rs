//! Unicode codepoint/scalar inspector (labeling control, Bidi, and zero-width scalars safely
//! so Omni-Ray text is never visually reversed) and UTF-8 hex byte encoder.

use std::fmt::Write as _;

use crate::apps_and_store::omniray_eval::OmniEvalResult;

const MAX_UTF8_INPUT_BYTES: usize = 64;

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

fn invisible_or_bidi_char_label(ch: char) -> Option<&'static str> {
    match ch {
        '\u{00A0}' => Some("NBSP"),
        '\u{00AD}' => Some("SHY"),
        '\u{061C}' => Some("ALM"),
        '\u{1680}' => Some("OGHAM SPACE"),
        '\u{2000}' => Some("EN QUAD"),
        '\u{2001}' => Some("EM QUAD"),
        '\u{2002}' => Some("EN SPACE"),
        '\u{2003}' => Some("EM SPACE"),
        '\u{2004}' => Some("3/EM SPACE"),
        '\u{2005}' => Some("4/EM SPACE"),
        '\u{2006}' => Some("6/EM SPACE"),
        '\u{2007}' => Some("FIG SPACE"),
        '\u{2008}' => Some("PUNCT SPACE"),
        '\u{2009}' => Some("THIN SPACE"),
        '\u{200A}' => Some("HAIR SPACE"),
        '\u{200B}' => Some("ZWSP"),
        '\u{200C}' => Some("ZWNJ"),
        '\u{200D}' => Some("ZWJ"),
        '\u{200E}' => Some("LRM"),
        '\u{200F}' => Some("RLM"),
        '\u{2028}' => Some("LS"),
        '\u{2029}' => Some("PS"),
        '\u{202A}' => Some("LRE"),
        '\u{202B}' => Some("RLE"),
        '\u{202C}' => Some("PDF"),
        '\u{202D}' => Some("LRO"),
        '\u{202E}' => Some("RLO"),
        '\u{202F}' => Some("NNBSP"),
        '\u{205F}' => Some("MMSP"),
        '\u{2060}' => Some("WJ"),
        '\u{2066}' => Some("LRI"),
        '\u{2067}' => Some("RLI"),
        '\u{2068}' => Some("FSI"),
        '\u{2069}' => Some("PDI"),
        '\u{3000}' => Some("IDEO SPACE"),
        '\u{FEFF}' => Some("BOM"),
        _ => None,
    }
}

pub(in crate::apps_and_store::omniray_dev) fn eval_unicode_char(arg: &str) -> Option<OmniEvalResult> {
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
    } else if let Some(lbl) = invisible_or_bidi_char_label(ch) {
        lbl.to_string()
    } else if ch == ' ' {
        "SPACE".to_string()
    } else if ch.is_whitespace() {
        "WS".to_string()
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

pub(in crate::apps_and_store::omniray_dev) fn eval_utf8_bytes(arg: &str) -> Option<OmniEvalResult> {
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
