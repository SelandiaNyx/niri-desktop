# Changelog

All notable changes to **NiriDesk** are documented in this file.
Versioning follows Semantic Versioning (`v0.2.0 → v1.0.0` roadmap in [docs/ROADMAP.md](docs/ROADMAP.md)).

## [Unreleased]

### Phase 2 Modularization (Track 1 — Sub-Wave M4)
- **Decomposed top 5 remaining `>1,800`-line monoliths into 28 cohesive files** (`27–661` LoC each, every `mod.rs <= 125` LoC, `//!` identity headers throughout; zero API, selector, copy, or test loss):
  - `crates/niridesk-wallpaperd/src/daemon/` (6 files: `mod.rs`, `output_state.rs`, `app_commands.rs`, `app_render.rs`, `event_loop.rs`, `harness_and_tests.rs`)
  - `crates/niridesk-studio/src/style/` (6 files: `mod.rs`, `tokens.rs`, `chrome_and_nav.rs`, `controls_and_inputs.rs`, `domain_widgets.rs`, `tests.rs` — identical GTK 4.12 flattened CSS output across all 19 presets × dark/light × 3 archetypes)
  - `crates/niridesk-studio/src/domains/appearance/identity_account/` (5 files: `mod.rs`, `timezone_card.rs`, `timezone_controls.rs`, `greeter_wallpaper.rs`, `user_account_card.rs`)
  - `crates/niridesk-studio/src/domains/home_dashboard/auto_fixes/` (5 files: `mod.rs`, `classify_and_links.rs`, `health_render.rs`, `autofix_strips.rs`, `tests.rs`)
  - `crates/niridesk-studio/src/domains/home_dashboard/quick_tiles/` (6 files: `mod.rs`, `models_and_classify.rs`, `tile_widgets.rs`, `cockpit_strip.rs`, `controls_card.rs`, `tests.rs`)
- Remaining `>1,000`-line `.rs` files in `crates/` reduced from **88** to **83**.
- **Verified**: `cargo clippy --workspace --all-targets --offline -- -D warnings` (0 warnings), `cargo build --release -p niridesk-wallpaperd -p niridesk-studio --offline`, `./check.sh --config && ./check.sh --tests` exit 0 (**`SUITES=39 TOTAL_PASSED=1053 TOTAL_FAILED=0 TOTAL_IGNORED=0`**, **8/8 `--self-test` green**, `niridesk-studio`: `max_domain_min_w=706 <= 728`, `widgets=23,033`, `zh/en=11,675`, `jump_cards_audited=111`, `css_validated=152`).

### Stage Optical Micro-Overlays & Per-Output `OutputManager` (Track 2 — Sub-Wave T4 · `v0.4.0` Core Complete)
- **Protocol & Boy-Scout split (`crates/niridesk-ipc/src/stage/{mod,types,rail,overlays,protocol,tests}.rs`)**:
  - Split `1,700`-line `stage.rs` into 6 cohesive files (`50–625` LoC); added `StageOsdTone`, `StageOsdState`, `StageTooltipState`, `StageRailOutputPolicy::{Primary,Focused,All}`, `StageOutputInfo`, 5 new `StageRequest` variants (`ShowOsd`, `HideOsd`, `ShowTooltip`, `HideTooltip`, `SetOutputPolicy`), and backward-compatible `#[serde(default)]` fields on `StageResponse::Pong`.
- **Single-EGL lazy overlays & multi-output decoupling (`crates/niridesk-stage/`)**:
  - Added `output_manager.rs` (`wl_output` v4 metadata, primary failover, `Primary`/`Focused`/`All` reconciliation; 0 extra surfaces on single-output compositors) and `overlay_layout.rs` (OSD + 4-edge clamped Tooltip pure `RailSceneLayout` builders using `theme.roles`).
  - Added `wayland_host/overlays.rs` (lazy create & full EGL-before-Wayland destroy on hide/expire, `0` `wl_surface::frame` callbacks, strict Idle 0 FPS), `wayland_host/multi_output.rs`, and extracted `wayland_host/ipc_dispatch.rs` (`wayland_host/mod.rs` `1,223 → 966` LoC).
  - Expanded `niridesk-stage --self-test` to **10/10 checks** (`optical_micro_overlays_and_multi_output_manager` + `zero_forbidden_libraries_in_process` = 0 forbidden libs); `ldd` confirms zero GTK/GDK/Cairo/Pango/Pixbuf linkage.
- **Shell & Sys delegation with instant GTK4 fallbacks**:
  - Added `send_stage_request` on `StageSession` / `WallpaperBackendController` + E2E test in `stage_e2e.rs`.
  - Added `NIRIDESK_DISABLE_STAGE_OSD` / `NIRIDESK_DISABLE_STAGE_TOOLTIP`, single-source `project_osd_payload_to_stage` / `project_desktop_mode_to_stage_osd`, `ShellCoordinator::present_osd` / `present_desktop_mode_osd` / `sync_stage_output_policy`, and `RailTooltipSurface::set_stage_delegated` (preserving debounce/warm glide/race guard).
- **Verified**: `cargo clippy --workspace --all-targets --offline -- -D warnings` (0 warnings), `cargo build --release -p niridesk-stage -p niridesk-shell -p niridesk-ctl --offline`, `./check.sh --config && ./check.sh --tests` exit 0 (**`SUITES=39 TOTAL_PASSED=1053 TOTAL_FAILED=0 TOTAL_IGNORED=0`**, **8/8 `--self-test` green**), live nested headless `niridesk-stage --smoke-nested --idle-ms 500` (`SMOKE_RC=0`, `main_device_matches=true`, `stray_frame_cbs=0`, `idle_cpu_pct=0.23%`, `pss_mib=20.70`), live nested NDJSON `ShowOsd`/`ShowTooltip`/`SetOutputPolicy`/`HideOsd`/`HideTooltip`/`Shutdown` (`STAGE_EXIT=0`, `0` errors), and 160 Hz isolated headless Chaos Monkey **`MONKEY_RC=0`** (`"passed": true`, `"failures": []`, `1,421 ops`, `5.393 s`, `p50=0.103 ms`, `p95=2.115 ms`, `p99=5.102 ms`, `max=16.861 ms < 50 ms`, `RSS delta=+5,788 KiB`, `FD delta=+0`). Note: physical heterogeneous dual-monitor verification awaits physical hardware. Remaining `>1,000`-line `.rs` files: **88**.

### Phase 2 Modularization (Track 1 — Sub-Wave M3)
- **Decomposed top 5 `>1,990`-line `niridesk-shell` monoliths into 25 cohesive files** (`24–790` LoC each, 10,670 LoC total with `//!` identity headers; `// SAFETY:` preserved verbatim in `icon_raster.rs`; zero deleted tests or behavior loss):
  - `daemon/tests/` (5 files: `mod.rs`, `copy_audit.rs`, `reflow_and_rules.rs`, `wallpaper_and_scrim.rs`, `modes_and_island.rs`)
  - `surfaces/omniray/commands_catalog/` (5 files: `mod.rs`, `actions.rs`, `studio_core.rs`, `studio_system.rs`, `tests.rs` — compile-time `const fn build_studio_settings()` slice concat)
  - `surfaces/notifications/` (split `mod.rs` into `mod.rs`, `sync_and_lifecycle.rs`, `controls_and_keys.rs`, `card_widgets.rs`, `format_and_sig.rs`)
  - `daemon/ui_events/` (5 files: `mod.rs`, `surfaces_and_niri.rs`, `media_audio_display.rs`, `system_and_tray.rs`, `backend_updates.rs` — upgraded `handle_ui_event` to **100% exhaustive zero-wildcard match** after catching 5 misrouted event groups)
  - `daemon/stage_rail_bridge/` (5 files: `mod.rs`, `state_projection.rs`, `icon_raster.rs`, `coordinator_and_actions.rs`, `tests.rs`)
- Remaining `>1,000`-line `.rs` files in `crates/` reduced to **89**.
- **Verified**: `cargo clippy --workspace --all-targets --offline -- -D warnings` (0 warnings), `cargo build --release -p niridesk-shell --offline`, `./check.sh --config && ./check.sh --tests` exit 0 (**`SUITES=39 TOTAL_PASSED=1046 TOTAL_FAILED=0 TOTAL_IGNORED=0`**, **8/8 `--self-test` green**, `niridesk-studio`: `max_domain_min_w=706 <= 728`, `widgets=23,033`, `zh/en=11,675`, `jump_cards_audited=111`), and 160 Hz isolated headless Chaos Monkey **`MONKEY_RC=0`** (`"passed": true`, `"failures": []`, `1,422 ops`, `5.429 s`, `p50=0.102 ms`, `p95=2.298 ms`, `p99=4.847 ms`, `max=15.820 ms < 50 ms`, `RSS delta=+7,084 KiB`, `FD delta=+0`, `0` `GDK_IS_SURFACE` criticals).

### Configurable Spatial Rail & Safe Declarative Status Capsules (Track 2 — Sub-Wave T3 · `v0.4.0` Milestone 1)
- **Distributed config & zero-script probes (`crates/niridesk-sys/src/os_convergence/rail_layout/{mod,config,clock_format,probes}.rs`)**:
  - `RailLayoutConfig` persisted atomically (backup-before-write + `restore_rail_layout_baseline`) at `$XDG_STATE_HOME/niridesk/rail-layout.json`.
  - Shared single-language `format_rail_clock` across 4 formats (`Standard24`, `Clock12h`, `Date24`, `Compact24`) with optional Chinese lunar/solar-term display (`ZhCn` zero stray Latin, `EnUs` zero CJK).
  - Zero-script declarative status capsules (`LocalTcpPort`, `SystemdUnit`, `SysfsThermal`, `FileText`, max 4, interval `5–300s`, timeout `<= 1200ms` / `200ms`, `128 B` cap, `env_clear()`, `O_NOFOLLOW`, allowlisted roots).
- **Protocol, Stage & GTK4 full parity**:
  - `niridesk-ipc`: added `DaemonRequest::ReloadRailLayout`, `StageRailCapsule`, `MAX_STAGE_RAIL_CAPSULES`, `CANONICAL_STAGE_END_CONTROLS`, and backward-compatible `#[serde(default)]` visibility/order/capsule fields on `StageRailState`.
  - `niridesk-stage`: collapsed disabled islands/modules, reordered End Island controls dynamically, rendered declarative capsules (right-click jumps to `appearance-rail-modules`), fixed vertical-compact clock clamp panic (`42 -> 46` + `56.min(center_len)`), preserved Idle 0 FPS & zero-GTK linkage.
  - `niridesk-shell`: added zero-timer-when-idle background capsule worker in `backend/mod.rs`, `ReloadRailLayout` / `RailCapsulesEvaluated` wiring, GTK4 `SpatialRailSurface` parity (visibility, control reordering, clock/lunar format, `.nd-user-content` capsules), and `stage_rail_bridge.rs` + `tooltip_pill.rs` sync.
- **Studio card & CLI parity**:
  - Added `crates/niridesk-studio/src/domains/appearance/rail_modules_ui.rs` (`appearance-rail-modules`, cycle-free `WeakRef`/`Weak`, collision-safe capsule IDs, off-main-thread `spawn_scoped`) + 1:1 parity in `search_jump.rs`, Omni-Ray `commands_catalog.rs` (`109` unique cards), `query_engine.rs`, and `malformed_ipc.rs` (`32` `OpenStudioCard` probes).
  - Added `niridesk-ctl rail-reload` (`reload-rail-layout`) with completions, mock handler, and CLI parser unit test.
- **Verified**: `cargo clippy --workspace --all-targets --offline -- -D warnings` (0 warnings), `cargo build --release --offline`, `./check.sh --config && ./check.sh --tests` exit 0 (**`SUITES=39 TOTAL_PASSED=1046 TOTAL_FAILED=0 TOTAL_IGNORED=0`**), **8/8 `--self-test` green** (`niridesk-studio`: `max_domain_min_w=706 <= 728`, `widgets=22,942`, `zh/en=11,670`, `jump_cards_audited=111`; `niridesk-stage`: `idle_0fps=ok`, `0` forbidden libs), and 160 Hz isolated headless Chaos Monkey **`MONKEY_RC=0`** (`"passed": true`, `"failures": []`, `1,405 ops`, `4.749 s`, `p50=0.112 ms`, `p95=2.067 ms`, `p99=5.630 ms`, `max=17.685 ms < 50 ms`, `RSS delta=+6,572 KiB`, `FD delta=+0`, `0` `GDK_IS_SURFACE` criticals).

### Security Redaction, GTK Surface Lifecycle, Studio UX & Omni-Ray Dev Toolkit (Track 3 — Sub-Wave I1)
- **Zero-PII full-header redaction (`niridesk-ctl/src/doctor/{redact,tests}.rs`)**:
  - Upgraded `redact_labeled_values` to 3-tier `RedactValueSpan::{Token, Field, Line}` so `Authorization:`, `Proxy-Authorization:`, `Cookie:`, `Set-Cookie:`, `X-Api-Key:`, and `X-Auth-Token:` scrub cleanly to CR/LF (never halting at `;` in multi-cookie headers); extended fail-closed `audit_no_pii_leaks` and added unit test coverage.
- **`niridesk-shell` GTK4 surface lifecycle hardening**:
  - Removed unmapped `win.set_can_target(true)` immediately after `win.set_visible(false)` in `daemon/surfaces_lifecycle.rs` (`present_layer_surface` unconditionally restores it before re-mapping).
  - Deferred `Popover::unparent()` via `glib::idle_add_local_once` in `surfaces/rail/mod.rs` (`retire_existing_popover` and `connect_closed`) to avoid mutating the widget tree mid-crossing-synthesis (GTK #5844).
- **Studio Accessibility & Power/Endurance UX + zero-cycle hardening**:
  - `accessibility_ui.rs`: switched switch captures in `apply_state` to `glib::WeakRef`, cleared `opacity_override` when disabling high contrast, mirrored preset target values immediately to `cursor_seg`/`scale_seg`/`hc_sw`/`rm_sw`, and surfaced `None`/`Err`/abort restore feedback.
  - `power_endurance_ui.rs`: added `.nd-caption` status label and cycle-free `Weak<dyn Fn()>` refresh slot so Polkit preset & ACPI `platform_profile` actions report success/errors and re-probe live sysfs state cleanly.
- **Omni-Ray pure-Rust offline dev toolkit (`niridesk-sys/src/apps_and_store/omniray_dev.rs`)**:
  - Zero new Cargo crates (uses std + workspace `base64` + `ring`): POSIX `chmod` octal <-> symbolic converter (incl. setuid/setgid/sticky), IPv4 CIDR subnet calculator (incl. `/32`, `/31` RFC 3021, `/0`), Base64 encode/decode, strict RFC 3986 URL percent encode/decode, SHA-256 digest, and CSPRNG UUID v4. Hooked into `omniray_eval.rs` and `apps_and_store/mod.rs`.
- **Verified**: `cargo clippy --workspace --all-targets --offline -- -D warnings` (0 warnings), `./check.sh --config && ./check.sh --tests` exit 0 (**`SUITES=39 TOTAL_PASSED=1042 TOTAL_FAILED=0 TOTAL_IGNORED=0`**), **8/8 `--self-test` green** (`niridesk-studio`: `max_domain_min_w=706 <= 728`, `widgets=22,891`, `zh/en=11,616`, `jump_cards_audited=110`), and 160 Hz isolated headless Chaos Monkey (`--ephemeral` + `NIRIDESK_PRIVATE_PROBE=1`, `rounds=1`): **`MONKEY_RC=0`**, `"passed": true`, `1,420 ops`, `6.677 s`, `p50=0.198 ms`, `p95=7.746 ms`, `p99=12.042 ms`, `max=30.969 ms < 50 ms`, `RSS delta=+7,056 KiB`, `FD delta=+0`, `0` Niri warnings (truthfully noted: 1 pair of `GDK_IS_SURFACE` critical assertions still occurred once in `SHELL_LOG` at `20:43:49.337` during teardown — retained for a future Track 3 deep pointer/unrealize trace).

### Phase 2 Modularization (Track 1 — Sub-Wave M2)
- **Decomposed 5 top `>1,660`-line `niridesk-sys` monoliths verbatim into 31 cohesive submodules** (8,731 LoC flat → 9,204 LoC modular with `//!` headers; zero public API or `lib.rs` changes; every `mod.rs <= 89` LoC, every leaf module `<= 496` LoC):
  - `device_tree/` (7 files: `mod.rs`, `pcie.rs`, `usb.rs`, `redact.rs`, `report.rs`, `launch_profiles.rs`, `tests.rs`)
  - `fcitx5_manager/` (7 files: `mod.rs`, `discovery.rs`, `models.rs`, `ini_primitives.rs`, `config_codec.rs`, `ops.rs`, `tests.rs`; preserved both `// SAFETY:` comments verbatim)
  - `ai/` (6 files: `mod.rs`, `config.rs`, `session_store.rs`, `security.rs`, `streaming.rs`, `tests.rs`)
  - `net_advanced/` (5 files: `mod.rs`, `nm_and_wg.rs`, `proxy.rs`, `hosts.rs`, `tests.rs`)
  - `desktop_appearance/` (6 files: `mod.rs`, `types_and_validation.rs`, `discovery.rs`, `gtk_and_kdl.rs`, `apply.rs`, `tests.rs`)
- Remaining `>1,000`-line `.rs` files reduced to **93**.
- Verified `cargo clippy --workspace --all-targets --offline -- -D warnings` (0 warnings), `./check.sh --config && ./check.sh --tests` exit 0 (`SUITES=39 TOTAL_PASSED=1038 TOTAL_FAILED=0 TOTAL_IGNORED=0`), and 8/8 `--self-test` green (`niridesk-studio`: `max_domain_min_w=706 <= 728`, `widgets=22,846`, `zh/en=11,613`, `jump_cards_audited=110`).

### Accessibility Hub & Pure-Rust `sysfs` Power/Endurance Center (Track 2 — Sub-Wave T2 · `v0.3.0` Complete)
- **Global Accessibility Hub (`niridesk-sys::os_convergence::accessibility` + Domain 1 `appearance-accessibility`)**:
  - 4 quick presets (`Standard`, `VisionComfort`, `HighContrastLarge`, `MotionSafe`), high-contrast solid-surface lock (`opacity_override = 1.0`), global reduced-motion sync, cursor size (`24/32/48px`), text scale (`100..=135%`), and one-click baseline rollback persisted to `$XDG_STATE_HOME/niridesk/accessibility.json` (`0o600`, `O_NOFOLLOW`).
  - Losslessly patches GTK3/GTK4 `settings.ini`, `conf/input.kdl` (`xcursor-size`), `conf/desktop-settings.kdl` (`animations_enabled`), and bounded best-effort `gsettings` keys.
- **Pure-Rust `sysfs` Power & Endurance Center (`niridesk-sys::os_convergence::power_endurance` + Domain 6 `perf-power-endurance`)**:
  - Supports both `energy_*` (µWh/µW) and `charge_* × voltage_now` (µAh/µA × µV) primary system batteries (skipping `scope=Device` HID batteries) with health %, cycle count, live watts, and time-to-empty / time-to-full estimates; clean desktop degradation when no battery is present.
  - D3cold-safe `hwmon` `power1_{average,input}` wattage rail reader (skips `suspended` PCI devices), dynamic ACPI `platform_profile` switcher validated against live sysfs choices, and single-prompt Polkit `/etc/tmpfiles.d/98-niridesk-power-tune.conf` presets (`MaxEndurance` / `Balanced` / `MaxPerformance`) emitting only supported PCIe ASPM / SATA ALPM / CPU EPP / `nmi_watchdog` knobs.
- **Full parity & allowlist sync**: Added `ASPM`, `ALPM`, `RAPL`, `AC`, and `Wh` unit suffix in `niridesk-design/src/i18n.rs`; wired `search_jump.rs` (`jump_cards_audited=110`), Omni-Ray `commands_catalog.rs` (`108` unique Studio cards) & `query_engine.rs`, and `malformed_ipc.rs` (`31` `OpenStudioCard` probes).
- **Verified**: `clippy -D warnings` 0 warnings, `./check.sh --config && ./check.sh --tests` exit 0 (**`SUITES=39 TOTAL_PASSED=1038 TOTAL_FAILED=0 TOTAL_IGNORED=0`**), **8/8 `--self-test` green** (`niridesk-studio`: `max_domain_min_w=706 <= 728`, `widgets=22,846`, `zh/en=11,613`, `jump_cards_audited=110`), and canonical `--ephemeral` + `NIRIDESK_PRIVATE_PROBE=1` isolated headless Chaos Monkey **`MONKEY_RC=0`** (`1,420 ops`, `6.021 s`, `p50=0.184 ms`, `p95=4.683 ms`, `p99=7.738 ms`, `max=15.763 ms < 50 ms`, `RSS delta=+13,832 KiB`, `FD delta=+0`, `gtk_warnings=[]`, `0` Niri warnings; noted 2 teardown `GDK_IS_SURFACE` lines in `shell.log` for Track 3 audit).

### Zero-PII Diagnostic Bundle & CLI Cleanup (Track 2 — Sub-Wave T1)
- **Pure-Rust `niridesk-ctl doctor [--bundle <path.tar.gz>] [--no-journal] [--journal-lines <1..=500>]`** (zero `niridesk-sys` dependency, preserving ultra-lean CLI `ldd` with zero GTK):
  - Added `flate2` + `tar` workspace deps to `niridesk-ctl` and modularized `crates/niridesk-ctl/src/doctor/{mod,redact,collect,archive,tests}.rs`.
  - `redact.rs`: dynamic trusted `getpwuid_r` username, `$HOME`, `/home/*`, hostname, `Authorization`/`Cookie`/`Bearer`/API-key/token prefixes (`ghp_`/`sk-`/`github_pat_`/etc.), Wi-Fi SSID, serial/`machine-id`, MAC, IPv4 & IPv6 redaction (preserving PCI BDFs `0000:03:00.0`, USB VID:PIDs, timestamps, and semver/kernel versions) with fail-closed `audit_no_pii_leaks`.
  - `collect.rs`: read-only, zero-sudo topology probe (D3cold-safe DRM GPU check skipping `suspended` connectors), `niri validate -c`, single-call `systemctl --user show`, privacy-scoped `niridesk-shell` IPC snapshot, allowlisted env/binary presence audit, and bounded `journalctl --user` warning digest.
  - `archive.rs`: atomic `O_CREAT|O_EXCL|O_NOFOLLOW` `0o600` `.tar.gz` archive containing 8 normalized `niridesk-doctor/*` entries (`uid=0`, `gid=0`, `mtime=0`, empty uname/gname) with symlink/dir rejection.
  - Wired into `cli/`, `help.rs` (`zh_CN` & `en_US`), `completions.rs` (`bash`/`fish`/`zsh`), and `actions.rs`; verified strict `validate_single_language_copy` purity in both locales.
- **Modularized `crates/niridesk-ctl/src/lib.rs` (`1,857 → 39` LoC)**: extracted inline tests verbatim into `tests/{mod,cli_parsing,actions_and_locale,monkey_and_rpc,ipc_and_v020}.rs` (every leaf `<= 535` LoC).
- Verified `cargo clippy --workspace --all-targets --offline -- -D warnings` (0 warnings), `./check.sh --config && ./check.sh --tests` exit 0 (`SUITES=39 TOTAL_PASSED=1036 TOTAL_FAILED=0 TOTAL_IGNORED=0`), 8/8 `--self-test` green, live `target/release/niridesk-ctl doctor --bundle` smoke-test (`8` normalized `0/0` entries, `ZERO_PII_LEAKS`), and clean `ldd` (only `libwayland-client`, `libm`, `libgcc_s`, `libc`, `libffi`).

### Phase 2 Modularization (Track 1 — Sub-Wave M1)
- **Decomposed 4 top `>1,900`-line `niridesk-sys` monoliths verbatim into 25 cohesive submodules** (zero public API or behavior change; every `mod.rs <= 107` LoC, every leaf module `<= 596` LoC, each file carries a `//!` identity header):
  - `system_ops/kdl_and_prefs/` (7 files: `mod.rs`, `kdl_helpers.rs`, `gestures_overview_kdl.rs`, `input_kdl.rs`, `desktop_kdl.rs`, `prefs_and_tz.rs`, `tests.rs`)
  - `system_ops/gaming_and_affinity/` (6 files: `mod.rs`, `proc_sampler.rs`, `cpu_gpu_affinity.rs`, `waydroid_scx.rs`, `mangohud.rs`, `tests.rs`)
  - `timers_smart/` (6 files: `mod.rs`, `timers_parse.rs`, `timers_ctrl.rs`, `smart_nvme.rs`, `fstab.rs`, `tests.rs`)
  - `flatpak_containers/` (6 files: `mod.rs`, `common.rs`, `flatpak.rs`, `containers.rs`, `waydroid.rs`, `tests.rs`)
- Verified `cargo clippy --workspace --all-targets --offline -- -D warnings` (0 warnings), `./check.sh --config && ./check.sh --tests` exit 0 (`SUITES=39 TOTAL_PASSED=1032 TOTAL_FAILED=0 TOTAL_IGNORED=0`), and 8/8 `--self-test` green (`niridesk-studio`: `max_domain_min_w=706 <= 728`, `zh/en=11,552`, `jump_cards_audited=108`).

### All-in-One OS Convergence (Wave E)
- **Modular OS convergence backends (`niridesk-sys::os_convergence/`, 8 submodules, zero new Cargo crates)**:
  - `snapper_coredump.rs`: Snapper/Btrfs config discovery, CSV & `status` diff parsing, protected-path restore guards (blocks `/etc/{shadow,gshadow,passwd,sudoers,crypttab}` and `/etc/sudoers.d/*`), Polkit `undochange`/`cleanup`, zero-subprocess `/var/lib/systemd/coredump` scanner, sanitized `coredumpctl info` (`/home/<user>` redaction), and Polkit vacuum.
  - `users_biometrics_locale.rs`: Pure-`libc` multi-user & group enumeration (`1000..65534`), `wheel` last-admin lockout guard, `fprintd` `zbus` probe + idempotent `pam_fprintd.so` drop-in patching (`niridesk-lock`, `greetd`, `polkit-1`), and lossless `/etc/{locale,vconsole}.conf` editing.
  - `firmware_usb_trust.rs`: Pure-`zbus` `org.freedesktop.fwupd` LVFS status/update probe (`900 ms` timeout), optional Polkit `fwupdmgr refresh --force`, and sysfs Thunderbolt/USB trust scanner (redacts TB UUIDs to `…xxxx`).
  - `media_privacy.rs`: Zero-subprocess V4L2 camera enumeration, bounded `/proc/<pid>/fd` camera holder scan, `/proc/asound` capture scan, and single-prompt Polkit `98-niridesk-camera-block.conf` (`uvcvideo`) kill-switch.
  - `cups_printers.rs`: Pure-Rust RFC 8010/8011 IPP 2.0 client over `/run/cups/cups.sock` (`requested-attributes=all`, default printer switcher, pause/resume, cancel job; zero `lpstat`/`libcups`, graceful unavailable state).
  - `wakeup_sources.rs`: `/proc/acpi/wakeup` & USB `power/wakeup` scanner + single-prompt Polkit persistence via isolated `67-niridesk-usb-wakeup.rules` and `98-niridesk-acpi-wakeup.conf` + live sysfs/ACPI writes.
- **6 new modular All-in-One Studio cards & full parity**: Added `storage-snapper-coredump` (`snapper_coredump_ui.rs`), `appearance-users-bio-locale` (`users_biometrics_ui.rs`), `pkg-firmware-trust` (`firmware_trust_ui.rs`), `audio-privacy-shield` (`media_privacy_ui.rs`), `net-cups-printers` (`cups_printers_ui.rs`), and `perf-wakeup-sources` (`wakeup_sources_ui.rs`) using frozen Spatial Glass v2 primitives (all `spawn_blocking` calls strictly wrapped inside `async move` for `coord.spawn_scoped`). Extended `i18n.rs` proper-noun allowlist (`21` Wave E terms), `search_jump.rs` (`jump_cards_audited=108`), Omni-Ray `commands_catalog.rs` (`106` unique Studio cards; `MAX_COMMAND_PALETTE_RESULTS` raised `128 → 192` in `query_engine.rs`), and `malformed_ipc.rs` (`29/29` `OpenStudioCard` probes).
- Verified `clippy -D warnings` 0 warnings, `./check.sh --config && ./check.sh --tests` exit 0 (**`SUITES=39 TOTAL_PASSED=1032 TOTAL_FAILED=0 TOTAL_IGNORED=0`**), **8/8 `--self-test` green** (`niridesk-studio`: `max_domain_min_w=706 <= 728`, `widgets=22,743`, `zh/en=11,552`, `jump_cards_audited=108`), `0` banned P0+P1+P2 CLIs, `0` `.py` files, Zero-GTK & `0 libddcutil` clean. 3-round isolated headless Chaos Monkey (`seed=0x5E1A4D1A20260100`, `rounds=3`): **`Stage 1..5` all `passed=true`**, `3,867 ops`, `9.667 s`, `p50=0.126 ms`, `p95=4.346 ms`, `p99=7.754 ms < 16 ms`, `RSS delta=+16,276 KiB <= 24,576 KiB`, `FD delta=+0`, `SHELL_LOG_BYTES=0`, `NIRI WARNINGS=(none)` (single documented Stage 5 Vulkan swapchain-rebuild spike `79.071 ms` vs `79.980 ms` baseline; 50 ms gate left untouched).

### Native Passkeys, FIDO2 CTAP 2.1 & OpenSSH-SK Vault (Wave D)
- **Pure-Rust cryptographic vault (`niridesk-sys::passkey/`, 9 submodules, 3,294 LoC)**: Added `argon2 0.5.3` (+ 11 tiny pure-Rust deps, zero OpenSSL/C crypto) paired with `ring 0.17.14` (`ChaCha20-Poly1305`, `ES256` P-256, `Ed25519`), `mlock` + `Zeroize` `SensitiveBytes`, `PR_SET_DUMPABLE=0` hardening, AAD-bound `$XDG_DATA_HOME/niridesk/passkeys.vault` (`0o600`, `O_NOFOLLOW`), and encrypted `.ndvault` backup export/import. **Strict Anti-Goal honored**: zero reads/paths touching browser or app private login caches.
- **WebAuthn, CTAP 2.1 & OpenSSH Agent**: Implemented strict `rp_id` validation & cross-site isolation (`authenticator_make_credential`/`authenticator_get_assertion`/`verify_assertion_signature`), panic-free CTAP 2.1 binary dispatcher (`GetInfo`, `MakeCredential`, `GetAssertion`; verified with 120 malformed CBOR fuzz vectors), `SO_PEERCRED`-enforced `SshAgentServer` (`ssh-ed25519` & `sk-ssh-ed25519@openssh.com`), isolated `environment.d/62-niridesk-ssh-agent.conf`, and read-only TPM2 / HID `0xF1D0` / `/dev/uhid` / `fprintd` / Secret Service probes.
- **Screencast-blocked verification overlay & Studio Domain 8 card**: Added `niridesk-passkey` overlay (`surfaces/passkey.rs`, `daemon/passkey_events.rs`, `block-out-from "screencast"` in `layer-rules.kdl` & `theme.kdl` writer, `niridesk-ctl` labels/namespaces) and Domain 8 `"pkg-passkey-vault"` card (`passkey_vault/{mod,dialogs,vault_card}.rs`) with full `search_jump.rs`, Omni-Ray `STUDIO_SETTINGS` (`100` unique cards / `102` jump anchors), and `malformed_ipc.rs` parity.
- Verified `clippy -D warnings` 0 warnings, **`1,026` passed / `0` failed / `0` ignored**, 8/8 `--self-test` green (`niridesk-studio`: `max_domain_min_w=706 <= 728`, `zh/en=11,480`, `jump_cards_audited=102`), Zero-GTK & `0 libddcutil` clean, and 3-round isolated headless Chaos Monkey **`passed = true` (`MONKEY_RC=0`, `3,863 ops`, `9.248 s`, `p50=0.145 ms`, `p95=4.887 ms`, `p99=8.091 ms`, `max=42.715 ms < 50 ms`, `RSS delta=+11,572 KiB`, `FD delta=+0`, `0` GTK/Niri warnings)**.

### Pure-Rust Archive, TLS HTTP, TOML Validation & Native `libpulse` FFI (Wave C-3 / P2)
- **Native `libpulse` 17.x C FFI replacing `pactl` (`niridesk-sys::audio/`)**: Deleted `audio.rs` and decomposed into 6 cohesive submodules (`audio/{mod,controller,pulse_ffi,pulse_client,pulse_ops,tests}.rs`, `mod.rs = 130` LoC, every leaf `<= 659` LoC); implemented RAII `PulseSession`, native `pa_context_subscribe` event loop (mask excludes `CLIENT`, clears callback under lock before freeing sender), and migrated all `audio_profiles.rs` `pactl` callers to `audio::pulse_ops`.
- **Pure-Rust `tar` + `flate2` replacing `tar` CLI (`arch_mirrors_bundle/{bundle_export,bundle_import,tests}.rs`)**: Export writes via `O_CREAT|O_EXCL|O_NOFOLLOW` `0o600` temp file + `GzEncoder` + `tar::Builder`; import validates streaming `GzDecoder` + `tar::Archive` entries with tar-slip/symlink/duplicate/entry-count/per-file/total-uncompressed-byte guards.
- **Pure-Rust `reqwest` + `rustls` replacing `curl` (`niridesk-sys::http_client.rs`)**: Added shared scheme-pinned HTTP client builder (`http`/`https` or `https`-only across initial and redirect URLs, max 5 hops, zero `~/.curlrc` exposure) and migrated `speedtest.rs`, `aur_onboarding/deprecated_rpc.rs`, and `ai.rs` streaming SSE/NDJSON completion (cancellation, chunk limits, secret redaction).
- **Pure-Rust `toml` dev-dependency validation (`niridesk-design/src/writers/terminals_editors.rs`)**: Replaced `Command::new("python3")` `tomllib` test spawn with `toml::from_str::<toml::Value>` across all 38 Yazi theme presets and adversarial TOML cases.
- Verified `0` P0+P1+P2 banned `Command::new(...)` calls across `crates/`, **`1,020` passed / `0` failed / `0` ignored**, 8/8 `--self-test` green, Zero-GTK & `0 libddcutil` clean, and 3-round isolated headless Chaos Monkey (`3,863 ops`, `9.141 s`, `Stage 1..5` all `passed=true`, `0` crashes, `p50=0.160 ms`, `p95=4.736 ms`, `p99=8.261 ms`, `RSS delta=+4,744 KiB`, `FD delta=+0`, `0` GTK/Niri warnings; single Stage 5 swapchain-rebuild spike `max=59.005 ms` vs documented `79.980 ms` baseline, gate left untouched).

### Pure-Rust Kernel / I2C / D-Bus / Procfs / Libc Replacements (Wave C-2 / P1)
- **Pure-Rust `/dev/i2c-*` DDC/CI + `logind` brightness (`niridesk-sys::brightness/`)**: Split `1,145`-line `brightness.rs` into `brightness/{mod,ddcci,tests}.rs`; implemented VESA DDC/CI 1.1 (`I2C_SLAVE 0x37`, `VCP 0x10`, XOR checksum, `45 ms` read wait, `50 ms` pacing, `30 s` cooldown) with zero `ddcutil` CLI spawns and automatic `org.freedesktop.login1.Session.SetBrightness` fallback on sysfs `EACCES`.
- **Removed `notify-send`, `timedatectl`, `hostnamectl` spawns**: `window_rules.rs` dispatches strictly via session D-Bus `org.freedesktop.Notifications.Notify` (with updated Studio copy); `system_identity.rs` reads/writes `org.freedesktop.timedate1` and `org.freedesktop.hostname1` directly over `zbus`.
- **Pure-Rust `libc` & `/proc` & `UDisks2`**: Replaced `id -Gn` with `libc::{getpwuid_r,getgrouplist,getgrgid_r}` (`account_greeter.rs`), `getent passwd` with mutex-guarded `libc::{setpwent,getpwent,endpwent}` (`niridesk-greeter/src/session.rs`), `ss -H -tulpn` with `/proc/net/{tcp,tcp6,udp,udp6}` + `/proc/<pid>/fd` (`firewall_ports.rs`), and `lsblk` with sysfs transport discovery (`timers_smart.rs`) + `org.freedesktop.UDisks2` `GetManagedObjects` with sysfs fallback (`storage_and_packages.rs`).
- **Pure `zbus` NetworkManager governance (`dbus_services/nm_settings.rs`)**: Replaced all `nmcli` runtime calls in `net_control.rs` and `net_advanced.rs` with direct D-Bus device probing, `Settings.Connection.Update` + `Device.Reapply` live DNS switching, and UUID lifecycle/autoconnect/delete controls. Verified `0` P0+P1 banned `Command::new(...)` calls across `crates/`, **`1,019` passed / `0` failed**, and all 8 `--self-test` binaries green.

### Pure-Native Wallpaper, Capture & Hardware Recorder (Wave C-1 / P0)
- **Retired AUR wallpaper backends (`mpvpaper` / `linux-wallpaperengine`)**: Deleted `niridesk-sys/src/wallpaper_engine/{external_backends,mpv_ipc,tests/mpv_ipc}.rs`; `niridesk-stage` and `niridesk-wallpaperd` are now the sole native renderers, with Workshop scenes falling back cleanly to static previews.
- **Removed legacy CLI screenshot/clipboard fallbacks**: Stripped `select_region_slurp()`, `copy_bytes_to_wl_clipboard()`, and all `grim`/`slurp`/`satty`/`wl-copy` subprocess branches from `niridesk-sys/src/capture.rs` (missing `niridesk-capture` returns `CaptureError::MissingTool`).
- **Native hardware screen recorder (`niridesk-capture record`)**: Added `crates/niridesk-capture/src/recorder/{mod,encoder,portal}.rs` with dynamic DRM render-node discovery (`/dev/dri/renderD*` + `/sys/class/drm/*/device`), VA-API/NVENC/`libx264` selection, `ffmpeg` rawvideo `bgr0` + Pulse/PipeWire `amix` + `-movflags +faststart`, `zbus 6.6` `org.freedesktop.portal.ScreenCast` handshake, async-signal-safe `SIGINT`/`SIGTERM` finalization, `--check [--json]`, and self-test check #8 (`native_recorder_encoder_and_portal_contract`).
- Replaced `gpu-screen-recorder` with `niridesk-capture record` in `ScreenRecorderController`, Studio (`capture_record.rs`, `search_jump.rs`), Shell (`launchers.rs`, `commands_catalog.rs`), `packages.txt`, and `storage_and_packages.rs::detect_optional_tools` (`ffmpeg`). Verified `0` banned `Command::new(...)` calls across `crates/` and `1,014` passed / `0` failed (`-7` retired `mpv_ipc` tests, `+5` native recorder tests).

### 3-Tier Turnkey Bootstrap (Wave B)
- Replaced legacy 4-profile (`minimal`/`desktop`/`gaming`/`creator`) bootstrap manifests with strictly nested official-repo tiers **`lite ⊂ standard ⊂ full`** (`standard` default; 9 + 21 + 20 = 50 `pacman -Si`-verified packages, `0` AUR, `0` Python; `gpu-screen-recorder` removed from default tiers ahead of Wave C native recorder).
- Added backward-compatible alias mapping (`minimal -> lite`, `desktop -> standard`, `gaming|creator -> full`), `cups.socket` activation on `standard`/`full`, `podman-docker` vs `docker` non-interactive guard, and `~/.local/state/niridesk/bootstrap-profile.json` persistence.
- Upgraded `check.sh` (`tools/lib/check-config-{guards,suite}.sh`) to enforce `packages.txt` ↔ `tools/lib/bootstrap-render.sh` parity, zero-AUR blacklist scan, all 3 canonical dry-runs, strict target-count monotonicity (`lite < standard < full`), and all 4 legacy alias mappings.
- Added `niridesk-sys::system_ops::bootstrap_tier` (`BootstrapProfileTier`, `load_bootstrap_profile`) wired into Layer 7 of `run_seven_layer_health_audit` and Studio's `onboarding_strip` (with single-language copy audit).

### Modular Decomposition (Wave A — Zero Behavior Change)
- **Wave A-1 (`b7bac50`)**: Decomposed the top 10 `> 2,200`-line `niridesk-sys` and `niridesk-capture` monoliths into 74 cohesive submodules (`niri/`, `wireless_battery/`, `capture/overlay/`, `db/`, `dbus_services/`, `sni_tray/`, `arch_mirrors_bundle/`, `deep_kernel/`, `aur_onboarding/`, `hardware/`).
- **Wave A-2a (`e6cbcfa`)**: Decomposed 6 framework/layout modules (`gtk_css/`, `ctl/cli/`, `stage/rail/layout/`, `studio/{domains,runtime,window}/`).
- **Wave A-2b-1..3 (`fd2b049`, `4b485ac`, `f5071f5`)**: Decomposed all 15 `> 1,900`-line `niridesk-studio` domain pages into card-scoped submodules with exact `+0/+0` `tr()` / `.append()` deltas and preserved `max_domain_min_w = 706 <= 728` and `jump_cards_audited = 101`.
- **Wave A-2c (`7c691c2`)**: Decomposed `niridesk-greeter/{renderer,wayland_greeter}/` and `niridesk-lock/{renderer,wayland_locker}/` (zero `> 1,000`-line files remain in either crate; Zero-GTK `ldd` and `dumpable=false` self-tests verified).
- **Wave A-3 (`e01e191`)**: Extracted 9 shared pure-Bash libraries under `tools/lib/` (`common`, `bootstrap-{hw,render,pam}`, `check-{rust-guards,config-guards,config-suite}`, `control-{deploy,status}`), slimming `bootstrap.sh` (538), `check.sh` (267), and `control.sh` (275); all 19 scripts pass `bash -n` and `shellcheck -x -P "${root}" --severity=warning` with 0 warnings.

## [0.2.0] - 2026-12-22

### Architecture & Refactoring (Zero-Regression Split)
- **Extracted zero-GTK `crates/niridesk-backdrop/`** (5th core library, workspace now **14 crates**): deduplicated ~1,611 lines of shared Cairo / Pango / GdkPixbuf frosted-glass backdrop, 3-pass separable box blur, deterministic triangular-PDF dithering, contrast scrim halo, typography, and battery badge rendering shared by `niridesk-lock` and `niridesk-greeter`. Deliberately isolated from `niridesk-design` to avoid Cargo feature unification contaminating `niridesk-stage`.
- **Modularized top oversized files verbatim**:
  - `crates/niridesk-sys/src/system_ops/config_manager/` (`mod.rs`, `catalog.rs`, `validation.rs`, `tests.rs`)
  - `crates/niridesk-stage/src/wayland_host/` (`mod.rs`, `dispatch.rs`, `surface_ops.rs`, `smoke.rs`, `tests.rs`)
  - `crates/niridesk-shell/src/surfaces/omniray/` (split into focused `input_handlers.rs`, `preview_and_state.rs`, `tests.rs` alongside existing catalog/query/clipboard modules)
- Added [docs/ROADMAP.md](docs/ROADMAP.md) covering `v0.2.0 → v1.0.0` milestones, exit gates, and anti-goals.

### Niri 26.04+ Native Capabilities (`niridesk-ipc`, `niridesk-sys`, `niridesk-ctl`)
- **Dynamic Screencast Control (`niri-ipc 26.4.0` exact contract)**:
  - Subscribed to `CastsChanged { casts }`, `CastStartedOrChanged { cast }`, and `CastStopped { stream_id }` with `NiriLiveState.casts` keyed by `stream_id` and `StopCast` addressed by `session_id` (preventing ghost pills after stop).
  - Unknown `EventStream` variants silently map to `NiriEvent::Unknown(Value)` for forward compatibility.
  - Gated dynamic target actions strictly on `is_dynamic_target == true` and session termination strictly on `NiriCastKind::PipeWire` (`WlrScreencopy` stays read-only).
  - Added `DaemonRequest::{CastSetWindow, CastSetMonitor, CastClearTarget, CastStop, CastStopAll, WorkspaceRename, WorkspaceClearName, ToggleOverview}`.
- **Named Workspaces & Overview/Gestures KDL**:
  - Added isolated `crates/niridesk-sys/src/workspaces_config.rs` managing `niri/conf/workspaces.kdl` marker blocks (registered in `config_manager/catalog.rs`, `health_audit.rs` Layer 7 / `preserved_guards`, and `check.sh` edge KDL validation).
  - Added `OverviewSettingsKdl` & `GesturesSettingsKdl` with `niri validate -c` round-trip tests; fixed default `xcursor_theme` to `"Adwaita"` and removed hardcoded `gestures { hot-corners { off; } }`.
- **EDID 3-State Anti-Collision Monitor Selector**:
  - Added `OutputIdentityMode::{AutoEdid, Connector}`, `EdidFallbackReason`, `OutputSelectorResolution`, `is_placeholder_edid_serial`, and `NiriOutput::resolve_kdl_selector`: unique non-placeholder serial → `"<make> <model> <serial>"`; placeholder serial with unique model → `"<make> <model>"`; duplicate model without unique serial or missing EDID → connector name.
- **`niridesk-ctl` & Shell Completions**:
  - Added `cast status|window|monitor|clear|stop|stop-all`, `workspace rename|unname`, and `overview-toggle` with pure `zh_CN`/`en_US` output formatting and `bash`/`fish`/`zsh` completions.

### Shell, Stage & Omni-Ray
- **Focus-safe Screencast Quick Menu (`niridesk-cast-menu`)**: `Layer::Overlay` popup with `KeyboardMode::None` passing `last_focused_window_id` (excluding `niridesk-*` app_ids) so switching dynamic cast to the focused window never steals focus.
- **Optical Stage Cast Pill (`niridesk-stage`)**: compact cast pill with 0 footprint when `active_cast_count == 0` and 0 idle CPU ticks; emits `StageRailAction::OpenCastMenu` (`niridesk-stage` remains zero-GTK/Cairo/Pango/Pixbuf).
- **GTK4 Fallback Rail & Quick Deck**: added `cast_pill_btn` inside Center Zone (preserving exact `5/5` rail-island parity), conditional `cast_bar` in Quick Deck, zero-invalidation label/visibility guards, and compact named workspace tags.
- **Omni-Ray**: expanded `OS_ACTIONS` from `21` to **`26`** and `STUDIO_SETTINGS` from `96` to **`99`** (1:1 parity with Studio's unique cards).

### Studio (`niridesk-studio`)
- Upgraded Domain 3 `monitors_canvas.rs` with the **EDID 3-state selector UI** (`Auto EDID` / `Connector` segmented control, pure localized fallback reason subtitle, and isolated `.nd-user-content` monospace raw selector readout).
- Added Domain 3 `display-overview-gestures` (`niri_overview_gestures.rs`).
- Added Domain 3 `display-named-workspaces` (`named_workspaces_ui.rs`) with explicit dual-track UX: Persistent Named Workspaces (`conf/workspaces.kdl`) vs Active Session Temporary Rename (runtime IPC only); user workspace names tagged `.nd-user-content`.
- Added Domain 4 `capture-dynamic-cast` (`screencast_control.rs`) with live `PipeWire` / `wlr-screencopy` stream inspection, dynamic target actions, privacy rule count, and deep-jump to `notif-window-rules`.
- Passed `niridesk-studio --self-test`: `22,454` widgets, `11,403` `zh_CN` & `en_US` strings (0 violations), `max_domain_min_w = 706 <= 728`, **`jump_cards_audited = 101`** (`99` unique cards).

### Quality & Verification
- Added headless offscreen render regression test in `niridesk-backdrop/src/wallpaper.rs` (pixel determinism, dark/light variance, lock-vs-greeter gradient delta, `draw_contrast_scrim_halo` + `draw_centered_text`).
- Extended Chaos Monkey: `25/25` `OpenStudioCard` probes (covering all 3 new cards), `CastClearTarget` + balanced `ToggleOverview` probes in Stage 1.
- Added `niridesk-ctl` unit tests for `cast`, `workspace`, `overview-toggle`, pure single-language output, and completions.
- Full workspace verification: `clippy -D warnings` clean, **`1,014` passed / `0` failed / `0` ignored**, all 8 `--self-test` binaries green, strict `ldd` gates green, `0` `.py`, `0` Rule 1 violations.

### Packaging
- Bumped workspace and Arch/AUR packaging versions (`Cargo.toml`, `packaging/arch/niridesk/PKGBUILD`, `packaging/aur/niridesk-bin/{PKGBUILD,.SRCINFO}`) from `0.1.0` to `0.2.0`.

## [0.1.0] - 2026-12-22

- Initial 13-crate pure Rust 2024 + GTK4 (`>= 4.12`) + `libadwaita` (`>= 1.5` Studio only) spatial desktop baseline for `x86_64` Arch Linux (Niri `26.04+`): `niridesk-shell`, `niridesk-stage --role full`, `niridesk-studio` (11 pages), `niridesk-ctl` (5-stage Chaos Monkey + completions), `niridesk-lock`, `niridesk-wallpaperd`, `niridesk-greeter`, `niridesk-capture`, `niridesk-rgb`, 19 WCAG AAA presets (38 polarities), dynamic color field, modular `system_ops/`, `bootstrap.sh`, and Arch/AUR packaging.
