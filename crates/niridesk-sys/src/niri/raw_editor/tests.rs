//! Isolated checks for raw KDL repair, reference changes, stale approvals
//! and exact single-document undo. The compositor is never contacted.

use super::*;
use crate::system_ops::{TempStageDir, command_in_path, create_unique_stage_dir};
use std::{fs, os::unix::fs::symlink};

const ROOT: &str = "niri.config";
const LOCAL: &str = "niri.local";
const MAIN: &str = "include optional=true \"conf/local.kdl\"\n";
const BASE: &str = "layout { gaps 4; }\n";
const NEXT: &str = "layout { gaps 8; }\n";
const BIND: &str = "binds { Mod+P allow-when-locked=true { spawn-sh \"test\"; }; }\n";
const START: &str = "spawn-at-startup \"private-command\"\n";

struct Fixture {
    scratch: TempStageDir,
    root: PathBuf,
    manager: ConfigFilesManager,
}

impl Fixture {
    fn new(config: &str) -> Self {
        let scratch = create_unique_stage_dir("nd-raw-kdl").unwrap();
        let root = scratch.0.join("checkout & $' %");
        fs::create_dir_all(root.join("conf")).unwrap();
        fs::write(root.join("config.kdl"), config).unwrap();
        let install = scratch.0.join("niri");
        symlink(&root, &install).unwrap();
        let manager = ConfigFilesManager::new(install, &scratch.0, scratch.0.join("history"));
        Self {
            scratch,
            root,
            manager,
        }
    }
    fn doc(&self, id: &str) -> ConfigDocument {
        self.manager.open_document(id).unwrap()
    }
    async fn review(&self, id: &str, next: Option<&str>) -> Review {
        Review::prepare(&self.manager, &self.doc(id), next.map(String::from))
            .await
            .unwrap()
    }
    fn put(&self, path: &str, text: &str) {
        fs::write(self.root.join(path), text).unwrap();
    }
    fn replace(&self, path: &str, text: &str) {
        self.put("twin", text);
        fs::rename(self.root.join("twin"), self.root.join(path)).unwrap();
    }
}

#[tokio::test]
async fn unsafe_aliases_escapes_loops_and_missing_requirements_never_reach_the_validator() {
    let fx = Fixture::new(MAIN);
    let doc = fx.doc(ROOT);
    fx.put("conf/next.kdl", BASE);
    symlink("next.kdl", fx.root.join("conf/alias.kdl")).unwrap();
    fs::hard_link(
        fx.root.join("conf/next.kdl"),
        fx.root.join("conf/alias2.kdl"),
    )
    .unwrap();
    for body in [
        "include \"../outside.kdl\"",
        "include \"/outside.kdl\"",
        "include optional=true \"~/.config/niri/config.kdl\"",
        "include \"conf/alias.kdl\"",
        "include \"conf/alias2.kdl\"",
        "include \"config.kdl\"",
        "include \"conf/missing.kdl\"",
        "include optional=true optional=false \"conf/local.kdl\"",
        "include optional=true \"conf//local.kdl\"",
        "include optional=true \"conf/local.kdl\"\ninclude optional=true \"conf/local.kdl\"",
    ] {
        assert!(
            Plan::capture(&fx.manager, &doc, Some(body)).is_err(),
            "{body}"
        );
        assert!(fx.manager.save_document(&doc, body).await.is_err());
    }
    assert_eq!(fx.doc(ROOT).text(), MAIN);
    assert!(!fx.doc(ROOT).can_undo());
}

#[tokio::test]
async fn malformed_owned_text_can_be_repaired_and_unsafe_inverse_cannot_be_replayed() {
    if !command_in_path("niri") {
        return;
    }
    let fx = Fixture::new(MAIN);
    fx.put("conf/local.kdl", "layout {\n");
    let review = fx.review(LOCAL, Some(NEXT)).await;
    assert!(review.included());
    assert_eq!(
        review.linked_destination(),
        Some(fx.root.join("conf/local.kdl").as_path())
    );
    let (after, observed) = review.apply(&fx.manager, None, true).await.unwrap();
    assert!(!observed);
    assert_eq!(after.text(), NEXT);
    assert_eq!(after.undo_text(), Some(Some("layout {\n")));
    assert!(Review::prepare(&fx.manager, &after, None).await.is_err());
    assert_eq!(fx.doc(LOCAL).text(), NEXT);
}

#[tokio::test]
async fn include_changes_bind_new_and_detached_peers_and_negative_slots() {
    if !command_in_path("niri") {
        return;
    }
    let fx = Fixture::new(MAIN);
    fx.put("conf/local.kdl", BASE);
    fx.put("conf/start.kdl", START);
    let proposal = "include \"conf/start.kdl\"\ninclude optional=true \"conf/extra.kdl\"\n";
    let stale = fx.review(ROOT, Some(proposal)).await;
    assert!(stale.warning().references && stale.warning().startup);
    fx.replace("conf/start.kdl", START);
    assert!(stale.apply(&fx.manager, None, true).await.is_err());
    let stale = fx.review(ROOT, Some(proposal)).await;
    fx.put("conf/extra.kdl", "// late\n");
    assert!(stale.apply(&fx.manager, None, true).await.is_err());
    let stale = fx.review(ROOT, Some(proposal)).await;
    fx.replace("conf/local.kdl", BASE);
    assert!(stale.apply(&fx.manager, None, true).await.is_err());
    assert_eq!(fx.doc(ROOT).text(), MAIN);
    let denied = fx.review(ROOT, Some(proposal)).await;
    assert!(denied.apply(&fx.manager, None, false).await.is_err());
    let commit = fx.review(ROOT, Some(proposal)).await;
    commit.apply(&fx.manager, None, true).await.unwrap();
    let undo = fx.review(ROOT, None).await;
    assert!(undo.warning().references);
    fx.replace("conf/local.kdl", BASE);
    assert!(undo.apply(&fx.manager, None, true).await.is_err());
    assert_eq!(fx.doc(ROOT).text(), proposal);
    let undo = fx.review(ROOT, None).await;
    assert_eq!(
        undo.apply(&fx.manager, None, true).await.unwrap().0.text(),
        MAIN
    );
}

#[tokio::test]
async fn active_output_changes_in_fragments_and_includes_require_a_guarded_trial() {
    let fx = Fixture::new(MAIN);
    let output = "output \"fixture\" { off; }\n";
    fx.put("conf/local.kdl", output);
    fx.put("conf/screen.kdl", output);
    let mgr = &fx.manager;
    for (id, next) in [
        (LOCAL, NEXT),
        (ROOT, BASE),
        (ROOT, "include \"conf/screen.kdl\"\n"),
    ] {
        let result = Review::prepare(mgr, &fx.doc(id), Some(next.into())).await;
        assert!(result.is_err_and(|e| requires_display_trial(&e)));
        assert!(
            mgr.save_document(&fx.doc(id), next)
                .await
                .is_err_and(|e| requires_display_trial(&e))
        );
    }
    if !command_in_path("niri") {
        return;
    }
    let with_layout = format!("{output}{NEXT}");
    let ok = fx.review(LOCAL, Some(&with_layout)).await;
    assert!(!ok.warning().requires_confirmation());
    ok.apply(mgr, None, false).await.unwrap();
    assert_eq!(fx.doc(LOCAL).text(), with_layout);
    let dormant = fx.review("niri.displays", Some(output)).await;
    assert!(!dormant.included());
    dormant.apply(mgr, None, false).await.unwrap();
    let undo = fx.review("niri.displays", None).await;
    assert!(!undo.apply(mgr, None, false).await.unwrap().0.exists());
}

#[tokio::test]
async fn active_leaf_becoming_a_branch_binds_locked_actions_and_does_not_auto_approve_undo() {
    if !command_in_path("niri") {
        return;
    }
    let fx = Fixture::new(MAIN);
    fx.put("conf/local.kdl", BIND);
    fx.put("conf/more.kdl", BASE);
    let branch = "include \"more.kdl\"\n";
    let save = fx.review(LOCAL, Some(branch)).await;
    assert!(save.warning().references);
    let (next, _) = save.apply(&fx.manager, None, true).await.unwrap();
    assert!(next.niri_leaf().is_none());
    let undo = fx.review(LOCAL, None).await;
    assert!(undo.warning().locked && undo.warning().actions);
    assert!(undo.apply(&fx.manager, None, false).await.is_err());
    assert_eq!(fx.doc(LOCAL).text(), branch);
    let undo = fx.review(LOCAL, None).await;
    let restored = undo.apply(&fx.manager, None, true).await.unwrap().0;
    assert_eq!(restored.text(), BIND);
    assert!(restored.niri_leaf().is_some());
}

#[tokio::test]
async fn raw_and_structured_approvals_share_one_revision_and_undo_receipt() {
    if !command_in_path("niri") {
        return;
    }
    let fx = Fixture::new(MAIN);
    let mgr = &fx.manager;
    let empty = fx.doc(LOCAL);
    let raw = fx.review(LOCAL, Some(NEXT)).await;
    let structured = Edit::new(&empty, Some(BASE.into()));
    structured.apply(mgr, None).await.unwrap();
    assert!(raw.apply(mgr, None, false).await.is_err());
    let view = fx.doc(LOCAL);
    let stale = Edit::new(&view, None);
    let undo = fx.review(LOCAL, None).await;
    assert!(!undo.apply(mgr, None, false).await.unwrap().0.exists());
    assert!(stale.apply(mgr, None).await.is_err());
    assert!(!fx.doc(LOCAL).exists());
}

#[tokio::test]
async fn root_writes_and_undo_respect_the_same_display_lock_before_history_creation() {
    if !command_in_path("niri") {
        return;
    }
    use crate::managed_file::{DirectoryLock, open_dir};
    let fx = Fixture::new(BASE);
    let doc = fx.doc(ROOT);
    let review = fx.review(ROOT, Some(NEXT)).await;
    let trial = DirectoryLock::acquire(open_dir(&fx.root).unwrap()).unwrap();
    assert!(review.apply(&fx.manager, None, false).await.is_err());
    assert!(!fx.scratch.0.join("history").exists());
    assert!(doc.same_revision(&fx.doc(ROOT)));
    drop(trial);
    fx.review(ROOT, Some(NEXT))
        .await
        .apply(&fx.manager, None, false)
        .await
        .unwrap();
    let undo = fx.review(ROOT, None).await;
    let _trial = DirectoryLock::acquire(open_dir(&fx.root).unwrap()).unwrap();
    assert!(undo.apply(&fx.manager, None, false).await.is_err());
    assert_eq!(fx.doc(ROOT).text(), NEXT);
}

#[tokio::test]
async fn newly_active_display_files_cannot_be_removed_via_old_raw_undo() {
    if !command_in_path("niri") {
        return;
    }
    let fx = Fixture::new(BASE);
    let proposal = "output \"fixture\" { off; }\n";
    let pending = fx.review("niri.displays", Some(proposal)).await;
    let (dormant, _) = pending.apply(&fx.manager, None, true).await.unwrap();
    let reviewed = fx.review("niri.displays", None).await;
    fx.put(
        "config.kdl",
        "include optional=true \"conf/display-settings.kdl\"\n",
    );
    assert!(reviewed.apply(&fx.manager, None, true).await.is_err());
    let current = fx.doc("niri.displays");
    assert!(current.can_undo() && !current.same_revision(&dormant));
    assert!(
        Review::prepare(&fx.manager, &current, None)
            .await
            .is_err_and(|err| requires_display_trial(&err))
    );
    assert_eq!(fx.doc("niri.displays").text(), proposal);
}

#[test]
fn command_warnings_follow_shadowed_slots_and_environment_but_ignore_unrelated_edits() {
    let fx = Fixture::new(MAIN);
    fx.put("conf/local.kdl", BIND);
    let old = fx.doc(LOCAL);
    let check = |text: &str| {
        let review = Plan::capture(&fx.manager, &old, Some(text)).unwrap();
        review.after.effects.warning(&review.before.effects)
    };
    assert!(!check(&format!("{BIND}{NEXT}")).requires_confirmation());
    assert!(check(&format!("environment {{ PATH \"fixture\"; }}\n{BIND}")).locked);
    let startup = check(&format!("{BIND}{START}"));
    assert!(startup.startup && !startup.locked);
    let changed = check(&BIND.replace("test", "other"));
    assert!(changed.locked && changed.actions && !changed.startup);
    let shadow = format!("{BIND}binds {{ Mod+P {{ spawn \"shadow\"; }}; }}\n");
    fx.put("conf/local.kdl", &shadow);
    let old = fx.doc(LOCAL);
    let review = Plan::capture(&fx.manager, &old, Some(BIND)).unwrap();
    assert!(review.after.effects.warning(&review.before.effects).locked);
}

#[tokio::test]
async fn root_and_nested_non_leaf_edits_detect_peers_changed_after_opening() {
    let fx = Fixture::new(MAIN);
    fx.put("conf/local.kdl", "include \"settings.kdl\"\n");
    fx.put("conf/settings.kdl", BASE);
    let root = fx.doc(ROOT);
    let nested = fx.doc(LOCAL);
    fx.replace("conf/settings.kdl", BASE);
    for original in [root, nested] {
        assert!(!original.same_revision(&fx.doc(&original.entry().id)));
        assert!(
            Review::prepare(&fx.manager, &original, Some(NEXT.into()))
                .await
                .is_err()
        );
        assert!(fx.manager.save_document(&original, NEXT).await.is_err());
    }
    assert!(!fx.scratch.0.join("history").exists());
}
