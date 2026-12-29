//! Independent static-policy and reversible-storage tests. The latter uses
//! only a synthetic user document. Real /etc, helpers and Polkit are never
//! opened or invoked. This fixture can only construct a private in-crate mock.

use std::fs;

use super::*;
use crate::arch_maintenance::pac_files::tests::{item, public};
use crate::system_ops::{TempStageDir, create_unique_stage_dir};

fn policy(old: &str, new: &str, live: &str, kind: PacFileKind) -> Option<SystemTarget> {
    let dir = create_unique_stage_dir("pac-policy").unwrap();
    let root = &dir.0;
    public(root, "test.conf", old);
    public(root, "test.conf.pacnew", new);
    let mut metadata = item(root, "test.conf.pacnew");
    let pair = Pair::read(root, &metadata).unwrap();
    // Switch only the lexical policy arguments; no actual system path I/O.
    metadata.live_path = live.into();
    metadata.kind = kind;
    metadata.pac_path = format!("{}{}", live, kind.suffix()).into();
    eligible_target(&metadata, &pair)
}

#[test]
fn only_approved_exact_additions_pass_both_directions() {
    let live = SystemTarget::VirtualMemory.path();
    let before = "# local note\nvm.swappiness = 63\n";
    let after = "# local note\nvm.swappiness = 63\nvm.max_map_count = 65536\n";
    let check = |new: &str| policy(before, new, live, PacFileKind::Pacnew);
    assert_eq!(check(after), Some(SystemTarget::VirtualMemory));
    for bad in [
        before,
        "",
        "# local note\nvm.swappiness = 62\n",
        "vm.swappiness = 63\nvm.max_map_count = 65536\n",
        "# local note\nvm.swappiness = 63\nvm.max_map_count = 3\n",
        "# local note\nvm.swappiness = 63\nvm.swappiness = 20\n",
        "# local note\nvm.swappiness = 63\nfs.some_setting = 20\n",
    ] {
        assert_eq!(check(bad), None, "{bad}");
    }
    for bad in [
        "/etc/other.conf",
        "/etc//sysctl.d/99-niridesk-studio.conf",
        "/etc/./sysctl.d/99-niridesk-studio.conf",
        "/etc/sysctl.d/../sysctl.d/99-niridesk-studio.conf",
    ] {
        assert_eq!(policy(before, after, bad, PacFileKind::Pacnew), None);
    }
    assert_eq!(policy(before, after, live, PacFileKind::Pacsave), None);
    assert_eq!(
        policy(
            "127.0.0.1 localhost\n",
            "127.0.0.1 localhost\n192.0.2.1 example.test\n",
            SystemTarget::Hosts.path(),
            PacFileKind::Pacnew
        ),
        None
    );
    assert!(retains_original("a\nb\n", "pre\na\nmid\nb\nend\n"));
    assert!(!retains_original("a\na\n", "a\nb\n"));
    assert!(!retains_original("a\nb\n", "b\na\n"));
    assert!(!retains_original("a", "a\n"));
}

fn document() -> (TempStageDir, PacFileReview) {
    let dir = create_unique_stage_dir("pac-document").unwrap();
    let root = &dir.0;
    let xdg = root.join("config");
    public(root, "config/zed/settings.json", "{\n}\n");
    public(
        root,
        "config/zed/settings.json.pacnew",
        "{\n  \"feature\": true\n}\n",
    );
    let entry = item(root, "config/zed/settings.json.pacnew");
    let pair = Pair::read(root, &entry).unwrap();
    let manager = ConfigFilesManager::new(xdg.join("niri"), &xdg, root.join("history"))
        .with_home_dir(root)
        .with_etc_root(root.join("etc"));
    let document = manager.open_document("app.zed").unwrap();
    assert!(document.exists() && !document.entry().requires_polkit && !document.entry().read_only);
    assert_eq!(document.entry().path, entry.live_path);
    assert_eq!(document.text(), pair.live().unwrap());
    // Only the test constructs approval for an unprivileged user file.
    assert!(eligible_target(&entry, &pair).is_none());
    let review = PacFileReview::assemble(&entry, pair, Some(Approved { manager, document }));
    (dir, review)
}

#[tokio::test]
async fn commit_keeps_candidate_and_undo_requires_the_exact_saved_revision() {
    let (dir, review) = document();
    let live = &review.0.entry.live_path;
    let pac = &review.0.entry.pac_path;
    assert!(review.diff().contains("+  \"feature\": true"));
    let undo = review.apply_in(&dir.0).await.unwrap();
    assert_eq!(fs::read_to_string(live).unwrap(), review.candidate());
    assert_eq!(fs::read_to_string(pac).unwrap(), review.candidate());
    assert_eq!(undo.original(), review.live().unwrap());
    // A normal package update must not invalidate the inverse of a
    // successfully installed live file or be reverted along with that file.
    fs::write(pac, "external package replacement").unwrap();
    undo.undo().await.unwrap();
    assert_eq!(fs::read_to_string(live).unwrap(), review.live().unwrap());
    assert_eq!(
        fs::read_to_string(pac).unwrap(),
        "external package replacement"
    );
    assert!(undo.undo().await.is_err());

    let (dir, review) = document();
    let undo = review.apply_in(&dir.0).await.unwrap();
    fs::write(&review.0.entry.live_path, "external edit").unwrap();
    assert!(undo.undo().await.is_err());
    assert_eq!(
        fs::read_to_string(&review.0.entry.live_path).unwrap(),
        "external edit"
    );
}

#[tokio::test]
async fn reviewed_bytes_bind_both_inodes_and_never_create_a_backup_on_conflict() {
    for change in ["candidate", "live", "links", "mode", "parent"] {
        let (dir, review) = document();
        let live = &review.0.entry.live_path;
        let pac = &review.0.entry.pac_path;
        match change {
            "candidate" | "live" => {
                let which = if change == "live" { live } else { pac };
                let replacement = public(&dir.0, "replaced", fs::read(which).unwrap());
                fs::rename(replacement, which).unwrap();
            }
            "links" => fs::hard_link(pac, dir.0.join("alias")).unwrap(),
            "mode" => {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(live, fs::Permissions::from_mode(0o600)).unwrap();
            }
            _ => {
                let folder = live.parent().unwrap();
                fs::rename(folder, dir.0.join("renamed")).unwrap();
                fs::create_dir(folder).unwrap();
            }
        }
        assert!(
            matches!(review.apply_in(&dir.0).await, Err(PacReviewError::Changed)),
            "{change}"
        );
        assert!(!dir.0.join("history").exists());
    }
}

#[tokio::test]
async fn compare_only_is_never_a_write_capability() {
    let dir = create_unique_stage_dir("pac-read").unwrap();
    let root = &dir.0;
    let file = public(root, "ordinary.pacsave", "old");
    let entry = item(root, "ordinary.pacsave");
    let pair = Pair::read(root, &entry).unwrap();
    let review = PacFileReview::assemble(&entry, pair, None);
    assert!(!review.can_apply());
    assert!(matches!(
        review.apply().await,
        Err(PacReviewError::CompareOnly)
    ));
    assert_eq!(fs::read_to_string(&file).unwrap(), "old");
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn permission_errors_are_distinct_and_content_free() {
    use PacReviewError::*;
    for (code, expected) in [
        ("config-authorization-cancelled", Cancelled),
        ("config-helper-unavailable", HelperMissing),
        (
            "never relay candidate contents or helper diagnostics",
            Rejected,
        ),
    ] {
        assert_eq!(
            PacReviewError::from(SystemOpsError::PermissionDenied(code.into())),
            expected
        );
    }
    assert_eq!(
        PacReviewError::from(SystemOpsError::Io(ErrorKind::TimedOut.into())),
        Unconfirmed
    );
    assert_eq!(
        PacReviewError::from(SystemOpsError::Io(ErrorKind::WouldBlock.into())),
        Changed
    );
}
