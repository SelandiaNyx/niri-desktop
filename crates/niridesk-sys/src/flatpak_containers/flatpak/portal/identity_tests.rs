//! Test only synthetic exports, including XDG precedence and named peers.
//! The service fixture reuses this verified shape without running Flatpak.

use super::*;
use crate::apps_and_store::parse_desktop_entry_str;
use crate::fs_safe::sockets::SocketWorkspace;
use std::os::unix::fs::symlink;

pub(in super::super) const ID: &str = "org.example.Camera";
const FILE: &str = "org.example.Camera.desktop";
const LISTING: &str =
    "org.example.Camera\tImage\t1\tstable\tsource\tuser\t1\tx86_64\tabcdef012345\n";
const ENTRY: &str = "[Desktop Entry]\nType=Application\nName=Image\nX-Flatpak=org.example.Camera\nExec=/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=image --file-forwarding org.example.Camera @@u %U @@\n";

fn parse(path: &Path, raw: &str) -> DesktopAppEntry {
    parse_desktop_entry_str(FILE, path, raw).unwrap()
}

pub(in super::super) fn sample() -> Identity {
    let launcher = parse(Path::new(FILE), ENTRY);
    let installed = unique(LISTING, &candidate(&launcher).unwrap()).unwrap();
    Identity {
        launcher,
        installed,
        commit: "abcdef012345".repeat(6)[..64].into(),
        version: "first".into(),
    }
}

#[test]
fn reject_alternate_selectors_wrappers_and_ambiguous_markers() {
    let sample = sample();
    assert_eq!(candidate_id(&sample.launcher), Some(ID));
    for (old, new) in [
        ("/usr/bin/flatpak", "env flatpak"),
        ("--command=image", "--system"),
        ("--file-forwarding", "--installation=hidden"),
        ("--command=image", "--arch=i386"),
        ("--branch=stable", "--branch="),
        ("--arch=x86_64", "--user"),
        ("org.example.Camera @", "org.example.Other @"),
    ] {
        assert!(candidate_id(&parse(Path::new(FILE), &ENTRY.replace(old, new))).is_none());
    }
    assert!(main_group_matches(ENTRY, ID));
    for extra in [
        "X-Flatpak=org.example.Other",
        "Exec=other",
        "X-Flatpak=org.example.Camera",
        "[Desktop Entry]",
    ] {
        assert!(!main_group_matches(&format!("{ENTRY}{extra}\n"), ID));
    }
    assert!(!main_group_matches(
        &ENTRY.replace("X-Flatpak=", "X-Flatpak-RenamedFrom="),
        ID
    ));
    assert!(main_group_matches(
        &format!("{ENTRY}[Desktop Action Print]\nExec=alternate\n"),
        ID
    ));
}

#[test]
fn unique_across_architectures_branches_case_and_installations() {
    let sample = sample();
    let target = candidate(&sample.launcher).unwrap();
    for (old, new) in [
        ("user", "system"),
        ("user", "system (external)"),
        ("user", "unknown"),
        ("x86_64", "i386"),
        ("stable", "nightly"),
        ("Camera", "camera"),
    ] {
        let other = LISTING.replace(old, new);
        assert_eq!(
            unique(&format!("{LISTING}{other}"), &target),
            Err(Issue::SharedId)
        );
        if new == "system" {
            assert_eq!(unique(&other, &target).unwrap().scope, FlatpakScope::System);
        } else {
            assert_eq!(unique(&other, &target), Err(Issue::Inventory));
        }
    }
    assert_eq!(
        unique(&LISTING.replace("source", "-"), &target),
        Err(Issue::Inventory)
    );
    let unrelated = LISTING
        .replace(ID, "org.example.Music")
        .replace("user", "unknown");
    assert_eq!(
        unique(&format!("{unrelated}{LISTING}"), &target),
        Ok(sample.installed)
    );
}

#[test]
fn bound_export_requires_full_commit_origin_active_link_and_unshadowed_target() {
    let work = SocketWorkspace::new().unwrap();
    let sample = sample();
    let root = work.path().join("Test deploy");
    let base = root.join(sample.installed.full_ref());
    let place = base.join(&sample.commit);
    let app = place.join("export/share/applications");
    let links = root.join("exports/share/applications");
    let roots = [work.path().join("higher"), links.clone()];
    for directory in [&app, &links, &roots[0]] {
        fs::create_dir_all(directory).unwrap();
    }
    symlink(&sample.commit, base.join("active")).unwrap();
    fs::write(app.join(FILE), ENTRY).unwrap();
    symlink(
        base.join("active/export/share/applications").join(FILE),
        links.join(FILE),
    )
    .unwrap();
    let launcher = parse(&links.join(FILE), ENTRY);
    let raw = format!(
        "{} source {} {}\n",
        sample.installed.full_ref(),
        sample.commit,
        place.display()
    );
    let verify = |text: &str| {
        bind(
            launcher.clone(),
            sample.installed.clone(),
            text.into(),
            root.clone(),
            &roots,
        )
    };
    let original = verify(&raw).unwrap();
    assert!(verify(&raw.replace(&sample.commit, "active")).is_none());
    for changed in [
        raw.replace(" source ", " mirror "),
        raw.replace("stable", "other"),
        raw.replace("012345a", "012345f"),
        format!("{raw}extra\n"),
    ] {
        assert!(verify(&changed).is_none());
    }
    fs::write(roots[0].join(FILE), "[Desktop Entry]\nHidden=true\n").unwrap();
    assert!(verify(&raw).is_none());
    fs::remove_file(roots[0].join(FILE)).unwrap();
    fs::write(app.join(FILE), format!("{ENTRY}# edited\n")).unwrap();
    assert!(verify(&raw).unwrap() != original);
    fs::write(app.join(FILE), ENTRY.replace("X-Flatpak=", "Unexpected=")).unwrap();
    assert!(verify(&raw).is_none());
    fs::write(app.join(FILE), ENTRY).unwrap();
    fs::remove_file(links.join(FILE)).unwrap();
    fs::write(links.join(FILE), ENTRY).unwrap();
    assert!(verify(&raw).is_none());
    fs::remove_file(base.join("active")).unwrap();
    assert!(deployment(&raw, &sample.installed, &root).is_none());
}
