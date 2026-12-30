//! On-demand inventory. Legacy metadata is untrusted and never supplies a
//! path or a deletion target. Broken rows are counted independently so one
//! damaged archive cannot suppress the other local backups.

use super::super::{
    capture::{Capture, entries},
    manager::{FILES, KdlBackup, KdlBackupIndex, NiriSnapshotManager, changed, invalid, missing},
};
use super::{Archive, FOLDER, Origin, Store, safe_id};
use crate::{
    fs_safe::{effective_uid, transaction::Directory},
    niri::ConfigSnapshotMeta,
    text_sanitize::sanitize_single_line,
};
use niridesk_config::proof;
use rustix::fs::FileType;
use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
};

const MAX_ROWS: usize = 512;
const INDEX_BYTES: usize = 128 * 1024 * 1024;

impl KdlBackupIndex {
    pub(in super::super) fn fits_scheduled(&self, bytes: usize) -> bool {
        self.entries.len() < MAX_ROWS && bytes <= INDEX_BYTES.saturating_sub(self.local_bytes)
    }

    fn add(&mut self, row: io::Result<KdlBackup>) {
        match row {
            Ok(backup) => self.entries.push(backup),
            Err(_) => self.unreadable += 1,
        }
    }
}

pub(in super::super) fn index(manager: &NiriSnapshotManager) -> io::Result<KdlBackupIndex> {
    let mut index = KdlBackupIndex::default();
    let root = match Directory::open(&manager.snapshots_root, effective_uid()) {
        Ok(dir) => dir,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(index),
        Err(e) => return Err(e),
    };
    let mut budget = 16384;
    let mut listing = entries(&manager.snapshots_root, &root, &mut budget)?;
    if listing.iter().any(|(name, _, _)| name == FOLDER) {
        let store = Store::open(manager)?;
        let mut names = entries(
            &manager.snapshots_root.join(FOLDER),
            &store.dir,
            &mut budget,
        )?;
        names.sort_by(|a, b| b.0.cmp(&a.0));
        let mut remaining = INDEX_BYTES;
        for (name, ty, bytes) in names {
            if !name.as_encoded_bytes().starts_with(b"snap-") {
                continue;
            }
            let Some(id) = name
                .to_str()
                .and_then(|v| v.strip_suffix(".json"))
                .filter(|v| safe_id(v))
            else {
                index.unreadable += 1;
                continue;
            };
            if ty != FileType::RegularFile || bytes > super::RECORD {
                index.unreadable += 1;
                continue;
            }
            if index.entries.len() >= MAX_ROWS || bytes > remaining {
                index.limited = true;
                continue;
            }
            remaining -= bytes;
            index.local_bytes += bytes;
            index.add(
                store
                    .read(id)
                    .and_then(|(record, image)| store.row(&record, &image)),
            );
        }
        store.verify()?;
    }
    // Only local v2 records are eligible for rotation. An unreadable
    // legacy manifest must not stop or change the schedule.
    index.local_incomplete = index.limited || index.unreadable > 0;
    listing.sort_by(|a, b| b.0.cmp(&a.0));
    let mut old_budget = super::factory::MAX_BUNDLES;
    for (name, ty, _) in listing {
        if let Some(id) = name.to_str().filter(|name| super::factory::date_id(name)) {
            if old_budget == 0 {
                index.limited = true;
                continue;
            }
            old_budget -= 1;
            match super::factory::inspect(&root, id, ty) {
                Ok(count) => index.factory_bundles.push((id.to_owned(), count)),
                Err(_) => index.unreadable += 1,
            }
            continue;
        }
        if !name.as_encoded_bytes().starts_with(b"snap-") {
            continue;
        }
        if index.entries.len() >= MAX_ROWS {
            index.limited = true;
            break;
        }
        let Some(id) = name
            .to_str()
            .filter(|v| safe_id(v) && ty == FileType::Directory)
        else {
            index.unreadable += 1;
            continue;
        };
        index.add(legacy_row(manager, &root, id));
    }
    root.verify()?;
    index
        .entries
        .sort_by_key(|v| std::cmp::Reverse(v.meta.created_at_ms));
    Ok(index)
}

fn legacy_row(manager: &NiriSnapshotManager, root: &Directory, id: &str) -> io::Result<KdlBackup> {
    let folder = root.child(OsStr::new(id), false, false)?;
    let meta = folder
        .read(OsStr::new("metadata.json"), 64 * 1024)?
        .ok_or_else(missing)?;
    let mut untrusted: ConfigSnapshotMeta =
        serde_json::from_slice(&meta.data).map_err(|_| invalid())?;
    if untrusted.id != id
        || untrusted.file_count > FILES
        || id.split('-').nth(1).and_then(|v| v.parse::<u64>().ok()) != Some(untrusted.created_at_ms)
    {
        return Err(invalid());
    }
    untrusted.snapshot_dir = manager.snapshots_root.join(id);
    untrusted.label = sanitize_single_line(&untrusted.label, 120);
    let scope = format!("{id}.{:?}.{:?}", root.identity()?, folder.identity()?);
    folder.verify()?;
    Ok(KdlBackup {
        manager: manager.clone(),
        meta: untrusted,
        origin: Origin::Legacy(proof::version(&scope, Some(&meta))),
        removed: false,
        automatic: false,
        scheduled: None,
        pending: false,
        links: 0,
    })
}

pub(in super::super) fn legacy_files(row: &KdlBackup) -> io::Result<Archive> {
    let Origin::Legacy(stamp) = &row.origin else {
        return Err(invalid());
    };
    let root = Directory::open(&row.manager.snapshots_root, effective_uid())?;
    let check = || {
        let current = legacy_row(&row.manager, &root, &row.meta.id)?;
        if !matches!(current.origin,Origin::Legacy(ref value) if value==stamp) {
            return Err(changed());
        }
        root.verify()
    };
    check()?;
    let folder = root.child(OsStr::new(&row.meta.id), false, false)?;
    let files = folder.child(OsStr::new("files"), false, false)?;
    let local = row.manager.snapshots_root.join(&row.meta.id).join("files");
    let copy = Capture::read(&local, String::new())?;
    files.verify()?;
    check()?;
    if copy.files.len() != row.meta.file_count || copy.links != 0 {
        return Err(invalid());
    }
    let mut archive = Archive {
        id: row.meta.id.clone(),
        label: row.meta.label.clone(),
        scope: String::new(),
        created: row.meta.created_at_ms,
        links: 0,
        removed: false,
        automatic: false,
        scheduled: None,
        pending: false,
        files: Default::default(),
    };
    archive.copy_files(&copy)?;
    Ok(archive)
}
