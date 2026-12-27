//! Unit & fuzz tests for Steam VDF parsing, Workshop `431960` scanning, streaming SHA-256
//! deduplication/import, and symlink-cycle/oversized manifest rejection.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::library_scan::scan_dir_recursive;
use super::*;
use crate::db::sha256_hex;
use crate::wallpaper_engine::state::WallpaperStateFile;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-wp-scan-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn c0_c1_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

#[test]
fn parses_steam_vdf_workshop_431960_project_and_preserves_extra_wallpaper_json_fields() {
    let tmp = TempDir::new("vdf-workshop");
    let workshop_item_dir = tmp.path.join("steamapps/workshop/content/431960/3031680243");
    fs::create_dir_all(&workshop_item_dir).unwrap();

    // Create a valid 3840x2160 PNG header as `preview.png` + `scene.pkg`
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    png.extend_from_slice(&13_u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&3840_u32.to_be_bytes());
    png.extend_from_slice(&2160_u32.to_be_bytes());
    fs::write(workshop_item_dir.join("preview.png"), &png).unwrap();
    fs::write(workshop_item_dir.join("scene.pkg"), b"PKGV001").unwrap();

    // UTF-8 BOM + Workshop `project.json`
    let project_json = "\u{feff}{\"title\":\"Miku Starlight 4K\",\"type\":\"Scene\",\"file\":\"scene.pkg\",\"preview\":\"preview.png\",\"tags\":[\"Anime\",\"3840 x 2160\"],\"contentrating\":\"Everyone\"}";
    fs::write(workshop_item_dir.join("project.json"), project_json).unwrap();

    // Verify `application` type is rejected safely
    let app_dir = tmp.path.join("steamapps/workshop/content/431960/9999999");
    fs::create_dir_all(&app_dir).unwrap();
    fs::write(
        app_dir.join("project.json"),
        r#"{"title":"Untrusted App","type":"application","file":"app.exe"}"#,
    )
    .unwrap();

    let vdf = r#"
"libraryfolders"
{
    "0"
    {
        "path"      "/home/user/.local/share/Steam"
    }
    "1"
    {
        "path"      "/mnt/games/SteamLibrary"
    }
}
"#;
    assert_eq!(
        parse_vdf_library_paths(vdf),
        vec![
            "/home/user/.local/share/Steam".to_string(),
            "/mnt/games/SteamLibrary".to_string()
        ]
    );

    // Verify lossless round-trip of extra fields (`scene_properties`, `playlists`)
    let raw_state = serde_json::json!({
        "roots": [],
        "assets": "/mnt/games/SteamLibrary/steamapps/common/wallpaper_engine/assets",
        "favorites": [workshop_item_dir.to_string_lossy()],
        "scene_properties": {
            "/mnt/games/SteamLibrary/steamapps/workshop/content/431960/3031680243": {
                "bloom": 1.25
            }
        }
    });
    let state_file_path = tmp.path.join("wallpaper.json");
    fs::write(&state_file_path, serde_json::to_vec(&raw_state).unwrap()).unwrap();

    let loaded = WallpaperStateFile::load_from(&state_file_path).unwrap();
    assert!(loaded.extra.contains_key("scene_properties"));

    let snap = scan_wallpaper_roots_isolated(
        &loaded,
        &[tmp.path.join("steamapps/workshop/content/431960")],
    );
    assert_eq!(snap.items.len(), 1, "Scene parsed and Application skipped");
    let item = &snap.items[0];
    assert_eq!(item.workshop_id.as_deref(), Some("3031680243"));
    assert_eq!(item.title, "Miku Starlight 4K");
    assert_eq!(item.kind, WallpaperKind::Scene);
    assert_eq!(item.resolution, WallpaperResolution::Uhd4K);
    assert_eq!(item.aspect, AspectCategory::Standard16x9);
    assert!(item.favorite);

    // Round-trip save must preserve `scene_properties`
    loaded.save_to(&state_file_path).unwrap();
    let reloaded = WallpaperStateFile::load_from(&state_file_path).unwrap();
    assert_eq!(
        reloaded.extra.get("scene_properties"),
        loaded.extra.get("scene_properties")
    );
}

#[test]
fn hardcoded_local_dir_and_sha256_import_dedup_work() {
    assert!(default_local_wallpapers_dir().ends_with("Pictures/Wallpapers"));

    let tmp = TempDir::new("dedup");
    let dest = tmp.path.join("Wallpapers");
    let src_dir = tmp.path.join("Incoming");
    fs::create_dir_all(&dest).unwrap();
    fs::create_dir_all(&src_dir).unwrap();

    let src_a = src_dir.join("miku-a.png");
    let src_b_dup = src_dir.join("miku-copy.png");
    let src_c_unique = src_dir.join("miku-b.png");
    fs::write(&src_a, b"PNG_PAYLOAD_IDENTICAL_001").unwrap();
    fs::write(&src_b_dup, b"PNG_PAYLOAD_IDENTICAL_001").unwrap();
    fs::write(&src_c_unique, b"PNG_PAYLOAD_DIFFERENT_002").unwrap();

    let (first_path, copied1) = import_file_to_wallpapers_dir(&src_a, &dest).unwrap();
    assert!(copied1);
    assert!(first_path.is_file());

    let (dup_path, copied2) = import_file_to_wallpapers_dir(&src_b_dup, &dest).unwrap();
    assert!(!copied2);
    assert_eq!(dup_path, first_path);

    let (_, copied3) = import_file_to_wallpapers_dir(&src_c_unique, &dest).unwrap();
    assert!(copied3);

    fs::write(dest.join("z-manual-dup.png"), b"PNG_PAYLOAD_IDENTICAL_001").unwrap();
    assert_eq!(deduplicate_local_wallpapers_dir(&dest).unwrap(), 1);
    assert!(first_path.is_file());
    assert!(!dest.join("z-manual-dup.png").exists());
}

#[test]
fn loads_live_user_wallpaper_json_and_steam_workshop_431960_readonly() {
    let wp_path = WallpaperStateFile::default_path();
    if !wp_path.is_file() {
        return;
    }
    let state = WallpaperStateFile::load_from(&wp_path).expect("parse user 174KB wallpaper.json");
    let snap = scan_wallpaper_library(&state, &[]);
    assert!(
        !snap.scanned_roots.is_empty() || !snap.items.is_empty(),
        "expected live wallpaper scan to inspect configured roots"
    );
}

#[test]
fn streaming_sha256_fingerprint_matches_in_memory_and_dry_run_duplicates_are_safe() {
    let tmp = TempDir::new("stream-sha256");
    let tmp_hash_file = tmp.path.join("stream.bin");
    let payload = vec![0x5A_u8; 200 * 1024 + 137];
    fs::write(&tmp_hash_file, &payload).unwrap();
    let (len, digest, exact) = file_content_fingerprint_sha256(&tmp_hash_file).unwrap();
    assert!(exact);
    assert_eq!(len, payload.len() as u64);
    assert_eq!(digest, sha256_hex(&payload));

    let wp_dir = tmp.path.join("local");
    fs::create_dir_all(&wp_dir).unwrap();
    let orig = wp_dir.join("01-niridesk.png");
    let dup = wp_dir.join("02-nd-copy.png");
    let dup_bytes = b"DUP_PAYLOAD_123456789";
    fs::write(&orig, dup_bytes).unwrap();
    fs::write(&dup, dup_bytes).unwrap();

    let corrupt_path = tmp.path.join("wallpaper.json");
    fs::write(&corrupt_path, b"{\"active_wallpaper\": ").unwrap();
    assert!(WallpaperStateFile::load_from(&corrupt_path).is_err());

    let preview = find_local_wallpaper_duplicates(&wp_dir).unwrap();
    assert_eq!(preview, vec![(dup.clone(), dup_bytes.len() as u64)]);
    assert!(dup.is_file(), "dry-run must not delete duplicates");

    assert_eq!(deduplicate_local_wallpapers_dir(&wp_dir).unwrap(), 1);
    assert!(!dup.exists());
    assert!(find_local_wallpaper_duplicates(&wp_dir).unwrap().is_empty());
}

#[test]
fn fuzz_parse_vdf_library_paths_never_panics() {
    let mut seed: u64 = 0x5E1A_D1A9_0001_0001;
    let corpus = [
        "\"path\"\t\t\"/mnt/Games\"\n\"invalid\\",
        "\"path\" \"\"\"\" \"unclosed",
        "\"path\"   \"C:\\\\SteamLibrary\"\r\n\0\u{1F431}",
        "{{{{}}}}\"\"\"\n\t\"path\" \"/a/b/\u{3042}\"",
    ];
    for sample in corpus {
        let _ = parse_vdf_library_paths(sample);
    }
    let tokens = [
        "\"path\"",
        " ",
        "\t",
        "\n",
        "\"",
        "\\",
        "{",
        "}",
        "/",
        "libraryfolders",
        "\"mounted\"",
        "\u{65e5}",
        "\u{1F600}",
        "0",
        "\"/mnt/data\"",
    ];
    for _ in 0..600 {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let len = ((seed >> 32) as usize % 24) + 1;
        let mut s = String::new();
        for _ in 0..len {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let idx = (seed >> 40) as usize % tokens.len();
            s.push_str(tokens[idx]);
        }
        let _ = parse_vdf_library_paths(&s);
    }
}

#[test]
fn oversized_project_json_and_symlink_cycles_are_safely_rejected() {
    use std::os::unix::fs::symlink;

    let unique_dir = TempDir::new("symlinks");
    let unique = &unique_dir.path;

    let big_dir = unique.join("big_proj");
    fs::create_dir_all(&big_dir).unwrap();
    let big_json = big_dir.join("project.json");
    let padding = " ".repeat(2_050_000);
    fs::write(
        &big_json,
        format!("{{\"title\":\"Huge\",{padding}\"type\":\"scene\"}}"),
    )
    .unwrap();
    let state = WallpaperStateFile::default();
    assert!(parse_workshop_project_dir(&big_dir, &big_json, &state).is_none());

    let outside_secret = unique.join("outside.json");
    fs::write(&outside_secret, r#"{"title":"Escape","type":"scene"}"#).unwrap();
    let sym_dir = unique.join("sym_proj");
    fs::create_dir_all(&sym_dir).unwrap();
    let sym_json = sym_dir.join("project.json");
    symlink(&outside_secret, &sym_json).unwrap();
    assert!(parse_workshop_project_dir(&sym_dir, &sym_json, &state).is_none());

    let root = unique.join("scan_root");
    let sub_a = root.join("sub_a");
    fs::create_dir_all(&sub_a).unwrap();
    fs::write(sub_a.join("safe.png"), b"PNG_DATA").unwrap();
    symlink(&root, sub_a.join("cycle_back")).unwrap();

    let mut visited = HashSet::new();
    let mut out = HashMap::new();
    scan_dir_recursive(&root, 0, &state, &mut visited, &mut out);
    assert_eq!(out.len(), 1);
}

#[test]
fn vdf_caps_and_import_bidi_and_symlink_fingerprint_guards_work() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let mut vdf = String::new();
    for i in 0..80 {
        vdf.push_str(&format!("\"path\" \"/mnt/lib{i}\"\n"));
    }
    vdf.push_str("\"path\" \"/mnt/bad\x07path\"\n");
    vdf.push_str(&format!("\"path\" \"/{}\"\n", "a".repeat(5000)));
    let parsed = parse_vdf_library_paths(&vdf);
    assert_eq!(parsed.len(), 64);
    assert!(parsed.iter().all(|p| !p.contains('\x07') && p.len() <= 4096));

    let unique_dir = TempDir::new("sec");
    let unique = &unique_dir.path;
    let dest = unique.join("dest");
    let src_dir = unique.join("src");
    fs::create_dir_all(&dest).unwrap();
    fs::create_dir_all(&src_dir).unwrap();

    let bidi_src = src_dir.join("safe\u{202E}\u{061C}\x07_art.png");
    fs::write(&bidi_src, b"BIDI_IMG_PAYLOAD").unwrap();
    let (imported, copied) = import_file_to_wallpapers_dir(&bidi_src, &dest).unwrap();
    assert!(copied);
    let fname = imported.file_name().unwrap().to_string_lossy();
    assert!(!fname.contains('\u{202E}') && !fname.contains('\u{061C}') && !fname.contains('\x07'));
    assert_eq!(fname, "safe_art.png");
    assert_eq!(
        fs::metadata(&imported).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let sym = unique.join("sym.png");
    symlink(&imported, &sym).unwrap();
    assert!(file_content_fingerprint_sha256(&sym).is_err());
}

#[test]
fn vdf_edge_cases_escapes_boundaries_and_c0_c1_bidi_audit() {
    // Escaped backslash/quote, duplicate suppression, relative paths, and exact 4096-byte boundary.
    let exact_4096 = format!("/{}", "a".repeat(4095));
    let over_4097 = format!("/{}", "b".repeat(4096));
    let vdf = format!(
        "\"path\" \"relative/steam\"\n\
         \"path\" \"\"\n\
         \"path\" \"/mnt/dup\"\n\
         \"path\" \"/mnt/dup\"\n\
         \"path\" \"/mnt/with\\\\slash\\\"quote\"\n\
         \"path\" \"{exact_4096}\"\n\
         \"path\" \"{over_4097}\"\n"
    );
    let parsed = parse_vdf_library_paths(&vdf);
    assert_eq!(
        parsed,
        vec![
            "/mnt/dup".to_string(),
            "/mnt/with\\slash\"quote".to_string(),
            exact_4096,
        ]
    );

    // All C0 controls (except `\n`/`\r` line breaks) + DEL (0x7F) must be rejected.
    for ch in ('\u{0000}'..='\u{001F}').chain(std::iter::once('\u{007F}')) {
        if matches!(ch, '\n' | '\r') {
            continue;
        }
        let sample = format!("\"path\" \"/mnt/bad{ch}lib\"");
        assert!(parse_vdf_library_paths(&sample).is_empty(), "C0/DEL {ch:?}");
    }
    // NOTE: In `dedup_and_import.rs::parse_vdf_library_paths`, an unclosed quote (e.g. from a
    // split line after `\n`) is silently accepted because the loop finishes without verifying a
    // closing `"` was seen.
    assert_eq!(parse_vdf_library_paths("\"path\" \"/mnt/bad\nlib\""), vec!["/mnt/bad"]);
    // NOTE: Real prod hardening gap in `dedup_and_import.rs::parse_vdf_library_paths`:
    // the filter `!val.bytes().any(|b| b < 0x20 || b == 0x7f)` rejects C0 + DEL only, so C1
    // controls (`U+0080..=U+009F`) and the 17 Bidi/invisible format chars pass through unstripped.
    let c1_sample = "\"path\" \"/mnt/lib\u{0085}x\"";
    let bidi_sample = "\"path\" \"/mnt/lib\u{202E}x\"";
    assert_eq!(parse_vdf_library_paths(c1_sample).len(), 1);
    assert_eq!(parse_vdf_library_paths(bidi_sample).len(), 1);

    // Verify our 18 non-control Unicode whitespace constant is exact.
    assert!(ALL_18_UNICODE_WS.iter().all(|c| c.is_whitespace() && !c.is_control()));
    assert_eq!(c0_c1_controls().count(), 65);
}

#[test]
fn discover_steam_libraries_deduplicates_canonical_paths_and_handles_missing_home() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new("discover-steam");
    let fake_home = tmp.path.join("home");
    let primary = fake_home.join(".local/share/Steam");
    let steamapps = primary.join("steamapps");
    let secondary = tmp.path.join("ext-steam");
    fs::create_dir_all(&steamapps).unwrap();
    fs::create_dir_all(&secondary).unwrap();

    // `.steam/steam` symlink pointing to the same canonical root must not duplicate entries.
    fs::create_dir_all(fake_home.join(".steam")).unwrap();
    symlink(&primary, fake_home.join(".steam/steam")).unwrap();

    let vdf = format!(
        "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\" \"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\" \"{}\"\n\t}}\n\t\"2\"\n\t{{\n\t\t\"path\" \"{}\"\n\t}}\n}}\n",
        primary.display(),
        secondary.display(),
        tmp.path.join("nonexistent-lib").display(),
    );
    fs::write(steamapps.join("libraryfolders.vdf"), vdf).unwrap();

    let libs = discover_steam_libraries(Some(&fake_home));
    assert_eq!(
        libs,
        vec![
            fs::canonicalize(&primary).unwrap(),
            fs::canonicalize(&secondary).unwrap(),
        ]
    );
    assert!(discover_steam_libraries(Some(&tmp.path.join("no-such-home"))).is_empty());
}

#[test]
fn import_handles_errors_collisions_dot_fallback_and_bidi_control_stripping() {
    let tmp = TempDir::new("import-edges");
    let dest = tmp.path.join("dest");
    let src = tmp.path.join("src");
    fs::create_dir_all(&dest).unwrap();
    fs::create_dir_all(&src).unwrap();

    assert!(import_file_to_wallpapers_dir(&src.join("missing.png"), &dest).is_err());
    let bad_ext = src.join("notes.txt");
    fs::write(&bad_ext, b"not media").unwrap();
    assert!(import_file_to_wallpapers_dir(&bad_ext, &dest).is_err());

    let no_ext = src.join("README");
    fs::write(&no_ext, b"no ext").unwrap();
    assert!(import_file_to_wallpapers_dir(&no_ext, &dest).is_err());

    // Source already inside `dest` returns `(canon, false)` without copying.
    let inside = dest.join("already.png");
    fs::write(&inside, b"ALREADY_HERE").unwrap();
    let (ret, copied) = import_file_to_wallpapers_dir(&inside, &dest).unwrap();
    assert!(!copied);
    assert_eq!(ret, fs::canonicalize(&inside).unwrap());

    // Filename collisions with distinct payloads append `-2`, `-3`.
    let c1 = src.join("dup.png");
    fs::write(&c1, b"PAYLOAD_ONE").unwrap();
    let (p1, ok1) = import_file_to_wallpapers_dir(&c1, &dest).unwrap();
    assert!(ok1 && p1.file_name().unwrap() == "dup.png");
    let c2 = tmp.path.join("dup.png");
    fs::write(&c2, b"PAYLOAD_TWO").unwrap();
    let (p2, ok2) = import_file_to_wallpapers_dir(&c2, &dest).unwrap();
    assert!(ok2 && p2.file_name().unwrap() == "dup-2.png");

    // Leading dot after sanitization falls back to `wallpaper.png`.
    let dot_src = src.join(".hidden.png");
    fs::write(&dot_src, b"DOT_FALLBACK").unwrap();
    let (pd, okd) = import_file_to_wallpapers_dir(&dot_src, &dest).unwrap();
    assert!(okd && pd.file_name().unwrap() == "wallpaper.png");

    // Strip all 17 Bidi/invisible chars from imported filename.
    let mut dirty_name = String::from("ok");
    dirty_name.extend(ALL_17_BIDI);
    dirty_name.push_str(".png");
    let bidi_src = src.join(&dirty_name);
    fs::write(&bidi_src, b"ALL_17_BIDI_IMG").unwrap();
    let (pb, okb) = import_file_to_wallpapers_dir(&bidi_src, &dest).unwrap();
    assert!(okb && pb.file_name().unwrap() == "ok.png");
}

#[test]
fn fingerprint_covers_empty_64kib_large_sparse_and_rejects_directories() {
    let tmp = TempDir::new("fp-bounds");

    let empty = tmp.path.join("empty.bin");
    fs::write(&empty, b"").unwrap();
    let (len, digest, exact) = file_content_fingerprint_sha256(&empty).unwrap();
    assert!(exact && len == 0 && digest == sha256_hex(b""));

    let chunk_64k = tmp.path.join("64k.bin");
    let buf = vec![0xA5_u8; 64 * 1024];
    fs::write(&chunk_64k, &buf).unwrap();
    let (len, digest, exact) = file_content_fingerprint_sha256(&chunk_64k).unwrap();
    assert!(exact && len == 65_536 && digest == sha256_hex(&buf));

    // Sparse file strictly above `FULL_SHA256_MAX_BYTES` (64 MiB) triggers `large:` sampling path.
    let sparse = tmp.path.join("big.mp4");
    let f = fs::File::create(&sparse).unwrap();
    f.set_len(64 * 1024 * 1024 + 1).unwrap();
    drop(f);
    let (len, fp, exact) = file_content_fingerprint_sha256(&sparse).unwrap();
    assert!(!exact && len == 64 * 1024 * 1024 + 1 && fp.starts_with("large:"));

    assert!(file_content_fingerprint_sha256(&tmp.path).is_err());
    assert!(find_local_wallpaper_duplicates(&tmp.path.join("missing")).unwrap().is_empty());
    assert_eq!(deduplicate_local_wallpapers_dir(&tmp.path.join("missing")).unwrap(), 0);
}

#[test]
fn workshop_parser_rejects_malformed_json_escapes_and_handles_types_and_standalone_media() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new("workshop-edges");
    let state = WallpaperStateFile::default();
    let outside = tmp.path.join("outside.png");
    fs::write(&outside, b"OUTSIDE").unwrap();

    // Non-object JSON & malformed JSON return None.
    let bad_dir = tmp.path.join("bad_proj");
    fs::create_dir_all(&bad_dir).unwrap();
    let bad_json = bad_dir.join("project.json");
    for raw in ["[]", "\"str\"", "123", "{bad"] {
        fs::write(&bad_json, raw).unwrap();
        assert!(parse_workshop_project_dir(&bad_dir, &bad_json, &state).is_none());
    }

    // Case-insensitive whitespace-padded `application` type is rejected.
    fs::write(&bad_json, r#"{"type":"  Application  ","file":"a.exe"}"#).unwrap();
    assert!(parse_workshop_project_dir(&bad_dir, &bad_json, &state).is_none());

    // Traversal `file`/`preview` falls back safely; comma-separated tags + integer workshopid work.
    let wp_dir = tmp.path.join("123456");
    fs::create_dir_all(&wp_dir).unwrap();
    let wp_json = wp_dir.join("project.json");
    let mut tags_vec: Vec<String> = (0..80).map(|i| format!("tag{i}")).collect();
    tags_vec.push("\u{202E}hidden\u{200B}tag".to_string());
    let json = serde_json::json!({
        "title": "A\tB\r\nC\u{202E}D",
        "type": "video",
        "workshopid": 987654321_u64,
        "file": "../outside.png",
        "preview": "/etc/passwd",
        "tags": tags_vec.join(","),
        "contentrating": "  Mature\u{202E}  ",
    });
    fs::write(&wp_json, serde_json::to_vec(&json).unwrap()).unwrap();
    let item = parse_workshop_project_dir(&wp_dir, &wp_json, &state).unwrap();
    assert_eq!(item.workshop_id.as_deref(), Some("987654321"));
    assert_eq!(item.kind, WallpaperKind::Video);
    assert_eq!(item.source, WallpaperSource::SteamWorkshop);
    assert_eq!(item.title, "A B CD");
    assert_eq!(item.content_rating, "Mature");
    assert_eq!(item.tags.len(), 64);
    assert!(item.preview_path.is_none());
    assert_ne!(item.media_path, outside);

    // Standalone media descriptor: rejects symlink/unsupported, sanitizes `_`/`-` & Bidi.
    let img = tmp.path.join("my_cool-\u{202E}art.png");
    fs::write(&img, b"PNG_BYTES").unwrap();
    let desc = describe_standalone_media_file(&img, &state).unwrap();
    assert_eq!(desc.title, "my cool art");
    assert_eq!(desc.effective_preview_image(), Some(img.as_path()));
    let sym = tmp.path.join("sym.png");
    symlink(&img, &sym).unwrap();
    assert!(describe_standalone_media_file(&sym, &state).is_none());
    let txt = tmp.path.join("note.txt");
    fs::write(&txt, b"hi").unwrap();
    assert!(describe_standalone_media_file(&txt, &state).is_none());

    // Dedup skips dotfiles, symlinks, and directories containing `project.json`.
    let dedup_dir = tmp.path.join("dedup_skip");
    let proj_sub = dedup_dir.join("ws_item");
    fs::create_dir_all(&proj_sub).unwrap();
    fs::write(dedup_dir.join("a.png"), b"SAME").unwrap();
    fs::write(dedup_dir.join(".hidden.png"), b"SAME").unwrap();
    symlink(dedup_dir.join("a.png"), dedup_dir.join("z_sym.png")).unwrap();
    fs::write(proj_sub.join("project.json"), r#"{"type":"scene"}"#).unwrap();
    fs::write(proj_sub.join("b.png"), b"SAME").unwrap();
    assert!(find_local_wallpaper_duplicates(&dedup_dir).unwrap().is_empty());

    let b = WallpaperBackendsInstalled::default();
    assert!(!b.has_video_backend());
}
