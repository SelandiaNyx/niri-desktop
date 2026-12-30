//! Explicit dotfiles links accept one owned hop, never arbitrary chains.

use super::*;

fn linked(f: &Fixture, target: &Path) -> NiriSnapshotManager {
    let alias = f.root.join("config/niri");
    fs::create_dir_all(alias.parent().unwrap()).unwrap();
    symlink(target, &alias).unwrap();
    NiriSnapshotManager::new(alias, &f.mgr.snapshots_root)
}

#[test]
fn one_absolute_or_relative_install_link_preserves_the_link_and_its_identity() {
    for relative in [false, true] {
        let f = Fixture::new("layout { gaps 10; }\n");
        let target = if relative {
            Path::new("..").join(f.dir.file_name().unwrap())
        } else {
            f.dir.clone()
        };
        let m = linked(&f, &target);
        assert_eq!(Tree::resolve(&m.config()).unwrap(), f.dir);
        let row = m.prepare_backup().unwrap().save("link").unwrap();
        f.write("config.kdl", "layout { gaps 12; }\n");
        let review = row.review().unwrap();
        assert_eq!(review.files()[0].status(), KdlFileStatus::Ready);
        let undo = restore::apply(&review, &[0], |_, _, _| Ok(()), |_| Ok(())).unwrap();
        assert_eq!(f.read("config.kdl"), "layout { gaps 10; }\n");
        assert_eq!(fs::read_link(&m.niri_dir).unwrap(), target);
        assert_eq!(
            undo.review().unwrap().files()[0].status(),
            KdlFileStatus::Ready
        );
    }
}

#[test]
fn changed_links_including_relinks_to_the_same_target_expire_the_plan() {
    let f = Fixture::new("layout { gaps 10; }\n");
    let manager = linked(&f, &f.dir);
    let row = manager.prepare_backup().unwrap().save("link").unwrap();
    f.write("config.kdl", "layout { gaps 12; }\n");
    let plan = row.review().unwrap();
    fs::rename(&manager.niri_dir, f.root.join("old-link")).unwrap();
    symlink(&f.dir, &manager.niri_dir).unwrap();
    assert!(restore::apply(&plan, &[0], |_, _, _| Ok(()), |_| Ok(())).is_err());
    assert_eq!(
        row.review().unwrap().files()[0].status(),
        KdlFileStatus::DifferentInstallation
    );
    assert_eq!(f.read("config.kdl"), "layout { gaps 12; }\n");
    let other = f.root.join("other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("config.kdl"), "layout {}\n").unwrap();
    fs::remove_file(&manager.niri_dir).unwrap();
    symlink(&other, &manager.niri_dir).unwrap();
    assert_eq!(
        row.review().unwrap().files()[0].status(),
        KdlFileStatus::DifferentInstallation
    );
    assert_eq!(
        fs::read_to_string(other.join("config.kdl")).unwrap(),
        "layout {}\n"
    );
}

#[test]
fn hidden_controls_secondary_aliases_and_cancelling_components_are_refused() {
    let f = Fixture::new("layout {}\n");
    let chain = f.root.join("chain");
    symlink(&f.dir, &chain).unwrap();
    let manager = linked(&f, &chain);
    assert!(Tree::resolve(&manager.config()).is_err());
    for raw in [
        "bad\nname",
        "bad\u{2028}name",
        "zero\u{2060}width",
        "rtl\u{202e}",
    ] {
        let invalid = f.root.join(raw);
        fs::create_dir(&invalid).unwrap();
        fs::remove_file(&manager.niri_dir).unwrap();
        symlink(&invalid, &manager.niri_dir).unwrap();
        assert!(Tree::resolve(&manager.config()).is_err());
        assert!(Tree::resolve(&invalid.join("config.kdl")).is_err());
    }
    fs::remove_file(&manager.niri_dir).unwrap();
    symlink(chain.join("conf"), &manager.niri_dir).unwrap();
    assert!(Tree::resolve(&manager.config()).is_err());
    fs::remove_file(&manager.niri_dir).unwrap();
    symlink(
        chain.join("..").join(f.dir.file_name().unwrap()),
        &manager.niri_dir,
    )
    .unwrap();
    assert!(Tree::resolve(&manager.config()).is_err());
    assert!(Tree::resolve(&chain.join("conf/config.kdl")).is_err());
}

#[test]
fn unsafe_leaf_and_invalid_graph_are_archivable_but_never_restored() {
    let f = Fixture::new("include \"conf/alias.kdl\"\nlayout { gaps 10; }\n");
    let outside = f.root.join("private");
    fs::write(&outside, "layout {}\n").unwrap();
    symlink(&outside, f.dir.join("conf/alias.kdl")).unwrap();
    symlink(&f.dir, f.dir.join("cycle")).unwrap();
    let row = f.backup();
    assert_eq!(row.meta().file_count, 1);
    assert_eq!(row.skipped_links(), 2);
    assert_eq!(
        row.review().unwrap().files()[0].status(),
        KdlFileStatus::Unverified
    );
    fs::remove_file(f.dir.join("conf/alias.kdl")).unwrap();
    fs::hard_link(&outside, f.dir.join("conf/alias.kdl")).unwrap();
    assert!(f.mgr.prepare_backup().is_err());
    assert_eq!(fs::read_to_string(outside).unwrap(), "layout {}\n");
}
