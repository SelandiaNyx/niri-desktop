//! Immutable name and desktop ID index built by the existing catalog
//! workers. No icon lookup, files, launcher arguments, paths or preferences.
//! The UI only searches a bounded prefix range. A result is a position in
//! this exact catalog and grants no authority to launch a program.

use super::DesktopAppIndex;
use niridesk_sys::{DesktopAppEntry, text_sanitize::sanitize_single_line};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Default)]
struct Directory {
    ids: HashMap<Box<str>, Option<usize>>,
    terms: Vec<Term>,
}

#[derive(Debug)]
struct Term {
    text: Box<str>,
    part: bool,
    position: usize,
}

/// Cloning the process/icon index must not copy the application catalog.
#[derive(Clone, Default, Debug)]
pub(super) struct Names(Arc<Directory>);

fn valid_id(id: &str) -> bool {
    // Never shorten or normalize an ID to decide which application to
    // present. Longer or ambiguous identifiers stay in the ordinary list.
    id.strip_suffix(".desktop").is_some_and(|s| !s.is_empty())
        && id.len() <= 255
        && id.chars().count() <= 128
        && !id.contains(['/', '\\'])
        && sanitize_single_line(id, 128) == id
}

fn add_name(terms: &mut Vec<Term>, position: usize, name: &str) {
    let clean = sanitize_single_line(name, 96).to_lowercase();
    if clean.is_empty() {
        return;
    }
    // Include separate words such as “Writer” and suffixes of unspaced
    // CJK titles. Keep the expansion bounded even for hostile titles.
    let parts = clean.split(|c: char| c.is_whitespace() || matches!(c, '.' | '-' | '_' | '/'));
    let suffixes = clean
        .char_indices()
        .skip(1)
        .filter_map(|(i, c)| matches!(c, '\u{3400}'..='\u{9fff}').then_some(&clean[i..]));
    for part in parts
        .chain(suffixes)
        .filter(|s| !s.is_empty() && *s != clean)
        .take(8)
    {
        terms.push(Term {
            text: part.into(),
            part: true,
            position,
        });
    }
    terms.push(Term {
        text: clean.into_boxed_str(),
        part: false,
        position,
    });
}

impl Names {
    pub(super) fn from_apps(apps: &[DesktopAppEntry]) -> Self {
        let mut data = Directory::default();
        for (position, app) in apps.iter().enumerate() {
            if valid_id(&app.desktop_id) {
                // Repeated identical desktop IDs cannot be disambiguated
                // by name, locale or display order. Suppress both entries.
                data.ids
                    .entry(app.desktop_id.as_str().into())
                    .and_modify(|pos| *pos = None)
                    .or_insert(Some(position));
            }
        }
        for (id, position) in &data.ids {
            let Some(position) = *position else { continue };
            let app = &apps[position];
            add_name(&mut data.terms, position, &app.name_en);
            if let Some(zh) = &app.name_zh {
                add_name(&mut data.terms, position, zh);
            }
            if let Some(stem) = id.strip_suffix(".desktop") {
                add_name(&mut data.terms, position, stem);
            }
        }
        data.terms.sort_unstable_by(|a, b| {
            a.text
                .cmp(&b.text)
                .then_with(|| a.part.cmp(&b.part))
                .then_with(|| {
                    apps[a.position]
                        .desktop_id
                        .cmp(&apps[b.position].desktop_id)
                })
        });
        data.terms
            .dedup_by(|a, b| a.position == b.position && a.part == b.part && a.text == b.text);
        Self(Arc::new(data))
    }
}

impl DesktopAppIndex {
    /// Return verified locations and whether the whole name matched.
    /// Explicit filenames are case sensitive. A typo in the case must
    /// never silently choose a different launcher.
    pub(crate) fn named_apps(
        &self,
        apps: &[DesktopAppEntry],
        query: &str,
        limit: usize,
    ) -> Vec<(usize, bool)> {
        let directory = &self.names.0;
        let query = query.trim();
        if query.is_empty() || limit == 0 {
            return vec![];
        }
        if query.ends_with(".desktop") {
            return directory
                .ids
                .get(query)
                .copied()
                .flatten()
                .filter(|&i| apps.get(i).is_some_and(|app| app.desktop_id == query))
                .map(|i| vec![(i, true)])
                .unwrap_or_default();
        }
        let folded = query.to_lowercase();
        let terms = &directory.terms;
        let start = terms.partition_point(|term| term.text.as_ref() < folded.as_str());
        let mut found = Vec::new();
        // A catalog and index supplied out of step should not provoke a
        // full scan. Return only pairs whose case-sensitive IDs still agree.
        for term in terms[start..].iter().take(limit.saturating_mul(32)) {
            if !term.text.starts_with(&folded) || found.len() == limit {
                break;
            }
            let i = term.position;
            if !found.iter().any(|&(seen, _)| seen == i)
                && let Some(app) = apps.get(i)
                && directory.ids.get(app.desktop_id.as_str()) == Some(&Some(i))
            {
                found.push((i, !term.part && term.text.as_ref() == folded));
            }
        }
        found
    }

    #[cfg(test)]
    pub(crate) fn names_only(apps: &[DesktopAppEntry]) -> Self {
        // Tests must not open the executable image directory or scan XDG.
        Self {
            names: Names::from_apps(apps),
            ..Self::default()
        }
    }
}
