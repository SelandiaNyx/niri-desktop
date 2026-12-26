//! Hardware Kelvin Night Light controller (`zwlr_gamma_control_manager_v1`, replacing `wlsunset`).
//!
//! Computes linear-light perceptual sRGB gamma LUT ramps (`GammaRampTable`) and applies them
//! across hotplugged outputs via `memfd`. Does NOT own idle notification ([`super::idle_watcher`])
//! or background blur ([`super::blur`]).

use std::collections::HashMap;
use std::os::fd::{AsFd, OwnedFd};

use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};

use crate::virtual_input::create_memfd_with_bytes;
use crate::wlr::zwlr_gamma_control_v1::{
    zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1,
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};

use super::{EffectsError, NEUTRAL_DAYLIGHT_KELVIN};

/// Upper bound on compositor-advertised hardware gamma LUT length (384 KiB across 3 × `u16` planes).
const MAX_GAMMA_LUT_SIZE: usize = 65_536;

/// Contiguous 16-bit RGB hardware LUT ramp (`[R; size] || [G; size] || [B; size]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GammaRampTable {
    pub gamma_size: usize,
    pub red: Vec<u16>,
    pub green: Vec<u16>,
    pub blue: Vec<u16>,
}

impl GammaRampTable {
    /// Serialize as contiguous native-endian `u16` planes (`R`, then `G`, then `B`) as required by
    /// `zwlr_gamma_control_v1::set_gamma`.
    pub fn to_wire_bytes(&self) -> Vec<u8> {
        let cap = self
            .red
            .len()
            .saturating_add(self.green.len())
            .saturating_add(self.blue.len())
            .saturating_mul(size_of::<u16>());
        let mut bytes = Vec::with_capacity(cap);
        for &v in self.red.iter().chain(self.green.iter()).chain(self.blue.iter()) {
            bytes.extend_from_slice(&v.to_ne_bytes());
        }
        bytes
    }
}

/// Convert a blackbody Kelvin temperature (`2500K..=6500K`) into perceptual sRGB channel multipliers `(r, g, b)`.
pub fn kelvin_to_srgb_multipliers(kelvin: u32) -> (f64, f64, f64) {
    let clamped = kelvin.clamp(1000, 10_000) as f64;
    if (clamped - 6500.0).abs() < 1.0 {
        return (1.0, 1.0, 1.0);
    }

    let temp = clamped / 100.0;

    let red = if temp <= 66.0 {
        1.0
    } else {
        let x = temp - 60.0;
        (1.292_936_186_06 * x.powf(-0.133_204_759_2)).clamp(0.0, 1.0)
    };

    let green = if temp <= 66.0 {
        let x = temp.max(1.0);
        (0.390_081_578_769 * x.ln() - 0.631_841_443_788).clamp(0.0, 1.0)
    } else {
        let x = temp - 60.0;
        (1.129_890_860_895 * x.powf(-0.075_514_849_2)).clamp(0.0, 1.0)
    };

    let blue = if temp >= 65.0 {
        1.0
    } else if temp <= 19.0 {
        0.0
    } else {
        let x = temp - 10.0;
        (0.543_206_789_11 * x.ln() - 1.196_254_089_14).clamp(0.0, 1.0)
    };

    // Normalize seamlessly so 6500K..=6600K sits strictly at (1.0, 1.0, 1.0) and cool temperatures
    // >6600K descend continuously from 1.0 without a step discontinuity at the 6600K/6601K seam.
    let ref_t = 65.0_f64;
    let ref_g = (0.390_081_578_769 * ref_t.ln() - 0.631_841_443_788).clamp(0.001, 1.0);
    let cool_ref_g = (1.129_890_860_895 * 6.0_f64.powf(-0.075_514_849_2)).clamp(0.001, 1.0);
    let ref_b = (0.543_206_789_11 * (ref_t - 10.0).ln() - 1.196_254_089_14).clamp(0.001, 1.0);

    let g_norm = if temp <= 66.0 {
        (green / ref_g).clamp(0.0, 1.0)
    } else {
        (green / cool_ref_g).clamp(0.0, 1.0)
    };
    let b_norm = if clamped <= 6500.0 {
        (blue / ref_b).clamp(0.0, 1.0)
    } else {
        1.0
    };

    (red, g_norm, b_norm)
}

fn linear_to_srgb(u: f64) -> f64 {
    let x = u.clamp(0.0, 1.0);
    if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

fn srgb_to_linear(v: f64) -> f64 {
    let x = v.clamp(0.0, 1.0);
    if x <= 0.040_45 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

/// Compute smooth perceptual sRGB hardware gamma LUT ramps for `kelvin` (`2500K..=6500K`)
/// and optional `brightness` (`0.1..=1.0`).
pub fn compute_kelvin_gamma_ramps(
    kelvin: u32,
    gamma_size: usize,
    brightness: f64,
) -> GammaRampTable {
    let n = gamma_size.max(2);
    let lum = if brightness.is_finite() {
        brightness.clamp(0.10, 1.0)
    } else {
        1.0
    };
    let (r_mult, g_mult, b_mult) = kelvin_to_srgb_multipliers(kelvin);

    // Apply multipliers in linear-light space and convert back through sRGB transfer curve so
    // shadow gradients never crush or band on 8-bit/10-bit panels!
    let r_lin_scale = srgb_to_linear(r_mult) * lum;
    let g_lin_scale = srgb_to_linear(g_mult) * lum;
    let b_lin_scale = srgb_to_linear(b_mult) * lum;

    let mut red = Vec::with_capacity(n);
    let mut green = Vec::with_capacity(n);
    let mut blue = Vec::with_capacity(n);
    let denom = (n - 1) as f64;

    let is_identity = kelvin == NEUTRAL_DAYLIGHT_KELVIN && (lum - 1.0).abs() < 1e-6;

    for i in 0..n {
        let t = (i as f64) / denom;
        if is_identity {
            let v = (t * 65535.0).round() as u16;
            red.push(v);
            green.push(v);
            blue.push(v);
        } else {
            let base_lin = srgb_to_linear(t);
            let r_val = (linear_to_srgb(base_lin * r_lin_scale) * 65535.0)
                .round()
                .clamp(0.0, 65535.0) as u16;
            let g_val = (linear_to_srgb(base_lin * g_lin_scale) * 65535.0)
                .round()
                .clamp(0.0, 65535.0) as u16;
            let b_val = (linear_to_srgb(base_lin * b_lin_scale) * 65535.0)
                .round()
                .clamp(0.0, 65535.0) as u16;
            red.push(r_val);
            green.push(g_val);
            blue.push(b_val);
        }
    }

    GammaRampTable {
        gamma_size: n,
        red,
        green,
        blue,
    }
}

struct OutputGammaSlot {
    output: wl_output::WlOutput,
    control: Option<ZwlrGammaControlV1>,
    gamma_size: Option<usize>,
    failed: bool,
    last_memfd: Option<OwnedFd>,
}

struct GammaWaylandState {
    gamma_manager: Option<ZwlrGammaControlManagerV1>,
    outputs: HashMap<u32, OutputGammaSlot>,
}

impl GammaWaylandState {
    fn new() -> Self {
        Self {
            gamma_manager: None,
            outputs: HashMap::new(),
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for GammaWaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "zwlr_gamma_control_manager_v1" if state.gamma_manager.is_none() => {
                    state.gamma_manager = Some(registry.bind::<ZwlrGammaControlManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "wl_output" => {
                    let output = registry.bind::<wl_output::WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    );
                    state.outputs.insert(
                        name,
                        OutputGammaSlot {
                            output,
                            control: None,
                            gamma_size: None,
                            failed: false,
                            last_memfd: None,
                        },
                    );
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(mut slot) = state.outputs.remove(&name) {
                    if let Some(ctrl) = slot.control.take() {
                        ctrl.destroy();
                    }
                    if slot.output.version() >= 3 {
                        slot.output.release();
                    }
                }
            }
            _ => {}
        }
    }
}

delegate_noop!(GammaWaylandState: ignore wl_output::WlOutput);
delegate_noop!(GammaWaylandState: ZwlrGammaControlManagerV1);

impl Dispatch<ZwlrGammaControlV1, u32> for GammaWaylandState {
    fn event(
        state: &mut Self,
        control: &ZwlrGammaControlV1,
        event: zwlr_gamma_control_v1::Event,
        output_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(slot) = state.outputs.get_mut(output_name) else {
            return;
        };
        match event {
            zwlr_gamma_control_v1::Event::GammaSize { size } => {
                let sz = size as usize;
                if (2..=MAX_GAMMA_LUT_SIZE).contains(&sz) {
                    slot.gamma_size = Some(sz);
                    slot.failed = false;
                } else {
                    slot.failed = true;
                    slot.gamma_size = None;
                    control.destroy();
                    slot.control = None;
                }
            }
            zwlr_gamma_control_v1::Event::Failed => {
                slot.failed = true;
                slot.gamma_size = None;
                control.destroy();
                slot.control = None;
            }
            _ => {}
        }
    }
}

/// Native Wayland Night Light controller driving `zwlr_gamma_control_manager_v1` across all outputs.
pub struct NightLightController {
    conn: Connection,
    event_queue: EventQueue<GammaWaylandState>,
    qh: QueueHandle<GammaWaylandState>,
    state: GammaWaylandState,
    current_kelvin: Option<u32>,
}

impl NightLightController {
    /// Connect to Wayland and discover `zwlr_gamma_control_manager_v1` + all active outputs.
    pub fn connect() -> Result<Self, EffectsError> {
        let conn = Connection::connect_to_env()?;
        Self::from_connection(conn)
    }

    pub fn from_connection(conn: Connection) -> Result<Self, EffectsError> {
        let mut event_queue = conn.new_event_queue();
        let qh = event_queue.handle();
        let mut state = GammaWaylandState::new();

        let _registry = conn.display().get_registry(&qh, ());
        event_queue.roundtrip(&mut state)?;

        if state.gamma_manager.is_none() {
            return Err(EffectsError::MissingGlobal("zwlr_gamma_control_manager_v1"));
        }

        Ok(Self {
            conn,
            event_queue,
            qh,
            state,
            current_kelvin: None,
        })
    }

    /// Return the currently applied Kelvin temperature (`None` when disabled/neutral).
    pub const fn current_kelvin(&self) -> Option<u32> {
        self.current_kelvin
    }

    /// Apply a hardware Kelvin temperature (`2500K..=6500K`) across all outputs via `memfd` LUTs.
    /// Returns the number of outputs updated.
    pub fn apply_kelvin(&mut self, kelvin: u32, brightness: f64) -> Result<usize, EffectsError> {
        // Refresh registry for any newly hotplugged outputs.
        self.event_queue.roundtrip(&mut self.state)?;

        let mgr = self
            .state
            .gamma_manager
            .as_ref()
            .ok_or(EffectsError::MissingGlobal("zwlr_gamma_control_manager_v1"))?
            .clone();

        let mut need_size_roundtrip = false;
        for (&name, slot) in &mut self.state.outputs {
            if slot.control.is_none() {
                // Clear any previous transient failure so an explicit `apply_kelvin` can recover.
                slot.failed = false;
                let ctrl = mgr.get_gamma_control(&slot.output, &self.qh, name);
                slot.control = Some(ctrl);
                need_size_roundtrip = true;
            }
        }
        if need_size_roundtrip {
            self.event_queue.roundtrip(&mut self.state)?;
        }

        let mut applied_count = 0_usize;
        for slot in self.state.outputs.values_mut() {
            let (Some(ctrl), Some(gamma_size)) = (&slot.control, slot.gamma_size) else {
                continue;
            };
            if slot.failed || !(2..=MAX_GAMMA_LUT_SIZE).contains(&gamma_size) {
                continue;
            }
            let ramps = compute_kelvin_gamma_ramps(kelvin, gamma_size, brightness);
            let wire = ramps.to_wire_bytes();
            let fd = create_memfd_with_bytes(c"niridesk-gamma-lut", &wire)?;
            ctrl.set_gamma(fd.as_fd());
            slot.last_memfd = Some(fd);
            applied_count += 1;
        }

        self.event_queue.roundtrip(&mut self.state)?;
        let live_ok = self
            .state
            .outputs
            .values()
            .filter(|s| s.control.is_some() && !s.failed)
            .count();

        if applied_count == 0 || live_ok == 0 {
            return Err(EffectsError::GammaControlFailed);
        }

        self.current_kelvin = Some(kelvin);
        Ok(live_ok)
    }

    /// Disable Night Light and restore neutral hardware gamma LUTs on all outputs.
    pub fn reset(&mut self) -> Result<(), EffectsError> {
        for slot in self.state.outputs.values_mut() {
            if let Some(ctrl) = slot.control.take() {
                ctrl.destroy();
            }
            slot.gamma_size = None;
            slot.failed = false;
            slot.last_memfd = None;
        }
        self.current_kelvin = None;
        self.event_queue.roundtrip(&mut self.state)?;
        Ok(())
    }
}

impl Drop for NightLightController {
    fn drop(&mut self) {
        for slot in self.state.outputs.values_mut() {
            if let Some(ctrl) = slot.control.take() {
                ctrl.destroy();
            }
        }
        let _ = self.conn.flush();
    }
}
