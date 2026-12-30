//! Live Wayland `zwlr_screencopy_manager_v1` client with bounded `poll()` deadlines,
//! automatic `zxdg_output_v1` logical geometry discovery, and zero-helper frame capture.
//!
//! - **Owns**: `ScreencopyClient` and its `Drop` cleanup.
//! - **Does NOT own**: SHM allocation/protocol dispatch (`shm_and_dispatch`) or pixel math
//!   (`pixel_ops`).

use std::io;
use std::os::fd::AsRawFd;
use std::time::Instant;

use wayland_client::{Connection, EventQueue, Proxy};

use super::pixel_ops::{
    apply_output_transform_rgba, convert_shm_to_rgba, validate_shm_buffer_dims,
};
use super::shm_and_dispatch::{ActiveFrameState, OutputRecord, ScreencopyState, ShmBufferMem};
use super::types::{
    CaptureRegion, CapturedFrame, OutputInfo, OutputTransform, SCREENCOPY_FRAME_TIMEOUT,
    ScreencopyError,
};
use crate::wlr::zwlr_screencopy_v1::zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1;

/// Pure-Rust Wayland `zwlr_screencopy_manager_v1` client with automatic `zxdg_output_v1`
/// logical geometry discovery and `memfd_create` + `wl_shm` zero-copy buffer reading.
pub struct ScreencopyClient {
    conn: Connection,
    event_queue: EventQueue<ScreencopyState>,
    state: ScreencopyState,
}

impl ScreencopyClient {
    /// Connect to `$WAYLAND_DISPLAY` and bind `wl_shm`, `zwlr_screencopy_manager_v1`,
    /// `zxdg_output_manager_v1` (when present), and all active `wl_output` globals.
    pub fn connect() -> Result<Self, ScreencopyError> {
        let conn = Connection::connect_to_env()?;
        Self::from_connection(conn)
    }

    /// Initialize over an existing Wayland [`Connection`].
    pub fn from_connection(conn: Connection) -> Result<Self, ScreencopyError> {
        let mut event_queue = conn.new_event_queue();
        let qh = event_queue.handle();
        let mut state = ScreencopyState::new();

        let _registry = conn.display().get_registry(&qh, ());
        event_queue.roundtrip(&mut state)?;

        if state.shm.is_none() {
            return Err(ScreencopyError::MissingGlobal("wl_shm"));
        }
        if state.screencopy_manager.is_none() {
            return Err(ScreencopyError::MissingGlobal("zwlr_screencopy_manager_v1"));
        }

        // Attach zxdg_output_v1 to every discovered wl_output to obtain exact fractional logical geometry.
        if let Some(ref xdg_mgr) = state.xdg_output_manager {
            for (&global_name, rec) in &mut state.outputs {
                let xdg_out = xdg_mgr.get_xdg_output(&rec.wl_output, &qh, global_name);
                rec.xdg_output = Some(xdg_out);
            }
        }
        event_queue.roundtrip(&mut state)?;

        if state.outputs.is_empty() {
            return Err(ScreencopyError::NoOutputs);
        }

        Ok(Self {
            conn,
            event_queue,
            state,
        })
    }

    /// Return metadata for all discovered Wayland outputs.
    pub fn outputs(&self) -> Vec<OutputInfo> {
        self.state.outputs.values().map(OutputRecord::to_info).collect()
    }

    /// Resolve an output by connector name (e.g., `"HDMI-A-1"`), or deterministically pick the
    /// primary output (closest to logical origin `(0, 0)`, then lexicographical name) when `None`.
    fn resolve_output_key(&self, output_name: Option<&str>) -> Result<u32, ScreencopyError> {
        if let Some(target) = output_name {
            for (&key, rec) in &self.state.outputs {
                if rec.name.as_deref() == Some(target) {
                    return Ok(key);
                }
            }
            return Err(ScreencopyError::OutputNotFound(target.to_string()));
        }
        self.state
            .outputs
            .iter()
            .min_by_key(|(key, rec)| {
                let info = rec.to_info();
                (
                    info.logical_x != 0 || info.logical_y != 0,
                    info.logical_x.unsigned_abs().saturating_add(info.logical_y.unsigned_abs()),
                    info.name,
                    **key,
                )
            })
            .map(|(&key, _)| key)
            .ok_or(ScreencopyError::NoOutputs)
    }

    fn dispatch_step_with_deadline(&mut self, deadline: Instant) -> Result<(), ScreencopyError> {
        dispatch_until(&self.conn, &mut self.event_queue, &mut self.state, deadline)
    }

    /// Capture an entire Wayland output (by connector name, or the primary output if `None`).
    pub fn capture_output(
        &mut self,
        output_name: Option<&str>,
        overlay_cursor: bool,
    ) -> Result<CapturedFrame, ScreencopyError> {
        let key = self.resolve_output_key(output_name)?;
        let info = self.state.outputs[&key].to_info();
        let wl_out = self.state.outputs[&key].wl_output.clone();
        let manager = self
            .state
            .screencopy_manager
            .clone()
            .ok_or(ScreencopyError::MissingGlobal("zwlr_screencopy_manager_v1"))?;
        let qh = self.event_queue.handle();

        self.state.frame = ActiveFrameState::default();
        self.state.active_capture_output_global = Some(key);
        let frame = manager.capture_output(i32::from(overlay_cursor), &wl_out, &qh, ());
        let res = self.finish_frame_capture(frame, &info, info.logical_region());
        self.state.active_capture_output_global = None;
        res
    }

    /// Capture a logical sub-region on a specific Wayland output (or the first output intersecting `region`).
    ///
    /// `region` is in global compositor logical coordinates; it is translated into output-local
    /// logical coordinates and clipped to the output's extents automatically.
    pub fn capture_output_region(
        &mut self,
        output_name: Option<&str>,
        region: CaptureRegion,
        overlay_cursor: bool,
    ) -> Result<CapturedFrame, ScreencopyError> {
        let key = if let Some(name) = output_name {
            self.resolve_output_key(Some(name))?
        } else {
            self.state
                .outputs
                .iter()
                .find(|(_, rec)| rec.to_info().logical_region().intersect(region).is_some())
                .map(|(&k, _)| k)
                .ok_or_else(|| {
                    ScreencopyError::InvalidGeometry(format!(
                        "region ({},{} {}x{}) does not intersect any output",
                        region.x, region.y, region.width, region.height
                    ))
                })?
        };
        let info = self.state.outputs[&key].to_info();
        let clipped = info.logical_region().intersect(region).ok_or_else(|| {
            ScreencopyError::InvalidGeometry(format!(
                "region ({},{} {}x{}) outside output '{}'",
                region.x, region.y, region.width, region.height, info.name
            ))
        })?;

        let local_x = clipped.x.checked_sub(info.logical_x).ok_or_else(|| {
            ScreencopyError::InvalidGeometry("region local_x overflows i32".into())
        })?;
        let local_y = clipped.y.checked_sub(info.logical_y).ok_or_else(|| {
            ScreencopyError::InvalidGeometry("region local_y overflows i32".into())
        })?;
        let local_w = i32::try_from(clipped.width)
            .map_err(|_| ScreencopyError::InvalidGeometry("region width exceeds i32".into()))?;
        let local_h = i32::try_from(clipped.height)
            .map_err(|_| ScreencopyError::InvalidGeometry("region height exceeds i32".into()))?;

        let wl_out = self.state.outputs[&key].wl_output.clone();
        let manager = self
            .state
            .screencopy_manager
            .clone()
            .ok_or(ScreencopyError::MissingGlobal("zwlr_screencopy_manager_v1"))?;
        let qh = self.event_queue.handle();

        self.state.frame = ActiveFrameState::default();
        self.state.active_capture_output_global = Some(key);
        let frame = manager.capture_output_region(
            i32::from(overlay_cursor),
            &wl_out,
            local_x,
            local_y,
            local_w,
            local_h,
            &qh,
            (),
        );
        let res = self.finish_frame_capture(frame, &info, clipped);
        self.state.active_capture_output_global = None;
        res
    }

    /// Capture every connected Wayland output in sequence.
    pub fn capture_all_outputs(
        &mut self,
        overlay_cursor: bool,
    ) -> Result<Vec<CapturedFrame>, ScreencopyError> {
        let names: Vec<String> = self.outputs().into_iter().map(|o| o.name).collect();
        let mut frames = Vec::with_capacity(names.len());
        for name in names {
            frames.push(self.capture_output(Some(&name), overlay_cursor)?);
        }
        Ok(frames)
    }

    fn finish_frame_capture(
        &mut self,
        frame: ZwlrScreencopyFrameV1,
        output: &OutputInfo,
        logical_bounds: CaptureRegion,
    ) -> Result<CapturedFrame, ScreencopyError> {
        // Wait for buffer parameters (`buffer_done` on v3+, or first `buffer` event on v1/v2)
        // with a strict wall-clock deadline so a stalled compositor or unplugged output never hangs.
        let deadline = Instant::now() + SCREENCOPY_FRAME_TIMEOUT;
        let needs_buffer_done = self.state.screencopy_version >= 3;
        while !self.state.frame.failed {
            let ready_to_copy = if needs_buffer_done {
                self.state.frame.buffer_done
            } else {
                self.state.frame.best_offer.is_some()
            };
            if ready_to_copy {
                break;
            }
            if let Err(err) = self.dispatch_step_with_deadline(deadline) {
                frame.destroy();
                let _ = self.conn.flush();
                return Err(err);
            }
        }

        if self.state.frame.failed {
            frame.destroy();
            let _ = self.conn.flush();
            return Err(ScreencopyError::FrameFailed);
        }

        let Some(offer) = self.state.frame.best_offer else {
            frame.destroy();
            let _ = self.conn.flush();
            return Err(ScreencopyError::NoSupportedFormat);
        };

        let (_, _, _, byte_size) =
            match validate_shm_buffer_dims(offer.width, offer.height, offer.stride) {
                Ok(layout) => layout,
                Err(err) => {
                    frame.destroy();
                    let _ = self.conn.flush();
                    return Err(err);
                }
            };
        let (Ok(pool_size_i32), Ok(width_i32), Ok(height_i32), Ok(stride_i32)) = (
            i32::try_from(byte_size),
            i32::try_from(offer.width),
            i32::try_from(offer.height),
            i32::try_from(offer.stride),
        ) else {
            frame.destroy();
            let _ = self.conn.flush();
            return Err(ScreencopyError::InvalidGeometry(
                "shm buffer parameters exceed i32".into(),
            ));
        };
        let shm_mem = match ShmBufferMem::allocate(c"niridesk-screencopy", byte_size) {
            Ok(mem) => mem,
            Err(err) => {
                frame.destroy();
                let _ = self.conn.flush();
                return Err(ScreencopyError::Io(err));
            }
        };

        let shm = match self.state.shm.clone() {
            Some(s) => s,
            None => {
                frame.destroy();
                let _ = self.conn.flush();
                return Err(ScreencopyError::MissingGlobal("wl_shm"));
            }
        };
        let qh = self.event_queue.handle();

        let pool = shm.create_pool(shm_mem.as_fd(), pool_size_i32, &qh, ());
        let buffer = pool.create_buffer(
            0,
            width_i32,
            height_i32,
            stride_i32,
            offer.format.to_wl_shm(),
            &qh,
            (),
        );
        frame.copy(&buffer);
        if let Err(err) = self.conn.flush() {
            frame.destroy();
            buffer.destroy();
            pool.destroy();
            return Err(ScreencopyError::Backend(err));
        }

        while !self.state.frame.ready && !self.state.frame.failed {
            if let Err(err) = self.dispatch_step_with_deadline(deadline) {
                frame.destroy();
                buffer.destroy();
                pool.destroy();
                let _ = self.conn.flush();
                return Err(err);
            }
        }

        let failed = self.state.frame.failed;
        let y_invert = self.state.frame.y_invert;

        frame.destroy();
        buffer.destroy();
        pool.destroy();
        let _ = self.conn.flush();

        if failed {
            return Err(ScreencopyError::FrameFailed);
        }

        let raw_rgba = convert_shm_to_rgba(
            shm_mem.as_slice(),
            offer.width,
            offer.height,
            offer.stride,
            offer.format,
            y_invert,
        )?;

        // Normalize rotated/flipped raw buffers only if compositor returned pre-transform axes.
        // For square 90°/270° buffers (`width == height`), orientation cannot be inferred from
        // aspect ratio alone so we trust the compositor's pre-transformed layout.
        let is_square = offer.width == offer.height && logical_bounds.width == logical_bounds.height;
        let needs_transform = output.transform != OutputTransform::Normal
            && (!output.transform.swaps_dimensions()
                || (!is_square
                    && (offer.width > offer.height) != (logical_bounds.width > logical_bounds.height)));

        let (rgba, width, height) = if needs_transform {
            apply_output_transform_rgba(&raw_rgba, offer.width, offer.height, output.transform)?
        } else {
            (raw_rgba, offer.width, offer.height)
        };

        let effective_scale = if logical_bounds.width > 0 {
            f64::from(width) / f64::from(logical_bounds.width)
        } else {
            output.scale
        };

        Ok(CapturedFrame {
            width,
            height,
            rgba,
            logical_x: logical_bounds.x,
            logical_y: logical_bounds.y,
            logical_width: logical_bounds.width,
            logical_height: logical_bounds.height,
            scale: effective_scale,
            output_name: Some(output.name.clone()),
            source_format: offer.format,
            y_inverted: y_invert,
            transform: output.transform,
        })
    }
}

/// Shared by output capture and isolated toplevel capture. The deadline
/// includes every poll and unrelated event, including registry setup.
pub(super) fn dispatch_until<State>(
    conn: &Connection,
    event_queue: &mut EventQueue<State>,
    state: &mut State,
    deadline: Instant,
) -> Result<(), ScreencopyError> {
    let now = Instant::now();
    if now >= deadline {
        return Err(ScreencopyError::Io(io::Error::new(
            io::ErrorKind::TimedOut,
            "timed out waiting for Wayland screencopy frame event",
        )));
    }
    conn.flush()?;
    if let Some(guard) = event_queue.prepare_read() {
        let remain_ms = deadline
            .saturating_duration_since(now)
            .as_millis()
            .clamp(1, i32::MAX as u128) as i32;
        let mut pfd = libc::pollfd {
            fd: guard.connection_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` references the live Wayland display socket FD for this single poll call.
        let prc = unsafe { libc::poll(&raw mut pfd, 1, remain_ms) };
        if prc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                drop(guard);
                return Ok(());
            }
            return Err(ScreencopyError::Io(err));
        }
        if prc == 0 {
            drop(guard);
            return Err(ScreencopyError::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out waiting for Wayland screencopy socket readiness",
            )));
        }
        if (pfd.revents & libc::POLLNVAL) != 0 {
            drop(guard);
            return Err(ScreencopyError::Io(io::Error::from_raw_os_error(
                libc::EBADF,
            )));
        }
        if (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(err))
                    if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(err) => return Err(ScreencopyError::Backend(err)),
            }
        }
    }
    event_queue.dispatch_pending(state)?;
    Ok(())
}

impl Drop for ScreencopyClient {
    fn drop(&mut self) {
        for rec in self.state.outputs.values() {
            if let Some(ref xdg) = rec.xdg_output {
                xdg.destroy();
            }
            if rec.wl_output.version() >= 3 {
                rec.wl_output.release();
            }
        }
        if let Some(ref mgr) = self.state.xdg_output_manager {
            mgr.destroy();
        }
        if let Some(ref mgr) = self.state.screencopy_manager {
            mgr.destroy();
        }
        let _ = self.conn.flush();
    }
}
