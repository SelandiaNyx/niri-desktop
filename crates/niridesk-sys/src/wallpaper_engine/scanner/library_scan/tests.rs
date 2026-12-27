//! Unit tests for `wallpaper_engine::scanner::library_scan`: Bidi(17)/control(65)/Unicode-ws(18)
//! sanitization, tag/length bounds, Workshop path-traversal and symlink confinement, `application`
//! rejection, UTF-8 BOM handling, scan depth/hidden/symlink/item bounds, and resolution/aspect
//! classification.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::metadata::{
    MAX_CONTENT_RATING_CHARS, MAX_TAGS, MAX_TAG_CHARS, MAX_TITLE_CHARS,
    classify_resolution_and_aspect, is_bidi_or_format_char, sanitize_wallpaper_text,
    sniff_file_dimensions_fast,
};
use super::{
    describe_standalone_media_file, parse_workshop_project_dir, scan_dir_recursive,
    scan_wallpaper_roots_isolated,
};
use crate::wallpaper_engine::scanner::models::{
    AspectCategory, MAX_LIBRARY_ITEMS, WallpaperKind, WallpaperResolution, WallpaperSource,
};
use crate::wallpaper_engine::state::WallpaperStateFile;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS_18: [char; 18] = [
    '\t', '\n', '\u{000B}', '\u{000C}', '\r', ' ', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}',
    '\u{2002}', '\u{2003}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{3000}',
];

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory uniquely named with PID + monotonic atomic counter.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "niridesk-libscan-{label}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Build a minimal valid PNG header carrying `(width, height)` in its IHDR chunk.
fn minimal_png_header(width: u32, height: u32) -> Vec<u8> {
    let mut buf = Vec::with_capacity(33);
    buf.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    buf.extend_from_slice(&13u32.to_be_bytes());
    buf.extend_from_slice(b"IHDR");
    buf.extend_from_slice(&width.to_be_bytes());
    buf.extend_from_slice(&height.to_be_bytes());
    buf.extend_from_slice(&[8, 6, 0, 0, 0]);
    buf.extend_from_slice(&[0, 0, 0, 0]); // dummy CRC
    buf
}

#[test]
fn sanitize_wallpaper_text_covers_all_17_bidi_65_controls_and_18_unicode_ws() {
    for ch in ALL_17_BIDI {
        assert!(is_bidi_or_format_char(ch), "missing bidi {ch:?}");
        assert_eq!(
            sanitize_wallpaper_text(&format!("a{ch}b"), 16).as_deref(),
            Some("ab"),
            "bidi={ch:?}"
        );
        assert_eq!(sanitize_wallpaper_text(&ch.to_string(), 16), None);
    }

    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut seen = 0_usize;
    for ch in controls {
        seen += 1;
        let expected = if ch.is_whitespace() { "a b" } else { "ab" };
        assert_eq!(
            sanitize_wallpaper_text(&format!("a{ch}b"), 16).as_deref(),
            Some(expected),
            "ctrl={ch:?}"
        );
    }
    assert_eq!(seen, 65);

    for ch in UNICODE_WS_18 {
        assert!(ch.is_whitespace(), "expected whitespace for {ch:?}");
        assert_eq!(
            sanitize_wallpaper_text(&format!("{ch}foo{ch}{ch}bar{ch}"), 32).as_deref(),
            Some("foo bar"),
            "ws={ch:?}"
        );
        assert_eq!(sanitize_wallpaper_text(&ch.to_string(), 32), None);
    }
}

#[test]
fn sanitize_wallpaper_text_enforces_scalar_bounds_and_trailing_space_trim() {
    assert_eq!(sanitize_wallpaper_text("anything", 0), None);
    assert_eq!(sanitize_wallpaper_text("", 16), None);
    assert_eq!(
        sanitize_wallpaper_text("  \u{FEFF}Neon\t\u{202E}City\n\r\u{2066}Night\x07\x1B\u{200B}  ", 64)
            .as_deref(),
        Some("Neon City Night")
    );
    assert_eq!(sanitize_wallpaper_text("\u{202E}\u{061C}\x07\t\n ", 64), None);

    // NOTE: Unlike `text_sanitize::sanitize_single_line`, `sanitize_wallpaper_text` hard-caps
    // at `max_chars` without appending `'…'` and trims a trailing separator space.
    assert_eq!(
        sanitize_wallpaper_text("alpha beta", 6).as_deref(),
        Some("alpha")
    );
    assert_eq!(
        sanitize_wallpaper_text("alpha beta", 5).as_deref(),
        Some("alpha")
    );
    assert_eq!(
        sanitize_wallpaper_text("你好世界测试", 4).as_deref(),
        Some("你好世界")
    );
    assert_eq!(
        sanitize_wallpaper_text("🦀é你", 2).as_deref(),
        Some("🦀é")
    );
    assert_eq!(
        sanitize_wallpaper_text("ok", usize::MAX).as_deref(),
        Some("ok")
    );
}

#[test]
fn sanitizes_bidi_control_chars_and_bounds_workshop_and_standalone_metadata() {
    let root = TempDir::new("bidi");
    let proj_dir = root.path().join("steamapps/workshop/content/431960/123456");
    fs::create_dir_all(&proj_dir).expect("mkdir proj");
    fs::write(proj_dir.join("bg.mp4"), b"MP4_STUB").expect("write mp4");
    let long_title = format!("A\u{202E}\tB{}", "x".repeat(MAX_TITLE_CHARS + 50));
    let long_rating = format!("Everyone\u{202E}\n{}", "R".repeat(MAX_CONTENT_RATING_CHARS + 20));
    let many_tags: Vec<String> = (0..(MAX_TAGS + 20))
        .map(|i| format!("tag\u{2066}{i}\x07{}", "t".repeat(MAX_TAG_CHARS)))
        .collect();
    let project_json = serde_json::json!({
        "title": long_title,
        "type": "scene",
        "file": "bg.mp4",
        "tags": many_tags,
        "contentrating": long_rating
    });
    let json_path = proj_dir.join("project.json");
    // Prefix with UTF-8 BOM to verify BOM stripping before JSON deserialization.
    let mut payload = b"\xEF\xBB\xBF".to_vec();
    payload.extend_from_slice(&serde_json::to_vec(&project_json).expect("serialize json"));
    fs::write(&json_path, payload).expect("write project.json");

    let state = WallpaperStateFile::default();
    let item = parse_workshop_project_dir(&proj_dir, &json_path, &state).expect("parse item");
    assert_eq!(item.source, WallpaperSource::SteamWorkshop);
    assert_eq!(item.kind, WallpaperKind::Video);
    assert_eq!(item.workshop_id.as_deref(), Some("123456"));
    assert_eq!(item.id, "123456");
    assert!(item.title.starts_with("A B"));
    assert_eq!(item.title.chars().count(), MAX_TITLE_CHARS);
    assert!(!item.title.contains('\u{202E}'));
    assert_eq!(item.tags.len(), MAX_TAGS);
    assert!(item.tags.iter().all(|t| {
        t.chars().count() <= MAX_TAG_CHARS && !t.contains('\u{2066}') && !t.contains('\x07')
    }));
    assert_eq!(item.content_rating.chars().count(), MAX_CONTENT_RATING_CHARS);
    assert!(!item.content_rating.contains('\u{202E}'));

    // Standalone filenames containing Bidi/control chars are sanitized too.
    let nasty_img = root.path().join("cool_\u{202E}sky-v2.png");
    fs::write(&nasty_img, minimal_png_header(1920, 1080)).expect("write png");
    let standalone = describe_standalone_media_file(&nasty_img, &state).expect("standalone");
    assert_eq!(standalone.title, "cool sky v2");
    assert!(!standalone.title.contains('\u{202E}'));
    assert_eq!(standalone.dimensions, Some((1920, 1080)));
    assert_eq!(standalone.resolution, WallpaperResolution::Fhd1080p);
    assert_eq!(standalone.aspect, AspectCategory::Standard16x9);
}

#[test]
fn parses_workshop_comma_tags_numeric_id_bom_fallback_preview_and_rejects_application() {
    let root = TempDir::new("parser-modes");
    let state = WallpaperStateFile::default();

    // `type: "application"` must always be rejected.
    let app_dir = root.path().join("app_proj");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    let app_json = app_dir.join("project.json");
    fs::write(
        &app_json,
        serde_json::json!({ "title": "Unsafe", "type": "APPLICATION", "file": "run.exe" })
            .to_string(),
    )
    .expect("write app json");
    assert!(parse_workshop_project_dir(&app_dir, &app_json, &state).is_none());

    // Malformed JSON and non-object JSON return None cleanly.
    let bad_dir = root.path().join("bad_proj");
    fs::create_dir_all(&bad_dir).expect("mkdir bad");
    let bad_json = bad_dir.join("project.json");
    fs::write(&bad_json, b"[1, 2, 3]").expect("write array json");
    assert!(parse_workshop_project_dir(&bad_dir, &bad_json, &state).is_none());
    fs::write(&bad_json, b"{invalid").expect("write invalid json");
    assert!(parse_workshop_project_dir(&bad_dir, &bad_json, &state).is_none());

    // Comma-separated string tags, numeric `workshopid`, fallback `preview.png`, default rating.
    let proj_dir = root.path().join("defaultprojects/scene_proj");
    fs::create_dir_all(&proj_dir).expect("mkdir scene");
    fs::write(proj_dir.join("preview.png"), minimal_png_header(3440, 1440))
        .expect("write preview");
    let json_path = proj_dir.join("project.json");
    fs::write(
        &json_path,
        serde_json::json!({
            "title": "   \u{202E}  ",
            "workshopid": 987654u64,
            "type": "image",
            "tags": "Space, \u{2066}Neon\x07 , , Dark",
            "contentrating": "\u{200B}  "
        })
        .to_string(),
    )
    .expect("write scene json");

    let item = parse_workshop_project_dir(&proj_dir, &json_path, &state).expect("parse scene");
    assert_eq!(item.workshop_id.as_deref(), Some("987654"));
    assert_eq!(item.title, "scene_proj");
    assert_eq!(item.kind, WallpaperKind::Image);
    assert_eq!(item.source, WallpaperSource::SteamWorkshop);
    assert_eq!(item.tags, vec!["Space", "Neon", "Dark"]);
    assert_eq!(item.content_rating, "Everyone");
    assert_eq!(item.dimensions, Some((3440, 1440)));
    assert_eq!(item.aspect, AspectCategory::Ultrawide21x9);
    assert_eq!(
        item.preview_path.as_deref(),
        Some(fs::canonicalize(proj_dir.join("preview.png")).expect("canon").as_path())
    );
}

#[test]
fn enforces_scan_depth_dotfile_item_bounds_and_workshop_path_confinement() {
    let root = TempDir::new("bounds");
    let state = WallpaperStateFile::default();

    // Depth 3 is scanned; depth 4 must be ignored.
    let depth3 = root.path().join("d1/d2/d3");
    let depth4 = depth3.join("d4");
    fs::create_dir_all(&depth4).expect("mkdir depth4");
    fs::write(depth3.join("ok_depth3.png"), b"PNG3").expect("write depth3");
    fs::write(depth4.join("too_deep.png"), b"PNG4").expect("write depth4");

    // Dot-prefixed directories and files must be skipped.
    let hidden_dir = root.path().join(".hidden");
    fs::create_dir_all(&hidden_dir).expect("mkdir hidden");
    fs::write(hidden_dir.join("secret.png"), b"PNGH").expect("write hidden");
    fs::write(root.path().join(".dotfile.png"), b"PNGD").expect("write dotfile");

    let snap = scan_wallpaper_roots_isolated(&state, &[root.path().to_path_buf()]);
    assert_eq!(snap.items.len(), 1);
    assert_eq!(snap.items[0].title, "ok depth3");
    assert!(!snap.truncated);

    // Non-existent roots are ignored gracefully.
    let missing = root.path().join("does-not-exist");
    let empty_snap = scan_wallpaper_roots_isolated(&state, &[missing]);
    assert!(empty_snap.items.is_empty());
    assert!(empty_snap.scanned_roots.is_empty());
    assert!(!empty_snap.truncated);

    // Path traversal (including backslash-encoded and absolute) must not escape `project_dir`.
    let outside = root.path().join("outside.png");
    fs::write(&outside, b"OUTSIDE").expect("write outside");
    let proj_dir = root.path().join("proj");
    fs::create_dir_all(&proj_dir).expect("mkdir proj");
    let json_path = proj_dir.join("project.json");
    fs::write(
        &json_path,
        serde_json::json!({
            "title": "Traversal Test",
            "type": "image",
            "file": "..\\outside.png",
            "preview": outside.to_string_lossy()
        })
        .to_string(),
    )
    .expect("write traversal json");
    let item = parse_workshop_project_dir(&proj_dir, &json_path, &state).expect("parse traversal");
    assert_eq!(item.media_path, proj_dir);
    assert!(item.preview_path.is_none());

    // Pre-filled `out` at MAX_LIBRARY_ITEMS stops recursion immediately.
    let mut visited = HashSet::new();
    let mut out = HashMap::new();
    for i in 0..MAX_LIBRARY_ITEMS {
        out.insert(format!("synthetic-{i}"), item.clone());
    }
    scan_dir_recursive(root.path(), 0, &state, &mut visited, &mut out);
    assert_eq!(out.len(), MAX_LIBRARY_ITEMS);
    assert!(visited.is_empty());
}

#[test]
fn stops_recursion_at_project_json_and_skips_symlinked_subdirs() {
    use std::os::unix::fs::symlink;

    let root = TempDir::new("recurse-guards");
    let state = WallpaperStateFile::default();

    let proj_dir = root.path().join("proj");
    let nested = proj_dir.join("nested");
    fs::create_dir_all(&nested).expect("mkdir nested");
    fs::write(proj_dir.join("project.json"), r#"{"title":"RootProj","type":"scene"}"#)
        .expect("write proj");
    fs::write(nested.join("child.png"), b"PNG").expect("write nested child");

    let target = TempDir::new("sym-target");
    fs::write(target.path().join("escaped.png"), b"PNG").expect("write target");
    symlink(target.path(), root.path().join("sym_dir")).expect("symlink dir");

    let snap = scan_wallpaper_roots_isolated(&state, &[root.path().to_path_buf()]);
    assert_eq!(snap.items.len(), 1);
    assert_eq!(snap.items[0].title, "RootProj");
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
    assert_eq!(
        classify_resolution_and_aspect(&[], Some((3840, 2160))),
        (WallpaperResolution::Uhd4K, AspectCategory::Standard16x9)
    );
    // Zero dimensions must not divide by zero or override tag-derived values.
    assert_eq!(
        classify_resolution_and_aspect(&["4K".to_string()], Some((0, 0))),
        (WallpaperResolution::Uhd4K, AspectCategory::Standard16x9)
    );
    assert_eq!(
        classify_resolution_and_aspect(&["32:9".to_string()], None),
        (WallpaperResolution::Ultrawide, AspectCategory::Ultrawide21x9)
    );
    assert_eq!(
        classify_resolution_and_aspect(&["Mobile".to_string()], None),
        (WallpaperResolution::Portrait, AspectCategory::Portrait)
    );
}

#[test]
fn rejects_symlink_standalone_non_media_and_bounds_workshop_id_tags_and_control_paths() {
    use std::os::unix::fs::symlink;

    let root = TempDir::new("parser-sec");
    let state = WallpaperStateFile::default();

    let real_img = root.path().join("real.png");
    fs::write(&real_img, b"PNG_DATA").expect("write real");
    let sym_img = root.path().join("link.png");
    symlink(&real_img, &sym_img).expect("symlink img");
    assert!(describe_standalone_media_file(&sym_img, &state).is_none());
    assert!(sniff_file_dimensions_fast(&sym_img).is_none());

    // Unsupported extension and truncated (< 24 byte) PNG header.
    let txt = root.path().join("notes.txt");
    fs::write(&txt, b"hello").expect("write txt");
    assert!(describe_standalone_media_file(&txt, &state).is_none());
    assert!(sniff_file_dimensions_fast(&real_img).is_none());

    // Symlink inside a Workshop project pointing outside `project_dir` must be rejected.
    let outside = root.path().join("outside.png");
    fs::write(&outside, b"OUTSIDE").expect("write outside");
    let proj_dir = root.path().join("non_numeric_proj");
    fs::create_dir_all(&proj_dir).expect("mkdir proj");
    fs::write(proj_dir.join("ok.png"), b"PNG").expect("write ok");
    symlink(&outside, proj_dir.join("evil.png")).expect("symlink evil");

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
            "preview": "evil.png",
            "tags": tags
        })
        .to_string(),
    )
    .expect("write bounds json");
    let item = parse_workshop_project_dir(&proj_dir, &json_path, &state).expect("parse bounds");
    assert!(item.workshop_id.is_none());
    assert_eq!(item.media_path, proj_dir);
    assert!(item.preview_path.is_none());
    assert!(item.tags.is_empty());
}

#[test]
fn handles_video_uppercase_extensions_zero_axis_dimensions_and_missing_paths() {
    let root = TempDir::new("ext-and-bounds");
    let state = WallpaperStateFile::default();

    // Non-existent path and directory must return None cleanly from dimension sniffer.
    assert!(sniff_file_dimensions_fast(&root.path().join("missing.png")).is_none());
    assert!(sniff_file_dimensions_fast(root.path()).is_none());

    // Uppercase PNG extension and lowercase video extension are both recognized.
    let upper_png = root.path().join("Sunset_View.PNG");
    fs::write(&upper_png, minimal_png_header(2560, 1440)).expect("write upper png");
    let img_item = describe_standalone_media_file(&upper_png, &state).expect("upper png item");
    assert_eq!(img_item.kind, WallpaperKind::Image);
    assert_eq!(img_item.source, WallpaperSource::Local);
    assert_eq!(img_item.resolution, WallpaperResolution::Qhd2K);
    assert_eq!(img_item.aspect, AspectCategory::Standard16x9);

    let video = root.path().join("loop_bg.webm");
    fs::write(&video, b"WEBM_STUB").expect("write webm");
    let vid_item = describe_standalone_media_file(&video, &state).expect("webm item");
    assert_eq!(vid_item.kind, WallpaperKind::Video);
    assert_eq!(vid_item.title, "loop bg");

    // Single zero axis and missing dimensions must not divide by zero or panic (default aspect is 16:9).
    assert_eq!(
        classify_resolution_and_aspect(&[], Some((0, 1080))),
        (WallpaperResolution::Unknown, AspectCategory::Standard16x9)
    );
    assert_eq!(
        classify_resolution_and_aspect(&[], Some((1920, 0))),
        (WallpaperResolution::Unknown, AspectCategory::Standard16x9)
    );
    assert_eq!(
        classify_resolution_and_aspect(&[], None),
        (WallpaperResolution::Unknown, AspectCategory::Standard16x9)
    );

    // Non-numeric workshopid string and empty tags array are handled gracefully.
    let proj_dir = root.path().join("str_id_proj");
    fs::create_dir_all(&proj_dir).expect("mkdir proj");
    fs::write(proj_dir.join("preview.jpg"), b"JPG_STUB").expect("write preview.jpg");
    let json_path = proj_dir.join("project.json");
    fs::write(
        &json_path,
        serde_json::json!({
            "title": "Unicode 壁紙 🌃",
            "type": "web",
            "workshopid": "not-a-number",
            "tags": []
        })
        .to_string(),
    )
    .expect("write project.json");
    let item = parse_workshop_project_dir(&proj_dir, &json_path, &state).expect("parse web proj");
    assert_eq!(item.title, "Unicode 壁紙 🌃");
    assert!(item.workshop_id.is_none());
    assert!(item.tags.is_empty());
    assert_eq!(
        item.preview_path.as_deref(),
        Some(fs::canonicalize(proj_dir.join("preview.jpg")).expect("canon").as_path())
    );
}

