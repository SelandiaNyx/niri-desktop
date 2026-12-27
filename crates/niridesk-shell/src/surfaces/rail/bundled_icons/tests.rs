//! Unit tests for `bundled_icons`: HiDPI SVG rasterization across all 9 embedded assets,
//! monochrome tinting and unpremultiplication parity, alpha mask extraction/tinting, `OnceLock`
//! byte/texture cache stability, Stage IPC dimension clamping, traversal-safe path lookup, and
//! headless `gdk4::MemoryTexture` verification (zero GTK display, zero `env::set_var`).

use gdk4::prelude::{TextureExt, TextureExtManual};
use niridesk_design::Rgb;
use niridesk_ipc::stage::{MAX_STAGE_ICON_PIXELS, MAX_STAGE_TRAY_ICON_PX};

use super::assets::{
    AI_ROBOT_SYMBOLIC_SVG, BRAND_HORIZ_DARK_SVG, BRAND_HORIZ_LIGHT_SVG, BRAND_VERT_DARK_SVG,
    BRAND_VERT_LIGHT_SVG, DECK_SLIDERS_SYMBOLIC_SVG, TELEM_CPU_SYMBOLIC_SVG,
    TELEM_GPU_SYMBOLIC_SVG, TELEM_MEM_SYMBOLIC_SVG, TelemGlyph, load_ai_robot_svg_bytes,
    load_brand_svg_bytes, load_deck_sliders_svg_bytes, load_telem_svg_bytes,
    resolve_bundled_asset_path,
};
use super::rsvg_ffi::try_rasterize_svg_in_process;
use super::textures::{
    build_brand_texture, build_tinted_ai_robot_texture, build_tinted_deck_sliders_texture,
    build_tinted_telem_texture, extract_symbolic_alpha_mask_32, prewarm_bundled_icons,
    rasterize_svg_rgba8, texture_from_alpha_mask_32,
};

type NamedSvg = (&'static str, &'static [u8]);
type BrandSvgEntry = (&'static str, &'static [u8], u16, u16);
type DimCase = (u16, u16, u16, u16);

const ALL_BRAND_SVGS: [BrandSvgEntry; 4] = [
    ("horiz_dark", BRAND_HORIZ_DARK_SVG, 80, 40),
    ("horiz_light", BRAND_HORIZ_LIGHT_SVG, 80, 40),
    ("vert_dark", BRAND_VERT_DARK_SVG, 56, 56),
    ("vert_light", BRAND_VERT_LIGHT_SVG, 56, 56),
];

const ALL_SYMBOLIC_SVGS: [NamedSvg; 5] = [
    ("ai_robot", AI_ROBOT_SYMBOLIC_SVG),
    ("deck_sliders", DECK_SLIDERS_SYMBOLIC_SVG),
    ("cpu", TELEM_CPU_SYMBOLIC_SVG),
    ("gpu", TELEM_GPU_SYMBOLIC_SVG),
    ("mem", TELEM_MEM_SYMBOLIC_SVG),
];

const SOLID_RED_SVG: &[u8] =
    br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><rect x="0" y="0" width="16" height="16" fill="#ff0000"/></svg>"##;
const HALF_GREEN_SVG: &[u8] =
    br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><rect x="0" y="0" width="16" height="16" fill="#00ff00" fill-opacity="0.5"/></svg>"##;
const FULLY_TRANSPARENT_SVG: &[u8] =
    br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><rect x="0" y="0" width="16" height="16" fill="#ffffff" fill-opacity="0"/></svg>"##;
const SUB_THRESHOLD_ALPHA_SVG: &[u8] =
    br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><rect x="0" y="0" width="16" height="16" fill="#ffffff" fill-opacity="0.02"/></svg>"##;
const CENTER_SQUARE_SVG: &[u8] =
    br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><rect x="4" y="4" width="8" height="8" fill="#123456"/></svg>"##;

#[test]
fn stage_ipc_icon_bounds_and_telem_glyph_invariants_hold_at_compile_time() {
    const {
        assert!(MAX_STAGE_TRAY_ICON_PX == 128);
        assert!(MAX_STAGE_ICON_PIXELS == 8192);
        assert!(80 * 40 <= MAX_STAGE_ICON_PIXELS);
        assert!(56 * 56 <= MAX_STAGE_ICON_PIXELS);
        assert!(32 * 32 <= MAX_STAGE_ICON_PIXELS);
        assert!(128 * 64 == MAX_STAGE_ICON_PIXELS);
        assert!(90 * 90 <= MAX_STAGE_ICON_PIXELS);
        assert!(91 * 91 > MAX_STAGE_ICON_PIXELS);
        assert!(TelemGlyph::Cpu as u8 == 0);
        assert!(TelemGlyph::Gpu as u8 == 1);
        assert!(TelemGlyph::Mem as u8 == 2);
    }

    assert_ne!(TelemGlyph::Cpu, TelemGlyph::Gpu);
    assert_ne!(TelemGlyph::Gpu, TelemGlyph::Mem);
    assert_ne!(TelemGlyph::Cpu, TelemGlyph::Mem);
    let copied = TelemGlyph::Gpu;
    assert_eq!(copied, TelemGlyph::Gpu);
    assert!(!format!("{copied:?}").is_empty());
}

#[test]
fn all_embedded_brand_and_symbolic_svgs_rasterize_cleanly_at_hidpi() {
    for (name, svg, dst_w, dst_h) in ALL_BRAND_SVGS {
        assert!(svg.windows(4).any(|w| w == b"<svg"), "{name} missing <svg");
        let (w, h, rgba) =
            rasterize_svg_rgba8(svg, dst_w, dst_h, None).unwrap_or_else(|| panic!("{name} svg"));
        assert_eq!((w, h), (dst_w, dst_h), "{name} dims");
        assert_eq!(rgba.len(), usize::from(dst_w) * usize::from(dst_h) * 4, "{name} len");
        let visible = rgba.as_chunks::<4>().0.iter().filter(|px| px[3] > 8).count();
        assert!(visible > 0, "{name} rendered zero visible pixels");
        // Fully transparent pixels must never leak stale RGB bytes.
        for px in rgba.as_chunks::<4>().0 {
            if px[3] == 0 {
                assert_eq!(*px, [0, 0, 0, 0], "{name} non-zero RGB on alpha=0");
            }
        }
    }

    let tint = Rgb::hex("#39c5bb");
    for (name, svg) in ALL_SYMBOLIC_SVGS {
        assert!(svg.windows(4).any(|w| w == b"<svg"), "{name} missing <svg");
        let (w, h, rgba) =
            rasterize_svg_rgba8(svg, 32, 32, Some(tint)).unwrap_or_else(|| panic!("{name} svg"));
        assert_eq!((w, h), (32, 32), "{name} dims");
        assert_eq!(rgba.len(), 32 * 32 * 4, "{name} len");
        let mut visible = 0usize;
        for px in rgba.as_chunks::<4>().0 {
            if px[3] == 0 {
                assert_eq!(*px, [0, 0, 0, 0], "{name} non-zero RGB on alpha=0");
            } else {
                assert_eq!((px[0], px[1], px[2]), (tint.r, tint.g, tint.b), "{name} tint");
            }
            if px[3] > 8 {
                visible += 1;
            }
        }
        assert!(
            visible * 100 >= 15 * (32 * 32),
            "{name} svg coverage too sparse: {visible}/1024"
        );
    }
}

#[test]
fn rasterize_svg_exact_colors_unpremultiplication_and_transparent_rejection() {
    // Opaque solid red must stay exact straight RGBA8 `[255, 0, 0, 255]`.
    let (rw, rh, rrgba) =
        rasterize_svg_rgba8(SOLID_RED_SVG, 16, 16, None).expect("solid red svg");
    assert_eq!((rw, rh), (16, 16));
    for px in rrgba.as_chunks::<4>().0 {
        assert_eq!(*px, [255, 0, 0, 255]);
    }

    // Semi-transparent green (`fill-opacity="0.5"`) must unpremultiply back near `[0, 255, 0, ~128]`.
    let (gw, gh, grgba) =
        rasterize_svg_rgba8(HALF_GREEN_SVG, 16, 16, None).expect("half green svg");
    assert_eq!((gw, gh), (16, 16));
    for px in grgba.as_chunks::<4>().0 {
        assert!(px[0] <= 1, "unexpected red bleed: {px:?}");
        assert!(px[1] >= 250, "expected unpremultiplied green >= 250: {px:?}");
        assert!(px[2] <= 1, "unexpected blue bleed: {px:?}");
        assert!((120..=136).contains(&px[3]), "expected alpha ~128: {px:?}");
    }

    // Tinting a semi-transparent shape preserves its alpha while forcing exact RGB.
    let tint = Rgb::hex("#c21872");
    let (_, _, trgba) =
        rasterize_svg_rgba8(HALF_GREEN_SVG, 16, 16, Some(tint)).expect("tinted half green svg");
    for (orig, tinted) in grgba.as_chunks::<4>().0.iter().zip(trgba.as_chunks::<4>().0) {
        assert_eq!(*tinted, [tint.r, tint.g, tint.b, orig[3]]);
    }

    // Centered square keeps transparent margins and opaque center.
    let (_, _, crgba) =
        rasterize_svg_rgba8(CENTER_SQUARE_SVG, 16, 16, None).expect("center square svg");
    assert_eq!(&crgba[0..4], &[0, 0, 0, 0], "corner must remain transparent");
    let center_off = (8 * 16 + 8) * 4;
    assert_eq!(crgba[center_off + 3], 255, "center must be opaque");
    assert_eq!(&crgba[center_off..center_off + 3], &[0x12, 0x34, 0x56]);

    // Fully transparent and sub-threshold (`alpha <= 8`) SVGs are rejected cleanly.
    assert!(rasterize_svg_rgba8(FULLY_TRANSPARENT_SVG, 16, 16, None).is_none());
    assert!(rasterize_svg_rgba8(SUB_THRESHOLD_ALPHA_SVG, 16, 16, None).is_none());
    assert!(extract_symbolic_alpha_mask_32(FULLY_TRANSPARENT_SVG).is_none());
    assert!(extract_symbolic_alpha_mask_32(SUB_THRESHOLD_ALPHA_SVG).is_none());
}

#[test]
fn rasterize_svg_clamps_all_dimension_boundaries_and_rejects_invalid_bytes() {
    assert!(rasterize_svg_rgba8(&[], 32, 32, None).is_none());
    assert!(rasterize_svg_rgba8(b"not an svg document", 32, 32, None).is_none());
    assert!(rasterize_svg_rgba8(b"<svg><broken", 32, 32, None).is_none());
    assert!(try_rasterize_svg_in_process(&[], 16, 16, None).is_none());
    assert!(try_rasterize_svg_in_process(b"invalid", 16, 16, None).is_none());
    assert!(extract_symbolic_alpha_mask_32(&[]).is_none());
    assert!(extract_symbolic_alpha_mask_32(b"not an svg").is_none());

    // Exact clamping and iterative 3/4 downscaling matrix against Stage IPC caps.
    let dim_cases: [DimCase; 10] = [
        (0, 0, 8, 8),
        (1, 2, 8, 8),
        (7, 9, 8, 9),
        (8, 8, 8, 8),
        (128, 8, 128, 8),
        (8, 128, 8, 128),
        (128, 64, 128, 64),     // exact cap: 8192 px
        (128, 65, 96, 48),      // 8320 > 8192 -> one 3/4 step
        (90, 90, 90, 90),       // 8100 <= 8192 -> unscaled
        (u16::MAX, u16::MAX, 72, 72), // 128x128 -> 96x96 -> 72x72
    ];
    for (req_w, req_h, exp_w, exp_h) in dim_cases {
        let (w, h, rgba) = rasterize_svg_rgba8(SOLID_RED_SVG, req_w, req_h, None)
            .unwrap_or_else(|| panic!("dims ({req_w}, {req_h})"));
        assert_eq!((w, h), (exp_w, exp_h), "req=({req_w}, {req_h})");
        assert!(w >= 8 && h >= 8);
        assert!(w <= MAX_STAGE_TRAY_ICON_PX && h <= MAX_STAGE_TRAY_ICON_PX);
        assert!(usize::from(w) * usize::from(h) <= MAX_STAGE_ICON_PIXELS);
        assert_eq!(rgba.len(), usize::from(w) * usize::from(h) * 4);
    }

    // Also confirm `try_rasterize_svg_in_process` matches `rasterize_svg_rgba8` byte-for-byte
    // whenever `librsvg-2.so.2` is available on the host.
    if let Some((iw, ih, irgba)) =
        try_rasterize_svg_in_process(AI_ROBOT_SYMBOLIC_SVG, 32, 32, Some(Rgb::hex("#00aaff")))
    {
        let (dw, dh, drgba) =
            rasterize_svg_rgba8(AI_ROBOT_SYMBOLIC_SVG, 32, 32, Some(Rgb::hex("#00aaff")))
                .expect("rasterize parity");
        assert_eq!((iw, ih), (dw, dh));
        assert_eq!(irgba, drgba);
    }
}

fn assert_downloaded_bgra_matches_rgba(downloaded: &[u8], expected_rgba: &[u8], label: &str) {
    assert_eq!(downloaded.len(), expected_rgba.len(), "{label} len");
    for (idx, (got, exp)) in downloaded
        .as_chunks::<4>()
        .0
        .iter()
        .zip(expected_rgba.as_chunks::<4>().0)
        .enumerate()
    {
        let a = exp[3];
        assert_eq!(got[3], a, "{label} alpha mismatch at px {idx}");
        if a == 0 {
            assert_eq!(*got, [0, 0, 0, 0], "{label} non-zero BGRA on alpha=0 at px {idx}");
        } else {
            let premul = |c: u8| -> u8 { ((u16::from(c) * u16::from(a) + 127) / 255) as u8 };
            for (ch_name, got_c, exp_c) in [
                ("B", got[0], premul(exp[2])),
                ("G", got[1], premul(exp[1])),
                ("R", got[2], premul(exp[0])),
            ] {
                assert!(
                    got_c.abs_diff(exp_c) <= 1,
                    "{label} {ch_name} mismatch at px {idx}: got {got:?}, exp_rgba {exp:?}"
                );
            }
        }
    }
}

fn assert_downloaded_bgra_matches_tint(downloaded: &[u8], tint: Rgb, label: &str) {
    for (idx, got) in downloaded.as_chunks::<4>().0.iter().enumerate() {
        let a = got[3];
        if a == 0 {
            assert_eq!(*got, [0, 0, 0, 0], "{label} non-zero BGRA on alpha=0 at px {idx}");
        } else {
            let premul = |c: u8| -> u8 { ((u16::from(c) * u16::from(a) + 127) / 255) as u8 };
            for (ch_name, got_c, exp_c) in [
                ("B", got[0], premul(tint.b)),
                ("G", got[1], premul(tint.g)),
                ("R", got[2], premul(tint.r)),
            ] {
                assert!(
                    got_c.abs_diff(exp_c) <= 1,
                    "{label} {ch_name} tint mismatch at px {idx}: got {got:?}, tint {tint:?}"
                );
            }
        }
    }
}

#[test]
fn symbolic_alpha_mask_and_headless_memory_texture_match_direct_tint() {
    let tint_a = Rgb::hex("#ff5588");
    let tint_b = Rgb::hex("#00e5ff");

    for (name, svg) in ALL_SYMBOLIC_SVGS {
        let mask = extract_symbolic_alpha_mask_32(svg).unwrap_or_else(|| panic!("{name} mask"));
        assert_eq!(mask.len(), 32 * 32, "{name} mask length");
        let (dw, dh, direct) = rasterize_svg_rgba8(svg, 32, 32, Some(tint_a))
            .unwrap_or_else(|| panic!("{name} direct tinted svg"));
        assert_eq!((dw, dh), (32, 32));
        for (idx, (&a, px)) in mask.iter().zip(direct.as_chunks::<4>().0).enumerate() {
            assert_eq!(a, px[3], "{name} alpha mismatch at px {idx}");
            if a > 0 {
                assert_eq!((px[0], px[1], px[2]), (tint_a.r, tint_a.g, tint_a.b), "{name} px {idx}");
            }
        }

        // `texture_from_alpha_mask_32` builds a pure CPU `gdk4::MemoryTexture` with no display;
        // `gdk_texture_download` returns premultiplied little-endian BGRA (`CAIRO_FORMAT_ARGB32`).
        let tex = texture_from_alpha_mask_32(&mask, tint_a);
        assert_eq!((tex.width(), tex.height()), (32, 32));
        let mut downloaded = vec![0_u8; 32 * 32 * 4];
        tex.download(&mut downloaded, 32 * 4);
        assert_downloaded_bgra_matches_rgba(&downloaded, &direct, name);
    }

    // Synthetic mask testing boundary alpha values (`0, 1, 8, 9, 127, 128, 254, 255`).
    let mut synthetic_mask = vec![0_u8; 32 * 32];
    let sample_alphas: [u8; 8] = [0, 1, 8, 9, 127, 128, 254, 255];
    for (i, &a) in sample_alphas.iter().enumerate() {
        synthetic_mask[i] = a;
    }
    let tex = texture_from_alpha_mask_32(&synthetic_mask, tint_b);
    let mut out = vec![0_u8; 32 * 32 * 4];
    tex.download(&mut out, 32 * 4);
    for (i, (&a, got)) in synthetic_mask.iter().zip(out.as_chunks::<4>().0).enumerate() {
        assert_eq!(got[3], a, "alpha mismatch at {i}");
    }
    assert_downloaded_bgra_matches_tint(&out, tint_b, "synthetic_mask");
}

#[test]
fn resolve_bundled_asset_path_rejects_traversal_and_malformed_paths() {
    let rejected: [&str; 10] = [
        "",
        ".",
        "..",
        "./icons/foo.svg",
        "../foo.svg",
        "icons/../../foo.svg",
        "/abs/path.svg",
        "/icons/foo.svg",
        "__niridesk_nonexistent_test_asset__.svg",
        "icons/bad\0name.svg",
    ];
    for rel in rejected {
        assert!(
            resolve_bundled_asset_path(rel).is_none(),
            "expected None for rejected path {rel:?}"
        );
    }
}

#[test]
fn once_lock_byte_caches_and_prewarmed_textures_are_stable_and_distinct() {
    // Repeated loads must return the exact same `OnceLock`-backed static slice pointer.
    let mut brand_ptrs = Vec::with_capacity(4);
    for vertical in [false, true] {
        for dark in [true, false] {
            let first = load_brand_svg_bytes(vertical, dark);
            let second = load_brand_svg_bytes(vertical, dark);
            assert!(std::ptr::eq(first, second), "brand ({vertical}, {dark}) not cached");
            assert!(
                first.windows(4).any(|w| w == b"<svg"),
                "brand ({vertical}, {dark}) missing <svg tag"
            );
            brand_ptrs.push(first.as_ptr());

            let (dst_w, dst_h) = if vertical { (56, 56) } else { (80, 40) };
            let (w, h, rgba) =
                rasterize_svg_rgba8(first, dst_w, dst_h, None).expect("brand variant rasterizes");
            assert_eq!((w, h), (dst_w, dst_h));
            assert_eq!(rgba.len(), usize::from(dst_w) * usize::from(dst_h) * 4);
        }
    }
    for i in 0..brand_ptrs.len() {
        for j in (i + 1)..brand_ptrs.len() {
            assert_ne!(brand_ptrs[i], brand_ptrs[j], "brand cache slots aliased ({i}, {j})");
        }
    }

    let ai1 = load_ai_robot_svg_bytes();
    let ai2 = load_ai_robot_svg_bytes();
    assert!(std::ptr::eq(ai1, ai2));
    assert!(ai1.windows(4).any(|w| w == b"<svg"));

    let deck1 = load_deck_sliders_svg_bytes();
    let deck2 = load_deck_sliders_svg_bytes();
    assert!(std::ptr::eq(deck1, deck2));
    assert!(deck1.windows(4).any(|w| w == b"<svg"));
    assert_ne!(ai1.as_ptr(), deck1.as_ptr());

    let mut telem_ptrs = Vec::with_capacity(3);
    for glyph in [TelemGlyph::Cpu, TelemGlyph::Gpu, TelemGlyph::Mem] {
        let g1 = load_telem_svg_bytes(glyph);
        let g2 = load_telem_svg_bytes(glyph);
        assert!(std::ptr::eq(g1, g2), "{glyph:?} not cached");
        assert!(g1.windows(4).any(|w| w == b"<svg"), "{glyph:?} missing <svg tag");
        telem_ptrs.push(g1.as_ptr());
    }
    assert_ne!(telem_ptrs[0], telem_ptrs[1]);
    assert_ne!(telem_ptrs[1], telem_ptrs[2]);
    assert_ne!(telem_ptrs[0], telem_ptrs[2]);

    // Prewarm is idempotent and yields exact-sized headless `gdk4::MemoryTexture` instances.
    prewarm_bundled_icons();
    prewarm_bundled_icons();

    for vertical in [false, true] {
        for dark in [true, false] {
            let tex = build_brand_texture(vertical, dark).expect("cached brand texture");
            let expected = if vertical { (56, 56) } else { (80, 40) };
            assert_eq!((tex.width(), tex.height()), expected);
            let mut px = vec![0_u8; expected.0 as usize * expected.1 as usize * 4];
            tex.download(&mut px, expected.0 as usize * 4);
            assert!(px.as_chunks::<4>().0.iter().any(|p| p[3] > 8));
        }
    }
    let tint = Rgb::hex("#39c5bb");
    let ai_tex = build_tinted_ai_robot_texture(tint).expect("ai texture");
    let deck_tex = build_tinted_deck_sliders_texture(tint).expect("deck texture");
    assert_eq!((ai_tex.width(), ai_tex.height()), (32, 32));
    assert_eq!((deck_tex.width(), deck_tex.height()), (32, 32));
    for (name, tex) in [("ai_robot", &ai_tex), ("deck_sliders", &deck_tex)] {
        let mut px = vec![0_u8; 32 * 32 * 4];
        tex.download(&mut px, 32 * 4);
        assert_downloaded_bgra_matches_tint(&px, tint, name);
    }
    for glyph in [TelemGlyph::Cpu, TelemGlyph::Gpu, TelemGlyph::Mem] {
        let tex = build_tinted_telem_texture(glyph, tint).expect("telem texture");
        assert_eq!((tex.width(), tex.height()), (32, 32));
        let mut px = vec![0_u8; 32 * 32 * 4];
        tex.download(&mut px, 32 * 4);
        assert!(px.as_chunks::<4>().0.iter().any(|p| p[3] > 8));
        assert_downloaded_bgra_matches_tint(&px, tint, &format!("{glyph:?}"));
    }
}

#[test]
fn non_square_svg_and_extreme_tints_preserve_exact_buffer_invariants() {
    // Rendering the 2:1 horizontal brand mark into a tall 20x40 target must stay bounded and
    // produce exact straight RGBA8 dimensions with visible interior pixels.
    let (tw, th, trgba) =
        rasterize_svg_rgba8(BRAND_HORIZ_DARK_SVG, 20, 40, None).expect("tall brand target");
    assert_eq!((tw, th), (20, 40));
    assert_eq!(trgba.len(), 20 * 40 * 4);
    assert!(trgba.as_chunks::<4>().0.iter().any(|px| px[3] > 8));

    // Extreme monochrome tints (`Rgb::BLACK` and `Rgb::WHITE`) preserve alpha exactly and never
    // bleed RGB into transparent pixels.
    let (_, _, base) =
        rasterize_svg_rgba8(DECK_SLIDERS_SYMBOLIC_SVG, 32, 32, None).expect("base deck sliders");
    for tint in [Rgb::BLACK, Rgb::WHITE] {
        let (w, h, tinted) = rasterize_svg_rgba8(DECK_SLIDERS_SYMBOLIC_SVG, 32, 32, Some(tint))
            .expect("extreme tint deck sliders");
        assert_eq!((w, h), (32, 32));
        for (src, dst) in base.as_chunks::<4>().0.iter().zip(tinted.as_chunks::<4>().0) {
            assert_eq!(src[3], dst[3], "alpha changed under tint {tint:?}");
            if dst[3] == 0 {
                assert_eq!(*dst, [0, 0, 0, 0]);
            } else {
                assert_eq!((dst[0], dst[1], dst[2]), (tint.r, tint.g, tint.b));
            }
        }
    }

    // Multiple tints on the same cached `OnceLock` mask produce identical alpha channels.
    let black_tex = build_tinted_ai_robot_texture(Rgb::BLACK).expect("black ai tex");
    let white_tex = build_tinted_ai_robot_texture(Rgb::WHITE).expect("white ai tex");
    let mut black_px = vec![0_u8; 32 * 32 * 4];
    let mut white_px = vec![0_u8; 32 * 32 * 4];
    black_tex.download(&mut black_px, 32 * 4);
    white_tex.download(&mut white_px, 32 * 4);
    for (b, w) in black_px.as_chunks::<4>().0.iter().zip(white_px.as_chunks::<4>().0) {
        assert_eq!(b[3], w[3]);
    }
    assert_downloaded_bgra_matches_tint(&black_px, Rgb::BLACK, "black_ai_tex");
    assert_downloaded_bgra_matches_tint(&white_px, Rgb::WHITE, "white_ai_tex");
}

#[test]
fn resolve_bundled_asset_path_rejects_bidi_controls_backslashes_and_unicode() {
    let long_name = format!("icons/{}.svg", "a".repeat(512));
    let rejected = [
        "icons/\u{202E}foo.svg",
        "icons/\u{2066}foo.svg\u{2069}",
        "icons/foo\n.svg",
        "icons/foo\r.svg",
        "icons/foo\t.svg",
        "icons/foo\x07.svg",
        "icons\\foo.svg",
        "..\\foo.svg",
        " icons/foo.svg",
        "icons/foo.svg ",
        "icons//foo.svg",
        "%2e%2e/foo.svg",
        "icons/图标_🧪.svg",
        long_name.as_str(),
    ];
    for rel in rejected {
        assert!(
            resolve_bundled_asset_path(rel).is_none(),
            "expected None for adversarial path {rel:?}"
        );
    }
}

#[test]
fn rasterize_svg_handles_malformed_utf8_nul_and_zero_dimension_svgs() {
    let invalid_utf8: &[u8] = &[0xFF, 0xFE, 0x00, b'<', b's', b'v', b'g', b'>'];
    let whitespace_only: &[u8] = b"   \n\t\r  ";
    let nul_in_svg: &[u8] =
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#fff"/>\0</svg>"##;
    let zero_dim_svg: &[u8] =
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="0" height="0" viewBox="0 0 0 0"></svg>"##;
    let empty_svg: &[u8] =
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"></svg>"##;

    for bad in [invalid_utf8, whitespace_only, zero_dim_svg, empty_svg] {
        assert!(rasterize_svg_rgba8(bad, 16, 16, None).is_none());
        assert!(extract_symbolic_alpha_mask_32(bad).is_none());
    }
    // Embedded NUL inside an otherwise valid XML element must not panic.
    let _ = rasterize_svg_rgba8(nul_in_svg, 16, 16, None);
    let _ = try_rasterize_svg_in_process(invalid_utf8, 16, 16, None);
}

#[test]
fn texture_from_alpha_mask_32_handles_all_zero_and_all_opaque_masks() {
    let mid_tint = Rgb::new(0x7f, 0x40, 0xc8);

    // All-zero mask yields strictly zeroed premultiplied BGRA pixels.
    let zero_mask = vec![0_u8; 32 * 32];
    let zero_tex = texture_from_alpha_mask_32(&zero_mask, mid_tint);
    let mut zero_px = vec![0_u8; 32 * 32 * 4];
    zero_tex.download(&mut zero_px, 32 * 4);
    assert!(zero_px.iter().all(|&b| b == 0), "all-zero mask must stay fully zero");

    // All-opaque mask yields exact straight/premultiplied BGRA match for every pixel.
    let opaque_mask = vec![255_u8; 32 * 32];
    let opaque_tex = texture_from_alpha_mask_32(&opaque_mask, mid_tint);
    let mut opaque_px = vec![0_u8; 32 * 32 * 4];
    opaque_tex.download(&mut opaque_px, 32 * 4);
    for px in opaque_px.as_chunks::<4>().0 {
        assert_eq!(px[3], 255);
    }
    assert_downloaded_bgra_matches_tint(&opaque_px, mid_tint, "all_opaque_mask");
}
