//! Compile a typed change into a bounded set of known leaf names. Each key
//! remains a separate JSON string, including connector names or Workshop keys
//! containing slashes. Do not round-trip the surrounding JSON through Value.

use super::{LIMIT, WallpaperStateFile, conflict, invalid, items};
use crate::json_document::Object;
use niridesk_config::proof;
use serde_json::{Map, Value};
use std::{collections::BTreeSet, io};

pub(super) const MAX_KEYS: usize = 65_536;
const MAX_EDITS: usize = 128;

#[derive(PartialEq)]
struct Edit {
    path: Vec<String>,
    desired: Option<Value>,
}

#[derive(Default, PartialEq)]
pub(super) struct Edits {
    leaves: Vec<Edit>,
    whole: bool,
}

fn object(value: Option<&Value>) -> io::Result<Option<&Map<String, Value>>> {
    value.map(|v| v.as_object().ok_or_else(invalid)).transpose()
}

fn model(state: &WallpaperStateFile) -> io::Result<Value> {
    let value = serde_json::to_value(state).map_err(|_| invalid())?;
    // Reject non-finite numbers and flattened keys which collide with known
    // settings. Neither may be silently transformed into a null or a default.
    if serde_json::from_value::<WallpaperStateFile>(value.clone()).map_err(|_| invalid())? != *state
    {
        return Err(invalid());
    }
    Ok(value)
}

fn safe_key(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && !name
            .chars()
            .any(|c| c.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(c))
}

impl Edits {
    pub(super) fn creation() -> Self {
        Self {
            whole: true,
            ..Default::default()
        }
    }

    pub(super) fn is_export(&self) -> bool {
        self.whole
    }

    pub(super) fn is_empty(&self) -> bool {
        !self.whole && self.leaves.is_empty()
    }

    pub(super) fn between(
        before: &WallpaperStateFile,
        proposed: &WallpaperStateFile,
    ) -> io::Result<Self> {
        if before == proposed {
            return Ok(Self::default());
        }
        let mut result = Self::default();
        result.collect(
            &mut Vec::new(),
            Some(&model(before)?),
            Some(&model(proposed)?),
        )?;
        if result.is_empty() {
            return Err(invalid());
        }
        Ok(result)
    }

    fn collect(
        &mut self,
        path: &mut Vec<String>,
        old: Option<&Value>,
        new: Option<&Value>,
    ) -> io::Result<()> {
        let left = object(old)?;
        let right = object(new)?;
        let keys: BTreeSet<_> = left.into_iter().chain(right).flat_map(Map::keys).collect();
        if keys.len() > MAX_KEYS {
            return Err(invalid());
        }
        for key in keys {
            let was = left.and_then(|m| m.get(key));
            let want = right.and_then(|m| m.get(key));
            if was == want {
                continue;
            }
            if !safe_key(key) {
                return Err(invalid());
            }
            let group = match path.as_slice() {
                [] => match key.as_str() {
                    "audio"
                    | "engine"
                    | "display"
                    | "playlist"
                    | "rating_filter"
                    | "outputs"
                    | "scene_properties"
                    | "wallpaper_properties" => true,
                    "roots" | "assets" | "selection" | "favorites" | "paused" | "manual_paused"
                    | "auto_pause_reasons" => false,
                    _ => return Err(invalid()),
                },
                [parent] => match parent.as_str() {
                    "outputs" if key.eq_ignore_ascii_case("all") => return Err(invalid()),
                    "outputs" | "scene_properties" | "wallpaper_properties" => true,
                    // Typed serde structs here never flatten dynamic fields.
                    _ => false,
                },
                [root, _] => {
                    match root.as_str() {
                        "outputs" => {}
                        "wallpaper_properties"
                            if key == "alignment" && want.is_some_and(Value::is_string) =>
                        {
                            if was.is_some_and(|v| !v.is_string()) {
                                return Err(invalid());
                            }
                        }
                        "scene_properties" if !key.contains('=') => {
                            // A reset cannot delete nested data belonging to a
                            // Workshop extension that the UI never displayed.
                            if was.is_some_and(|v| {
                                !matches!(v, Value::Bool(_) | Value::Number(_) | Value::String(_))
                            }) || want.is_some_and(|v| !v.is_string())
                            {
                                return Err(invalid());
                            }
                        }
                        _ => return Err(invalid()),
                    }
                    false
                }
                _ => return Err(invalid()),
            };
            if key == "items"
                && matches!(path.as_slice(), [p] if p == "playlist")
                && let Some(changed) =
                    items::modes(was.ok_or_else(invalid)?, want.ok_or_else(invalid)?)?
            {
                if self.leaves.len() + changed.len() > MAX_EDITS {
                    return Err(invalid());
                }
                for (row, mode) in changed {
                    self.leaves.push(Edit {
                        path: vec!["playlist".into(), "items".into(), row, "mode".into()],
                        desired: Some(Value::String(mode)),
                    });
                }
                continue;
            }
            path.push(key.clone());
            if group {
                self.collect(path, was, want)?;
            } else {
                if self.leaves.len() >= MAX_EDITS {
                    return Err(invalid());
                }
                self.leaves.push(Edit {
                    path: path.clone(),
                    desired: want.cloned(),
                });
            }
            path.pop();
        }
        Ok(())
    }

    /// Record only fixed-length fingerprints, never wallpaper paths,
    /// monitor names, scene property names or content in the journal index.
    pub(super) fn tags(&self) -> io::Result<Vec<String>> {
        if self.whole {
            return Ok(vec![proof::content("wallpaper-create", None)]);
        }
        self.leaves
            .iter()
            .map(|edit| {
                let path = serde_json::to_string(&edit.path).map_err(|_| invalid())?;
                Ok(proof::content("wallpaper-field-v1", Some(&path)))
            })
            .collect()
    }

    // A structural edit and an individual mode depend on each other, but
    // two distinct item modes are independent. Keep separate epochs for
    // order/membership and for the last change of any individual mode.
    pub(super) fn queue_stamps(&self) -> Option<(String, String)> {
        let item = self.leaves.iter().find(|edit| {
            edit.path[0] == "playlist" && edit.path.get(1).is_some_and(|k| k == "items")
        })?;
        let order = proof::content("wallpaper-queue-order", None);
        let modes = proof::content("wallpaper-queue-modes", None);
        Some(if item.path.len() == 2 {
            (order, modes)
        } else {
            (modes, order)
        })
    }

    pub(super) fn render(&self, base: &str, live: &str) -> io::Result<String> {
        if self.whole {
            return Err(invalid());
        }
        let (head, body) = split(live);
        let mut out = body.to_owned();
        let base = split(base).1;
        for edit in &self.leaves {
            let path = &edit.path;
            let expected = get(base, path)?;
            let current = get(body, path)?;
            if expected != current {
                return Err(conflict());
            }
            let desired = edit.desired.as_ref();
            let value = match path.last().map(String::as_str) {
                Some("selection") if path.len() == 1 || path[0] == "outputs" => {
                    items::selection(current, desired)?
                }
                Some("items") if path[0] == "playlist" => {
                    Some(items::playlist(current, desired.ok_or_else(invalid)?)?)
                }
                _ => desired
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|_| invalid())?,
            };
            out = replace(&out, path, value.as_deref())?;
        }
        bounded(head, out)
    }

    pub(super) fn reverse(&self, before: &str, installed: &str, live: &str) -> io::Result<String> {
        if self.whole {
            // Detached exports do not carry a scoped edit. After another
            // operation only a scoped edit may be reversed.
            return Err(conflict());
        }
        let (head, body) = split(live);
        let mut out = body.to_owned();
        let mut done = BTreeSet::new();
        let source = split(before).1;
        let reviewed = split(installed).1;
        for edit in &self.leaves {
            let mut path = edit.path.as_slice();
            if get(reviewed, path)? != get(body, path)? {
                return Err(conflict());
            }
            // Recover the original spelling of the largest unchanged object.
            // If a sibling changed, restrict the inverse to the leaf instead.
            while path.len() > 1 {
                let parent = &path[..path.len() - 1];
                if get(reviewed, parent)? != get(body, parent)? {
                    break;
                }
                path = parent;
            }
            if done.insert(path) {
                out = replace(&out, path, get(source, path)?)?;
            }
        }
        bounded(head, out)
    }
}

fn split(raw: &str) -> (&str, &str) {
    raw.strip_prefix('\u{feff}')
        .map_or(("", raw), |body| ("\u{feff}", body))
}

fn bounded(head: &str, mut body: String) -> io::Result<String> {
    if body.len() + head.len() > LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    body.insert_str(0, head);
    Ok(body)
}

fn get<'a>(mut raw: &'a str, path: &[String]) -> io::Result<Option<&'a str>> {
    if path.len() >= 3 && path[0] == "playlist" && path[1] == "items" {
        let list = get(raw, &path[..2])?.ok_or_else(conflict)?;
        return items::get(list, &path[2], path.len() == 4);
    }
    for key in path {
        let Some(value) = Object::parse(raw, MAX_KEYS)?.get(key) else {
            return Ok(None);
        };
        raw = value;
    }
    Ok(Some(raw))
}

fn replace(raw: &str, path: &[String], value: Option<&str>) -> io::Result<String> {
    if path.len() >= 3 && path[0] == "playlist" && path[1] == "items" {
        let list = get(raw, &path[..2])?.ok_or_else(conflict)?;
        let result = items::set(list, &path[2], path.len() == 4, value)?;
        return replace(raw, &path[..2], Some(&result));
    }
    let object = Object::parse(raw, MAX_KEYS)?;
    let (key, rest) = path.split_first().ok_or_else(invalid)?;
    if rest.is_empty() {
        return Ok(object.set(key, value)?);
    }
    let sub = replace(object.get(key).unwrap_or("{}"), rest, value)?;
    // Retain extension-only objects when the last recognized field clears.
    let keep = !Object::parse(&sub, MAX_KEYS)?.empty();
    Ok(object.set(key, keep.then_some(&sub))?)
}
