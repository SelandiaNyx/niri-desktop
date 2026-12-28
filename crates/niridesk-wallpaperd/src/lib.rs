//! `niridesk-wallpaperd` — Zero-child-process native Wayland layer-shell + `libmpv` +
//! `EGL 1.5` / `GLES 3.2` GPU crossfade wallpaper daemon replacing `mpvpaper`.
//!
//! The renderer consumes the shared transport. Clients use `niridesk_ipc::wallpaper`
//! directly without depending on Wayland, the decoder or the daemon event loop.

pub mod color_sample;
pub mod crossfade;
pub mod daemon;
pub mod ffi;
pub mod fit;
pub mod image_decode;
pub use niridesk_ipc::wallpaper as ipc;
pub mod mpv_player;
pub mod renderer;

pub use crossfade::{
    CrossfadePhase, CrossfadeState, DEFAULT_CROSSFADE_MS, MAX_CROSSFADE_MS, ease_out_cubic,
    ease_out_cubic_f32,
};
pub use daemon::{DaemonConfig, DaemonError, HeadlessDaemonHarness, run_daemon};
pub use ffi::{RuntimeSymbolReport, probe_runtime_symbols};
pub use fit::{
    AUTO_FIT_ASPECT_THRESHOLD, DEFAULT_BG_HEX, DrawRect, FitDisplayOptions, LAYER_SHELL_NAMESPACE,
    MpvScaleProperties, WallpaperFitMode, WallpaperLayer, build_hwdec_fallback_chain,
    compute_draw_rect, mpv_scale_properties, parse_bg_hex_rgb, physical_size_from_scale_120,
    resolve_effective_fit_mode, sanitize_bg_hex,
};
pub use image_decode::{
    DecodedImage, IMAGE_EXTENSIONS, ImageDecodeError, MediaKind, VIDEO_EXTENSIONS,
    build_test_png_2x2, classify_media_path, decode_static_image,
};
pub use ipc::{
    DEFAULT_SOCKET_FILENAME, DaemonStatus, IpcError, IpcRequest, IpcResponse, LoadRequest,
    OutputStatus, SetFitModeRequest, WallpaperEvent, WallpaperdClient, WallpaperdSubscriber,
    default_socket_path, normalize_output_target, resolve_default_socket_path,
};
pub use mpv_player::{
    MpvError, MpvEvent, MpvInitConfig, MpvPlayer, init_mpv_numeric_locale,
    verify_headless_mpv_lifecycle,
};
pub use renderer::{EglState, OutputSurfaceRenderer, RenderError};
