//! File conflicts, partial commit feedback and exact IPC receipts. A private
//! workspace holds both the document and a real framed Shell test socket.
//! No user media, Niri instance or running renderer is consulted.

use super::{Change, Feedback, Task, transaction::{run, Topology}, WallpaperIntent};
use niridesk_ipc::{DaemonRequest, DaemonResponse, WallpaperResult,
    protocol::WallpaperPresentation, bind_unix_listener, spawn_ipc_server};
use niridesk_sys::{WallpaperOutputOverride, fs_safe::sockets::SocketWorkspace,
    wallpaper_engine::WallpaperDocument};
use std::{fs, sync::{Arc, atomic::{AtomicUsize,Ordering}}};

fn isolated() -> Topology {
    Topology::new(None, Vec::new())
}

#[tokio::test]
async fn library_changes_undo_without_waking_the_player() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.path().join("wallpaper.json");
    let socket = root.path().join("absent.sock");
    let base = WallpaperDocument::open(&path).unwrap();
    let mut draft = base.values().clone();
    draft.favorites.push("example".into());
    let saved = run(socket.clone(), Some(base.clone()), Task::Save(Box::new(draft.clone()), Change::Catalog), isolated()).await;
    assert_eq!(saved.feedback, Feedback::Saved);
    let stale = run(socket.clone(),Some(base),Task::Save(Box::new(draft), Change::Catalog),isolated()).await;
    assert_eq!(stale.feedback, Feedback::Conflict);
    let restored = run(socket,saved.document,Task::Undo,isolated()).await;
    assert_eq!(restored.feedback,Feedback::RestoredLibrary);
    assert!(restored.rebuild);
    assert!(!path.exists());
}

#[tokio::test]
async fn active_rules_require_fresh_display_confirmation_before_save() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.path().join("wallpaper.json");
    let base = WallpaperDocument::open(&path).unwrap();
    let mut draft = base.values().clone();
    draft.outputs.insert("external".into(), WallpaperOutputOverride {
        fit_mode: Some("contain".into()), ..Default::default()
    });
    for kind in [Change::Layout,Change::Catalog,Change::Live] {
        let result = run(root.path().join("unused.sock"), Some(base.clone()),
            Task::Save(Box::new(draft.clone()),kind), isolated()).await;
        assert_eq!(result.feedback,Feedback::DisplaysChanged);
        assert!(!path.exists());
    }
}

#[tokio::test]
async fn retry_after_a_local_save_requires_the_exact_receipt_and_current_file() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.path().join("wallpaper.json");
    let socket = root.path().join("test.sock");
    let base = WallpaperDocument::open(&path).unwrap();
    let mut draft = base.values().clone();
    draft.audio.muted = true;
    let saved = run(socket.clone(),Some(base),Task::Save(Box::new(draft),Change::Live),isolated()).await;
    assert_eq!(saved.feedback,Feedback::Pending(WallpaperResult::Unconfirmed));
    let saved = saved.document.unwrap();
    assert!(saved.values().audio.muted);
    let revision = saved.revision();
    let count = Arc::new(AtomicUsize::new(0));
    let sent = count.clone();
    let file = path.clone();
    let listener = bind_unix_listener(&socket).await.unwrap();
    let (events,_) = tokio::sync::broadcast::channel(4);
    let handle = spawn_ipc_server(listener, events, move |call| {
        let file = file.clone();
        let n = sent.fetch_add(1, Ordering::SeqCst);
        async move {
            assert_eq!(call, DaemonRequest::WallpaperReviewed {revision, intent:WallpaperIntent::Apply});
            let mut requested = revision;
            let mut current = revision;
            let mut presentation = WallpaperPresentation::Preferences;
            match n {
                0 => return WallpaperResult::Accepted.response(),
                1 => requested[0] ^= 1,
                2 => current[0] ^= 1,
                3 => presentation = WallpaperPresentation::Global,
                4 => presentation = WallpaperPresentation::Display,
                5 => presentation = WallpaperPresentation::Independent{active:1,offline:0},
                6 => (),
                _ => { tokio::task::spawn_blocking(move || fs::write(file,b"{}")).await.unwrap().unwrap(); }
            }
            DaemonResponse::WallpaperApplied {requested, current, presentation}
        }
    });
    for n in 0..8 {
        let result = run(socket.clone(),Some(saved.clone()),Task::Apply,isolated()).await;
        let expected = if n == 6 { Feedback::Applied(WallpaperPresentation::Preferences) }
            else { Feedback::Rejected(WallpaperResult::Unconfirmed) };
        assert_eq!(result.feedback,expected,"reply {n}");
        assert_eq!(result.document.is_some(),n == 6);
        assert_eq!(count.load(Ordering::SeqCst),n+1);
    }
    let result = run(socket,Some(saved),Task::Undo,isolated()).await;
    assert_eq!(result.feedback,Feedback::Conflict);
    assert_eq!(fs::read(&path).unwrap(),b"{}");
    handle.abort();
}

#[tokio::test]
async fn incomplete_independent_layout_does_not_publish_or_call_shell() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.path().join("wallpaper.json");
    let base = WallpaperDocument::open(&path).unwrap();
    let mut state = base.values().clone();
    let entry = niridesk_sys::WallpaperSelectionEntry {
        path: "/source/example.png".into(), mode: "preview".into(), fallback: None,
    };
    state.set_output_wallpaper("first", Some(entry.clone()));
    for complete in [false,true] {
        if complete { state.set_output_wallpaper("second", Some(entry.clone())); }
        let topology = Topology::new(None,vec!["first".into(),"second".into()]);
        let result=run(root.path().join("unavailable"), Some(base.clone()),
            Task::Save(Box::new(state.clone()),Change::Layout),topology).await;
        // A complete draft reaches the next check for a live compositor.
        assert_eq!(result.feedback, if complete { Feedback::DisplaysChanged } else {
            Feedback::MissingSources(1)
        });
        assert!(!path.exists());
    }
}
