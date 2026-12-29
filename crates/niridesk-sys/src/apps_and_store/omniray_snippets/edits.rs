//! Validated snippet updates and undo. Reads used to populate the launcher are
//! intentionally forgiving. Writes always parse the entire real file under lock.
//! A changed or ambiguous target is never overwritten using the displayed fallback.

use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::Path;

use super::{
    MAX_SNIPPET_TEXT_CHARS, MAX_SNIPPETS, MAX_SNIPPETS_FILE_BYTES as LIMIT, SnippetCommand,
    SnippetEntry, default_snippets, is_valid_snippet_key,
};
use crate::json_document::{Array, Change, Object, update};

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

fn valid_text(text: &str) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= MAX_SNIPPET_TEXT_CHARS
        && !text.contains('\0')
}

fn parse(raw: Option<&str>) -> io::Result<Vec<SnippetEntry>> {
    let Some(raw) = raw else {
        return Ok(default_snippets());
    };
    let items = Array::parse(raw, MAX_SNIPPETS)?;
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    while let Some(record) = items.get(result.len()) {
        Object::parse(record, 128)?;
        let row: SnippetEntry = serde_json::from_str(record).map_err(|_| invalid())?;
        if !is_valid_snippet_key(&row.key)
            || !seen.insert(row.key.clone())
            || !valid_text(&row.text)
        {
            return Err(invalid());
        }
        result.push(row);
    }
    Ok(result)
}

fn json(item: &(impl serde::Serialize + ?Sized)) -> io::Result<String> {
    serde_json::to_string(item).map_err(|_| invalid())
}

fn patch(raw: &str, content: &str) -> io::Result<String> {
    Ok(Object::parse(raw, 128)?.set("text", Some(&json(content)?))?)
}

/// Update one entry or restore a byte-identical previous document. Compare
/// only the chosen key with the visible list, allowing independent edits.
pub fn edit_snippet_in(
    path: &Path,
    expected: Option<&[SnippetEntry]>,
    command: &SnippetCommand,
) -> io::Result<(Vec<SnippetEntry>, bool)> {
    let mut changed = false;
    let rows = update(path, LIMIT, parse, |current, raw| {
        let (key, replacement) = match command {
            SnippetCommand::Undo => {
                changed = true;
                return Ok(Change::Undo);
            }
            SnippetCommand::Add { key, text } if valid_text(text) => (key.trim(), Some(text)),
            SnippetCommand::Remove { key } => (key.trim(), None),
            _ => return Err(ErrorKind::InvalidInput.into()),
        };
        if !is_valid_snippet_key(key) {
            return Err(ErrorKind::InvalidInput.into());
        }
        let pos = current.iter().position(|row| row.key == key);
        let found = pos.and_then(|index| current.get(index));
        if expected.is_some_and(|rows| rows.iter().find(|row| row.key == key) != found) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        if found.map(|row| &row.text) == replacement {
            return Ok(Change::Keep);
        }
        let starter;
        let raw = match raw {
            Some(raw) => raw,
            None => {
                starter = json(current)?;
                &starter
            }
        };
        let document = Array::parse(raw, MAX_SNIPPETS)?;
        let index = pos.unwrap_or(current.len());
        let value = match replacement {
            None => None,
            Some(text) => Some(if let Some(old) = document.get(index) {
                patch(old, text)?
            } else {
                json(&SnippetEntry {
                    key: key.to_owned(),
                    text: text.clone(),
                })?
            }),
        };
        changed = true;
        Ok(Change::Write(document.set(index, value.as_deref())?))
    })?;
    Ok((rows, changed))
}

/// Explicit full-list import. Retained keys inherit their opaque fields. Never
/// silently truncate at 256 or replace a broken file with a fresh document.
pub fn save_snippets_to(path: &Path, snippets: &[SnippetEntry]) -> io::Result<()> {
    if snippets.len() > MAX_SNIPPETS {
        return Err(ErrorKind::InvalidInput.into());
    }
    update(path, LIMIT, parse, |current, raw| {
        let Some(raw) = raw else {
            return Ok(Change::Write(json(snippets)?));
        };
        if current == snippets {
            return Ok(Change::Keep);
        }
        let array = Array::parse(raw, MAX_SNIPPETS)?;
        let mut values = Vec::with_capacity(snippets.len());
        for row in snippets {
            let value = if let Some(index) = current.iter().position(|old| old.key == row.key) {
                patch(array.get(index).ok_or_else(invalid)?, &row.text)?
            } else {
                json(row)?
            };
            values.push(value);
        }
        Ok(Change::Write(format!("[{}]\n", values.join(","))))
    })?;
    Ok(())
}

/// Compatibility entry point for callers constructing a single change without a UI.
pub fn upsert_snippet_in(path: &Path, key: &str, text: &str) -> io::Result<Vec<SnippetEntry>> {
    edit_snippet_in(
        path,
        None,
        &SnippetCommand::Add {
            key: key.into(),
            text: text.into(),
        },
    )
    .map(|(rows, _)| rows)
}

pub fn remove_snippet_in(path: &Path, key: &str) -> io::Result<(Vec<SnippetEntry>, bool)> {
    edit_snippet_in(path, None, &SnippetCommand::Remove { key: key.into() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;
    use std::fs;

    #[test]
    fn corrupt_ambiguous_or_oversized_file_never_becomes_a_starter_list() {
        let dir = SocketWorkspace::new().unwrap();
        let path = dir.path().join("snippets.json");
        for broken in [
            "{".into(),
            "a".repeat(LIMIT + 1),
            r#"[{"key":"x","text":"a"},{"key":"x","text":"b"}]"#.into(),
            r#"[{"key":"ok","text":" " }]"#.into(),
        ] {
            fs::write(&path, &broken).unwrap();
            assert!(upsert_snippet_in(&path, "x", "new").is_err());
            assert!(remove_snippet_in(&path, "date").is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), broken);
        }
    }

    #[test]
    fn independently_edited_siblings_survive_and_undo_rejects_drift() {
        let dir = SocketWorkspace::new().unwrap();
        let path = dir.path().join("snippets.json");
        let raw = "[ {\"key\":\"k\", \"text\" : \"first\", \"opaque\":1.234567890123456789} ]\r\n";
        fs::write(&path, raw).unwrap();
        let displayed = parse(Some(raw)).unwrap();
        let before = upsert_snippet_in(&path, "new", "manual").unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        let edit = SnippetCommand::Add {
            key: "k".into(),
            text: "second".into(),
        };
        let latest = edit_snippet_in(&path, Some(&displayed), &edit).unwrap().0;
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            saved.replace("first", "second")
        );
        let remove = SnippetCommand::Remove { key: "k".into() };
        assert!(edit_snippet_in(&path, Some(&displayed), &remove).is_err());
        assert_eq!(
            edit_snippet_in(&path, Some(&latest), &SnippetCommand::Undo)
                .unwrap()
                .0,
            before
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        fs::write(&path, format!(" {saved}")).unwrap();
        assert!(edit_snippet_in(&path, None, &SnippetCommand::Undo).is_err());
    }

    #[test]
    fn undo_last_delete_and_undo_creation_preserve_empty_and_absent_states() {
        let dir = SocketWorkspace::new().unwrap();
        let path = dir.path().join("snippets.json");
        upsert_snippet_in(&path, "x", "test").unwrap();
        edit_snippet_in(&path, None, &SnippetCommand::Undo).unwrap();
        assert!(!path.exists());
        fs::write(&path, "[  ]").unwrap();
        upsert_snippet_in(&path, "x", "test").unwrap();
        remove_snippet_in(&path, "x").unwrap();
        assert!(super::super::load_snippets_from(&path).is_empty());
        let restored = edit_snippet_in(&path, None, &SnippetCommand::Undo).unwrap();
        assert_eq!(restored.0[0].text, "test");
    }
}
