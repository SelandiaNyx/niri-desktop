//! Typed CLI command AST, JSON output payloads, and help text for `niridesk-rgb`.
//!
//! - **What this file owns**: [`CliCommand`], [`ThemeSyncOutput`], [`DesktopModeOutput`],
//!   [`MouseWriteOutput`], [`SelfTestCheck`], [`SelfTestReport`], and [`HELP_TEXT`].
//! - **Does NOT own**: Argument parsing (`parse.rs`), execution/IO (`execute.rs`), or
//!   self-test assertions (`self_test.rs`).
//! - **Safety boundaries**: Pure data declarations; zero I/O or hardware interaction.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ene_argb::{EneArgbPlan, RgbColor, RgbMode};
use crate::razer::{DpiPair, DpiStages, LowBatteryThreshold, PollingRate, RazerReportPreview};
use crate::theme_sync::{DesktopLightingMode, DesktopModeLightingPreset, ThemeRgbColors};

/// Parsed CLI command invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Help,
    Version,
    SelfTest {
        json: bool,
    },
    Probe {
        json: bool,
    },
    RgbSet {
        color: RgbColor,
        mode: RgbMode,
        brightness: u8,
        channel: u8,
        led_count: u8,
        dry_run: bool,
        json: bool,
    },
    RgbSyncTheme {
        mode: RgbMode,
        brightness: u8,
        preset: Option<String>,
        include_secondary: bool,
        dry_run: bool,
        json: bool,
    },
    RgbModePreset {
        desktop_mode: DesktopLightingMode,
        channel: u8,
        led_count: u8,
        preset: Option<String>,
        dry_run: bool,
        json: bool,
    },
    MouseStatus {
        json: bool,
    },
    MouseDpi {
        dpi: DpiPair,
        dry_run: bool,
        json: bool,
    },
    MouseStages {
        stages: DpiStages,
        dry_run: bool,
        json: bool,
    },
    MousePolling {
        rate: PollingRate,
        dry_run: bool,
        json: bool,
    },
    MouseSleep {
        seconds: u16,
        dry_run: bool,
        json: bool,
    },
    MouseLowPower {
        threshold: LowBatteryThreshold,
        dry_run: bool,
        json: bool,
    },
}

/// JSON payload returned by `rgb sync-theme`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeSyncOutput {
    pub theme: ThemeRgbColors,
    pub plans: Vec<EneArgbPlan>,
}

/// JSON payload returned by `rgb mode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopModeOutput {
    pub desktop_mode: DesktopLightingMode,
    pub lighting: DesktopModeLightingPreset,
    pub theme: ThemeRgbColors,
    pub applied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_reason: Option<String>,
    pub plan: EneArgbPlan,
}

/// JSON payload returned by Razer write commands (`dpi`, `stages`, `polling`, `sleep`, `low-power`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseWriteOutput {
    pub action: String,
    pub dry_run: bool,
    pub device_path: Option<PathBuf>,
    pub summary: String,
    pub report: RazerReportPreview,
}

/// Individual check result inside `--self-test`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfTestCheck {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

/// Full report returned by `--self-test`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfTestReport {
    pub passed: bool,
    pub total: usize,
    pub checks: Vec<SelfTestCheck>,
}

pub const HELP_TEXT: &str = "\
niridesk-rgb — Zero-daemon pure-Rust Linux hidraw ARGB & Razer HyperSpeed controller

USAGE:
  niridesk-rgb probe [--json]
  niridesk-rgb rgb set <HEX> [--mode static|breath|off] [--brightness 0..100] [--channel 0..7] [--leds 1..16] [--dry-run] [--json]
  niridesk-rgb rgb sync-theme [--mode static|breath] [--brightness 0..100] [--preset <ID>] [--secondary] [--dry-run] [--json]
  niridesk-rgb rgb mode <focus|gaming|presentation|eco|off> [--channel 0..7] [--leds 1..16] [--preset <ID>] [--dry-run] [--json]
  niridesk-rgb mouse status [--json]
  niridesk-rgb mouse dpi <X> [Y] [--dry-run] [--json]
  niridesk-rgb mouse stages <ACTIVE> <DPI1> [DPI2 ...] [--dry-run] [--json]
  niridesk-rgb mouse polling <125|500|1000> [--dry-run] [--json]
  niridesk-rgb mouse sleep <SECONDS> [--dry-run] [--json]
  niridesk-rgb mouse low-power <PERCENT> [--dry-run] [--json]
  niridesk-rgb --self-test [--json]
  niridesk-rgb --help | --version
";
