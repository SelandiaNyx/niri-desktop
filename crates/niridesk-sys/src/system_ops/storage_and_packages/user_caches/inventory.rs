//! Construct a deterministic, bounded manifest. Only standard thumbnail
//! buckets and matched files/info pairs in the home trash are eligible.
//! An unsafe descendant excludes its whole top-level trash item.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::unix::ffi::OsStrExt;

use super::scope::{self, Budget, Stamp};
use super::{CleanupIssue as Issue, CleanupSummary, SafeCacheTarget as Target, description};

#[derive(PartialEq, Eq)]
pub(super) struct Entry {
    pub name: OsString,
    pub stamp: Stamp,
}

#[derive(PartialEq, Eq)]
pub(super) struct Node {
    pub entry: Entry,
    pub children: Vec<Node>,
}

#[derive(PartialEq, Eq)]
pub(super) struct Item {
    pub data: Node,
    pub bytes: u64,
    pub info: Option<Entry>,
}

#[derive(PartialEq, Eq)]
pub(super) struct Group {
    pub parents: Vec<Entry>,
    pub info_dir: Option<Entry>,
    pub items: Vec<Item>,
}

#[derive(PartialEq, Eq)]
pub(super) struct Inventory {
    pub root: Stamp,
    pub groups: Vec<Group>,
    pub summary: CleanupSummary,
}

fn anchor(parent: &File, name: &OsStr) -> Result<(File, Entry), Issue> {
    let dir = scope::folder(parent, name)?;
    let stamp = Stamp::read(&dir)?;
    Ok((
        dir,
        Entry {
            name: name.to_owned(),
            stamp,
        },
    ))
}

fn count(node: &Node, stats: &mut CleanupSummary) {
    if !node.entry.stamp.directory {
        stats.files += 1;
        stats.bytes = stats.bytes.saturating_add(node.entry.stamp.length);
    }
    for child in &node.children {
        count(child, stats);
    }
}

pub(super) fn inspect(root: &File, target: Target) -> Result<Inventory, Issue> {
    let mut result = Inventory {
        root: Stamp::read(root)?,
        groups: Vec::new(),
        summary: CleanupSummary::default(),
    };
    let budget = &mut Budget::default();
    let names = budget.names(root)?;
    match target {
        Target::Thumbnails => thumbnails(root, names, &mut result, budget)?,
        Target::Trash => trash(root, names, &mut result, budget)?,
    }
    if Stamp::read(root)? != result.root {
        return Err(Issue::Changed);
    }
    for item in result.groups.iter_mut().flat_map(|group| &mut group.items) {
        result.summary.items += 1;
        // Cache the display size once on the worker thread. A page turn must
        // not walk a folder containing tens of thousands of files.
        let mut payload = CleanupSummary::default();
        count(&item.data, &mut payload);
        item.bytes = payload.bytes;
        result.summary.bytes = result.summary.bytes.saturating_add(payload.bytes);
        result.summary.files += payload.files;
        if let Some(info) = &item.info {
            result.summary.bytes = result.summary.bytes.saturating_add(info.stamp.length);
            result.summary.files += 1;
        }
    }
    Ok(result)
}

fn thumbnail(parent: &File, name: &OsStr) -> Option<Item> {
    let digest = name.as_bytes().strip_suffix(b".png")?;
    if digest.len() != 32 || !digest.iter().all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f')) {
        return None;
    }
    let (pin, stamp) = scope::pin(parent, name).ok()?;
    if scope::prefix(&pin, stamp, 8).ok()? != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    Some(Item {
        bytes: 0,
        data: Node {
            entry: Entry {
                name: name.to_owned(),
                stamp,
            },
            children: Vec::new(),
        },
        info: None,
    })
}

fn bucket(
    dir: &File,
    parents: Vec<Entry>,
    result: &mut Inventory,
    budget: &mut Budget,
) -> Result<(), Issue> {
    let mut items = Vec::new();
    for name in budget.names(dir)? {
        if let Some(item) = thumbnail(dir, &name) {
            items.push(item);
        } else {
            result.summary.skipped += 1;
        }
    }
    result.groups.push(Group {
        parents,
        info_dir: None,
        items,
    });
    Ok(())
}

fn thumbnails(
    root: &File,
    names: Vec<OsString>,
    result: &mut Inventory,
    budget: &mut Budget,
) -> Result<(), Issue> {
    for name in names {
        let is_fail = name == "fail";
        if !is_fail
            && !matches!(
                name.as_bytes(),
                b"normal" | b"large" | b"x-large" | b"xx-large"
            )
        {
            result.summary.skipped += 1;
            continue;
        }
        let Ok((dir, entry)) = anchor(root, &name) else {
            result.summary.skipped += 1;
            continue;
        };
        if is_fail {
            // Negative thumbnails are namespaced once more by application.
            for app in budget.names(&dir)? {
                let Ok((folder, child)) = anchor(&dir, &app) else {
                    result.summary.skipped += 1;
                    continue;
                };
                let fail = Entry {
                    name: name.clone(),
                    stamp: entry.stamp,
                };
                bucket(&folder, vec![fail, child], result, budget)?;
            }
        } else {
            bucket(&dir, vec![entry], result, budget)?;
        }
    }
    Ok(())
}

fn payload(parent: &File, name: OsString, depth: u8, budget: &mut Budget) -> Result<Node, Issue> {
    if depth > 32 {
        return Err(Issue::Limit);
    }
    let (_pin, stamp) = scope::pin(parent, &name)?;
    let mut children = Vec::new();
    if stamp.directory {
        let dir = scope::folder(parent, &name)?;
        if Stamp::read(&dir)? != stamp {
            return Err(Issue::Changed);
        }
        for child in budget.names(&dir)? {
            children.push(payload(&dir, child, depth + 1, budget)?);
        }
        if Stamp::read(&dir)? != stamp {
            return Err(Issue::Changed);
        }
    }
    Ok(Node {
        entry: Entry { name, stamp },
        children,
    })
}

fn descriptor(dir: &File, name: OsString, budget: &mut Budget) -> Result<Entry, Issue> {
    let (pin, stamp) = scope::pin(dir, &name)?;
    if stamp.directory || !(1..=16 * 1024).contains(&stamp.length) {
        return Err(Issue::Unavailable);
    }
    let len = stamp.length as usize;
    budget.account_info(len)?;
    if !description::valid(&scope::prefix(&pin, stamp, len)?) {
        return Err(Issue::Unavailable);
    }
    Ok(Entry { name, stamp })
}

fn trash(
    root: &File,
    names: Vec<OsString>,
    result: &mut Inventory,
    budget: &mut Budget,
) -> Result<(), Issue> {
    // Unrelated metadata, including directorysizes, belongs to the file
    // manager. It is never interpreted as a payload or a restore record.
    let files = names.iter().any(|n| n == "files");
    let infos = names.iter().any(|n| n == "info");
    if !files && !infos {
        return Ok(());
    }
    if !files || !infos {
        return Err(Issue::Unavailable);
    }
    let (data_dir, data_entry) = anchor(root, OsStr::new("files"))?;
    let (info_dir, info_entry) = anchor(root, OsStr::new("info"))?;
    let mut records: BTreeSet<_> = budget.names(&info_dir)?.into_iter().collect();
    let mut items = Vec::new();
    for name in budget.names(&data_dir)? {
        let mut peer = name.clone();
        peer.push(".trashinfo");
        if !records.remove(&peer) {
            result.summary.skipped += 1;
            continue;
        }
        let pair = descriptor(&info_dir, peer, budget).and_then(|info| {
            let data = payload(&data_dir, name, 0, budget)?;
            Ok(Item {
                bytes: 0,
                data,
                info: Some(info),
            })
        });
        match pair {
            Ok(item) => items.push(item),
            Err(Issue::Unavailable) => result.summary.skipped += 1,
            Err(e) => return Err(e),
        }
    }
    result.summary.skipped += records.len();
    result.groups.push(Group {
        parents: vec![data_entry],
        info_dir: Some(info_entry),
        items,
    });
    Ok(())
}
