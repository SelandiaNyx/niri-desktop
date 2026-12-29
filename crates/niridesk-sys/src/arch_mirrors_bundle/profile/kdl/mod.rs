//! Niri settings only. The typed renderers handle complete generated files.
//! For hand-maintained KDL, replace only known literal representations within
//! an existing syntax tree. A second pass checks the full tree before commit.

mod managed;
mod schema;

use super::{Fields, PortableScope as Scope, invalid};
use crate::niri::includes::parse;
use ::kdl::KdlDocument;
use serde_json::Value;
use std::io;

fn name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 48 && s.bytes().all(|c| c.is_ascii_lowercase() || c == b'-')
}

struct Traversal<'a> {
    scope: Scope,
    values: Fields,
    changes: Option<&'a Fields>,
}

impl Traversal<'_> {
    fn scan(&mut self, doc: &mut KdlDocument, parent: &str, depth: usize) -> io::Result<()> {
        if depth > 4 {
            return Ok(());
        }
        let mut proportion = 0;
        for node in doc.nodes_mut() {
            let id = node.name().value();
            if !name(id) || node.ty().is_some() {
                continue;
            }
            let mut path = if parent.is_empty() {
                id.to_owned()
            } else {
                format!("{parent}/{id}")
            };
            if path == "layout/preset-column-widths/proportion" {
                path.push_str(&format!("#{proportion}"));
                proportion += 1;
            }
            if let Some(children) = node.children_mut() {
                self.scan(children, &path, depth + 1)?;
                continue;
            }
            let single = node.entries().len() == 1;
            for entry in node.entries_mut() {
                if entry.ty().is_some() {
                    continue;
                }
                let key = match entry.name() {
                    Some(property) if name(property.value()) => {
                        format!("{path}.{}", property.value())
                    }
                    None if single => path.clone(),
                    _ => continue,
                };
                let value = entry.value();
                let old = if let Some(n) = value.as_i64() {
                    Value::from(n)
                } else if let Some(n) = value.as_f64() {
                    Value::from(n)
                } else if let Some(v) = value.as_string() {
                    Value::from(v)
                } else {
                    continue;
                };
                if !schema::allowed(self.scope, &key, &old) {
                    continue;
                }
                if let Some(new) = self.changes.and_then(|fields| fields.get(&key))
                    && *new != old
                {
                    // Strings reaching this point are exact ASCII enums or
                    // checked hex digits, never KDL, paths or arbitrary text.
                    entry.set_value_repr(serde_json::to_string(new)?);
                }
                if self.values.insert(key, old).is_some() {
                    // Duplicate selectors could have different precedence.
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }
}

fn typed(fields: &Fields) -> bool {
    fields.keys().any(|k| k.starts_with("managed."))
}

pub(super) fn validate(scope: Scope, fields: &Fields) -> io::Result<()> {
    if typed(fields) {
        managed::render(scope, None, fields)?;
    } else if !fields.iter().all(|(k, v)| schema::allowed(scope, k, v)) {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn project(scope: Scope, text: &str) -> io::Result<Fields> {
    let mut doc = parse(text)?;
    if let Ok(data) = managed::project(scope, text) {
        return Ok(data);
    }
    let mut scan = Traversal {
        scope,
        values: Fields::new(),
        changes: None,
    };
    scan.scan(&mut doc, "", 0)?;
    Ok(scan.values)
}

pub(super) fn patch(scope: Scope, text: &str, fields: &Fields) -> io::Result<String> {
    validate(scope, fields)?;
    if typed(fields) {
        return managed::render(scope, Some(text), fields);
    }
    let mut doc = parse(text)?;
    if doc.to_string() != text {
        return Err(invalid());
    }
    let mut scan = Traversal {
        scope,
        values: Fields::new(),
        changes: Some(fields),
    };
    scan.scan(&mut doc, "", 0)?;
    if !fields.keys().all(|k| scan.values.contains_key(k)) {
        return Err(invalid());
    }
    Ok(doc.to_string())
}
