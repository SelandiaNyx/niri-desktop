//! Unit tests for `wallpaper_engine::scanner::library_scan`: Bidi/control sanitization,
//! tag/length bounds, Workshop path-traversal confinement, scan depth/hidden/symlink bounds,
//! and resolution/aspect classification.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use super::metadata::{
    MAX_TAGS, MAX_TITLE_CHARS, classify_resolution_and_aspect, sanitize_wallpaper_text,
};
use super::{
    describe_standalone_media_file, parse_workshop_project_dir, scan_dir_recursive,
    scan_wallpaper_roots_isolated,
};
use crate::wallpaper_engine::scanner::models::{
    AspectCategory, MAX_LIBRARY_ITEMS, WallpaperKind, WallpaperResolution, WallpaperSource,
};
use crate::wallpaper_engine::state::WallpaperStateFile;

fn make_temp_dir(label: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "niridesk-libscan-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn sanitizes_bidi_control_chars_and_bounds_workshop_and_standalone_metadata() {
    assert_eq!(
        sanitize_wallpaper_text(
            "  \u{FEFF}Neon\t\u{202E}City\n\r\u{2066}Night\x07\x1B\u{200B}  ",
            64
        )
        .as_deref(),
        Some("Neon City Night")
    );
    assert_eq!(sanitize_wallpaper_text("\u{202E}\u{061C}\x07\t\n ", 64), None);

    let root = make_temp_dir("bidi");
    let proj_dir = root.join("steamapps/workshop/content/431960/123456");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::write(proj_dir.join("bg.mp4"), b"MP4_STUB").unwrap();
    let long_title = format!("A\u{202E}\tB{}", "x".repeat(MAX_TITLE_CHARS + 50));
    let many_tags: Vec<String> = (0..(MAX_TAGS + 20))
        .map(|i| format!("tag\u{2066}{i}\x07"))
        .collect();
    let project_json = serde_json::json!({
        "title": long_title,
        "type": "scene",
        "file": "bg.mp4",
        "tags": many_tags,
        "contentrating": "Everyone\u{202E}\nSafe"
    });
    let json_path = proj_dir.join("project.json");
    fs::write(&json_path, serde_json::to_vec(&project_json).unwrap()).unwrap();

    let state = WallpaperStateFile::default();
    let item = parse_workshop_project_dir(&proj_dir, &json_path, &state).unwrap();
    assert_eq!(item.source, WallpaperSource::SteamWorkshop);
    assert_eq!(item.kind, WallpaperKind::Video);
    assert!(item.title.starts_with("A B"));
    assert_eq!(item.title.chars().count(), MAX_TITLE_CHARS);
    assert!(!item.title.contains('\u{202E}'));
    assert_eq!(item.tags.len(), MAX_TAGS);
    assert!(item.tags.iter().all(|t| !t.contains('\u{2066}') && !t.contains('\x07')));
    assert_eq!(item.content_rating, "Everyone Safe");

    // Standalone filenames containing Bidi/control chars are sanitized too.
    let nasty_img = root.join("cool_\u{202E}sky-v2.png");
    fs::write(&nasty_img, b"PNG_STUB").unwrap();
    let standalone = describe_standalone_media_file(&nasty_img, &state).unwrap();
    assert_eq!(standalone.title, "cool sky v2");
    assert!(!standalone.title.contains('\u{202E}'));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn enforces_scan_depth_dotfile_item_bounds_and_workshop_path_confinement() {
    let root = make_temp_dir("bounds");
    let state = WallpaperStateFile::default();

    // Depth 3 is scanned; depth 4 must be ignored.
    let depth3 = root.join("d1/d2/d3");
    let depth4 = depth3.join("d4");
    fs::create_dir_all(&depth4).unwrap();
    fs::write(depth3.join("ok_depth3.png"), b"PNG3").unwrap();
    fs::write(depth4.join("too_deep.png"), b"PNG4").unwrap();

    // Dot-prefixed directories and files must be skipped.
    let hidden_dir = root.join(".hidden");
    fs::create_dir_all(&hidden_dir).unwrap();
    fs::write(hidden_dir.join("secret.png"), b"PNGH").unwrap();
    fs::write(root.join(".dotfile.png"), b"PNGD").unwrap();

    let snap = scan_wallpaper_roots_isolated(&state, std::slice::from_ref(&root));
    assert_eq!(snap.items.len(), 1);
    assert_eq!(snap.items[0].title, "ok depth3");
    assert!(!snap.truncated);

    // Path traversal in Workshop `file` and `preview` must not escape `project_dir`.
    let outside = root.join("outside.png");
    fs::write(&outside, b"OUTSIDE").unwrap();
    let proj_dir = root.join("proj");
    fs::create_dir_all(&proj_dir).unwrap();
    let json_path = proj_dir.join("project.json");
    fs::write(
        &json_path,
        serde_json::json!({
            "title": "Traversal Test",
            "type": "image",
            "file": "../outside.png",
            "preview": "../outside.png"
        })
        .to_string(),
    )
    .unwrap();
    let item = parse_workshop_project_dir(&proj_dir, &json_path, &state).unwrap();
    assert_eq!(item.media_path, proj_dir);
    assert!(item.preview_path.is_none());

    // Pre-filled `out` at MAX_LIBRARY_ITEMS stops recursion immediately.
    let mut visited = HashSet::new();
    let mut out = HashMap::new();
    for i in 0..MAX_LIBRARY_ITEMS {
        out.insert(format!("synthetic-{i}"), item.clone());
    }
    scan_dir_recursive(&root, 0, &state, &mut visited, &mut out);
    assert_eq!(out.len(), MAX_LIBRARY_ITEMS);
    assert!(visited.is_empty());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn classifies_resolution_and_aspect_from_tags_and_pixel_dimensions() {
    assert_eq!(
        classify_resolution_and_aspect(&[], Some((3440, 1440))),
        (WallpaperResolution::Ultrawide, AspectCategory::Ultrawide21x9)
    );
    assert_eq!(
        classify_resolution_and_aspect(&[], Some((1080, 1920))),
        (WallpaperResolution::Portrait, AspectCategory::Portrait)
    );
    assert_eq!(
        classify_resolution_and_aspect(&["2560 x 1440".to_string()], Some((1920, 1080))),
        (WallpaperResolution::Qhd2K, AspectCategory::Standard16x9)
    );
    assert_eq!(
        classify_resolution_and_aspect(&[], Some((1600, 1200))),
        (WallpaperResolution::Fhd1080p, AspectCategory::Other)
    );
    assert_eq!(
        classify_resolution_and_aspect(&[], Some((1280, 960))),
        (WallpaperResolution::Unknown, AspectCategory::Other)
    );
}

#[test]
fn rejects_symlink_standalone_and_bounds_workshop_id_tags_and_control_paths() {
    use std::os::unix::fs::symlink;

    let root = make_temp_dir("parser-sec");
    let state = WallpaperStateFile::default();

    let real_img = root.join("real.png");
    fs::write(&real_img, b"PNG_DATA").unwrap();
    let sym_img = root.join("link.png");
    symlink(&real_img, &sym_img).unwrap();
    assert!(describe_standalone_media_file(&sym_img, &state).is_none());

    let proj_dir = root.join("non_numeric_proj");
    fs::create_dir_all(&proj_dir).unwrap();
    fs::write(proj_dir.join("ok.png"), b"PNG").unwrap();
    let mut tags: Vec<String> = (0..300).map(|_| "\u{202E}\x07 ".to_string()).collect();
    tags.push("LateTag".to_string());
    let json_path = proj_dir.join("project.json");
    fs::write(
        &json_path,
        serde_json::json!({
            "title": "Bounds",
            "type": "image",
            "workshopid": "1234567890123456789012345678901234567890",
            "file": "ok.png\n",
            "preview": "ok.png\x1b",
            "tags": tags
        })
        .to_string(),
    )
    .unwrap();
    let item = parse_workshop_project_dir(&proj_dir, &json_path, &state).unwrap();
    assert!(item.workshop_id.is_none());
    assert_eq!(item.media_path, proj_dir);
    assert!(item.preview_path.is_none());
    assert!(item.tags.is_empty());

    let _ = fs::remove_dir_all(&root);
}
