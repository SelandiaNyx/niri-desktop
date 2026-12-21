//! Pure GLSL ES 3.20 shaders and CPU reference SDF/smooth-union math for `niridesk-stage`.
//!
//! # Responsibilities
//! - Provides compile-time GLSL ES 3.20 source strings for the fullscreen quad pass,
//!   aspect-correct wallpaper cover blit, Dual-Kawase blur pyramid (down/up), and the main
//!   optical glass rail shader ([`RAIL_OPTICAL_STAGE_FS`]).
//! - Mirrors [`niridesk_design::ThemeUniformBlock`] field-for-field at `std140` binding `0`
//!   (16 × `vec4` = 256 bytes).
//! - Exposes CPU reference implementations [`cpu_squircle_sdf_grad`] and [`cpu_smin`] for
//!   deterministic unit testing without a GPU context.
//!
//! # Key Optical Invariants
//! - **Closed-form analytic gradients**: Uses exact `m = max(qx, qy)`-factored squircle partial
//!   derivatives and exact `smin` gradient blending — zero screen-space finite-difference
//!   derivatives, eliminating 2×2 helper-quad staircasing on curved bevels.
//! - **Zero center distortion**: Refraction smoothly attenuates to `0.0` via
//!   `smoothstep(bevel_w, 0.0, -d)` across the flat interior behind text and icons.
//! - **Mandatory `adaptive_fade`**: Snell refraction displacement reads `optical_params.x`
//!   (`effective_refraction_px`) and Fresnel reads `optical_params.w` (`fresnel_strength`), both
//!   already multiplied by `adaptive_fade` on the CPU before UBO upload.
//!
//! # Non-Responsibilities
//! - Does NOT create OpenGL objects, compile programs, or bind framebuffers.

/// Fullscreen triangle-strip vertex shader (`gl_VertexID` in `0..4`, zero VBO required).
pub const FULLSCREEN_QUAD_VS: &str = r#"#version 320 es
precision highp float;

out vec2 v_uv;

void main() {
    vec2 pos = vec2(
        (gl_VertexID == 1 || gl_VertexID == 3) ? 1.0 : -1.0,
        (gl_VertexID >= 2) ? 1.0 : -1.0
    );
    v_uv = pos * 0.5 + 0.5;
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

/// Aspect-aware static wallpaper shader supporting `Auto`/`Cover`/`Contain`/`Stretch`/`Center`,
/// normalized alignment (`u_align`), linear zoom (`u_zoom`), solid fallback (`u_bg_color`), and
/// optional Dual-Kawase ambient blur fill (`u_blur_tex`) matching `niridesk-sys` display semantics.
pub const WALLPAPER_COVER_FS: &str = r#"#version 320 es
precision highp float;

in vec2 v_uv;
out vec4 frag_color;

uniform sampler2D u_tex;
uniform sampler2D u_blur_tex;
uniform vec2 u_img_size;
uniform vec2 u_view_size;
uniform int u_fit_mode;
uniform vec2 u_align;
uniform float u_zoom;
uniform vec3 u_bg_color;
uniform int u_blur_backdrop;
uniform float u_flip_y;

void main() {
    vec2 img = max(u_img_size, vec2(1.0));
    vec2 view = max(u_view_size, vec2(1.0));

    int eff_mode = u_fit_mode;
    if (eff_mode == 0) {
        float r_img = img.x / img.y;
        float r_view = view.x / view.y;
        float mismatch = max(r_img / r_view, r_view / r_img);
        eff_mode = (mismatch <= 1.35) ? 1 : 2;
    }

    vec2 base_size;
    if (eff_mode == 1) {
        float scale = max(view.x / img.x, view.y / img.y);
        base_size = img * scale;
    } else if (eff_mode == 2) {
        float scale = min(view.x / img.x, view.y / img.y);
        base_size = img * scale;
    } else if (eff_mode == 3) {
        base_size = view;
    } else {
        float scale = min(min(view.x / img.x, view.y / img.y), 1.0);
        base_size = img * scale;
    }

    vec2 draw_size = max(base_size * clamp(u_zoom, 0.5, 2.5), vec2(1.0));
    vec2 align = clamp(u_align, vec2(0.0), vec2(1.0));
    vec2 origin = (view - draw_size) * align;

    vec2 screen_uv = vec2(v_uv.x, (u_flip_y > 0.5) ? (1.0 - v_uv.y) : v_uv.y);
    vec2 img_uv = (screen_uv * view - origin) / draw_size;

    if (img_uv.x < 0.0 || img_uv.x > 1.0 || img_uv.y < 0.0 || img_uv.y > 1.0) {
        if (u_blur_backdrop != 0) {
            vec3 ambient = texture(u_blur_tex, clamp(v_uv, vec2(0.0), vec2(1.0))).rgb;
            frag_color = vec4(mix(ambient * 0.72, u_bg_color, 0.28), 1.0);
        } else {
            frag_color = vec4(u_bg_color, 1.0);
        }
        return;
    }

    frag_color = vec4(texture(u_tex, img_uv).rgb, 1.0);
}
"#;

/// Dual-Kawase downsample pass (5-tap weighted box filter).
pub const DUAL_KAWASE_DOWN_FS: &str = r#"#version 320 es
precision highp float;

in vec2 v_uv;
out vec4 frag_color;

uniform sampler2D u_tex;
uniform vec2 u_halfpixel;
uniform float u_offset;

void main() {
    vec2 d = u_halfpixel * u_offset;
    vec4 sum = texture(u_tex, v_uv) * 4.0;
    sum += texture(u_tex, v_uv - d);
    sum += texture(u_tex, v_uv + d);
    sum += texture(u_tex, v_uv + vec2(d.x, -d.y));
    sum += texture(u_tex, v_uv + vec2(-d.x, d.y));
    frag_color = sum * 0.125;
}
"#;

/// Dual-Kawase upsample pass (8-tap tent filter).
pub const DUAL_KAWASE_UP_FS: &str = r#"#version 320 es
precision highp float;

in vec2 v_uv;
out vec4 frag_color;

uniform sampler2D u_tex;
uniform vec2 u_halfpixel;
uniform float u_offset;

void main() {
    vec2 d = u_halfpixel * u_offset;
    vec4 sum = vec4(0.0);
    sum += texture(u_tex, v_uv + vec2(-d.x * 2.0, 0.0));
    sum += texture(u_tex, v_uv + vec2(-d.x, d.y)) * 2.0;
    sum += texture(u_tex, v_uv + vec2(0.0, d.y * 2.0));
    sum += texture(u_tex, v_uv + vec2(d.x, d.y)) * 2.0;
    sum += texture(u_tex, v_uv + vec2(d.x * 2.0, 0.0));
    sum += texture(u_tex, v_uv + vec2(d.x, -d.y)) * 2.0;
    sum += texture(u_tex, v_uv + vec2(0.0, -d.y * 2.0));
    sum += texture(u_tex, v_uv + vec2(-d.x, -d.y)) * 2.0;
    frag_color = sum / 12.0;
}
"#;

/// Optical glass rail shader with Squircle SDF, metaball smooth-union, closed-form analytic
/// gradients, Snell bevel refraction, chromatic micro-dispersion, pointer Fresnel rim, and subtle
/// passive FFT reactive aura.
pub const RAIL_OPTICAL_STAGE_FS: &str = r#"#version 320 es
precision highp float;

in vec2 v_uv;
out vec4 frag_color;

layout(std140, binding = 0) uniform ThemeUniformBlock {
    vec4 bg_rgba;
    vec4 surface_card_rgba;
    vec4 surface_high_rgba;
    vec4 accent_rgba;
    vec4 accent_secondary_rgba;
    vec4 ink_rgba;
    vec4 ink_muted_rgba;
    vec4 border_rgba;
    vec4 warning_rgba;
    vec4 error_rgba;
    vec4 success_rgba;
    vec4 rim_highlight_rgba;
    vec4 edge_luma_p95;
    vec4 optical_params;
    vec4 geometry_params;
    vec4 motion_flags;
};

uniform vec4 u_pills[6];
uniform int u_pill_count;
uniform float u_smin_k;
uniform vec2 u_cursor;
uniform float u_fft[32];
uniform sampler2D u_blur_tex;
uniform vec2 u_resolution;

vec3 squircle_sdf_grad(vec2 p, vec2 half_size, float radius, float p_exp) {
    float r = clamp(radius, 0.0, min(half_size.x, half_size.y));
    vec2 inner = max(half_size - vec2(r), vec2(0.0));
    vec2 s = vec2(p.x >= 0.0 ? 1.0 : -1.0, p.y >= 0.0 ? 1.0 : -1.0);
    vec2 q = abs(p) - inner;

    if (q.x > 0.0 && q.y > 0.0) {
        float m = max(q.x, q.y);
        if (m <= 1e-6) {
            return vec3(-r, s.x * 0.70710678, s.y * 0.70710678);
        }
        float ax = q.x / m;
        float ay = q.y / m;
        float k_pow = pow(ax, p_exp) + pow(ay, p_exp);
        float lp = m * pow(max(k_pow, 1e-6), 1.0 / p_exp);
        float scale = pow(max(k_pow, 1e-6), (1.0 - p_exp) / p_exp);
        vec2 g = vec2(pow(ax, p_exp - 1.0), pow(ay, p_exp - 1.0)) * scale;
        float g_len = max(length(g), 1e-6);
        return vec3(lp - r, (g / g_len) * s);
    }

    float d = max(q.x, q.y) - r;
    vec2 g = (q.x > q.y) ? vec2(s.x, 0.0) : vec2(0.0, s.y);
    return vec3(d, g);
}

vec3 smin_sdf_grad(vec3 a, vec3 b, float k) {
    float kk = max(k, 1e-6);
    float h = clamp(0.5 + 0.5 * (b.x - a.x) / kk, 0.0, 1.0);
    float d = mix(b.x, a.x, h) - kk * h * (1.0 - h);
    vec2 g = mix(b.yz, a.yz, h);
    float g_len = max(length(g), 1e-6);
    return vec3(d, g / g_len);
}

void main() {
    vec2 res = max(u_resolution, vec2(1.0));
    vec2 px = vec2(v_uv.x, 1.0 - v_uv.y) * res;

    float squircle_p = clamp(geometry_params.x, 2.0, 8.0);
    float bevel_w = max(geometry_params.y, 1.0);
    float radius = max(geometry_params.z, 2.0);
    float glass_opacity = clamp(geometry_params.w, 0.0, 1.0);

    float eff_refract_px = optical_params.x;
    float ior = max(optical_params.y, 1.0);
    float adaptive_fade = clamp(optical_params.z, 0.0, 1.0);
    float fresnel_strength = optical_params.w;
    float fft_scale = motion_flags.w;

    int count = clamp(u_pill_count, 0, 6);
    if (count == 0) {
        frag_color = vec4(0.0);
        return;
    }

    vec3 field = squircle_sdf_grad(px - u_pills[0].xy, u_pills[0].zw, radius, squircle_p);
    int best_pill = 0;
    for (int i = 1; i < 6; ++i) {
        if (i >= count) {
            break;
        }
        vec3 next_pill = squircle_sdf_grad(px - u_pills[i].xy, u_pills[i].zw, radius, squircle_p);
        if (next_pill.x < field.x) {
            best_pill = i;
        }
        if (u_smin_k > 0.01) {
            field = smin_sdf_grad(field, next_pill, u_smin_k);
        } else if (next_pill.x < field.x) {
            field = next_pill;
        }
    }

    float d = field.x;
    vec2 normal = field.yz;
    bool is_dark = motion_flags.y >= 0.5;

    // Soft downward-offset Spatial Glass v2 drop shadow (matching Niri layer shadow softness).
    vec2 sh_px = px - vec2(0.0, 3.5);
    float d_sh = squircle_sdf_grad(sh_px - u_pills[0].xy, u_pills[0].zw, radius, squircle_p).x;
    for (int i = 1; i < 6; ++i) {
        if (i >= count) {
            break;
        }
        d_sh = min(d_sh, squircle_sdf_grad(sh_px - u_pills[i].xy, u_pills[i].zw, radius, squircle_p).x);
    }
    float shadow_peak = is_dark ? 0.28 : 0.13;
    float shadow_alpha = smoothstep(14.0, 0.0, max(d_sh, 0.0)) * exp(-max(d_sh, 0.0) * 0.24) * shadow_peak;

    // Anti-aliased pill silhouette mask.
    float mask = 1.0 - smoothstep(-0.75, 0.75, d);
    if (mask <= 0.001) {
        frag_color = vec4(0.0, 0.0, 0.0, shadow_alpha);
        return;
    }

    // Per-island normalized vertical coordinate [0 = top edge, 1 = bottom edge] for glass sheen.
    vec4 pill_box = u_pills[best_pill];
    float local_y = clamp((px.y - (pill_box.y - pill_box.w)) / max(pill_box.w * 2.0, 1.0), 0.0, 1.0);

    // Zero center distortion: refraction is strictly confined to the narrow bevel band.
    float refract_band = max(bevel_w * 5.0, 5.0);
    float bevel_profile = smoothstep(refract_band, 0.0, -d);
    float snell_ratio = clamp(1.0 - 1.0 / ior, 0.0, 0.65);
    vec2 offset_px = normal * (eff_refract_px * snell_ratio * bevel_profile);
    vec2 offset_uv = offset_px / res;

    // Subtle bevel optical refraction strictly coupled to adaptive_fade (0 when window_adjacent).
    float disp_scale = 0.08 * adaptive_fade;
    vec2 base_uv = clamp(v_uv + offset_uv, vec2(0.0), vec2(1.0));
    vec2 r_uv = clamp(v_uv + offset_uv * (1.0 + disp_scale), vec2(0.0), vec2(1.0));
    vec2 b_uv = clamp(v_uv + offset_uv * (1.0 - disp_scale), vec2(0.0), vec2(1.0));
    vec3 refracted = vec3(
        texture(u_blur_tex, r_uv).r,
        texture(u_blur_tex, base_uv).g,
        texture(u_blur_tex, b_uv).b
    );

    // True translucent Spatial Glass v2 card body letting Niri's live ext_background_effect_v1
    // window + wallpaper blur shine right through!
    float body_alpha = clamp(glass_opacity, 0.56, 0.94);
    vec3 glass_rgb = mix(
        surface_card_rgba.rgb,
        refracted,
        bevel_profile * adaptive_fade * (is_dark ? 0.22 : 0.14)
    );

    // Spatial Glass v2 top-to-bottom specular glass sheen (mirrors gtk_css.rs `.nd-rail-island`).
    if (is_dark) {
        float top_sheen = smoothstep(0.42, 0.0, local_y) * 0.075 + 0.012;
        float bot_shade = smoothstep(0.55, 1.0, local_y) * 0.045;
        glass_rgb = clamp(glass_rgb + vec3(top_sheen) - vec3(bot_shade), vec3(0.0), vec3(1.0));
    } else {
        float top_sheen = smoothstep(0.46, 0.0, local_y) * 0.30 + 0.06;
        glass_rgb = clamp(mix(glass_rgb, vec3(1.0), top_sheen), vec3(0.0), vec3(1.0));
    }

    // Pointer-reactive Fresnel specular rim, attenuated cleanly by adaptive_fade.
    vec2 to_cursor = u_cursor - px;
    vec2 light_dir = normalize(to_cursor + vec2(1e-4, 1e-4));
    float cursor_dist = length(to_cursor);
    float cursor_falloff = exp(-cursor_dist * 0.005);
    float facing = clamp(dot(normal, light_dir) * 0.5 + 0.5, 0.0, 1.0);
    float edge_band = smoothstep(bevel_w * 2.4, 0.0, abs(d));
    float fresnel = edge_band * pow(1.0 - abs(dot(normal, light_dir)) * 0.5, 2.0);
    vec3 rim_glow = rim_highlight_rgba.rgb * fresnel * fresnel_strength * (0.35 + 0.65 * cursor_falloff * facing);

    // Subtle passive FFT energy sheen mapped along the surface major axis.
    vec3 fft_glow = vec3(0.0);
    if (fft_scale > 0.01) {
        float axis_t = (res.y >= res.x) ? (px.y / res.y) : (px.x / res.x);
        int bin = clamp(int(axis_t * 31.0), 0, 31);
        float energy = clamp(u_fft[bin], 0.0, 1.0) * fft_scale;
        vec3 aura = mix(accent_rgba.rgb, accent_secondary_rgba.rgb, axis_t);
        fft_glow = aura * energy * edge_band * 0.14;
    }

    // Build strictly premultiplied RGBA glass body (`0 <= rgb <= a <= 1`).
    vec3 body_rgb = clamp(glass_rgb + rim_glow + fft_glow, vec3(0.0), vec3(1.0));
    vec4 island = vec4(body_rgb * body_alpha, body_alpha);

    // Inner 1 px top-edge specular sheen (`box-shadow: inset 0 1px 0 ...` parity — top & upper
    // bevel only so side/bottom edges stay razor-clean without any double-border look).
    float inner_ring = 1.0 - smoothstep(0.0, 1.0, abs(d + bevel_w + 0.45));
    float top_bias = pow(clamp(-normal.y, 0.0, 1.0), 1.8);
    float inner_a = inner_ring * top_bias * (is_dark ? 0.20 : 0.48);
    vec4 inner_premul = vec4(rim_highlight_rgba.rgb * inner_a, inner_a);
    island = inner_premul + island * (1.0 - inner_premul.a);

    // Crisp 1 px structural outer hairline remains visible even when adaptive_fade == 0.0.
    float hairline = 1.0 - smoothstep(0.0, bevel_w, abs(d + 0.5 * bevel_w));
    float border_a = hairline * clamp(border_rgba.a * 0.72, 0.14, 0.65);
    vec4 border_premul = vec4(border_rgba.rgb * border_a, border_a);
    island = border_premul + island * (1.0 - border_premul.a);

    // Premultiplied anti-aliased edge composited OVER the soft external drop shadow.
    vec4 island_masked = island * mask;
    vec4 shadow_premul = vec4(0.0, 0.0, 0.0, shadow_alpha);
    frag_color = island_masked + shadow_premul * (1.0 - island_masked.a);
}
"#;

/// Zero-VBO instanced-style UI quad vertex shader placing one logical pixel rectangle
/// `u_rect = (x, y, w, h)` inside `u_resolution` with normalized UVs `u_uv_rect = (u0, v0, u1, v1)`.
pub const UI_QUAD_VS: &str = r#"#version 320 es
precision highp float;

uniform vec4 u_rect;
uniform vec4 u_uv_rect;
uniform vec2 u_resolution;

out vec2 v_local_px;
out vec2 v_uv;

void main() {
    vec2 corner = vec2(
        (gl_VertexID == 1 || gl_VertexID == 3) ? 1.0 : 0.0,
        (gl_VertexID >= 2) ? 1.0 : 0.0
    );
    vec2 px = u_rect.xy + corner * u_rect.zw;
    vec2 res = max(u_resolution, vec2(1.0));
    vec2 ndc = vec2(
        (px.x / res.x) * 2.0 - 1.0,
        1.0 - (px.y / res.y) * 2.0
    );
    v_local_px = corner * u_rect.zw;
    v_uv = mix(u_uv_rect.xy, u_uv_rect.zw, corner);
    gl_Position = vec4(ndc, 0.0, 1.0);
}
"#;

/// Anti-aliased SDF rounded rectangle fill shader for active pills, hover states, pips, and
/// axis-aware level gauges (strictly zero `dFdx`/`dFdy`).
pub const UI_ROUNDED_FILL_FS: &str = r#"#version 320 es
precision highp float;

in vec2 v_local_px;
in vec2 v_uv;
out vec4 frag_color;

uniform vec2 u_size;
uniform float u_radius;
uniform vec4 u_color;

void main() {
    vec2 half_sz = max(u_size * 0.5, vec2(0.5));
    float r = clamp(u_radius, 0.0, min(half_sz.x, half_sz.y));
    vec2 p = abs(v_local_px - half_sz) - (half_sz - vec2(r));
    float d = length(max(p, vec2(0.0))) + min(max(p.x, p.y), 0.0) - r;
    float aa = 1.0 - smoothstep(-0.75, 0.75, d);
    float a = u_color.a * aa;
    frag_color = vec4(u_color.rgb * a, a);
}
"#;

/// Premultiplied RGBA8 sprite shader sampling either the `512×512` `TextAtlas` or a HiDPI tray icon.
pub const UI_SPRITE_FS: &str = r#"#version 320 es
precision highp float;

in vec2 v_local_px;
in vec2 v_uv;
out vec4 frag_color;

uniform sampler2D u_tex;
uniform float u_alpha;

void main() {
    vec4 s = texture(u_tex, v_uv);
    frag_color = s * clamp(u_alpha, 0.0, 1.0);
}
"#;

/// Numerically stable CPU reference squircle SDF and closed-form unit outward gradient.
///
/// Mirrors `squircle_sdf_grad` in [`RAIL_OPTICAL_STAGE_FS`] identically for deterministic testing.
/// Returns `(signed_distance, [grad_x, grad_y])`.
pub fn cpu_squircle_sdf_grad(
    px: f32,
    py: f32,
    hx: f32,
    hy: f32,
    r: f32,
    p_exp: f32,
) -> (f32, [f32; 2]) {
    let eps = 1e-6_f32;
    let p = if p_exp.is_finite() {
        p_exp.clamp(2.0, 8.0)
    } else {
        4.0
    };
    let safe_hx = hx.max(0.0);
    let safe_hy = hy.max(0.0);
    let radius = r.clamp(0.0, safe_hx.min(safe_hy));
    let inner_x = (safe_hx - radius).max(0.0);
    let inner_y = (safe_hy - radius).max(0.0);

    let sx = if px >= 0.0 { 1.0_f32 } else { -1.0_f32 };
    let sy = if py >= 0.0 { 1.0_f32 } else { -1.0_f32 };
    let qx = px.abs() - inner_x;
    let qy = py.abs() - inner_y;

    if qx > 0.0 && qy > 0.0 {
        let m = qx.max(qy);
        if m <= eps {
            let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
            return (-radius, [sx * inv_sqrt2, sy * inv_sqrt2]);
        }
        let ax = qx / m;
        let ay = qy / m;
        let k_pow = (ax.powf(p) + ay.powf(p)).max(eps);
        let lp = m * k_pow.powf(1.0 / p);
        let scale = k_pow.powf((1.0 - p) / p);
        let gx = ax.powf(p - 1.0) * scale;
        let gy = ay.powf(p - 1.0) * scale;
        let g_len = (gx * gx + gy * gy).sqrt().max(eps);
        (lp - radius, [(gx / g_len) * sx, (gy / g_len) * sy])
    } else {
        let d = qx.max(qy) - radius;
        if qx > qy {
            (d, [sx, 0.0])
        } else {
            (d, [0.0, sy])
        }
    }
}

/// Polynomial smooth-minimum (`smin`) for metaball pill morphing.
pub fn cpu_smin(a: f32, b: f32, k: f32) -> f32 {
    let kk = k.max(1e-6);
    let h = (0.5 + 0.5 * (b - a) / kk).clamp(0.0, 1.0);
    b + (a - b) * h - kk * h * (1.0 - h)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        for field in [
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
        ] {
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
}
