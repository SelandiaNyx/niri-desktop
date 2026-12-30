//! Shared guards for narrow KDL editors. Bound a Studio marker to a real
//! top-level comment, enumerate only active neighbors in the verified graph
//! and observe the compositor's existing file watch. This module never sends
//! a reload action or guesses a session from unrelated sockets.

use super::{NiriClient, cast_review::socket::Socket, display::reload::Reload, includes};
use crate::system_ops::{ConfigDocument, ConfigFilesManager, SystemOpsError};
use std::io::{self, ErrorKind};
use std::ops::Range;
use std::sync::Arc;

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

#[derive(Clone)]
pub(crate) struct Block {
    pub all: Range<usize>,
    pub body: Range<usize>,
}

fn normalized(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|ch| ch.to_ascii_uppercase())
        .collect()
}

/// A marker-shaped line inside a literal, a nested node, a slash-dash or a
/// block comment never grants ownership. Substitute width-preserving probes
/// into a private string, then require active root nodes at both offsets. All
/// other spans stay valid. Similar-looking or malformed delimiters fail shut.
pub(crate) fn block(text: &str, begin: &str, end: &str) -> io::Result<Option<Block>> {
    let keys = [normalized(begin), normalized(end)];
    let mut lines = Vec::new();
    let mut cursor = 0;
    for line in text.split_inclusive('\n') {
        let raw = line.strip_suffix('\n').unwrap_or(line);
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = raw.trim_matches([' ', '\t']);
        let normalized = normalized(trimmed);
        if keys.iter().any(|key| normalized.contains(key)) {
            if [begin, end].get(lines.len()) != Some(&trimmed) {
                return Err(invalid());
            }
            lines.push((cursor..cursor + raw.len(), cursor + line.len()));
        }
        cursor += line.len();
    }
    let [(first, start), (last, finish)] = lines.as_slice() else {
        return if lines.is_empty() {
            Ok(None)
        } else {
            Err(invalid())
        };
    };
    let mut probe = text.to_owned();
    for range in [first, last] {
        probe.replace_range(
            range.clone(),
            &format!("{:<width$}", "nd-marker", width = range.len()),
        );
    }
    let doc = includes::parse(&probe)?;
    for position in [first.start, last.start] {
        if !doc
            .nodes()
            .iter()
            .any(|node| node.name().value() == "nd-marker" && node.span().offset() == position)
        {
            return Err(invalid());
        }
    }
    Ok(Some(Block {
        all: first.start..*finish,
        body: *start..last.start,
    }))
}

/// The graph comes from the reviewed ConfigDocument. Never resolve a
/// different file from the user-supplied text or from a search result.
pub(crate) fn siblings(
    doc: &ConfigDocument,
    mut inspect: impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    let (tree, leaf) = doc.niri_leaf().ok_or_else(invalid)?;
    for (path, image) in tree.members() {
        if path != leaf
            && let Some(image) = image
        {
            inspect(std::str::from_utf8(&image.data).map_err(|_| invalid())?)?;
        }
    }
    Ok(())
}

/// Keep the action bound to NIRI_SOCKET. Desktop-wide runtime discovery is
/// appropriate for an overview, not for a name mutation in a specific session.
pub(super) async fn pin(client: &NiriClient) -> Option<Arc<Socket>> {
    let path = std::env::var_os("NIRI_SOCKET")?;
    if path != client.socket_path() {
        return None;
    }
    Socket::pin(path.into()).await.ok()
}

pub(crate) struct Edit {
    source: ConfigDocument,
    proposal: Option<String>,
}

impl Edit {
    pub fn new(source: &ConfigDocument, proposal: Option<String>) -> Self {
        Self {
            source: source.clone(),
            proposal,
        }
    }

    pub fn linked_destination(&self) -> Option<std::path::PathBuf> {
        let (tree, relative) = self.source.niri_leaf()?;
        let installed = tree.canonical().join(relative);
        (installed != self.source.entry().path).then_some(installed)
    }

    pub fn removes_file(&self) -> bool {
        self.proposal.is_none() && self.source.undo_text() == Some(None)
    }

    pub async fn validate(&self, manager: &ConfigFilesManager) -> Result<(), SystemOpsError> {
        match &self.proposal {
            Some(text) => manager.validate_document(&self.source, text).await,
            None => manager.validate_undo_document(&self.source).await,
        }
    }

    /// Apply once through the editor's authority. The second result describes
    /// a reload event, not proof that a workspace was created or a command
    /// ran. Lack of an event never repeats an otherwise successful save.
    pub async fn apply(
        self,
        manager: &ConfigFilesManager,
        client: Option<&NiriClient>,
    ) -> Result<(ConfigDocument, bool), SystemOpsError> {
        let session = match client {
            Some(client) => pin(client).await,
            None => None,
        };
        let watch = match &session {
            Some(socket) => Reload::before(&socket.client(), true).await.ok(),
            None => None,
        };
        let saved = match self.proposal {
            Some(text) => manager.save_document(&self.source, &text).await?,
            None => manager.undo_document(&self.source).await?,
        };
        let observed = match (session, watch) {
            (Some(socket), Some(mut observer)) => {
                observer.observed().await.is_ok() && socket.check().await.is_ok()
            }
            _ => false,
        };
        let fresh = manager
            .open_document(&saved.entry().id)
            .map_err(|_| SystemOpsError::CommandFailed("config-readback-failed".into()))?;
        if !fresh.same_revision(&saved) {
            return Err(SystemOpsError::CommandFailed(
                "config-readback-failed".into(),
            ));
        }
        Ok((fresh, observed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delimiters_must_be_active_top_level_comments() {
        let begin = "// BEGIN NIRIDESK SLOTS";
        let end = "// END NIRIDESK SLOTS";
        let valid = format!("{begin}\r\nworkspace \"a\"\r\n{end}");
        let span = block(&valid, begin, end).unwrap().unwrap();
        assert_eq!(&valid[span.body], "workspace \"a\"\r\n");
        for damaged in [
            format!("/*\n{valid}\n*/\n"),
            format!("outer {{\n{valid}\n}}\n"),
            format!("value r#\"\n{valid}\n\"#\n"),
            format!("/-\n{valid}\n"),
            format!("{begin}\n{valid}"),
            format!("{end}\n{valid}"),
            format!("{valid}\n{end}"),
            valid.replace("BEGIN", "beGin"),
            valid.replace("SLOTS", "SL\u{2060}OTS"),
        ] {
            assert!(block(&damaged, begin, end).is_err(), "{damaged}");
        }
    }
}
