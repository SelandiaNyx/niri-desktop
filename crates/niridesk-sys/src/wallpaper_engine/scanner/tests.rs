//! Unit & fuzz tests for Steam VDF parsing, Workshop `431960` scanning, streaming SHA-256
//! deduplication/import, and symlink-cycle/oversized manifest rejection.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use super::library_scan::scan_dir_recursive;
use super::*;
use crate::db::sha256_hex;
use crate::wallpaper_engine::state::WallpaperStateFile;

#[test]
fn parses_steam_vdf_workshop_431960_project_and_preserves_extra_wallpaper_json_fields() {
    let tmp = env::temp_dir().join(format!(
        "niridesk-wp-test-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let workshop_item_dir = tmp.join("steamapps/workshop/content/431960/3031680243");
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
    let app_dir = tmp.join("steamapps/workshop/content/431960/9999999");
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
    let state_file_path = tmp.join("wallpaper.json");
    fs::write(&state_file_path, serde_json::to_vec(&raw_state).unwrap()).unwrap();

    let loaded = WallpaperStateFile::load_from(&state_file_path).unwrap();
    assert!(loaded.extra.contains_key("scene_properties"));

    let snap = scan_wallpaper_roots_isolated(
        &loaded,
        &[tmp.join("steamapps/workshop/content/431960")],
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

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn hardcoded_local_dir_and_sha256_import_dedup_work() {
    assert!(default_local_wallpapers_dir().ends_with("Pictures/Wallpapers"));

    let tmp = env::temp_dir().join(format!(
        "niridesk-wp-dedup-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let dest = tmp.join("Wallpapers");
    let src_dir = tmp.join("Incoming");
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

    let _ = fs::remove_dir_all(&tmp);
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
    let tmp_hash_file = env::temp_dir().join(format!(
        "niridesk-stream-sha256-{}.bin",
        std::process::id()
    ));
    let payload = vec![0x5A_u8; 200 * 1024 + 137];
    fs::write(&tmp_hash_file, &payload).unwrap();
    let (len, digest, exact) = file_content_fingerprint_sha256(&tmp_hash_file).unwrap();
    assert!(exact);
    assert_eq!(len, payload.len() as u64);
    assert_eq!(digest, sha256_hex(&payload));
    let _ = fs::remove_file(&tmp_hash_file);

    let unique_dir = env::temp_dir().join(format!(
        "niridesk-wp-dryrun-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let wp_dir = unique_dir.join("local");
    fs::create_dir_all(&wp_dir).unwrap();
    let orig = wp_dir.join("01-niridesk.png");
    let dup = wp_dir.join("02-nd-copy.png");
    let dup_bytes = b"DUP_PAYLOAD_123456789";
    fs::write(&orig, dup_bytes).unwrap();
    fs::write(&dup, dup_bytes).unwrap();

    let corrupt_path = unique_dir.join("wallpaper.json");
    fs::write(&corrupt_path, b"{\"active_wallpaper\": ").unwrap();
    assert!(WallpaperStateFile::load_from(&corrupt_path).is_err());

    let preview = find_local_wallpaper_duplicates(&wp_dir).unwrap();
    assert_eq!(preview, vec![(dup.clone(), dup_bytes.len() as u64)]);
    assert!(dup.is_file(), "dry-run must not delete duplicates");

    assert_eq!(deduplicate_local_wallpapers_dir(&wp_dir).unwrap(), 1);
    assert!(!dup.exists());
    assert!(find_local_wallpaper_duplicates(&wp_dir).unwrap().is_empty());

    let _ = fs::remove_dir_all(&unique_dir);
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

    let unique = env::temp_dir().join(format!("niridesk-wp-symlinks-{}", std::process::id()));
    let _ = fs::remove_dir_all(&unique);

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

    let _ = fs::remove_dir_all(&unique);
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

    let unique = env::temp_dir().join(format!(
        "niridesk-wp-sec-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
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

    let _ = fs::remove_dir_all(&unique);
}
