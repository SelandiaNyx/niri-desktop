//! Hardware battery sysfs aggregator, privacy-safe MPRIS metadata snapshotter,
//! shared media control hit-box geometry, and non-blocking background status worker
//! for `selandia-lock`.
//!
//! Owns:
//! - Dynamic `/sys/class/power_supply/*` laptop battery scanning & weighted aggregation
//!   (skips `scope == "Device"` peripheral batteries; returns `None` cleanly on desktops).
//! - Privacy-safe MPRIS snapshot normalization, wallpaper-daemon exclusion
//!   (`selandia_sys::is_excluded_mpris_bus_name`), Unicode-safe ellipsis truncation, and
//!   `SELANDIA_LOCK_HIDE_MEDIA` env parsing.
//! - Shared Cairo hit-box geometry (`HitRect`, `MediaHitTargets`, `MediaControlAction`)
//!   used by both `renderer.rs` and `wayland_locker.rs`.
//! - Off-thread `LockStatusWorker` running a lightweight `current_thread` Tokio runtime
//!   so MPRIS D-Bus queries and `Prev`/`PlayPause`/`Next` commands NEVER block Wayland
//!   rendering or Linux-PAM unlock.
//!
//! Does NOT own:
//! - PAM authentication, password zeroization, or `PR_SET_DUMPABLE` hardening (`security.rs`).
//! - Wayland surface locking or `wl_pointer`/`wl_keyboard` dispatch (`wayland_locker.rs`).
//! - Cairo/Pango frame painting (`renderer.rs`).
//!
//! Safety & degradation invariants:
//! - Zero hardcoded `BAT0`/`BAT1` names, zero new crates, zero background daemon RAM cost.
//! - Missing sysfs batteries, absent session D-Bus, or thread-spawn failure degrade cleanly
//!   to `None` without panicking or affecting session unlock.
//! - Never receives, inspects, or transmits password bytes or PAM state.

use std::env;
use std::fs;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use selandia_design::tr;
use selandia_ipc::{MediaCommand, UiLocale};
use selandia_sys::{
    MprisController, MprisPlaybackStatus, MprisTrackInfo, is_excluded_mpris_bus_name,
};

/// Environment variable that hides the lockscreen Now-Playing MPRIS card and skips D-Bus polling.
pub const ENV_HIDE_MEDIA: &str = "SELANDIA_LOCK_HIDE_MEDIA";

/// Default refresh interval for battery sysfs + MPRIS snapshots while locked.
const STATUS_POLL_INTERVAL: Duration = Duration::from_millis(2500);

/// Maximum character lengths for truncated MPRIS text lines inside the lockscreen card.
pub const MAX_MEDIA_TITLE_CHARS: usize = 34;
pub const MAX_MEDIA_SUBTITLE_CHARS: usize = 36;

/// Coarse charging state aggregated across all system laptop batteries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryChargeState {
    Charging,
    Discharging,
    Full,
    NotCharging,
    Unknown,
}

impl BatteryChargeState {
    fn from_sysfs(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "charging" => Self::Charging,
            "discharging" => Self::Discharging,
            "full" => Self::Full,
            "not charging" => Self::NotCharging,
            _ => Self::Unknown,
        }
    }

    fn priority(self) -> u8 {
        match self {
            Self::Charging => 4,
            Self::Discharging => 3,
            Self::Full => 2,
            Self::NotCharging => 1,
            Self::Unknown => 0,
        }
    }

    /// Return `true` when AC power is actively charging the battery.
    pub const fn is_charging(self) -> bool {
        matches!(self, Self::Charging)
    }

    /// Return `true` when the battery is critically low (`<= 20%`) and not charging.
    pub const fn is_low_warning(self, percent: u8) -> bool {
        percent <= 20 && !matches!(self, Self::Charging | Self::Full)
    }
}

/// Aggregated hardware battery snapshot read from `/sys/class/power_supply/*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatterySnapshot {
    pub percent: u8,
    pub state: BatteryChargeState,
    pub battery_count: usize,
}

impl BatterySnapshot {
    /// Format the compact tabular-numeral readout (e.g. `"84%"`).
    pub fn percent_label(&self) -> String {
        format!("{}%", self.percent.min(100))
    }

    /// Return a pure single-language charging status descriptor (`zh_CN` / `en_US`).
    pub fn status_label(&self, locale: UiLocale) -> &'static str {
        match self.state {
            BatteryChargeState::Charging => tr(locale, "正在充电", "Charging"),
            BatteryChargeState::Discharging => tr(locale, "电池供电", "On Battery"),
            BatteryChargeState::Full => tr(locale, "已充满", "Fully Charged"),
            BatteryChargeState::NotCharging => tr(locale, "已接电源", "Plugged In"),
            BatteryChargeState::Unknown => tr(locale, "电源状态", "Battery"),
        }
    }
}

/// Internal per-battery parsed sysfs record used for single/multi-battery aggregation.
struct RawBatteryEntry {
    capacity: Option<u8>,
    energy_now: Option<u64>,
    energy_full: Option<u64>,
    state: BatteryChargeState,
}

fn read_trimmed_file(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn parse_u64_file(path: &Path) -> Option<u64> {
    read_trimmed_file(path)?.parse::<u64>().ok()
}

fn parse_capacity_file(path: &Path) -> Option<u8> {
    let raw = read_trimmed_file(path)?;
    let val = raw.parse::<i64>().ok()?;
    Some(val.clamp(0, 100) as u8)
}

/// Parse all system laptop batteries under `power_supply_root` (normally `/sys/class/power_supply`).
///
/// Skips entries whose `type` is not `"Battery"` or whose `scope` is `"Device"` (wireless mice,
/// keyboards, controllers, headsets) so desktop peripherals never appear as a fake laptop battery.
/// Returns `None` cleanly on desktops or unreadable directories.
pub fn probe_system_battery_in(power_supply_root: &Path) -> Option<BatterySnapshot> {
    let entries = fs::read_dir(power_supply_root).ok()?;
    let mut batteries: Vec<RawBatteryEntry> = Vec::new();

    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(kind) = read_trimmed_file(&dir.join("type")) else {
            continue;
        };
        if !kind.eq_ignore_ascii_case("Battery") {
            continue;
        }
        // Exclude peripheral device batteries (mice, headsets, gamepads, styluses).
        if let Some(scope) = read_trimmed_file(&dir.join("scope"))
            && scope.eq_ignore_ascii_case("Device")
        {
            continue;
        }
        // Respect kernel `present` flag when reported (`0` = empty modular battery bay).
        if let Some(present) = read_trimmed_file(&dir.join("present"))
            && present == "0"
        {
            continue;
        }

        let capacity = parse_capacity_file(&dir.join("capacity"));
        // Prefer `energy_*` (µWh), falling back to `charge_*` (µAh) for capacity-weighted average.
        let energy_now = parse_u64_file(&dir.join("energy_now"))
            .or_else(|| parse_u64_file(&dir.join("charge_now")));
        let energy_full = parse_u64_file(&dir.join("energy_full"))
            .or_else(|| parse_u64_file(&dir.join("charge_full")))
            .filter(|&full| full > 0);

        // Require at least one valid percentage or energy reading so corrupt entries are skipped.
        if capacity.is_none() && (energy_now.is_none() || energy_full.is_none()) {
            continue;
        }

        let state = read_trimmed_file(&dir.join("status"))
            .map(|s| BatteryChargeState::from_sysfs(&s))
            .unwrap_or(BatteryChargeState::Unknown);

        batteries.push(RawBatteryEntry {
            capacity,
            energy_now,
            energy_full,
            state,
        });
    }

    aggregate_battery_entries(&batteries)
}

/// Probe system laptop batteries from the live Linux `/sys/class/power_supply` hierarchy.
pub fn probe_system_battery() -> Option<BatterySnapshot> {
    probe_system_battery_in(Path::new("/sys/class/power_supply"))
}

fn aggregate_battery_entries(entries: &[RawBatteryEntry]) -> Option<BatterySnapshot> {
    if entries.is_empty() {
        return None;
    }

    let mut weighted_now: u128 = 0;
    let mut weighted_full: u128 = 0;
    let mut fallback_sum: u64 = 0;
    let mut fallback_count: u64 = 0;
    let mut best_state = BatteryChargeState::Unknown;

    for b in entries {
        if b.state.priority() > best_state.priority() {
            best_state = b.state;
        }
        if let (Some(now), Some(full)) = (b.energy_now, b.energy_full)
            && full > 0
        {
            weighted_now += u128::from(now.min(full));
            weighted_full += u128::from(full);
        } else if let Some(cap) = b.capacity {
            fallback_sum += u64::from(cap.min(100));
            fallback_count += 1;
        }
    }

    let percent = if weighted_full > 0 && fallback_count == 0 {
        ((weighted_now * 100 + weighted_full / 2) / weighted_full).min(100) as u8
    } else if weighted_full > 0 {
        // Mixed entries where one exposes energy_full and another only exposes capacity:
        // average the percentage of each battery cleanly so neither is dropped.
        let mut sum: u64 = 0;
        let mut cnt: u64 = 0;
        for b in entries {
            let pct = if let (Some(now), Some(full)) = (b.energy_now, b.energy_full)
                && full > 0
            {
                ((u128::from(now.min(full)) * 100 + u128::from(full) / 2) / u128::from(full))
                    .min(100) as u64
            } else if let Some(cap) = b.capacity {
                u64::from(cap.min(100))
            } else {
                continue;
            };
            sum += pct;
            cnt += 1;
        }
        if cnt == 0 {
            return None;
        }
        ((sum + cnt / 2) / cnt).min(100) as u8
    } else {
        let avg = (fallback_sum + fallback_count / 2).checked_div(fallback_count)?;
        avg.min(100) as u8
    };

    Some(BatterySnapshot {
        percent,
        state: best_state,
        battery_count: entries.len(),
    })
}

/// Sanitized, display-ready Now-Playing snapshot sourced from `org.mpris.MediaPlayer2`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowPlayingSnapshot {
    pub bus_name: String,
    pub player_identity: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
}

impl NowPlayingSnapshot {
    /// Build a privacy-safe, wallpaper-daemon-filtered, truncated snapshot from `MprisTrackInfo`.
    /// Returns `None` for excluded wallpaper daemons or stopped players with empty titles.
    pub fn from_mpris_track(track: &MprisTrackInfo) -> Option<Self> {
        if is_excluded_mpris_bus_name(&track.bus_name)
            || is_excluded_mpris_bus_name(&track.player_identity)
        {
            return None;
        }
        if track.status == MprisPlaybackStatus::Stopped && track.title.trim().is_empty() {
            return None;
        }

        let clean_title = sanitize_and_truncate(&track.title, MAX_MEDIA_TITLE_CHARS);
        let clean_artist = sanitize_and_truncate(&track.artist, MAX_MEDIA_SUBTITLE_CHARS);
        let clean_identity =
            sanitize_and_truncate(&track.player_identity, MAX_MEDIA_SUBTITLE_CHARS);

        Some(Self {
            bus_name: track.bus_name.clone(),
            player_identity: clean_identity,
            title: clean_title,
            artist: clean_artist,
            playing: track.status == MprisPlaybackStatus::Playing,
        })
    }

    /// Return the display title, falling back cleanly to a single-language placeholder.
    pub fn display_title(&self, locale: UiLocale) -> String {
        if self.title.is_empty() {
            tr(locale, "未知曲目", "Untitled Track").to_string()
        } else {
            self.title.clone()
        }
    }

    /// Return the secondary subtitle line (artist, falling back to player identity or playback state).
    pub fn display_subtitle(&self, locale: UiLocale) -> String {
        if !self.artist.is_empty() {
            self.artist.clone()
        } else if !self.player_identity.is_empty() {
            self.player_identity.clone()
        } else if self.playing {
            tr(locale, "正在播放", "Playing").to_string()
        } else {
            tr(locale, "已暂停", "Paused").to_string()
        }
    }

    /// Return a pure single-language playback state label for accessibility/status copy checks.
    pub fn playback_state_label(&self, locale: UiLocale) -> &'static str {
        if self.playing {
            tr(locale, "正在播放", "Playing")
        } else {
            tr(locale, "已暂停", "Paused")
        }
    }
}

/// Strip control characters/newlines, collapse whitespace, and truncate to `max_chars` with `"…"`.
pub fn sanitize_and_truncate(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    let total = cleaned.chars().count();
    if total <= max_chars {
        return cleaned;
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = cleaned.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

/// Parse an env-style boolean toggle (`"1"`, `"true"`, `"yes"`, `"on"` -> `true`;
/// `"0"`, `"false"`, `"no"`, `"off"` -> `false`).
pub fn parse_env_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Resolve whether lockscreen media info should be hidden given an optional config preference
/// and the `SELANDIA_LOCK_HIDE_MEDIA` environment variable (env takes precedence when set).
pub fn resolve_hide_media_setting(config_hide_media: Option<bool>, env_value: Option<&str>) -> bool {
    if let Some(raw) = env_value
        && let Some(parsed) = parse_env_bool(raw)
    {
        return parsed;
    }
    config_hide_media.unwrap_or(false)
}

/// Check the live `SELANDIA_LOCK_HIDE_MEDIA` environment variable combined with config toggle.
pub fn is_media_hidden_from_env(config_hide_media: bool) -> bool {
    let env_val = env::var(ENV_HIDE_MEDIA).ok();
    resolve_hide_media_setting(Some(config_hide_media), env_val.as_deref())
}

/// Interactive transport actions exposed on the lockscreen Now-Playing pill & media keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaControlAction {
    Previous,
    PlayPause,
    Next,
}

impl MediaControlAction {
    /// Convert into the workspace-canonical `selandia_ipc::MediaCommand`.
    pub const fn to_media_command(self) -> MediaCommand {
        match self {
            Self::Previous => MediaCommand::Previous,
            Self::PlayPause => MediaCommand::PlayPause,
            Self::Next => MediaCommand::Next,
        }
    }
}

/// Axis-aligned bounding box in physical framebuffer pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl HitRect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    /// Return `true` when point `(px, py)` lies inside `[x, x + w] × [y, y + h]`.
    pub fn contains(&self, px: f64, py: f64) -> bool {
        self.w > 0.0
            && self.h > 0.0
            && px >= self.x
            && px <= self.x + self.w
            && py >= self.y
            && py <= self.y + self.h
    }
}

/// Exact physical-pixel hit boxes for the three media transport controls inside the frosted pill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MediaHitTargets {
    pub card: HitRect,
    pub previous: HitRect,
    pub play_pause: HitRect,
    pub next: HitRect,
}

impl MediaHitTargets {
    /// Resolve which media button (if any) contains physical point `(px, py)`.
    pub fn hit_test(&self, px: f64, py: f64) -> Option<MediaControlAction> {
        if self.previous.contains(px, py) {
            Some(MediaControlAction::Previous)
        } else if self.play_pause.contains(px, py) {
            Some(MediaControlAction::PlayPause)
        } else if self.next.contains(px, py) {
            Some(MediaControlAction::Next)
        } else {
            None
        }
    }
}

/// Immutable snapshot delivered from the background status worker to `LockerState`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockStatusSnapshot {
    pub battery: Option<BatterySnapshot>,
    pub media: Option<NowPlayingSnapshot>,
}

enum WorkerCommand {
    Media {
        cmd: MediaCommand,
        target_bus: Option<String>,
    },
    Shutdown,
}

/// Non-blocking background worker polling `/sys/class/power_supply` and (unless hidden)
/// session `org.mpris.MediaPlayer2` strictly off the Wayland/PAM hot paths.
pub struct LockStatusWorker {
    latest: Arc<Mutex<LockStatusSnapshot>>,
    cmd_tx: SyncSender<WorkerCommand>,
    join_handle: Option<JoinHandle<()>>,
}

impl LockStatusWorker {
    /// Spawn the background status worker, waking the Wayland `poll()` loop via `wakeup_write`
    /// whenever the aggregated battery or media snapshot changes.
    ///
    /// Returns `None` cleanly if spawning fails so session lock never aborts over optional chrome.
    pub fn spawn(hide_media: bool, wakeup_write: Arc<OwnedFd>) -> Option<Self> {
        // Perform a fast, zero-DBus initial sysfs battery read synchronously so the very first
        // lock frame already shows the laptop battery badge without flickering in 2.5s later.
        let initial_snapshot = LockStatusSnapshot {
            battery: probe_system_battery(),
            media: None,
        };
        let latest = Arc::new(Mutex::new(initial_snapshot));
        let latest_worker = Arc::clone(&latest);
        let (cmd_tx, cmd_rx) = mpsc::sync_channel::<WorkerCommand>(8);

        let join_handle = thread::Builder::new()
            .name("selandia-lock-status".to_string())
            .spawn(move || {
                run_status_worker_loop(hide_media, latest_worker, cmd_rx, wakeup_write);
            })
            .ok()?;

        Some(Self {
            latest,
            cmd_tx,
            join_handle: Some(join_handle),
        })
    }

    /// Read the most recent snapshot without blocking on I/O or D-Bus.
    pub fn snapshot(&self) -> LockStatusSnapshot {
        self.latest
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Queue a non-blocking MPRIS transport command (`Previous` / `PlayPause` / `Next`).
    pub fn send_media_command(&self, cmd: MediaCommand, target_bus: Option<String>) {
        let _ = self.cmd_tx.try_send(WorkerCommand::Media { cmd, target_bus });
    }
}

impl Drop for LockStatusWorker {
    fn drop(&mut self) {
        let _ = self.cmd_tx.try_send(WorkerCommand::Shutdown);
        // Never block unlock indefinitely waiting on a hung D-Bus player: detach thread cleanly.
        let _ = self.join_handle.take();
    }
}

fn write_wakeup_byte(fd: &OwnedFd) {
    let one = [1_u8];
    // SAFETY: `fd` is kept alive via `Arc<OwnedFd>`.
    unsafe {
        let _ = libc::write(fd.as_raw_fd(), one.as_ptr().cast::<libc::c_void>(), 1);
    }
}

fn publish_snapshot(
    latest: &Arc<Mutex<LockStatusSnapshot>>,
    wakeup_write: &OwnedFd,
    next: LockStatusSnapshot,
) {
    let changed = if let Ok(mut guard) = latest.lock() {
        if *guard != next {
            *guard = next;
            true
        } else {
            false
        }
    } else {
        false
    };
    if changed {
        write_wakeup_byte(wakeup_write);
    }
}

fn run_status_worker_loop(
    hide_media: bool,
    latest: Arc<Mutex<LockStatusSnapshot>>,
    cmd_rx: Receiver<WorkerCommand>,
    wakeup_write: Arc<OwnedFd>,
) {
    let rt_opt = if hide_media {
        None
    } else {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()
    };

    let mut mpris_client: Option<MprisController> = None;

    loop {
        let battery = probe_system_battery();
        let media = if hide_media {
            None
        } else if let Some(rt) = rt_opt.as_ref() {
            rt.block_on(query_active_mpris(&mut mpris_client))
        } else {
            None
        };

        publish_snapshot(&latest, &wakeup_write, LockStatusSnapshot { battery, media });

        match cmd_rx.recv_timeout(STATUS_POLL_INTERVAL) {
            Ok(WorkerCommand::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(WorkerCommand::Media { cmd, target_bus }) => {
                if !hide_media
                    && let Some(rt) = rt_opt.as_ref()
                {
                    rt.block_on(dispatch_mpris_command(
                        &mut mpris_client,
                        cmd,
                        target_bus.as_deref(),
                    ));
                    // Give the player a brief beat to emit updated metadata before immediate refresh.
                    thread::sleep(Duration::from_millis(80));
                }
                // Drain any coalesced extra commands without hanging on shutdown.
                loop {
                    match cmd_rx.try_recv() {
                        Ok(WorkerCommand::Shutdown) | Err(TryRecvError::Disconnected) => return,
                        Ok(WorkerCommand::Media {
                            cmd: extra,
                            target_bus: extra_bus,
                        }) => {
                            if !hide_media
                                && let Some(rt) = rt_opt.as_ref()
                            {
                                rt.block_on(dispatch_mpris_command(
                                    &mut mpris_client,
                                    extra,
                                    extra_bus.as_deref(),
                                ));
                            }
                        }
                        Err(TryRecvError::Empty) => break,
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

async fn ensure_mpris_client(slot: &mut Option<MprisController>) -> Option<&MprisController> {
    if slot.is_none() {
        let res = tokio::time::timeout(
            Duration::from_millis(500),
            MprisController::connect_session(),
        )
        .await;
        if let Ok(Ok(client)) = res {
            *slot = Some(client);
        }
    }
    slot.as_ref()
}

async fn query_active_mpris(slot: &mut Option<MprisController>) -> Option<NowPlayingSnapshot> {
    let client = ensure_mpris_client(slot).await?;
    let res = tokio::time::timeout(Duration::from_millis(600), client.active_track()).await;
    match res {
        Ok(Ok(Some(track))) => NowPlayingSnapshot::from_mpris_track(&track),
        Ok(Ok(None)) => None,
        Ok(Err(_)) | Err(_) => {
            // Reset broken session bus client so next tick can reconnect cleanly.
            *slot = None;
            None
        }
    }
}

async fn dispatch_mpris_command(
    slot: &mut Option<MprisController>,
    cmd: MediaCommand,
    target_bus: Option<&str>,
) {
    let Some(client) = ensure_mpris_client(slot).await else {
        return;
    };
    let safe_target = target_bus.filter(|b| !is_excluded_mpris_bus_name(b));
    let res = tokio::time::timeout(
        Duration::from_millis(500),
        client.dispatch(cmd, safe_target),
    )
    .await;
    if !matches!(res, Ok(Ok(()))) {
        *slot = None;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use selandia_design::validate_single_language_copy;

    use super::*;

    fn unique_temp_dir(prefix: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()))
    }

    fn sample_track(bus: &str, identity: &str, title: &str, artist: &str) -> MprisTrackInfo {
        MprisTrackInfo {
            bus_name: bus.to_string(),
            player_identity: identity.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            album: String::new(),
            art_url: None,
            status: MprisPlaybackStatus::Playing,
            position_us: 0,
            length_us: Some(180_000_000),
        }
    }

    #[test]
    fn battery_probe_returns_none_on_desktop_or_missing_sysfs_dir() {
        let tmp = unique_temp_dir("selandia-lock-bat-desktop");
        fs::create_dir_all(&tmp).unwrap();
        // Desktop AC adapter only (no Battery type).
        let ac = tmp.join("AC");
        fs::create_dir_all(&ac).unwrap();
        fs::write(ac.join("type"), "Mains\n").unwrap();
        fs::write(ac.join("online"), "1\n").unwrap();
        assert_eq!(probe_system_battery_in(&tmp), None);

        // Peripheral wireless mouse battery (`scope = Device`) must NOT show up as laptop battery.
        let mouse = tmp.join("hidpp_battery_0");
        fs::create_dir_all(&mouse).unwrap();
        fs::write(mouse.join("type"), "Battery\n").unwrap();
        fs::write(mouse.join("scope"), "Device\n").unwrap();
        fs::write(mouse.join("capacity"), "72\n").unwrap();
        fs::write(mouse.join("status"), "Discharging\n").unwrap();
        assert_eq!(probe_system_battery_in(&tmp), None);

        let _ = fs::remove_dir_all(&tmp);
        assert_eq!(
            probe_system_battery_in(Path::new("/nonexistent/selandia-power-supply")),
            None
        );
    }

    #[test]
    fn battery_probe_handles_single_and_non_bat0_names_and_corrupt_files() {
        let tmp = unique_temp_dir("selandia-lock-bat-single");
        let bat = tmp.join("BAT1"); // Non-BAT0 name!
        fs::create_dir_all(&bat).unwrap();
        fs::write(bat.join("type"), "Battery\n").unwrap();
        fs::write(bat.join("capacity"), "125\n").unwrap(); // clamped to 100
        fs::write(bat.join("status"), "Charging\n").unwrap();

        let bad = tmp.join("BAT_BAD");
        fs::create_dir_all(&bad).unwrap();
        fs::write(bad.join("type"), "Battery\n").unwrap();
        fs::write(bad.join("capacity"), "corrupt-data\n").unwrap();
        fs::write(bad.join("energy_now"), "abc\n").unwrap();
        fs::write(bad.join("energy_full"), "0\n").unwrap();

        let snap = probe_system_battery_in(&tmp).expect("BAT1 must be detected");
        assert_eq!(snap.percent, 100);
        assert_eq!(snap.state, BatteryChargeState::Charging);
        assert_eq!(snap.battery_count, 1);
        assert_eq!(snap.percent_label(), "100%");
        assert!(!snap.state.is_low_warning(15));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn battery_probe_weights_multi_battery_energy_and_respects_present_zero() {
        let tmp = unique_temp_dir("selandia-lock-bat-multi");
        let b0 = tmp.join("BAT0");
        let b1 = tmp.join("BAT1");
        let b2 = tmp.join("BAT2");
        fs::create_dir_all(&b0).unwrap();
        fs::create_dir_all(&b1).unwrap();
        fs::create_dir_all(&b2).unwrap();

        // 24Wh capacity, 12Wh remaining (50%) — Full
        fs::write(b0.join("type"), "Battery\n").unwrap();
        fs::write(b0.join("energy_now"), "12000000\n").unwrap();
        fs::write(b0.join("energy_full"), "24000000\n").unwrap();
        fs::write(b0.join("status"), "Full\n").unwrap();

        // 72Wh capacity, 72Wh remaining (100%) — Discharging
        fs::write(b1.join("type"), "Battery\n").unwrap();
        fs::write(b1.join("energy_now"), "72000000\n").unwrap();
        fs::write(b1.join("energy_full"), "72000000\n").unwrap();
        fs::write(b1.join("status"), "Discharging\n").unwrap();

        // Empty bay (`present = 0`) — must be ignored
        fs::write(b2.join("type"), "Battery\n").unwrap();
        fs::write(b2.join("present"), "0\n").unwrap();
        fs::write(b2.join("capacity"), "0\n").unwrap();

        // Weighted total: (12 + 72) / (24 + 72) = 84 / 96 = 87.5% -> rounds to 88%
        let snap = probe_system_battery_in(&tmp).expect("multi-battery snapshot");
        assert_eq!(snap.percent, 88);
        assert_eq!(snap.state, BatteryChargeState::Discharging);
        assert_eq!(snap.battery_count, 2);
        assert!(snap.state.is_low_warning(18));
        assert!(!snap.state.is_low_warning(25));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn battery_labels_pass_single_language_validation() {
        let snap = BatterySnapshot {
            percent: 64,
            state: BatteryChargeState::Charging,
            battery_count: 1,
        };
        for locale in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(locale, &snap.percent_label()),
                Ok(())
            );
            for state in [
                BatteryChargeState::Charging,
                BatteryChargeState::Discharging,
                BatteryChargeState::Full,
                BatteryChargeState::NotCharging,
                BatteryChargeState::Unknown,
            ] {
                let s = BatterySnapshot {
                    percent: 50,
                    state,
                    battery_count: 1,
                };
                assert_eq!(
                    validate_single_language_copy(locale, s.status_label(locale)),
                    Ok(())
                );
            }
        }
    }

    #[test]
    fn mpris_snapshot_excludes_wallpaper_daemons_and_stopped_empty_tracks() {
        let wp1 = sample_track(
            "org.mpris.MediaPlayer2.mpvpaper",
            "mpvpaper",
            "Wallpaper Video",
            "Loop",
        );
        assert_eq!(NowPlayingSnapshot::from_mpris_track(&wp1), None);

        let wp2 = sample_track(
            "org.mpris.MediaPlayer2.instance123",
            "selandia-wallpaperd",
            "Scene",
            "WE",
        );
        assert_eq!(NowPlayingSnapshot::from_mpris_track(&wp2), None);

        let mut stopped = sample_track("org.mpris.MediaPlayer2.spotify", "Spotify", "  ", "Artist");
        stopped.status = MprisPlaybackStatus::Stopped;
        assert_eq!(NowPlayingSnapshot::from_mpris_track(&stopped), None);

        let valid = sample_track(
            "org.mpris.MediaPlayer2.spotify",
            "Spotify",
            "World is Mine\n\tLive",
            "Hatsune Miku",
        );
        let snap = NowPlayingSnapshot::from_mpris_track(&valid).expect("real player allowed");
        assert_eq!(snap.title, "World is Mine Live");
        assert_eq!(snap.artist, "Hatsune Miku");
        assert!(snap.playing);
    }

    #[test]
    fn mpris_truncation_handles_multibyte_utf8_and_control_chars_safely() {
        let long_cjk = "初音未来十周年纪念交响乐现场版高清修复版超级长标题测试字符串超过三十四个字符";
        let truncated = sanitize_and_truncate(long_cjk, 12);
        assert_eq!(truncated.chars().count(), 12);
        assert!(truncated.ends_with('…'));

        assert_eq!(sanitize_and_truncate("a\n\tb   c", 20), "a b c");
        assert_eq!(sanitize_and_truncate("hello", 1), "…");
        assert_eq!(sanitize_and_truncate("hello", 0), "");

        let empty_meta = NowPlayingSnapshot {
            bus_name: "org.mpris.MediaPlayer2.mpv".into(),
            player_identity: String::new(),
            title: String::new(),
            artist: String::new(),
            playing: false,
        };
        for locale in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(locale, &empty_meta.display_title(locale)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(locale, &empty_meta.display_subtitle(locale)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(locale, empty_meta.playback_state_label(locale)),
                Ok(())
            );
        }
    }

    #[test]
    fn privacy_hide_media_toggle_honors_env_override_over_config() {
        assert!(!resolve_hide_media_setting(None, None));
        assert!(resolve_hide_media_setting(Some(true), None));
        assert!(!resolve_hide_media_setting(Some(false), None));
        assert!(resolve_hide_media_setting(Some(false), Some("1")));
        assert!(resolve_hide_media_setting(Some(false), Some("TRUE")));
        assert!(!resolve_hide_media_setting(Some(true), Some("0")));
        assert!(!resolve_hide_media_setting(Some(true), Some("false")));
        // Invalid env value falls back cleanly to config preference.
        assert!(resolve_hide_media_setting(Some(true), Some("maybe")));
    }

    #[test]
    fn media_hit_targets_dispatch_exact_button_actions() {
        let targets = MediaHitTargets {
            card: HitRect::new(100.0, 200.0, 400.0, 64.0),
            previous: HitRect::new(370.0, 218.0, 28.0, 28.0),
            play_pause: HitRect::new(406.0, 218.0, 28.0, 28.0),
            next: HitRect::new(442.0, 218.0, 28.0, 28.0),
        };
        assert_eq!(targets.hit_test(380.0, 230.0), Some(MediaControlAction::Previous));
        assert_eq!(targets.hit_test(420.0, 230.0), Some(MediaControlAction::PlayPause));
        assert_eq!(targets.hit_test(456.0, 230.0), Some(MediaControlAction::Next));
        assert_eq!(targets.hit_test(120.0, 230.0), None);
        assert_eq!(targets.hit_test(402.0, 230.0), None); // gap between buttons
        assert_eq!(MediaControlAction::Previous.to_media_command(), MediaCommand::Previous);
        assert_eq!(MediaControlAction::PlayPause.to_media_command(), MediaCommand::PlayPause);
        assert_eq!(MediaControlAction::Next.to_media_command(), MediaCommand::Next);
    }
}
