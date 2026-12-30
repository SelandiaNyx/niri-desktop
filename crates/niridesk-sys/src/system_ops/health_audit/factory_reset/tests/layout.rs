//! Factory layout reviews against owned temporary KDL trees. Exercise
//! pending and saved receipts separately, including compatibility with
//! pre-migration records. No compositor, live session or user files.

use super::*;
use FactoryScope::{Layout, Power};
use serde_json::{Value, json};

const USER: &str = concat!(
    "// Managed by NiriDesk native desktop settings.\r\n",
    "// keep-secret-note\r\n",
    "input {\r\n}\r\n",
    "layout {\r\n",
    "    gaps /* private-neighbour */ 13 // do-not-copy\r\n",
    "    focus-ring { active-color \"#112233\"; width 2; }\r\n",
    "    default-column-width { proportion 0.66667; }\r\n",
    "    border { on; width 6; }\r\n",
    "}\r\n",
    "animations { slowdown 1.5; }\r\n",
    "overview { zoom 0.60; backdrop-color \"#abcdef\"; workspace-shadow { off; }; }\r\n",
    "spawn-at-startup \"hidden-app\" \"gaps 13\"\r\n",
    "spawn-sh-at-startup \"private-shell --never-run\"\r\n",
    "output \"disconnected\" { scale 2; }"
);

fn fixture(text: &str) -> Fixture {
    let x = Fixture::new();
    x.layout();
    x.write(Layout, text);
    x
}

#[tokio::test]
async fn only_created_desktop_leaves_gain_ownership_and_old_creation_undo_still_works() {
    use crate::system_ops::{
        ConfigFilesManager,
        kdl_and_prefs::leaf::{Group, Key, Snapshot, Value},
    };
    let x = Fixture::new();
    fs::write(
        x.profile.join("config.kdl"),
        "include optional=true \"conf/desktop-settings.kdl\"\n",
    )
    .unwrap();
    let manager = ConfigFilesManager::new(&x.profile, &x.state, x.state.join("source-edits"))
        .with_home_dir(&*x.root);
    let open = || Snapshot::open(&manager, Group::Layout);
    let create = open()
        .await
        .unwrap()
        .prepare([(Key::Gaps, Value::Number(21.))].into())
        .await
        .unwrap();
    assert!(create.creates_file());
    create.commit(None).await.unwrap();
    let marked = x.read(Layout);
    let (heading, unmarked) = marked.split_once('\n').unwrap();
    assert_eq!(heading, "// Managed by NiriDesk native desktop settings.");
    assert!(open().await.unwrap().can_review_undo());
    x.reset().await.apply(Default::default()).await.unwrap();
    assert_eq!(x.read(Layout), marked.replace("gaps 21", "gaps 16"));
    x.undo().await.apply(Default::default()).await.unwrap();
    assert_eq!(x.read(Layout), marked);
    assert!(!open().await.unwrap().can_review_undo());

    fs::remove_file(x.file(Layout)).unwrap();
    let old = manager.open_document(Group::Layout.catalog()).unwrap();
    manager.save_document(&old, unmarked).await.unwrap();
    let legacy = open().await.unwrap().recovery().await.unwrap();
    assert!(legacy.removes_file());
    legacy.commit(None).await.unwrap();
    assert!(!x.file(Layout).exists());

    x.write(Layout, unmarked);
    let change = open()
        .await
        .unwrap()
        .prepare([(Key::Gaps, Value::Number(18.))].into())
        .await
        .unwrap();
    change.commit(None).await.unwrap();
    assert_eq!(x.read(Layout), unmarked.replace("gaps 21", "gaps 18"));
    assert_eq!(x.reset().await.items()[4].status, FactoryStatus::Protected);
}

fn clean(text: &str) {
    for forbidden in [
        "hidden-app",
        "spawn-",
        "private-shell",
        "private-neighbour",
        "keep-secret-note",
        "do-not-copy",
        "disconnected",
        "#112233",
        "border",
        "private-startup-command",
        "untouched",
        "manual-argument",
    ] {
        assert!(
            !text.contains(forbidden),
            "unexpected disclosure of {forbidden}"
        );
    }
}

fn expected() -> String {
    USER.replacen(
        "input {\r\n}",
        "input {\r\n    focus-follows-mouse max-scroll-amount=\"0%\"\r\n}",
        1,
    )
    .replacen("*/ 13 //", "*/ 16 //", 1)
    .replacen("width 2;", "width 3;", 1)
    .replacen("proportion 0.66667;", "proportion 0.5;", 1)
    .replacen("slowdown 1.5;", "slowdown 1;", 1)
    .replacen("zoom 0.60;", "", 1)
    .replacen("backdrop-color \"#abcdef\";", "", 1)
    .replacen("workspace-shadow { off; }", "workspace-shadow {  }", 1)
}

#[tokio::test]
async fn local_reset_persists_only_affected_tokens_and_undo_is_byte_exact() {
    let x = fixture(USER);
    let review = x.preview(FactoryAction::Reset, &[Layout]).await;
    assert_eq!(review.items()[0].status, FactoryStatus::Change);
    clean(&review.items()[0].diff);
    assert!(review.items()[0].diff.contains("gaps = 13"));
    assert!(review.items()[0].diff.contains("overview.zoom"));
    assert_eq!(x.read(Layout), USER);
    assert!(!x.log().exists());

    transaction::commit(review, &AtomicBool::new(false), |step| {
        let journal = fs::read_to_string(x.log())?;
        clean(&journal);
        let value: Value = serde_json::from_str(&journal)?;
        assert_eq!(value["pending"].as_array().unwrap().len(), 1);
        assert_eq!(value["saved"].as_array().unwrap().len(), step);
        Ok(())
    })
    .unwrap();
    assert_eq!(x.read(Layout), expected());
    clean(&fs::read_to_string(x.log()).unwrap());
    assert_eq!(x.reset().await.items()[4].status, FactoryStatus::Current);
    let undo = x.undo().await;
    clean(&undo.items()[4].diff);
    assert_eq!(undo.count(), 1);
    undo.apply(Default::default()).await.unwrap();
    assert_eq!(x.read(Layout), USER);
    assert_eq!(x.undo().await.count(), 0);
    clean(&fs::read_to_string(x.log()).unwrap());
}

#[tokio::test]
async fn an_unsupported_sibling_or_intrusive_comment_never_extends_the_edit() {
    let src = concat!(
        "// Managed by NiriDesk native desktop settings.\n",
        "input { focus-follows-mouse max-scroll-amount=\"37%\"; }\n",
        "layout { gaps 8; default-column-width { fixed 344; }; }\n",
        "animations { off; }\n",
        "overview { zoom /* untouched */ 0.84; }\n",
        "spawn-at-startup \"manual-argument\"\n",
    );
    let x = fixture(src);
    let reset = x.reset().await;
    assert_eq!(reset.count(), 1);
    assert!(!reset.items()[4].diff.contains("zoom"));
    reset.apply(Default::default()).await.unwrap();
    assert_eq!(
        x.read(Layout),
        src.replace("gaps 8", "gaps 16").replace("off;", "")
    );
    clean(&fs::read_to_string(x.log()).unwrap());
    x.undo().await.apply(Default::default()).await.unwrap();
    assert_eq!(x.read(Layout), src);
}

#[tokio::test]
async fn a_missing_managed_field_is_not_invented_in_an_unrelated_leaf() {
    let src = "input { keyboard { repeat-rate 35; }; }\nspawn-at-startup \"manual-argument\"\n";
    let x = fixture(src);
    assert_eq!(x.reset().await.count(), 0);
    assert!(!x.log().exists());
    assert_eq!(x.read(Layout), src);
    // An explicit empty input block is the residue of switching off
    // focus-follows-mouse in the packaged desktop template.
    let empty = "// Managed by NiriDesk native desktop settings.\n// untouched\ninput {\n}\n";
    x.write(Layout, empty);
    x.reset().await.apply(Default::default()).await.unwrap();
    assert_eq!(
        x.read(Layout),
        empty.replace(
            "input {\n",
            "input {\n    focus-follows-mouse max-scroll-amount=\"0%\"\n"
        )
    );
    clean(&fs::read_to_string(x.log()).unwrap());
    x.undo().await.apply(Default::default()).await.unwrap();
    assert_eq!(x.read(Layout), empty);
}

#[tokio::test]
async fn forged_or_badly_bounded_splices_do_not_authorize_other_content() {
    let x = fixture(
        "// Managed by NiriDesk native desktop settings.\nlayout { gaps 9; }\nspawn-at-startup \"hidden-app\"\n",
    );
    x.write(Power, POWER);
    x.reset().await.apply(Default::default()).await.unwrap();
    let saved = x.read(Layout);
    let pristine: Value = serde_json::from_slice(&fs::read(x.log()).unwrap()).unwrap();
    let record = pristine["saved"][1]["original"].as_str().unwrap();
    let (prefix, payload) = record.split_once('\n').unwrap();
    for (key, poison) in [
        ("at", json!(u64::MAX)),
        ("at", json!(0)),
        (
            "before",
            json!("9; }\nspawn-at-startup \"unexpected\"\nlayout { gaps 9"),
        ),
        ("before", json!("9".repeat(4096))),
        ("after", json!("wrong")),
        ("hidden", json!(true)),
    ] {
        let mut inverted: Value = serde_json::from_str(payload).unwrap();
        inverted["Fields"][0][key] = poison;
        let mut log = pristine.clone();
        log["saved"][1]["original"] = json!(format!("{prefix}\n{inverted}"));
        fs::write(x.log(), serde_json::to_vec(&log).unwrap()).unwrap();
        let review = x.undo().await;
        assert_eq!(review.count(), 1);
        assert_eq!(review.items()[3].status, FactoryStatus::Change);
        assert_eq!(review.items()[4].status, FactoryStatus::Superseded);
        assert!(review.items()[4].diff.is_empty());
        assert_eq!(x.read(Layout), saved);
    }
    x.undo().await.apply(Default::default()).await.unwrap();
    assert_eq!(x.read(Power), POWER);
    assert_eq!(x.read(Layout), saved);
}

#[tokio::test]
async fn even_an_equivalent_link_or_an_inactive_graph_retires_the_receipt() {
    let x = fixture(USER);
    let alias = x.root.join("niri");
    symlink(&x.profile, &alias).unwrap();
    let inspect = |action| {
        FactoryReview::inspect_in(
            alias.join("config.kdl"),
            x.state.clone(),
            action,
            vec![Layout],
        )
    };
    inspect(FactoryAction::Reset)
        .await
        .unwrap()
        .apply(Default::default())
        .await
        .unwrap();
    assert_eq!(inspect(FactoryAction::Undo).await.unwrap().count(), 1);
    assert_eq!(x.undo().await.items()[4].status, FactoryStatus::Superseded);
    let root = x.profile.join("config.kdl");
    let old = fs::read(&root).unwrap();
    fs::write(&root, "// inactive\n").unwrap();
    assert_eq!(inspect(FactoryAction::Undo).await.unwrap().count(), 0);
    fs::write(root, old).unwrap();
    let pending = inspect(FactoryAction::Undo).await.unwrap();
    assert_eq!(pending.count(), 1);
    fs::remove_file(&alias).unwrap();
    symlink(&x.profile, &alias).unwrap();
    assert!(pending.apply(Default::default()).await.is_err());
    assert_eq!(
        inspect(FactoryAction::Undo).await.unwrap().items()[0].status,
        FactoryStatus::Superseded
    );
    assert_eq!(x.read(Layout), expected());
}

#[tokio::test]
async fn old_generated_receipts_require_a_full_unchanged_command_replay() {
    let x = Fixture::new();
    let old = x.layout();
    x.reset().await.apply(Default::default()).await.unwrap();
    let saved = x.read(Layout);
    let current = fs::read_to_string(x.log()).unwrap();
    clean(&current);
    let mut log: Value = serde_json::from_str(&current).unwrap();
    let legacy = path_key(&x.profile, Layout);
    let conf = Directory::open(&x.profile.join("conf"), effective_uid()).unwrap();
    let image = conf.read(Layout.leaf(), LIMIT).unwrap();
    log["saved"][0]["key"] = json!(legacy);
    log["saved"][0]["version"] = json!(proof::version(&legacy, image.as_ref()));
    for bad in [
        old.replace("private-startup-command", "changed-command"),
        old.clone() + "// new manual text\n",
        old.clone() + "spawn-at-startup \"changed-command\"\n",
    ] {
        log["saved"][0]["original"] = json!(bad);
        fs::write(x.log(), serde_json::to_vec(&log).unwrap()).unwrap();
        assert_eq!(x.undo().await.count(), 0);
        assert_eq!(x.read(Layout), saved);
    }
    log["saved"][0]["original"] = json!(old);
    fs::write(x.log(), serde_json::to_vec(&log).unwrap()).unwrap();
    let undo = x.undo().await;
    assert_eq!(undo.count(), 1);
    clean(&undo.items()[4].diff);
    transaction::commit(undo, &AtomicBool::new(false), |_| {
        let receipt: Value = serde_json::from_slice(&fs::read(x.log())?)?;
        clean(&receipt["pending"].to_string());
        Ok(())
    })
    .unwrap();
    assert_eq!(x.read(Layout), old);
    clean(&fs::read_to_string(x.log()).unwrap());
}
