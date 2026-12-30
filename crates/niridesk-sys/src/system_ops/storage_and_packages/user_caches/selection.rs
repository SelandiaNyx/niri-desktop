//! Selection is indexed by the private sorted review. A name is only a local
//! display label. It cannot be passed back as a path or matched across scans.
//! Non-UTF-8 bytes, controls, bidi overrides and literal escapes stay distinct.

use std::os::unix::ffi::OsStrExt;

use super::{CleanupIssue, CleanupReview, SafeCacheTarget};

pub struct TrashCandidate {
    pub name: String,
    pub folder: bool,
    pub bytes: u64,
    pub selected: bool,
}

fn escaped(bytes: &[u8]) -> String {
    let mut text = String::new();
    for chunk in bytes.utf8_chunks() {
        text.extend(chunk.valid().escape_debug());
        for byte in chunk.invalid() {
            text.push_str(&format!("\\x{byte:02X}"));
        }
    }
    text
}

impl CleanupReview {
    /// No I/O. A caller can page through the immutable order without opening
    /// or rendering every entry. Never return the original restore path.
    pub fn trash_entry(&self, index: usize) -> Option<TrashCandidate> {
        let selected = *self.selection.get(index)?;
        let (_, plan) = self.held.as_ref()?;
        let item = plan.groups.first()?.items.get(index)?;
        let entry = &item.data.entry;
        Some(TrashCandidate {
            name: escaped(entry.name.as_bytes()),
            folder: entry.stamp.directory,
            bytes: item.bytes,
            selected,
        })
    }

    pub fn selected_items(&self) -> usize {
        if self.target == SafeCacheTarget::Thumbnails {
            self.summary().items
        } else {
            self.selected
        }
    }

    /// Only indices in this exact review are actionable. A thumbnail review
    /// cannot be converted to a trash operation through these controls.
    pub fn select_trash(&mut self, index: usize, yes: bool) -> Result<(), CleanupIssue> {
        let bit = self.selection.get_mut(index).ok_or(CleanupIssue::Changed)?;
        if *bit != yes {
            *bit = yes;
            if yes {
                self.selected += 1
            } else {
                self.selected -= 1
            }
        }
        Ok(())
    }

    pub fn select_all_trash(&mut self, yes: bool) {
        self.selection.fill(yes);
        self.selected = if yes { self.selection.len() } else { 0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_and_distinct_raw_bytes_cannot_impersonate_display_escapes() {
        assert_ne!(escaped(b"f\xff"), escaped(br"f\xFF"));
        let raw = "记录\u{202E}\u{200B}\u{2060}\u{FEFF}\r\n";
        let label = escaped(raw.as_bytes());
        assert!(
            label.starts_with("记录")
                && !label.contains(['\u{202E}', '\u{200B}', '\u{2060}', '\u{FEFF}', '\r', '\n'])
        );
    }
}
