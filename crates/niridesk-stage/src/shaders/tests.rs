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

    // Non-finite `px`/`py` sanitize to `0.0` and extreme finite coordinates (`±f32::MAX`) clamp
    // `lp` overflow so both distance and outward gradient stay finite and unit-length.
    for (px, py) in [
        (f32::NAN, f32::NAN),
        (f32::NAN, 1.0),
        (1.0, f32::NAN),
        (f32::INFINITY, f32::INFINITY),
        (f32::INFINITY, 1.0),
        (f32::NEG_INFINITY, f32::NEG_INFINITY),
        (f32::MAX, f32::MAX),
        (-f32::MAX, f32::MAX),
        (f32::MAX, 0.0),
    ] {
        let (d, [gx, gy]) = cpu_squircle_sdf_grad(px, py, 26.0, 90.0, 10.0, 4.0);
        assert!(
            d.is_finite() && gx.is_finite() && gy.is_finite(),
            "non-finite output for extreme coords ({px}, {py}): d={d}, g=({gx}, {gy})"
        );
        let len = (gx * gx + gy * gy).sqrt();
        assert!(
            (len - 1.0).abs() < 1e-3,
            "non-unit gradient for extreme coords ({px}, {py}): len={len}"
        );
    }

    // Non-finite `a`/`b` and extreme finite pairs (`±f32::MAX`) never produce NaN/Inf in `cpu_smin`.
    assert_eq!(cpu_smin(f32::NAN, 1.0, 4.0), 1.0);
    assert_eq!(cpu_smin(1.0, f32::NAN, 4.0), 1.0);
    assert_eq!(cpu_smin(f32::INFINITY, 1.0, 4.0), 1.0);
    assert_eq!(cpu_smin(1.0, f32::INFINITY, 4.0), 1.0);
    assert_eq!(cpu_smin(f32::NEG_INFINITY, 1.0, 4.0), 1.0);
    assert_eq!(cpu_smin(1.0, f32::NEG_INFINITY, 4.0), 1.0);
    assert_eq!(cpu_smin(f32::NAN, f32::INFINITY, 4.0), 0.0);
    assert_eq!(cpu_smin(f32::NEG_INFINITY, f32::INFINITY, 4.0), 0.0);
    assert_eq!(cpu_smin(f32::MAX, -f32::MAX, 4.0), -f32::MAX);
    assert_eq!(cpu_smin(-f32::MAX, f32::MAX, 4.0), -f32::MAX);
    assert!(cpu_smin(-f32::MAX, -f32::MAX, f32::MAX).is_finite());
}

fn strip_glsl_line_comments(src: &str) -> String {
    src.lines()
        .map(|line| line.split("//").next().unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn all_shader_sources_are_pure_ascii_balanced_and_free_of_legacy_glsl() {
    let legacy_tokens = [
        "attribute ",
        "varying ",
        "gl_FragColor",
        "gl_FragData",
        "texture2D(",
        "textureCube(",
        "discard;",
    ];
    let bidi_chars: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    for (name, src) in ALL_SHADERS {
        assert!(src.ends_with('\n'), "{name} must end with LF newline");
        for ch in src.chars() {
            assert!(
                !ch.is_control() || ch == '\n',
                "{name} contains unexpected control byte U+{:04X}",
                ch as u32
            );
            assert!(!bidi_chars.contains(&ch), "{name} contains Bidi char");
        }

        let code = strip_glsl_line_comments(src);
        assert!(
            code.is_ascii(),
            "{name} GLSL code (outside comments) must stay pure ASCII"
        );
        assert_eq!(
            code.matches("void main()").count(),
            1,
            "{name} must declare exactly one `void main()`"
        );
        for token in legacy_tokens {
            assert!(
                !code.contains(token),
                "{name} must not contain legacy/forbidden GLSL token `{token}`"
            );
        }

        // Verify balanced braces, parentheses, and brackets.
        let mut stack = Vec::new();
        for ch in code.chars() {
            match ch {
                '{' | '(' | '[' => stack.push(ch),
                '}' => assert_eq!(stack.pop(), Some('{'), "{name} unbalanced `}}`"),
                ')' => assert_eq!(stack.pop(), Some('('), "{name} unbalanced `)`"),
                ']' => assert_eq!(stack.pop(), Some('['), "{name} unbalanced `]`"),
                _ => {}
            }
        }
        assert!(stack.is_empty(), "{name} has unclosed delimiters: {stack:?}");

        // Stage-specific I/O contracts.
        if name.ends_with("_VS") {
            assert!(code.contains("gl_Position ="), "{name} must write gl_Position");
            assert!(!code.contains("sampler2D"), "{name} must not sample textures");
            assert!(!code.contains("frag_color"), "{name} must not write frag_color");
        } else {
            assert!(
                code.contains("out vec4 frag_color;"),
                "{name} must declare `out vec4 frag_color;`"
            );
            assert!(!code.contains("gl_Position"), "{name} must not touch gl_Position");
            assert!(!code.contains("gl_VertexID"), "{name} must not touch gl_VertexID");
        }
    }
}

#[test]
fn backdrop_blur_and_ui_shader_contracts_hold() {
    // WALLPAPER_COVER_FS fit modes, clamps, and flip-y / ambient blur contracts.
    for snippet in [
        "uniform float u_flip_y;",
        "clamp(u_zoom, 0.5, 2.5)",
        "clamp(u_align, vec2(0.0), vec2(1.0))",
        "eff_mode == 0",
        "eff_mode == 1",
        "eff_mode == 2",
        "eff_mode == 3",
        "u_blur_backdrop != 0",
        "mix(ambient * 0.72, u_bg_color, 0.28)",
    ] {
        assert!(
            WALLPAPER_COVER_FS.contains(snippet),
            "WALLPAPER_COVER_FS missing contract: {snippet}"
        );
    }

    // Dual-Kawase energy conservation constants (downsample 4+1+1+1+1 = 8 -> *0.125; upsample 12 -> /12.0).
    assert!(DUAL_KAWASE_DOWN_FS.contains("* 4.0"));
    assert!(DUAL_KAWASE_DOWN_FS.contains("* 0.125"));
    assert_eq!(DUAL_KAWASE_UP_FS.matches("* 2.0").count(), 8); // 4 axis *2 offsets + 4 diagonal *2 weights
    assert!(DUAL_KAWASE_UP_FS.contains("/ 12.0"));

    // UI shaders: zero-VBO rect placement, premultiplied SDF fill, and clamped sprite alpha.
    for snippet in ["uniform vec4 u_rect;", "uniform vec4 u_uv_rect;", "uniform vec2 u_resolution;"] {
        assert!(UI_QUAD_VS.contains(snippet), "UI_QUAD_VS missing {snippet}");
    }
    assert!(UI_ROUNDED_FILL_FS.contains("frag_color = vec4(u_color.rgb * a, a);"));
    assert!(UI_SPRITE_FS.contains("frag_color = s * clamp(u_alpha, 0.0, 1.0);"));

    // Rail shader bounds: 6 pills, 32 FFT bins, clamped glass opacity, adaptive_fade dispersion.
    assert!(RAIL_OPTICAL_STAGE_FS.contains("clamp(u_pill_count, 0, 6)"));
    assert!(RAIL_OPTICAL_STAGE_FS.contains("clamp(int(axis_t * 31.0), 0, 31)"));
    assert!(RAIL_OPTICAL_STAGE_FS.contains("clamp(glass_opacity, 0.56, 0.94)"));
    assert!(RAIL_OPTICAL_STAGE_FS.contains("0.08 * adaptive_fade"));
    assert!(RAIL_OPTICAL_STAGE_FS.contains("clamp(geometry_params.x, 2.0, 8.0)"));
}

#[test]
fn cpu_squircle_sdf_grad_symmetry_exponent_clamping_and_degenerate_boxes() {
    let hx = 30.0_f32;
    let hy = 50.0_f32;
    let r = 14.0_f32;

    // 4-quadrant mirror symmetry for distance and outward gradient.
    for (px, py) in [(0.0, 0.0), (12.0, 20.0), (22.0, 42.0), (35.0, 55.0), (30.0, 10.0)] {
        let (d0, [gx0, gy0]) = cpu_squircle_sdf_grad(px, py, hx, hy, r, 4.0);
        for (sx, sy) in [(-1.0_f32, 1.0_f32), (1.0, -1.0), (-1.0, -1.0)] {
            let (d, [gx, gy]) = cpu_squircle_sdf_grad(px * sx, py * sy, hx, hy, r, 4.0);
            assert!((d - d0).abs() < 1e-5, "asymmetric d at ({px},{py}) sign ({sx},{sy})");
            if px != 0.0 {
                assert!((gx - gx0 * sx).abs() < 1e-5);
            }
            if py != 0.0 {
                assert!((gy - gy0 * sy).abs() < 1e-5);
            }
        }
    }

    // p_exp = 2.0 matches exact Euclidean rounded-box SDF formula.
    let (px, py) = (hx - r + 7.5, hy - r + 10.2);
    let qx = px - (hx - r);
    let qy = py - (hy - r);
    let expected_l2 = (qx * qx + qy * qy).sqrt() - r;
    let (d_l2, _) = cpu_squircle_sdf_grad(px, py, hx, hy, r, 2.0);
    assert!((d_l2 - expected_l2).abs() < 1e-4, "p=2 mismatch: {d_l2} vs {expected_l2}");

    // Clamping outside [2.0, 8.0] is exact.
    assert_eq!(
        cpu_squircle_sdf_grad(px, py, hx, hy, r, 0.25),
        cpu_squircle_sdf_grad(px, py, hx, hy, r, 2.0)
    );
    assert_eq!(
        cpu_squircle_sdf_grad(px, py, hx, hy, r, 99.0),
        cpu_squircle_sdf_grad(px, py, hx, hy, r, 8.0)
    );
    assert_eq!(
        cpu_squircle_sdf_grad(px, py, hx, hy, r, f32::NEG_INFINITY),
        cpu_squircle_sdf_grad(px, py, hx, hy, r, 4.0)
    );

    // Higher p_exp monotonically tightens the corner (smaller distance in L_p norm).
    let d_p2 = cpu_squircle_sdf_grad(px, py, hx, hy, r, 2.0).0;
    let d_p4 = cpu_squircle_sdf_grad(px, py, hx, hy, r, 4.0).0;
    let d_p8 = cpu_squircle_sdf_grad(px, py, hx, hy, r, 8.0).0;
    assert!(d_p2 >= d_p4 && d_p4 >= d_p8, "expected d_p2 >= d_p4 >= d_p8");

    // Radius > min(hx, hy) clamps to min(hx, hy) -> exact circle on a square with p=2.
    let (d_clamped, _) = cpu_squircle_sdf_grad(0.0, 20.0, 20.0, 20.0, 999.0, 2.0);
    assert!(d_clamped.abs() < 1e-4);

    // Zero-size box produces finite distance and unit normal with zero NaNs.
    let (d_zero, [gx, gy]) = cpu_squircle_sdf_grad(3.0, 4.0, 0.0, 0.0, 0.0, 4.0);
    assert!(d_zero.is_finite() && d_zero > 0.0);
    assert!(((gx * gx + gy * gy).sqrt() - 1.0).abs() < 1e-4);

    // Corner seam (m <= eps) returns exact 45-degree unit outward normal and d = -r.
    // Use `hx = hy = r = 1.0` so `inner == 0.0` and `5e-7` is not lost to f32 rounding.
    let (d_seam, [sx, sy]) = cpu_squircle_sdf_grad(5e-7, 5e-7, 1.0, 1.0, 1.0, 4.0);
    assert!((d_seam - (-1.0)).abs() < 1e-4);
    assert!((sx - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);
    assert!((sy - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);

    // Analytic gradient matches central finite difference across p_exp = 2, 4, 8.
    let h = 1e-3_f32;
    for p_exp in [2.0_f32, 4.0, 8.0] {
        let (_, [agx, agy]) = cpu_squircle_sdf_grad(px, py, hx, hy, r, p_exp);
        let fd_x = (cpu_squircle_sdf_grad(px + h, py, hx, hy, r, p_exp).0
            - cpu_squircle_sdf_grad(px - h, py, hx, hy, r, p_exp).0)
            / (2.0 * h);
        let fd_y = (cpu_squircle_sdf_grad(px, py + h, hx, hy, r, p_exp).0
            - cpu_squircle_sdf_grad(px, py - h, hx, hy, r, p_exp).0)
            / (2.0 * h);
        let fd_len = (fd_x * fd_x + fd_y * fd_y).sqrt();
        assert!((agx - fd_x / fd_len).abs() < 1e-2, "grad x mismatch for p={p_exp}");
        assert!((agy - fd_y / fd_len).abs() < 1e-2, "grad y mismatch for p={p_exp}");
    }
}

#[test]
fn cpu_smin_algebraic_properties_and_bounds() {
    for k in [0.5_f32, 4.0, 12.0] {
        for a in [-15.0_f32, -2.5, 0.0, 3.0, 20.0] {
            for b in [-15.0_f32, -1.0, 0.0, 3.0, 20.0] {
                let ab = cpu_smin(a, b, k);
                let ba = cpu_smin(b, a, k);
                let hard_min = a.min(b);
                assert!((ab - ba).abs() < 1e-4, "non-commutative for ({a}, {b}, {k})");
                assert!(ab <= hard_min + 1e-5, "exceeded hard min for ({a}, {b}, {k})");
                assert!(
                    ab >= hard_min - k * 0.25 - 1e-5,
                    "dropped below polynomial lower bound for ({a}, {b}, {k})"
                );
                if (a - b).abs() >= k {
                    assert!(
                        (ab - hard_min).abs() < 1e-5,
                        "blend leaked outside k for ({a}, {b}, {k})"
                    );
                }
            }
        }
    }

    // Monotonicity in k: larger smoothing radius yields smaller-or-equal value.
    let s1 = cpu_smin(1.0, 2.0, 2.0);
    let s2 = cpu_smin(1.0, 2.0, 6.0);
    let s3 = cpu_smin(1.0, 2.0, 16.0);
    assert!(s1 >= s2 && s2 >= s3, "expected s1 >= s2 >= s3, got {s1}, {s2}, {s3}");
}
