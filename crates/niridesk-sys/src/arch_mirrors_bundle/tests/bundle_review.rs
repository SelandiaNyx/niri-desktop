//! Ledger and source rechecks against synthetic, user-owned fixtures.
//! No real display, profile or privileged helper is needed by these tests.

use super::super::{
    PortableBundleAction as Action, PortableBundlePreview as Preview,
    PortableBundleRoots as Roots, PortableBundleStatus as Status, PortableScope as Scope,
    export_portable_bundle_from, preview_portable_bundle_in,
};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

struct Fixture {
    dir: crate::fs_safe::transaction::PrivateStage,
    source: Roots,
    target: Roots,
    archive: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let dir = crate::fs_safe::transaction::PrivateStage::in_runtime("reviewed-bundle").unwrap();
        let root = |part: &str| Roots {
            niri_dir: dir.path().join(part).join("niri"),
            xdg_config_dir: dir.path().join(part).join("config"),
            state_dir: dir.path().join(part).join("state"),
        };
        let source = root("src");
        let target = root("target");
        fs::create_dir_all(&source.state_dir).unwrap();
        fs::write(
            source.state_dir.join("language.json"),
            r#"{"ui_language":"en_US","session_locale":"not-to-export"}"#,
        )
        .unwrap();
        fs::write(
            source.state_dir.join("performance.json"),
            r#"{"mode":"eco","auto_dynamic":true}"#,
        )
        .unwrap();
        let archive = dir.path().join("approved.tar.gz");
        Self {
            dir,
            source,
            target,
            archive,
        }
    }
    async fn export(&self) {
        export_portable_bundle_from(&self.source, &self.archive)
            .await
            .unwrap();
    }
    async fn plan(&self, action: Action) -> Preview {
        Preview::local(&self.target, action, &self.archive)
            .await
            .unwrap()
    }
    fn replacement(&self, file: &Path) {
        let fresh = self.dir.path().join("fresh");
        fs::copy(file, &fresh).unwrap();
        fs::rename(fresh, file).unwrap();
    }
}

#[tokio::test]
async fn bundle_export_binds_sources_directory_and_never_replaces_destination() {
    let cx = Fixture::new();
    let preview = Preview::local(&cx.source, Action::Export, &cx.archive)
        .await
        .unwrap();
    assert_eq!(preview.items().len(), Scope::ALL.len());
    assert!(!cx.archive.exists());
    assert!(
        preview
            .export(Arc::new(AtomicBool::new(true)))
            .await
            .is_err()
    );
    assert!(!cx.archive.exists());
    cx.replacement(&cx.source.state_dir.join("language.json"));
    assert!(preview.export(Default::default()).await.is_err());
    assert!(!cx.archive.exists());
    let preview = Preview::local(&cx.source, Action::Export, &cx.archive)
        .await
        .unwrap();
    fs::write(&cx.archive, "own-archive").unwrap();
    assert!(preview.export(Default::default()).await.is_err());
    assert_eq!(fs::read_to_string(&cx.archive).unwrap(), "own-archive");
    fs::remove_file(&cx.archive).unwrap();
    let out = cx.dir.path().join("other");
    fs::write(&out, "kept").unwrap();
    symlink(&out, &cx.archive).unwrap();
    assert!(
        export_portable_bundle_from(&cx.source, &cx.archive)
            .await
            .is_err()
    );
    assert_eq!(fs::read_to_string(out).unwrap(), "kept");
}

#[tokio::test]
async fn bundle_review_failed_or_stale_requests_never_create_or_replace_settings() {
    let cx = Fixture::new();
    cx.export().await;
    let old = cx.plan(Action::Import).await;
    assert!(!cx.target.state_dir.exists());
    cx.replacement(&cx.archive);
    assert!(
        old.apply(Scope::Language, Default::default())
            .await
            .is_err()
    );
    assert!(!cx.target.state_dir.exists());
    let plan = cx.plan(Action::Import).await;
    assert!(
        plan.apply(Scope::Language, Arc::new(AtomicBool::new(true)))
            .await
            .is_err()
    );
    assert!(!cx.target.state_dir.exists());
    fs::create_dir_all(&cx.target.state_dir).unwrap();
    let path = cx.target.state_dir.join("language.json");
    let other = r#"{"ui_language":"zh_CN","extra":"kept"}"#;
    fs::write(&path, other).unwrap();
    assert!(
        plan.apply(Scope::Language, Default::default())
            .await
            .is_err()
    );
    let plan = cx.plan(Action::Import).await;
    cx.replacement(&path);
    assert!(
        plan.apply(Scope::Language, Default::default())
            .await
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), other);
    assert!(!cx.target.state_dir.join("portable-history").exists());
    let plan = cx.plan(Action::Import).await;
    fs::rename(&cx.target.state_dir, cx.dir.path().join("previous")).unwrap();
    fs::create_dir(&cx.target.state_dir).unwrap();
    fs::rename(cx.dir.path().join("previous/language.json"), &path).unwrap();
    assert!(
        plan.apply(Scope::Language, Default::default())
            .await
            .is_err()
    );
    assert_eq!(fs::read_to_string(path).unwrap(), other);
}

#[tokio::test]
async fn bundle_undo_survives_restart_but_cannot_remove_a_replacement_or_forged_extension() {
    let cx = Fixture::new();
    cx.export().await;
    let path = cx.target.state_dir.join("language.json");
    let profile = cx.target.state_dir.join("performance.json");
    let plan = cx.plan(Action::Import).await;
    plan.apply(Scope::Language, Default::default())
        .await
        .unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let after = fs::read_to_string(&path).unwrap();
    assert!(!after.contains("not-to-export"));
    let undo = cx.plan(Action::Undo).await;
    assert!(
        undo.items()
            .iter()
            .any(|e| e.scope == Some(Scope::Language) && e.removing)
    );
    undo.apply(Scope::Language, Default::default())
        .await
        .unwrap();
    assert!(!path.exists());
    let lang = r#"{"ui_language":"zh_CN","custom":"protected"}"#;
    fs::write(&path, lang).unwrap();
    let plan = cx.plan(Action::Import).await;
    plan.apply(Scope::Language, Default::default())
        .await
        .unwrap();
    plan.apply(Scope::Performance, Default::default())
        .await
        .unwrap();
    let performance = fs::read_to_string(&profile).unwrap();
    assert!(!performance.contains("auto_dynamic"));
    fs::remove_file(&cx.archive).unwrap();
    let undo = cx.plan(Action::Undo).await;
    cx.replacement(&profile);
    assert!(
        undo.apply(Scope::Performance, Default::default())
            .await
            .is_err()
    );
    assert_eq!(fs::read_to_string(&profile).unwrap(), performance);
    let saved = cx
        .target
        .state_dir
        .join("portable-history/language.json/latest.json");
    let forged = fs::read_to_string(&saved)
        .unwrap()
        .replace("protected", "compromised");
    assert!(forged.contains("compromised"));
    fs::write(&saved, forged).unwrap();
    assert!(
        undo.apply(Scope::Language, Default::default())
            .await
            .is_err()
    );
    let fresh = cx.plan(Action::Undo).await;
    assert!(
        fresh
            .apply(Scope::Language, Default::default())
            .await
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        lang.replace("zh_CN", "en_US")
    );
}

#[tokio::test]
async fn bundle_terminal_and_schedule_keep_manual_text_and_skip_solar_locations() {
    let cx = Fixture::new();
    let name = "day-night-schedule.json";
    let source = cx.source.state_dir.join(name);
    fs::write(
        &source,
        r#"{"kind":"solar_latitude","latitude_deg":22.897}"#,
    )
    .unwrap();
    let preview = Preview::local(&cx.source, Action::Export, &cx.archive)
        .await
        .unwrap();
    assert!(
        preview
            .items()
            .iter()
            .any(|e| e.scope == Some(Scope::DayNight) && e.status == Status::Location)
    );
    fs::write(
        &source,
        r#"{"kind":"fixed_clock","day_start_min":60,"night_start_min":120,"latitude_deg":22.897}"#,
    )
    .unwrap();
    let src = cx.source.xdg_config_dir.join("alacritty");
    let dst = cx.target.xdg_config_dir.join("alacritty");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::create_dir_all(&cx.target.state_dir).unwrap();
    let current = "[colors.normal]\nred='#111111' # local\n[terminal.shell]\nprogram='/kept'\n";
    let file = dst.join("alacritty.toml");
    fs::write(
        src.join("alacritty.toml"),
        "[colors.normal]\nred='#ABCDEF'\n[terminal.shell]\nprogram='/hidden'\n",
    )
    .unwrap();
    fs::write(&file, current).unwrap();
    let target = cx.target.state_dir.join(name);
    let before = r#"{"kind":"off","latitude_deg":10.500,"unknown":123}"#;
    fs::write(&target, before).unwrap();
    cx.export().await;
    let review = cx.plan(Action::Import).await;
    for item in review.items() {
        for marker in [
            "22.897", "10.500", "/hidden", "/kept", "unknown", "latitude",
        ] {
            assert!(!item.details.contains(marker));
        }
    }
    review
        .apply(Scope::DayNight, Default::default())
        .await
        .unwrap();
    review
        .apply(Scope::Terminal, Default::default())
        .await
        .unwrap();
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        current.replace("#111111", "#ABCDEF")
    );
    assert!(
        fs::read_to_string(&target)
            .unwrap()
            .contains(r#""latitude_deg":10.500"#)
    );
    let undo = cx.plan(Action::Undo).await;
    undo.apply(Scope::DayNight, Default::default())
        .await
        .unwrap();
    undo.apply(Scope::Terminal, Default::default())
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), current);
    assert_eq!(fs::read_to_string(target).unwrap(), before);
}

#[tokio::test]
async fn bundle_rejects_trailing_members_incomplete_tar_nonzero_padding_and_bad_gzip_crc() {
    let cx = Fixture::new();
    cx.export().await;
    let data = fs::read(&cx.archive).unwrap();
    let mut bad_crc = data.clone();
    let trailer = bad_crc.len() - 8;
    bad_crc[trailer] ^= 1;
    let mut raw = Vec::new();
    flate2::read::GzDecoder::new(&data[..])
        .read_to_end(&mut raw)
        .unwrap();
    let gzip = |data: &[u8]| {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(data).unwrap();
        gz.finish().unwrap()
    };
    let mut padding = raw.clone();
    let first_body = tar::Header::from_byte_slice(&padding[..512])
        .size()
        .unwrap() as usize;
    assert!(!first_body.is_multiple_of(512));
    padding[512 + first_body] = 42;
    for invalid in [
        bad_crc,
        [data.clone(), data.clone()].concat(),
        [data, vec![0]].concat(),
        gzip(&[raw.clone(), raw.clone()].concat()),
        gzip(&raw[..raw.len() - 512]),
        gzip(&padding),
    ] {
        fs::write(&cx.archive, invalid).unwrap();
        assert!(
            preview_portable_bundle_in(&cx.target, &cx.archive)
                .await
                .is_err()
        );
    }
    assert!(!cx.target.state_dir.exists());
}

#[tokio::test]
async fn bundle_kdl_validates_the_local_include_graph_and_never_imports_a_startup_command() {
    use crate::DesktopSettingsKdl;
    let cx = Fixture::new();
    for (roots, gaps, secret) in [
        (&cx.source, 11, "private-source"),
        (&cx.target, 25, "private-target"),
    ] {
        fs::create_dir_all(roots.niri_dir.join("conf")).unwrap();
        fs::write(
            roots.niri_dir.join("config.kdl"),
            "include \"conf/desktop-settings.kdl\"\ninclude optional=true \"conf/manual.kdl\"\n",
        )
        .unwrap();
        let text = DesktopSettingsKdl {
            gaps,
            startup_commands: vec![vec![secret.to_string()]],
            ..Default::default()
        }
        .render_kdl()
        .unwrap();
        fs::write(roots.niri_dir.join("conf/desktop-settings.kdl"), text).unwrap();
    }
    cx.export().await;
    let target = cx.target.niri_dir.join("conf/desktop-settings.kdl");
    let before = fs::read_to_string(&target).unwrap();
    let plan = cx.plan(Action::Import).await;
    let item = plan
        .items()
        .iter()
        .find(|i| i.scope == Some(Scope::Desktop))
        .unwrap();
    assert_eq!(item.status, Status::Ready);
    assert!(!item.details.contains("private-"));
    assert!(!cx.target.state_dir.exists());
    {
        use crate::managed_file::{DirectoryLock, open_dir};
        let _trial = DirectoryLock::acquire(open_dir(&cx.target.niri_dir).unwrap()).unwrap();
        assert!(
            plan.apply(Scope::Desktop, Default::default())
                .await
                .is_err()
        );
        assert!(!cx.target.state_dir.exists());
        assert_eq!(fs::read_to_string(&target).unwrap(), before);
    }
    let manual = cx.target.niri_dir.join("conf/manual.kdl");
    fs::write(&manual, "// local edit after confirmation\n").unwrap();
    assert!(
        plan.apply(Scope::Desktop, Default::default())
            .await
            .is_err()
    );
    assert!(!cx.target.state_dir.exists());
    assert_eq!(fs::read_to_string(&target).unwrap(), before);
    let plan = cx.plan(Action::Import).await;
    plan.apply(Scope::Desktop, Default::default())
        .await
        .unwrap();
    let text = fs::read_to_string(&target).unwrap();
    assert!(text.contains("private-target") && !text.contains("private-source"));
    assert_eq!(DesktopSettingsKdl::parse_kdl(&text).gaps, 11);
    let undo = cx.plan(Action::Undo).await;
    undo.apply(Scope::Desktop, Default::default())
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), before);
    fs::write(&manual, "not-a-niri-directive 5\n").unwrap();
    let blocked = cx.plan(Action::Import).await;
    assert!(
        blocked
            .items()
            .iter()
            .any(|i| i.scope == Some(Scope::Desktop) && i.status == Status::Tree)
    );
    assert!(
        blocked
            .apply(Scope::Desktop, Default::default())
            .await
            .is_err()
    );
    blocked
        .apply(Scope::Language, Default::default())
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), before);
}

#[tokio::test]
async fn bundle_disallows_hardlinked_archives_and_lost_versions_without_diagnostic_leaks() {
    let cx = Fixture::new();
    cx.export().await;
    let hidden = cx.dir.path().join("not-public-credential.tar.gz");
    fs::hard_link(&cx.archive, &hidden).unwrap();
    let err = preview_portable_bundle_in(&cx.target, &hidden)
        .await
        .unwrap_err();
    assert!(!err.to_string().contains("not-public"));
    fs::remove_file(&hidden).unwrap();
    let plan = cx.plan(Action::Import).await;
    fs::remove_file(&cx.archive).unwrap();
    assert!(
        plan.apply(Scope::Language, Default::default())
            .await
            .is_err()
    );
    assert!(!cx.target.state_dir.exists());
}

#[tokio::test]
async fn bundle_raw_records_reject_name_extensions_sparse_and_hidden_aliases() {
    let cx = Fixture::new();
    cx.export().await;
    let mut raw = Vec::new();
    flate2::read::GzDecoder::new(fs::File::open(&cx.archive).unwrap())
        .read_to_end(&mut raw)
        .unwrap();
    let original = raw[..512].to_vec();
    for kind in *b"LKgxS1234560" {
        let mut hdr = tar::Header::new_ustar();
        hdr.as_mut_bytes().copy_from_slice(&original);
        hdr.set_entry_type(tar::EntryType::new(kind));
        if kind == b'0' {
            hdr.as_mut_bytes()[90] = b'a';
        }
        hdr.set_cksum();
        raw[..512].copy_from_slice(hdr.as_bytes());
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&raw).unwrap();
        fs::write(&cx.archive, gz.finish().unwrap()).unwrap();
        assert!(
            preview_portable_bundle_in(&cx.target, &cx.archive)
                .await
                .is_err()
        );
    }
    assert!(!cx.target.state_dir.exists());
}

#[tokio::test]
async fn bundle_terminal_palette_does_not_follow_a_recreated_installation_link() {
    let fx = Fixture::new();
    let repo = fx.dir.path().join("checkout");
    let rel = "theme/alacritty.toml";
    for (root, red) in [(&fx.source.niri_dir, "#ABCDEF"), (&repo, "#111111")] {
        fs::create_dir_all(root.join("theme")).unwrap();
        fs::write(
            root.join(rel),
            format!("[colors.normal]\nred = \"{red}\"\n"),
        )
        .unwrap();
    }
    fs::create_dir_all(fx.target.niri_dir.parent().unwrap()).unwrap();
    let replace = || {
        let temporary = fx.dir.path().join("new-link");
        symlink("../checkout", &temporary).unwrap();
        fs::rename(temporary, &fx.target.niri_dir).unwrap();
    };
    replace();
    fx.export().await;
    let action = Scope::ThemeTerminal;
    let preview = fx.plan(Action::Import).await;
    replace();
    assert!(preview.apply(action, Default::default()).await.is_err());
    assert!(
        fs::read_to_string(repo.join(rel))
            .unwrap()
            .contains("#111111")
    );
    fx.plan(Action::Import)
        .await
        .apply(action, Default::default())
        .await
        .unwrap();
    let undo = fx.plan(Action::Undo).await;
    replace();
    assert!(undo.apply(action, Default::default()).await.is_err());
    assert!(
        fx.plan(Action::Undo)
            .await
            .apply(action, Default::default())
            .await
            .is_err()
    );
    assert!(
        fs::read_to_string(repo.join(rel))
            .unwrap()
            .contains("#ABCDEF")
    );
}
