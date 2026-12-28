//! Domain 6 Submodule — MangoHud Gaming Overlay Presets, Per-Application GPU Routing,
//! and Categorized CPU Core Affinity (`P-Core` / `E-Core` / `Hyper-Threading` / `Waydroid` LXC).
//!
//! Coordinates MangoHud presets and the common application launch settings.

mod gpu_routing;
mod mangohud_card;

#[cfg(test)]
mod tests;

pub use gpu_routing::build_gpu_routing_card;
pub use mangohud_card::build_mangohud_card;
