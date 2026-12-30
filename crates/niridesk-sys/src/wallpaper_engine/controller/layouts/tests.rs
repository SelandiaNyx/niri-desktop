//! Synthetic, private documents and media. The IPC actor lives on a
//! per-test Unix socket. No installed service, desktop or audio server is
//! needed. File contents are synthetic markers, not playable test fixtures.

mod actor;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::*;
use crate::system_ops::{TempStageDir, create_unique_stage_dir};
use crate::wallpaper_engine::{
    WallpaperFitMode, WallpaperSelectionEntry, WallpaperStateFile, describe_standalone_media_file,
    parse_workshop_project_dir, selection_entry_for_item,
};

struct Fixture {
    dir: TempStageDir,
    image: WallpaperItem,
    video: WallpaperItem,
    doc: WallpaperDocument,
}

impl Fixture {
    fn new() -> Self {
        let dir = create_unique_stage_dir("wp-plan").unwrap();
        let file = |name: &str| {
            let path = dir.0.join(name);
            fs::write(&path, b"fixture").unwrap();
            describe_standalone_media_file(&path, &WallpaperStateFile::default()).unwrap()
        };
        let image = file(r"day '& % $ \.png");
        let video = file("night.mp4");
        let doc = WallpaperDocument::open(&dir.0.join("wallpaper.json")).unwrap();
        let mut state = doc.values().clone();
        state.selection = Some(selection_entry_for_item(&image));
        state.set_output_wallpaper("west", Some(selection_entry_for_item(&video)));
        state.outputs.get_mut("west").unwrap().fit_mode = Some("contain".into());
        state.outputs.entry("away".into()).or_default().zoom = Some(1.5);
        state.display.mode = "cover".into();
        state.audio.volume = 71;
        state.playlist.enabled = true;
        state.playlist.trigger = "finished".into();
        let doc = doc.commit(&state).unwrap();
        Self {
            dir,
            image,
            video,
            doc,
        }
    }

    fn controller(&self) -> WallpaperBackendController {
        let mut controller = WallpaperBackendController::new(
            self.dir.0.join("wallpaper.json"),
            self.doc.values().clone(),
        );
        controller.set_wallpaperd_socket_path(self.dir.0.join("r"));
        controller.set_stage_enabled(false);
        controller
    }

    fn devices() -> [String; 2] {
        ["west".into(), "east".into()]
    }

    fn library(&self) -> [WallpaperItem; 2] {
        [self.video.clone(), self.image.clone()]
    }
}

#[tokio::test]
async fn committed_document_controls_exact_sources_and_independent_fit_without_a_catalog() {
    let f = Fixture::new();
    let mut session = Session::default();
    assert!(RuntimeLayout::requested(&f.doc));
    for library in [&[][..], &f.library()[..]] {
        let plan = session
            .resolve(&f.doc, &Fixture::devices(), library)
            .await
            .unwrap();
        assert!(plan.offline.iter().eq(["away"]));
        let rows = plan.entries();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "east");
        assert_eq!(rows[0].1.media_path, f.image.media_path);
        assert_eq!(rows[0].2.fit_mode(), WallpaperFitMode::Cover);
        assert_eq!(rows[1].0, "west");
        assert_eq!(rows[1].1.media_path, f.video.media_path);
        assert_eq!(rows[1].2.fit_mode(), WallpaperFitMode::Contain);
    }
    let mut state = f.doc.values().clone();
    state.outputs.get_mut("west").unwrap().selection = None;
    let selected = f.doc.commit(&state).unwrap();
    let plan = session
        .resolve(&selected, &Fixture::devices(), &[])
        .await
        .unwrap();
    assert_eq!(plan.entries()[1].1.media_path, f.image.media_path);
    assert_eq!(plan.entries()[1].2.fit_mode(), WallpaperFitMode::Contain);
    state.outputs.clear();
    let global = selected.commit(&state).unwrap();
    assert!(!RuntimeLayout::requested(&global));
    assert!(
        session
            .resolve(&global, &Fixture::devices(), &[])
            .await
            .is_err()
    );
    assert!(global.is_current().unwrap());
}

#[tokio::test]
async fn empty_ambiguous_wildcard_and_incomplete_assignments_never_reach_a_renderer() {
    let f = Fixture::new();
    let mut session = Session::default();
    for names in [
        vec![],
        vec!["west", "west"],
        vec![" west"],
        vec![""],
        vec!["ALL"],
        vec!["*"],
    ] {
        let names: Vec<_> = names.into_iter().map(String::from).collect();
        assert!(session.resolve(&f.doc, &names, &[]).await.is_err());
    }
    let mut wrong = f.video.clone();
    wrong.media_path = f.image.media_path.clone();
    assert!(
        session
            .resolve(&f.doc, &Fixture::devices(), &[wrong.clone()])
            .await
            .is_err()
    );
    assert!(
        session
            .resolve(&f.doc, &Fixture::devices(), &[wrong, f.video.clone()])
            .await
            .is_err()
    );
    let mut state = f.doc.values().clone();
    state.selection = None;
    let partial = f.doc.commit(&state).unwrap();
    assert!(
        session
            .resolve(&partial, &Fixture::devices(), &[])
            .await
            .is_err()
    );
    let plan = session
        .resolve(&partial, &["west".into()], &[])
        .await
        .unwrap();
    assert_eq!(plan.entries().len(), 1);
    assert!(matches!(
        session.resolve(&f.doc, &Fixture::devices(), &[]).await,
        Err(WallpaperError::InvalidConfig(_))
    ));
}

#[tokio::test]
async fn reviewed_video_is_not_a_preview_and_broken_sources_do_not_load_fallbacks() {
    let f = Fixture::new();
    let mut session = Session::default();
    let mut state = f.doc.values().clone();
    let mut selected = selection_entry_for_item(&f.video);
    selected.mode = "preview".into();
    selected.fallback = Some(f.image.canonical_key.clone());
    state.set_output_wallpaper("west", Some(selected.clone()));
    let preview = f.doc.commit(&state).unwrap();
    assert!(
        session
            .resolve(&preview, &Fixture::devices(), &[])
            .await
            .is_err()
    );
    selected.mode = "live".into();
    state.set_output_wallpaper("west", Some(selected));
    let live = preview.commit(&state).unwrap();
    fs::remove_file(&f.video.media_path).unwrap();
    assert!(
        session
            .resolve(&live, &Fixture::devices(), &[])
            .await
            .is_err()
    );
    symlink(&f.image.media_path, &f.video.media_path).unwrap();
    assert!(
        session
            .resolve(&live, &Fixture::devices(), &[])
            .await
            .is_err()
    );
    assert!(live.is_current().unwrap());
}

#[tokio::test]
async fn direct_files_do_not_inherit_projects_and_a_changed_project_cannot_swap_sources() {
    let f = Fixture::new();
    let mut session = Session::default();
    let project = f.dir.0.join("project.json");
    fs::write(&project, r#"{"type":"video","file":"night.mp4"}"#).unwrap();
    let plan = session
        .resolve(&f.doc, &Fixture::devices(), &[])
        .await
        .unwrap();
    assert_eq!(plan.entries()[0].1.media_path, f.image.media_path);
    let mut state = f.doc.values().clone();
    let item = parse_workshop_project_dir(&f.dir.0, &project, &state).unwrap();
    state.selection = Some(selection_entry_for_item(&item));
    let reviewed = f.doc.commit(&state).unwrap();
    let library = [item];
    let plan = session
        .resolve(&reviewed, &Fixture::devices(), &library)
        .await
        .unwrap();
    assert_eq!(plan.entries()[0].1.media_path, f.video.media_path);
    fs::write(f.dir.0.join("new.mp4"), b"other").unwrap();
    fs::write(&project, r#"{"type":"video","file":"new.mp4"}"#).unwrap();
    assert!(
        session
            .resolve(&reviewed, &Fixture::devices(), &library)
            .await
            .is_err()
    );
    for invalid in [
        r#"{"type":"application","file":"new.mp4"}"#,
        r#"{"type":"web","file":"project.json"}"#,
        r#"{"type":"video","file":"../media.mp4"}"#,
    ] {
        fs::write(&project, invalid).unwrap();
        assert!(
            session
                .resolve(&reviewed, &Fixture::devices(), &[])
                .await
                .is_err()
        );
    }
    let mut state = reviewed.values().clone();
    state.selection = Some(WallpaperSelectionEntry {
        path: Path::new("relative.png").to_string_lossy().into_owned(),
        mode: "preview".into(),
        ..Default::default()
    });
    let relative = reviewed.commit(&state).unwrap();
    assert!(
        session
            .resolve(&relative, &Fixture::devices(), &[])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_configured_layout_holds_the_playlist_even_while_waiting_for_its_renderer() {
    let f = Fixture::new();
    let mut controller = f.controller();
    assert!(!controller.has_output_layout());
    let filter = crate::wallpaper_engine::WallpaperLibraryFilter::default();
    let library = f.library();
    assert!(
        controller
            .select_next_wallpaper(&library, &filter)
            .is_none()
    );
    assert!(
        controller
            .poll_playlist_due(u64::MAX, &library, &filter)
            .is_none()
    );
    assert!(!controller.poll_video_playback_finished().await);
    controller.state_mut().outputs.clear();
    assert!(
        controller
            .select_next_wallpaper(&library, &filter)
            .is_some()
    );
    assert!(f.doc.is_current().unwrap());
}

#[tokio::test]
async fn overlapping_or_stale_lookups_never_admit_a_renderer_operation() {
    let f = Fixture::new();
    let guard = std::sync::Arc::new(());
    let mut session = Session {
        lookup: std::sync::Arc::downgrade(&guard),
        ..Default::default()
    };
    assert!(matches!(
        session.resolve(&f.doc, &Fixture::devices(), &[]).await,
        Err(WallpaperError::RendererBusy)
    ));
    drop(guard);
    let a = session
        .resolve(&f.doc, &Fixture::devices(), &[])
        .await
        .unwrap();
    assert_eq!(a.entries().len(), 2);
    let path = f.dir.0.join("wallpaper.json");
    let next = f.dir.0.join("replacement");
    fs::copy(&path, &next).unwrap();
    fs::rename(next, path).unwrap();
    assert!(matches!(
        session.resolve(&f.doc, &Fixture::devices(), &[]).await,
        Err(WallpaperError::InvalidConfig(_))
    ));
}
