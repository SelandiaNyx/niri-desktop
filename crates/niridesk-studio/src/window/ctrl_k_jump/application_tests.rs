//! Synthetic launchers and cached name searches. No application discovery,
//! icon probing, launch, user preferences or window system is needed.

use super::applications::{Hit, combine};
use super::view::{MAX_JUMP_RESULTS, search_sanitized_jumps};
use crate::domains::DesktopAppIndex;
use crate::runtime::applications::Library;
use crate::search_jump::{JumpAction, build_jump_catalog};
use niridesk_ipc::UiLocale;
use niridesk_sys::DesktopAppEntry;
use std::rc::Rc;

pub(super) fn launcher(id: &str, en: &str, zh: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: id.to_string(),
        desktop_path: format!("/fixture/hiddenfolder/{id}").into(),
        name_en: en.into(),
        name_zh: Some(zh.into()),
        generic_name: None,
        comment_en: Some("privatecomment".into()),
        comment_zh: None,
        icon: Some("privateicon".into()),
        exec_raw: "neveropen --secret-argument".into(),
        exec_argv: vec!["neveropen".into()],
        working_dir: None,
        terminal: false,
        categories: vec![],
        keywords: vec!["hiddenkeyword".into()],
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}

pub(super) fn publish(library: &Library, ticket: u64, apps: Vec<DesktopAppEntry>) {
    let index = DesktopAppIndex::names_only(&apps);
    assert!(library.publish(ticket, apps, index));
}

#[test]
fn prefix_names_use_only_current_titles_and_unambiguous_ids() {
    let library = Rc::new(Library::default());
    let en = UiLocale::EnUs;
    let zh = UiLocale::ZhCn;
    assert!(library.find_apps("fox", en).is_empty());
    publish(
        &library,
        0,
        vec![
            launcher("org.example.Writer.desktop", "Example Writer", "示例写字板"),
            launcher("org.example.writer.desktop", "Example Writer", "示例写作"),
            launcher("same.desktop", "Duplicate", "重复"),
            launcher("same.desktop", "Duplicate2", "重复"),
            launcher("../outside.desktop", "Unsafe", "坏"),
            launcher("hidden\u{202e}.desktop", "Unsafe", "坏"),
            launcher("visible.desktop", "Good\u{202e} Title", "好"),
        ],
    );
    let rows = library.find_apps("writer", zh);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].title, "示例写字板");
    assert_eq!(rows[1].id(), "org.example.writer.desktop");
    assert_eq!(library.find_apps("写字", en)[0].title, "Example Writer");
    assert_eq!(library.find_apps("ORG.EXAMPLE.WRITER", zh).len(), 2);
    let exact = library.find_apps("org.example.Writer.desktop", en);
    assert_eq!(exact.len(), 1);
    assert_eq!(exact[0].id(), "org.example.Writer.desktop");
    assert_eq!(library.find_apps("good", en)[0].title, "Good Title");
    for q in [
        "",
        "same",
        "Duplicate",
        "Unsafe",
        "org.example.WRITER.desktop",
        "neveropen",
        "--secret-argument",
        "privatecomment",
        "hiddenkeyword",
        "hiddenfolder",
        "privateicon",
    ] {
        assert!(library.find_apps(q, en).is_empty(), "{q}");
    }
}

#[test]
fn same_id_refresh_and_different_library_both_retire_picks() {
    let library = Rc::new(Library::default());
    let old = launcher("test.desktop", "Canvas", "画布");
    publish(&library, 0, vec![old.clone()]);
    let pick = library.find_apps("canvas", UiLocale::EnUs).remove(0);
    assert!(pick.current());
    let other = Rc::new(Library::default());
    publish(&other, 0, vec![old.clone()]);
    assert!(pick.resolve(&other, &other.apps.borrow()).is_none());
    let mut next = old.clone();
    next.exec_raw = "replacement".into();
    publish(&library, 0, vec![next.clone()]);
    assert!(!pick.current());
    let pick = library.find_apps("画布", UiLocale::ZhCn).remove(0);
    let ticket = library.start_scan();
    assert!(!pick.current());
    let during = library.find_apps("test", UiLocale::ZhCn).remove(0);
    assert!(!library.publish(0, vec![], DesktopAppIndex::default()));
    assert!(during.current());
    publish(&library, ticket, vec![next]);
    assert!(!during.current());
    let last = library.find_apps("test", UiLocale::ZhCn).remove(0);
    drop(library);
    assert!(!last.current());
}

#[test]
fn control_nouns_stay_first_and_local_names_never_enter_actions() {
    let catalog = build_jump_catalog(&[]);
    let library = Rc::new(Library::default());
    for (word, card) in [
        ("services", "services-systemd"),
        ("进程", "perf-processes"),
        ("pid", "perf-processes"),
        ("packages", "pkg-browser"),
        ("login items", "pkg-browser"),
        ("应用", "pkg-browser"),
        ("编辑配置文件", "configs-editor"),
        ("wifi", "net-wifi"),
        ("默认应用", "default-apps"),
        ("app permissions", "pkg-flatpak-sandbox"),
        ("Canvas", "display-canvas"),
        ("画布", "display-canvas"),
    ] {
        publish(&library, 0, vec![launcher("Example.desktop", word, word)]);
        let settings = search_sanitized_jumps(&catalog, word);
        let rows = combine(settings, &library, word, UiLocale::EnUs, MAX_JUMP_RESULTS);
        assert!(
            matches!(&rows[0], Hit::Setting(item) if matches!(item.action, JumpAction::NavigateCard{card_id,..} if card_id==card)),
            "{word}"
        );
        assert!(matches!(rows[1], Hit::Application(_)));
    }
    publish(
        &library,
        0,
        vec![launcher("Sketch.desktop", "Sketchpad", "素描本")],
    );
    for q in ["Sketchpad", "sketch", "素描本", "Sketch.desktop"] {
        let rows = combine(
            search_sanitized_jumps(&catalog, q),
            &library,
            q,
            UiLocale::EnUs,
            MAX_JUMP_RESULTS,
        );
        assert!(
            matches!(&rows[0],Hit::Application(app) if app.id()=="Sketch.desktop"),
            "{q}"
        );
    }
}

#[test]
fn large_cached_catalog_limits_results_without_cloning_all_launchers() {
    let library = Rc::new(Library::default());
    let apps = (0..20_000)
        .map(|idx| {
            launcher(
                &format!("org.fixture.App{idx:05}.desktop"),
                &format!("Editor {idx:05}"),
                "编辑工具",
            )
        })
        .collect();
    publish(&library, 0, apps);
    let rows = library.find_apps("editor", UiLocale::EnUs);
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].id(), "org.fixture.App00000.desktop");
    assert_eq!(
        library.find_apps("19999", UiLocale::EnUs)[0].id(),
        "org.fixture.App19999.desktop"
    );
    assert!(library.find_apps("unrelated", UiLocale::ZhCn).is_empty());
}
