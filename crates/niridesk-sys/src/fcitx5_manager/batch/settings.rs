//! The reviewed core and panel field edits. Shared by Save and by the
//! independent replay check during Undo. Preserve comments, line endings,
//! sparse inactive entries and nonselected controls in every existing file.

use super::super::{
    ini_primitives::{
        format_fcitx_bool as boolean, format_fcitx_font_value, strip_bidi_and_control,
    },
    list_index, parse_fcitx5_core_config, parse_fcitx5_ui_config,
};
use super::*;
use validation::put;

const TRIGGERS: &str = "Hotkey/TriggerKeys";

#[derive(Default)]
struct Keys<'a> {
    present: bool,
    ambiguous: bool,
    entries: BTreeMap<u32, &'a str>,
}

impl<'a> Keys<'a> {
    fn scan(raw: &'a str) -> Self {
        let mut keys = Self::default();
        let mut selected = false;
        for line in raw.lines().map(str::trim) {
            if let Some(name) = line.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
                selected = name == TRIGGERS;
                keys.present |= selected;
            } else if selected && let Some((key, val)) = line.split_once('=') {
                let key = key.trim();
                if let Some(i) = list_index(key) {
                    keys.ambiguous |= keys.entries.insert(i, val.trim()).is_some();
                } else if key.parse::<u32>().is_ok() {
                    keys.ambiguous = true;
                }
            }
        }
        keys
    }

    fn active(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.entries
            .iter()
            .enumerate()
            .take_while(|(index, (key, _))| **key as usize == *index)
            .map(|(_, (_, value))| *value)
    }

    fn replace(&self, raw: &str, requested: &[String]) -> Result<String> {
        if self.ambiguous {
            return Err(Problem::InvalidFormat);
        }
        let count = self.active().count();
        // Do not fill a gap if doing so would silently activate dormant
        // shortcuts beyond the end of the previous contiguous sequence.
        if self
            .entries
            .keys()
            .nth(count)
            .is_some_and(|key| *key as usize <= requested.len())
        {
            return Err(Problem::InvalidChoice);
        }
        let mut out = raw.to_owned();
        for index in requested.len()..count {
            out = put(&out, TRIGGERS, &index.to_string(), None);
        }
        for (index, value) in requested.iter().enumerate() {
            if self.entries.get(&(index as u32)).copied() != Some(value.as_str()) {
                out = put(&out, TRIGGERS, &index.to_string(), Some(value));
            }
        }
        if Keys::scan(&out)
            .active()
            .ne(requested.iter().map(String::as_str))
        {
            return Err(Problem::InvalidChoice);
        }
        Ok(out)
    }
}

/// Diagnostic compatibility parsers also describe hand-written values
/// after gaps. Only the contiguous active prefix belongs to the live form.
pub(super) fn effective(text: &str) -> Fcitx5CoreConfig {
    let mut config = parse_fcitx5_core_config(text);
    let keys = Keys::scan(text);
    if keys.present {
        config.trigger_keys = keys
            .active()
            .map(|v| strip_bidi_and_control(v, 160))
            .collect();
    }
    config
}

pub(super) fn core(before: Option<&str>, config: &Fcitx5CoreConfig) -> Result<String> {
    let new_file = before.is_none();
    let raw = before.unwrap_or_default();
    let old = effective(raw);
    let mut active = config.clone();
    // Older callers can pass the diagnostic parser's complete list,
    // including entries after the first gap. A change to another field
    // or just the first hotkey must not renumber or activate that tail.
    let diagnostics = parse_fcitx5_core_config(raw);
    if diagnostics.trigger_keys != old.trigger_keys
        && config.trigger_keys.get(1..) == diagnostics.trigger_keys.get(1..)
    {
        if config.trigger_keys == diagnostics.trigger_keys {
            active.trigger_keys.clone_from(&old.trigger_keys);
        } else if let Some(first) = config.trigger_keys.first() {
            active.trigger_keys = std::iter::once(first.clone())
                .chain(old.trigger_keys.iter().skip(1).cloned())
                .collect();
        }
    }
    let config = &active;
    let mut text = raw.to_owned();
    if new_file || old.trigger_keys != config.trigger_keys {
        let clean = config.sanitized().map_err(|_| Problem::InvalidChoice)?;
        if clean.trigger_keys != config.trigger_keys {
            return Err(Problem::InvalidChoice);
        }
        let keys = Keys::scan(raw);
        if keys.active().count() > 8
            || keys
                .active()
                .zip(&old.trigger_keys)
                .any(|(raw, shown)| raw != shown)
        {
            return Err(Problem::InvalidFormat);
        }
        text = keys.replace(raw, &clean.trigger_keys)?;
    }
    if !(1..=10).contains(&config.page_size) {
        return Err(Problem::InvalidChoice);
    }
    for (key, before, after) in [
        (
            "DefaultPageSize",
            old.page_size.to_string(),
            config.page_size.to_string(),
        ),
        (
            "ShareInputState",
            old.share_input_state.as_fcitx_value().into(),
            config.share_input_state.as_fcitx_value().into(),
        ),
        (
            "ShowInputMethodInformation",
            boolean(old.show_im_info_on_focus).into(),
            boolean(config.show_im_info_on_focus).into(),
        ),
        (
            "PreeditEnabledByDefault",
            boolean(old.preedit_enabled_by_default).into(),
            boolean(config.preedit_enabled_by_default).into(),
        ),
        (
            "ActiveByDefault",
            boolean(old.active_by_default).into(),
            boolean(config.active_by_default).into(),
        ),
    ] {
        if new_file || before != after {
            text = put(&text, "Behavior", key, Some(&after));
        }
    }
    Ok(text)
}

pub(super) fn panel(before: Option<&str>, config: &Fcitx5UiConfig) -> Result<String> {
    let mut text = before.unwrap_or_default().to_owned();
    let old = parse_fcitx5_ui_config(&text);
    let new_file = before.is_none();
    // Values in a hand-written file can be outside the selector's
    // vocabulary. Never normalize a quoted font or reject an unselected
    // theme just because the user changed a DPI or orientation switch.
    let theme_changed = new_file || old.theme != config.theme;
    let font_changed = old.font != config.font;
    let mut selected = config.clone();
    if !theme_changed {
        selected.theme.clear();
    }
    if !font_changed {
        selected.font.clear();
    }
    let clean = selected.sanitized().map_err(|_| Problem::InvalidChoice)?;
    if theme_changed {
        text = put(&text, "", "Theme", Some(&clean.theme));
    }
    if font_changed {
        let font = (!clean.font.is_empty()).then(|| format_fcitx_font_value(&clean.font));
        text = put(&text, "", "Font", font.as_deref());
    }
    for (key, before, after) in [
        (
            "Vertical Candidate List",
            old.vertical_candidate_list,
            clean.vertical_candidate_list,
        ),
        ("PerScreenDPI", old.per_screen_dpi, clean.per_screen_dpi),
        (
            "EnableFractionalScale",
            old.enable_fractional_scale,
            clean.enable_fractional_scale,
        ),
        (
            "PreferTextIcon",
            old.prefer_text_icon,
            clean.prefer_text_icon,
        ),
        (
            "UseInputMethodLanguageToDisplayText",
            old.use_im_lang_for_text,
            clean.use_im_lang_for_text,
        ),
    ] {
        if new_file || before != after {
            text = put(&text, "", key, Some(boolean(after)));
        }
    }
    Ok(text)
}
