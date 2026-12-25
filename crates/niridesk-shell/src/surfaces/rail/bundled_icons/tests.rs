//! Unit tests for `bundled_icons`: HiDPI SVG rasterization, monochrome tinting parity, alpha mask
//! caching, dimension clamping, invalid input rejection, and asset loading fallbacks.

use niridesk_design::Rgb;
use niridesk_ipc::stage::{MAX_STAGE_ICON_PIXELS, MAX_STAGE_TRAY_ICON_PX};

use super::assets::{
    AI_ROBOT_SYMBOLIC_SVG, BRAND_HORIZ_DARK_SVG, BRAND_VERT_LIGHT_SVG, DECK_SLIDERS_SYMBOLIC_SVG,
    TELEM_CPU_SYMBOLIC_SVG, TELEM_GPU_SYMBOLIC_SVG, TELEM_MEM_SYMBOLIC_SVG, TelemGlyph,
    load_ai_robot_svg_bytes, load_brand_svg_bytes, load_deck_sliders_svg_bytes,
    load_telem_svg_bytes, resolve_bundled_asset_path,
};
use super::textures::{extract_symbolic_alpha_mask_32, rasterize_svg_rgba8};

#[test]
fn bundled_brand_and_symbolic_svgs_rasterize_cleanly_at_hidpi() {
    let (bw, bh, brgba) = rasterize_svg_rgba8(BRAND_HORIZ_DARK_SVG, 80, 40, None)
        .expect("horizontal dark brand svg");
    assert_eq!((bw, bh), (80, 40));
    assert_eq!(brgba.len(), 80 * 40 * 4);

    let (vw, vh, _) = rasterize_svg_rgba8(BRAND_VERT_LIGHT_SVG, 56, 56, None)
        .expect("vertical light brand svg");
    assert_eq!((vw, vh), (56, 56));

    let tint = Rgb::hex("#39c5bb");
    let (aw, ah, argba) =
        rasterize_svg_rgba8(AI_ROBOT_SYMBOLIC_SVG, 32, 32, Some(tint)).expect("ai robot svg");
    assert_eq!((aw, ah), (32, 32));
    // Every opaque pixel must be strictly tinted to `tint`.
    for px in argba.as_chunks::<4>().0 {
        if px[3] > 0 {
            assert_eq!((px[0], px[1], px[2]), (tint.r, tint.g, tint.b));
        }
    }

    let (dw, dh, _) = rasterize_svg_rgba8(DECK_SLIDERS_SYMBOLIC_SVG, 32, 32, Some(tint))
        .expect("deck sliders svg");
    assert_eq!((dw, dh), (32, 32));

    for (name, svg) in [
        ("cpu", TELEM_CPU_SYMBOLIC_SVG),
        ("gpu", TELEM_GPU_SYMBOLIC_SVG),
        ("mem", TELEM_MEM_SYMBOLIC_SVG),
    ] {
        let (tw, th, trgba) =
            rasterize_svg_rgba8(svg, 32, 32, Some(tint)).unwrap_or_else(|| panic!("{name} svg"));
        assert_eq!((tw, th), (32, 32));
        let mut visible = 0usize;
        for px in trgba.as_chunks::<4>().0 {
            if px[3] > 0 {
                assert_eq!((px[0], px[1], px[2]), (tint.r, tint.g, tint.b));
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
fn rasterize_svg_clamps_dimensions_and_rejects_invalid_bytes() {
    assert!(rasterize_svg_rgba8(&[], 32, 32, None).is_none());
    assert!(rasterize_svg_rgba8(b"not an svg document", 32, 32, None).is_none());

    let (sw, sh, srgba) = rasterize_svg_rgba8(AI_ROBOT_SYMBOLIC_SVG, 1, 2, None)
        .expect("tiny target clamps cleanly to 8x8");
    assert_eq!((sw, sh), (8, 8));
    assert_eq!(srgba.len(), 8 * 8 * 4);

    let (lw, lh, lrgba) = rasterize_svg_rgba8(AI_ROBOT_SYMBOLIC_SVG, u16::MAX, u16::MAX, None)
        .expect("oversized target clamps within stage IPC bounds");
    assert!(lw <= MAX_STAGE_TRAY_ICON_PX && lh <= MAX_STAGE_TRAY_ICON_PX);
    assert!(usize::from(lw) * usize::from(lh) <= MAX_STAGE_ICON_PIXELS);
    assert_eq!(lrgba.len(), usize::from(lw) * usize::from(lh) * 4);
}

#[test]
fn symbolic_alpha_mask_matches_direct_tinted_rasterization_for_all_glyphs() {
    let tint = Rgb::hex("#ff5588");
    for (name, svg) in [
        ("ai_robot", AI_ROBOT_SYMBOLIC_SVG),
        ("deck_sliders", DECK_SLIDERS_SYMBOLIC_SVG),
        ("cpu", TELEM_CPU_SYMBOLIC_SVG),
        ("gpu", TELEM_GPU_SYMBOLIC_SVG),
        ("mem", TELEM_MEM_SYMBOLIC_SVG),
    ] {
        let mask = extract_symbolic_alpha_mask_32(svg).unwrap_or_else(|| panic!("{name} mask"));
        assert_eq!(mask.len(), 32 * 32, "{name} mask length");
        let (dw, dh, direct) = rasterize_svg_rgba8(svg, 32, 32, Some(tint))
            .unwrap_or_else(|| panic!("{name} direct tinted svg"));
        assert_eq!((dw, dh), (32, 32));
        for (idx, (&a, px)) in mask.iter().zip(direct.as_chunks::<4>().0).enumerate() {
            assert_eq!(a, px[3], "{name} alpha mismatch at px {idx}");
            if a > 0 {
                assert_eq!(
                    (px[0], px[1], px[2]),
                    (tint.r, tint.g, tint.b),
                    "{name} tint rgb mismatch at px {idx}"
                );
            }
        }
    }
}

#[test]
fn loaded_svg_bytes_are_non_empty_and_missing_override_returns_none() {
    assert!(resolve_bundled_asset_path("__niridesk_nonexistent_test_asset__.svg").is_none());

    for vertical in [false, true] {
        for dark in [true, false] {
            let bytes = load_brand_svg_bytes(vertical, dark);
            assert!(
                bytes.windows(4).any(|w| w == b"<svg"),
                "brand ({vertical}, {dark}) missing <svg tag"
            );
            let (dst_w, dst_h) = if vertical { (56, 56) } else { (80, 40) };
            let (w, h, rgba) =
                rasterize_svg_rgba8(bytes, dst_w, dst_h, None).expect("brand variant rasterizes");
            assert_eq!((w, h), (dst_w, dst_h));
            assert_eq!(rgba.len(), usize::from(dst_w) * usize::from(dst_h) * 4);
        }
    }

    for (name, bytes) in [
        ("ai_robot", load_ai_robot_svg_bytes()),
        ("deck_sliders", load_deck_sliders_svg_bytes()),
        ("cpu", load_telem_svg_bytes(TelemGlyph::Cpu)),
        ("gpu", load_telem_svg_bytes(TelemGlyph::Gpu)),
        ("mem", load_telem_svg_bytes(TelemGlyph::Mem)),
    ] {
        assert!(
            bytes.windows(4).any(|w| w == b"<svg"),
            "{name} missing <svg tag"
        );
    }
}
