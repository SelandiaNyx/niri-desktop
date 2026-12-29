//! Lossless edits to the two dedicated boot fragments. Each value is a
//! verified contiguous byte range in the original. Keep comments, empty
//! lines, separators and missing terminal newline exactly as encountered.

use super::{Edit, Field, Group};
use std::ops::Range;

#[derive(Debug, Clone)]
pub struct Fragment<'a> {
    group: Group,
    text: &'a str,
    fields: Vec<(Field, Range<usize>)>,
}

impl<'a> Fragment<'a> {
    pub fn parse(group: Group, text: &'a str) -> Result<Self, String> {
        if text.len() > group.target().limit() {
            return Err("oversized policy".into());
        }
        let mut fields = Vec::with_capacity(group.fields().len());
        let mut offset = 0;
        for raw in text.split_inclusive('\n') {
            let start = offset;
            offset += raw.len();
            let original = raw
                .strip_suffix("\r\n")
                .or_else(|| raw.strip_suffix('\n'))
                .unwrap_or(raw);
            if original.contains('\\') || original.chars().any(|c| c.is_control() && c != '\t') {
                return Err("invalid escape or control in memory policy".into());
            }
            let left = original.trim_end_matches([' ', '\t']);
            let line = left.trim_start_matches([' ', '\t']);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if !line.is_ascii() {
                return Err("non-ASCII memory rule".into());
            }
            let (key, value) = match group {
                Group::VirtualMemory => {
                    let (k, v) = line.split_once('=').ok_or("expected a sysctl assignment")?;
                    (k.trim_end(), v.trim_start())
                }
                Group::HugePages => {
                    // Only exact write nodes. No globbing, path specifiers,
                    // ownership, creation, removal or recursive operations.
                    let mut parts = line.split_ascii_whitespace();
                    let (Some("w-"), Some(k)) = (parts.next(), parts.next()) else {
                        return Err("invalid tmpfiles rule".into());
                    };
                    if !(0..4).all(|_| parts.next() == Some("-")) {
                        return Err("unsupported tmpfiles attributes".into());
                    }
                    let v = parts.next().ok_or("missing tmpfiles value")?;
                    if parts.next().is_some() {
                        return Err("trailing tmpfiles input".into());
                    }
                    (k, v)
                }
            };
            let &field = group
                .fields()
                .iter()
                .find(|field| field.key() == key && field.accepts(value))
                .ok_or("unsupported memory key or value")?;
            if fields.iter().any(|(f, _)| *f == field) {
                return Err("duplicate memory rule".into());
            }
            // Both grammars require the value to be the final token.
            let end = start + left.len();
            fields.push((field, end - value.len()..end));
        }
        Ok(Self {
            group,
            text,
            fields,
        })
    }

    fn range(&self, field: Field) -> Option<Range<usize>> {
        self.fields
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, p)| p.clone())
    }

    pub fn value(&self, field: Field) -> Option<&'a str> {
        self.range(field).map(|r| &self.text[r])
    }

    pub fn patch(&self, edit: &Edit) -> Result<String, String> {
        if self.group != edit.group() {
            return Err("wrong memory policy".into());
        }
        let mut result = self.text.to_owned();
        let mut changes = Vec::new();
        let mut additions = Vec::new();
        for (field, value) in edit.changes() {
            if let Some(r) = self.range(field) {
                changes.push((r, value));
            } else {
                let key = field.key();
                additions.push(match self.group {
                    Group::VirtualMemory => format!("{key} = {value}"),
                    Group::HugePages => format!("w- {key} - - - - {value}"),
                });
            }
        }
        changes.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
        for (r, value) in changes {
            result.replace_range(r, value);
        }
        if !additions.is_empty() {
            let eol = if result
                .split_inclusive('\n')
                .next()
                .is_some_and(|s| s.ends_with("\r\n"))
            {
                "\r\n"
            } else {
                "\n"
            };
            let final_newline = result.is_empty() || result.ends_with('\n');
            if !final_newline {
                result.push_str(eol);
            }
            result.push_str(&additions.join(eol));
            if final_newline {
                result.push_str(eol);
            }
        }
        let checked = Fragment::parse(self.group, &result)?;
        if !edit.changes().all(|(f, v)| checked.value(f) == Some(v)) {
            return Err("memory edit did not round-trip".into());
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Field::*;

    #[test]
    fn only_replace_selected_values_in_place() {
        let vm = Group::VirtualMemory;
        let before = "# 用户备注 120\r\n  vm.swappiness=\t120  \r\n\r\nvm.max_map_count=123456\r\nvm.vfs_cache_pressure = 120";
        let parsed = Fragment::parse(vm, before).unwrap();
        let edit = Edit::new(vm, [(CachePressure, "80"), (Swappiness, "0")]).unwrap();
        let after = parsed.patch(&edit).unwrap();
        assert_eq!(
            after,
            "# 用户备注 120\r\n  vm.swappiness=\t0  \r\n\r\nvm.max_map_count=123456\r\nvm.vfs_cache_pressure = 80"
        );
        assert_eq!(
            Fragment::parse(vm, &after).unwrap().patch(&edit).unwrap(),
            after
        );
        assert_eq!(parsed.value(MapCount), Some("123456"));
        assert_eq!(parsed.value(Enabled), None);
    }

    #[test]
    fn append_one_field_without_materializing_defaults() {
        let thp = Group::HugePages;
        let edit = Edit::new(thp, [(Defrag, "defer+madvise")]).unwrap();
        for (input, before, eol) in [
            ("", "", "\n"),
            ("# backup", "# backup\n", ""),
            ("# backup\r\n", "# backup\r\n", "\r\n"),
        ] {
            assert_eq!(
                Fragment::parse(thp, input).unwrap().patch(&edit).unwrap(),
                format!("{before}w- {} - - - - defer+madvise{eol}", Defrag.node())
            );
        }
        let body = format!("  w-   {} - - - - \tnever  \n", Defrag.node());
        assert_eq!(
            Fragment::parse(thp, &body).unwrap().patch(&edit).unwrap(),
            body.replace("never", "defer+madvise")
        );
        assert!(
            Fragment::parse(Group::VirtualMemory, "")
                .unwrap()
                .patch(&edit)
                .is_err()
        );
    }

    #[test]
    fn reject_empty_cross_scope_duplicate_escape_and_unbounded_edits() {
        let vm = Group::VirtualMemory;
        assert!(Edit::new(vm, []).is_err());
        assert!(Edit::new(vm, [(Enabled, "madvise")]).is_err());
        assert!(Edit::new(vm, [(MapCount, "65530"), (MapCount, "65530")]).is_err());
        for value in [
            "",
            "0x40",
            " 10",
            "10\n",
            "#",
            "-1",
            "010",
            "+10",
            "9.9",
            "201",
            "\u{202e}10",
        ] {
            assert!(Edit::new(vm, [(CachePressure, value)]).is_err());
        }
        let full = "#".repeat(vm.target().limit());
        let edit = Edit::new(vm, [(CachePressure, "10")]).unwrap();
        assert!(Fragment::parse(vm, &full).unwrap().patch(&edit).is_err());
    }

    #[test]
    fn all_structured_bounds_match_raw_validation() {
        for field in Group::VirtualMemory.fields() {
            let (min, max) = field.bounds().unwrap();
            for value in [min, max] {
                let text = value.to_string();
                assert!(field.accepts(&text));
                assert!(
                    Fragment::parse(field.group(), &format!("{}={text}\r\n", field.key())).is_ok()
                );
            }
            assert!(!field.accepts(&(max + 1).to_string()));
            if min > 0 {
                assert!(!field.accepts(&(min - 1).to_string()));
            }
        }
        for field in Group::HugePages.fields() {
            for token in field.tokens() {
                let edit = Edit::new(field.group(), [(*field, *token)]).unwrap();
                let body = Fragment::parse(field.group(), "")
                    .unwrap()
                    .patch(&edit)
                    .unwrap();
                super::super::validate_thp(&body).unwrap();
            }
        }
    }
}
