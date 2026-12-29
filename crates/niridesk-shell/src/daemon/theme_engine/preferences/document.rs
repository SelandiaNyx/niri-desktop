//! The worker never rereads a whole preferences object and writes its own
//! variant. Both Shell and Studio use one schema, exact revision check,
//! transaction journal, and readback per file, preserving original text.

use super::{Edits, patch::File};
use niridesk_sys::{AppearanceDocument, LanguageDocument};
use std::{io, path::Path};

pub(super) const LIMIT: usize = 256 * 1024;

pub(super) fn persist(root: &Path, edits: Edits) -> io::Result<()> {
    match edits.target {
        File::Language => {
            let (before, after) = edits.language_edit()?;
            LanguageDocument::open_in(root)?.set_locale(before, after)?;
        }
        File::Appearance => {
            AppearanceDocument::open_in(root)?.compare_fields(&edits.appearance_fields()?)?;
        }
    }
    Ok(())
}
