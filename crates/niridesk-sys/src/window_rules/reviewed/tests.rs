//! Window-rule receipts, canonical spans, privacy consent and stale edits.
//! Every configuration, link and history entry belongs to an isolated fixture.
//! No connection to Niri or to a user session is made by these tests.

use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use crate::system_ops::command_in_path;
use std::{fs, os::unix::fs::symlink};

const ROOT: &str = "include optional=true \"conf/custom-window-rules.kdl\"\ninclude optional=true \"conf/local.kdl\"\n";

struct Fixture {
    _temp: SocketWorkspace,
    root: PathBuf,
    manager: ConfigFilesManager,
}

impl Fixture {
    fn new() -> Self {
        let temp = SocketWorkspace::new().unwrap();
        let root = temp.join("checkout % $ &' ü");
        fs::create_dir_all(root.join("conf")).unwrap();
        fs::write(root.join("config.kdl"), ROOT).unwrap();
        symlink(&root, temp.join("niri")).unwrap();
        let manager = ConfigFilesManager::new(temp.join("niri"), temp.path(), temp.join("history"));
        Self {
            _temp: temp,
            manager,
            root,
        }
    }
    async fn read(&self) -> Snapshot {
        Snapshot::open(&self.manager).await.unwrap()
    }
    fn put(&self, text: &str) {
        fs::write(self.root.join(PATH), text).unwrap();
    }
    fn text(&self) -> String {
        fs::read_to_string(self.root.join(PATH)).unwrap()
    }
}

fn sample(id: &str) -> Rule {
    Rule {
        id: id.into(),
        name: format!("App {id}"),
        app_id_regex: format!("^{id}$"),
        title_regex: None,
        open_floating: true,
        open_maximized: false,
        open_fullscreen: false,
        opacity: Some(0.94),
        block_out_from_screencast: false,
        default_column_width_proportion: None,
        open_on_workspace: None,
        enabled: true,
    }
}

#[test]
fn metadata_must_match_every_byte_of_the_effective_and_disabled_rules() {
    let a = sample("a");
    let mut b = sample("b");
    b.enabled = false;
    let content = render(&[a.clone(), b]).unwrap();
    for edited in [
        content.replace("open-floating true", "open-floating false"),
        content.replace("//     opacity 0.94", "//     opacity 0.20"),
        content.replace("// window-rule {", "window-rule {"),
        content.replace("App a", "Another app"),
        content.replace(END, &format!("spawn-at-startup \"unknown\"\n{END}")),
        content.replace(END, &format!("// extra comment\n{END}")),
        content.replace("    match", "\tmatch"),
        content.replace(BEGIN, &format!("{BEGIN}\n{BEGIN}")),
        content.replace('\n', "\r\n").replacen("\r\n", "\n", 1),
    ] {
        // Renaming just the display name is semantically harmless. All
        // other cases alter the rendered body, ownership or whitespace.
        if edited.contains("Another app") {
            assert_eq!(owned(&edited).unwrap()[0].name, "Another app");
            continue;
        }
        assert_eq!(owned(&edited), Err(Issue::Protected), "{edited}");
        assert_eq!(write(Some(&edited), &[]), Err(Issue::Invalid));
    }
    for bad in [
        Rule {
            opacity: Some(0.943),
            ..a.clone()
        },
        Rule {
            name: "s\u{2028}spawn-sh".into(),
            ..a.clone()
        },
        Rule {
            app_id_regex: "s\u{2029}spawn-sh".into(),
            ..a.clone()
        },
        Rule {
            open_on_workspace: Some("s\u{2028}spawn-sh".into()),
            ..a
        },
    ] {
        assert!(render(&[bad]).is_err());
    }
}

#[tokio::test]
async fn only_the_single_active_leaf_is_eligible() {
    let fx = Fixture::new();
    let text = render(&[sample("a")]).unwrap();
    fx.put(&text);
    let other = fx.root.join("conf/local.kdl");
    fs::write(&other, &text).unwrap();
    assert!(Snapshot::open(&fx.manager).await.is_err());
    fs::remove_file(&other).unwrap();
    fx.put("include optional=true \"neighbor.kdl\"\n");
    assert!(Snapshot::open(&fx.manager).await.is_err());
    fx.put(&text);
    fs::write(fx.root.join("config.kdl"), "// no active include\n").unwrap();
    assert!(Snapshot::open(&fx.manager).await.is_err());
    fs::write(fx.root.join("config.kdl"), ROOT).unwrap();
    fs::rename(fx.root.join(PATH), &other).unwrap();
    symlink("local.kdl", fx.root.join(PATH)).unwrap();
    assert!(Snapshot::open(&fx.manager).await.is_err());
    assert_eq!(fx.text(), text);
}

#[tokio::test]
async fn delete_middle_review_is_local_and_inverse_restores_exact_order_and_bytes() {
    if !command_in_path("niri") {
        return;
    }
    let fx = Fixture::new();
    let a = sample("one");
    let b = sample("two");
    let c = sample("three");
    let before = [a.clone(), b.clone(), c.clone()];
    let prefix = "spawn-at-startup \"secret-command\"\r\n// user\r\n";
    let suffix = "window-rule { match app-id=\"^manual$\"; open-floating true; }";
    let source = format!(
        "{prefix}{}{suffix}",
        render(&before).unwrap().replace('\n', "\r\n")
    );
    fx.put(&source);
    let snapshot = fx.read().await;
    assert_eq!(snapshot.rows(), &before);
    assert!(matches!(
        snapshot.prepare(Mutation::Add(b.clone())).await,
        Err(Issue::Changed)
    ));
    assert!(matches!(
        snapshot.prepare(Mutation::Update(b.clone())).await,
        Err(Issue::NoChange)
    ));
    assert!(matches!(
        snapshot.prepare(Mutation::Delete("other".into())).await,
        Err(Issue::Changed)
    ));
    let review = snapshot.prepare(Mutation::Delete(b.id)).await.unwrap();
    assert!(review.removes_rule());
    assert!(!review.reduces_privacy());
    assert_eq!(review.linked_destination(), Some(fx.root.join(PATH)));
    assert!(review.diff().contains("^two$"));
    for value in ["secret-command", "manual", "^one$", "^three$"] {
        assert!(!review.diff().contains(value));
    }
    assert_eq!(fx.text(), source);
    let (saved, observed) = review.apply(None, false).await.unwrap();
    assert!(!observed);
    assert_eq!(saved.rows(), &[a, c]);
    assert_eq!(
        fx.text(),
        format!(
            "{prefix}{}{suffix}",
            render(saved.rows()).unwrap().replace('\n', "\r\n")
        )
    );
    assert!(saved.can_undo());
    let undo = saved.prepare(Mutation::Undo).await.unwrap();
    assert!(undo.undo() && !undo.removes_rule());
    let (restored, _) = undo.apply(None, false).await.unwrap();
    assert_eq!(restored.rows(), &before);
    assert_eq!(fx.text(), source);
    assert!(!restored.can_undo());
}

#[tokio::test]
async fn privacy_requires_explicit_consent_on_each_edit_and_on_undo() {
    if !command_in_path("niri") {
        return;
    }
    let fx = Fixture::new();
    let mut protected = sample("bank");
    protected.block_out_from_screencast = true;
    let first = fx
        .read()
        .await
        .prepare(Mutation::Add(protected.clone()))
        .await
        .unwrap();
    assert!(!first.reduces_privacy());
    let (saved, _) = first.apply(None, false).await.unwrap();
    let source = fx.text();
    for mutation in [
        Mutation::SetEnabled(protected.id.clone(), false),
        Mutation::Delete(protected.id.clone()),
        Mutation::Update(Rule {
            title_regex: Some("Draft".into()),
            ..protected.clone()
        }),
        Mutation::Update(Rule {
            app_id_regex: "^other$".into(),
            ..protected.clone()
        }),
        Mutation::Update(sample("bank")),
        Mutation::Undo,
    ] {
        let proposal = saved.prepare(mutation).await.unwrap();
        assert!(proposal.reduces_privacy());
        assert!(matches!(
            proposal.apply(None, false).await,
            Err(Issue::Privacy)
        ));
        assert_eq!(fx.text(), source);
    }
    let undo = saved.prepare(Mutation::Undo).await.unwrap();
    assert!(undo.removes_file() && undo.removes_rule());
    let (restored, _) = undo.apply(None, true).await.unwrap();
    assert!(restored.rows().is_empty() && !fx.root.join(PATH).exists());
    fx.put("");
    let added = fx
        .read()
        .await
        .prepare(Mutation::Add(sample("a")))
        .await
        .unwrap();
    let (saved, _) = added.apply(None, false).await.unwrap();
    let undo = saved.prepare(Mutation::Undo).await.unwrap();
    assert!(!undo.removes_file());
    undo.apply(None, false).await.unwrap();
    assert_eq!(fx.text(), "");
}

#[tokio::test]
async fn reappearing_peers_replacements_and_raw_history_cannot_gain_edit_authority() {
    if !command_in_path("niri") {
        return;
    }
    let fx = Fixture::new();
    let content = render(&[sample("a")]).unwrap();
    fx.put(&content);
    let stale = fx
        .read()
        .await
        .prepare(Mutation::Add(sample("b")))
        .await
        .unwrap();
    fs::write(fx.root.join("conf/local.kdl"), "// active now\n").unwrap();
    assert!(stale.apply(None, false).await.is_err());
    let old = fx.read().await;
    let review = old
        .prepare(Mutation::SetEnabled("a".into(), false))
        .await
        .unwrap();
    let twin = fx.root.join("twin");
    fs::write(&twin, &content).unwrap();
    fs::rename(twin, fx.root.join(PATH)).unwrap();
    assert!(review.apply(None, false).await.is_err());
    assert!(old.prepare(Mutation::Delete("a".into())).await.is_err());

    let snapshot = fx.read().await;
    let stale = snapshot
        .prepare(Mutation::Delete("a".into()))
        .await
        .unwrap();
    let manual = format!("// manual edit\n{content}");
    let raw = crate::niri::raw_editor::Review::prepare(
        &fx.manager,
        &snapshot.source,
        Some(manual.clone()),
    )
    .await
    .unwrap();
    raw.apply(&fx.manager, None, true).await.unwrap();
    assert!(stale.apply(None, false).await.is_err());
    assert_eq!(fx.text(), manual);
    let current = fx.read().await;
    assert!(!current.can_undo());
    assert!(matches!(
        current.prepare(Mutation::Undo).await,
        Err(Issue::NoUndo)
    ));
    let multiple = render(&[sample("a"), sample("b"), sample("c")]).unwrap();
    assert!(inverse(Some(&content), &multiple, &owned(&multiple).unwrap()).is_none());
}
