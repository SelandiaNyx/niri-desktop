//! Build the immutable review without I/O. Do not reserialize a complete
//! add-on when a single switch changes. In particular, never infer consent
//! to send typed text from changing a page size or a local candidate option.

use super::super::{
    Fcitx5ShareInputState, parse_fcitx5_core_config, parse_fcitx5_ui_config, profile,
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
            Fcitx5Edit::Method { group, id, action } => {
                plan.method(group.as_deref(), &id, action)?;
            }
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
        state.core = settings::effective(read(Slot::Core).unwrap_or_default());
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
        let source = self.snapshot.text(slot)?;
        if source.unwrap_or_default() != text {
            // Never publish a change whose receipt cannot later prove
            // that it affected only the requested component.
            if !replay::written(slot, source, &text) {
                return Err(Problem::InvalidChoice);
            }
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

    fn method(&mut self, group: Option<&str>, id: &str, action: Fcitx5ProfileAction) -> Result<()> {
        use Fcitx5ProfileAction::*;
        self.snapshot.activity().require_stopped()?;
        let original = self.source(Slot::Profile)?;
        let source = parse_fcitx5_profile(&original);
        if source.active_group.as_deref() != group {
            return Err(Problem::Changed);
        }
        let mut items: Vec<String> = source
            .groups
            .first()
            .map(|g| g.items.iter().map(|i| i.name.clone()).collect())
            .unwrap_or_default();
        if items.len() > 128 {
            return Err(Problem::InvalidChoice);
        }
        let index = items.iter().position(|name| name == id);
        let mut default = None;
        // Only the selected row is mutable. Never let an old control
        // supply another group's full list, layout or default.
        match (action, index) {
            (Add, None) if items.len() < 128 && id.trim() == id && !id.is_empty() => {
                items.push(id.to_owned())
            }
            (Up, Some(i)) if i > 0 => items.swap(i, i - 1),
            (Down, Some(i)) if i + 1 < items.len() => items.swap(i, i + 1),
            (Default, Some(i)) if i > 0 => default = Some(id),
            (Remove, Some(i)) if items.len() > 1 => {
                items.remove(i);
                if id.starts_with("keyboard-") && !items.iter().any(|s| s.starts_with("keyboard-"))
                {
                    return Err(Problem::InvalidChoice);
                }
            }
            _ => return Err(Problem::InvalidChoice),
        }
        let layout = source.default_layout.as_deref().unwrap_or("us");
        let text = profile::update(&original, &items, layout, default, false)
            .map_err(|_| Problem::InvalidChoice)?;
        self.propose(Slot::Profile, text)
    }

    fn core(&mut self, config: &Fcitx5CoreConfig) -> Result<()> {
        self.snapshot.check(Slot::Core)?;
        self.checked.insert(Slot::Core);
        self.propose(
            Slot::Core,
            settings::core(self.snapshot.text(Slot::Core)?, config)?,
        )
    }

    fn panel(&mut self, config: &Fcitx5UiConfig) -> Result<()> {
        self.snapshot.check(Slot::ClassicUi)?;
        self.checked.insert(Slot::ClassicUi);
        self.propose(
            Slot::ClassicUi,
            settings::panel(self.snapshot.text(Slot::ClassicUi)?, config)?,
        )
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
        self.snapshot.activity().require_stopped()?;
        let profile = parse_fcitx5_profile(&self.source(Slot::Profile)?);
        if !profile
            .groups
            .first()
            .is_some_and(|g| g.items.iter().any(|item| item.name == id))
        {
            self.method(
                profile.active_group.as_deref(),
                id,
                Fcitx5ProfileAction::Add,
            )?;
        }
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
