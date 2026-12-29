//! Build the immutable review without I/O. Do not reserialize a complete
//! add-on when a single switch changes. In particular, never infer consent
//! to send typed text from changing a page size or a local candidate option.

use super::super::{
    Fcitx5ShareInputState,
    ini_primitives::{
        format_fcitx_bool as boolean, format_fcitx_font_value, replace_ini_indexed_section,
    },
    parse_fcitx5_core_config, parse_fcitx5_ui_config, profile,
};
use super::*;
use crate::input_devices::parse_fcitx5_profile;
use pinyin::effective as effective_pinyin;
use validation::{get, put};

impl Fcitx5Snapshot {
    pub fn review(&self, edit: Fcitx5Edit) -> Result<Fcitx5Review> {
        if self.ledger()?.pending().is_some() {
            return Err(Problem::Interrupted);
        }
        let mut plan = Fcitx5Review {
            snapshot: self.clone(),
            operation: Action::Save,
            checked: BTreeSet::new(),
            proposals: BTreeMap::new(),
        };
        match edit {
            Fcitx5Edit::Core(config) => plan.core(&config)?,
            Fcitx5Edit::Panel { ui, page_size } => {
                plan.panel(&ui)?;
                if let Some(size) = page_size {
                    if !(1..=10).contains(&size) {
                        return Err(Problem::InvalidChoice);
                    }
                    let text = plan.source(Slot::Core)?;
                    if parse_fcitx5_core_config(&text).page_size != size {
                        plan.propose(
                            Slot::Core,
                            put(
                                &text,
                                "Behavior",
                                "DefaultPageSize",
                                Some(&size.to_string()),
                            ),
                        )?;
                    }
                }
            }
            Fcitx5Edit::Pinyin(config) => plan.pinyin(&config)?,
            Fcitx5Edit::Electron(value) => plan.flags(value)?,
            Fcitx5Edit::Profile {
                ims,
                layout,
                default,
            } => plan.profile(&ims, &layout, default.as_deref())?,
            Fcitx5Edit::Ready { prefer_rime } => {
                plan.preset(if prefer_rime { "rime" } else { "pinyin" })?
            }
        }
        plan.guard_cloud()?;
        Ok(plan)
    }

    pub fn flags_managed(&self) -> Result<[bool; 3]> {
        let mut result = [false; 3];
        for (index, slot) in Slot::FLAGS.into_iter().enumerate() {
            result[index] = validation::managed(self.text(slot)?.unwrap_or_default())?;
        }
        Ok(result)
    }

    /// One source of truth for GTK. Never mix state from a second read with
    /// the versions being compared at save time.
    pub(super) fn populate(&self, state: &mut super::super::Fcitx5FullState) {
        let read = |s| self.text(s).ok().flatten();
        state.core = parse_fcitx5_core_config(read(Slot::Core).unwrap_or_default());
        state.ui = parse_fcitx5_ui_config(read(Slot::ClassicUi).unwrap_or_default());
        state.pinyin = effective_pinyin(
            read(Slot::Pinyin),
            read(Slot::CloudPinyin),
            state.pinyin.pinyin_available,
        );
        state.electron_ime_flags_enabled = self.flags_managed() == Ok([true; 3]);
        let raw = read(Slot::Profile);
        let mut profile = parse_fcitx5_profile(raw.unwrap_or_default());
        profile.configured_ims = profile
            .groups
            .first()
            .map(|g| g.items.iter().map(|item| item.name.clone()).collect())
            .unwrap_or_default();
        if profile.configured_ims.len() > 1
            && !profile
                .default_im
                .as_ref()
                .is_some_and(|im| profile.configured_ims[1..].contains(im))
        {
            profile.default_im = profile.configured_ims.get(1).cloned();
        }
        state.diagnostics.profile_exists = raw.is_some();
        state.diagnostics.profile = profile;
    }
}

impl Fcitx5Review {
    fn source(&mut self, slot: Slot) -> Result<String> {
        self.snapshot.check(slot)?;
        self.checked.insert(slot);
        Ok(self.snapshot.text(slot)?.unwrap_or_default().to_owned())
    }

    fn propose(&mut self, slot: Slot, text: String) -> Result<()> {
        validation::text(&text)?;
        validation::existing(slot, &text)?;
        if self.snapshot.text(slot)?.unwrap_or_default() != text {
            self.proposals.insert(slot, Some(text));
        }
        Ok(())
    }

    fn profile(&mut self, ims: &[String], layout: &str, default: Option<&str>) -> Result<()> {
        self.snapshot.activity().require_stopped()?;
        let original = self.source(Slot::Profile)?;
        let existing = parse_fcitx5_profile(&original);
        if existing
            .groups
            .first()
            .is_some_and(|group| group.items.iter().any(|i| i.name.starts_with("keyboard-")))
            && !ims
                .iter()
                .any(|s| s.starts_with("keyboard-") && s.len() > 9)
        {
            return Err(Problem::InvalidChoice);
        }
        let text =
            profile::render(&original, ims, layout, default).map_err(|_| Problem::InvalidChoice)?;
        self.propose(Slot::Profile, text)
    }

    fn core(&mut self, config: &Fcitx5CoreConfig) -> Result<()> {
        let mut text = self.source(Slot::Core)?;
        let old = parse_fcitx5_core_config(&text);
        let new_file = self.snapshot.text(Slot::Core)?.is_none();
        if new_file || old.trigger_keys != config.trigger_keys {
            let clean = config.sanitized().map_err(|_| Problem::InvalidChoice)?;
            if clean.trigger_keys != config.trigger_keys {
                return Err(Problem::InvalidChoice);
            }
            text = replace_ini_indexed_section(&text, "Hotkey/TriggerKeys", &clean.trigger_keys);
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
        self.propose(Slot::Core, text)
    }

    fn panel(&mut self, config: &Fcitx5UiConfig) -> Result<()> {
        let mut text = self.source(Slot::ClassicUi)?;
        let old = parse_fcitx5_ui_config(&text);
        let clean = config.sanitized().map_err(|_| Problem::InvalidChoice)?;
        let new_file = self.snapshot.text(Slot::ClassicUi)?.is_none();
        if new_file || old.theme != clean.theme {
            text = put(&text, "", "Theme", Some(&clean.theme));
        }
        if old.font != clean.font {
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
        self.propose(Slot::ClassicUi, text)
    }

    fn pinyin(&mut self, config: &Fcitx5PinyinConfig) -> Result<()> {
        let text = self.source(Slot::Pinyin)?;
        let cloud = self.source(Slot::CloudPinyin)?;
        let (text, cloud) = pinyin::render(&text, &cloud, config)?;
        self.propose(Slot::Pinyin, text)?;
        self.propose(Slot::CloudPinyin, cloud)
    }
    pub(super) fn guard_cloud(&mut self) -> Result<()> {
        if self.operation != Action::Keep
            && (self.proposals.contains_key(&Slot::Pinyin)
                || self.proposals.contains_key(&Slot::CloudPinyin))
        {
            for slot in [Slot::Pinyin, Slot::CloudPinyin] {
                self.snapshot.check(slot)?;
                self.checked.insert(slot);
            }
            self.cloud_recipient()?;
        }
        Ok(())
    }

    /// An undo can re-enable cloud or switch providers too. Never display a
    /// custom backend string as a known provider, or expose a proxy URL.
    pub fn cloud_recipient(&self) -> Result<Option<&'static str>> {
        if self.operation == Action::Keep
            || (!self.proposals.contains_key(&Slot::Pinyin)
                && !self.proposals.contains_key(&Slot::CloudPinyin))
        {
            return Ok(None);
        }
        let final_text = |slot| {
            if self.proposals.contains_key(&slot) {
                self.after(slot)
            } else {
                self.before(slot)
            }
        };
        let old = effective_pinyin(
            self.before(Slot::Pinyin),
            self.before(Slot::CloudPinyin),
            true,
        );
        let new = effective_pinyin(
            final_text(Slot::Pinyin),
            final_text(Slot::CloudPinyin),
            true,
        );
        let former = get(
            self.before(Slot::CloudPinyin).unwrap_or_default(),
            "",
            "Backend",
        );
        let chosen = get(
            final_text(Slot::CloudPinyin).unwrap_or_default(),
            "",
            "Backend",
        );
        if !new.cloud_pinyin_enabled || (old.cloud_pinyin_enabled && former == chosen) {
            return Ok(None);
        }
        match chosen {
            Some("GoogleCN") => Ok(Some("GoogleCN")),
            Some("Google") => Ok(Some("Google")),
            Some("Baidu") => Ok(Some("Baidu")),
            // Restoring a user's exact previous bytes can expose a default
            // or third-party provider. Acknowledge that uncertainty explicitly.
            _ if matches!(self.operation, Action::Undo | Action::Recover) => Ok(Some("Unverified")),
            _ => Err(Problem::InvalidChoice),
        }
    }

    fn flags(&mut self, enabled: bool) -> Result<()> {
        for slot in Slot::FLAGS {
            let text = self.source(slot)?;
            self.propose(slot, validation::flags(&text, enabled)?)?;
        }
        Ok(())
    }

    fn preset(&mut self, id: &str) -> Result<()> {
        let profile = parse_fcitx5_profile(&self.source(Slot::Profile)?);
        let mut ims: Vec<_> = profile
            .groups
            .first()
            .map(|g| g.items.iter().map(|i| i.name.clone()).collect())
            .unwrap_or_default();
        if !ims.iter().any(|name| name == id) {
            ims.push(id.to_owned());
        }
        let layout = profile.default_layout.as_deref().unwrap_or("us");
        self.profile(&ims, layout, None)?;
        // The setup preset fills missing defaults. Existing hotkeys,
        // themes and layouts are deliberate choices, not defaults to reset.
        if self.source(Slot::Core)?.trim().is_empty() {
            self.core(&Fcitx5CoreConfig {
                trigger_keys: vec!["Control+space".into()],
                share_input_state: Fcitx5ShareInputState::Program,
                page_size: 7,
                ..Default::default()
            })?;
        }
        if self.source(Slot::ClassicUi)?.trim().is_empty() {
            self.panel(&Fcitx5UiConfig {
                theme: "niridesk".into(),
                per_screen_dpi: true,
                ..Default::default()
            })?;
        }
        self.flags(true)
    }
}
