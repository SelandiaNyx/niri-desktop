//! Private versioned display history. A matching checksum detects accidental
//! edits but cannot authorize KDL. Undo additionally requires a fresh typed
//! hardware plan and byte-exact forward replay against the live document.
//! An older unbound record is left in place under its original file name.

use super::{
    Checked, Error, Image, MAX_BYTES, Outputs, Plan, Rules, Snapshot, Store, Targets, storage,
};
use crate::{
    fs_safe::{effective_uid, transaction::Directory},
    niri::display::{model::DisplayEdit, patch},
    preference_document::writable_root,
};
use niridesk_config::proof;
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
    path::Path,
};

const LIMIT: usize = 8 * 1024 * 1024;
const VERSION: u8 = 2;
type Identity = (u64, u64);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    directory: Identity,
    reference: [u8; 32],
    before: Option<Image>,
    after: Option<Image>,
    edits: Vec<DisplayEdit>,
    requested_scales: Vec<(String, f64)>,
    can_undo: bool,
}

#[derive(PartialEq, Eq)]
pub(super) struct History {
    parent: Option<Identity>,
    pub file: Option<Snapshot>,
}

fn name((dev, ino): Identity) -> String {
    format!("undo-v2-{dev:x}-{ino:x}.json")
}

impl History {
    pub fn read(path: &Path, directory: Identity) -> Checked<Self> {
        let dir = match Directory::open(path, effective_uid()) {
            Ok(dir) => dir,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(Self {
                    parent: None,
                    file: None,
                });
            }
            Err(e) => return Err(storage(e)),
        };
        dir.require_private().map_err(storage)?;
        let file = dir
            .read(OsStr::new(&name(directory)), LIMIT)
            .map_err(storage)?;
        if file.as_ref().is_some_and(|image| image.stamp.mode != 0o600) {
            return Err(Error::Storage);
        }
        dir.verify().map_err(storage)?;
        Ok(Self {
            parent: Some(dir.identity().map_err(storage)?),
            file,
        })
    }

    pub fn bind(&self, hash: &mut Context) {
        hash.update(proof::version("display-history-v2", self.file.as_ref()).as_bytes());
        if let Some((dev, ino)) = self.parent {
            hash.update(&dev.to_le_bytes());
            hash.update(&ino.to_le_bytes());
        }
    }

    pub fn verify(&self, store: &Store) -> Checked<()> {
        if *self != Self::read(&store.paths.state, store.directory)? {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    pub fn replace(
        &self,
        store: &Store,
        desired: Option<&[u8]>,
        check: impl FnOnce() -> Checked<()>,
    ) -> Checked<Self> {
        self.verify(store)?;
        let dir = if self.parent.is_some() {
            Directory::open(&store.paths.state, effective_uid())
        } else {
            writable_root(&store.paths.state, effective_uid())
        }
        .map_err(storage)?;
        dir.require_private().map_err(storage)?;
        let identity = dir.identity().map_err(storage)?;
        if self.parent.is_some_and(|id| id != identity) {
            return Err(Error::Conflict);
        }
        let lock = dir.lock().map_err(storage)?;
        let file = lock
            .replace(
                OsStr::new(&name(store.directory)),
                LIMIT,
                self.file.as_ref(),
                desired.map(|bytes| (bytes, 0o600)),
                |_| {
                    dir.require_private()?;
                    check().map_err(|_| io::Error::from(ErrorKind::AlreadyExists))
                },
            )
            .map_err(storage)?;
        let next = Self {
            parent: Some(identity),
            file,
        };
        next.verify(store)?;
        Ok(next)
    }
}

impl Store {
    fn reference(&self, record: &Record) -> Checked<[u8; 32]> {
        let mut hash = Context::new(&SHA256);
        hash.update(b"niridesk-display-undo-v2");
        hash.update(self.installation.as_bytes());
        for name in [super::BASE, super::MANUAL] {
            let source = self
                .graph
                .members()
                .get(Path::new(name))
                .and_then(Option::as_ref);
            hash.update(&[u8::from(source.is_some())]);
            if let Some(file) = source {
                hash.update(&file.stamp.mode.to_le_bytes());
                hash.update(&file.data.len().to_le_bytes());
                hash.update(&file.data);
            }
        }
        // Older receipts already bind the root and monitor.kdl. Extend that
        // evidence only for layouts inherited from other included sources.
        // A change to unrelated commands must not invalidate future undo.
        if let Some(outputs) = self.fallback.additional_outputs() {
            hash.update(b"output-sources-v1");
            hash.update(&outputs.len().to_le_bytes());
            hash.update(outputs.as_bytes());
        }
        let data = serde_json::to_vec(&(
            &record.before,
            &record.after,
            &record.edits,
            &record.requested_scales,
            record.can_undo,
        ))
        .map_err(|_| Error::Storage)?;
        hash.update(&data);
        let mut reference = [0; 32];
        reference.copy_from_slice(hash.finish().as_ref());
        Ok(reference)
    }

    pub(super) fn receipt(
        &self,
        desired: &Option<Image>,
        edits: Vec<DisplayEdit>,
        requested: &Targets,
        undo: bool,
    ) -> Checked<Vec<u8>> {
        let mut requested_scales: Vec<_> = requested
            .iter()
            .map(|(name, target)| (name.clone(), target.scale))
            .collect();
        requested_scales.sort_by(|a, b| a.0.cmp(&b.0));
        let mut record = Record {
            version: VERSION,
            directory: self.directory,
            reference: [0; 32],
            before: self.original.clone(),
            after: desired.clone(),
            edits,
            requested_scales,
            can_undo: !undo,
        };
        record.reference = self.reference(&record)?;
        let bytes = serde_json::to_vec(&record).map_err(|_| Error::Storage)?;
        if bytes.len() > LIMIT {
            return Err(Error::Storage);
        }
        Ok(bytes)
    }

    /// The old KDL is untrusted. If any unreviewed byte (for example a
    /// startup command, include, device rule or extension) was introduced,
    /// the standard forward patch will preserve it and fail comparison.
    pub(in crate::niri::display) fn undo(
        &self,
        outputs: &Outputs,
        targets: &Targets,
    ) -> Checked<(Plan, Option<Image>)> {
        let bytes = &self.history()?.file.as_ref().ok_or(Error::NoUndo)?.data;
        let record: Record = serde_json::from_slice(bytes).map_err(|_| Error::NoUndo)?;
        if record.version != VERSION
            || record.directory != self.directory
            || !record.can_undo
            || record.after != self.original
            || record.edits.is_empty()
            || record.reference != self.reference(&record)?
            || record
                .before
                .as_ref()
                .is_some_and(|image| image.validate(MAX_BYTES).is_err())
        {
            return Err(Error::NoUndo);
        }
        let inverse = Plan::new(outputs.clone(), targets.clone(), record.edits)?;
        self.replay(&inverse, &record.before, &record.requested_scales)
            .map_err(|_| Error::NoUndo)?;
        Ok((inverse, record.before))
    }

    fn replay(
        &self,
        inverse: &Plan,
        before: &Option<Image>,
        requested: &[(String, f64)],
    ) -> Checked<()> {
        let mut forward = Plan {
            outputs: inverse.outputs.clone(),
            before: inverse.after.clone(),
            after: inverse.before.clone(),
            steps: Vec::new(),
        };
        // Fractional scales in compositor replies may be rounded. Replay
        // exactly the number serialized by the original forward patch, only
        // inside the ordinary live verification tolerance.
        if requested.len() != forward.after.len()
            || requested.windows(2).any(|pair| pair[0].0 >= pair[1].0)
        {
            return Err(Error::NoUndo);
        }
        for (name, scale) in requested {
            let target = forward.after.get_mut(name).ok_or(Error::NoUndo)?;
            if !scale.is_finite() || *scale <= 0.0 || (target.scale - *scale).abs() >= 0.0001 {
                return Err(Error::NoUndo);
            }
            target.scale = *scale;
        }
        let source = before.as_ref().map_or("", |i| i.text.as_str());
        Rules::parse(source)?;
        let seeded = self
            .fallback
            .seed(source, &forward.outputs, Some(&forward))?;
        let result = Image {
            text: patch::merge(&seeded, &forward)?,
            mode: before.as_ref().map_or(0o600, |i| i.mode),
        };
        if Some(&result) != self.original.as_ref() {
            return Err(Error::NoUndo);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::niri::display::{
        session::run,
        tests::fixture::{Rig, run_case},
    };
    use std::fs;

    #[tokio::test]
    async fn even_a_well_formed_record_needs_byte_exact_forward_replay() {
        run_case(async {
            let rig = Rig::new();
            let old = "output \"out-a\" { scale 1.25; background-color \"#101214\"; }\n";
            crate::fs_safe::atomic_write_bytes_strict(&rig.target, old.as_bytes(), 0o600, true)
                .unwrap();
            run(rig.paths.clone(), &rig.client, rig.request(1.5), || async {
                true
            })
            .await
            .unwrap();
            assert!(rig.context().can_undo);
            let store = Store::open(rig.paths.clone(), false).unwrap();
            let path = rig.paths.state.join(name(store.directory));
            let mut record: Record = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            // Simulate an incompatible producer writing a syntactically
            // valid receipt for a different preimage. No trial can start.
            for different in [
                format!("{old}spawn-at-startup \"unrelated-action\"\n"),
                format!("{old}environment {{ SAMPLE \"private\"; }}\n"),
                old.replace("#101214", "#ff0044"),
            ] {
                record.before.as_mut().unwrap().text = different;
                record.reference = store.reference(&record).unwrap();
                fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
                assert!(!rig.context().can_undo);
                let outcome = run(rig.paths.clone(), &rig.client, rig.undo(), || async {
                    panic!("unsafe undo")
                })
                .await;
                assert_eq!(outcome, Err(Error::NoUndo));
                assert_eq!(
                    fs::read_to_string(&rig.target).unwrap(),
                    old.replace("1.25", "1.5")
                );
            }
        })
        .await
    }
}
