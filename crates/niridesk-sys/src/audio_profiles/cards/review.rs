//! Immutable, process-local profile reviews. Only a complete native inventory
//! may authorize an action. Neither a display label nor deserialized card JSON
//! can carry the server identity or generate an undo receipt.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::types::{AudioCardInfo, AudioCardProfileInfo, AudioCardsProbe};
use super::validate::{validate_card_name, validate_profile_name};

/// No raw Pulse errors, device identifiers or Bluetooth addresses enter toasts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileIssue {
    Offline,
    Incomplete,
    Busy,
    Changed,
    Unavailable,
    Rejected,
    Unverified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileEffect {
    Switched,
    SwitchedWithoutUndo,
    Restored,
}

/// Raw identity properties (including object.serial when supplied) are kept
/// separately from sanitized captions. Index, name and endpoint are also bound.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CardIdentity {
    pub owner_module: u32,
    pub driver: Option<String>,
    pub object_serial: Option<u64>,
    pub hardware: [Option<String>; 4],
    pub route: [Option<String>; 2],
}

pub(crate) struct Catalog {
    pub server: [(u64, u64); 3],
    pub(super) revision: u64,
    pub keys: BTreeMap<u32, CardIdentity>,
    pub probe: AudioCardsProbe,
}

impl Catalog {
    pub(crate) fn new(
        server: [(u64, u64); 3],
        rows: Vec<(AudioCardInfo, CardIdentity)>,
    ) -> Result<Self, ProfileIssue> {
        // A truncated list cannot establish name/index uniqueness. Never silently
        // accept a prefix or choose between duplicate profiles with the same ID.
        let mut keys = BTreeMap::new();
        let mut cards = Vec::with_capacity(rows.len());
        let mut names = BTreeSet::new();
        for (card, key) in rows {
            let mut profiles = BTreeSet::new();
            if card.index == u32::MAX
                || card.name.is_empty()
                || !names.insert(card.name.clone())
                || keys.insert(card.index, key).is_some()
                || card.profiles.iter().any(|p| {
                    p.name.is_empty()
                        || !profiles.insert(&p.name)
                        || p.active != (card.active_profile.as_ref() == Some(&p.name))
                })
            {
                return Err(ProfileIssue::Incomplete);
            }
            cards.push(card);
        }
        cards.sort_by_key(|card| card.index);
        Ok(Self {
            server,
            revision: 0,
            keys,
            probe: AudioCardsProbe {
                pactl_available: true,
                pipewire_online: true,
                cards,
                error: None,
            },
        })
    }

    pub(super) fn card(&self, index: u32) -> Option<&AudioCardInfo> {
        self.probe.cards.iter().find(|card| card.index == index)
    }
}

/// Clones share the same immutable image. A later scan issues a distinct
/// image even if every visible label remained unchanged.
#[derive(Clone)]
pub struct ProfileReview {
    pub(super) view: Arc<Catalog>,
    pub(super) undo: BTreeMap<u32, String>,
    pub(super) expired: bool,
}

impl ProfileReview {
    pub fn status(&self) -> &AudioCardsProbe {
        &self.view.probe
    }

    /// True on the scan that discarded an earlier unsafe undo.
    pub fn undo_expired(&self) -> bool {
        self.expired
    }

    pub fn can_edit(&self, index: u32) -> bool {
        self.view.card(index).is_some_and(|card| {
            validate_card_name(&card.name).is_ok()
                && card
                    .active_profile_info()
                    .is_some_and(|p| validate_profile_name(&p.name).is_ok())
                && self.view.keys.get(&index).is_some_and(|key| {
                    // device.string can be just the reused ALSA number. Bind
                    // it for comparison but require stronger evidence too.
                    key.owner_module != u32::MAX
                        || key.object_serial.is_some()
                        || key.hardware.iter().any(Option::is_some)
                })
        })
    }

    pub fn select(&self, index: u32, profile: &str) -> Result<ProfileChange, ProfileIssue> {
        self.prepare(index, profile, false)
    }

    pub fn undo(&self, index: u32) -> Option<ProfileChange> {
        self.prepare(index, self.undo.get(&index)?, true).ok()
    }

    fn prepare(&self, index: u32, name: &str, undo: bool) -> Result<ProfileChange, ProfileIssue> {
        if !self.can_edit(index) || validate_profile_name(name).is_err() {
            return Err(ProfileIssue::Unavailable);
        }
        let (position, card) = self
            .view
            .probe
            .cards
            .iter()
            .enumerate()
            .find(|(_, card)| card.index == index)
            .ok_or(ProfileIssue::Changed)?;
        let from = card
            .profiles
            .iter()
            .position(|p| p.active)
            .ok_or(ProfileIssue::Changed)?;
        let to = card
            .profiles
            .iter()
            .position(|p| p.name == name && p.available && !p.active)
            .ok_or(ProfileIssue::Unavailable)?;
        Ok(ProfileChange {
            view: self.view.clone(),
            position,
            from,
            to,
            undo,
        })
    }
}

/// Opaque evidence for both confirmation and commit. Positions are resolved
/// once by prepare() and refer only to its immutable, private Arc.
#[derive(Clone)]
pub struct ProfileChange {
    pub(super) view: Arc<Catalog>,
    position: usize,
    from: usize,
    to: usize,
    undo: bool,
}

impl ProfileChange {
    pub fn card(&self) -> &AudioCardInfo {
        &self.view.probe.cards[self.position]
    }
    pub fn from_profile(&self) -> &AudioCardProfileInfo {
        &self.card().profiles[self.from]
    }
    pub fn to_profile(&self) -> &AudioCardProfileInfo {
        &self.card().profiles[self.to]
    }
    pub fn is_undo(&self) -> bool {
        self.undo
    }

    pub(super) fn same_device(&self, now: &Catalog) -> bool {
        let before = self.card();
        self.view.server == now.server
            && self.view.keys.get(&before.index) == now.keys.get(&before.index)
            && now.card(before.index).is_some_and(|card| {
                card.name == before.name
                    && card.bus == before.bus
                    && card.bluetooth_address == before.bluetooth_address
            })
    }
}
