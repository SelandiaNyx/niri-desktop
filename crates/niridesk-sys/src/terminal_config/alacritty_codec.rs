//! Alacritty (`>= 0.13` TOML schema) override drop-in renderer and lossless `[general] import`
//! patcher (ensuring the theme loads BEFORE `niridesk-overrides.toml` while preserving custom imports).
//!
//! - **What this file owns**: `escape_toml_basic_string`, `format_f32_clean`,
//!   `render_alacritty_overrides_toml`, and `patch_alacritty_toml_imports`.
//! - **Explicitly does NOT touch**: Disk I/O (`state_and_ops`) or Foot/Kitty/Ghostty codecs.

use super::models::{
    ALACRITTY_OVERRIDES_IMPORT_STR, ALACRITTY_THEME_IMPORT_STR, TerminalCursorBlink,
    TerminalCursorShape, TerminalDecorations, TerminalStudioPrefs, is_bidi_or_format_char,
};
use crate::system_ops::SystemOpsError;

pub(super) fn escape_toml_basic_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            c if c.is_ascii_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub(super) fn format_f32_clean(v: f32) -> String {
    if !v.is_finite() {
        return String::from("0");
    }
    let s = format!("{v:.2}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" {
        String::from("0")
    } else {
        trimmed.to_string()
    }
}

/// Render an isolated Alacritty `>= 0.13` TOML override file (`alacritty/niridesk-overrides.toml`).
pub fn render_alacritty_overrides_toml(
    prefs: &TerminalStudioPrefs,
) -> Result<String, SystemOpsError> {
    let p = prefs.sanitized()?;
    let decorations = match p.decorations {
        TerminalDecorations::None => "None",
        TerminalDecorations::Full => "Full",
    };
    let shape = match p.cursor_shape {
        TerminalCursorShape::Beam => "Beam",
        TerminalCursorShape::Block => "Block",
        TerminalCursorShape::Underline => "Underline",
    };
    let blinking = match p.cursor_blinking {
        TerminalCursorBlink::On => "On",
        TerminalCursorBlink::Off => "Off",
        TerminalCursorBlink::Always => "Always",
    };

    let mut out = String::new();
    out.push_str("# Managed by NiriDesk Terminal Studio (isolated override drop-in).\n");
    out.push_str("# Edit safely via Studio -> Terminal or remove using Reset Overrides.\n\n");
    out.push_str("[general]\n");
    out.push_str("live_config_reload = true\n\n");

    out.push_str("[window]\n");
    out.push_str(&format!("opacity = {}\n", format_f32_clean(p.opacity)));
    out.push_str(&format!(
        "padding = {{ x = {}, y = {} }}\n",
        p.padding_x, p.padding_y
    ));
    out.push_str(&format!("dynamic_padding = {}\n", p.dynamic_padding));
    out.push_str(&format!("decorations = \"{decorations}\"\n\n"));

    out.push_str("[font]\n");
    out.push_str(&format!("size = {}\n", format_f32_clean(p.font_size_pt)));
    out.push_str(&format!("offset = {{ x = 0, y = {} }}\n", p.line_offset_y));
    if !p.font_family.is_empty() {
        let escaped = escape_toml_basic_string(&p.font_family);
        out.push_str(&format!("\n[font.normal]\nfamily = \"{escaped}\"\n"));
        out.push_str(&format!("\n[font.bold]\nfamily = \"{escaped}\"\n"));
        out.push_str(&format!("\n[font.italic]\nfamily = \"{escaped}\"\n"));
        out.push_str(&format!("\n[font.bold_italic]\nfamily = \"{escaped}\"\n"));
    }

    out.push_str("\n[cursor]\n");
    out.push_str(&format!(
        "style = {{ shape = \"{shape}\", blinking = \"{blinking}\" }}\n"
    ));
    out.push_str(&format!("unfocused_hollow = {}\n\n", p.unfocused_hollow));

    out.push_str("[scrolling]\n");
    out.push_str(&format!("history = {}\n\n", p.scrollback_lines));

    out.push_str("[selection]\n");
    out.push_str(&format!("save_to_clipboard = {}\n\n", p.copy_on_select));

    out.push_str("[bell]\n");
    out.push_str(&format!("duration = {}\n", p.visual_bell_ms));
    Ok(out)
}

fn parse_toml_string_array_items(array_body: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut chars = array_body.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '#' => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                let mut val = String::new();
                let mut escaped = false;
                for c in chars.by_ref() {
                    if escaped {
                        let un = match c {
                            'n' => '\n',
                            'r' => '\r',
                            't' => '\t',
                            other => other,
                        };
                        val.push(un);
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        break;
                    } else {
                        val.push(c);
                    }
                }
                if !val.is_empty() {
                    items.push(val);
                }
            }
            '\'' => {
                let mut val = String::new();
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    val.push(c);
                }
                if !val.is_empty() {
                    items.push(val);
                }
            }
            _ => {}
        }
    }

    items
}

fn format_toml_import_line(imports: &[String]) -> String {
    let quoted: Vec<String> = imports
        .iter()
        .map(|s| format!("\"{}\"", escape_toml_basic_string(s)))
        .collect();
    format!("import = [{}]", quoted.join(", "))
}

/// Losslessly patch `[general] import = [...]` in `alacritty.toml`, ensuring the NiriDesk theme
/// (when `follow_theme` is true) loads BEFORE `niridesk-overrides.toml` (when `include_overrides`
/// is true) while preserving every custom user import, comment, and unrelated TOML table.
pub fn patch_alacritty_toml_imports(
    existing: &str,
    follow_theme: bool,
    include_overrides: bool,
) -> String {
    let lines: Vec<&str> = existing.lines().collect();
    let mut out_lines: Vec<String> = Vec::new();
    let mut preserved_imports: Vec<String> = Vec::new();
    let mut in_general = false;
    let mut saw_general = false;
    let mut import_inserted_in_general = false;
    let mut i = 0;

    let is_managed_import = |s: &str| {
        s == ALACRITTY_THEME_IMPORT_STR
            || s == ALACRITTY_OVERRIDES_IMPORT_STR
            || s.ends_with("/niri/theme/alacritty.toml")
            || s.ends_with("/alacritty/niridesk-overrides.toml")
    };

    let build_final_imports = |user_imports: &[String]| -> Vec<String> {
        let mut final_list = Vec::new();
        for item in user_imports {
            if !final_list.contains(item) {
                final_list.push(item.clone());
            }
        }
        if follow_theme {
            final_list.push(ALACRITTY_THEME_IMPORT_STR.to_string());
        }
        if include_overrides {
            final_list.push(ALACRITTY_OVERRIDES_IMPORT_STR.to_string());
        }
        final_list
    };

    while i < lines.len() {
        let line = lines[i];
        let trimmed = strip_toml_inline_comment(line).trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_general && !import_inserted_in_general {
                let merged = build_final_imports(&preserved_imports);
                out_lines.push(format_toml_import_line(&merged));
                import_inserted_in_general = true;
            }
            let header = trimmed[1..trimmed.len() - 1].trim();
            in_general = header == "general";
            if in_general {
                saw_general = true;
            }
            out_lines.push(line.to_string());
            i += 1;
            continue;
        }

        if in_general
            && let Some((k_raw, v_raw)) = trimmed.split_once('=')
            && k_raw.trim() == "import"
            && v_raw.trim_start().starts_with('[')
        {
            // Collect single-line or multi-line TOML array until matching `]` outside quotes/comments.
            let mut body = strip_toml_inline_comment(v_raw).to_string();
            while !toml_array_has_closing_bracket(&body) && i + 1 < lines.len() {
                i += 1;
                body.push('\n');
                body.push_str(strip_toml_inline_comment(lines[i]));
            }
            let inner = body
                .split_once('[')
                .and_then(|(_, rest)| rest.rsplit_once(']'))
                .map_or("", |(mid, _)| mid);
            for item in parse_toml_string_array_items(inner) {
                let has_unsafe = item
                    .chars()
                    .any(|c| c.is_control() || is_bidi_or_format_char(c));
                if !has_unsafe && !is_managed_import(&item) && !preserved_imports.contains(&item) {
                    preserved_imports.push(item);
                }
            }
            // Emit the placeholder at most once so duplicate `import = [...]` keys never leave a
            // literal `__NIRIDESK_IMPORT_SLOT__` token behind.
            if !import_inserted_in_general {
                out_lines.push(String::from("__NIRIDESK_IMPORT_SLOT__"));
                import_inserted_in_general = true;
            }
            i += 1;
            continue;
        }

        out_lines.push(line.to_string());
        i += 1;
    }

    let final_imports = build_final_imports(&preserved_imports);
    let import_line = format_toml_import_line(&final_imports);

    if let Some(slot) = out_lines
        .iter_mut()
        .find(|l| l.as_str() == "__NIRIDESK_IMPORT_SLOT__")
    {
        *slot = import_line;
    } else if saw_general && !import_inserted_in_general {
        out_lines.push(import_line);
    } else if !saw_general {
        let mut header = vec!["[general]".to_string(), import_line];
        if !out_lines.is_empty() {
            header.push(String::new());
        }
        header.extend(out_lines);
        out_lines = header;
    }

    let mut out = out_lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Strip an unquoted inline TOML `# ...` comment while preserving `#` inside quotes.
fn strip_toml_inline_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' => return &line[..idx],
            _ => {}
        }
    }
    line
}

/// Return `true` when `body` contains a `]` outside single/double quotes.
fn toml_array_has_closing_bracket(body: &str) -> bool {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for ch in body.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            ']' => return true,
            _ => {}
        }
    }
    false
}
