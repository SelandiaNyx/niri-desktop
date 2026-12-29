//! Synthetic metadata and content policy tests. Observe actual leaf access
//! through inotify. No host configuration, commands or elevated operations.

use std::fs;
use std::mem::MaybeUninit;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use rustix::fs::{CWD, Mode, inotify, mkfifoat};

use super::*;
use crate::system_ops::create_unique_stage_dir;

pub(super) fn public(root: &Path, rel: &str, text: impl AsRef<[u8]>) -> PathBuf {
    let path = root.join(rel);
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent).unwrap();
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(&path, text).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    path
}

pub(super) fn item(root: &Path, rel: &str) -> PacFileEntry {
    scan_pac_files_in(root)
        .entries
        .into_iter()
        .find(|item| item.relative_pac_path == rel)
        .unwrap()
}

#[test]
fn sanitize_helpers_strip_all_bidi_and_control_edge_cases() {
    let all_17_bidi = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    for ch in all_17_bidi {
        assert!(sanitize::is_bidi_or_format_char(ch), "expected bidi {ch:?}");
        let raw = format!("foo{ch}bar");
        assert_eq!(sanitize::sanitize_display_path(&raw, 16), "foobar");
        assert_eq!(sanitize::sanitize_diff_text(&raw), "foobar");
    }

    assert_eq!(sanitize::sanitize_display_path("", 16), "");
    assert_eq!(sanitize::sanitize_display_path("abc", 0), "");
    assert_eq!(
        sanitize::sanitize_display_path("  \u{202E}a\t\n\r\x0B\x0C\u{0085}b   c  ", 32),
        "a b c"
    );
    // Trailing collapsed space is popped when truncation lands right after whitespace.
    assert_eq!(sanitize::sanitize_display_path("a b c", 2), "a");
    assert_eq!(
        sanitize::sanitize_display_path("a\u{202E}b\u{200B}c", 2),
        "ab"
    );
    assert_eq!(
        sanitize::sanitize_display_path("a\x00\x07\x1b\x7fb", 16),
        "ab"
    );
    assert_eq!(
        sanitize::sanitize_display_path("\u{202E}\u{2066}\x00\x1b \t\n", 16),
        ""
    );

    // `sanitize_diff_text` preserves `\n`/`\t`, maps other whitespace (incl. `\r`) to `' '`,
    // and strips remaining C0/C1/DEL control chars.
    assert_eq!(
        sanitize::sanitize_diff_text("a\r\nb\x0B\x0Cc\u{0085}d\u{00A0}e\tf\x00\x07\x1b\x7fg"),
        "a \nb  c d e\tfg"
    );
    assert_eq!(sanitize::sanitize_diff_text(""), "");
}

#[test]
fn validate_detect_and_protected_path_edge_cases() {
    assert_eq!(PacFileKind::Pacnew.suffix(), ".pacnew");
    assert_eq!(PacFileKind::Pacsave.suffix(), ".pacsave");

    assert_eq!(
        validate::detect_pac_kind_and_live_name("pacman.conf.pacnew"),
        Some((PacFileKind::Pacnew, "pacman.conf".to_string()))
    );
    assert_eq!(
        validate::detect_pac_kind_and_live_name("old.conf.pacsave"),
        Some((PacFileKind::Pacsave, "old.conf".to_string()))
    );
    assert_eq!(
        validate::detect_pac_kind_and_live_name(".hidden.pacnew"),
        Some((PacFileKind::Pacnew, ".hidden".to_string()))
    );
    assert_eq!(
        validate::detect_pac_kind_and_live_name("a.pacnew.pacsave"),
        None
    );

    // Case-sensitive suffixes and degenerate stems are rejected.
    for bad in [
        "",
        "foo.conf",
        "foo.conf.PACNEW",
        "foo.conf.pacorig",
        ".pacnew",
        ".pacsave",
        "..pacnew",
        "..pacsave",
        "...pacnew",
        "...pacsave",
    ] {
        assert_eq!(
            validate::detect_pac_kind_and_live_name(bad),
            None,
            "expected None for {bad:?}"
        );
    }

    assert!(validate::has_parent_dir_traversal(Path::new(
        "/etc/../shadow"
    )));
    assert!(validate::has_parent_dir_traversal(Path::new("..")));
    assert!(!validate::has_parent_dir_traversal(Path::new(
        "/etc/foo..bar/baz.conf.pacnew"
    )));
    assert!(!validate::has_parent_dir_traversal(Path::new(
        "/etc/./foo.conf.pacnew"
    )));

    let etc = Path::new("/etc");
    // Case-insensitive protected dirs, names, and delegated sensitive `/etc` rules.
    for protected in [
        "shadow.pacnew",
        "SHADOW.pacnew",
        "shadow-.pacsave",
        "gshadow.pacnew",
        "gshadow-.pacnew",
        "opasswd.pacnew",
        "passwd.pacnew",
        "passwd-.pacnew",
        "group.pacnew",
        "group-.pacnew",
        "sudoers.pacnew",
        "SUDOERS.D/10-admin.pacnew",
        "PolKit-1/rules.d/50-default.rules.pacnew",
        "pam.d/system-auth.pacnew",
        "security/limits.conf.pacnew",
        "sshd_config.d/99-local.conf.pacnew",
        "master.passwd.pacnew",
        "crypttab.pacnew",
        "systemd/system/foo.service.pacnew",
        "ssh_host_ed25519_key.pacnew",
        "tls/server.pem.pacnew",
        "wpa_supplicant/wpa_supplicant.conf.pacnew",
        "fstab.pacnew",
        "ld.so.preload.pacnew",
        "doas.conf.pacnew",
        "machine-id.pacnew",
    ] {
        let p = etc.join(protected);
        assert!(
            validate::is_protected_pac_path(etc, &p),
            "expected protected for {}",
            p.display()
        );
    }

    for normal in [
        "pacman.conf.pacnew",
        "mkinitcpio.conf.pacnew",
        "systemd/journald.conf.pacnew",
        "resolv.conf.pacsave",
    ] {
        let p = etc.join(normal);
        assert!(
            !validate::is_protected_pac_path(etc, &p),
            "unexpected protected flag for {}",
            p.display()
        );
    }
}

#[test]
fn passive_scans_and_protected_reviews_never_open_a_leaf() {
    let dir = create_unique_stage_dir("pac-watch").unwrap();
    let root = &dir.0;
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    for path in [
        "shadow",
        "shadow.pacnew",
        "pam.d/login.pacsave",
        "wireguard/demo.conf.pacnew",
        "net/secret.conf.pacnew",
        "server.key.pacsave",
        "sample",
        "sample.pacnew",
        "mode.pacnew",
        "mode",
    ] {
        let file = public(root, path, format!("fixture-contents-{path}"));
        if path == "mode" {
            fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap()
        }
        inotify::add_watch(
            &watch,
            &file,
            inotify::WatchFlags::OPEN | inotify::WatchFlags::ACCESS,
        )
        .unwrap();
    }
    let mut buffer = [MaybeUninit::uninit(); 512];
    let mut events = inotify::Reader::new(watch, &mut buffer);
    let report = scan_pac_files_in(root);
    assert_eq!(report.entries.len(), 7);
    assert!(!report.incomplete());
    let serialized = serde_json::to_string(&report).unwrap();
    assert!(!serialized.contains("fixture-contents"));
    assert!(!serialized.contains("diff_text"));
    assert!(!serialized.contains("identical"));
    for mut entry in report.entries {
        if entry.relative_pac_path == "sample.pacnew" {
            continue;
        }
        if entry.relative_pac_path == "mode.pacnew" {
            assert_eq!(entry.access, PacFileAccess::Unavailable);
        } else {
            assert_eq!(entry.access, PacFileAccess::Protected);
        }
        entry.access = PacFileAccess::Compare;
        assert!(pair::Pair::read(root, &entry).is_err());
        assert!(validate_etc_pac_path(root, &entry.pac_path, None).is_err());
    }
    assert!(matches!(events.next(), Err(rustix::io::Errno::WOULDBLOCK)));
    // Positive control proves these descriptors actually report reads.
    let safe = item(root, "sample.pacnew");
    let files = pair::Pair::read(root, &safe).unwrap();
    assert_eq!(files.live(), Some("fixture-contents-sample"));
    assert_eq!(files.candidate(), "fixture-contents-sample.pacnew");
    assert!(events.next().is_ok());
}

#[test]
fn no_traversal_aliases_fifo_or_lost_directory_are_accepted() {
    let dir = create_unique_stage_dir("pac-names").unwrap();
    let root = &dir.0;
    let live = public(root, "real/base", "old");
    let file = public(root, "real/base.pacnew", "new");
    symlink(root.join("real"), root.join("alias")).unwrap();
    symlink(&file, root.join("symlink.pacnew")).unwrap();
    assert!(validate_etc_pac_path(root, &file, None).is_ok());
    for rel in [
        "alias/base.pacnew",
        "symlink.pacnew",
        "real/../real/base.pacnew",
        "real//base.pacnew",
        "real/./base.pacnew",
        "real/base.pacnew/",
        "real/base.pacnew/.",
    ] {
        assert!(
            validate_etc_pac_path(root, &root.join(rel), None).is_err(),
            "{rel}"
        );
    }
    for source in [&file, &live] {
        let other = root.join("second-name");
        fs::hard_link(source, &other).unwrap();
        assert!(validate_etc_pac_path(root, &file, None).is_err());
        assert_eq!(
            item(root, "real/base.pacnew").access,
            PacFileAccess::Unavailable
        );
        fs::remove_file(other).unwrap();
    }
    fs::remove_file(&live).unwrap();
    symlink(&file, &live).unwrap();
    assert!(validate_etc_pac_path(root, &file, None).is_err());
    fs::remove_file(&live).unwrap();
    mkfifoat(CWD, &live, Mode::from_raw_mode(0o644)).unwrap();
    assert!(validate_etc_pac_path(root, &file, None).is_err());
    assert_eq!(
        item(root, "real/base.pacnew").access,
        PacFileAccess::Unavailable
    );
    fs::remove_file(&live).unwrap();
    fs::set_permissions(root.join("real"), fs::Permissions::from_mode(0o777)).unwrap();
    assert!(validate_etc_pac_path(root, &file, None).is_err());
    assert!(scan_pac_files_in(&root.join("missing")).incomplete());
    assert!(scan_pac_files_in(&root.join("alias")).incomplete());
    assert!(scan_pac_files_in_with_limits(root, 0, 0).incomplete());
    assert!(scan_pac_files_in_with_limits(root, 0, 1).incomplete());
    assert!(scan_pac_files_in_with_limits(root, 0, 100).incomplete());
}

#[test]
fn refuse_forged_or_unrenderable_text_and_distinguish_orphans() {
    let dir = create_unique_stage_dir("pac-text").unwrap();
    let root = &dir.0;
    let path = public(root, "sample.pacsave", "candidate");
    let entry = item(root, "sample.pacsave");
    assert_eq!(entry.access, PacFileAccess::CandidateOnly);
    let files = pair::Pair::read(root, &entry).unwrap();
    assert!(files.live().is_none());
    assert_eq!(files.candidate(), "candidate");
    let mut forged = entry.clone();
    forged.kind = PacFileKind::Pacnew;
    assert!(pair::Pair::read(root, &forged).is_err());
    forged = entry.clone();
    forged.live_path = root.join("other");
    assert!(pair::Pair::read(root, &forged).is_err());
    forged = entry.clone();
    forged.relative_live_path = "other".into();
    assert!(pair::Pair::read(root, &forged).is_err());
    forged = entry.clone();
    forged.relative_pac_path = "other.pacsave".into();
    assert!(pair::Pair::read(root, &forged).is_err());
    for data in [
        b"x\0".to_vec(),
        vec![0xff],
        b"x\r\ny".to_vec(),
        "ab\u{202e}cd".as_bytes().to_vec(),
        vec![b'x'; 4097],
        vec![b'\n'; MAX_REVIEW_LINES + 1],
    ] {
        fs::write(&path, data).unwrap();
        assert!(matches!(
            pair::Pair::read(root, &entry),
            Err(PacReviewError::UnsupportedText)
        ));
    }
    fs::write(&path, vec![b'x'; MAX_REVIEW_BYTES + 1]).unwrap();
    assert_eq!(
        item(root, "sample.pacsave").access,
        PacFileAccess::Unavailable
    );
    assert!(pair::Pair::read(root, &entry).is_err());
    let invisible = public(root, "a\u{202e}b.pacnew", "sample");
    assert_eq!(item(root, "ab.pacnew").access, PacFileAccess::Unavailable);
    assert!(validate_etc_pac_path(root, &invisible, None).is_err());
}

#[test]
fn manually_embedded_credentials_hide_both_sides_including_the_diff() {
    let dir = create_unique_stage_dir("pac-inline").unwrap();
    let root = &dir.0;
    let safe = "Server = https://mirror.example.test/$repo/os/$arch\n";
    let a = public(root, "sample.conf", safe);
    let b = public(root, "sample.conf.pacnew", safe);
    let entry = item(root, "sample.conf.pacnew");
    assert_eq!(entry.access, PacFileAccess::Compare);
    assert!(pair::Pair::read(root, &entry).is_ok());
    for sample in [
        "URL=https://user:example@mirror.example.test",
        "Server=https://mirror.example.test/p?signature=example",
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "psk=example",
        "# client_Secret = example",
        "{\"api-key\":\"example\"}",
        "Authorization: Bearer example",
        "LOCAL_DB_PASSWORD=example",
        "access_token=example",
    ] {
        for path in [&a, &b] {
            fs::write(path, sample).unwrap();
            assert!(matches!(
                pair::Pair::read(root, &entry),
                Err(PacReviewError::ProtectedContent)
            ));
            fs::write(path, safe).unwrap();
        }
    }
}

#[test]
fn package_sources_protect_both_sides_including_commented_download_commands() {
    let dir = create_unique_stage_dir("pac-source").unwrap();
    let root = &dir.0;
    for live in [
        "pacman.conf",
        "pacman.d/mirrorlist",
        "pacman.d/custom/sources",
    ] {
        let candidate = format!("{live}.pacnew");
        let active = public(root, live, "[options]\nColor\n");
        let proposed = public(
            root,
            &candidate,
            "Server = //user:example@mirror.example.test/repo",
        );
        let entry = item(root, &candidate);
        assert!(matches!(
            pair::Pair::read(root, &entry),
            Err(PacReviewError::ProtectedContent)
        ));
        fs::write(&proposed, "Server = https://mirror.example.test/$repo\n").unwrap();
        assert!(pair::Pair::read(root, &entry).is_ok());
        fs::write(&active, "#XferCommand = curl -u example:example %u").unwrap();
        assert!(matches!(
            pair::Pair::read(root, &entry),
            Err(PacReviewError::ProtectedContent)
        ));
    }
}
