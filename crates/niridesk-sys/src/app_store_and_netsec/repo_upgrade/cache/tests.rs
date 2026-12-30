//! Dry-run parser and consent fixtures. Only mock metadata is accepted by these
//! plan builders. Tests never use system cache files or invoke a privileged command.

use super::*;

const ROOT: &str = "/cache path ' & $x \\ %";
const FILE: &str = "reader-git-1.2-1.1-x86_64.pkg.tar.zst";

fn candidate(path: &Path) -> Result<Candidate, PackageError> {
    Ok(Candidate {
        path: path.to_owned(),
        bytes: if path.extension().is_some_and(|s| s == "sig") {
            2
        } else {
            1024
        },
        device: 1,
        inode: 2,
        changed: (10, 0),
    })
}

fn fixture() -> String {
    format!(
        "{HEADER}{ROOT}/{FILE}\0{ROOT}/{FILE}.sig\0\n==> finished dry run: 1 candidates (disk space saved: 1.00 KiB)\n"
    )
}

fn preview(text: &str) -> Result<CacheCleanupPlan, PackageError> {
    parse(
        CacheCleanupPlan::KEEP,
        "/usr/bin/paccache".into(),
        vec![ROOT.into()],
        text,
        candidate,
    )
}

#[test]
fn cache_review_counts_signatures_and_keeps_literal_directory_arguments() {
    let p = preview(&fixture()).unwrap();
    assert_eq!(p.archive_count(), 1);
    assert_eq!(p.files().len(), 2);
    assert_eq!(p.bytes(), 1026);
    assert_eq!(
        p.confirmed_args(&p).unwrap(),
        [
            "/usr/bin/paccache",
            "--remove",
            "--keep",
            "2",
            "--nocolor",
            "--cachedir",
            ROOT,
            "--",
            "reader-git"
        ]
    );
    let dry = options(&p.roots, p.keep(), true).unwrap();
    assert_eq!(
        dry,
        [
            "--dryrun",
            "--keep",
            "2",
            "--nocolor",
            "--null",
            "-vv",
            "--cachedir",
            ROOT
        ]
    );
    assert_eq!(preview(EMPTY), Err(PackageError::CacheEmpty));
}

#[test]
fn changed_paths_and_replaced_inodes_revoke_consent() {
    let p = preview(&fixture()).unwrap();
    for altered in [
        preview(&fixture().replace("1.2-", "1.3-")).unwrap(),
        {
            let mut changed = p.clone();
            changed.files[0].inode += 1;
            changed
        },
        {
            let mut changed = p.clone();
            changed.files[0].changed.1 += 2;
            changed
        },
        {
            let mut changed = p.clone();
            changed.executable = "/other/paccache".into();
            changed
        },
    ] {
        assert_eq!(p.confirmed_args(&altered), Err(PackageError::Changed));
    }
}

#[test]
fn malformed_cache_rows_traversal_and_unpaired_signatures_stop_the_entire_plan() {
    let original = fixture();
    for text in [
        String::new(),
        original.replace(HEADER, ""),
        original.replace('\0', "\n"),
        original.replace("1 candidates", "2 candidates"),
        original.replace(ROOT, "/other"),
        original.replace(FILE, "../other/package-1-1-any.pkg.tar.zst"),
        original.replace(FILE, "-bad-1-1-any.pkg.tar.zst"),
        original.replace(FILE, "reader-1-1-any.pkg.tar.zst.part"),
        original.replace(FILE, "x\u{202e}y-1-1-any.pkg.tar.zst"),
        original.replace(".zst.sig", ".xz.sig"),
        original.replace(".zst.sig", ".zst"),
        original.replace(FILE, "reader"),
        original.replace(".zst.sig", ".sig\n"),
        original.split(" (disk space").next().unwrap().to_owned(),
    ] {
        assert_eq!(
            preview(&text),
            Err(PackageError::CacheUnverified),
            "{text:?}"
        );
    }
    for path in [
        "",
        ".",
        "/",
        "/one/../two",
        "relative",
        "/cache\ninjected",
        "/cache\u{202e}",
    ] {
        assert!(!valid_path(Path::new(path)));
    }
}

#[test]
fn cache_does_not_follow_symbolic_links_or_use_user_controlled_parents() {
    let tmp = crate::fs_safe::transaction::PrivateStage::in_runtime("cache-ownership").unwrap();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(tmp.path(), &link).unwrap();
    assert!(trusted_metadata(&link).is_err());
    assert!(checked_roots(link.to_str().unwrap()).is_err());
    assert!(checked_roots("").is_err());
}
