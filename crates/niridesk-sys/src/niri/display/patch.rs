//! Source-span patcher for conf/display-settings.kdl. Update only the
//! requested controls, keep comments and unrelated nodes byte for byte,
//! and never claim a modeline or custom-mode while editing another field.

use kdl::{KdlEntry, KdlNode};
use std::ops::Range;

use super::document::{MAX_BYTES, Rules};
use super::model::{Checked, DisplayError as Error, DisplayTarget, RefreshPolicy};
use super::plan::Plan;
use crate::niri::kdl_snapshot::escape_kdl_value;
use crate::niri::{DisplayOutputConfig, NiriOutput, render_display_settings_kdl};

struct Patch {
    range: Range<usize>,
    replacement: String,
}

fn entry_range(entry: &KdlEntry) -> Range<usize> {
    let span = entry.span();
    span.offset()..span.offset() + span.len()
}

fn node_range(node: &KdlNode) -> Range<usize> {
    let span = node.span();
    span.offset()..span.offset() + span.len()
}

fn quoted(s: &str) -> String {
    format!("\"{}\"", escape_kdl_value(s))
}

fn mode(output: &NiriOutput, target: DisplayTarget) -> Checked<String> {
    let m = output.modes.get(target.mode_index).ok_or(Error::Invalid)?;
    Ok(format!("{}x{}@{:.3}", m.width, m.height, m.refresh_hz()))
}

fn render(output: &NiriOutput, selector: &str, target: DisplayTarget) -> Checked<String> {
    let entry = DisplayOutputConfig {
        name: output.name.clone(),
        match_selector: Some(selector.into()),
        enabled: true,
        mode: if output.is_custom_mode {
            None
        } else {
            Some(mode(output, target)?)
        },
        scale: target.scale,
        transform: target.transform.kdl().into(),
        position: Some(target.position),
        vrr_enabled: target.refresh != RefreshPolicy::Off,
        vrr_on_demand: target.refresh == RefreshPolicy::OnDemand,
        identity_mode: target.identity,
    };
    let rendered = render_display_settings_kdl(&[entry]);
    let (_, body) = rendered.split_once('\n').ok_or(Error::Configuration)?;
    Ok(body.into())
}

struct Block<'a> {
    source: &'a str,
    node: &'a KdlNode,
    patches: Vec<Patch>,
    extra: Vec<String>,
}

impl Block<'_> {
    fn field(&self, key: &str) -> Checked<Option<&KdlNode>> {
        let children = self.node.children().ok_or(Error::Unsupported)?;
        let mut nodes = children.nodes().iter().filter(|n| n.name().value() == key);
        let first = nodes.next();
        if nodes.next().is_some() {
            return Err(Error::Conflict);
        }
        Ok(first)
    }

    fn scalar(&mut self, key: &str, value: String) -> Checked<()> {
        if let Some(node) = self.field(key)? {
            let range = entry_range(node.get(0).ok_or(Error::Configuration)?);
            self.patches.push(Patch {
                range,
                replacement: value,
            });
        } else {
            self.extra.push(format!("{key} {value}"));
        }
        Ok(())
    }

    fn position(&mut self, (x, y): (i32, i32)) -> Checked<()> {
        if let Some(node) = self.field("position")? {
            let pairs = [("x", x), ("y", y)].map(|(key, num)| {
                let range = entry_range(node.get(key).ok_or(Error::Configuration)?);
                Ok(Patch {
                    range,
                    replacement: format!("{key}={num}"),
                })
            });
            for patch in pairs {
                self.patches.push(patch?);
            }
        } else {
            self.extra.push(format!("position x={x} y={y}"));
        }
        Ok(())
    }

    fn refresh(&mut self, policy: RefreshPolicy) -> Checked<()> {
        const KEY: &str = "variable-refresh-rate";
        let on_demand = policy == RefreshPolicy::OnDemand;
        if let Some(node) = self.field(KEY)? {
            if policy == RefreshPolicy::Off {
                let mut range = node_range(node);
                let original = self.source.get(range.clone()).ok_or(Error::Configuration)?;
                if original.contains("/*") || original.contains("/-") || node.children().is_some() {
                    return Err(Error::Conflict);
                }
                if self.source.as_bytes().get(range.end) == Some(&b';') {
                    range.end += 1;
                }
                self.patches.push(Patch {
                    range,
                    replacement: String::new(),
                });
            } else if let Some(value) = node.get("on-demand") {
                let range = entry_range(value);
                self.patches.push(Patch {
                    range,
                    replacement: format!("on-demand={on_demand}"),
                });
            } else if on_demand {
                let offset = node_range(node).end;
                self.patches.push(Patch {
                    range: offset..offset,
                    replacement: " on-demand=true".into(),
                });
            }
        } else if policy != RefreshPolicy::Off {
            self.extra.push(if on_demand {
                format!("{KEY} on-demand=true")
            } else {
                KEY.into()
            });
        }
        Ok(())
    }

    fn edit(
        mut self,
        out: &NiriOutput,
        selector: &str,
        from: DisplayTarget,
        to: DisplayTarget,
    ) -> Checked<Vec<Patch>> {
        if self.field("off")?.is_some() {
            return Err(Error::Changed);
        }
        let id = self.node.get(0).ok_or(Error::Configuration)?;
        if !id
            .value()
            .as_string()
            .is_some_and(|id| id.eq_ignore_ascii_case(selector))
        {
            self.patches.push(Patch {
                range: entry_range(id),
                replacement: quoted(selector),
            });
        }
        if from.mode_index != to.mode_index {
            if self.field("custom-mode")?.is_some() || self.field("modeline")?.is_some() {
                return Err(Error::Unsupported);
            }
            self.scalar("mode", quoted(&mode(out, to)?))?;
        }
        if from.scale != to.scale {
            self.scalar("scale", to.scale.to_string())?;
        }
        if from.transform != to.transform {
            self.scalar("transform", quoted(to.transform.kdl()))?;
        }
        if from.position != to.position {
            self.position(to.position)?;
        }
        if from.refresh != to.refresh {
            self.refresh(to.refresh)?;
        }
        if !self.extra.is_empty() {
            // KDL children are terminated by a newline or semicolon. Insert
            // before the close brace without swallowing a trailing comment.
            let at = node_range(self.node)
                .end
                .checked_sub(1)
                .ok_or(Error::Configuration)?;
            if self.source.as_bytes().get(at) != Some(&b'}') {
                return Err(Error::Configuration);
            }
            let eol = if self.source.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let prefix = if self.source[..at].ends_with('\n') {
                ""
            } else {
                eol
            };
            self.patches.push(Patch {
                range: at..at,
                replacement: format!(
                    "{prefix}    {}{eol}",
                    self.extra.join(&format!("{eol}    "))
                ),
            });
        }
        Ok(self.patches)
    }
}

pub(super) fn merge(source: &str, plan: &Plan) -> Checked<String> {
    let rules = Rules::parse(source)?;
    let mut patches = Vec::new();
    let mut additions = String::new();
    let peers: Vec<_> = plan.outputs.values().collect();
    let mut keys = plan.after.keys().collect::<Vec<_>>();
    keys.sort_unstable();
    for name in keys {
        let output = plan.outputs.get(name).ok_or(Error::Changed)?;
        let from = *plan.before.get(name).ok_or(Error::Changed)?;
        let to = *plan.after.get(name).ok_or(Error::Changed)?;
        if to == from {
            continue;
        }
        let selector = output.resolve_kdl_selector(&peers, to.identity).selector;
        if let Some(node) = rules.matching(output, &peers)? {
            let block = Block {
                source,
                node,
                patches: Vec::new(),
                extra: Vec::new(),
            };
            patches.extend(block.edit(output, &selector, from, to)?);
        } else {
            additions.push_str(&render(output, &selector, to)?);
        }
    }
    // Each span refers to the original file. Work backwards so earlier
    // offsets stay valid across variable-width UTF-8 and CRLF edits.
    patches.sort_by_key(|p| p.range.start);
    let mut limit = source.len();
    let mut text = source.to_owned();
    for patch in patches.into_iter().rev() {
        if patch.range.end > limit || source.get(patch.range.clone()).is_none() {
            return Err(Error::Conflict);
        }
        limit = patch.range.start;
        text.replace_range(patch.range, &patch.replacement);
    }
    if !additions.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        if text.is_empty() {
            text.push_str("// NiriDesk Studio · per-output settings\n");
        }
        if text.contains("\r\n") {
            text.push_str(&additions.replace('\n', "\r\n"));
        } else {
            text.push_str(&additions);
        }
    }
    if text.len() > MAX_BYTES {
        return Err(Error::Configuration);
    }
    let merged = Rules::parse(&text)?;
    for name in plan.after.keys() {
        let output = plan.outputs.get(name).ok_or(Error::Changed)?;
        merged.matching(output, &peers)?;
    }
    Ok(text)
}
