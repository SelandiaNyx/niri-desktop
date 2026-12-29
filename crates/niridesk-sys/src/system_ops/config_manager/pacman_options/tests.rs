//! Isolated settings controls and receipt tests. No actual administrative
//! command. Alternate roots are allowed to preflight, never to commit.

use super::*;
use crate::system_ops::{TempStageDir, create_unique_stage_dir};
use niridesk_config::{
    history::History,
    proof::{self, Operation},
};
use std::{fs, io::ErrorKind, os::unix::fs::PermissionsExt, path::PathBuf};

const MIRROR: &str = "Server = https://host.example/arch/$repo/os/$arch\n";
const CONF: &str =
    "[options]\r\n#Color\r\nArchitecture = auto\r\n[extra]\r\nInclude = /etc/pacman.d/mirrorlist";
const DIRECT: &str =
    "[options]\n# Color\n[extra]\nServer = https://host.example/arch/$repo/os/$arch\n";

struct Fixture {
    _temp: TempStageDir,
    root: PathBuf,
    manager: ConfigFilesManager,
}

impl Fixture {
    fn new() -> Self {
        let dir = create_unique_stage_dir("nd-options").unwrap();
        let root = dir.0.join("etc fixture $ x %");
        fs::create_dir_all(root.join("pacman.d")).unwrap();
        let manager =
            ConfigFilesManager::new(dir.0.join("niri"), dir.0.join("xdg"), dir.0.join("journal"))
                .with_etc_root(&root);
        Self {
            _temp: dir,
            root,
            manager,
        }
    }
    fn write(&self, path: &str, body: &str) {
        let path = self.root.join(path);
        fs::write(&path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    fn workspace(&self) -> Workspace {
        Workspace::open_in(self.manager.clone()).unwrap()
    }
    fn simulate_receipt(&self, original: &str) {
        let current = self.manager.open_document(TARGET.id()).unwrap();
        let store = self.manager.journal(&current.0.key, true).unwrap().unwrap();
        let history = History::begin(
            &store,
            TARGET.id(),
            crate::fs_safe::effective_uid(),
            &proof::new_nonce().unwrap(),
        )
        .unwrap();
        history
            .prepare(
                Operation::Save,
                &proof::new_nonce().unwrap(),
                Some(original),
            )
            .unwrap()
            .complete(&current.0.version)
            .unwrap();
    }
}

#[tokio::test]
async fn successful_preflight_never_includes_sources_and_cannot_commit_a_fixture() {
    let fx = Fixture::new();
    fx.write("pacman.conf", DIRECT);
    let ws = fx.workspace();
    assert_eq!(ws.preview(), ["2  # Color"]);
    let state = ws.status().unwrap();
    assert_eq!(state.values.parallel_downloads, 1);
    assert!(!state.values.color && !state.explicit_downloads && !state.uses_mirrorlist);
    assert!(ws.review(state.values).await.is_err());
    for invalid in [0, MAX_DOWNLOADS + 1, u32::MAX] {
        assert!(
            ws.review(Values {
                parallel_downloads: invalid,
                color: true
            })
            .await
            .is_err()
        );
    }
    let desired = Values {
        parallel_downloads: 8,
        color: true,
    };
    let change = ws.review(desired).await.unwrap();
    assert_eq!(change.desired(), desired);
    assert!(!change.is_undo());
    assert_eq!(
        change.diff(),
        "+ 2  ParallelDownloads = 8\n- 2  # Color\n+ 3   Color\n"
    );
    assert!(!change.diff().contains("host.example"));
    assert!(matches!(
        change.apply().await,
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert_eq!(
        fs::read_to_string(fx.root.join("pacman.conf")).unwrap(),
        DIRECT
    );
}

#[tokio::test]
async fn include_replacement_aborts_the_already_reviewed_edit() {
    let fx = Fixture::new();
    fx.write("pacman.conf", CONF);
    fx.write("pacman.d/mirrorlist", MIRROR);
    let ws = fx.workspace();
    assert!(ws.status().unwrap().uses_mirrorlist);
    let change = ws
        .review(Values {
            parallel_downloads: 5,
            color: true,
        })
        .await
        .unwrap();
    assert!(change.diff().contains("+ 2  ParallelDownloads = 5"));
    fx.write("pacman.d/new", MIRROR);
    fs::rename(
        fx.root.join("pacman.d/new"),
        fx.root.join("pacman.d/mirrorlist"),
    )
    .unwrap();
    assert!(
        matches!(change.apply().await,Err(SystemOpsError::Io(e)) if e.kind()==ErrorKind::AlreadyExists)
    );
    assert_eq!(
        fs::read_to_string(fx.root.join("pacman.conf")).unwrap(),
        CONF
    );
    assert!(!fx.manager.backups_root.exists());
}

#[tokio::test]
async fn undo_removes_only_real_additions_and_rejects_private_journal_data() {
    let fx = Fixture::new();
    fx.write(
        "pacman.conf",
        &DIRECT.replace("# Color", "ParallelDownloads = 8\n Color"),
    );
    fx.simulate_receipt(DIRECT);
    let ws = fx.workspace();
    assert!(ws.can_undo());
    let undo = ws.review_undo().await.unwrap();
    assert!(undo.is_undo());
    assert_eq!(
        undo.desired(),
        Values {
            parallel_downloads: 1,
            color: false
        }
    );
    assert_eq!(
        undo.diff(),
        "- 2  ParallelDownloads = 8\n- 3   Color\n+ 2  # Color\n"
    );
    for old in [
        DIRECT.replace("host.example", "replacement.example"),
        DIRECT.replace("host.example", "private@host.example"),
        format!("# Authorization: Basic demo\n{DIRECT}"),
    ] {
        fx.simulate_receipt(&old);
        let changed = fx.workspace();
        assert!(!changed.can_undo());
        assert!(changed.review_undo().await.is_err());
    }
}

#[tokio::test]
async fn bounded_control_preview_never_confuses_local_rows_with_effective_values() {
    let fx = Fixture::new();
    assert_eq!(fx.workspace().status(), Err(Issue::Missing));
    fx.write("pacman.conf", CONF);
    assert_eq!(fx.workspace().status(), Err(Issue::UnsafeInclude));
    let unknown = format!(
        "[options]\nParallelDownloads = 9\n{}\nInclude = /etc/custom\n[extra]\nServer = ignore",
        "#Color\n".repeat(32)
    );
    fx.write("pacman.conf", &unknown);
    let preview = fx.workspace();
    assert_eq!(preview.status(), Err(Issue::UnsupportedConfig));
    assert_eq!(preview.preview().len(), PREVIEW_ROWS);
    assert!(preview.preview_is_partial());
    assert!(
        !preview
            .preview()
            .iter()
            .any(|s| s.contains("custom") || s.contains("Server"))
    );
    assert!(
        preview
            .review(Values {
                parallel_downloads: 6,
                color: false
            })
            .await
            .is_err()
    );
    fx.write(
        "pacman.conf",
        &DIRECT.replace("host.example", "user:pass@host.example"),
    );
    assert!(matches!(
        Workspace::open_in(fx.manager.clone()),
        Err(Issue::PrivateFields)
    ));
}

#[test]
fn no_unexpected_diff_line_is_ever_disclosed() {
    for after in [
        DIRECT.replace("host.example", "attacker.example"),
        DIRECT.replace("# Color", "XferCommand = anything"),
        DIRECT.replace("# Color", "Color\nSigLevel = Never"),
        format!("{DIRECT}# unknown\n"),
    ] {
        assert!(changed_lines(DIRECT, &after).is_err());
    }
}
