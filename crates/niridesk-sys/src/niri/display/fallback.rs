//! A display override masks the whole first matching Niri output. Preserve
//! its other settings, including colour, modeline and layout overrides. Read
//! only active, pinned include members, in expansion order. Never copy a
//! neighboring command or edit any file supplying inherited declarations.

use super::document::{self, DISPLAY_FILE, MAX_BYTES, Rules};
use super::model::{Checked, DisplayError as Error};
use super::plan::{Outputs, Plan};
use crate::niri::includes::{self, CONFIG, Tree};
use std::path::Path;

pub(super) struct Fallback {
    declarations: String,
    additional: bool,
}

impl Fallback {
    pub fn load(graph: &Tree) -> Checked<Self> {
        let mut result = Self {
            declarations: String::new(),
            additional: false,
        };
        let count = result.collect(graph, Path::new(CONFIG))?;
        // Concatenating exact spans must not turn an escaped delimiter or
        // comment into an active command. This text is only a lookup table.
        let combined = document::parse(&result.declarations)?;
        if combined.nodes().len() != count
            || combined
                .nodes()
                .iter()
                .any(|n| n.name().value() != "output")
        {
            return Err(Error::Configuration);
        }
        Ok(result)
    }

    pub fn additional_outputs(&self) -> Option<&str> {
        self.additional.then_some(&self.declarations)
    }

    /// Recursion is bounded by the captured tree's maximum include depth.
    /// Tree collection has already rejected duplicate paths and cycles.
    fn collect(&mut self, graph: &Tree, path: &Path) -> Checked<usize> {
        let Some(image) = graph.members().get(path).ok_or(Error::Configuration)? else {
            return Ok(0);
        };
        let raw = std::str::from_utf8(&image.data).map_err(|_| Error::Configuration)?;
        let doc = if path == Path::new(CONFIG) {
            document::check_root(raw)?
        } else {
            document::parse(raw)?
        };
        let mut count = 0;
        for node in doc.nodes() {
            match node.name().value() {
                "output" => {
                    let span = node.span();
                    let text = raw
                        .get(span.offset()..span.offset() + span.len())
                        .ok_or(Error::Configuration)?;
                    if self.declarations.len().saturating_add(text.len() + 1) > MAX_BYTES {
                        return Err(Error::Configuration);
                    }
                    self.declarations.push_str(text);
                    self.declarations.push('\n');
                    self.additional |=
                        path != Path::new(CONFIG) && path != Path::new("monitor.kdl");
                    count += 1;
                }
                "include" => {
                    let (target, _) =
                        includes::reference(path, node).map_err(|_| Error::Configuration)?;
                    if target != Path::new(DISPLAY_FILE) {
                        count += self.collect(graph, &target)?;
                    }
                }
                _ => {}
            }
        }
        Ok(count)
    }

    /// With no plan, expose inherited policy for the form. With a plan,
    /// append exact node spans only for changed outputs. Never persist or
    /// duplicate an unrelated connector merely because it was plugged in.
    pub fn seed(&self, source: &str, outputs: &Outputs, plan: Option<&Plan>) -> Checked<String> {
        let mut text = source.to_owned();
        if self.declarations.is_empty() {
            return Ok(text);
        }
        let original = Rules::parse(source)?;
        let mut outputs = outputs.values().collect::<Vec<_>>();
        outputs.sort_by(|a, b| a.name.cmp(&b.name));
        let mut fallback = None;
        for out in &outputs {
            if out.current_mode.is_none()
                || plan.is_some_and(|p| p.before.get(&out.name) == p.after.get(&out.name))
                || original.matching(out, &outputs)?.is_some()
            {
                continue;
            }
            if fallback.is_none() {
                fallback = Some(Rules::parse(&self.declarations)?);
            }
            let Some(node) = fallback
                .as_ref()
                .ok_or(Error::Configuration)?
                .matching(out, &outputs)?
            else {
                continue;
            };
            let span = node.span();
            let rule = self
                .declarations
                .get(span.offset()..span.offset() + span.len())
                .ok_or(Error::Configuration)?;
            if text.len().saturating_add(rule.len() + 2) > MAX_BYTES {
                return Err(Error::Configuration);
            }
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(rule);
            text.push('\n');
        }
        Ok(text)
    }
}
