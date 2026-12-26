//! GLSL 300 es fullscreen/crossfade/image-fit shaders, `RenderError`, `egl_err`,
//! and `SharedGlPrograms` compilation & teardown helpers.

use std::ffi::CString;
use std::ptr;

use thiserror::Error;

use crate::ffi::egl::{self, EGLint};
use crate::ffi::gles::{self, GLint, GLsizei, GLuint};

const FULLSCREEN_VERTEX_SHADER: &str = r#"#version 300 es
out vec2 v_uv;
void main() {
    vec2 pos = vec2(
        (gl_VertexID == 1 || gl_VertexID == 3) ? 1.0 : -1.0,
        (gl_VertexID == 2 || gl_VertexID == 3) ? 1.0 : -1.0
    );
    v_uv = pos * 0.5 + 0.5;
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const CROSSFADE_FRAGMENT_SHADER: &str = r#"#version 300 es
precision mediump float;
in vec2 v_uv;
out vec4 frag_color;
uniform sampler2D u_prev;
uniform sampler2D u_curr;
uniform float u_mix;
void main() {
    vec4 prev_c = texture(u_prev, v_uv);
    vec4 curr_c = texture(u_curr, v_uv);
    frag_color = vec4(mix(prev_c.rgb, curr_c.rgb, clamp(u_mix, 0.0, 1.0)), 1.0);
}
"#;

const IMAGE_FIT_FRAGMENT_SHADER: &str = r#"#version 300 es
precision mediump float;
in vec2 v_uv;
out vec4 frag_color;
uniform sampler2D u_image;
uniform vec4 u_rect;
uniform vec3 u_bg_color;
uniform float u_blur_backdrop;

void main() {
    // Convert GL bottom-left UV to top-left screen space matching DrawRect::to_uv_rect.
    vec2 screen_tl = vec2(v_uv.x, 1.0 - v_uv.y);
    vec2 media_uv = (screen_tl - u_rect.xy) / u_rect.zw;

    if (media_uv.x >= 0.0 && media_uv.x <= 1.0 && media_uv.y >= 0.0 && media_uv.y <= 1.0) {
        vec4 texel = texture(u_image, media_uv);
        frag_color = vec4(mix(u_bg_color, texel.rgb, texel.a), 1.0);
        return;
    }

    if (u_blur_backdrop > 0.5) {
        // Softened ambient 9-tap backdrop fill for letterboxed/pillarboxed Contain/Center margins.
        vec2 r = vec2(0.018, 0.018);
        vec3 acc = vec3(0.0);
        acc += texture(u_image, clamp(screen_tl + vec2(-r.x, -r.y), 0.0, 1.0)).rgb;
        acc += texture(u_image, clamp(screen_tl + vec2( 0.0, -r.y), 0.0, 1.0)).rgb;
        acc += texture(u_image, clamp(screen_tl + vec2( r.x, -r.y), 0.0, 1.0)).rgb;
        acc += texture(u_image, clamp(screen_tl + vec2(-r.x,  0.0), 0.0, 1.0)).rgb;
        acc += texture(u_image, clamp(screen_tl,                    0.0, 1.0)).rgb;
        acc += texture(u_image, clamp(screen_tl + vec2( r.x,  0.0), 0.0, 1.0)).rgb;
        acc += texture(u_image, clamp(screen_tl + vec2(-r.x,  r.y), 0.0, 1.0)).rgb;
        acc += texture(u_image, clamp(screen_tl + vec2( 0.0,  r.y), 0.0, 1.0)).rgb;
        acc += texture(u_image, clamp(screen_tl + vec2( r.x,  r.y), 0.0, 1.0)).rgb;
        vec3 blurred = acc / 9.0;
        frag_color = vec4(mix(u_bg_color, blurred, 0.32), 1.0);
    } else {
        frag_color = vec4(u_bg_color, 1.0);
    }
}
"#;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("EGL error in {op} (0x{code:04x})")]
    Egl { op: &'static str, code: EGLint },

    #[error("failed to create wl_egl_window ({width}x{height})")]
    WaylandEglWindow { width: i32, height: i32 },

    #[error("GLES shader compilation failed ({stage}): {log}")]
    ShaderCompile { stage: &'static str, log: String },

    #[error("GLES program link failed: {log}")]
    ProgramLink { log: String },

    #[error("GLES framebuffer incomplete (status 0x{status:04x})")]
    FramebufferIncomplete { status: u32 },

    #[error("invalid RGBA8 image buffer ({width}x{height}, {bytes} bytes)")]
    InvalidImageBuffer {
        width: u32,
        height: u32,
        bytes: usize,
    },
}

pub(super) fn egl_err(op: &'static str) -> RenderError {
    // SAFETY: `eglGetError` has no preconditions.
    let code = unsafe { egl::eglGetError() };
    RenderError::Egl { op, code }
}

/// Compiled GLES 3.2 shader programs shared across all output surfaces.
pub(super) struct SharedGlPrograms {
    pub(super) vao: GLuint,
    pub(super) crossfade_prog: GLuint,
    pub(super) cf_u_prev: GLint,
    pub(super) cf_u_curr: GLint,
    pub(super) cf_u_mix: GLint,
    pub(super) image_prog: GLuint,
    pub(super) img_u_image: GLint,
    pub(super) img_u_rect: GLint,
    pub(super) img_u_bg_color: GLint,
    pub(super) img_u_blur_backdrop: GLint,
}

impl SharedGlPrograms {
    /// Compile and link GLES 3.00 ES shaders.
    ///
    /// # Safety
    /// Caller must have a valid `EglContext` current on the calling thread.
    pub(super) unsafe fn compile() -> Result<Self, RenderError> {
        // SAFETY: Caller guarantees active GLES context.
        unsafe {
            let mut vao = 0_u32;
            gles::glGenVertexArrays(1, &mut vao);

            let crossfade_prog =
                match link_program(FULLSCREEN_VERTEX_SHADER, CROSSFADE_FRAGMENT_SHADER) {
                    Ok(prog) => prog,
                    Err(err) => {
                        gles::glDeleteVertexArrays(1, &vao);
                        return Err(err);
                    }
                };
            let image_prog = match link_program(FULLSCREEN_VERTEX_SHADER, IMAGE_FIT_FRAGMENT_SHADER)
            {
                Ok(prog) => prog,
                Err(err) => {
                    gles::glDeleteProgram(crossfade_prog);
                    gles::glDeleteVertexArrays(1, &vao);
                    return Err(err);
                }
            };

            let cf_u_prev = gles::glGetUniformLocation(crossfade_prog, c"u_prev".as_ptr());
            let cf_u_curr = gles::glGetUniformLocation(crossfade_prog, c"u_curr".as_ptr());
            let cf_u_mix = gles::glGetUniformLocation(crossfade_prog, c"u_mix".as_ptr());

            let img_u_image = gles::glGetUniformLocation(image_prog, c"u_image".as_ptr());
            let img_u_rect = gles::glGetUniformLocation(image_prog, c"u_rect".as_ptr());
            let img_u_bg_color = gles::glGetUniformLocation(image_prog, c"u_bg_color".as_ptr());
            let img_u_blur_backdrop =
                gles::glGetUniformLocation(image_prog, c"u_blur_backdrop".as_ptr());

            Ok(Self {
                vao,
                crossfade_prog,
                cf_u_prev,
                cf_u_curr,
                cf_u_mix,
                image_prog,
                img_u_image,
                img_u_rect,
                img_u_bg_color,
                img_u_blur_backdrop,
            })
        }
    }

    /// Delete all GL programs and the VAO owned by `self`.
    ///
    /// # Safety
    /// Caller must have the owning `EglContext` current on the calling thread.
    pub(super) unsafe fn destroy(&mut self) {
        // SAFETY: Caller guarantees active GLES context.
        unsafe {
            if self.crossfade_prog != 0 {
                gles::glDeleteProgram(self.crossfade_prog);
                self.crossfade_prog = 0;
            }
            if self.image_prog != 0 {
                gles::glDeleteProgram(self.image_prog);
                self.image_prog = 0;
            }
            if self.vao != 0 {
                gles::glDeleteVertexArrays(1, &self.vao);
                self.vao = 0;
            }
        }
    }
}

/// Compile a single GLSL ES shader stage.
///
/// # Safety
/// Caller must have a valid `EglContext` current on the calling thread.
unsafe fn compile_shader(stage_type: gles::GLenum, stage: &'static str, src: &str) -> Result<GLuint, RenderError> {
    let c_src = CString::new(src).map_err(|_| RenderError::ShaderCompile {
        stage,
        log: "shader source contained interior NUL".to_string(),
    })?;
    // SAFETY: Caller guarantees active GLES context.
    unsafe {
        let shader = gles::glCreateShader(stage_type);
        if shader == 0 {
            return Err(RenderError::ShaderCompile {
                stage,
                log: "glCreateShader returned 0".to_string(),
            });
        }
        let ptrs = [c_src.as_ptr()];
        gles::glShaderSource(shader, 1, ptrs.as_ptr(), ptr::null());
        gles::glCompileShader(shader);

        let mut ok = 0_i32;
        gles::glGetShaderiv(shader, gles::GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let mut log_len = 0_i32;
            gles::glGetShaderiv(shader, gles::GL_INFO_LOG_LENGTH, &mut log_len);
            let mut buf = vec![0_u8; log_len.clamp(1, 65_536) as usize];
            let mut written = 0_i32;
            gles::glGetShaderInfoLog(
                shader,
                buf.len() as GLsizei,
                &mut written,
                buf.as_mut_ptr().cast(),
            );
            buf.truncate(written.max(0) as usize);
            gles::glDeleteShader(shader);
            return Err(RenderError::ShaderCompile {
                stage,
                log: String::from_utf8_lossy(&buf).into_owned(),
            });
        }
        Ok(shader)
    }
}

/// Compile and link a GLSL ES program from vertex and fragment shader sources.
///
/// # Safety
/// Caller must have a valid `EglContext` current on the calling thread.
unsafe fn link_program(vs_src: &str, fs_src: &str) -> Result<GLuint, RenderError> {
    // SAFETY: Caller guarantees active GLES context.
    unsafe {
        let vs = compile_shader(gles::GL_VERTEX_SHADER, "vertex", vs_src)?;
        let fs = match compile_shader(gles::GL_FRAGMENT_SHADER, "fragment", fs_src) {
            Ok(fs) => fs,
            Err(err) => {
                gles::glDeleteShader(vs);
                return Err(err);
            }
        };

        let prog = gles::glCreateProgram();
        if prog == 0 {
            gles::glDeleteShader(vs);
            gles::glDeleteShader(fs);
            return Err(RenderError::ProgramLink {
                log: "glCreateProgram returned 0".to_string(),
            });
        }
        gles::glAttachShader(prog, vs);
        gles::glAttachShader(prog, fs);
        gles::glLinkProgram(prog);
        gles::glDeleteShader(vs);
        gles::glDeleteShader(fs);

        let mut ok = 0_i32;
        gles::glGetProgramiv(prog, gles::GL_LINK_STATUS, &mut ok);
        if ok == 0 {
            let mut log_len = 0_i32;
            gles::glGetProgramiv(prog, gles::GL_INFO_LOG_LENGTH, &mut log_len);
            let mut buf = vec![0_u8; log_len.clamp(1, 65_536) as usize];
            let mut written = 0_i32;
            gles::glGetProgramInfoLog(
                prog,
                buf.len() as GLsizei,
                &mut written,
                buf.as_mut_ptr().cast(),
            );
            buf.truncate(written.max(0) as usize);
            gles::glDeleteProgram(prog);
            return Err(RenderError::ProgramLink {
                log: String::from_utf8_lossy(&buf).into_owned(),
            });
        }
        Ok(prog)
    }
}


