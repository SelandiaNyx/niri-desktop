//! Display the generated GRUB menu. Resolve literal selectors by complete
//! ID, exact label or zero-based position at each level. No kernel name
//! guesses, shell execution, config regeneration or environment writes.

use super::{InstalledKernelEntry, config_parse::parse_grub_var};
use crate::{deep_kernel::is_bidi_or_control, fs_safe::read_string_bounded_strict};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrubSelection {
    Menu,
    Saved,
    OneShot,
    Unknown,
}

pub(super) struct Menu {
    pub entries: Vec<InstalledKernelEntry>,
    pub selector: Option<String>,
    pub selection: GrubSelection,
}

#[derive(Default)]
struct Env {
    saved: Option<String>,
    next: Option<String>,
}

fn env(raw: &str) -> Option<Env> {
    if !raw.starts_with("# GRUB Environment Block\n") || raw.len() != 1024 {
        return None;
    }
    let mut result = Env::default();
    for line in raw.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if line.ends_with('\\') || line.chars().any(is_bidi_or_control) {
            return None;
        }
        let (key, val) = line.split_once('=')?;
        match key {
            "next_entry" if result.next.is_none() => result.next = Some(val.to_owned()),
            "saved_entry" if result.saved.is_none() => result.saved = Some(val.to_owned()),
            "prev_saved_entry" if val.is_empty() => {}
            "saved_entry" | "next_entry" | "prev_saved_entry" | "default" | "env_block" => {
                return None;
            }
            _ => {}
        }
    }
    Some(result)
}

/// Only tokenize menu declarations. Do not expand variables or evaluate
/// commands. Preserve escapes and localized labels containing spaces.
fn words(line: &str) -> Option<Vec<String>> {
    if line.len() > 4096 || line.chars().any(|c| c != '\t' && is_bidi_or_control(c)) {
        return None;
    }
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (None | Some('"'), '\\') => current.push(chars.next()?),
            (None, ' ' | '\t') => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Some(tokens)
}

#[derive(Clone)]
struct Level {
    index: usize,
    title: String,
    id: Option<String>,
}
impl Level {
    fn parse(line: &str, index: usize) -> Option<Self> {
        let tokens = words(line)?;
        if tokens.len() < 3 || tokens.last()?.as_str() != "{" {
            return None;
        }
        let title = tokens[1].clone();
        if title.is_empty() || title.len() > 512 || title.contains(['$', '\x60']) {
            return None;
        }
        let mut id = None;
        let mut more = tokens[2..tokens.len() - 1].iter();
        while let Some(key) = more.next() {
            let value = match key.as_str() {
                "--id" | "$menuentry_id_option" | "${menuentry_id_option}" => more.next()?.as_str(),
                "--class" | "--users" | "--hotkey" => {
                    more.next()?;
                    continue;
                }
                "--unrestricted" => continue,
                _ => key.strip_prefix("--id=")?,
            };
            if id.is_some()
                || value.is_empty()
                || value.len() > 256
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:-+".contains(&b))
            {
                return None;
            }
            id = Some(value.to_owned());
        }
        Some(Self { index, title, id })
    }
    fn matches(&self, component: &str) -> bool {
        self.index.to_string() == component
            || self.title == component
            || self.id.as_deref() == Some(component)
    }
}

struct Row {
    levels: Vec<Level>,
    path: PathBuf,
}
impl Row {
    fn matches(&self, value: &str) -> bool {
        let parts = value.split('>');
        parts.clone().count() == self.levels.len()
            && self
                .levels
                .iter()
                .zip(parts)
                .all(|(level, key)| level.matches(key))
    }
    fn display(self, chosen: bool) -> InstalledKernelEntry {
        let id = self
            .levels
            .iter()
            .map(|v| v.id.clone().unwrap_or_else(|| v.index.to_string()))
            .collect::<Vec<_>>()
            .join(">");
        let display_name = self
            .levels
            .into_iter()
            .map(|level| level.title)
            .collect::<Vec<_>>()
            .join(" › ");
        InstalledKernelEntry {
            id,
            display_name,
            vmlinuz_path: self.path,
            is_running: false,
            is_default: chosen,
        }
    }
}

/// Recognize the standard 00_header guards only. Resolving a literal
/// inside an arbitrary branch would assume which condition was taken.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Guard {
    #[default]
    Other,
    Environment,
    Alternate,
    Once,
    Fallback,
}

impl Guard {
    fn parse(line: &str) -> Self {
        let line = line.replace("] ; then", "]; then");
        match line.as_str() {
            "if [ -s $prefix/grubenv ]; then" => Self::Environment,
            "if [ \"${env_block}\" ]; then" => Self::Alternate,
            "if [ \"${next_entry}\" ]; then" | "if [ \"$next_entry\" ]; then" => Self::Once,
            _ => Self::Other,
        }
    }
}

#[derive(Default)]
struct Parser {
    rows: Vec<Row>,
    menus: Vec<Level>,
    indexes: Vec<usize>,
    active: Option<Row>,
    function: bool,
    literal: Option<String>,
    saved: bool,
    once: bool,
    loaded: bool,
    conditional: usize,
    outer: Guard,
    no_custom_file: bool,
    uncertain: bool,
}

fn linux_path(value: &str) -> Option<PathBuf> {
    let value = value.trim_matches(['\'', '"']);
    if !value.starts_with('/')
        || value.len() > 512
        || value.contains(['$', '\\', '\x60'])
        || value.chars().any(is_bidi_or_control)
        || value[1..]
            .split('/')
            .any(|component| matches!(component, "" | "." | ".."))
    {
        return None;
    }
    Some(PathBuf::from(value))
}

impl Parser {
    fn consume(&mut self, line: &str) -> Option<()> {
        let keyword = line.split_ascii_whitespace().next()?;
        if keyword == "}" {
            if self.function {
                self.function = false;
            } else if let Some(row) = self.active.take() {
                self.rows.push(row);
            } else {
                self.menus.pop()?;
                self.indexes.pop()?;
            }
            return Some(());
        }
        if self.function {
            return Some(());
        }
        if let Some(row) = self.active.as_mut() {
            // Discard all boot arguments including possible secrets.
            if matches!(keyword, "linux" | "linuxefi" | "linux16") {
                let next = line.split_ascii_whitespace().nth(1).and_then(linux_path);
                if !row.path.as_os_str().is_empty() {
                    self.uncertain = true;
                }
                row.path = next.unwrap_or_default();
            } else if matches!(keyword, "menuentry" | "submenu") {
                return None;
            }
            return Some(());
        }
        match keyword {
            "function" => self.function = true,
            "if" | "for" | "while" => {
                if self.conditional == 0 {
                    self.outer = Guard::parse(line);
                }
                self.conditional = self.conditional.checked_add(1)?;
            }
            "else" | "elif" if self.conditional == 1 => {
                self.outer = if keyword == "else" && self.outer == Guard::Once && self.once {
                    Guard::Fallback
                } else {
                    Guard::Other
                };
            }
            "fi" | "done" => self.conditional = self.conditional.checked_sub(1)?,
            "menuentry" | "submenu" => {
                if self.conditional > 0 {
                    self.uncertain = true;
                }
                self.declaration(keyword, line)?;
            }
            "set"
                if line
                    .split_ascii_whitespace()
                    .nth(1)
                    .is_some_and(|s| s.starts_with("default=")) =>
            {
                let value = parse_grub_var(line.strip_prefix("set")?.trim(), "default")?;
                self.selector(value);
            }
            "load_env"
                if line == "load_env"
                    && !self.loaded
                    && (self.conditional == 0
                        || self.conditional == 1 && self.outer == Guard::Environment) =>
            {
                self.loaded = true
            }
            // New headers optionally read an alternate environment block.
            // A non-empty block reference in grubenv already fails parsing.
            "load_env"
                if line == r#"load_env -f "${env_block}""#
                    && self.loaded
                    && self.conditional == 1
                    && self.outer == Guard::Alternate => {}
            // Standard 41_custom is inert only with a proven missing
            // sibling file. Do not open or evaluate any sourced file.
            "source"
                if self.no_custom_file
                    && matches!(
                        line,
                        "source ${config_directory}/custom.cfg" | "source $prefix/custom.cfg"
                    ) => {}
            "source" | "load_env" | "configfile" | "blscfg" | "eval" => self.uncertain = true,
            "unset" if line == "unset default" => self.uncertain = true,
            "set"
                if line.starts_with("set env_block=")
                    && !(self.conditional == 1 && self.outer == Guard::Alternate) =>
            {
                self.uncertain = true
            }
            _ if line.contains("default=") => self.uncertain = true,
            _ => {}
        }
        Some(())
    }

    fn declaration(&mut self, key: &str, line: &str) -> Option<()> {
        if self.menus.len() >= 8 || self.rows.len() >= 256 {
            return None;
        }
        let index = self.indexes.last_mut()?;
        let level = Level::parse(line, *index)?;
        *index += 1;
        if key == "submenu" {
            self.menus.push(level);
            self.indexes.push(0);
        } else {
            let mut levels = self.menus.clone();
            levels.push(level);
            self.active = Some(Row {
                levels,
                path: PathBuf::new(),
            });
        }
        Some(())
    }

    fn selector(&mut self, value: String) {
        let next = matches!(value.as_str(), "${next_entry}" | "$next_entry");
        let valid = match (self.conditional, self.outer, next) {
            (0, _, false) => !self.once,
            (1, Guard::Once, true) => self.loaded,
            (1, Guard::Fallback, false) => self.once,
            _ => false,
        };
        if !valid {
            self.uncertain = true;
            return;
        }
        match value.as_str() {
            "${next_entry}" | "$next_entry" if !self.once => self.once = true,
            "${saved_entry}" | "$saved_entry" if self.literal.is_none() && !self.saved => {
                self.saved = true
            }
            _ if self.literal.is_none()
                && !self.saved
                && !value.contains(['$', '\x60', ';', '\\']) =>
            {
                self.literal = Some(value)
            }
            _ => self.uncertain = true,
        }
    }

    fn chosen(&self, env: Option<Env>) -> Option<(GrubSelection, String, usize)> {
        if self.uncertain
            || !self.menus.is_empty()
            || self.active.is_some()
            || self.function
            || self.conditional != 0
        {
            return None;
        }
        let env = if self.loaded || self.saved || self.once {
            env?
        } else {
            Env::default()
        };
        let (kind, selector) = if let Some(once) = env.next.filter(|v| !v.is_empty()) {
            if !self.once || !self.loaded {
                return None;
            }
            (GrubSelection::OneShot, once)
        } else if self.saved && self.loaded {
            (GrubSelection::Saved, env.saved?)
        } else {
            (GrubSelection::Menu, self.literal.clone()?)
        };
        if selector.is_empty() || selector.len() > 512 || selector.chars().any(is_bidi_or_control) {
            return None;
        }
        let mut found = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.matches(&selector));
        let (index, _) = found.next()?;
        if found.next().is_some() {
            return None;
        }
        Some((kind, selector, index))
    }
}

#[cfg(test)]
fn parse(text: &str, env: Option<Env>) -> Menu {
    parse_in(text, env, false)
}

fn parse_in(text: &str, env: Option<Env>, no_custom_file: bool) -> Menu {
    let mut parser = Parser {
        no_custom_file,
        indexes: vec![0],
        ..Parser::default()
    };
    for line in text.lines() {
        let trimmed = line.trim_matches([' ', '\t']);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if parser.consume(trimmed).is_none() {
            parser.uncertain = true;
            break;
        }
    }
    let selected = parser.chosen(env);
    let entries = parser
        .rows
        .into_iter()
        .enumerate()
        .map(|(index, row)| row.display(selected.as_ref().is_some_and(|s| s.2 == index)))
        .collect();
    let selection = selected
        .as_ref()
        .map_or(GrubSelection::Unknown, |item| item.0);
    Menu {
        entries,
        selector: selected.map(|item| item.1),
        selection,
    }
}

pub(super) fn read(boot: &Path) -> Option<Menu> {
    let directory = boot.join("grub");
    if !boot.symlink_metadata().is_ok_and(|m| m.is_dir())
        || !directory.symlink_metadata().is_ok_and(|m| m.is_dir())
    {
        return None;
    }
    let raw =
        read_string_bounded_strict(&directory.join("grub.cfg"), 4 * 1024 * 1024, true).ok()?;
    let variables = match read_string_bounded_strict(&directory.join("grubenv"), 1024, true) {
        Ok(data) => env(&data),
        Err(e) if e.kind() == ErrorKind::NotFound => Some(Env::default()),
        Err(_) => None,
    };
    let no_custom_file = matches!(directory.join("custom.cfg").symlink_metadata(),Err(error) if error.kind()==ErrorKind::NotFound);
    Some(parse_in(&raw, variables, no_custom_file))
}

#[cfg(test)]
#[path = "grub_tests.rs"]
mod tests;
