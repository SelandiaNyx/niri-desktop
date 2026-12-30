//! Optional include-graph evidence for structured workspace, shortcut and desktop
//! edits. The text editor can still read and repair a dormant or malformed
//! document. A structured writer must have a matching, active leaf and
//! verify this graph across review, publication and readback.

use super::includes::{Tree, parse};
use crate::fs_safe::transaction::Snapshot;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// Only the catalog chooses a path. A missing optional target is eligible
/// when the graph reserves that precise slot. A missing include is different:
/// Niri would never apply changes to the unreferenced file.
pub(crate) fn capture(
    config: &Path,
    id: &str,
    expected: Option<&Snapshot>,
) -> io::Result<Option<(Tree, PathBuf)>> {
    let relative = Path::new(match id {
        "niri.workspaces" => crate::workspaces_config::NAMED_WORKSPACES_REL_PATH,
        "niri.custom_binds" => "conf/custom-binds.kdl",
        "niri.custom_window_rules" => crate::window_rules::CUSTOM_WINDOW_RULES_REL_PATH,
        "niri.input" => "conf/input.kdl",
        "niri.desktop_settings" => "conf/desktop-settings.kdl",
        "niri.local" => "conf/local.kdl",
        _ => return Ok(None),
    });
    let tree = Tree::for_snapshot(config)?;
    let Some(current) = tree.members().get(relative) else {
        return Ok(None);
    };
    if current.as_ref() != expected {
        return Err(io::Error::from(ErrorKind::AlreadyExists));
    }
    if let Some(image) = current {
        let text = std::str::from_utf8(&image.data)
            .map_err(|_| io::Error::from(ErrorKind::InvalidData))?;
        if parse(text)?
            .nodes()
            .iter()
            .any(|node| node.name().value() == "include")
        {
            // A local override with further includes belongs in the text
            // editor. Replacing it could remove the very graph being checked.
            return Ok(None);
        }
    }
    tree.verify(None)?;
    Ok(Some((tree, relative.to_owned())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;
    use crate::niri::includes::read;
    use std::fs;

    #[test]
    fn untouched_dormant_and_nonleaf_files_are_distinct_from_a_reserved_slot() {
        let root = SocketWorkspace::new().unwrap();
        let config = root.join("config.kdl");
        fs::create_dir(root.join("conf")).unwrap();
        fs::write(
            &config,
            "include optional=true \"conf/workspaces.kdl\"\ninclude \"conf/local.kdl\"\n",
        )
        .unwrap();
        let name = Path::new("conf/local.kdl");
        fs::write(root.join(name), "include optional=true \"other.kdl\"\n").unwrap();
        let local = read(root.path(), name).unwrap();
        assert!(
            capture(&config, "niri.local", local.as_ref())
                .unwrap()
                .is_none()
        );
        assert!(
            capture(&config, "niri.custom_binds", None)
                .unwrap()
                .is_none()
        );
        assert!(capture(&config, "niri.displays", None).unwrap().is_none());
        let (tree, path) = capture(&config, "niri.workspaces", None).unwrap().unwrap();
        assert_eq!(path, Path::new("conf/workspaces.kdl"));
        fs::write(root.join("conf/other.kdl"), "workspace \"later\"\n").unwrap();
        assert!(tree.verify(None).is_err());
    }

    #[test]
    fn expected_identity_must_match_the_included_document() {
        let root = SocketWorkspace::new().unwrap();
        let config = root.join("config.kdl");
        fs::create_dir(root.join("conf")).unwrap();
        let name = Path::new("conf/custom-binds.kdl");
        fs::write(&config, "include \"conf/custom-binds.kdl\"\n").unwrap();
        fs::write(root.join(name), "// custom\n").unwrap();
        let old = read(root.path(), name).unwrap();
        assert!(
            capture(&config, "niri.custom_binds", old.as_ref())
                .unwrap()
                .is_some()
        );
        fs::rename(root.join(name), root.join("previous")).unwrap();
        fs::write(root.join(name), "// custom\n").unwrap();
        assert!(
            matches!(capture(&config,"niri.custom_binds",old.as_ref()),Err(e) if e.kind()==ErrorKind::AlreadyExists)
        );
        assert!(capture(&config, "niri.custom_binds", None).is_err());
    }
}
