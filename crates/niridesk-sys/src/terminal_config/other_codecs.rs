//! Foot, Kitty, and Ghostty override drop-in renderers and lossless include patchers.
//!
//! - **What this file owns**: `render_foot_overrides_ini`, `patch_foot_ini_include`,
//!   `render_kitty_overrides_conf`, `patch_kitty_conf_include`,
//!   `render_ghostty_overrides_conf`, and `patch_ghostty_config_include`.
//! - **Explicitly does NOT touch**: Alacritty TOML (`alacritty_codec`) or disk I/O (`state_and_ops`).

use super::alacritty_codec::format_f32_clean;
use super::models::{
    TerminalCursorBlink, TerminalCursorShape, TerminalDecorations, TerminalStudioPrefs,
    is_bidi_or_format_char,
};
use crate::system_ops::SystemOpsError;

fn validate_override_font_family(
    font: &str,
    extra_forbidden: &[char],
) -> Result<(), SystemOpsError> {
    if font.chars().any(|c| {
        matches!(c, '[' | ']' | '=' | ';' | '#' | '"' | '\\') || extra_forbidden.contains(&c)
    }) {
        return Err(SystemOpsError::Validation(
            "terminal font family contains disallowed config delimiter characters".into(),
        ));
    }
    Ok(())
}

/// Render an isolated Foot INI override file (`foot/niridesk-overrides.ini`).
pub fn render_foot_overrides_ini(prefs: &TerminalStudioPrefs) -> Result<String, SystemOpsError> {
    let p = prefs.sanitized()?;
    validate_override_font_family(&p.font_family, &[':', ','])?;
    let shape = match p.cursor_shape {
        TerminalCursorShape::Beam => "beam",
        TerminalCursorShape::Block => "block",
        TerminalCursorShape::Underline => "underline",
    };
    let blink = match p.cursor_blinking {
        TerminalCursorBlink::Off => "no",
        TerminalCursorBlink::On | TerminalCursorBlink::Always => "yes",
    };
    let unfocused = if p.unfocused_hollow {
        "hollow"
    } else {
        "unchanged"
    };
    let csd = match p.decorations {
        TerminalDecorations::None => "none",
        TerminalDecorations::Full => "server",
    };
    let visual_bell = if p.visual_bell_ms > 0 { "yes" } else { "no" };
    let sel_target = if p.copy_on_select {
        "clipboard"
    } else {
        "primary"
    };

    let mut out = String::new();
    out.push_str("# Managed by NiriDesk Terminal Studio (isolated override drop-in).\n\n");
    out.push_str("[main]\n");
    let font_spec = if p.font_family.is_empty() {
        format!("monospace:size={}", format_f32_clean(p.font_size_pt))
    } else {
        format!(
            "{}:size={}",
            p.font_family,
            format_f32_clean(p.font_size_pt)
        )
    };
    out.push_str(&format!("font={font_spec}\n"));
    out.push_str(&format!("pad={}x{}\n", p.padding_x, p.padding_y));
    out.push_str(&format!("selection-target={sel_target}\n\n"));

    out.push_str("[colors]\n");
    out.push_str(&format!("alpha={}\n\n", format_f32_clean(p.opacity)));

    out.push_str("[scrollback]\n");
    out.push_str(&format!("lines={}\n\n", p.scrollback_lines));

    out.push_str("[cursor]\n");
    out.push_str(&format!("style={shape}\n"));
    out.push_str(&format!("blink={blink}\n"));
    out.push_str(&format!("unfocused-style={unfocused}\n\n"));

    out.push_str("[bell]\n");
    out.push_str(&format!("visual={visual_bell}\n\n"));

    out.push_str("[csd]\n");
    out.push_str(&format!("preferred={csd}\n"));
    Ok(out)
}

/// Losslessly insert or remove `include=<override_path>` under `[main]` in `foot.ini`.
pub fn patch_foot_ini_include(existing: &str, override_path: &str, include: bool) -> String {
    let safe_path = !override_path.is_empty()
        && !override_path
            .chars()
            .any(|c| c.is_control() || is_bidi_or_format_char(c));
    let effective_include = include && safe_path;
    let target_line = if safe_path {
        format!("include={override_path}")
    } else {
        String::new()
    };
    let mut lines: Vec<String> = Vec::new();
    let mut in_main = false;
    let mut has_main = false;
    let mut saw_override = false;

    for raw_line in existing.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_main && effective_include && !saw_override {
                lines.push(target_line.clone());
                saw_override = true;
            }
            let section = trimmed[1..trimmed.len() - 1].trim();
            in_main = section == "main";
            if in_main {
                has_main = true;
            }
            lines.push(raw_line.to_string());
            continue;
        }
        if trimmed.starts_with("include=")
            && ((!target_line.is_empty() && trimmed == target_line)
                || trimmed.ends_with("/foot/niridesk-overrides.ini"))
        {
            if effective_include && in_main && !saw_override {
                lines.push(target_line.clone());
                saw_override = true;
            }
            continue;
        }
        lines.push(raw_line.to_string());
    }

    if effective_include && !saw_override {
        if has_main {
            lines.push(target_line);
        } else {
            let mut prefix = vec!["[main]".to_string(), target_line];
            if !lines.is_empty() {
                prefix.push(String::new());
            }
            prefix.extend(lines);
            lines = prefix;
        }
    }

    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Render an isolated Kitty config override file (`kitty/niridesk-overrides.conf`).
pub fn render_kitty_overrides_conf(prefs: &TerminalStudioPrefs) -> Result<String, SystemOpsError> {
    let p = prefs.sanitized()?;
    validate_override_font_family(&p.font_family, &[])?;
    let shape = match p.cursor_shape {
        TerminalCursorShape::Beam => "beam",
        TerminalCursorShape::Block => "block",
        TerminalCursorShape::Underline => "underline",
    };
    let blink_interval = match p.cursor_blinking {
        TerminalCursorBlink::Off => "0",
        TerminalCursorBlink::On | TerminalCursorBlink::Always => "0.5",
    };
    let hide_deco = match p.decorations {
        TerminalDecorations::None => "yes",
        TerminalDecorations::Full => "no",
    };
    let bell_sec = format_f32_clean(f32::from(p.visual_bell_ms) / 1000.0);

    let mut out = String::new();
    out.push_str("# Managed by NiriDesk Terminal Studio (isolated override drop-in).\n");
    if !p.font_family.is_empty() {
        out.push_str(&format!("font_family {}\n", p.font_family));
    }
    out.push_str(&format!("font_size {}\n", format_f32_clean(p.font_size_pt)));
    if p.line_offset_y != 0 {
        out.push_str(&format!("modify_font cell_height {:+}px\n", p.line_offset_y));
    }
    out.push_str(&format!("background_opacity {}\n", format_f32_clean(p.opacity)));
    out.push_str(&format!(
        "window_padding_width {} {}\n",
        p.padding_y, p.padding_x
    ));
    out.push_str(&format!("cursor_shape {shape}\n"));
    out.push_str(&format!("cursor_blink_interval {blink_interval}\n"));
    out.push_str(&format!("scrollback_lines {}\n", p.scrollback_lines));
    out.push_str(&format!(
        "copy_on_select {}\n",
        if p.copy_on_select { "yes" } else { "no" }
    ));
    out.push_str(&format!("visual_bell_duration {bell_sec}\n"));
    out.push_str(&format!("hide_window_decorations {hide_deco}\n"));
    Ok(out)
}

/// Losslessly insert or remove `include niridesk-overrides.conf` inside `kitty.conf`.
pub fn patch_kitty_conf_include(existing: &str, include: bool) -> String {
    let directive = "include niridesk-overrides.conf";
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| l.trim() != directive)
        .map(ToOwned::to_owned)
        .collect();
    if include {
        lines.push(directive.to_string());
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Render an isolated Ghostty override file (`ghostty/niridesk-overrides.conf`).
pub fn render_ghostty_overrides_conf(
    prefs: &TerminalStudioPrefs,
) -> Result<String, SystemOpsError> {
    let p = prefs.sanitized()?;
    validate_override_font_family(&p.font_family, &[])?;
    let shape = match p.cursor_shape {
        TerminalCursorShape::Beam => "bar",
        TerminalCursorShape::Block => "block",
        TerminalCursorShape::Underline => "underline",
    };
    let blink = !matches!(p.cursor_blinking, TerminalCursorBlink::Off);
    let deco = matches!(p.decorations, TerminalDecorations::Full);
    // Ghostty expresses `scrollback-limit` in bytes; approximate ~100 bytes per line.
    let scrollback_bytes = u64::from(p.scrollback_lines) * 100;

    let mut out = String::new();
    out.push_str("# Managed by NiriDesk Terminal Studio (isolated override drop-in).\n");
    if !p.font_family.is_empty() {
        out.push_str(&format!("font-family = {}\n", p.font_family));
    }
    out.push_str(&format!("font-size = {}\n", format_f32_clean(p.font_size_pt)));
    if p.line_offset_y != 0 {
        out.push_str(&format!("adjust-cell-height = {}\n", p.line_offset_y));
    }
    out.push_str(&format!("background-opacity = {}\n", format_f32_clean(p.opacity)));
    out.push_str(&format!("window-padding-x = {}\n", p.padding_x));
    out.push_str(&format!("window-padding-y = {}\n", p.padding_y));
    out.push_str(&format!("window-decoration = {deco}\n"));
    out.push_str(&format!("cursor-style = {shape}\n"));
    out.push_str(&format!("cursor-style-blink = {blink}\n"));
    out.push_str(&format!("scrollback-limit = {scrollback_bytes}\n"));
    out.push_str(&format!(
        "copy-on-select = {}\n",
        if p.copy_on_select { "clipboard" } else { "false" }
    ));
    Ok(out)
}

/// Losslessly insert or remove `config-file = ?niridesk-overrides.conf` inside `ghostty/config`.
pub fn patch_ghostty_config_include(existing: &str, include: bool) -> String {
    let directive = "config-file = ?niridesk-overrides.conf";
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| {
            let t = l.trim();
            t != directive && t != "config-file=?niridesk-overrides.conf"
        })
        .map(ToOwned::to_owned)
        .collect();
    if include {
        lines.push(directive.to_string());
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}
