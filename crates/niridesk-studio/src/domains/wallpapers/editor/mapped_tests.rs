//! Real GTK controls in the private Broadway suite. No host compositor,
//! player, settings, media or application socket is made available. The
//! fixture checks cancellation, failed confirmation and late GTK callbacks.

use super::{Change, Feedback, WallpaperResult};
use super::super::build_wallpapers_domain;
use crate::{domains::DomainCoordinator,runtime::StudioRuntime};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperStateFile;
use std::rc::Rc;
use libadwaita::prelude::*;
use niridesk_ipc::StudioTab;
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn until(tag: &str, test: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !test() {
        assert!(Instant::now() < end, "timed out waiting for {tag}");
        let _ = glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn find<T: IsA<gtk4::Widget>>(
    widget: &impl IsA<gtk4::Widget>,
    check: &impl Fn(&T) -> bool,
) -> Option<T> {
    let mut it = widget.first_child();
    while let Some(item) = it {
        it = item.next_sibling();
        if let Ok(found) = item.clone().downcast::<T>()
            && check(&found)
        {
            return Some(found);
        }
        if let Some(found) = find(&item, check) {
            return Some(found);
        }
    }
    None
}


fn named<T: IsA<gtk4::Widget>>(root: &impl IsA<gtk4::Widget>, name: &str) -> T {
    find(root,&|w: &T| w.widget_name() == name)
        .unwrap_or_else(||panic!("missing widget {name}"))
}

fn respond(window: &libadwaita::Window, label:&str) {
    until("confirmation",|| window.visible_dialog().is_some());
    let dialog=window.visible_dialog().unwrap()
        .downcast::<libadwaita::AlertDialog>().unwrap();
    assert_eq!(dialog.default_response().as_deref(),Some("cancel"));
    let button = find(&dialog,&|b: &gtk4::Button| b.label().as_deref()==Some(label))
        .unwrap_or_else(||panic!("missing response {label}"));
    button.emit_clicked();
    until("confirmation closed",|| window.visible_dialog().is_none());
}

fn exercise(path:&Path,loc:UiLocale) {
    // Write a document that is deliberately not in the serializer's
    // formatting. Undo must recover the exact original, including unknowns.
    let original="{\n  \"custom\" : [0, true] \n}\n";
    fs::write(path,original).unwrap();
    let (mut rt,mut initial) = StudioRuntime::initialize_fast(true).unwrap();
    assert!(rt.niri.is_none());
    assert!(!rt.socket_path.exists());
    rt.theme_state.borrow_mut().locale = loc;
    let editor = Rc::clone(&rt.wallpapers);
    assert!(editor.document.borrow().is_some());
    let host=gtk4::Overlay::new();
    let toast=libadwaita::ToastOverlay::new();
    let coord=DomainCoordinator::new(toast.clone(),host.clone(),StudioTab::Wallpapers);
    let window=libadwaita::Window::new();
    window.set_default_size(728,628);
    window.set_content(Some(&host));
    host.set_child(Some(&toast));

    initial.niri_outputs=vec![serde_json::from_value(serde_json::json!({
        "name":"virtual","current_mode":0,"model":"virtual test monitor"
    })).unwrap()];
    let preview=build_wallpapers_domain(&rt,&initial,&coord);
    assert!(!named::<gtk4::Button>(&preview,"wp-apply").is_sensitive());
    drop(preview);
    rt.read_only_mode=false;
    let page=build_wallpapers_domain(&rt,&initial,&coord);
    toast.set_child(Some(&page));
    window.present();
    let apply=named::<gtk4::Button>(&page,"wp-apply");
    let undo=named::<gtk4::Button>(&page,"wp-undo");
    let reload=named::<gtk4::Button>(&page,"wp-reload");
    let status=named::<gtk4::Label>(&page,"wp-review-status");
    let stack=editor.view().unwrap().stack.upgrade().unwrap();
    stack.set_visible_child_name("scene-controls");
    let blur=named::<gtk4::Switch>(&page,"wp-display-blur");
    until("scene mapped",|| blur.is_mapped() && apply.is_sensitive());
    assert!(page.measure(gtk4::Orientation::Horizontal,-1).0<=728);
    assert_eq!(fs::read_to_string(path).unwrap(),original);
    blur.set_active(!blur.is_active());
    until("debounced live edit",|| editor.status.get()==Feedback::Pending(WallpaperResult::Unconfirmed)
        && !editor.submitting.get());
    let saved=fs::read_to_string(path).unwrap();
    assert_ne!(saved,original);
    assert!(saved.contains("[0, true]"));
    assert!(status.text().contains(tr(loc,"已保存","Saved")));
    assert!(undo.is_sensitive());
    let revision=editor.document.borrow().as_ref().unwrap().revision();
    apply.emit_clicked();
    until("retry",|| !editor.submitting.get());
    assert_eq!(editor.document.borrow().as_ref().unwrap().revision(),revision);
    undo.emit_clicked();
    respond(&window,tr(loc,"取消","Cancel"));
    assert_eq!(fs::read_to_string(path).unwrap(),saved);
    undo.emit_clicked();
    respond(&window,tr(loc,"撤销并应用","Undo and apply"));
    until("undo",|| !editor.submitting.get() && !undo.is_sensitive());
    assert_eq!(fs::read_to_string(path).unwrap(),original);
    // An old, still referenced control can no longer modify the draft.
    blur.set_active(!blur.is_active());
    assert!(editor.dirty.get().is_none());

    let active=named::<gtk4::Switch>(&page,"wp-display-blur");
    active.set_active(!active.is_active());
    let external=r#"{"outputs":{"virtual":{"selection":{"path":"/missing","mode":"preview"}},"offline":{"zoom":1.4}},"custom":[9]}"#;
    fs::write(path,external).unwrap();
    until("conflict",||editor.status.get()==Feedback::Conflict && !editor.submitting.get());
    assert!(!apply.is_sensitive());
    assert_eq!(fs::read_to_string(path).unwrap(),external);
    reload.emit_clicked();
    respond(&window,tr(loc,"放弃并载入","Discard and reload"));
    until("reload",||editor.status.get()==Feedback::Ready && !editor.submitting.get());

    stack.set_visible_child_name("outputs-policies");
    let reset=named::<gtk4::Button>(&page,"wp-display-reset");
    let dropdown=named::<gtk4::DropDown>(&page,"wp-display-selection");
    until("output mapped",||reset.is_mapped() && reset.is_sensitive());
    assert!(dropdown.selected()>0);
    assert!(dropdown.has_css_class("nd-user-content"));
    let disconnected=named::<gtk4::Box>(&page,"wp-offline-display");
    assert!(find(&disconnected,&|l:&gtk4::Label|l.has_css_class("nd-user-content")).is_some());
    assert!(page.measure(gtk4::Orientation::Horizontal,-1).0<=728);
    reset.emit_clicked();
    assert_eq!(editor.dirty.get(),Some(Change::Layout));
    assert_eq!(fs::read_to_string(path).unwrap(),external);
    apply.emit_clicked();
    until("unassigned display",||editor.status.get()==Feedback::MissingSources(1) && !editor.submitting.get());
    assert_eq!(fs::read_to_string(path).unwrap(),external);
    let offline = named::<gtk4::Box>(&page,"wp-offline-display");
    let clear = find(&offline,&|_: &gtk4::Button|true).unwrap();
    clear.emit_clicked();
    drop((clear,offline));
    apply.emit_clicked();
    until("no compositor",||editor.status.get()==Feedback::DisplaysChanged && !editor.submitting.get());
    assert_eq!(fs::read_to_string(path).unwrap(),external);
    let old=Rc::downgrade(&editor.view().unwrap());
    drop((blur,active,reset,dropdown,disconnected,status,reload,undo,apply,stack));
    window.close();
    toast.set_child(gtk4::Widget::NONE);
    drop((page,coord,window,toast,host));
    until("detached workspace",||old.upgrade().is_none());
    let controller=Rc::downgrade(&editor);
    drop((editor,rt));
    until("detached controller",||controller.upgrade().is_none());
}

#[test]
#[ignore="only tools/check-studio-wallpaper.sh supplies the private file and socket namespace"]
fn saved_applied_and_stale_are_distinct_in_both_languages() {
    assert_eq!(env::var("NIRIDESK_STUDIO_FIXTURE").unwrap(),"wallpaper");
    assert_eq!(env::var("GDK_BACKEND").unwrap(),"broadway");
    assert_ne!(env::var("OUTER_NET").unwrap(), fs::read_link("/proc/self/ns/net").unwrap().to_string_lossy());
    let root=PathBuf::from("/run/fixture/.local/state/niridesk");
    assert_eq!(env::current_dir().unwrap(),Path::new("/run/fixture"));
    assert_eq!(niridesk_sys::state_root_dir(),root);
    fs::create_dir_all(&root).unwrap();
    assert_eq!(root.canonicalize().unwrap(),root);
    let path=WallpaperStateFile::default_path();
    assert_eq!(path,root.join("wallpaper.json"));
    let (tx,rx)=std::sync::mpsc::channel();
    crate::run_on_adw_test_thread(move ||{
        for loc in UiLocale::ALL {exercise(&path,loc);}
        tx.send(()).unwrap();
    });
    rx.try_recv().expect("GTK not available");
    println!("WALLPAPER_EDITS_VERIFIED");
    println!("WALLPAPER_TEARDOWN_VERIFIED");
}
