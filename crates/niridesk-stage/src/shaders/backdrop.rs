//! Fullscreen backdrop, wallpaper fit, and Dual-Kawase blur GLSL ES 3.20 shaders.
//!
//! # Responsibilities
//! - [`FULLSCREEN_QUAD_VS`]: Zero-VBO triangle-strip vertex shader (`gl_VertexID` in `0..4`).
//! - [`WALLPAPER_COVER_FS`]: Aspect-aware wallpaper blit supporting `Auto`/`Cover`/`Contain`/
//!   `Stretch`/`Center`, normalized alignment, linear zoom, solid fallback, and ambient blur fill.
//! - [`DUAL_KAWASE_DOWN_FS`] and [`DUAL_KAWASE_UP_FS`]: 5-tap downsample and 8-tap tent upsample
//!   passes for the Dual-Kawase blur pyramid.
//!
//! # Invariants & Isolation
//! - Strictly `#version 320 es` with zero `dFdx`/`dFdy` helper-quad derivatives.
//! - Zero GTK/Tokio dependencies; pure compile-time `&'static str` shader constants.
//!
//! # Non-Responsibilities
//! - Does NOT compile shader programs, manage textures/FBOs, or bind uniforms.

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
