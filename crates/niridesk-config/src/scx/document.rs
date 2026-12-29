//! Strict intersection of systemd EnvironmentFile and the reviewed Loader
//! schema, parsed separately. Only the existing scheduler token changes.
//! Never transfer a scheduler's flags, a custom executable or a table.

use super::{Backend, Issue, LIMIT, Scheduler};
use crate::{SystemTarget, privacy};
use std::ops::Range;

const TEMPLATE: &str = "#default_sched = \"scx_cosmos\"";

struct Field {
    choice: Option<Scheduler>,
    range: Range<usize>,
}

fn unquote(value: &str, bare: bool) -> Result<&str, Issue> {
    if let Some(inner) = value.strip_prefix('\'') {
        inner.strip_suffix('\'').ok_or(Issue::Format)
    } else if let Some(inner) = value.strip_prefix('"') {
        inner.strip_suffix('"').ok_or(Issue::Format)
    } else if bare {
        Ok(value)
    } else {
        Err(Issue::Format)
    }
}

fn parse(backend: Backend, text: &str) -> Result<Field, Issue> {
    if text.len() > LIMIT || text.contains('\0') || text.starts_with('\u{feff}') {
        return Err(Issue::Format);
    }
    if privacy::has_private_fields(text) {
        return Err(Issue::Private);
    }
    let mut field = None;
    let mut seen = std::collections::BTreeSet::new();
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let line = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw);
        if line.chars().any(|c| c.is_control() && c != '\t') || line.trim_end().ends_with('\\') {
            return Err(Issue::Format);
        }
        let line = line.trim_matches([' ', '\t']);
        if backend != Backend::Service && line == TEMPLATE {
            // Replacing the complete exact template is the only way to
            // activate a commented setting. Undo needs the original receipt.
            let pos = start + raw.find(line).ok_or(Issue::Format)?;
            if field
                .replace(Field {
                    choice: None,
                    range: pos..pos + line.len(),
                })
                .is_some()
            {
                return Err(Issue::Format);
            }
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let service = backend == Backend::Service;
        let (key, value) = if service {
            line.split_once('=').ok_or(Issue::Format)?
        } else {
            // No allowed value contains '#', escapes or nested quotes.
            let active = line.split_once('#').map_or(line, |(s, _)| s);
            let (key, value) = active.split_once('=').ok_or(Issue::Format)?;
            (
                key.trim_end_matches([' ', '\t']),
                value.trim_matches([' ', '\t']),
            )
        };
        if !seen.insert(key) {
            return Err(Issue::Format);
        }
        match (service, key) {
            (true, "SCX_FLAGS") if unquote(value, true)?.is_empty() => continue,
            (false, "default_mode") if unquote(value, false)? == "Auto" => continue,
            (false, "allow_custom_scheds") if value == "false" => continue,
            (true, "SCX_SCHEDULER") | (false, "default_sched") => {}
            _ => return Err(Issue::Format),
        }
        let name = unquote(value, service)?;
        let choice = Scheduler::parse(name).ok_or(Issue::Format)?;
        let pos = start + raw.find(name).ok_or(Issue::Format)?;
        if field
            .replace(Field {
                choice: Some(choice),
                range: pos..pos + name.len(),
            })
            .is_some()
        {
            return Err(Issue::Format);
        }
    }
    field.ok_or(Issue::Format)
}

pub fn inspect(backend: Backend, text: &str) -> Result<Option<Scheduler>, Issue> {
    parse(backend, text).map(|field| field.choice)
}

pub fn render(backend: Backend, text: &str, choice: Scheduler) -> Result<String, Issue> {
    let field = parse(backend, text)?;
    if field.choice == Some(choice) {
        return Err(Issue::InvalidChange);
    }
    let mut output = text.to_owned();
    if field.choice.is_none() {
        output.replace_range(
            field.range,
            &format!("default_sched = \"{}\"", choice.name()),
        );
    } else {
        output.replace_range(field.range, choice.name());
    }
    if inspect(backend, &output)? != Some(choice) {
        return Err(Issue::InvalidChange);
    }
    Ok(output)
}

pub(super) fn forward(backend: Backend, before: &str, after: &str) -> bool {
    inspect(backend, after)
        .ok()
        .flatten()
        .and_then(|name| render(backend, before, name).ok())
        .as_deref()
        == Some(after)
}

pub fn validate_change(
    target: SystemTarget,
    before: Option<&str>,
    after: Option<&str>,
) -> Result<(), String> {
    if let (Some(backend), Some(a), Some(b)) = (Backend::from_target(target), before, after)
        && (forward(backend, a, b) || forward(backend, b, a))
    {
        Ok(())
    } else {
        Err(Issue::InvalidChange.to_string())
    }
}
