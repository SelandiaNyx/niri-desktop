//! Installer compatibility under a private, synthetic checkout. The real
//! config and its changing theme files are never read by these tests.

use super::*;
use std::{os::unix::fs::PermissionsExt, path::Path};

fn install(roots: &Roots, root: &Path) {
    fs::create_dir_all(root.join("theme")).unwrap();
    fs::create_dir_all(&roots.config).unwrap();
    let path = roots.config.join("niri");
    symlink(root, &path).unwrap();
    manifest(roots, root);
}

fn manifest(roots: &Roots, root: &Path) {
    let path = roots.config.join("niri");
    let mut bytes = root.as_os_str().as_encoded_bytes().to_vec();
    bytes.push(0);
    let digest = ring::digest::digest(&ring::digest::SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let file = roots.state.join("deployment-originals.tsv");
    fs::write(&file, format!("niri\t-\tl{digest}\t{}\n", path.display())).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
}

fn plan(
    roots: &Roots,
    doc: &AppearanceDocument,
    target: Target,
    old: &str,
    new: &str,
) -> Result<Review, Issue> {
    Selection::open_in(roots, target)?.review(
        doc,
        1.0,
        |_, _, _| Some(new.to_string()),
        |_, _, _, previous| previous == old,
    )
}

#[test]
fn confirmed_palette_validates_the_actual_graph_and_an_undo_stops_following() {
    let (ws, roots, doc) = fixture();
    let dir = ws.join("NiriDesk & ' % $ \\/niri");
    install(&roots, &dir);
    let palette = file("niri/theme/theme.kdl");
    let path = dir.join("theme/theme.kdl");
    let old = "layout { gaps 2; }\n";
    let new = "layout { gaps 3; }\n";
    fs::write(&path, old).unwrap();
    fs::write(
        dir.join("config.kdl"),
        "include optional=true \"theme/theme.kdl\"\ninclude optional=true \"extra.kdl\"\n",
    )
    .unwrap();
    let first = plan(&roots, &doc, palette, old, new).unwrap();
    assert_eq!(first.linked_path(), Some(path.as_path()));
    {
        use crate::managed_file::{DirectoryLock, open_dir};
        let _trial = DirectoryLock::acquire(open_dir(&dir).unwrap()).unwrap();
        assert!(first.apply(true).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), old);
    }
    let extra = dir.join("extra.kdl");
    fs::write(&extra, "// new include\n").unwrap();
    assert_eq!(first.apply(true), Err(Issue::Changed));
    let bad = plan(&roots, &doc, palette, old, "invalid-niri-setting \"a\"\n").unwrap();
    assert_eq!(bad.apply(false), Err(Issue::InvalidTheme));
    fs::write(&extra, "unknown-niri-setting\n").unwrap();
    assert_eq!(
        plan(&roots, &doc, palette, old, new).unwrap().apply(false),
        Err(Issue::InvalidTheme)
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), old);
    fs::write(&extra, "// valid\n").unwrap();
    let good = plan(&roots, &doc, palette, old, new).unwrap();
    good.apply(true).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), new);
    let ready = plan(&roots, &doc, palette, old, new).unwrap();
    assert!(ready.can_undo() && ready.follows());
    ready.undo().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), old);
    assert!(!Selection::open_in(&roots, palette).unwrap().follows());
    assert_eq!(fs::read_link(roots.config.join("niri")).unwrap(), dir);
}

#[test]
fn receipt_link_identity_and_real_theme_folder_must_stay_together() {
    let (ws, roots, doc) = fixture();
    let dir = ws.join("checkout/niri");
    install(&roots, &dir);
    let terminal = file("niri/theme/alacritty.toml");
    let path = dir.join("theme/alacritty.toml");
    fs::write(&path, "# old\n").unwrap();
    let review = || plan(&roots, &doc, terminal, "# old\n", "# changed\n");
    let first = review().unwrap();
    manifest(&roots, &ws.join("other/niri"));
    assert!(matches!(review(), Err(Issue::LinkedNiri)));
    assert!(first.apply(true).is_err());
    manifest(&roots, &dir);
    let now = review().unwrap();
    let source = roots.config.join("niri");
    fs::remove_file(&source).unwrap();
    symlink(&dir, &source).unwrap();
    assert_eq!(now.apply(true), Err(Issue::Changed));
    assert_eq!(fs::read_to_string(&path).unwrap(), "# old\n");
    let live = review().unwrap();
    live.apply(true).unwrap();
    let before = review().unwrap();
    assert!(before.can_undo());
    let tmp = ws.join("moved");
    fs::rename(dir.join("theme"), &tmp).unwrap();
    symlink(&tmp, dir.join("theme")).unwrap();
    assert!(before.undo().is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "# changed\n");
    let stats = follow_in(
        &roots,
        &doc,
        &|_, _, _| Some("# no\n".into()),
        &|_, _, _, _| true,
    )
    .unwrap();
    assert_eq!(stats.skipped, 1);
    assert_eq!(stats.updated, 0);
}
