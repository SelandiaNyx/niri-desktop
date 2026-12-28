//! Stable wire contracts for Shell, Stage and the wallpaper service.
//! Serialized enum order, field names and serde aliases are part of the ABI.
//! No socket transport, async runtime, Wayland connection or renderer lives here.
//! The filesystem library owns socket resolution. Transport code re-exports
//! these definitions for source compatibility.

#![forbid(unsafe_code)]

pub mod shell;
pub mod stage;
pub mod wallpaper;
