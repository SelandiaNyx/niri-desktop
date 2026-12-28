//! Preserve a first-match output's other properties. A new declaration in
//! display-settings.kdl masks the whole matching monitor.kdl or inline rule,
//! including modelines, colour settings and per-output layouts. Use a private
//! copy as the starting point only for touched, previously unmanaged outputs.
//! The fallback file is never an edit or restore target.

use std::fs::File;

use super::document::{self, MAX_BYTES, Rules};
use super::model::{Checked, DisplayError as Error};
use super::plan::{Outputs, Plan};
use crate::managed_file::{Image, anchored};

const MANUAL: &str = "monitor.kdl";

pub(super) struct Fallback {
    referenced: bool,
    pub manual: Option<Image>,
    declarations: String,
}

fn read(root: &File) -> Checked<Option<Image>> {
    Image::read(&anchored(root).join(MANUAL), MAX_BYTES).map_err(|_| Error::Storage)
}

impl Fallback {
    pub fn load(root: &File, config: &str) -> Checked<Self> {
        let doc = document::check_root(config)?;
        let mut declarations = String::new();
        let mut referenced = false;
        let mut manual = None;
        for node in doc.nodes() {
            match node.name().value() {
                "output" => {
                    let span = node.span();
                    declarations.push_str(
                        config
                            .get(span.offset()..span.offset() + span.len())
                            .ok_or(Error::Configuration)?,
                    );
                    declarations.push('\n');
                }
                "include" if node.get(0).and_then(|e| e.value().as_string()) == Some(MANUAL) => {
                    if referenced {
                        return Err(Error::Conflict);
                    }
                    referenced = true;
                    manual = read(root)?;
                    if let Some(image) = &manual {
                        declarations.push_str(&image.text);
                        declarations.push('\n');
                    }
                }
                _ => {}
            }
        }
        Ok(Self {
            referenced,
            manual,
            declarations,
        })
    }

    pub fn unchanged(&self, root: &File) -> Checked<bool> {
        if !self.referenced {
            return Ok(true);
        }
        Ok(read(root)? == self.manual)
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
