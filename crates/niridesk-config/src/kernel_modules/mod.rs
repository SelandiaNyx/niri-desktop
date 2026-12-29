//! Pure syntax and one-row edits for the two NiriDesk kernel-module drop-ins.
//!
//! systemd reads module names literally, while kmod treats its configuration
//! as a command language. Only a single bare name or a single blacklist rule
//! is accepted here. No path, command, procfs access or module insertion.
//! The transaction manager alone authorizes deletion when undoing creation.

mod guard;
mod names;
#[cfg(test)]
mod tests;

pub use guard::{
    LiveModules, MAX_PARSED_MODULES, MAX_PROC_MODULES_BYTES, validate_live, validate_peer,
};
pub use names::{
    CRITICAL_PROTECTED_MODULES, MAX_MODULE_NAME_LEN, is_critical, same_module, validate_name,
};
use std::collections::HashSet;

pub const MAX_DROPIN_BYTES: usize = 64 * 1024;
pub const MAX_CONFIGURED_MODULES: usize = 256;
pub const MODULES_LOAD_STUDIO_PATH: &str = "/etc/modules-load.d/99-niridesk-studio.conf";
pub const MODPROBE_BLACKLIST_STUDIO_PATH: &str = "/etc/modprobe.d/99-niridesk-blacklist.conf";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModulePolicy {
    Load,
    Blacklist,
}

impl ModulePolicy {
    pub fn path(self) -> &'static str {
        match self {
            Self::Load => MODULES_LOAD_STUDIO_PATH,
            Self::Blacklist => MODPROBE_BLACKLIST_STUDIO_PATH,
        }
    }

    pub fn validate(self, name: &str) -> Result<(), String> {
        validate_name(name)?;
        if self == Self::Blacklist && is_critical(name) {
            return Err("refusing to blacklist an essential kernel module".into());
        }
        Ok(())
    }

    /// Do not strip an arbitrary comment suffix. systemd's apply_file()
    /// checks only the first non-space character. kmod tokenizes on tabs
    /// and spaces, so "blacklist foo#bar" does not blacklist "foo".
    fn parse_line(self, raw: &str) -> Result<Option<&str>, String> {
        let body = raw.strip_suffix('\n').unwrap_or(raw);
        let line = body.strip_suffix('\r').unwrap_or(body);
        if (line != body && body == raw)
            || line.chars().any(|c| {
                (c.is_control() && c != '\t')
                    || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
            })
        {
            return Err("invalid control character".into());
        }
        // kmod joins physical lines even inside comments. An appended rule
        // after a dangling backslash could become part of a previous line.
        let trimmed = line.trim_matches([' ', '\t']);
        if trimmed.ends_with('\\') {
            return Err("continued lines are unsupported".into());
        }
        if trimmed.is_empty() || line.starts_with('#') {
            return Ok(None);
        }
        let name = match self {
            Self::Load if trimmed.starts_with(['#', ';']) => return Ok(None),
            Self::Load => trimmed,
            Self::Blacklist => {
                // freadline_wrapped() keeps CR bytes. A CR immediately
                // after the name would silently change the target.
                if line != body {
                    return Err("blacklist rules require LF line endings".into());
                }
                let mut fields = trimmed.split([' ', '\t']).filter(|s| !s.is_empty());
                if fields.next() != Some("blacklist") {
                    return Err("expected only a blacklist directive".into());
                }
                let name = fields.next().ok_or("missing module name")?;
                if fields.next().is_some_and(|word| !word.starts_with('#')) {
                    return Err("unexpected blacklist argument".into());
                }
                name
            }
        };
        self.validate(name)?;
        Ok(Some(name))
    }

    /// Losing even one entry during a read would make the next edit unsafe.
    /// Reject ambiguous or unsupported files instead of presenting a subset.
    pub fn entries(self, text: &str) -> Result<Vec<String>, String> {
        if text.len() > MAX_DROPIN_BYTES {
            return Err("kernel module file exceeds the size limit".into());
        }
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for (i, line) in text.split_inclusive('\n').enumerate() {
            let Some(name) = self
                .parse_line(line)
                .map_err(|e| format!("line {}: {e}", i + 1))?
            else {
                continue;
            };
            if !seen.insert(names::key(name)) {
                return Err(format!("duplicate module on line {}", i + 1));
            }
            if seen.len() > MAX_CONFIGURED_MODULES {
                return Err("too many configured kernel modules".into());
            }
            entries.push(name.to_owned());
        }
        Ok(entries)
    }

    /// Edit just the selected module, retaining the order, exact spelling,
    /// unrelated comments and blank lines. An inline kmod comment survives
    /// deletion as a separate comment. Undo uses the original snapshot.
    pub fn patch(self, current: &str, name: &str, add: bool) -> Result<String, String> {
        self.validate(name)?;
        let names = self.entries(current)?;
        if names.iter().any(|entry| same_module(entry, name)) == add {
            return Err("module entry already in the requested state".into());
        }
        let mut proposed = String::with_capacity(current.len() + 96);
        if add {
            let newline = if self == Self::Load && current.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let terminated = current.is_empty() || current.ends_with('\n');
            proposed.push_str(current);
            if !terminated {
                proposed.push_str(newline);
            }
            if self == Self::Blacklist {
                proposed.push_str("blacklist ");
            }
            proposed.push_str(name);
            if terminated {
                proposed.push_str(newline);
            }
        } else {
            for line in current.split_inclusive('\n') {
                if self
                    .parse_line(line)?
                    .is_some_and(|entry| same_module(entry, name))
                {
                    if let Some(start) = line.find('#') {
                        proposed.push_str(&line[start..]);
                    }
                } else {
                    proposed.push_str(line);
                }
            }
        }
        self.entries(&proposed)?;
        Ok(proposed)
    }

    fn validate_change(self, before: Option<&str>, after: Option<&str>) -> Result<(), String> {
        // Both directions are checked. In particular, accepting shell syntax
        // in a previous version would put an executable payload in undo.
        if before.is_none() && after.is_none() {
            return Err("no module configuration to change".into());
        }
        for text in before.into_iter().chain(after) {
            self.entries(text)?;
        }
        Ok(())
    }
}

pub fn validate_load(before: Option<&str>, after: Option<&str>) -> Result<(), String> {
    ModulePolicy::Load.validate_change(before, after)
}

pub fn validate_blacklist(before: Option<&str>, after: Option<&str>) -> Result<(), String> {
    ModulePolicy::Blacklist.validate_change(before, after)
}
