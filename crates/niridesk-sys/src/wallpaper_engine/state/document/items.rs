//! Preserve extension members of selections and playlist items. Path is the
//! playlist identity. Reject ambiguous keys and deletion of unsupported data.
//! A reorder moves the original object bytes rather than recreating a row.

use super::super::{WallpaperPlaylistEntry, WallpaperSelectionEntry};
use super::{fields::MAX_KEYS, invalid};
use crate::json_document::{Array, Object};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io;

pub(super) fn selection(
    current: Option<&str>,
    desired: Option<&Value>,
) -> io::Result<Option<String>> {
    let Some(raw) = current.filter(|text| *text != "null") else {
        return desired
            .map(serde_json::to_string)
            .transpose()
            .map_err(|_| invalid());
    };
    let obj = Object::parse(raw, MAX_KEYS)?;
    let Some(new) = desired.filter(|v| !v.is_null()) else {
        if obj
            .iter()
            .any(|(name, _)| !matches!(name, "path" | "mode" | "fallback"))
        {
            return Err(invalid());
        }
        return Ok(None);
    };
    let old: WallpaperSelectionEntry = serde_json::from_str(raw).map_err(|_| invalid())?;
    let typed = serde_json::to_value(old).map_err(|_| invalid())?;
    let mut next = raw.to_owned();
    for name in ["path", "mode", "fallback"] {
        if typed.get(name) != new.get(name) {
            let replacement =
                serde_json::to_string(new.get(name).ok_or_else(invalid)?).map_err(|_| invalid())?;
            next = Object::parse(&next, MAX_KEYS)?.set(name, Some(&replacement))?;
        }
    }
    Ok(Some(next))
}

fn unique(entries: &[WallpaperPlaylistEntry]) -> io::Result<BTreeSet<&str>> {
    let mut keys = BTreeSet::new();
    for item in entries {
        if item.path.trim().is_empty() || !keys.insert(item.path.as_str()) {
            return Err(invalid());
        }
    }
    Ok(keys)
}

pub(super) fn playlist(current: Option<&str>, desired: &Value) -> io::Result<String> {
    let old = current.unwrap_or("[]");
    let raw = Array::parse(old, MAX_KEYS)?;
    let prior: Vec<WallpaperPlaylistEntry> = serde_json::from_str(old).map_err(|_| invalid())?;
    let proposed: Vec<WallpaperPlaylistEntry> =
        serde_json::from_value(desired.clone()).map_err(|_| invalid())?;
    unique(&prior)?;
    let keep = unique(&proposed)?;
    let mut items = BTreeMap::new();
    for (index, row) in prior.iter().enumerate() {
        let value = raw.get(index).ok_or_else(invalid)?;
        let obj = Object::parse(value, MAX_KEYS)?;
        if !keep.contains(row.path.as_str())
            && obj.iter().any(|(key, _)| !matches!(key, "path" | "mode"))
        {
            return Err(invalid());
        }
        items.insert(&row.path, (row, value));
    }

    let mut out = String::from("[");
    for (index, next) in proposed.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        match items.get(&next.path) {
            Some((prev, bytes)) if next.mode == prev.mode => out.push_str(bytes),
            Some((_, bytes)) => {
                let mode = serde_json::to_string(&next.mode).map_err(|_| invalid())?;
                out.push_str(&Object::parse(bytes, MAX_KEYS)?.set("mode", Some(&mode))?);
            }
            None => out.push_str(&serde_json::to_string(next).map_err(|_| invalid())?),
        }
    }
    out.push(']');
    Ok(out)
}

/// Changing a playback mode has a smaller conflict scope than a reorder.
/// A different key sequence, including additions and removals, requires a
/// review of the entire order. Never address a mode by a stale row index.
pub(super) fn modes(old: &Value, new: &Value) -> io::Result<Option<Vec<(String, String)>>> {
    let prior: Vec<WallpaperPlaylistEntry> =
        serde_json::from_value(old.clone()).map_err(|_| invalid())?;
    let proposed: Vec<WallpaperPlaylistEntry> =
        serde_json::from_value(new.clone()).map_err(|_| invalid())?;
    unique(&prior)?;
    unique(&proposed)?;
    if prior
        .iter()
        .map(|r| &r.path)
        .ne(proposed.iter().map(|r| &r.path))
    {
        return Ok(None);
    }
    Ok(Some(
        prior
            .into_iter()
            .zip(proposed)
            .filter_map(|(a, b)| (a.mode != b.mode).then_some((b.path, b.mode)))
            .collect(),
    ))
}

fn locate<'a>(raw: &'a str, path: &str) -> io::Result<(Array<'a>, usize, &'a str)> {
    let values: Vec<WallpaperPlaylistEntry> = serde_json::from_str(raw).map_err(|_| invalid())?;
    unique(&values)?;
    let index = values
        .iter()
        .position(|row| row.path == path)
        .ok_or_else(super::conflict)?;
    let items = Array::parse(raw, MAX_KEYS)?;
    let body = items.get(index).ok_or_else(invalid)?;
    Ok((items, index, body))
}

pub(super) fn get<'a>(raw: &'a str, path: &str, mode: bool) -> io::Result<Option<&'a str>> {
    let (_, _, body) = locate(raw, path)?;
    let row = Object::parse(body, MAX_KEYS)?;
    Ok(if mode { row.get("mode") } else { Some(body) })
}

pub(super) fn set(raw: &str, path: &str, mode: bool, value: Option<&str>) -> io::Result<String> {
    let (items, index, body) = locate(raw, path)?;
    let changed = if mode {
        Object::parse(body, MAX_KEYS)?.set("mode", value)?
    } else {
        value.ok_or_else(invalid)?.to_owned()
    };
    Ok(items.set(index, Some(&changed))?)
}
