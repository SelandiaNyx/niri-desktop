//! Native `libwayland-egl` + `EGL 1.5` + `GLES 3.2` per-output GPU renderer with
//! ping-pong FBO snapshot crossfade (`300ms` cubic ease-out, zero black flash) and
//! static image GPU rendering with exact fit modes.

use std::ffi::{CStr, CString, c_int, c_void};
use std::ptr;

use thiserror::Error;

use crate::ffi::egl::{self, EGLConfig, EGLContext, EGLDisplay, EGLSurface, EGLint};
use crate::ffi::gles::{self, GLint, GLsizei, GLuint};
use crate::fit::{FitDisplayOptions, compute_draw_rect};
use crate::image_decode::DecodedImage;
use crate::mpv_player::MpvPlayer;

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
}

fn egl_err(op: &'static str) -> RenderError {
    // SAFETY: `eglGetError` has no preconditions.
    let code = unsafe { egl::eglGetError() };
    RenderError::Egl { op, code }
}

/// Compiled GLES 3.2 shader programs shared across all output surfaces.
struct SharedGlPrograms {
    vao: GLuint,
    crossfade_prog: GLuint,
    cf_u_prev: GLint,
    cf_u_curr: GLint,
    cf_u_mix: GLint,
    image_prog: GLuint,
    img_u_image: GLint,
    img_u_rect: GLint,
    img_u_bg_color: GLint,
    img_u_blur_backdrop: GLint,
}

impl SharedGlPrograms {
    /// Compile and link GLES 3.00 ES shaders.
    ///
    /// # Safety
    /// Caller must have a valid `EglContext` current on the calling thread.
    unsafe fn compile() -> Result<Self, RenderError> {
        // SAFETY: Caller guarantees active GLES context.
        unsafe {
            let mut vao = 0_u32;
            gles::glGenVertexArrays(1, &mut vao);

            let crossfade_prog =
                link_program(FULLSCREEN_VERTEX_SHADER, CROSSFADE_FRAGMENT_SHADER)?;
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
    unsafe fn destroy(&mut self) {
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
        let ptrs = [c_src.as_ptr()];
        gles::glShaderSource(shader, 1, ptrs.as_ptr(), ptr::null());
        gles::glCompileShader(shader);

        let mut ok = 0_i32;
        gles::glGetShaderiv(shader, gles::GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let mut log_len = 0_i32;
            gles::glGetShaderiv(shader, gles::GL_INFO_LOG_LENGTH, &mut log_len);
            let mut buf = vec![0_u8; log_len.max(1) as usize];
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
            let mut buf = vec![0_u8; log_len.max(1) as usize];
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

/// Shared EGL 1.5 display & GLES 3.2 context bound to a Wayland `wl_display`.
pub struct EglState {
    display: EGLDisplay,
    config: EGLConfig,
    context: EGLContext,
    wl_display_ptr: *mut c_void,
    gles_dl_handle: *mut c_void,
    programs: Option<SharedGlPrograms>,
    egl_major: i32,
    egl_minor: i32,
}

impl EglState {
    /// Initialize EGL 1.5 on `wl_display_ptr` and create a GLES 3.2 context (graceful fallback to 3.0).
    ///
    /// # Safety
    /// `wl_display_ptr` must be a valid `*mut wl_display` that outlives this `EglState`.
    pub unsafe fn new_wayland(wl_display_ptr: *mut c_void) -> Result<Self, RenderError> {
        // SAFETY: Opening libGLESv2 lazily as fallback lookup handle for `mpv_opengl_init_params`.
        let gles_dl_handle = unsafe {
            let h = libc::dlopen(c"libGLESv2.so.2".as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            if h.is_null() {
                libc::dlopen(c"libGLESv2.so".as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL)
            } else {
                h
            }
        };

        // SAFETY: `wl_display_ptr` is valid per caller contract.
        let mut display = unsafe {
            egl::eglGetPlatformDisplay(egl::EGL_PLATFORM_WAYLAND_KHR, wl_display_ptr, ptr::null())
        };
        if display == egl::EGL_NO_DISPLAY {
            // SAFETY: Fallback to legacy `eglGetDisplay`.
            display = unsafe { egl::eglGetDisplay(wl_display_ptr) };
        }
        if display == egl::EGL_NO_DISPLAY {
            return Err(egl_err("eglGetPlatformDisplay"));
        }

        let mut egl_major: EGLint = 0;
        let mut egl_minor: EGLint = 0;
        // SAFETY: `display` is valid.
        if unsafe { egl::eglInitialize(display, &mut egl_major, &mut egl_minor) } == egl::EGL_FALSE
        {
            return Err(egl_err("eglInitialize"));
        }

        // SAFETY: Select OpenGL ES client API.
        if unsafe { egl::eglBindAPI(egl::EGL_OPENGL_ES_API) } == egl::EGL_FALSE {
            unsafe { egl::eglTerminate(display) };
            return Err(egl_err("eglBindAPI"));
        }

        let es3_attribs: [EGLint; 15] = [
            egl::EGL_SURFACE_TYPE,
            egl::EGL_WINDOW_BIT,
            egl::EGL_RENDERABLE_TYPE,
            egl::EGL_OPENGL_ES3_BIT,
            egl::EGL_RED_SIZE,
            8,
            egl::EGL_GREEN_SIZE,
            8,
            egl::EGL_BLUE_SIZE,
            8,
            egl::EGL_ALPHA_SIZE,
            8,
            egl::EGL_DEPTH_SIZE,
            0,
            egl::EGL_NONE,
        ];
        let es2_attribs: [EGLint; 15] = [
            egl::EGL_SURFACE_TYPE,
            egl::EGL_WINDOW_BIT,
            egl::EGL_RENDERABLE_TYPE,
            egl::EGL_OPENGL_ES2_BIT,
            egl::EGL_RED_SIZE,
            8,
            egl::EGL_GREEN_SIZE,
            8,
            egl::EGL_BLUE_SIZE,
            8,
            egl::EGL_ALPHA_SIZE,
            8,
            egl::EGL_DEPTH_SIZE,
            0,
            egl::EGL_NONE,
        ];

        let mut config: EGLConfig = ptr::null_mut();
        let mut num_config: EGLint = 0;
        // SAFETY: Choosing RGBA8 window-renderable EGLConfig.
        let chosen = unsafe {
            let ok3 = egl::eglChooseConfig(
                display,
                es3_attribs.as_ptr(),
                &mut config,
                1,
                &mut num_config,
            );
            if ok3 == egl::EGL_TRUE && num_config > 0 {
                true
            } else {
                egl::eglChooseConfig(
                    display,
                    es2_attribs.as_ptr(),
                    &mut config,
                    1,
                    &mut num_config,
                ) == egl::EGL_TRUE
                    && num_config > 0
            }
        };
        if !chosen || config.is_null() {
            // SAFETY: `display` was initialized by `eglInitialize` above and is not current.
            unsafe { egl::eglTerminate(display) };
            return Err(egl_err("eglChooseConfig"));
        }

        // Prefer OpenGL ES 3.2 (Intel Arc B580 / Mesa), gracefully falling back to ES 3.0.
        let ctx_32: [EGLint; 5] = [
            egl::EGL_CONTEXT_MAJOR_VERSION,
            3,
            egl::EGL_CONTEXT_MINOR_VERSION,
            2,
            egl::EGL_NONE,
        ];
        let ctx_30: [EGLint; 5] = [
            egl::EGL_CONTEXT_MAJOR_VERSION,
            3,
            egl::EGL_CONTEXT_MINOR_VERSION,
            0,
            egl::EGL_NONE,
        ];

        // SAFETY: Valid `display` and `config`.
        let mut context = unsafe {
            egl::eglCreateContext(display, config, egl::EGL_NO_CONTEXT, ctx_32.as_ptr())
        };
        if context == egl::EGL_NO_CONTEXT {
            context = unsafe {
                egl::eglCreateContext(display, config, egl::EGL_NO_CONTEXT, ctx_30.as_ptr())
            };
        }
        if context == egl::EGL_NO_CONTEXT {
            unsafe { egl::eglTerminate(display) };
            return Err(egl_err("eglCreateContext"));
        }

        tracing::info!("EGL {egl_major}.{egl_minor} + GLES 3.x context initialized on Wayland");

        Ok(Self {
            display,
            config,
            context,
            wl_display_ptr,
            gles_dl_handle,
            programs: None,
            egl_major,
            egl_minor,
        })
    }

    pub fn version(&self) -> (i32, i32) {
        (self.egl_major, self.egl_minor)
    }

    pub fn wl_display_ptr(&self) -> *mut c_void {
        self.wl_display_ptr
    }

    pub fn gles_dl_handle(&self) -> *mut c_void {
        self.gles_dl_handle
    }

    /// Make `surface` current with our shared EGLContext and lazily compile GLES shaders.
    ///
    /// # Safety
    /// `surface` must be a valid `EGLSurface` belonging to `self.display`.
    pub unsafe fn make_current(&mut self, surface: EGLSurface) -> Result<(), RenderError> {
        // SAFETY: `self.display`, `surface`, and `self.context` are valid handles.
        if unsafe { egl::eglMakeCurrent(self.display, surface, surface, self.context) }
            == egl::EGL_FALSE
        {
            return Err(egl_err("eglMakeCurrent"));
        }
        // Wayland frame callbacks drive compositor vsync; swap interval 0 prevents blocking.
        // SAFETY: Valid active context & display.
        unsafe {
            let _ = egl::eglSwapInterval(self.display, 0);
        }
        if self.programs.is_none() {
            // SAFETY: Context is now current.
            let progs = unsafe { SharedGlPrograms::compile()? };
            self.programs = Some(progs);
            // SAFETY: Context is current; logging GL renderer string once.
            unsafe {
                let rend = gles::glGetString(gles::GL_RENDERER);
                let ver = gles::glGetString(gles::GL_VERSION);
                if !rend.is_null() && !ver.is_null() {
                    tracing::info!(
                        "GLES renderer: {} ({})",
                        CStr::from_ptr(rend.cast()).to_string_lossy(),
                        CStr::from_ptr(ver.cast()).to_string_lossy()
                    );
                }
            }
        }
        Ok(())
    }

    /// Unbind current surface/context on this thread.
    pub fn release_current(&self) {
        // SAFETY: Valid display.
        unsafe {
            let _ = egl::eglMakeCurrent(
                self.display,
                egl::EGL_NO_SURFACE,
                egl::EGL_NO_SURFACE,
                egl::EGL_NO_CONTEXT,
            );
        }
    }

    /// Explicitly destroy GL shader programs ONLY if this EGL context is currently bound.
    pub fn destroy_programs_if_current(&mut self) {
        // SAFETY: `eglGetCurrentContext` is thread-local and always safe to call.
        let is_current = unsafe { egl::eglGetCurrentContext() == self.context };
        if is_current && let Some(mut progs) = self.programs.take() {
            // SAFETY: Verified `self.context` is current above.
            unsafe { progs.destroy() };
        } else {
            self.programs = None;
        }
    }
}

impl Drop for EglState {
    fn drop(&mut self) {
        self.release_current();
        if self.context != egl::EGL_NO_CONTEXT {
            // SAFETY: Destroying owned EGLContext.
            unsafe {
                let _ = egl::eglDestroyContext(self.display, self.context);
            }
            self.context = egl::EGL_NO_CONTEXT;
        }
        if self.display != egl::EGL_NO_DISPLAY {
            // SAFETY: Terminating owned EGLDisplay.
            unsafe {
                let _ = egl::eglTerminate(self.display);
            }
            self.display = egl::EGL_NO_DISPLAY;
        }
        if !self.gles_dl_handle.is_null() {
            // SAFETY: Closing owned dlopen handle.
            unsafe {
                let _ = libc::dlclose(self.gles_dl_handle);
            }
            self.gles_dl_handle = ptr::null_mut();
        }
    }
}

/// Offscreen GLES RGBA8 FBO + texture slot used for ping-pong GPU crossfade snapshots.
struct RenderTarget {
    fbo: GLuint,
    tex: GLuint,
    width: i32,
    height: i32,
}

impl RenderTarget {
    /// Create an offscreen RGBA8 framebuffer and backing texture.
    ///
    /// # Safety
    /// Caller must have a valid `EglContext` current on the calling thread.
    unsafe fn create(width: i32, height: i32) -> Result<Self, RenderError> {
        let w = width.max(1);
        let h = height.max(1);
        // SAFETY: Caller guarantees active GLES context.
        unsafe {
            let mut tex = 0_u32;
            gles::glGenTextures(1, &mut tex);
            gles::glBindTexture(gles::GL_TEXTURE_2D, tex);
            gles::glTexParameteri(gles::GL_TEXTURE_2D, gles::GL_TEXTURE_MIN_FILTER, gles::GL_LINEAR);
            gles::glTexParameteri(gles::GL_TEXTURE_2D, gles::GL_TEXTURE_MAG_FILTER, gles::GL_LINEAR);
            gles::glTexParameteri(
                gles::GL_TEXTURE_2D,
                gles::GL_TEXTURE_WRAP_S,
                gles::GL_CLAMP_TO_EDGE,
            );
            gles::glTexParameteri(
                gles::GL_TEXTURE_2D,
                gles::GL_TEXTURE_WRAP_T,
                gles::GL_CLAMP_TO_EDGE,
            );
            gles::glTexImage2D(
                gles::GL_TEXTURE_2D,
                0,
                gles::GL_RGBA8 as GLint,
                w,
                h,
                0,
                gles::GL_RGBA,
                gles::GL_UNSIGNED_BYTE,
                ptr::null(),
            );
            gles::glBindTexture(gles::GL_TEXTURE_2D, 0);

            let mut fbo = 0_u32;
            gles::glGenFramebuffers(1, &mut fbo);
            gles::glBindFramebuffer(gles::GL_FRAMEBUFFER, fbo);
            gles::glFramebufferTexture2D(
                gles::GL_FRAMEBUFFER,
                gles::GL_COLOR_ATTACHMENT0,
                gles::GL_TEXTURE_2D,
                tex,
                0,
            );
            let status = gles::glCheckFramebufferStatus(gles::GL_FRAMEBUFFER);
            gles::glBindFramebuffer(gles::GL_FRAMEBUFFER, 0);
            if status != gles::GL_FRAMEBUFFER_COMPLETE {
                gles::glDeleteFramebuffers(1, &fbo);
                gles::glDeleteTextures(1, &tex);
                return Err(RenderError::FramebufferIncomplete { status });
            }

            Ok(Self {
                fbo,
                tex,
                width: w,
                height: h,
            })
        }
    }

    /// Reallocate the backing texture if `(width, height)` changed.
    ///
    /// # Safety
    /// Caller must have the owning `EglContext` current on the calling thread.
    unsafe fn ensure_size(&mut self, width: i32, height: i32) -> Result<(), RenderError> {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h {
            return Ok(());
        }
        // SAFETY: Caller guarantees active GLES context.
        unsafe {
            gles::glBindTexture(gles::GL_TEXTURE_2D, self.tex);
            gles::glTexImage2D(
                gles::GL_TEXTURE_2D,
                0,
                gles::GL_RGBA8 as GLint,
                w,
                h,
                0,
                gles::GL_RGBA,
                gles::GL_UNSIGNED_BYTE,
                ptr::null(),
            );
            gles::glBindTexture(gles::GL_TEXTURE_2D, 0);
        }
        self.width = w;
        self.height = h;
        Ok(())
    }

    /// Delete the offscreen FBO and backing texture owned by `self`.
    ///
    /// # Safety
    /// Caller must have the owning `EglContext` current on the calling thread.
    unsafe fn destroy(&mut self) {
        // SAFETY: Caller guarantees active GLES context.
        unsafe {
            if self.fbo != 0 {
                gles::glDeleteFramebuffers(1, &self.fbo);
                self.fbo = 0;
            }
            if self.tex != 0 {
                gles::glDeleteTextures(1, &self.tex);
                self.tex = 0;
            }
        }
    }
}

struct StaticTexture {
    tex: GLuint,
    width: u32,
    height: u32,
}

/// Per-output Wayland EGL surface + ping-pong FBO crossfade compositor.
pub struct OutputSurfaceRenderer {
    wl_egl_window: *mut egl::wl_egl_window,
    egl_surface: EGLSurface,
    width: i32,
    height: i32,
    prev_target: Option<RenderTarget>,
    curr_target: Option<RenderTarget>,
    has_prev_frame: bool,
    has_curr_frame: bool,
    static_texture: Option<StaticTexture>,
}

impl OutputSurfaceRenderer {
    /// Create a `wl_egl_window` and `EGLSurface` for `wl_surface_ptr` at physical pixel size `(width, height)`.
    ///
    /// # Safety
    /// `wl_surface_ptr` must be a valid `*mut wl_surface` alive for the lifetime of this renderer.
    pub unsafe fn new(
        egl: &mut EglState,
        wl_surface_ptr: *mut c_void,
        width: i32,
        height: i32,
    ) -> Result<Self, RenderError> {
        let w = width.max(1);
        let h = height.max(1);
        // SAFETY: `wl_surface_ptr` is valid per caller contract.
        let wl_egl_window = unsafe { egl::wl_egl_window_create(wl_surface_ptr, w, h) };
        if wl_egl_window.is_null() {
            return Err(RenderError::WaylandEglWindow { width: w, height: h });
        }

        // SAFETY: Create EGL window surface backed by `wl_egl_window`.
        let mut egl_surface = unsafe {
            egl::eglCreatePlatformWindowSurface(
                egl.display,
                egl.config,
                wl_egl_window.cast::<c_void>(),
                ptr::null(),
            )
        };
        if egl_surface == egl::EGL_NO_SURFACE {
            egl_surface = unsafe {
                egl::eglCreateWindowSurface(
                    egl.display,
                    egl.config,
                    wl_egl_window.cast::<c_void>(),
                    ptr::null(),
                )
            };
        }
        if egl_surface == egl::EGL_NO_SURFACE {
            // SAFETY: `wl_egl_window` was created above and no EGLSurface references it.
            unsafe { egl::wl_egl_window_destroy(wl_egl_window) };
            return Err(egl_err("eglCreatePlatformWindowSurface"));
        }

        // SAFETY: `egl_surface` was just created on `egl.display`.
        unsafe { egl.make_current(egl_surface)? };

        // SAFETY: EGL context is now current. Allocate only `curr_target` initially; `prev_target`
        // is allocated lazily only during an active crossfade and released immediately afterwards
        // (saving a full 4K 32 MiB offscreen FBO in steady state).
        let curr_target = unsafe { Some(RenderTarget::create(w, h)?) };

        Ok(Self {
            wl_egl_window,
            egl_surface,
            width: w,
            height: h,
            prev_target: None,
            curr_target,
            has_prev_frame: false,
            has_curr_frame: false,
            static_texture: None,
        })
    }

    pub fn egl_surface(&self) -> EGLSurface {
        self.egl_surface
    }

    pub fn physical_size(&self) -> (i32, i32) {
        (self.width, self.height)
    }

    pub fn has_curr_frame(&self) -> bool {
        self.has_curr_frame
    }

    pub fn has_prev_frame(&self) -> bool {
        self.has_prev_frame
    }

    pub fn has_prev_target(&self) -> bool {
        self.prev_target.is_some()
    }

    /// Release the offscreen `prev_target` FBO once crossfade completes so steady-state static
    /// or video playback does not retain an unused full-resolution GPU framebuffer.
    pub fn release_previous_target(&mut self, egl: &mut EglState) {
        self.has_prev_frame = false;
        if let Some(mut prev) = self.prev_target.take()
            && self.egl_surface != egl::EGL_NO_SURFACE
            // SAFETY: `self.egl_surface` is a valid live `EGLSurface` owned by `self`.
            && unsafe { egl.make_current(self.egl_surface) }.is_ok()
        {
            // SAFETY: Context is current; destroying owned offscreen FBO + texture.
            unsafe { prev.destroy() };
        }
    }

    /// Resize the Wayland EGL window and offscreen FBO targets when logical size or fractional scale changes.
    pub fn resize(&mut self, egl: &mut EglState, width: i32, height: i32) -> Result<(), RenderError> {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h {
            return Ok(());
        }
        self.width = w;
        self.height = h;
        // SAFETY: `self.wl_egl_window` is valid and owned.
        unsafe {
            egl::wl_egl_window_resize(self.wl_egl_window, w, h, 0, 0);
        }
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };
        // SAFETY: EGL context is current.
        unsafe {
            if let Some(ref mut curr) = self.curr_target {
                curr.ensure_size(w, h)?;
            }
            if !self.has_prev_frame
                && let Some(ref mut prev) = self.prev_target
            {
                prev.ensure_size(w, h)?;
            }
        }
        Ok(())
    }

    /// Promote the currently displayed frame (`curr_target`) into `prev_target` via zero-copy
    /// ping-pong FBO swap before loading incoming media, guaranteeing zero black flash.
    pub fn snapshot_current_to_previous(&mut self, egl: &mut EglState) -> Result<bool, RenderError> {
        if !self.has_curr_frame {
            return Ok(false);
        }
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };

        let recycled_curr = match self.prev_target.take() {
            Some(mut prev) => {
                // SAFETY: EGL context is current.
                unsafe { prev.ensure_size(self.width, self.height)? };
                prev
            }
            None => {
                // SAFETY: EGL context is current.
                unsafe { RenderTarget::create(self.width, self.height)? }
            }
        };
        let old_curr = self.curr_target.replace(recycled_curr);
        self.prev_target = old_curr;
        self.has_prev_frame = self.prev_target.is_some();
        self.has_curr_frame = false;
        Ok(self.has_prev_frame)
    }

    /// Restore `prev_target` back to `curr_target` if an incoming media transition fails.
    pub fn rollback_snapshot_on_error(&mut self) {
        if self.has_prev_frame && !self.has_curr_frame {
            std::mem::swap(&mut self.prev_target, &mut self.curr_target);
            self.has_curr_frame = true;
            self.has_prev_frame = false;
        }
    }

    /// Clear any cached static image GPU texture (e.g., when switching to live video).
    pub fn clear_static_texture(&mut self, egl: &mut EglState) {
        if let Some(st) = self.static_texture.take()
            // SAFETY: `self.egl_surface` is a valid live `EGLSurface` owned by `self`.
            && unsafe { egl.make_current(self.egl_surface) }.is_ok()
        {
            // SAFETY: Context is current; deleting owned texture.
            unsafe { gles::glDeleteTextures(1, &st.tex) };
        }
    }

    /// Upload a CPU-decoded static `RGBA8` image into a GPU texture.
    pub fn upload_static_image(
        &mut self,
        egl: &mut EglState,
        image: &DecodedImage,
    ) -> Result<(), RenderError> {
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };
        if let Some(old) = self.static_texture.take() {
            // SAFETY: Context is current.
            unsafe { gles::glDeleteTextures(1, &old.tex) };
        }
        // SAFETY: Context is current and `image.rgba` holds `width * height * 4` bytes.
        let tex = unsafe {
            let mut tex = 0_u32;
            gles::glGenTextures(1, &mut tex);
            gles::glBindTexture(gles::GL_TEXTURE_2D, tex);
            gles::glPixelStorei(gles::GL_UNPACK_ALIGNMENT, 1);
            gles::glTexParameteri(
                gles::GL_TEXTURE_2D,
                gles::GL_TEXTURE_MIN_FILTER,
                gles::GL_LINEAR,
            );
            gles::glTexParameteri(
                gles::GL_TEXTURE_2D,
                gles::GL_TEXTURE_MAG_FILTER,
                gles::GL_LINEAR,
            );
            gles::glTexParameteri(
                gles::GL_TEXTURE_2D,
                gles::GL_TEXTURE_WRAP_S,
                gles::GL_CLAMP_TO_EDGE,
            );
            gles::glTexParameteri(
                gles::GL_TEXTURE_2D,
                gles::GL_TEXTURE_WRAP_T,
                gles::GL_CLAMP_TO_EDGE,
            );
            gles::glTexImage2D(
                gles::GL_TEXTURE_2D,
                0,
                gles::GL_RGBA8 as GLint,
                image.width as GLsizei,
                image.height as GLsizei,
                0,
                gles::GL_RGBA,
                gles::GL_UNSIGNED_BYTE,
                image.rgba.as_ptr().cast::<c_void>(),
            );
            gles::glBindTexture(gles::GL_TEXTURE_2D, 0);
            tex
        };
        self.static_texture = Some(StaticTexture {
            tex,
            width: image.width,
            height: image.height,
        });
        Ok(())
    }

    /// Render the currently uploaded static image texture into `curr_target` applying exact fit math.
    pub fn render_static_into_curr(
        &mut self,
        egl: &mut EglState,
        display: &FitDisplayOptions,
    ) -> Result<bool, RenderError> {
        let Some(ref st) = self.static_texture else {
            return Ok(false);
        };
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };
        let Some(ref mut curr) = self.curr_target else {
            return Ok(false);
        };
        // SAFETY: EGL context is current.
        unsafe { curr.ensure_size(self.width, self.height)? };
        let Some(ref progs) = egl.programs else {
            return Ok(false);
        };

        let rect = compute_draw_rect(
            f64::from(self.width),
            f64::from(self.height),
            f64::from(st.width),
            f64::from(st.height),
            display,
        );
        let uv_rect = rect.to_uv_rect(f64::from(self.width), f64::from(self.height));
        let (bg_r, bg_g, bg_b) = display.bg_rgb_f32();
        let blur = if display.blur_backdrop { 1.0_f32 } else { 0.0_f32 };

        // SAFETY: Context is current; FBO, program, VAO, and texture are valid.
        unsafe {
            gles::glBindFramebuffer(gles::GL_FRAMEBUFFER, curr.fbo);
            gles::glViewport(0, 0, self.width, self.height);
            gles::glDisable(gles::GL_BLEND);
            gles::glDisable(gles::GL_SCISSOR_TEST);
            gles::glDisable(gles::GL_DEPTH_TEST);
            gles::glDisable(gles::GL_STENCIL_TEST);

            gles::glUseProgram(progs.image_prog);
            gles::glActiveTexture(gles::GL_TEXTURE0);
            gles::glBindTexture(gles::GL_TEXTURE_2D, st.tex);
            gles::glUniform1i(progs.img_u_image, 0);
            gles::glUniform4f(
                progs.img_u_rect,
                uv_rect[0],
                uv_rect[1],
                uv_rect[2],
                uv_rect[3],
            );
            gles::glUniform3f(progs.img_u_bg_color, bg_r, bg_g, bg_b);
            gles::glUniform1f(progs.img_u_blur_backdrop, blur);

            gles::glBindVertexArray(progs.vao);
            gles::glDrawArrays(gles::GL_TRIANGLE_STRIP, 0, 4);
            gles::glBindVertexArray(0);
            gles::glBindTexture(gles::GL_TEXTURE_2D, 0);
            gles::glBindFramebuffer(gles::GL_FRAMEBUFFER, 0);
        }

        self.has_curr_frame = true;
        Ok(true)
    }

    /// Render the latest `libmpv` video frame into `curr_target` FBO.
    pub fn render_mpv_into_curr(
        &mut self,
        egl: &mut EglState,
        mpv: &mut MpvPlayer,
        force_redraw: bool,
    ) -> Result<bool, RenderError> {
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };
        let Some(ref mut curr) = self.curr_target else {
            return Ok(false);
        };
        // SAFETY: Context is current.
        unsafe { curr.ensure_size(self.width, self.height)? };
        let fbo_id = curr.fbo as c_int;
        // SAFETY: Context is current and `fbo_id` is complete with exact `(self.width, self.height)`.
        let rendered = unsafe { mpv.render_to_fbo(fbo_id, self.width, self.height, force_redraw) }
            .unwrap_or(false);
        if rendered {
            self.has_curr_frame = true;
        }
        Ok(rendered)
    }

    /// One-shot hardware-downsampled RGBA8 readback (`dst_w × dst_h`, e.g. `64×36 = 9.2 KiB`) from
    /// `curr_target` via `glBlitFramebuffer` + `glReadPixels`, immediately destroying the tiny
    /// scratch FBO so steady-state VRAM footprint remains `0 B`.
    pub fn sample_curr_target_rgba(
        &mut self,
        egl: &mut EglState,
        dst_w: i32,
        dst_h: i32,
    ) -> Option<Vec<u8>> {
        if !self.has_curr_frame || dst_w <= 0 || dst_h <= 0 {
            return None;
        }
        let curr_fbo = self.curr_target.as_ref()?.fbo;
        // SAFETY: `self.egl_surface` is a valid live EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface) }.ok()?;

        // SAFETY: EGL context is current; allocate tiny temporary FBO, blit `curr_target` with
        // vertical flip to match top-left image origin, read RGBA8, then destroy temporary FBO.
        unsafe {
            let mut scratch = RenderTarget::create(dst_w, dst_h).ok()?;
            gles::glBindFramebuffer(gles::GL_READ_FRAMEBUFFER, curr_fbo);
            gles::glBindFramebuffer(gles::GL_DRAW_FRAMEBUFFER, scratch.fbo);
            gles::glBlitFramebuffer(
                0,
                self.height,
                self.width,
                0,
                0,
                0,
                dst_w,
                dst_h,
                gles::GL_COLOR_BUFFER_BIT,
                gles::GL_LINEAR as gles::GLenum,
            );
            gles::glBindFramebuffer(gles::GL_READ_FRAMEBUFFER, scratch.fbo);
            gles::glPixelStorei(gles::GL_PACK_ALIGNMENT, 1);
            let mut buf = vec![0_u8; (dst_w as usize) * (dst_h as usize) * 4];
            gles::glReadPixels(
                0,
                0,
                dst_w,
                dst_h,
                gles::GL_RGBA,
                gles::GL_UNSIGNED_BYTE,
                buf.as_mut_ptr().cast::<c_void>(),
            );
            gles::glBindFramebuffer(gles::GL_FRAMEBUFFER, 0);
            scratch.destroy();
            Some(buf)
        }
    }

    /// Composite `prev_target` and `curr_target` with cubic ease-out `mix` (`0.0..=1.0`) onto the
    /// default Wayland EGL framebuffer and present via `eglSwapBuffers`.
    pub fn present(
        &mut self,
        egl: &mut EglState,
        mix: f32,
        bg_rgb: (f32, f32, f32),
        mpv_for_swap_report: Option<&MpvPlayer>,
    ) -> Result<(), RenderError> {
        // SAFETY: `self.egl_surface` is a valid EGLSurface owned by `self`.
        unsafe { egl.make_current(self.egl_surface)? };

        // SAFETY: Context is current.
        unsafe {
            gles::glBindFramebuffer(gles::GL_FRAMEBUFFER, 0);
            gles::glViewport(0, 0, self.width, self.height);
            gles::glDisable(gles::GL_BLEND);
            gles::glDisable(gles::GL_SCISSOR_TEST);
            gles::glDisable(gles::GL_DEPTH_TEST);
            gles::glDisable(gles::GL_STENCIL_TEST);

            let prev_tex = self.prev_target.as_ref().map(|t| t.tex).unwrap_or(0);
            let curr_tex = self.curr_target.as_ref().map(|t| t.tex).unwrap_or(0);

            if let Some(ref progs) = egl.programs
                && (self.has_curr_frame || self.has_prev_frame)
            {
                let (tex_a, tex_b, effective_mix) = match (self.has_prev_frame, self.has_curr_frame)
                {
                    (true, true) => (prev_tex, curr_tex, mix.clamp(0.0, 1.0)),
                    (true, false) => (prev_tex, prev_tex, 0.0_f32),
                    (false, true) => (curr_tex, curr_tex, 1.0_f32),
                    (false, false) => unreachable!(),
                };

                gles::glUseProgram(progs.crossfade_prog);
                gles::glActiveTexture(gles::GL_TEXTURE0);
                gles::glBindTexture(gles::GL_TEXTURE_2D, tex_a);
                gles::glUniform1i(progs.cf_u_prev, 0);

                gles::glActiveTexture(gles::GL_TEXTURE1);
                gles::glBindTexture(gles::GL_TEXTURE_2D, tex_b);
                gles::glUniform1i(progs.cf_u_curr, 1);

                gles::glUniform1f(progs.cf_u_mix, effective_mix);

                gles::glBindVertexArray(progs.vao);
                gles::glDrawArrays(gles::GL_TRIANGLE_STRIP, 0, 4);
                gles::glBindVertexArray(0);
                gles::glActiveTexture(gles::GL_TEXTURE1);
                gles::glBindTexture(gles::GL_TEXTURE_2D, 0);
                gles::glActiveTexture(gles::GL_TEXTURE0);
                gles::glBindTexture(gles::GL_TEXTURE_2D, 0);
            } else {
                gles::glClearColor(bg_rgb.0, bg_rgb.1, bg_rgb.2, 1.0);
                gles::glClear(gles::GL_COLOR_BUFFER_BIT);
            }

            if egl::eglSwapBuffers(egl.display, self.egl_surface) == egl::EGL_FALSE {
                return Err(egl_err("eglSwapBuffers"));
            }
            if let Some(mpv) = mpv_for_swap_report {
                mpv.report_swap();
            }
        }
        Ok(())
    }

    /// Release all GL, EGLSurface, and `wl_egl_window` resources cleanly in exact teardown order.
    pub fn destroy(&mut self, egl: &mut EglState) {
        if self.egl_surface != egl::EGL_NO_SURFACE {
            // SAFETY: `self.egl_surface` is valid until `eglDestroySurface` below.
            if unsafe { egl.make_current(self.egl_surface) }.is_ok() {
                // SAFETY: Context is current; deleting owned FBOs and textures.
                unsafe {
                    if let Some(ref mut prev) = self.prev_target {
                        prev.destroy();
                    }
                    if let Some(ref mut curr) = self.curr_target {
                        curr.destroy();
                    }
                    if let Some(st) = self.static_texture.take() {
                        gles::glDeleteTextures(1, &st.tex);
                    }
                }
            }
            self.prev_target = None;
            self.curr_target = None;
            egl.release_current();
            // SAFETY: Destroying owned EGLSurface after releasing current.
            unsafe {
                let _ = egl::eglDestroySurface(egl.display, self.egl_surface);
            }
            self.egl_surface = egl::EGL_NO_SURFACE;
        }

        if !self.wl_egl_window.is_null() {
            // SAFETY: Destroying owned `wl_egl_window` after `eglDestroySurface`.
            unsafe {
                egl::wl_egl_window_destroy(self.wl_egl_window);
            }
            self.wl_egl_window = ptr::null_mut();
        }
    }
}
