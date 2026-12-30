//! A single private receipt binds an undo to inode identities and file bytes.
//! A durable prepared record is updated after each successful publication;
//! surviving a crash never grants permission to overwrite a foreign edit.

use super::*;
use crate::fs_safe::transaction::Lock;
use niridesk_config::proof;

const NAME: &str = "receipt.json";
// UTF-8 input admits only tab, CR and LF as controls. JSON-escaped bytes
// therefore grow at most 2x. Bound both the pending batch and previous undo.
const MAX_RECEIPT: usize = 4 * LIMIT * Slot::ALL.len() + 32 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fcitx5History {
    Empty,
    Undo,
    Stale,
    Interrupted {
        installed: usize,
        total: usize,
        conflict: bool,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    pub slot: Slot,
    pub original: Option<String>,
    pub mode: u32,
    pub base: String,
    pub desired: String,
    pub installed: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub nonce: String,
    pub items: Vec<Item>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    schema: u8,
    scope: String,
    pending: Option<Record>,
    previous: Option<Record>,
}

pub(super) struct Ledger {
    pub raw: Option<Snapshot>,
    pub parent: Option<(u64, u64)>,
    receipt: Receipt,
}

pub(super) fn version(slot: Slot, dir: (u64, u64), file: Option<&Snapshot>) -> String {
    // A deletion has no remaining inode. Pin its parent too, so that undo
    // cannot recreate the removed file in a replacement directory.
    proof::version(&format!("{}@{}:{}", slot.relative(), dir.0, dir.1), file)
}

impl Item {
    fn position(&self, snapshot: &Fcitx5Snapshot, pending: bool) -> Result<bool> {
        let image = snapshot.image(self.slot)?;
        let parent = image.parent.ok_or(Problem::Changed)?;
        let current = version(self.slot, parent, image.file.as_ref());
        if current == self.base && self.original.as_deref() == image.text()? {
            return Ok(false);
        }
        if self.installed.as_ref() == Some(&current)
            && self.desired == proof::content(self.slot.relative(), image.text()?)
            && image
                .file
                .as_ref()
                .is_none_or(|file| file.stamp.mode == self.mode)
            && (self.original.is_some()
                || self.mode == 0o600 && self.base == version(self.slot, parent, None))
        {
            let installed = image.text()?;
            if installed
                .is_some_and(|text| replay::written(self.slot, self.original.as_deref(), text))
            {
                return Ok(true);
            }
            // During an interrupted Undo, the pending transition has
            // the opposite direction. Only the matching earlier receipt
            // can establish that fact, including when Undo deleted a file.
            if pending
                && let Some(old) = snapshot
                    .ledger()?
                    .receipt
                    .previous
                    .as_ref()
                    .and_then(|record| record.items.iter().find(|old| old.slot == self.slot))
                && old.installed.as_ref() == Some(&self.base)
                && old.mode == self.mode
                && old.original.as_deref() == installed
                && let Some(before_undo) = self.original.as_deref()
                && old.desired == proof::content(self.slot.relative(), Some(before_undo))
                && replay::written(self.slot, installed, before_undo)
            {
                return Ok(true);
            }
        }
        Err(Problem::Changed)
    }
}

impl Record {
    fn validate(&self, complete: bool) -> Result<()> {
        if !proof::is_token(&self.nonce)
            || self.items.is_empty()
            || self.items.len() > Slot::ALL.len()
            || self.items.windows(2).any(|w| w[0].slot >= w[1].slot)
        {
            return Err(Problem::History);
        }
        for item in &self.items {
            if !proof::is_token(&item.base)
                || !proof::is_token(&item.desired)
                || item.installed.as_ref().is_some_and(|v| !proof::is_token(v))
                || (complete && item.installed.is_none())
                || item.mode & !0o755 != 0
                || item.mode & 0o400 == 0
                || proof::content(item.slot.relative(), item.original.as_deref()) == item.desired
            {
                return Err(Problem::History);
            }
            if let Some(text) = &item.original {
                validation::text(text).map_err(|_| Problem::History)?;
                // A former schema may have accepted an ambiguous profile.
                // Replay validates its grammar before offering restoration.
                // Its presence alone must not disable unrelated controls.
            }
        }
        Ok(())
    }
}

pub(super) fn folder(root: &Path, backups: &Path, create: bool) -> Result<Option<Directory>> {
    let Some(base) = directory(backups, create)? else {
        return Ok(None);
    };
    base.require_private()?;
    let scope = proof::scope_key("fcitx5-batch", root);
    let result = base
        .child("fcitx5-batches".as_ref(), create, true)
        .and_then(|d| d.child(scope.as_ref(), create, true));
    match result {
        Ok(dir) => Ok(Some(dir)),
        Err(e) if !create && e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

impl Ledger {
    pub(super) fn load(root: &Path, backups: &Path) -> Result<Self> {
        let dir = folder(root, backups, false)?;
        let parent = dir.as_ref().map(Directory::identity).transpose()?;
        let raw = dir
            .map(|d| d.read(NAME.as_ref(), MAX_RECEIPT))
            .transpose()?
            .flatten();
        let scope = proof::scope_key("fcitx5-batch", root);
        let Some(file) = &raw else {
            return Ok(Self {
                raw,
                parent,
                receipt: Receipt {
                    schema: 1,
                    scope,
                    pending: None,
                    previous: None,
                },
            });
        };
        if file.stamp.mode != 0o600 {
            return Err(Problem::History);
        }
        let receipt: Receipt = serde_json::from_slice(&file.data).map_err(|_| Problem::History)?;
        if receipt.schema != 1 || receipt.scope != scope {
            return Err(Problem::History);
        }
        if let Some(record) = &receipt.pending {
            record.validate(false)?;
        }
        if let Some(record) = &receipt.previous {
            record.validate(true)?;
        }
        Ok(Self {
            raw,
            parent,
            receipt,
        })
    }
    pub(super) fn begin<'a>(&self, lock: &'a Lock<'a>) -> Writer<'a> {
        Writer {
            lock,
            raw: self.raw.clone(),
            receipt: self.receipt.clone(),
        }
    }
    pub(super) fn pending(&self) -> Option<&Record> {
        self.receipt.pending.as_ref()
    }
}

pub(super) struct Writer<'a> {
    lock: &'a Lock<'a>,
    raw: Option<Snapshot>,
    receipt: Receipt,
}

impl Writer<'_> {
    fn write(&mut self, next: Receipt) -> io::Result<()> {
        let bytes = serde_json::to_vec(&next).map_err(io::Error::other)?;
        self.raw = self.lock.replace(
            NAME.as_ref(),
            MAX_RECEIPT,
            self.raw.as_ref(),
            Some((&bytes, 0o600)),
            |_| Ok(()),
        )?;
        self.receipt = next;
        Ok(())
    }

    pub(super) fn prepare(&mut self, record: Record) -> io::Result<()> {
        self.write(Receipt {
            pending: Some(record),
            ..self.receipt.clone()
        })
    }

    pub(super) fn advance(&mut self, slot: Slot, stamp: String, recover: bool) -> io::Result<()> {
        let mut next = self.receipt.clone();
        let row = next
            .pending
            .as_mut()
            .and_then(|r| r.items.iter_mut().find(|i| i.slot == slot))
            .ok_or(io::ErrorKind::InvalidData)?;
        if recover {
            row.base = stamp;
            row.installed = None;
        } else {
            row.installed = Some(stamp);
        }
        self.write(next)
    }

    pub(super) fn finish(&mut self, action: Action) -> io::Result<()> {
        let mut next = self.receipt.clone();
        let pending = next.pending.take().ok_or(io::ErrorKind::InvalidData)?;
        if action == Action::Save {
            next.previous = Some(pending);
        } else if action == Action::Undo {
            next.previous = None;
        }
        self.write(next)
    }

    pub(super) fn restore(
        &mut self,
        prior: &Ledger,
        restored: &BTreeMap<Slot, (String, String)>,
    ) -> io::Result<()> {
        let mut receipt = prior.receipt.clone();
        // A failed second save must not erase the first successful undo.
        // Only a verified rollback of the same inode may refresh its ctime.
        for record in receipt
            .pending
            .iter_mut()
            .chain(receipt.previous.iter_mut())
        {
            for item in &mut record.items {
                if let Some((old, new)) = restored.get(&item.slot) {
                    if &item.base == old {
                        item.base.clone_from(new);
                    }
                    if item.installed.as_ref() == Some(old) {
                        item.installed = Some(new.clone());
                    }
                }
            }
        }
        self.write(receipt)
    }
}

impl Fcitx5Snapshot {
    /// True indicates a verified installed image, false the original.
    /// Report ambiguous slots individually without returning their content.
    pub fn interrupted_files(&self) -> Vec<(Fcitx5File, Option<bool>)> {
        self.ledger()
            .ok()
            .and_then(Ledger::pending)
            .into_iter()
            .flat_map(|r| r.items.iter())
            .map(|item| (item.slot, item.position(self, true).ok()))
            .collect()
    }

    pub fn history(&self) -> Result<Fcitx5History> {
        let ledger = self.ledger()?;
        if let Some(record) = ledger.pending() {
            let mut installed = 0;
            let mut conflict = false;
            for item in &record.items {
                match item.position(self, true) {
                    Ok(true) => installed += 1,
                    Ok(false) => (),
                    Err(_) => conflict = true,
                }
            }
            return Ok(Fcitx5History::Interrupted {
                installed,
                total: record.items.len(),
                conflict,
            });
        }
        let Some(previous) = ledger.receipt.previous.as_ref() else {
            return Ok(Fcitx5History::Empty);
        };
        Ok(
            if previous
                .items
                .iter()
                .all(|item| item.position(self, false) == Ok(true))
            {
                Fcitx5History::Undo
            } else {
                Fcitx5History::Stale
            },
        )
    }

    pub fn review_undo(&self) -> Result<Fcitx5Review> {
        if self.history()? != Fcitx5History::Undo {
            return Err(Problem::Changed);
        }
        let record = self
            .ledger()?
            .receipt
            .previous
            .as_ref()
            .ok_or(Problem::Changed)?;
        let proposals = record
            .items
            .iter()
            .map(|i| (i.slot, i.original.clone()))
            .collect();
        self.review_history(Action::Undo, proposals)
    }

    pub fn review_recovery(&self, keep: bool) -> Result<Fcitx5Review> {
        let record = self.ledger()?.pending().ok_or(Problem::Changed)?;
        let mut proposals = BTreeMap::new();
        for item in &record.items {
            if keep {
                proposals.insert(item.slot, self.text(item.slot)?.map(String::from));
            } else if item.position(self, true)? {
                proposals.insert(item.slot, item.original.clone());
            }
        }
        self.review_history(if keep { Action::Keep } else { Action::Recover }, proposals)
    }

    fn review_history(
        &self,
        operation: Action,
        proposals: BTreeMap<Slot, Option<String>>,
    ) -> Result<Fcitx5Review> {
        if operation != Action::Keep && proposals.contains_key(&Slot::Profile) {
            self.activity().require_stopped()?;
        }
        let checked = match self.ledger()?.pending() {
            Some(record) => record.items.iter().map(|i| i.slot).collect(),
            None => proposals.keys().copied().collect(),
        };
        let mut review = Fcitx5Review {
            snapshot: self.clone(),
            operation,
            checked,
            proposals,
        };
        review.guard_cloud()?;
        Ok(review)
    }

    pub(super) fn restore_mode(&self, action: Action, slot: Slot) -> Option<u32> {
        let receipt = &self.ledger().ok()?.receipt;
        match action {
            Action::Undo => receipt.previous.as_ref(),
            Action::Recover => receipt.pending.as_ref(),
            _ => None,
        }?
        .items
        .iter()
        .find(|i| i.slot == slot)
        .map(|i| i.mode)
    }
}
