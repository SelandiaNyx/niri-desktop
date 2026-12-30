//! Native `libwayland-egl` + `EGL 1.5` + `GLES 3.2` per-output GPU renderer facade.
//!
//! - `gl_programs`: GLSL 300 es shaders, `RenderError`, `egl_err`, and `SharedGlPrograms`.
//! - `egl_state`: `EglState` context initialization, `make_current`, and `Drop` cleanup.
//! - `render_target`: offscreen `RenderTarget` FBO lifecycle and `StaticTexture` metadata.
//! - `output_renderer`: `OutputSurfaceRenderer` crossfade, static fit, mpv & present passes.

mod egl_state;
mod gl_programs;
mod output_renderer;
mod render_target;

pub use egl_state::EglState;
pub use gl_programs::RenderError;
pub use output_renderer::OutputSurfaceRenderer;
pub(crate) use output_renderer::is_valid_rgba_image;
