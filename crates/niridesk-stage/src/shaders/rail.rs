//! Primary optical glass rail fragment shader (GLSL ES 3.20).
//!
//! # Responsibilities
//! - Provides [`RAIL_OPTICAL_STAGE_FS`], combining up to 6 squircle islands via polynomial
//!   smooth-minimum (`smin`), closed-form analytic SDF gradients, Snell bevel refraction with
//!   subtle chromatic micro-dispersion, pointer-reactive Fresnel rim lighting, passive 32-band
//!   FFT reactive aura, soft drop shadow, and premultiplied RGBA output.
//!
//! # Key Invariants
//! - Mirrors `niridesk_design::ThemeUniformBlock` field-for-field at `std140` binding `0`
//!   (16 × `vec4` = 256 bytes); reordering or removing any field breaks UBO layout parity.
//! - Uses zero `dFdx`/`dFdy` screen-space derivatives; all normals come from closed-form
//!   `m = max(qx, qy)`-factored squircle partial derivatives.
//! - Confines refraction strictly to the bevel band via `smoothstep(refract_band, 0.0, -d)` and
//!   scales optical effects by CPU-premultiplied `adaptive_fade`.
//!
//! # Non-Responsibilities
//! - Does NOT create GL programs, upload UBO bytes, or render overlay text/icons.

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
