//! Temporary application trees and literal package manifests only. No
//! installed package, user directory, executable or command is consulted.

use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use std::os::unix::fs::symlink;

const DEMO: &str = "[Desktop Entry]\nType=Application\nName=Editor\nName[zh_CN]=编辑器\nExec=demo --private-marker\n";

struct Tree {
    _work: SocketWorkspace,
    roots: [PathBuf; 2],
}

impl Tree {
    fn new() -> Self {
        let work = SocketWorkspace::new().unwrap();
        let roots = [work.path().join("personal apps"), work.path().join("系统")];
        for root in &roots {
            fs::create_dir(root).unwrap();
        }
        Self { _work: work, roots }
    }

    fn apps(&self, files: &[&Path]) -> PackageLaunchers {
        let lines = files
            .iter()
            .map(|p| format!("{}\n", p.display()))
            .collect::<String>();
        PackageLaunchers::from_files("example".into(), lines.as_bytes(), &self.roots, |_| true)
            .unwrap()
    }
}

#[test]
fn package_with_no_app_or_only_other_desktop_files_has_no_choice() {
    let tree = Tree::new();
    let base = tree._work.path();
    let other = base.join("autostart/demo.desktop");
    let session = base.join("wayland-sessions/demo.desktop");
    for list in [tree.apps(&[]), tree.apps(&[&other, &session])] {
        assert_eq!(list.labels(false).len(), 0);
        assert!(!list.is_unambiguous());
        assert_eq!(list.skipped(), 0);
    }
}

#[test]
fn sibling_apps_preserve_nested_ids_and_equal_names_without_arguments() {
    let tree = Tree::new();
    let root = &tree.roots[1];
    fs::create_dir(root.join("suite")).unwrap();
    let a = root.join("suite/edit file.desktop");
    let b = root.join("Edit.desktop");
    for path in [&a, &b] {
        fs::write(path, DEMO).unwrap();
    }
    let list = tree.apps(&[&a, &b]);
    assert!(!list.is_unambiguous());
    assert_eq!(list.skipped(), 0);
    assert_eq!(
        list.labels(true).collect::<Vec<_>>(),
        [
            ("编辑器", "Edit.desktop"),
            ("编辑器", "suite-edit file.desktop")
        ]
    );
    assert_eq!(
        list.labels(false).map(|v| v.0).collect::<Vec<_>>(),
        ["Editor", "Editor"]
    );
    let before = &list.choices[0].version;
    fs::write(&b, DEMO.replace("private-marker", "other-marker")).unwrap();
    assert_ne!(&tree.apps(&[&b]).choices[0].version, before);
    assert!(read_choice(&b, "Edit.desktop", &tree.roots, |_| false).is_none());
}

#[test]
fn single_hidden_ambiguous_or_broken_entry_does_not_authorize_another() {
    let tree = Tree::new();
    let normal = tree.roots[1].join("normal.desktop");
    let blocked = tree.roots[1].join("hidden.desktop");
    fs::write(&normal, DEMO).unwrap();
    assert!(tree.apps(&[&normal]).is_unambiguous());
    for raw in [
        "Hidden=true",
        "NoDisplay=true",
        "Hidden=true\nHidden=false",
        "NoDisplay=True",
        "OnlyShowIn=GNOME;",
        "NotShowIn=niri;",
        "OnlyShowIn=niri;\nNotShowIn=GNOME;",
        "[Desktop Entry]\nName=Other",
        "Exec=different",
        "broken",
    ] {
        fs::write(&blocked, format!("{DEMO}{raw}\n")).unwrap();
        let choices = tree.apps(&[&blocked, &normal]);
        assert_eq!(choices.skipped(), 1, "{raw}");
        assert!(!choices.is_unambiguous());
        assert_eq!(
            choices.labels(false).next(),
            Some(("Editor", "normal.desktop"))
        );
    }
    fs::remove_file(&blocked).unwrap();
    symlink(&normal, &blocked).unwrap();
    assert_eq!(tree.apps(&[&blocked]).skipped(), 1);
    assert!(!trusted(&blocked));
}

#[test]
fn higher_priority_file_even_when_hidden_or_dangling_prevents_package_match() {
    let tree = Tree::new();
    let id = "same name.desktop";
    let local = tree.roots[0].join(id);
    let vendor = tree.roots[1].join(id);
    fs::write(&vendor, DEMO).unwrap();
    assert_eq!(tree.apps(&[&vendor]).skipped(), 0);
    for text in [DEMO, "[Desktop Entry]\nHidden=true\n", "corrupt"] {
        fs::write(&local, text).unwrap();
        assert_eq!(tree.apps(&[&vendor]).skipped(), 1);
    }
    fs::remove_file(&local).unwrap();
    symlink(tree.roots[0].join("missing"), &local).unwrap();
    assert_eq!(tree.apps(&[&vendor]).skipped(), 1);
}

#[test]
fn conflicting_flat_and_nested_filenames_never_arbitrarily_choose_one() {
    let tree = Tree::new();
    let root = &tree.roots[1];
    fs::create_dir(root.join("suite")).unwrap();
    let one = root.join("suite/editor.desktop");
    let two = root.join("suite-editor.desktop");
    for file in [&one, &two] {
        fs::write(file, DEMO).unwrap();
    }
    let ambiguous = tree.apps(&[&one, &two]);
    assert_eq!(ambiguous.skipped(), 2);
    assert_eq!(ambiguous.labels(false).len(), 0);
}

#[test]
fn incomplete_and_ambiguous_manifests_fail_closed() {
    let roots = [PathBuf::from("/apps")];
    for raw in [
        "/apps/entry.desktop",
        "/apps/a.desktop\n/apps/a.desktop\n",
        "/apps/../entry.desktop\n",
        "/apps//other.desktop\n",
        "/apps/entry\u{202e}.desktop\n",
        "/apps/first\nfragment.desktop\n",
        "/apps/\0.desktop\n",
    ] {
        assert_eq!(
            manifest(raw.as_bytes(), &roots),
            Err(PackageError::Blocked),
            "{raw:?}"
        );
    }
    let nested = [PathBuf::from("/apps"), PathBuf::from("/apps/sub")];
    assert!(manifest(b"/apps/sub/app.desktop\n", &nested).is_err());
    assert!(manifest(&vec![b'a'; MAX_PACKAGE_FILES], &roots).is_err());
    let excessive = (0..=MAX_SIBLINGS)
        .map(|i| format!("/apps/{i}.desktop\n"))
        .collect::<String>();
    assert!(manifest(excessive.as_bytes(), &roots).is_err());
}
