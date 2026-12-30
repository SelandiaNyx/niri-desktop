//! Studio's custom shortcuts. Read the active include graph once per review,
//! edit exactly one generated line, then publish through ConfigDocument.
//! The public search index never retains executable arguments. Only the
//! explicit editor can inspect those arguments. Nothing runs a shortcut.

mod chord;
mod document;
#[cfg(test)]
mod field_tests;
mod review;
#[cfg(test)]
mod tests;
mod validate;

pub use review::{Change, Review};
pub(super) use validate::{indexable_chord, sanitize_overlay_title};
pub use validate::{split_command_args, validate_custom_keybind_chord};

pub const CUSTOM_BINDS_BEGIN_MARKER: &str = "// BEGIN NIRIDESK-CUSTOM-BINDS";
pub const CUSTOM_BINDS_END_MARKER: &str = "// END NIRIDESK-CUSTOM-BINDS";

const CUSTOM: &str = "conf/custom-binds.kdl";
const LEGACY: &str = "conf/local.kdl";
const MAX_COMMAND_RAW_BYTES: usize = 16 * 1024;
const MAX_COMMAND_ARGS: usize = 128;
const MAX_COMMAND_ARG_BYTES: usize = 4096;
const MAX_TITLE_CHARS: usize = 256;
const MAX_CHORD_LEN: usize = 128;
const MAX_CHORD_TOKEN_LEN: usize = 64;
const MAX_CHORD_TOKENS: usize = 12;

/// Do not derive Debug or Serialize. The argv is private to the editor and
/// explicit review. It must not escape through toasts, logs or search results.
#[derive(Clone, PartialEq, Eq)]
pub struct CustomKeybindEntry {
    pub chord: String,
    pub title: String,
    pub allow_when_locked: bool,
    command: Vec<String>,
}

impl CustomKeybindEntry {
    pub fn new(
        chord: &str,
        command: &str,
        title: &str,
        allow_when_locked: bool,
    ) -> Result<Self, Issue> {
        let item = Self {
            chord: validate_custom_keybind_chord(chord).map_err(|_| Issue::Chord)?,
            command: split_command_args(command).map_err(|_| Issue::Command)?,
            title: title.to_owned(),
            allow_when_locked,
        };
        if item.title != sanitize_overlay_title(title) {
            return Err(Issue::Title);
        }
        validate::validate_custom_entry(&item).map_err(|_| Issue::Command)?;
        if item.command_for_editor().len() > MAX_COMMAND_RAW_BYTES {
            return Err(Issue::Command);
        }
        Ok(item)
    }

    /// Double quote each token, including empty arguments. The entry parser
    /// handles escaped quotes and backslashes without shell expansion.
    pub fn command_for_editor(&self) -> String {
        self.command
            .iter()
            .map(|word| format!("\"{}\"", word.replace('\\', "\\\\").replace('"', "\\\"")))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn argument_count(&self) -> usize {
        self.command.len().saturating_sub(1)
    }
}

/// Never forward parser excerpts, validator stderr, filesystem paths or
/// command arguments to status labels. These codes have localized messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    Inactive,
    Ambiguous,
    Manual,
    Format,
    Unavailable,
    Chord,
    Command,
    Title,
    Conflict,
    LockedOverlap,
    Limit,
    Unchanged,
    NoUndo,
    Locked,
    Validation,
    Changed,
    Unconfirmed,
}
