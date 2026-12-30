//! Bounded, read-only shortcut inventory shared by Studio search and the
//! shortcut editor. Only walk active top-level binds and recent-windows in
//! include order. The snapshot owns all bytes. No path from the AST is
//! opened here and no executable, argument, or shell text enters this index.

use super::{
    NiriError, NiriKeybind,
    includes::{self, Tree},
    shortcuts::{indexable_chord, sanitize_overlay_title},
};
use kdl::KdlNode;
use std::{io, path::Path};

const LIMIT: usize = 2048;

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

pub fn parse_niri_keybinds(root_config: impl AsRef<Path>) -> Result<Vec<NiriKeybind>, NiriError> {
    let tree = Tree::for_snapshot(root_config.as_ref())?;
    let catalog = Catalog::read(&tree)?;
    tree.verify(None)?;
    Ok(catalog.entries)
}

/// This is a declaration list. Include shadows are retained so the editor
/// can protect even a handwritten binding hidden by a later override.
pub(super) struct Catalog {
    pub entries: Vec<NiriKeybind>,
    pub primary: Option<String>,
    pub nested: Option<String>,
    pub at_capacity: bool,
    recent: bool,
    explicit_recent: bool,
}

impl Catalog {
    pub fn read(tree: &Tree) -> io::Result<Self> {
        let mut index = Self::empty();
        index.visit(tree, Path::new("config.kdl"))?;
        // Inactive MRU declarations still consume the parser's budget.
        // Publishing a new key at the limit would break our own readback.
        index.at_capacity = index.entries.len() == LIMIT;
        if !index.recent {
            index.entries.retain(|row| row.category != "recent-windows");
        }
        Ok(index)
    }

    pub fn default_recent(&self) -> bool {
        self.recent && !self.explicit_recent
    }

    fn empty() -> Self {
        Self {
            entries: Vec::new(),
            primary: None,
            nested: None,
            at_capacity: false,
            recent: true,
            explicit_recent: false,
        }
    }

    fn visit(&mut self, tree: &Tree, path: &Path) -> io::Result<()> {
        let Some(image) = tree.members().get(path).ok_or_else(invalid)? else {
            return Ok(());
        };
        let text = std::str::from_utf8(&image.data).map_err(|_| invalid())?;
        self.inspect(text, path, Some(tree))
    }

    fn inspect(&mut self, text: &str, path: &Path, tree: Option<&Tree>) -> io::Result<()> {
        let doc = includes::parse(text)?;
        let mut lines = Lines::new(text);
        // Tree has already rejected duplicate paths, cycles and deep graphs.
        // The second pass follows the original order so mod-key overrides
        // and recent-windows on/off directives behave like Niri's decoder.
        for node in doc.nodes() {
            match node.name().value() {
                "include" => {
                    let name = node
                        .get(0)
                        .and_then(|e| e.value().as_string())
                        .ok_or_else(invalid)?;
                    let rel = path
                        .parent()
                        .ok_or_else(invalid)?
                        .join(includes::relative(name)?);
                    self.visit(tree.ok_or_else(invalid)?, &rel)?;
                }
                "binds" => self.add(&mut lines, path, node, category(path))?,
                "recent-windows" => {
                    let mut off = false;
                    for child in children(node) {
                        match child.name().value() {
                            "off" => off = true,
                            "on" => self.recent = true,
                            "binds" => {
                                self.explicit_recent = true;
                                self.add(&mut lines, path, child, "recent-windows")?
                            }
                            _ => {}
                        }
                    }
                    self.recent &= !off;
                }
                "input" => {
                    for setting in children(node) {
                        let slot = match setting.name().value() {
                            "mod-key" => &mut self.primary,
                            "mod-key-nested" => &mut self.nested,
                            _ => continue,
                        };
                        let value = setting
                            .get(0)
                            .and_then(|e| e.value().as_string())
                            .filter(|value| value.len() <= 64)
                            .ok_or_else(invalid)?;
                        *slot = Some(value.to_owned());
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn add(
        &mut self,
        lines: &mut Lines<'_>,
        path: &Path,
        group: &KdlNode,
        category: &str,
    ) -> io::Result<()> {
        for key in children(group) {
            if self.entries.len() >= LIMIT {
                return Err(invalid());
            }
            let raw = key.name().value();
            if !indexable_chord(raw) {
                return Err(invalid());
            }
            let title = key
                .get("hotkey-overlay-title")
                .and_then(|e| e.value().as_string())
                .map(sanitize_overlay_title)
                .filter(|value| !value.is_empty());
            let boolean = |name: &str| key.get(name).and_then(|e| e.value().as_bool());
            let action = children(key).first().map_or("shortcut", action_tag);
            self.entries.push(NiriKeybind {
                chord: raw.to_owned(),
                title,
                action: action.to_owned(),
                category: category.to_owned(),
                allow_when_locked: boolean("allow-when-locked").unwrap_or(false),
                repeat: boolean("repeat"),
                cooldown_ms: key
                    .get("cooldown-ms")
                    .and_then(|e| e.value().as_i64())
                    .and_then(|n| n.try_into().ok()),
                source_file: path.to_owned(),
                line: lines.at(key.span().offset()),
            });
        }
        Ok(())
    }
}

fn children(node: &KdlNode) -> &[KdlNode] {
    node.children().map_or(&[], |doc| doc.nodes())
}

fn category(path: &Path) -> &'static str {
    match path.to_str() {
        Some("conf/binds/apps.kdl") => "apps",
        Some("conf/binds/windows.kdl") => "windows",
        Some("conf/binds/workspaces.kdl") => "workspaces",
        Some("conf/binds/media-system.kdl") => "media-system",
        Some("conf/custom-binds.kdl" | "conf/local.kdl") => "custom",
        _ => "binds",
    }
}

/// A typed action name is safe to search. Do not stringify the node:
/// spawn-sh often contains a complete shell script, and even ordinary
/// compositor actions can contain private workspace or output names.
fn action_tag(node: &KdlNode) -> &str {
    let tag = node.name().value();
    // Recognize only complete, fixed bundled desktop calls. Never copy a
    // matching suffix into the index or infer a title from arbitrary argv.
    // Extra arguments, shell chains and other scripts stay generic.
    if tag == "spawn-sh"
        && node.entries().len() == 1
        && let Some(action) = node
            .get(0)
            .and_then(|e| e.value().as_string())
            .and_then(|s| {
                s.strip_prefix(r#""${XDG_CONFIG_HOME:-$HOME/.config}/niri/scripts/desktop" "#)
            })
    {
        return match action {
            "launch terminal" => "desktop-launch-terminal",
            "launch files" => "desktop-launch-files",
            "launch browser" => "desktop-launch-browser",
            "launch editor" => "desktop-launch-editor",
            "launcher" => "desktop-launcher",
            "windows" => "desktop-windows",
            "commands" => "desktop-commands",
            "theme-toggle" => "desktop-theme-toggle",
            "night-light-toggle" => "desktop-night-light-toggle",
            "studio" => "desktop-studio",
            "ai" => "desktop-ai",
            "quick" => "desktop-quick",
            "notifications" => "desktop-notifications",
            "clipboard" => "desktop-clipboard",
            "clipboard-clear" => "desktop-clipboard-clear",
            "wallpaper" => "desktop-wallpaper",
            "shortcuts" => "desktop-shortcuts",
            "color-pick" => "desktop-color-pick",
            "ocr" => "desktop-ocr",
            "record" => "desktop-record",
            "perf-cycle" => "desktop-perf-cycle",
            "perf-toggle-auto" => "desktop-perf-toggle-auto",
            "reload" => "desktop-reload",
            "bar-toggle" => "desktop-bar-toggle",
            "dnd" => "desktop-dnd",
            "notifications-clear" => "desktop-notifications-clear",
            "idle-toggle" => "desktop-idle-toggle",
            "lock" => "desktop-lock",
            "power" => "desktop-power",
            "volume up" => "desktop-volume-up",
            "volume down" => "desktop-volume-down",
            "volume mute" => "desktop-volume-mute",
            "volume mic" => "desktop-volume-mic",
            "brightness up" => "desktop-brightness-up",
            "brightness down" => "desktop-brightness-down",
            "media play-pause" => "desktop-media-play-pause",
            "media next" => "desktop-media-next",
            "media previous" => "desktop-media-previous",
            "media stop" => "desktop-media-stop",
            "island" => "desktop-island",
            _ => "spawn-sh",
        };
    }
    if tag.len() <= 80
        && tag
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        tag
    } else {
        "shortcut"
    }
}

/// Nodes are visited in source order. Scan each source byte at most once
/// instead of rescanning up to half a MiB for every single key.
pub(super) struct Lines<'a> {
    source: &'a [u8],
    previous: usize,
    number: usize,
}

impl<'a> Lines<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Self {
            source: text.as_bytes(),
            previous: 0,
            number: 1,
        }
    }

    pub(super) fn at(&mut self, byte_offset: usize) -> usize {
        let at = byte_offset.min(self.source.len());
        if at < self.previous {
            self.previous = 0;
            self.number = 1;
        }
        self.number += self.source[self.previous..at]
            .iter()
            .filter(|&&b| b == b'\n')
            .count();
        self.previous = at;
        self.number
    }
}

#[cfg(test)]
pub(super) fn extract_binds_from_kdl(text: &str, path: &Path) -> io::Result<Vec<NiriKeybind>> {
    let mut index = Catalog::empty();
    index.inspect(text, path, None)?;
    Ok(index.entries)
}

pub fn search_keybinds<'a>(binds: &'a [NiriKeybind], query: &str) -> Vec<&'a NiriKeybind> {
    let query = query.trim().to_lowercase();
    binds
        .iter()
        .filter(|row| row.matches_filter(&query))
        .collect()
}

impl NiriKeybind {
    /// One bounded, structural token even for a record received from older
    /// code that used to put the entire action expression into this field.
    pub fn action_name(&self) -> &str {
        self.action
            .split_ascii_whitespace()
            .next()
            .filter(|token| {
                token.len() <= 80
                    && token
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            })
            .unwrap_or("shortcut")
    }

    pub fn matches_filter(&self, lower_query: &str) -> bool {
        lower_query.is_empty()
            || self.chord.to_lowercase().contains(lower_query)
            || self.category.to_lowercase().contains(lower_query)
            || self.action_name().contains(lower_query)
            || self
                .title
                .as_deref()
                .is_some_and(|t| t.to_lowercase().contains(lower_query))
    }
}
