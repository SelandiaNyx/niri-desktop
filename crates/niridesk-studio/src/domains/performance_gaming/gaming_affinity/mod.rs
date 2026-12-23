//! Domain 6 Submodule — MangoHud Gaming Overlay Presets, Per-Application GPU Routing,
//! and Categorized CPU Core Affinity (`P-Core` / `E-Core` / `Hyper-Threading` / `Waydroid` LXC).
//!
//! Coordinates `mangohud_card`, `gpu_routing`, `custom_env`, `cpu_affinity_commit`,
//! and `cpu_affinity_popover`.

mod cpu_affinity_commit;
mod cpu_affinity_popover;
mod custom_env;
mod gpu_routing;
mod mangohud_card;

#[cfg(test)]
mod tests;

pub use gpu_routing::build_gpu_routing_card;
pub use mangohud_card::build_mangohud_card;
