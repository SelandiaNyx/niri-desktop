//! Offline transaction fixtures. The injected transport only reads synthetic
//! files in a private workspace. No host app, Flatpak, DBus or Polkit calls.

use std::cell::{Cell, RefCell};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

use super::super::super::DetachedLaunchSpec;
use super::super::FlatpakPermission as Permission;
use super::*;
use crate::fs_safe::sockets::SocketWorkspace;

const ID: &str = "org.example.App";
const COMMIT: &str = "abcdef012345aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REF: &str = "app/org.example.App/x86_64/stable";
const CUSTOM: &str = "# untouched\n[Context]\nshared=ipc;network;\nfilesystems=home:ro;xdg-download:ro;\n[Environment]\nTOKEN=private-value\n";
fn row(scope: &str) -> String {
    format!("{ID}\tFixture\t1.0\tstable\tflathub\t{scope}\t1 MB\tx86_64\tabcdef012345\n")
}

struct Fake {
    _workspace: SocketWorkspace,
    store: Store,
    scope: Scope,
    rows: RefCell<String>,
    info: RefCell<Option<String>>,
    writes: RefCell<Vec<(Vec<String>, bool)>>,
    launches: RefCell<Vec<Vec<String>>>,
    ps: RefCell<Vec<String>>,
    exit: Cell<Result<(), Error>>,
    removing: Cell<bool>,
    ignore_edit: Cell<bool>,
    tamper: Cell<bool>,
}

impl Fake {
    fn new(scope: &str) -> Self {
        let ws = SocketWorkspace::new().unwrap();
        let store = Store {
            user: ws.path().join("user"),
            history: ws.path().join("history"),
        };
        Self {
            _workspace: ws,
            store,
            scope: Scope::from_installation(scope),
            rows: RefCell::new(row(scope)),
            info: RefCell::default(),
            writes: RefCell::default(),
            launches: RefCell::default(),
            ps: RefCell::default(),
            exit: Cell::new(Ok(())),
            removing: Cell::new(false),
            ignore_edit: Cell::new(false),
            tamper: Cell::new(false),
        }
    }
    fn app(&self) -> App {
        catalog(&self.rows.borrow())
            .unwrap()
            .into_iter()
            .find(|app| app.scope == self.scope && app.branch == "stable")
            .unwrap()
    }
    fn seed(&self) {
        fs::create_dir_all(self.store.user.join("overrides")).unwrap();
        fs::write(self.file(), CUSTOM).unwrap();
        fs::set_permissions(self.file(), fs::Permissions::from_mode(0o644)).unwrap();
    }
    fn file(&self) -> std::path::PathBuf {
        self.store.user.join("overrides").join(ID)
    }
    async fn review(&self) -> FlatpakReview {
        inspect(self, &self.store, &self.app()).await.unwrap()
    }
    async fn apply(&self, review: &FlatpakReview, action: Action) -> Result<Outcome, Error> {
        execute(self, &self.store, review, action).await
    }
}

impl Transport for Fake {
    async fn query(&self, args: Vec<String>) -> Result<String, Error> {
        match args[0].as_str() {
            "list" => {
                assert_eq!(args, ["list", "--app", LIST]);
                Ok(self.rows.borrow().clone())
            }
            "info" => {
                assert_eq!(
                    args,
                    [
                        "info",
                        &self.scope.as_flag().unwrap(),
                        "--show-ref",
                        "--show-commit",
                        "--show-permissions",
                        "--",
                        REF
                    ]
                );
                if let Some(value) = self.info.borrow().clone() {
                    return Ok(value);
                }
                let text = fs::read_to_string(self.file()).unwrap_or_default();
                if self.tamper.get() && text.contains("!network") {
                    fs::write(self.file(), "[Context]\nshared=ipc;\n").unwrap();
                }
                let details = if self.ignore_edit.get() {
                    CUSTOM
                } else {
                    &text
                };
                let details = details.trim_start_matches("# untouched\n");
                Ok(format!("{REF} {COMMIT}\n{details}"))
            }
            "ps" => {
                assert_eq!(args, ["ps", PS]);
                self.ps.borrow_mut().pop().ok_or(Error::Unavailable)
            }
            _ => panic!("unexpected request"),
        }
    }
    async fn mutate(&self, args: Vec<String>, system: bool) -> Result<(), Error> {
        self.writes.borrow_mut().push((args, system));
        if self.removing.get() {
            let mut rows = self.rows.borrow_mut();
            *rows = rows
                .lines()
                .filter(|r| Scope::from_installation(r.split('\t').nth(5).unwrap()) != self.scope)
                .map(|line| format!("{line}\n"))
                .collect();
        }
        self.exit.get()
    }
    fn scoped(&self) -> bool {
        false
    }
    fn launch(&self, spec: DetachedLaunchSpec) -> Result<(), Error> {
        assert_eq!(spec.program, "flatpak");
        self.launches.borrow_mut().push(spec.args);
        Ok(())
    }
}

#[test]
fn strict_catalog_never_promotes_unknown_or_partial_targets() {
    let good = row("system (drive-2)");
    assert_eq!(
        catalog(&good).unwrap()[0].scope,
        Scope::Named("drive-2".into())
    );
    for unknown in [
        row(""),
        row("custom"),
        row("system (../bad)"),
        row("system (--root)"),
        row("user "),
    ] {
        let apps = catalog(&(good.clone() + &unknown)).unwrap();
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[1].scope, Scope::Unknown);
        assert_eq!(apps[1].check(), Err(Error::Unsupported));
    }
    for bad in [
        good.replace(ID, "-bad.Id"),
        good.replace(ID, " org.example.App"),
        good.replace("stable", "../beta"),
        good.replace("x86_64", ""),
        good.replace("abcdef012345", "abcdef0123456"),
        good.replace("1 MB", "1\t2"),
        format!("{good}{good}"),
        good.repeat(1025),
    ] {
        assert_eq!(catalog(&bad), Err(Error::Unsupported));
    }
}

#[tokio::test]
async fn unknown_installations_block_shared_edits_and_batch_work_only() {
    let io = Fake::new("user");
    io.rows
        .borrow_mut()
        .push_str(&row("custom").replace(ID, "org.example.Other"));
    let report = list(&io).await.unwrap();
    assert!(!report.can_update());
    assert_eq!(update(&io, &report).await, Err(Error::Unsupported));
    assert!(io.writes.borrow().is_empty());
    assert!(io.review().await.editable());
    io.rows.borrow_mut().push_str(&row("custom"));
    assert!(!io.review().await.editable());
}

#[tokio::test]
async fn confirms_and_removes_only_the_selected_installation() {
    for scope in ["user", "system", "system (extra)"] {
        let io = Fake::new(scope);
        *io.rows.borrow_mut() = row("user")
            + &row("system")
            + &row("system (extra)")
            + &row("user").replace("stable", "beta");
        let reviewed = io.review().await;
        assert_eq!(reviewed.peers().len(), 4);
        io.removing.set(true);
        // The fake deliberately removes every branch in the selected scope.
        // A missing sibling must surface as inconsistent post-state.
        let result = io.apply(&reviewed, Action::Uninstall).await;
        if scope == "user" {
            assert!(matches!(result, Err(Error::Readback)))
        } else {
            assert!(matches!(result,Ok(Outcome::Removed(report)) if report.apps.len()==3))
        }
        let calls = io.writes.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1, scope != "user");
        assert_eq!(
            calls[0].0,
            [
                "uninstall",
                &io.scope.as_flag().unwrap(),
                "--app",
                "--no-related",
                "--noninteractive",
                "-y",
                "--",
                REF
            ]
        );
    }
}

#[tokio::test]
async fn changed_scope_peer_commit_and_wrong_info_block_all_actions() {
    let io = Fake::new("system");
    let before = io.review().await;
    io.rows.borrow_mut().push_str(&row("user"));
    assert!(matches!(
        io.apply(&before, Action::Uninstall).await,
        Err(Error::Changed)
    ));
    *io.rows.borrow_mut() = row("system");
    for changed in [
        format!("{REF} {}\n", "b".repeat(64)),
        format!("{REF} {}\n", COMMIT.replace("aaaa", "bbbb")),
        format!("app/{ID}/x86_64/beta {COMMIT}\n"),
    ] {
        *io.info.borrow_mut() = Some(changed);
        assert!(matches!(
            io.apply(&before, Action::Launch).await,
            Err(Error::Changed)
        ));
    }
    assert!(io.writes.borrow().is_empty() && io.launches.borrow().is_empty());
}

#[tokio::test]
async fn permissions_preserve_unknown_fields_and_undo_redo_across_reviews() {
    let io = Fake::new("system");
    io.seed();
    io.rows.borrow_mut().push_str(&row("user"));
    let before = io.review().await;
    assert!(before.permissions().home_read_only);
    assert!(!before.permissions().raw_effective.contains("private-value"));
    assert!(!before.permissions().raw_overrides.contains("private-value"));
    let next = io
        .apply(&before, Action::Set(Permission::Network, false))
        .await
        .unwrap();
    assert!(matches!(next,Outcome::Permissions(p) if !p.permissions().network));
    let changed = CUSTOM.replace(";network;", ";!network;");
    assert_eq!(fs::read_to_string(io.file()).unwrap(), changed);
    assert_eq!(fs::metadata(io.file()).unwrap().mode() & 0o777, 0o644);
    let history = fs::read_dir(&io.store.history)
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(history.metadata().unwrap().mode() & 0o777, 0o600);
    for (redo, expected) in [(false, CUSTOM), (true, &changed)] {
        let current = io.review().await;
        assert_eq!(current.undo_is_redo(), Some(redo));
        io.apply(&current, Action::Undo).await.unwrap();
        assert_eq!(fs::read_to_string(io.file()).unwrap(), expected);
    }
    io.apply(&io.review().await, Action::Reset).await.unwrap();
    assert_eq!(
        fs::read_to_string(io.file()).unwrap(),
        "# untouched\n[Context]\nfilesystems=xdg-download:ro;\n[Environment]\nTOKEN=private-value\n"
    );
    assert!(io.writes.borrow().is_empty());
}

#[tokio::test]
async fn creation_undo_removes_only_our_unchanged_file() {
    let io = Fake::new("user");
    io.apply(&io.review().await, Action::Set(Permission::Network, true))
        .await
        .unwrap();
    assert_eq!(
        fs::read_to_string(io.file()).unwrap(),
        "[Context]\nshared=network;\n"
    );
    let review = io.review().await;
    fs::write(io.file(), "[Context]\nshared=network;ipc;\n").unwrap();
    assert!(matches!(
        io.apply(&review, Action::Undo).await,
        Err(Error::Changed)
    ));
    assert_eq!(io.review().await.undo_is_redo(), None);
    fs::write(io.file(), "[Context]\nshared=network;\n").unwrap();
    io.apply(&io.review().await, Action::Undo).await.unwrap();
    assert!(!io.file().exists());
}

#[tokio::test]
async fn rollback_on_mismatched_effective_permissions_preserves_external_edits() {
    let io = Fake::new("user");
    io.seed();
    let action = Action::Set(Permission::Network, false);
    io.ignore_edit.set(true);
    assert!(matches!(
        io.apply(&io.review().await, action).await,
        Err(Error::RolledBack)
    ));
    assert_eq!(fs::read_to_string(io.file()).unwrap(), CUSTOM);
    io.tamper.set(true);
    assert!(matches!(
        io.apply(&io.review().await, action).await,
        Err(Error::Readback)
    ));
    assert_eq!(
        fs::read_to_string(io.file()).unwrap(),
        "[Context]\nshared=ipc;\n"
    );
}

#[tokio::test]
async fn unsafe_override_is_never_replaced_and_real_permissions_still_display() {
    let io = Fake::new("user");
    io.seed();
    let other = io.store.user.join("elsewhere");
    fs::rename(io.file(), &other).unwrap();
    for link in [true, false] {
        if link {
            symlink(&other, io.file()).unwrap()
        } else {
            fs::hard_link(&other, io.file()).unwrap()
        }
        let review = io.review().await;
        assert!(!review.editable());
        assert!(review.permissions().network);
        assert!(matches!(
            io.apply(&review, Action::Reset).await,
            Err(Error::UnsafeOverride)
        ));
        assert_eq!(fs::read_to_string(&other).unwrap(), CUSTOM);
        fs::remove_file(io.file()).unwrap();
    }
}

#[tokio::test]
async fn launch_is_pinned_and_only_fresh_instances_are_evidence() {
    let io = Fake::new("system (extra)");
    let live = format!("123\t{ID}\tx86_64\tstable\tabcdef012345\n");
    let reviewed = io.review().await;
    *io.ps.borrow_mut() = vec![live.clone(), String::new()];
    assert!(matches!(
        io.apply(&reviewed, Action::Launch).await,
        Ok(Outcome::Launch { new_instance: true })
    ));
    assert_eq!(
        io.launches.borrow()[0],
        [
            "run",
            "--installation=extra",
            &format!("--commit={COMMIT}"),
            REF
        ]
    );
    *io.ps.borrow_mut() = vec![live.clone(), live];
    assert!(matches!(
        io.apply(&reviewed, Action::Launch).await,
        Ok(Outcome::Launch {
            new_instance: false
        })
    ));
}

#[tokio::test]
async fn cancelled_or_ineffective_commands_do_not_display_success() {
    let io = Fake::new("system");
    let reviewed = io.review().await;
    assert!(matches!(
        io.apply(&reviewed, Action::Uninstall).await,
        Err(Error::Readback)
    ));
    io.exit.set(Err(Error::Cancelled));
    assert!(matches!(
        io.apply(&reviewed, Action::Uninstall).await,
        Err(Error::Cancelled)
    ));
    assert_eq!(
        Error::from(crate::polkit::PkexecError::Dismissed),
        Error::Cancelled
    );
    assert_eq!(
        Error::from(crate::polkit::PkexecError::AuthOrExecFailed(String::new())),
        Error::Denied
    );
}

#[tokio::test]
async fn only_confirmed_installations_are_updated_once() {
    let io = Fake::new("system");
    let old = list(&io).await.unwrap();
    io.rows
        .borrow_mut()
        .push_str(&(row("user") + &row("system (extra)") + &row("user").replace("stable", "beta")));
    assert_eq!(update(&io, &old).await, Err(Error::Changed));
    let report = list(&io).await.unwrap();
    assert_eq!(update(&io, &report).await, Ok(report));
    let calls = io.writes.borrow();
    assert_eq!(calls.len(), 3);
    for ((args, system), flag) in calls
        .iter()
        .zip(["--user", "--system", "--installation=extra"])
    {
        assert_eq!(args, &["update", flag, "--noninteractive", "-y"]);
        assert_eq!(*system, flag != "--user");
    }
}

#[tokio::test]
async fn busy_or_aliased_history_does_not_change_files_or_directory_modes() {
    use crate::managed_file::{DirectoryLock, open_dir};
    let mut io = Fake::new("user");
    io.seed();
    fs::set_permissions(&io.store.user, fs::Permissions::from_mode(0o755)).unwrap();
    io.store.history = io.store.user.clone();
    assert!(!io.review().await.editable());
    assert_eq!(fs::metadata(&io.store.user).unwrap().mode() & 0o777, 0o755);
    io.store.history = io._workspace.path().join("history");
    fs::create_dir(&io.store.history).unwrap();
    fs::set_permissions(&io.store.history, fs::Permissions::from_mode(0o700)).unwrap();
    let lock = DirectoryLock::acquire(open_dir(&io.store.history).unwrap()).unwrap();
    let review = io.review().await;
    assert!(matches!(
        io.apply(&review, Action::Reset).await,
        Err(Error::Busy)
    ));
    drop(lock);
    assert_eq!(fs::read_to_string(io.file()).unwrap(), CUSTOM);
}

#[tokio::test]
async fn changed_backup_is_not_replayed_after_confirmation() {
    let io = Fake::new("system");
    io.seed();
    io.apply(&io.review().await, Action::Reset).await.unwrap();
    let reviewed = io.review().await;
    let current = fs::read_to_string(io.file()).unwrap();
    let backup = fs::read_dir(&io.store.history)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let contents = fs::read_to_string(&backup).unwrap();
    fs::write(&backup, contents.replace("private-value", "changed-value")).unwrap();
    assert!(matches!(
        io.apply(&reviewed, Action::Undo).await,
        Err(Error::Changed)
    ));
    assert_eq!(io.review().await.undo_is_redo(), None);
    assert_eq!(fs::read_to_string(io.file()).unwrap(), current);
}

#[tokio::test]
async fn disabled_or_inherited_switch_does_not_write_a_misleading_override() {
    let io = Fake::new("system");
    *io.info.borrow_mut() = Some(format!(
        "{REF} {COMMIT}\n[Context]\ndevices=all;\nfilesystems=host:ro;\n"
    ));
    let review = io.review().await;
    for perm in [Permission::DriGpu, Permission::FsHome] {
        assert!(review.permissions().value(perm) && review.permissions().inherited(perm));
        assert!(matches!(
            io.apply(&review, Action::Set(perm, false)).await,
            Err(Error::Unsupported)
        ));
    }
    assert!(!io.file().exists());
}
