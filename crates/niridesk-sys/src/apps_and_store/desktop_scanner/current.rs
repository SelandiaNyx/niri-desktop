//! Revalidate one displayed XDG launcher before changing a related resource.
//! Resolve just its ID under the scanner's priority-ordered roots. A new earlier
//! file (including a hidden or broken entry), ambiguous dash mapping or I/O error
//! invalidates that action. No directory-wide scan, child process or executable run.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use niridesk_config::proof;

use super::{
    DesktopAppEntry, MAX_DESKTOP_FILE_BYTES, MAX_DESKTOP_SCAN_DEPTH, MAX_VISITED_DIRS,
    parse_desktop_entry_str,
};
use crate::fs_safe::read_string_with_metadata_bounded_strict;

/// Worker-local data only. Raw Exec arguments and user paths never enter error messages.
pub(crate) struct CurrentLauncher {
    pub text: String,
    pub target: (u64, u64),
    pub version: String,
}

struct Search {
    budget: usize,
    candidate: Option<PathBuf>,
}

impl Search {
    fn metadata(&mut self, path: &Path) -> Option<Option<fs::Metadata>> {
        self.budget = self.budget.checked_sub(1)?;
        match fs::symlink_metadata(path) {
            Ok(m) => Some(Some(m)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(None),
            Err(_) => None,
        }
    }

    fn visit(&mut self, root: &Path, id: &str, depth: usize) -> Option<()> {
        // XDG replaces '/' by '-'. If foo-bar.desktop and foo/bar.desktop are both
        // present in one root, the specification leaves selection undefined.
        let file = root.join(id);
        if self.metadata(&file)?.is_some() && self.candidate.replace(file).is_some() {
            return None;
        }
        for (offset, _) in id.match_indices('-') {
            let prefix = &id[..offset];
            if matches!(prefix, "" | "." | "..") {
                continue;
            }
            let child = root.join(prefix);
            let Some(meta) = self.metadata(&child)? else {
                continue;
            };
            if meta.is_dir() || (meta.is_symlink() && fs::metadata(&child).ok()?.is_dir()) {
                // Deeper aliases are outside the original scanner's discovery budget.
                // Refuse uncertain ownership rather than exploring arbitrary subtrees.
                if depth == MAX_DESKTOP_SCAN_DEPTH {
                    return None;
                }
                self.visit(&child, &id[offset + 1..], depth + 1)?;
            }
        }
        Some(())
    }
}

fn stamp(meta: &fs::Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        meta.dev(),
        meta.ino(),
        meta.uid(),
        meta.gid(),
        meta.mode(),
        meta.ctime(),
        meta.ctime_nsec()
    )
}

pub(crate) fn current_launcher(
    app: &DesktopAppEntry,
    roots: &[PathBuf],
) -> Option<CurrentLauncher> {
    let path = &app.desktop_path;
    let id = app.desktop_id.as_str();
    if !path.is_absolute()
        || !id.ends_with(".desktop")
        || id == ".desktop"
        || id.contains('/')
        || id.chars().any(char::is_control)
    {
        return None;
    }
    let mut search = Search {
        budget: MAX_VISITED_DIRS,
        candidate: None,
    };
    for root in roots {
        if !root.is_absolute() {
            return None;
        }
        search.visit(root, id, 0)?;
        if search.candidate.is_some() {
            break;
        }
    }
    if &search.candidate? != path {
        return None;
    }
    let link = stamp(&fs::symlink_metadata(path).ok()?);
    let (opened, text) =
        read_string_with_metadata_bounded_strict(path, MAX_DESKTOP_FILE_BYTES, false).ok()?;
    if parse_desktop_entry_str(id, path, &text).as_ref() != Some(app)
        || stamp(&fs::symlink_metadata(path).ok()?) != link
        || stamp(&fs::metadata(path).ok()?) != stamp(&opened)
    {
        return None;
    }
    let key = proof::scope_key(id, path);
    let version = proof::content(&format!("{key}:{link}:{}", stamp(&opened)), Some(&text));
    Some(CurrentLauncher {
        text,
        target: (opened.dev(), opened.ino()),
        version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;
    use std::os::unix::fs::symlink;

    const ENTRY: &str = "[Desktop Entry]\nType=Application\nName=Demo App\nName[zh_CN]=示例程序\n\
        Exec=\"/opt/应用 folder/demo app\" --profile \"a b\" %U\n";

    #[test]
    fn spaces_and_non_ascii_titles_preserve_exact_commands_and_selection() {
        let work = SocketWorkspace::new().unwrap();
        let roots = [
            work.path().join("high priority"),
            work.path().join("低优先级"),
        ];
        for dir in &roots {
            fs::create_dir(dir).unwrap();
        }
        let id = "Demo App.desktop";
        let file = roots[1].join(id);
        fs::write(&file, ENTRY).unwrap();
        let app = parse_desktop_entry_str(id, &file, ENTRY).unwrap();
        assert_eq!(app.localized_name("zh_CN"), "示例程序");
        assert_eq!(app.localized_name("en_US"), "Demo App");
        assert_eq!(app.exec_argv[0], "/opt/应用 folder/demo app");
        assert!(current_launcher(&app, &roots).is_some());
        for content in [ENTRY, "[Desktop Entry]\nHidden=true\n", "broken"] {
            fs::write(roots[0].join(id), content).unwrap();
            assert!(current_launcher(&app, &roots).is_none());
        }
        fs::remove_file(roots[0].join(id)).unwrap();
        symlink(roots[0].join("missing"), roots[0].join(id)).unwrap();
        assert!(current_launcher(&app, &roots).is_none());
        fs::remove_file(roots[0].join(id)).unwrap();
        fs::write(file, ENTRY.replace("示例程序", "另一个程序")).unwrap();
        assert!(current_launcher(&app, &roots).is_none());
    }

    #[test]
    fn nested_desktop_id_has_one_unambiguous_source() {
        let work = SocketWorkspace::new().unwrap();
        let root = work.path().join("root");
        let roots = std::slice::from_ref(&root);
        let id = "tool-box-demo.desktop";
        let nested = root.join("tool-box/demo.desktop");
        fs::create_dir_all(nested.parent().unwrap()).unwrap();
        fs::write(&nested, ENTRY).unwrap();
        let app = parse_desktop_entry_str(id, &nested, ENTRY).unwrap();
        assert!(current_launcher(&app, roots).is_some());
        fs::write(root.join(id), ENTRY).unwrap();
        assert!(current_launcher(&app, roots).is_none());
        let other = parse_desktop_entry_str(id, &root.join(id), ENTRY).unwrap();
        assert!(current_launcher(&other, roots).is_none());
        fs::remove_file(root.join(id)).unwrap();
        fs::create_dir_all(root.join("tool/box")).unwrap();
        fs::write(root.join("tool/box/demo.desktop"), ENTRY).unwrap();
        assert!(current_launcher(&app, roots).is_none());
    }

    #[test]
    fn exported_symlink_may_be_read_but_retargeting_changes_its_version() {
        let work = SocketWorkspace::new().unwrap();
        let root = work.path().to_path_buf();
        let roots = std::slice::from_ref(&root);
        let id = "sample.desktop";
        let file = root.join(id);
        fs::write(root.join("first"), ENTRY).unwrap();
        fs::write(root.join("second"), ENTRY).unwrap();
        symlink(root.join("first"), &file).unwrap();
        let app = parse_desktop_entry_str(id, &file, ENTRY).unwrap();
        let first = current_launcher(&app, roots).unwrap();
        fs::remove_file(&file).unwrap();
        symlink(root.join("second"), &file).unwrap();
        let second = current_launcher(&app, roots).unwrap();
        assert_ne!(first.version, second.version);
        fs::write(root.join("second"), ENTRY.replace("a b", "a & b")).unwrap();
        assert!(current_launcher(&app, roots).is_none());
    }

    #[test]
    fn invalid_roots_paths_and_probe_budget_exhaustion_fail_closed() {
        let work = SocketWorkspace::new().unwrap();
        let root = work.path().to_path_buf();
        let file = root.join("safe.desktop");
        fs::write(&file, ENTRY).unwrap();
        for id in [
            "../safe.desktop",
            "safe\n.desktop",
            "other.desktop",
            ".desktop",
        ] {
            let app = parse_desktop_entry_str(id, &file, ENTRY).unwrap();
            assert!(current_launcher(&app, std::slice::from_ref(&root)).is_none());
        }
        let app = parse_desktop_entry_str("safe.desktop", &file, ENTRY).unwrap();
        assert!(current_launcher(&app, &[PathBuf::from("relative")]).is_none());
        let mut search = Search {
            budget: 1,
            candidate: None,
        };
        assert!(search.visit(&root, "x-y-z.desktop", 0).is_none());
    }
}
