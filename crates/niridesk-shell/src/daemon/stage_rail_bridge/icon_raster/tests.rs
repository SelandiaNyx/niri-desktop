//! Deterministic pure-Rust security, hashing, resize, and bounded-decoding tests for
//! `stage_rail_bridge::icon_raster`.

use std::collections::HashSet;
use std::fs::{self, File};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::ColorMode;
use niridesk_ipc::stage::{MAX_STAGE_ICON_PIXELS, MAX_STAGE_TRAY_ICON_PX};
use niridesk_ipc::{DockEdge, PerfMode};
use niridesk_sys::{
    BluetoothAdapterInfo, BluetoothDeviceInfo, DesktopAppEntry, MprisPlaybackStatus,
    MprisTrackInfo, NetworkStatus, SniIconPixmap, SniItemCategory, SniItemSnapshot, SniItemStatus,
    StateStore, UserDesktopState, WirelessBatteryDevice, WirelessBatterySource,
    WirelessChargingState, WirelessDeviceKind,
};

use crate::daemon::stage_rail_bridge::state_projection::FNV1A_OFFSET_BASIS;
use crate::state::ShellModel;
use crate::surfaces::rail::bundled_icons::TelemGlyph;

use super::raster_io::{
    clamp_square_icon_dim, find_icon_file_in_dir, load_icon_theme_as_rgba8,
    load_pixbuf_as_centered_rgba8, resize_rgba8_bilinear,
};
use super::resolvers::{
    resolve_app_icon_rgba8, resolve_sni_tray_icon_rgba8, resolve_ui_slot_icon_rgba8,
};
use super::ui_specs::{UiIconKind, UiIconSpec, build_ui_icon_specs, compute_ui_slot_hash};

type RgbaIcon = (u16, u16, Vec<u8>);
type IconOutcome = Option<RgbaIcon>;
type ResizeDims = (u32, u32, u16, u16);

const TEST_SVG_CAP_BYTES: u64 = 2 * 1024 * 1024;
const TEST_RASTER_CAP_BYTES: u64 = 4 * 1024 * 1024;

// Compile-time invariants locking Stage icon bounds and hash basis expectations.
const _: () = {
    assert!(MAX_STAGE_TRAY_ICON_PX >= 16);
    assert!(MAX_STAGE_TRAY_ICON_PX == 128);
    assert!(MAX_STAGE_ICON_PIXELS == 8_192);
    assert!(64_usize * 64_usize <= MAX_STAGE_ICON_PIXELS);
    assert!(128_usize * 64_usize <= MAX_STAGE_ICON_PIXELS);
    assert!(FNV1A_OFFSET_BASIS != 0);
    assert!(TEST_SVG_CAP_BYTES < TEST_RASTER_CAP_BYTES);
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "niridesk-icon-raster-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create unique temp dir");
        Self(path)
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

fn minimal_solid_svg(color: &str) -> Vec<u8> {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\" viewBox=\"0 0 16 16\">\
         <rect width=\"16\" height=\"16\" fill=\"{color}\"/></svg>"
    )
    .into_bytes()
}

/// Valid 1×1 opaque cyan PNG bytes (used to detect SVG-to-raster loader fallthrough and test
/// non-image symlink rejection independently of magic-byte sniffing).
const MINIMAL_SOLID_PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x60, 0xF8, 0xCF, 0xC0,
    0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49,
    0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

fn base_sni_item(icon_name: &str) -> SniItemSnapshot {
    SniItemSnapshot {
        registered_id: "org.example.Test".into(),
        bus_name: ":1.99".into(),
        object_path: "/StatusNotifierItem".into(),
        interface_name: "org.kde.StatusNotifierItem".into(),
        id: "test-item".into(),
        title: "Test".into(),
        status: SniItemStatus::Active,
        category: SniItemCategory::ApplicationStatus,
        icon_name: icon_name.into(),
        icon_theme_path: None,
        icon_pixmap: None,
        label: None,
        overlay_icon_name: None,
        attention_icon_name: None,
        tooltip: None,
        item_is_menu: false,
        menu_path: None,
        owner_pid: None,
        process_name: None,
    }
}

fn solid_pixmap(width: u32, height: u32, rgba: [u8; 4]) -> SniIconPixmap {
    let n = (width as usize) * (height as usize);
    let af = u16::from(rgba[3]);
    let pr = ((u16::from(rgba[0]) * af + 127) / 255) as u8;
    let pg = ((u16::from(rgba[1]) * af + 127) / 255) as u8;
    let pb = ((u16::from(rgba[2]) * af + 127) / 255) as u8;
    SniIconPixmap {
        width,
        height,
        rgba8: rgba.repeat(n),
        cairo_bgra8_premultiplied: [pb, pg, pr, rgba[3]].repeat(n),
    }
}

fn desktop_entry(id: &str, path: PathBuf, icon: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: id.into(),
        desktop_path: path,
        name_en: id.into(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: Some(icon.into()),
        exec_raw: "app".into(),
        exec_argv: vec!["app".into()],
        working_dir: None,
        terminal: false,
        categories: vec![],
        keywords: vec![],
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}

fn ephemeral_model() -> ShellModel {
    let store = StateStore::open_in_memory().expect("in-memory store");
    ShellModel::new(true, store, UserDesktopState::default())
}

#[test]
fn find_icon_file_in_dir_rejects_traversal_bidi_control_and_relative_dirs() {
    let root = TempDir::new("find-guards");
    let theme_dir = root.path().join("icons");
    fs::create_dir_all(&theme_dir).expect("create theme dir");
    fs::write(root.path().join("secret.png"), b"nope").expect("write secret");
    let valid_icon = theme_dir.join("app-ok.png");
    fs::write(&valid_icon, b"ok").expect("write valid icon");
    let max_valid_name = "a".repeat(251); // 251 + ".png" = 255 bytes on standard FS
    let max_valid_path = theme_dir.join(format!("{max_valid_name}.png"));
    fs::write(&max_valid_path, b"ok").expect("write max-len icon");

    for name in [
        "", ".", "..", "../secret", "foo..bar", "a/b", "a\\b", "/nonexistent/niridesk-secret",
        "bad\0name", "bad\nname", "bad\rname", "bad\tname", "bad\x1bname", "bad\u{0085}name",
        "bidi\u{202E}name", "bidi\u{2066}name", "bidi\u{200F}name", "bidi\u{FEFF}name",
    ] {
        assert_eq!(find_icon_file_in_dir(&theme_dir, name), None, "name={name:?}");
    }
    assert_eq!(find_icon_file_in_dir(&theme_dir, &"z".repeat(256)), None);
    assert_eq!(find_icon_file_in_dir(&theme_dir, &max_valid_name), Some(max_valid_path));

    // Theme directory guardrails: relative, ParentDir, file instead of dir, missing dir.
    assert_eq!(find_icon_file_in_dir(Path::new("relative/icons"), "app-ok"), None);
    assert_eq!(find_icon_file_in_dir(&theme_dir.join("..").join("icons"), "app-ok"), None);
    assert_eq!(find_icon_file_in_dir(&valid_icon, "app-ok"), None);
    assert_eq!(find_icon_file_in_dir(&root.path().join("missing-dir"), "app-ok"), None);
    assert_eq!(find_icon_file_in_dir(&theme_dir, "app-ok"), Some(valid_icon));
}

#[test]
fn find_icon_file_in_dir_extension_priority_subdirs_and_symlinks() {
    let root = TempDir::new("find-prio");
    let theme_dir = root.path().join("theme");
    let sub_dir = theme_dir.join("32x32");
    fs::create_dir_all(&sub_dir).expect("create sub dir");

    // Direct extension precedence: svg > png > xpm.
    let (xpm, png, svg) = (
        theme_dir.join("prio.xpm"),
        theme_dir.join("prio.png"),
        theme_dir.join("prio.svg"),
    );
    fs::write(&xpm, b"xpm").expect("write xpm");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "prio"), Some(xpm));
    fs::write(&png, b"png").expect("write png");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "prio"), Some(png));
    fs::write(&svg, b"svg").expect("write svg");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "prio"), Some(svg));

    // Subdirectory lookup checks svg then png and intentionally ignores xpm.
    fs::write(sub_dir.join("sub-xpm.xpm"), b"xpm").expect("write sub xpm");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "sub-xpm"), None);
    let sub_png = sub_dir.join("nested.png");
    fs::write(&sub_png, b"png").expect("write sub png");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "nested"), Some(sub_png));
    let sub_svg = sub_dir.join("nested.svg");
    fs::write(&sub_svg, b"svg").expect("write sub svg");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "nested"), Some(sub_svg));

    // Symlink edge cases: valid image symlinks pass; dangling, dir, loop, and non-image targets fail.
    let dangling = theme_dir.join("dangling.png");
    symlink(root.path().join("does-not-exist.png"), &dangling).expect("dangling symlink");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "dangling"), None);
    let dir_link = theme_dir.join("dirlink.png");
    symlink(&sub_dir, &dir_link).expect("dir symlink");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "dirlink"), None);
    let fake_dir_png = root.path().join("dir.png");
    fs::create_dir_all(&fake_dir_png).expect("create dir named .png");
    let fake_dir_link = theme_dir.join("fakedir.png");
    symlink(&fake_dir_png, &fake_dir_link).expect("dir.png symlink");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "fakedir"), None);
    let secret_txt = root.path().join("secret.txt");
    fs::write(&secret_txt, b"secret").expect("write secret txt");
    let non_img_link = theme_dir.join("evil.png");
    symlink(&secret_txt, &non_img_link).expect("non-image symlink");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "evil"), None);
    let sub_evil_link = sub_dir.join("subevil.png");
    symlink(&secret_txt, &sub_evil_link).expect("subdir non-image symlink");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "subevil"), None);
    let no_ext_file = root.path().join("passwd");
    fs::write(&no_ext_file, b"root:x:0:0").expect("write extensionless target");
    let no_ext_link = theme_dir.join("noext.svg");
    symlink(&no_ext_file, &no_ext_link).expect("extensionless symlink");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "noext"), None);
    let (loop_a, loop_b) = (theme_dir.join("loopa.svg"), theme_dir.join("loopb.svg"));
    symlink(&loop_b, &loop_a).expect("loop a");
    symlink(&loop_a, &loop_b).expect("loop b");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "loopa"), None);

    let target_img = root.path().join("real.png");
    fs::write(&target_img, b"img").expect("write target img");
    let valid_link = theme_dir.join("linked.png");
    symlink(&target_img, &valid_link).expect("valid img symlink");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "linked"), Some(valid_link));
    let target_svg = root.path().join("real.svg");
    fs::write(&target_svg, minimal_solid_svg("#39C5BB")).expect("write target svg");
    let valid_svg_link = theme_dir.join("linkedsvg.svg");
    symlink(&target_svg, &valid_svg_link).expect("valid svg symlink");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "linkedsvg"), Some(valid_svg_link));
    let cross_ext_link = theme_dir.join("cross.png");
    symlink(&target_svg, &cross_ext_link).expect("cross-ext image symlink");
    assert_eq!(find_icon_file_in_dir(&theme_dir, "cross"), Some(cross_ext_link));
}

#[test]
fn bounded_icon_loader_enforces_file_corrupt_oversize_and_svg_bounds() {
    let root = TempDir::new("decode-bounds");
    let dir = root.path();

    assert!(load_pixbuf_as_centered_rgba8(dir, 32).is_none());
    assert!(load_pixbuf_as_centered_rgba8(&dir.join("missing.png"), 32).is_none());

    let empty = dir.join("empty.png");
    fs::write(&empty, b"").expect("write empty");
    assert!(load_pixbuf_as_centered_rgba8(&empty, 32).is_none());

    let corrupt_png = dir.join("corrupt.png");
    fs::write(&corrupt_png, b"\x89PNG\r\n\x1a\ntruncated").expect("write corrupt png");
    assert!(load_pixbuf_as_centered_rgba8(&corrupt_png, 32).is_none());

    let bad_svg = dir.join("bad.SVG");
    fs::write(&bad_svg, b"<svg><broken").expect("write bad svg");
    assert!(load_pixbuf_as_centered_rgba8(&bad_svg, 32).is_none());

    let dangling = dir.join("dangling.svg");
    symlink(dir.join("absent.svg"), &dangling).expect("dangling svg symlink");
    assert!(load_pixbuf_as_centered_rgba8(&dangling, 32).is_none());

    // Sparse oversized files reject immediately without allocating multi-megabyte buffers.
    let big_raster = dir.join("big.png");
    File::create(&big_raster)
        .expect("create big raster")
        .set_len(TEST_RASTER_CAP_BYTES + 1)
        .expect("set big raster len");
    assert!(load_pixbuf_as_centered_rgba8(&big_raster, 32).is_none());

    let big_svg = dir.join("big.svg");
    File::create(&big_svg)
        .expect("create big svg")
        .set_len(TEST_SVG_CAP_BYTES + 1)
        .expect("set big svg len");
    assert!(load_pixbuf_as_centered_rgba8(&big_svg, 32).is_none());

    // Valid SVG padded past the 2 MiB SVG cap (still < 4 MiB raster cap) must NOT fall through
    // to `MAX_ICON_RASTER_BYTES` + `gdk_pixbuf` decoding.
    let mut padded_svg = minimal_solid_svg("#39C5BB");
    let need_pad = (TEST_SVG_CAP_BYTES as usize + 1).saturating_sub(padded_svg.len());
    let comment_prefix = b"<!--";
    let comment_suffix = b"-->";
    padded_svg.extend_from_slice(comment_prefix);
    padded_svg.resize(
        padded_svg.len() + need_pad.saturating_sub(comment_prefix.len() + comment_suffix.len()),
        b'x',
    );
    padded_svg.extend_from_slice(comment_suffix);
    assert!(padded_svg.len() > TEST_SVG_CAP_BYTES as usize);
    assert!(padded_svg.len() < TEST_RASTER_CAP_BYTES as usize);
    let oversized_valid_svg = dir.join("oversized-valid.svg");
    fs::write(&oversized_valid_svg, &padded_svg).expect("write oversized valid svg");
    assert!(load_pixbuf_as_centered_rgba8(&oversized_valid_svg, 32).is_none());
    let oversized_svg_via_png_link = dir.join("via-link.png");
    symlink(&oversized_valid_svg, &oversized_svg_via_png_link).expect("symlink oversized svg");
    assert!(load_pixbuf_as_centered_rgba8(&oversized_svg_via_png_link, 32).is_none());
    let oversized_svgz = dir.join("oversized.svgz");
    fs::write(&oversized_svgz, &padded_svg).expect("write oversized svgz");
    assert!(load_pixbuf_as_centered_rgba8(&oversized_svgz, 32).is_none());

    // PNG payloads masquerading as `.svg`/`.svgz` must return `None` without falling through to
    // `gdk_pixbuf` magic-byte sniffing.
    let fake_svg = dir.join("fake.svg");
    fs::write(&fake_svg, MINIMAL_SOLID_PNG_1X1).expect("write fake svg");
    assert!(load_pixbuf_as_centered_rgba8(&fake_svg, 32).is_none());
    let fake_svgz = dir.join("fake.svgz");
    fs::write(&fake_svgz, MINIMAL_SOLID_PNG_1X1).expect("write fake svgz");
    assert!(load_pixbuf_as_centered_rgba8(&fake_svgz, 32).is_none());

    // Symlink validation in `load_pixbuf_as_centered_rgba8`: reject non-image targets (even with
    // valid PNG bytes), dir targets, loops, and relative paths; keep valid `.svg -> .svg` links.
    let png_in_txt = dir.join("disguised.txt");
    fs::write(&png_in_txt, MINIMAL_SOLID_PNG_1X1).expect("write png in txt");
    assert!(load_pixbuf_as_centered_rgba8(&png_in_txt, 32).is_none());
    let sneaky_link = dir.join("sneaky.png");
    symlink(&png_in_txt, &sneaky_link).expect("sneaky non-image symlink");
    assert!(load_pixbuf_as_centered_rgba8(&sneaky_link, 32).is_none());
    let fake_dir = dir.join("dir.png");
    fs::create_dir_all(&fake_dir).expect("create dir.png");
    let dir_link = dir.join("dirlink.png");
    symlink(&fake_dir, &dir_link).expect("dir link");
    assert!(load_pixbuf_as_centered_rgba8(&dir_link, 32).is_none());
    assert!(load_pixbuf_as_centered_rgba8(Path::new("relative/icon.png"), 32).is_none());

    // Valid PNG respects `clamp_square_icon_dim` (`<= MAX_STAGE_ICON_PIXELS`) even for large requests.
    let good_png = dir.join("solid.png");
    fs::write(&good_png, MINIMAL_SOLID_PNG_1X1).expect("write solid png");
    if let Some((w, h, rgba)) = load_pixbuf_as_centered_rgba8(&good_png, 200) {
        assert_eq!((w, h), (72, 72));
        assert_eq!(rgba.len(), 72 * 72 * 4);
        assert!(usize::from(w) * usize::from(h) <= MAX_STAGE_ICON_PIXELS);
    }

    // Valid SVG and valid SVG symlink rasterize cleanly within `MAX_STAGE_ICON_PIXELS`.
    let good_svg = dir.join("solid.svg");
    fs::write(&good_svg, minimal_solid_svg("#39C5BB")).expect("write solid svg");
    let good_svg_link = dir.join("alias.svg");
    symlink(&good_svg, &good_svg_link).expect("valid svg symlink");
    for (req, expected_dim) in [(0_u16, 16_u16), (24, 24), (64, 64), (200, 72)] {
        let icon: IconOutcome = load_pixbuf_as_centered_rgba8(&good_svg, req);
        if let Some((w, h, rgba)) = icon {
            assert_eq!((w, h), (expected_dim, expected_dim));
            assert_eq!(rgba.len(), usize::from(w) * usize::from(h) * 4);
            assert!(usize::from(w) * usize::from(h) <= MAX_STAGE_ICON_PIXELS);
            assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 8));
        }
    }
    if let Some((w, h, _)) = load_pixbuf_as_centered_rgba8(&good_svg_link, 24) {
        assert_eq!((w, h), (24, 24));
    }

    // Direct invariant check on `clamp_square_icon_dim`.
    for (req, expected) in [
        (0_u16, 16_u16),
        (16, 16),
        (24, 24),
        (64, 64),
        (90, 90),
        (91, 68),
        (128, 72),
        (200, 72),
    ] {
        assert_eq!(clamp_square_icon_dim(req), expected, "req={req}");
    }
    for req in 0..=256_u16 {
        let d = clamp_square_icon_dim(req);
        assert!((16..=MAX_STAGE_TRAY_ICON_PX).contains(&d));
        assert!(usize::from(d) * usize::from(d) <= MAX_STAGE_ICON_PIXELS);
    }

    // Fully transparent SVG is dropped by visibility threshold (`alpha > 8`).
    let invisible_svg = dir.join("invisible.svg");
    fs::write(
        &invisible_svg,
        b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\">\
          <rect width=\"16\" height=\"16\" fill=\"#000000\" fill-opacity=\"0\"/></svg>",
    )
    .expect("write invisible svg");
    assert!(load_pixbuf_as_centered_rgba8(&invisible_svg, 24).is_none());
}

#[test]
fn load_icon_theme_as_rgba8_rejects_unsafe_names_without_display() {
    for name in ["", "../secret", "a/b", "x\0y", "x\u{202E}y", "x\ny"] {
        assert!(load_icon_theme_as_rgba8(name, 24, None).is_none());
    }
    assert!(load_icon_theme_as_rgba8(&"a".repeat(256), 24, None).is_none());
    assert!(load_icon_theme_as_rgba8("image-missing-niridesk-test", 24, None).is_none());
}

#[test]
fn resize_rgba8_bilinear_covers_overflow_aspect_centering_and_interpolation() {
    let invalid_cases: [ResizeDims; 6] = [
        (0, 1, 4, 4),
        (1, 0, 4, 4),
        (2, 2, 0, 4),
        (2, 2, 4, 0),
        (u32::MAX, u32::MAX, 4, 4),
        (u32::MAX, 2, 4, 4),
    ];
    for (sw, sh, dw, dh) in invalid_cases {
        assert_eq!(resize_rgba8_bilinear(&[0; 16], sw, sh, dw, dh), None);
    }
    assert_eq!(resize_rgba8_bilinear(&[0; 15], 2, 2, 4, 4), None);

    // 1x1 source hits `(sw - 1.0) == 0.0` / `(sh - 1.0) == 0.0` clamp boundary.
    let one = [10_u8, 20, 30, 255];
    assert_eq!(resize_rgba8_bilinear(&one, 1, 1, 1, 1), Some(one.to_vec()));
    assert_eq!(resize_rgba8_bilinear(&one, 1, 1, 4, 4), Some(one.repeat(16)));

    // Trailing extra bytes past `src_w * src_h * 4` are ignored cleanly.
    let mut padded = one.to_vec();
    padded.extend_from_slice(&[99, 88, 77, 66]);
    assert_eq!(resize_rgba8_bilinear(&padded, 1, 1, 2, 2), Some(one.repeat(4)));

    // 4x1 horizontal strip into 2x2 keeps bottom transparent letterbox row.
    let mut expected_h = [200_u8, 100, 50, 255].repeat(2);
    expected_h.extend_from_slice(&[0_u8; 8]);
    assert_eq!(
        resize_rgba8_bilinear(&[200_u8, 100, 50, 255].repeat(4), 4, 1, 2, 2),
        Some(expected_h)
    );

    // 1x4 vertical strip into 2x2 keeps right transparent pillarbox column.
    let expected_v = vec![50, 120, 240, 255, 0, 0, 0, 0, 50, 120, 240, 255, 0, 0, 0, 0];
    assert_eq!(
        resize_rgba8_bilinear(&[50_u8, 120, 240, 255].repeat(4), 1, 4, 2, 2),
        Some(expected_v)
    );

    // 2x1 into 4x4 centers vertically with monotonic horizontal interpolation.
    let black_white = [0_u8, 0, 0, 255, 255, 255, 255, 255];
    let out = resize_rgba8_bilinear(&black_white, 2, 1, 4, 4).expect("resize 2x1 -> 4x4");
    for x in 0..4 {
        assert_eq!(out[x * 4 + 3], 0);
        assert_eq!(out[(3 * 4 + x) * 4 + 3], 0);
    }
    let row1_r: Vec<u8> = (0..4).map(|x| out[(4 + x) * 4]).collect();
    assert!(row1_r.windows(2).all(|w| w[0] < w[1]), "row1_r={row1_r:?}");
    assert_eq!((row1_r[0], row1_r[3]), (0, 255));
}

#[test]
fn resolve_sni_tray_icon_validates_paths_clamps_pixmap_and_handles_fcitx() {
    let root = TempDir::new("sni-resolve");

    for bad in ["../nonexistent-niridesk-icon.png", "relative/path/no-icon.png", ""] {
        assert!(resolve_sni_tray_icon_rgba8(&base_sni_item(bad), 26).is_none());
    }

    // Zero-dimension, short-buffer, and near-transparent (alpha <= 8) pixmaps are rejected.
    let mut bad_pix = base_sni_item("");
    bad_pix.icon_pixmap = Some(SniIconPixmap {
        width: 0,
        height: 4,
        rgba8: vec![],
        cairo_bgra8_premultiplied: vec![],
    });
    assert!(resolve_sni_tray_icon_rgba8(&bad_pix, 24).is_none());
    bad_pix.icon_pixmap = Some(solid_pixmap(2, 2, [255, 0, 0, 8]));
    assert!(resolve_sni_tray_icon_rgba8(&bad_pix, 24).is_none());
    bad_pix.icon_pixmap = Some(SniIconPixmap {
        width: 2,
        height: 2,
        rgba8: vec![255; 15],
        cairo_bgra8_premultiplied: vec![255; 15],
    });
    assert!(resolve_sni_tray_icon_rgba8(&bad_pix, 24).is_none());

    // Visibility threshold alpha == 9 succeeds and clamps target_px to `16..=64` so square SNI
    // pixmaps always stay strictly within `MAX_STAGE_ICON_PIXELS` (`8_192`).
    let mut ok_pix = base_sni_item("bad\u{202E}\nicon");
    ok_pix.id = "org.fcitx.Fcitx5".into();
    ok_pix.title = "输入法".into();
    ok_pix.icon_pixmap = Some(solid_pixmap(2, 2, [64, 180, 220, 9]));
    for (req, expected_dim) in [
        (0_u16, 16_u16),
        (16, 16),
        (32, 32),
        (64, 64),
        (90, 64),
        (91, 64),
        (128, 64),
        (200, 64),
    ] {
        let (w, h, px) = resolve_sni_tray_icon_rgba8(&ok_pix, req).expect("visible pixmap");
        assert_eq!((w, h), (expected_dim, expected_dim), "req={req}");
        assert_eq!(px.len(), usize::from(w) * usize::from(h) * 4);
        assert!(usize::from(w) * usize::from(h) <= MAX_STAGE_ICON_PIXELS);
    }

    // Direct absolute SVG file path and NeedsAttention + icon_theme_path resolution.
    let theme_dir = root.path().join("icons");
    fs::create_dir_all(&theme_dir).expect("create sni theme dir");
    fs::write(theme_dir.join("attn-bell.svg"), minimal_solid_svg("#FF6666")).expect("attn svg");
    let mut attn = base_sni_item("normal-missing");
    attn.status = SniItemStatus::NeedsAttention;
    attn.attention_icon_name = Some("attn-bell".into());
    attn.icon_theme_path = Some(theme_dir.to_string_lossy().into_owned());
    if let Some((w, h, px)) = resolve_sni_tray_icon_rgba8(&attn, 24) {
        assert_eq!((w, h, px.len()), (24, 24, 24 * 24 * 4));
    }

    let direct_svg = root.path().join("direct-tray.svg");
    fs::write(&direct_svg, minimal_solid_svg("#39C5BB")).expect("write direct svg");
    if let Some((w, h, px)) = resolve_sni_tray_icon_rgba8(&base_sni_item(&direct_svg.to_string_lossy()), 20) {
        assert_eq!((w, h, px.len()), (20, 20, 20 * 20 * 4));
    }
}

#[test]
fn ui_specs_cover_all_branches_and_slot_hashes_are_nonzero_and_sensitive() {
    let mut model = ephemeral_model();
    let base_specs = build_ui_icon_specs(&model);
    let base_slots: HashSet<&'static str> = base_specs.iter().map(|s| s.slot).collect();
    for req in ["brand", "vol", "net", "bt", "perf", "notif", "ai", "deck"] {
        assert!(base_slots.contains(req), "missing baseline slot {req}");
    }
    assert_eq!(base_slots.len(), base_specs.len());
    let mut seen_hashes = HashSet::new();
    for spec in &base_specs {
        let h = compute_ui_slot_hash(spec);
        assert_ne!(h, 0);
        assert_eq!(h, compute_ui_slot_hash(spec));
        assert!(seen_hashes.insert(h), "collision on {}", spec.slot);
    }

    // Volume threshold transitions.
    let find_slot = |m: &ShellModel, slot: &str| {
        build_ui_icon_specs(m).into_iter().find(|s| s.slot == slot).expect("slot")
    };
    for (muted, pct, expected) in [
        (true, 80_u16, "audio-volume-muted-symbolic"),
        (false, 0, "audio-volume-muted-symbolic"),
        (false, 1, "audio-volume-low-symbolic"),
        (false, 33, "audio-volume-low-symbolic"),
        (false, 34, "audio-volume-medium-symbolic"),
        (false, 66, "audio-volume-medium-symbolic"),
        (false, 67, "audio-volume-high-symbolic"),
        (false, 100, "audio-volume-high-symbolic"),
    ] {
        model.snapshot.audio_muted = muted;
        model.snapshot.audio_volume_percent = pct;
        assert_eq!(find_slot(&model, "vol").icon_name, expected);
    }

    // Network offline / wifi branches.
    model.network_status = Some(NetworkStatus {
        nm_state: 20,
        connected: false,
        connectivity: 1,
        primary_connection_type: String::new(),
        wifi_enabled: false,
        wifi_hardware_enabled: true,
        active_ssid: None,
        vpn_active: false,
        active_vpn_names: vec![],
    });
    assert_eq!(find_slot(&model, "net").icon_name, "network-offline-symbolic");
    assert_eq!(find_slot(&model, "net").tint, Some(model.theme.roles.ink_muted));
    let nm = model.network_status.as_mut().expect("nm");
    nm.connected = true;
    nm.primary_connection_type = "802-11-wireless".into();
    assert!(find_slot(&model, "net").icon_name.contains("wireless"));

    // Bluetooth powered off -> powered on -> connected.
    model.bluetooth.adapter = Some(BluetoothAdapterInfo {
        object_path: "/org/bluez/hci0".into(),
        address: "00:11:22:33:44:55".into(),
        alias: "Adapter".into(),
        powered: false,
        discovering: false,
    });
    assert_eq!(find_slot(&model, "bt").tint, Some(model.theme.roles.ink_muted));
    model.bluetooth.adapter.as_mut().expect("bt").powered = true;
    assert_eq!(find_slot(&model, "bt").tint, Some(model.theme.roles.ink));
    model.bluetooth.devices.push(BluetoothDeviceInfo {
        object_path: "/org/bluez/hci0/dev_1".into(),
        address: "AA:BB:CC:DD:EE:FF".into(),
        name: "Headphones".into(),
        icon: "audio-headset".into(),
        paired: true,
        trusted: true,
        connected: true,
        battery_percent: Some(75),
    });
    assert_eq!(find_slot(&model, "bt").tint, Some(model.theme.roles.accent));

    // Perf mode, DND, open surfaces, orientation/polarity flip, and optional slots.
    for perf in PerfMode::ALL {
        model.snapshot.perf_mode = perf;
        let expected = match perf {
            PerfMode::Performance | PerfMode::Gaming => model.theme.roles.accent,
            PerfMode::Eco | PerfMode::Balanced => model.theme.roles.ink,
        };
        assert_eq!(find_slot(&model, "perf").tint, Some(expected));
    }
    model.snapshot.dnd_enabled = true;
    model.snapshot.open_surfaces = vec!["niridesk-ai".into(), "niridesk-deck".into()];
    model.snapshot.rail_edge = DockEdge::Left;
    model.theme.mode = ColorMode::Light;
    assert_ne!(
        compute_ui_slot_hash(&find_slot(&model, "brand")),
        compute_ui_slot_hash(base_specs.iter().find(|s| s.slot == "brand").expect("brand"))
    );
    assert_eq!(find_slot(&model, "ai").tint, Some(model.theme.roles.accent));
    assert_eq!(find_slot(&model, "deck").tint, Some(model.theme.roles.accent));

    model.wireless_batteries.devices.push(WirelessBatteryDevice {
        id: "mouse-1".into(),
        name: "Mouse".into(),
        kind: WirelessDeviceKind::Mouse,
        source: WirelessBatterySource::UPower,
        percent: Some(15),
        charging_state: WirelessChargingState::Discharging,
        needs_udev_permission: false,
        dev_path: None,
        vid_pid: None,
        mac_address: None,
    });
    model.mpris = Some(MprisTrackInfo {
        bus_name: "org.mpris.MediaPlayer2.test".into(),
        player_identity: "Test".into(),
        title: "Track".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        art_url: None,
        status: MprisPlaybackStatus::Playing,
        position_us: 0,
        length_us: None,
    });
    model.snapshot.mic_muted = true;
    model.snapshot.idle_inhibited = true;
    model.snapshot.rail_show_telemetry = true;
    let full_slots: HashSet<&'static str> = build_ui_icon_specs(&model).into_iter().map(|s| s.slot).collect();
    for opt in ["batt", "media", "mic_muted", "awake", "telem_cpu", "telem_gpu", "telem_mem"] {
        assert!(full_slots.contains(opt), "missing optional slot {opt}");
    }
    assert_eq!(find_slot(&model, "batt").tint, Some(model.theme.roles.warning));

    // Distinct hashes across every UiIconKind variant.
    let mut kind_hashes = HashSet::new();
    for kind in [
        UiIconKind::ThemeSymbolic,
        UiIconKind::BrandVector { vertical: false, dark: true },
        UiIconKind::BrandVector { vertical: true, dark: false },
        UiIconKind::BundledAiRobot,
        UiIconKind::BundledDeckSliders,
        UiIconKind::BundledTelemetry(TelemGlyph::Cpu),
        UiIconKind::BundledTelemetry(TelemGlyph::Gpu),
        UiIconKind::BundledTelemetry(TelemGlyph::Mem),
    ] {
        let s = UiIconSpec { slot: "s", icon_name: "ic", tint: None, kind };
        assert!(kind_hashes.insert(compute_ui_slot_hash(&s)));
    }
}

#[test]
fn resolve_ui_slot_and_app_icons_handle_unknown_and_traversal_entries() {
    let root = TempDir::new("resolve-ui-app");
    let mut model = ephemeral_model();

    assert!(resolve_ui_slot_icon_rgba8(&model, "no-such-slot", 24).is_none());
    for slot in ["brand", "ai", "deck"] {
        if let Some((w, h, px)) = resolve_ui_slot_icon_rgba8(&model, slot, 24) {
            assert_eq!(px.len(), usize::from(w) * usize::from(h) * 4);
            assert!(usize::from(w) * usize::from(h) <= MAX_STAGE_ICON_PIXELS);
        }
    }

    let bad_icon = root.path().join("notes.txt");
    fs::write(&bad_icon, b"not an image").expect("write txt");
    let good_svg = root.path().join("app.svg");
    fs::write(&good_svg, minimal_solid_svg("#39C5BB")).expect("write app svg");
    model.desktop_apps = vec![
        desktop_entry("org.example.Bad.desktop", root.path().join("bad.desktop"), "../traversal.png"),
        desktop_entry("org.example.Txt.desktop", root.path().join("txt.desktop"), &bad_icon.to_string_lossy()),
        desktop_entry("org.example.Good.desktop", root.path().join("good.desktop"), &good_svg.to_string_lossy()),
    ];

    assert!(resolve_app_icon_rgba8(&model, "", 24).is_none());
    assert!(resolve_app_icon_rgba8(&model, "org.example.Bad", 24).is_none());
    assert!(resolve_app_icon_rgba8(&model, "org.example.Txt", 24).is_none());
    if let Some((w, h, px)) = resolve_app_icon_rgba8(&model, "org.example.Good", 24) {
        assert_eq!((w, h, px.len()), (24, 24, 24 * 24 * 4));
    }
}
