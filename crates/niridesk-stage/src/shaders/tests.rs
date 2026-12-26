//! Unit tests enforcing GLSL ES 3.20 contracts, UBO layout parity, and CPU SDF invariants.
//!
//! # Responsibilities
//! - Verifies every shader constant in `shaders` targets `#version 320 es` and forbids
//!   `dFdx`/`dFdy` screen-space derivatives.
//! - Verifies `ThemeUniformBlock` occupies `std140` binding `0` with the exact 16-`vec4` layout.
//! - Verifies `cpu_squircle_sdf_grad` and `cpu_smin` stability without requiring a GPU context.
//!
//! # Non-Responsibilities
//! - Does NOT compile shaders against an EGL/GLES driver (covered by GPU integration tests).

use super::*;

const ALL_SHADERS: [(&str, &str); 8] = [
    ("FULLSCREEN_QUAD_VS", FULLSCREEN_QUAD_VS),
    ("WALLPAPER_COVER_FS", WALLPAPER_COVER_FS),
    ("DUAL_KAWASE_DOWN_FS", DUAL_KAWASE_DOWN_FS),
    ("DUAL_KAWASE_UP_FS", DUAL_KAWASE_UP_FS),
    ("RAIL_OPTICAL_STAGE_FS", RAIL_OPTICAL_STAGE_FS),
    ("UI_QUAD_VS", UI_QUAD_VS),
    ("UI_ROUNDED_FILL_FS", UI_ROUNDED_FILL_FS),
    ("UI_SPRITE_FS", UI_SPRITE_FS),
];

const THEME_UBO_FIELDS: [&str; 16] = [
    "bg_rgba",
    "surface_card_rgba",
    "surface_high_rgba",
    "accent_rgba",
    "accent_secondary_rgba",
    "ink_rgba",
    "ink_muted_rgba",
    "border_rgba",
    "warning_rgba",
    "error_rgba",
    "success_rgba",
    "rim_highlight_rgba",
    "edge_luma_p95",
    "optical_params",
    "geometry_params",
    "motion_flags",
];

#[test]
fn shader_sources_enforce_static_phase2_invariants() {
    for (name, src) in [
        ("FULLSCREEN_QUAD_VS", FULLSCREEN_QUAD_VS),
        ("WALLPAPER_COVER_FS", WALLPAPER_COVER_FS),
        ("DUAL_KAWASE_DOWN_FS", DUAL_KAWASE_DOWN_FS),
        ("DUAL_KAWASE_UP_FS", DUAL_KAWASE_UP_FS),
        ("RAIL_OPTICAL_STAGE_FS", RAIL_OPTICAL_STAGE_FS),
    ] {
        assert!(
            src.starts_with("#version 320 es"),
            "{name} must target GLSL ES 3.20"
        );
        assert!(!src.contains("dFdx"), "{name} must not use dFdx");
        assert!(!src.contains("dFdy"), "{name} must not use dFdy");
    }

    // Exact ThemeUniformBlock field-for-field contract at binding 0.
    assert!(
        RAIL_OPTICAL_STAGE_FS.contains("layout(std140, binding = 0) uniform ThemeUniformBlock")
    );
    for field in THEME_UBO_FIELDS {
        assert!(
            RAIL_OPTICAL_STAGE_FS.contains(&format!("vec4 {field};")),
            "missing ThemeUniformBlock field {field}"
        );
    }
    assert!(RAIL_OPTICAL_STAGE_FS.contains("uniform vec4 u_pills[6];"));
    assert!(RAIL_OPTICAL_STAGE_FS.contains("uniform float u_fft[32];"));
    assert!(RAIL_OPTICAL_STAGE_FS.contains("uniform sampler2D u_blur_tex;"));
    assert!(RAIL_OPTICAL_STAGE_FS.contains("smoothstep(refract_band, 0.0, -d)"));
    for uniform in [
        "uniform vec2 u_img_size;",
        "uniform vec2 u_view_size;",
        "uniform int u_fit_mode;",
        "uniform vec2 u_align;",
        "uniform float u_zoom;",
        "uniform vec3 u_bg_color;",
        "uniform int u_blur_backdrop;",
        "uniform sampler2D u_blur_tex;",
    ] {
        assert!(
            WALLPAPER_COVER_FS.contains(uniform),
            "WALLPAPER_COVER_FS missing required uniform: {uniform}"
        );
    }
    assert!(WALLPAPER_COVER_FS.contains("1.35"));
}

#[test]
fn all_shader_sources_have_gles320_headers_and_zero_derivatives() {
    for (name, src) in ALL_SHADERS {
        assert!(
            src.starts_with("#version 320 es\nprecision highp float;\n"),
            "{name} must start with GLSL ES 3.20 header and highp float precision"
        );
        assert!(!src.contains("dFdx"), "{name} must not use dFdx");
        assert!(!src.contains("dFdy"), "{name} must not use dFdy");
        assert!(!src.contains("fwidth"), "{name} must not use fwidth");
    }
}

#[test]
fn theme_ubo_binding_zero_is_unique_and_ordered() {
    let ubo_decl = "layout(std140, binding = 0) uniform ThemeUniformBlock {";
    let start = RAIL_OPTICAL_STAGE_FS
        .find(ubo_decl)
        .expect("RAIL_OPTICAL_STAGE_FS must declare ThemeUniformBlock at binding 0");
    let block_rest = &RAIL_OPTICAL_STAGE_FS[start + ubo_decl.len()..];
    let end = block_rest
        .find("};")
        .expect("ThemeUniformBlock declaration must close with `};`");
    let body = &block_rest[..end];

    let declared_fields: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let expected_fields: Vec<String> = THEME_UBO_FIELDS
        .iter()
        .map(|name| format!("vec4 {name};"))
        .collect();
    let expected_refs: Vec<&str> = expected_fields.iter().map(String::as_str).collect();
    assert_eq!(
        declared_fields, expected_refs,
        "ThemeUniformBlock must contain the exact 16 vec4 fields in order (256 bytes)"
    );

    for (name, src) in ALL_SHADERS {
        if name != "RAIL_OPTICAL_STAGE_FS" {
            assert!(
                !src.contains("binding = 0"),
                "{name} must not declare a conflicting binding = 0 UBO"
            );
        }
    }
}

#[test]
fn cpu_squircle_sdf_grad_has_zero_nan_and_unit_outward_normal() {
    let hx = 26.0_f32;
    let hy = 90.0_f32;
    let r = 18.0_f32;
    let samples = [
        (0.0, 0.0),
        (hx, 0.0),
        (-hx, 0.0),
        (0.0, hy),
        (0.0, -hy),
        (hx, hy),
        (-hx, -hy),
        (hx - r, hy - r),
        (hx - r + 1e-4, hy - r + 1e-4),
        (hx - r + 8.0, hy - r + 8.0),
        (hx + 20.0, hy + 20.0),
    ];

    for (px, py) in samples {
        let (d, [gx, gy]) = cpu_squircle_sdf_grad(px, py, hx, hy, r, 4.0);
        assert!(d.is_finite(), "non-finite distance at ({px}, {py})");
        assert!(
            gx.is_finite() && gy.is_finite(),
            "non-finite grad at ({px}, {py})"
        );
        let len = (gx * gx + gy * gy).sqrt();
        assert!(
            (len - 1.0).abs() < 1e-3,
            "grad not unit length at ({px}, {py}): len={len}"
        );
    }

    // Exact boundary distance at straight sides & origin depth.
    let (d_center, _) = cpu_squircle_sdf_grad(0.0, 0.0, hx, hy, r, 4.0);
    assert!((d_center - (-hx)).abs() < 1e-4);
    let (d_right, g_right) = cpu_squircle_sdf_grad(hx, 0.0, hx, hy, r, 4.0);
    assert!(d_right.abs() < 1e-4);
    assert!((g_right[0] - 1.0).abs() < 1e-4 && g_right[1].abs() < 1e-4);

    // Verify analytic gradient matches central finite difference along the squircle corner.
    let px = hx - r + 9.0;
    let py = hy - r + 11.0;
    let (_, [gx, gy]) = cpu_squircle_sdf_grad(px, py, hx, hy, r, 4.0);
    let h = 1e-3_f32;
    let fd_x = (cpu_squircle_sdf_grad(px + h, py, hx, hy, r, 4.0).0
        - cpu_squircle_sdf_grad(px - h, py, hx, hy, r, 4.0).0)
        / (2.0 * h);
    let fd_y = (cpu_squircle_sdf_grad(px, py + h, hx, hy, r, 4.0).0
        - cpu_squircle_sdf_grad(px, py - h, hx, hy, r, 4.0).0)
        / (2.0 * h);
    let fd_len = (fd_x * fd_x + fd_y * fd_y).sqrt();
    assert!((gx - fd_x / fd_len).abs() < 1e-2);
    assert!((gy - fd_y / fd_len).abs() < 1e-2);
}

#[test]
fn cpu_smin_is_continuous_and_smoothly_blends_below_min() {
    let k = 8.0_f32;
    assert!((cpu_smin(2.0, 2.0, k) - (2.0 - k * 0.25)).abs() < 1e-5);
    assert!((cpu_smin(100.0, 1.0, k) - 1.0).abs() < 1e-5);
    assert!((cpu_smin(1.0, 100.0, k) - 1.0).abs() < 1e-5);

    let mut prev = cpu_smin(-20.0, 0.0, k);
    for i in -19..=20 {
        let cur = cpu_smin(i as f32, 0.0, k);
        assert!(
            (cur - prev).abs() <= 1.05,
            "discontinuous jump from {prev} to {cur} at x={i}"
        );
        prev = cur;
    }
}

#[test]
fn cpu_sdf_and_smin_guard_negative_nan_and_infinite_inputs() {
    for (hx, hy, r, p_exp) in [
        (26.0, 90.0, f32::NAN, f32::NAN),
        (26.0, 90.0, f32::INFINITY, 4.0),
        (f32::INFINITY, f32::INFINITY, f32::INFINITY, 4.0),
        (f32::NAN, f32::NAN, 10.0, 4.0),
        (-10.0, -20.0, -5.0, 4.0),
    ] {
        for (px, py) in [(0.0, 0.0), (1.0, 1.0)] {
            let (d, [gx, gy]) = cpu_squircle_sdf_grad(px, py, hx, hy, r, p_exp);
            assert!(
                d.is_finite() && gx.is_finite() && gy.is_finite(),
                "non-finite output for ({px}, {py}, {hx}, {hy}, {r}, {p_exp})"
            );
        }
    }

    assert!(cpu_smin(1.0, 2.0, f32::INFINITY).is_finite());
    assert!(cpu_smin(2.0, 2.0, f32::NAN).is_finite());
    assert!(cpu_smin(2.0, 2.0, -5.0).is_finite());
    assert!(cpu_smin(2.0, 2.0, 0.0).is_finite());
}
