//! Private fixtures for reset and restart recovery. Never read real state.
//! Rendering and validation run against synthetic KDL under the test root.

mod layout;

use super::{transaction, *};
use crate::{
    DesktopSettingsKdl, PowerTimer, PowerTimersDocument,
    fs_safe::{effective_uid, sockets::SocketWorkspace, transaction::Directory},
};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

const APPEARANCE: &str = "{\r\n \"fo\\u006et_size\": 21.00, \"audio_overamp\":true, \"dynamic_seeds\":[\"custom\"],\"extra\":[111111111111111111111111111111111,3.00] }\r\n";
const POWER: &str = "{\"lock_minutes\":30,\"manual\":42.00}\n";
const NIGHT: &str =
    "{\"enabled\":true,\"kelvin\":3400,\"schedule\":true,\"start_hour\":20,\"custom\":1}";
const PERF: &str = "{\"mode\":\"gaming\",\"auto_dynamic\":true,\"gaming_auto_dnd\":false,\"gaming_mute_wallpaper\":false,\"custom_game_app_ids\":[\"private\"]}";

struct Fixture {
    root: SocketWorkspace,
    profile: PathBuf,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = SocketWorkspace::new().unwrap();
        let state = root.join("state/niridesk");
        let profile = root.join("test settings & ' $ %\\");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(profile.join("conf")).unwrap();
        Self {
            root,
            state,
            profile,
        }
    }

    fn file(&self, scope: FactoryScope) -> PathBuf {
        if scope == FactoryScope::Layout {
            &self.profile
        } else {
            &self.state
        }
        .join(scope.file())
    }

    fn write(&self, scope: FactoryScope, text: &str) {
        fs::write(self.file(scope), text).unwrap();
    }

    fn read(&self, scope: FactoryScope) -> String {
        fs::read_to_string(self.file(scope)).unwrap()
    }

    fn prefs(&self) {
        self.write(FactoryScope::Appearance, APPEARANCE);
        self.write(FactoryScope::Power, POWER);
        self.write(FactoryScope::NightLight, NIGHT);
        self.write(FactoryScope::Performance, PERF);
    }

    fn layout(&self) -> String {
        let content = DesktopSettingsKdl {
            gaps: 28,
            startup_commands: vec![vec!["private-startup-command".into(), "manual".into()]],
            ..Default::default()
        }
        .render_kdl()
        .unwrap();
        self.write(FactoryScope::Layout, &content);
        fs::write(
            self.profile.join("config.kdl"),
            "include \"conf/desktop-settings.kdl\"\ninclude optional=true \"conf/manual.kdl\"\n",
        )
        .unwrap();
        content
    }

    fn log(&self) -> PathBuf {
        self.state.join("factory-recovery-v1/review.json")
    }

    async fn preview(&self, action: FactoryAction, which: &[FactoryScope]) -> FactoryReview {
        FactoryReview::inspect_in(
            self.profile.join("config.kdl"),
            self.state.clone(),
            action,
            which.to_vec(),
        )
        .await
        .unwrap()
    }

    async fn reset(&self) -> FactoryReview {
        self.preview(FactoryAction::Reset, &FactoryScope::ALL).await
    }

    async fn undo(&self) -> FactoryReview {
        self.preview(FactoryAction::Undo, &FactoryScope::ALL).await
    }
}

#[tokio::test]
async fn factory_reset_preserves_manual_fields_modes_and_missing_files_and_undo_after_restart() {
    use FactoryScope::*;
    let x = Fixture::new();
    x.prefs();
    fs::set_permissions(x.file(Appearance), fs::Permissions::from_mode(0o640)).unwrap();
    let draft = x.reset().await;
    assert_eq!(draft.count(), 4);
    assert!(draft.items().iter().all(|row| !row.diff.contains("private")
        && !row.diff.contains("manual")
        && !row.diff.contains("custom")));
    assert!(draft.items()[0].diff.contains("21.00"));
    assert!(!x.log().exists());
    assert_eq!(x.read(Power), POWER);
    assert_eq!(draft.apply(Default::default()).await.unwrap().len(), 4);
    assert_eq!(x.read(Appearance), APPEARANCE.replace("21.00", "14.0"));
    assert_eq!(x.read(Power), POWER.replace(":30", ":10"));
    assert_eq!(
        x.read(NightLight),
        NIGHT.replacen("true", "false", 1).replace("3400", "4200")
    );
    assert_eq!(
        x.read(Performance),
        PERF.replacen("gaming", "balanced", 1)
            .replace("true", "false")
    );
    assert!(!x.file(Layout).exists());
    assert_eq!(
        fs::metadata(x.log()).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(x.log().parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(x.reset().await.count(), 0);
    let restore = x.undo().await;
    assert_eq!(restore.count(), 4);
    restore.apply(Default::default()).await.unwrap();
    assert_eq!(x.read(Appearance), APPEARANCE);
    assert_eq!(x.read(Power), POWER);
    assert_eq!(x.read(NightLight), NIGHT);
    assert_eq!(x.read(Performance), PERF);
    assert_eq!(
        fs::metadata(x.file(Appearance))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o640
    );
    assert_eq!(x.undo().await.count(), 0);
}

#[tokio::test]
async fn factory_reset_only_selected_keys_and_separate_receipts() {
    use FactoryScope::*;
    let x = Fixture::new();
    x.prefs();
    x.preview(FactoryAction::Reset, &[Power, Power])
        .await
        .apply(Default::default())
        .await
        .unwrap();
    assert_eq!(x.read(Appearance), APPEARANCE);
    x.preview(FactoryAction::Reset, &[NightLight])
        .await
        .apply(Default::default())
        .await
        .unwrap();
    assert_eq!(x.undo().await.count(), 2);
    x.preview(FactoryAction::Undo, &[Power])
        .await
        .apply(Default::default())
        .await
        .unwrap();
    assert_eq!(x.read(Power), POWER);
    assert_eq!(x.undo().await.count(), 1);
    x.undo().await.apply(Default::default()).await.unwrap();
    assert_eq!(x.read(NightLight), NIGHT);
}

#[tokio::test]
async fn factory_reset_layout_requires_verified_tree_and_never_resets_commands() {
    use FactoryScope::*;
    let x = Fixture::new();
    let original = x.layout();
    let preview = x.reset().await;
    assert_eq!(preview.items()[4].status, FactoryStatus::Change);
    assert!(!preview.items()[4].diff.contains("private-startup-command"));
    assert_eq!(x.read(Layout), original);
    preview.apply(Default::default()).await.unwrap();
    let updated = x.read(Layout);
    assert_eq!(updated, original.replace("gaps 28", "gaps 16"));
    x.undo().await.apply(Default::default()).await.unwrap();
    assert_eq!(x.read(Layout), original);
    let with_comment = original.clone() + "// hand edit\n";
    x.write(Layout, &with_comment);
    let reset = x.reset().await;
    assert_eq!(reset.items()[4].status, FactoryStatus::Change);
    reset.apply(Default::default()).await.unwrap();
    assert_eq!(x.read(Layout), with_comment.replace("gaps 28", "gaps 16"));
    assert!(!fs::read_to_string(x.log()).unwrap().contains("hand edit"));
    x.undo().await.apply(Default::default()).await.unwrap();
    assert_eq!(x.read(Layout), with_comment);
    x.write(Layout, &original);
    fs::write(x.profile.join("conf/manual.kdl"), "bogus-unknown-node 33\n").unwrap();
    assert_eq!(x.reset().await.items()[4].status, FactoryStatus::Unverified);
    assert_eq!(x.read(Layout), original);
}

#[tokio::test]
async fn factory_reset_invalid_or_linked_preferences_never_propagate_into_siblings() {
    use FactoryScope::*;
    let x = Fixture::new();
    x.prefs();
    x.write(Performance, "{\"mode\":\"unknown\"}");
    x.write(
        NightLight,
        "{\"kelvin\":3200,\"hidden\":{\"a\":1,\"\\u0061\":2}}",
    );
    fs::hard_link(x.file(Appearance), x.root.join("extra")).unwrap();
    let review = x.reset().await;
    assert_eq!(review.count(), 1);
    assert_eq!(review.apply(Default::default()).await.unwrap(), [Power]);
    assert_eq!(x.read(Appearance), APPEARANCE);
    assert_eq!(x.read(Performance), "{\"mode\":\"unknown\"}");
    fs::remove_file(x.file(NightLight)).unwrap();
    symlink(x.file(Power), x.file(NightLight)).unwrap();
    assert_eq!(x.reset().await.items()[2].status, FactoryStatus::Protected);
    x.write(Performance, "{\"mode\":\"gaming\"}");
    fs::set_permissions(x.file(Performance), fs::Permissions::from_mode(0o400)).unwrap();
    assert_eq!(x.reset().await.items()[1].status, FactoryStatus::Protected);
}

#[tokio::test]
async fn factory_reset_rechecks_every_selected_version_including_optional_kdl_and_journal() {
    use FactoryScope::*;
    let x = Fixture::new();
    x.prefs();
    let original = x.layout();
    let review = x.reset().await;
    fs::write(
        x.profile.join("conf/manual.kdl"),
        "// new optional configuration\n",
    )
    .unwrap();
    assert_eq!(
        review.apply(Default::default()).await.unwrap_err(),
        FactoryIssue::Changed
    );
    assert_eq!(x.read(Appearance), APPEARANCE);
    assert_eq!(x.read(Layout), original);
    let first = x.reset().await;
    let alternate = x.preview(FactoryAction::Reset, &[Power]).await;
    let stale_power = PowerTimersDocument::open_in(&x.state).unwrap();
    first.apply(Default::default()).await.unwrap();
    assert!(alternate.apply(Default::default()).await.is_err());
    assert!(stale_power.set(PowerTimer::Screen, 60).is_err());
    let undo = x.undo().await;
    let new = x.root.join("replaced");
    fs::copy(x.log(), &new).unwrap();
    fs::rename(&new, x.log()).unwrap();
    assert!(undo.apply(Default::default()).await.is_err());
    let external = PowerTimersDocument::open_in(&x.state).unwrap();
    external.set(PowerTimer::Screen, 60).unwrap();
    assert_eq!(x.undo().await.items()[3].status, FactoryStatus::Superseded);
    assert_eq!(x.undo().await.count(), 4);
}

#[tokio::test]
async fn factory_reset_failure_rolls_back_only_matching_versions_never_unwritten_or_missing() {
    use FactoryScope::*;
    let x = Fixture::new();
    x.write(Appearance, APPEARANCE);
    x.write(Power, POWER);
    let review = x.reset().await;
    let error = transaction::commit(review, &AtomicBool::new(false), |index| {
        if index == 1 {
            x.write(Power, "{\"manual\":7}");
            x.write(NightLight, "{\"enabled\":true}");
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error, FactoryIssue::Reverted);
    assert_eq!(x.read(Appearance), APPEARANCE);
    assert_eq!(x.read(Power), "{\"manual\":7}");
    assert_eq!(x.read(NightLight), "{\"enabled\":true}");
    let review = x.reset().await;
    let error = transaction::commit(review, &AtomicBool::new(false), |index| {
        if index == 2 {
            x.write(Appearance, "{\"new\":1}");
            return Err(invalid());
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error, FactoryIssue::Incomplete);
    assert_eq!(x.read(Appearance), "{\"new\":1}");
    assert_eq!(x.read(NightLight), "{\"enabled\":true}");
    let resumed = x.undo().await;
    assert!(resumed.interrupted());
    assert_eq!(resumed.count(), 0);
}

#[tokio::test]
async fn factory_reset_undo_failure_retains_retry_only_for_this_exact_version() {
    let x = Fixture::new();
    x.prefs();
    x.reset().await.apply(Default::default()).await.unwrap();
    let error = transaction::commit(x.undo().await, &AtomicBool::new(false), |index| {
        if index == 2 {
            return Err(invalid());
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error, FactoryIssue::Reverted);
    assert_eq!(x.undo().await.count(), 4);
    x.undo().await.apply(Default::default()).await.unwrap();
    assert_eq!(x.read(FactoryScope::Appearance), APPEARANCE);
}

#[tokio::test]
async fn factory_reset_read_only_empty_cancelled_or_contended_state_writes_nothing() {
    let x = Fixture::new();
    assert_eq!(x.reset().await.count(), 0);
    assert!(!x.log().exists());
    x.prefs();
    let review = x.reset().await;
    assert_eq!(
        review
            .apply(Arc::new(AtomicBool::new(true)))
            .await
            .unwrap_err(),
        FactoryIssue::Cancelled
    );
    let review = x.reset().await;
    let dir = Directory::open(&x.state, effective_uid()).unwrap();
    let _lock = dir.lock().unwrap();
    assert!(review.apply(Default::default()).await.is_err());
    assert!(!x.log().exists());
    assert_eq!(x.read(FactoryScope::Power), POWER);
}

#[tokio::test]
async fn factory_reset_linked_profile_is_pinned_and_relative_includes_stay_anchored() {
    let x = Fixture::new();
    let original = x.layout();
    let alias = x.root.join("niri");
    symlink(&x.profile, &alias).unwrap();
    let preview = FactoryReview::inspect_in(
        alias.join("config.kdl"),
        x.state.clone(),
        FactoryAction::Reset,
        vec![FactoryScope::Layout],
    )
    .await
    .unwrap();
    assert_eq!(preview.count(), 1);
    fs::remove_file(&alias).unwrap();
    symlink(&x.profile, &alias).unwrap();
    assert!(preview.apply(Default::default()).await.is_err());
    assert_eq!(x.read(FactoryScope::Layout), original);
    for manual in [
        "../outside.kdl",
        "/outside.kdl",
        "~/private.kdl",
        "conf/../private.kdl",
        "conf/alias.kdl",
    ] {
        let config =
            format!("include \"conf/desktop-settings.kdl\"\ninclude optional=true \"{manual}\"\n");
        fs::write(x.profile.join("config.kdl"), config).unwrap();
        if manual == "conf/alias.kdl" {
            symlink(x.root.join("other.kdl"), x.profile.join(manual)).unwrap();
        }
        let preview = x.reset().await;
        assert_eq!(
            preview.items()[4].status,
            FactoryStatus::Unverified,
            "{manual}"
        );
    }
    assert_eq!(x.read(FactoryScope::Layout), original);
    assert!(!x.log().exists());
}

#[tokio::test]
async fn factory_reset_forged_receipt_cannot_change_extensions_or_add_startup_commands() {
    let x = Fixture::new();
    x.write(FactoryScope::Power, POWER);
    x.layout();
    x.reset().await.apply(Default::default()).await.unwrap();
    let mut log: serde_json::Value = serde_json::from_slice(&fs::read(x.log()).unwrap()).unwrap();
    let entries = log["saved"].as_array_mut().unwrap();
    assert_eq!(entries.len(), 2);
    entries[0]["original"] = serde_json::json!(POWER.replace("42.00", "0"));
    let old = entries[1]["original"].as_str().unwrap().to_owned();
    assert!(!old.contains("private-startup-command"));
    let (prefix, body) = old.split_once('\n').unwrap();
    let mut body: serde_json::Value = serde_json::from_str(body).unwrap();
    body["Generated"]["startup_commands"] = serde_json::json!([["malformed"]]);
    entries[1]["original"] = serde_json::json!(format!("{prefix}\n{body}"));
    fs::write(x.log(), serde_json::to_vec(&log).unwrap()).unwrap();
    let review = x.undo().await;
    assert_eq!(review.count(), 0);
    assert!(
        x.read(FactoryScope::Layout)
            .contains("private-startup-command")
    );
    assert!(x.read(FactoryScope::Power).contains("42.00"));
    fs::write(
        x.log(),
        r#"{"pending":[],"saved":[],"another_domain":true}"#,
    )
    .unwrap();
    let review = FactoryReview::inspect_in(
        x.profile.join("config.kdl"),
        x.state.clone(),
        FactoryAction::Reset,
        FactoryScope::ALL.to_vec(),
    )
    .await;
    assert!(matches!(review, Err(FactoryIssue::Storage)));
    assert!(
        fs::read_to_string(x.log())
            .unwrap()
            .contains("another_domain")
    );
}

#[tokio::test]
async fn factory_reset_same_bytes_on_replaced_inode_are_not_ours_to_undo() {
    let x = Fixture::new();
    x.write(FactoryScope::Power, POWER);
    x.reset().await.apply(Default::default()).await.unwrap();
    let current = x.read(FactoryScope::Power);
    fs::write(x.root.join("replacement"), &current).unwrap();
    fs::rename(x.root.join("replacement"), x.file(FactoryScope::Power)).unwrap();
    assert_eq!(x.undo().await.items()[3].status, FactoryStatus::Superseded);
    assert_eq!(x.read(FactoryScope::Power), current);
}
