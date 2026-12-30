//! Strict font pair conversion shared by the local appearance editor and
//! typed file requests. No GTK or Niri write path is exposed from here.

use super::types_and_validation::{validate_font_family_name, validate_font_size_pt};
use crate::system_ops::SystemOpsError;

/// Split a GTK `gtk-font-name` string (e.g. `"Adwaita Sans 10"` or `"JetBrainsMono Nerd Font 11.5"`)
/// into `(family, optional_pt_size)`.
pub fn split_gtk_font_name(raw: &str) -> (String, Option<u32>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), None);
    }
    if let Some((head, tail)) = trimmed.rsplit_once(char::is_whitespace)
        && !head.trim().is_empty()
        && let Ok(parsed_f) = tail.trim().parse::<f64>()
        && parsed_f.is_finite()
        && (4.0..=72.0).contains(&parsed_f)
    {
        let rounded = (parsed_f.round() as u32).clamp(6, 48);
        return (head.trim().to_string(), Some(rounded));
    }
    (trimmed.to_string(), None)
}

/// Format a validated `(family, size_pt)` pair into a GTK `gtk-font-name` value.
pub fn format_gtk_font_name(family: &str, size_pt: u32) -> Result<String, SystemOpsError> {
    let clean = validate_font_family_name(family)?;
    let valid_pt = validate_font_size_pt(size_pt)?;
    Ok(format!("{clean} {valid_pt}"))
}
