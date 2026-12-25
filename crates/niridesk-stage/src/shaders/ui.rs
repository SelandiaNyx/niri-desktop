//! Zero-VBO UI overlay GLSL ES 3.20 shaders for the optical rail surface.
//!
//! # Responsibilities
//! - [`UI_QUAD_VS`]: Places a logical pixel rectangle `u_rect = (x, y, w, h)` inside
//!   `u_resolution` with normalized UVs `u_uv_rect = (u0, v0, u1, v1)` using `gl_VertexID`.
//! - [`UI_ROUNDED_FILL_FS`]: Anti-aliased SDF rounded rectangle fill for active pills, hover
//!   states, pips, and axis-aware level gauges.
//! - [`UI_SPRITE_FS`]: Premultiplied RGBA8 sprite pass for the `512×512` `TextAtlas` and HiDPI
//!   tray icons.
//!
//! # Invariants & Isolation
//! - Strictly `#version 320 es` with zero `dFdx`/`dFdy` screen-space derivatives.
//! - Outputs strictly premultiplied RGBA; zero GTK or Tokio dependencies.
//!
//! # Non-Responsibilities
//! - Does NOT rasterize text, load icons, or issue GL draw calls.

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
