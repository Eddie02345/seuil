//! Media integration: PipeWire audio activity detection and MPRIS control
//!
//! [FR-016] A stream counts as active only while it is RUNNING with its peak
//! above the configured threshold across the configured window. Capture-side
//! and communication-class streams are excluded.
//!
//! [FR-018] Every probe is timeout-bounded. A failed or missing probe holds
//! the last known activity state and logs one persistent warning instead of
//! fabricating a stop/start edge pair. The monitor runs under a supervisor so
//! a task death is visible and the monitor restarts.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

/// Duration bound on one probe subprocess. [FR-018]
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Poll period. Two samples fit inside the default 200 ms window, and a state
/// change settles well inside NFR-001's one-second bound. [NFR-001]
const POLL_INTERVAL: Duration = Duration::from_millis(100);

#[cfg(not(test))]
use crate::config::DEFAULT_STOP_HOLD_MS;
/// The standalone media test harness includes only this module, so it uses
/// the same default value locally when the config module is absent. [FR-026]
#[cfg(test)]
const DEFAULT_STOP_HOLD_MS: u64 = 800;

/// Delay before the supervisor restarts a monitor task that died. [FR-018]
const SUPERVISOR_RESTART_DELAY: Duration = Duration::from_secs(1);

/// Upper bound on simultaneous stream taps.
///
/// Each tap is one `parec` subprocess, so the bound keeps a stream flood from
/// exhausting subprocesses. Existing taps and the first RUNNING candidates are
/// preferred when the bound is reached. [FR-016]
const MAX_TAPS: usize = 4;

/// Largest block read from one tap per poll. A 48 kHz stereo s16 stream
/// produces about 19 KB per 100 ms poll, so this drains the pipe with headroom.
const TAP_READ_BYTES: usize = 32 * 1024;

/// Duration bound on one tap read. [FR-018]
const TAP_READ_TIMEOUT: Duration = Duration::from_millis(20);
/// How long a tap may deliver no bytes before its samples count as silence.
///
/// `parec` buffers, so one poll can legitimately see no bytes while the next
/// delivers a large chunk. Reusing the last peak across that gap prevents a
/// buffering artifact from fabricating a playback stop.
const TAP_STALL_GRACE: Duration = Duration::from_millis(500);

/// Sample rate the tap requests from `parec`. [FR-016]
const TAP_SAMPLE_RATE: u32 = 48_000;

/// Channel count the tap requests from `parec`. [FR-016]
const TAP_CHANNELS: u32 = 2;

/// Media state event
#[allow(dead_code)] // Fields describe the source in logs.
#[derive(Debug, Clone)]
pub enum MediaEvent {
    /// Local audio activity started
    AudioStarted { stream_name: String },
    /// Local audio activity stopped
    AudioStopped { stream_name: String },
    /// MPRIS player state changed. MPRIS is a secondary signal and never
    /// triggers a handoff on its own. [FR-016]
    PlayerStateChanged { player_name: String, playing: bool },
    /// Gamescope gained focus for a Steam game in Gaming Mode. This is an
    /// activity hint, not proof of audio on its own; the monitor emits it only
    /// while a held game stream is present.
    GameFocus,
}

/// Runtime knobs for the activity monitor, read from config.toml. [FR-016]
#[derive(Debug, Clone, Copy)]
pub struct MediaSettings {
    /// Minimum peak in dBFS for a stream to count as active.
    pub threshold_dbfs: f32,
    /// Time the peak must stay above the threshold.
    pub window: Duration,
    /// Time below the threshold before an active stream reports a stop.
    /// [FR-026]
    pub stop_hold: Duration,
    /// Bound on one probe. [FR-018]
    pub probe_timeout: Duration,
}

impl Default for MediaSettings {
    fn default() -> Self {
        Self {
            threshold_dbfs: -60.0,
            window: Duration::from_millis(200),
            stop_hold: Duration::from_millis(DEFAULT_STOP_HOLD_MS),
            probe_timeout: PROBE_TIMEOUT,
        }
    }
}

/// One PipeWire playback stream as reported by `pactl list sink-inputs`.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamSample {
    /// Sink-input index, the handle the peak tap records. [FR-016]
    pub index: u32,
    pub state_running: bool,
    pub corked: bool,
    pub muted: bool,
    /// Largest channel gain as a linear factor; 1.0 is unity (0 dBFS).
    /// Diagnostic only: activity is decided by the measured peak.
    pub volume: f32,
    pub media_class: String,
    pub media_role: String,
    pub application_name: String,
    pub node_name: String,
    pub application_process_id: Option<u32>,
}

impl Default for StreamSample {
    fn default() -> Self {
        Self {
            index: 0,
            state_running: false,
            corked: false,
            muted: false,
            volume: 1.0,
            media_class: String::new(),
            media_role: String::new(),
            application_name: String::new(),
            node_name: String::new(),
            application_process_id: None,
        }
    }
}

impl StreamSample {
    /// Linear gain expressed in dBFS. Unity gain is 0 dBFS.
    pub fn gain_dbfs(&self) -> f32 {
        if self.volume <= 0.0 {
            f32::NEG_INFINITY
        } else {
            20.0 * self.volume.log10()
        }
    }

    /// True when this sample is a playback stream that may count as media.
    ///
    /// Capture-side sources and communication-class roles are never media
    /// activity. [FR-016]
    pub fn is_media_stream(&self) -> bool {
        let class = self.media_class.to_ascii_lowercase();
        let capture =
            class.contains("/input") || class.contains("capture") || class.contains("source");
        let role = self.media_role.to_ascii_lowercase();
        let communication =
            role.contains("communication") || role.contains("phone") || role.contains("voice");
        // Notification/alert/event sounds are transient system feedback, not
        // media playback, and must never trigger a handoff.
        let non_media_role =
            role.contains("notification") || role.contains("alert") || role.contains("event");
        // Accessibility/speech-dispatcher dummy sinks are permanently open but
        // produce no audio and can close a monitor tap without a real stream
        // ending. Never let them drive media activity.
        let app = self.application_name.to_ascii_lowercase();
        let node = self.node_name.to_ascii_lowercase();
        let dummy = app.contains("speech-dispatcher-dummy")
            || node.contains("speech-dispatcher-dummy")
            || app == "sd_dummy"
            || node == "sd_dummy";
        !capture && !communication && !non_media_role && !dummy
    }

    /// True when this playback stream belongs to a game session.
    ///
    /// A game-held stream stays active while the application is still running
    /// even through silent menus or loading screens. Recognition uses the
    /// PipeWire `Game` role, or a Steam game scope / `reaper SteamLaunch`
    /// ancestor for the stream's owning process.
    pub fn is_game_stream(&self) -> bool {
        if !self.is_media_stream() {
            return false;
        }
        let role = self.media_role.to_ascii_lowercase();
        role.contains("game")
            || self
                .application_process_id
                .is_some_and(process_is_steam_game)
    }

    /// Cheap prefilter that decides which streams get a peak tap.
    ///
    /// This never decides activity on its own; the verdict comes from the peak
    /// the tap measures. Capture-side sources and communication-class roles
    /// are never media activity. [FR-016]
    pub fn is_tap_candidate(&self) -> bool {
        self.state_running && !self.corked && !self.muted && self.is_media_stream()
    }

    /// True when a tapped stream's true peak is at or above the threshold.
    ///
    /// [FR-016] The session gain is not a dBFS ceiling: a digitally-silent
    /// stream at unity gain stays inactive, and a stream whose peak clears the
    /// threshold is active regardless of its gain.
    pub fn is_active_with_peak(&self, peak_dbfs: f32, threshold_dbfs: f32) -> bool {
        self.is_tap_candidate() && peak_dbfs >= threshold_dbfs
    }
}

/// Tracks how long the peak has stayed above the threshold. [FR-016]
#[derive(Debug, Default)]
struct ActivityWindow {
    above_since: Option<Instant>,
}

impl ActivityWindow {
    /// Returns true once the active condition has held for at least `window`.
    fn update(&mut self, above_threshold: bool, now: Instant, window: Duration) -> bool {
        if !above_threshold {
            self.above_since = None;
            return false;
        }
        let since = *self.above_since.get_or_insert(now);
        now.duration_since(since) >= window
    }
}

/// Environment override for the activity probe command.
///
/// [NFR-001] Test and debug builds let a harness point this at a script that
/// emits synthetic `pactl list sink-inputs` text, so the timed one-second
/// settling check can drive the monitor without a real audio graph. Release
/// builds ignore the override and always run `pactl`.
#[cfg(any(test, debug_assertions))]
const PROBE_COMMAND_ENV: &str = "SEUIL_MEDIA_PROBE";

/// Environment override for the stream tap command.
///
/// [NFR-001] In test and debug builds, when set, the monitor spawns this
/// script instead of `parec` and passes the stream index as its argument. The
/// script must keep writing raw little-endian s16 samples to stdout while the
/// stream is tapped, so the same monitor logic runs for silent-tab, game-audio,
/// and communication-class scenarios without a real audio graph. Release builds
/// always run `parec`.
#[cfg(any(test, debug_assertions))]
const TAP_COMMAND_ENV: &str = "SEUIL_MEDIA_TAP";

/// Longest failure reason included in a log line. [FR-018]
const MAX_FAILURE_REASON_CHARS: usize = 200;

/// Why the activity probe produced no result. [FR-018]
#[derive(Debug)]
enum ProbeFailure {
    MissingTool(&'static str),
    TimedOut(Duration),
    Failed(String),
}

/// Replaces control characters with spaces and bounds a failure reason before
/// it reaches logs. [FR-018]
fn sanitize_failure_reason(message: &str) -> String {
    let mut sanitized = String::new();
    let mut chars = 0;
    let mut last_space = false;
    for ch in message.chars() {
        if chars >= MAX_FAILURE_REASON_CHARS {
            sanitized.push_str("...");
            break;
        }
        let replacement = if ch.is_control() { ' ' } else { ch };
        if replacement == ' ' {
            if sanitized.is_empty() || last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        sanitized.push(replacement);
        chars += 1;
    }
    sanitized.trim_end().to_string()
}

impl std::fmt::Display for ProbeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingTool(tool) => write!(f, "{tool} is not installed"),
            Self::TimedOut(limit) => {
                write!(f, "the activity probe did not answer within {limit:?}")
            }
            Self::Failed(message) => write!(f, "{}", sanitize_failure_reason(message)),
        }
    }
}

/// Starts the supervised media monitor with the configured stop hold.
///
/// [FR-018] The inner monitor task runs under this supervisor. A death is
/// logged at error level and the monitor restarts after a short delay; the
/// last activity edge is not replayed on restart.
pub fn monitor_pipewire(tx: mpsc::Sender<MediaEvent>, settings: MediaSettings) {
    let stop_hold = settings.stop_hold;
    monitor_pipewire_with_stop_hold(tx, settings, stop_hold);
}

/// Starts the supervised media monitor with an explicit stop hold override.
///
/// [FR-026] Normal runs take the hold from `MediaSettings`; starts keep the
/// configured activity window unchanged.
pub fn monitor_pipewire_with_stop_hold(
    tx: mpsc::Sender<MediaEvent>,
    settings: MediaSettings,
    stop_hold: Duration,
) {
    tokio::spawn(async move {
        // [FR-018] The last activity verdict survives a monitor restart so a
        // death cannot fabricate a duplicate start or stop edge.
        let last_active = Arc::new(AtomicBool::new(false));
        loop {
            let handle = tokio::spawn(run_monitor(
                tx.clone(),
                settings,
                stop_hold,
                last_active.clone(),
            ));
            match handle.await {
                Ok(true) => break,
                Ok(false) => warn!("The media monitor stopped; restarting it"),
                Err(error) if error.is_panic() => {
                    error!("The media monitor panicked; restarting it")
                }
                Err(error) => {
                    error!("The media monitor task failed ({error}); restarting it")
                }
            }
            if tx.is_closed() {
                break;
            }
            tokio::time::sleep(SUPERVISOR_RESTART_DELAY).await;
        }
        debug!("Media monitor supervisor stopped");
    });
}

/// One monitor run. Returns true when the event receiver closed.
async fn run_monitor(
    tx: mpsc::Sender<MediaEvent>,
    settings: MediaSettings,
    stop_hold: Duration,
    last_active: Arc<AtomicBool>,
) -> bool {
    info!(
        threshold_dbfs = settings.threshold_dbfs,
        window_ms = settings.window.as_millis(),
        stop_hold_ms = stop_hold.as_millis(),
        "Starting the PipeWire activity monitor"
    );

    let mut window = ActivityWindow::default();
    let mut taps = TapPool::new();
    let mut probe_healthy = true;
    // When audio goes to a Bluetooth sink the monitor sees samples in bursts,
    // so an empty poll is normal. Only report a stop after the stream has
    // stayed below the threshold for stop_hold. [FR-026]
    let mut below_since: Option<Instant> = None;
    let mut focus_game = false;
    let mut next_focus_check = Instant::now() - Duration::from_secs(1);

    loop {
        let sampled_at = Instant::now();
        if sampled_at >= next_focus_check {
            let focused = if gamescope_session_available() {
                focused_steam_game().await
            } else {
                false
            };
            if focused
                && !focus_game
                && !tx.is_closed()
                && tx.send(MediaEvent::GameFocus).await.is_err()
            {
                return true;
            }
            focus_game = focused;
            next_focus_check = Instant::now() + Duration::from_secs(2);
        }
        match evaluate_activity(&mut taps, &settings, focus_game).await {
            Ok(reading) => {
                if !probe_healthy {
                    info!("The PipeWire activity probe recovered");
                    probe_healthy = true;
                }
                let above = reading.above || reading.game_held;
                let started = window.update(above, sampled_at, settings.window);
                let active = hold_active(
                    above,
                    started,
                    last_active.load(Ordering::Relaxed),
                    &mut below_since,
                    sampled_at,
                    stop_hold,
                );
                if active != last_active.load(Ordering::Relaxed) {
                    last_active.store(active, Ordering::Relaxed);
                    let stream_name = if reading.game_held {
                        "steam_game"
                    } else {
                        "pipewire"
                    };
                    let event = if active {
                        MediaEvent::AudioStarted {
                            stream_name: stream_name.into(),
                        }
                    } else {
                        MediaEvent::AudioStopped {
                            stream_name: stream_name.into(),
                        }
                    };
                    if tx.send(event).await.is_err() {
                        return true;
                    }
                }
            }
            Err(failure) => {
                // [FR-018] Hold the last known state. The window is frozen, not
                // reset, so a recovered probe cannot turn one continuous state
                // into a stop/start edge pair.
                if probe_healthy {
                    probe_healthy = false;
                    warn!(
                        reason = %failure,
                        "The PipeWire activity probe failed; holding the last known state"
                    );
                }
            }
        }

        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Applies the start window and stop hold to one sample.
///
/// [FR-026|NFR-008] A start needs the full activity window. Once active, a
/// below-threshold sample holds the active verdict for `stop_hold`, so a bursty
/// Bluetooth sink does not flap Streaming/Idle. A stop edge fires on the first
/// sample after the hold expires, bounding stop settling to `stop_hold` plus
/// one poll interval.
fn hold_active(
    above: bool,
    started: bool,
    was_active: bool,
    below_since: &mut Option<Instant>,
    now: Instant,
    stop_hold: Duration,
) -> bool {
    if above {
        *below_since = None;
    }
    if started {
        return true;
    }
    if !was_active {
        return false;
    }
    if above {
        return true;
    }
    let since = *below_since.get_or_insert(now);
    now.duration_since(since) < stop_hold
}

/// Lists the streams, then measures the true peak of each tapped stream.
///
/// [FR-016] The activity verdict is peak-based: a stream counts only when its
/// measured peak stays above the threshold across the window.
async fn evaluate_activity(
    taps: &mut TapPool,
    settings: &MediaSettings,
    focus_game: bool,
) -> std::result::Result<ActivityReading, ProbeFailure> {
    let streams = probe_sink_inputs(settings.probe_timeout).await?;
    taps.is_active(&streams, settings, focus_game).await
}

/// One activity probe: audible media and whether a held game stream is present.
#[derive(Debug, Clone, Copy, Default)]
struct ActivityReading {
    above: bool,
    game_held: bool,
}

/// Runs the activity probe with a timeout. [FR-018]
async fn probe_sink_inputs(
    timeout: Duration,
) -> std::result::Result<Vec<StreamSample>, ProbeFailure> {
    #[cfg(any(test, debug_assertions))]
    {
        if let Ok(path) = std::env::var(PROBE_COMMAND_ENV)
            && !path.trim().is_empty()
        {
            let mut command = tokio::process::Command::new(path);
            command.arg("sink-inputs");
            return run_probe_command(command, timeout).await;
        }
    }
    let mut command = tokio::process::Command::new("pactl");
    command.args(["list", "sink-inputs"]);
    run_probe_command(command, timeout).await
}

/// Runs one probe command with the C locale and parses its stream listing.
async fn run_probe_command(
    mut command: tokio::process::Command,
    timeout: Duration,
) -> std::result::Result<Vec<StreamSample>, ProbeFailure> {
    // [FR-038] Force the C locale so pactl field names stay parseable on any
    // user locale. Drop LANGUAGE too: GNU gettext gives it precedence over
    // LC_ALL. The probe override sees the same environment.
    command.env("LC_ALL", "C").env_remove("LANGUAGE");
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| ProbeFailure::TimedOut(timeout))?
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => ProbeFailure::MissingTool("pactl"),
            _ => ProbeFailure::Failed(error.to_string()),
        })?;

    let stderr = String::from_utf8_lossy(&output.stderr);
    let lowered = stderr.to_ascii_lowercase();
    // PipeWire can be down while pactl still exits zero; treat a connection
    // failure as an unhealthy probe rather than an empty stream list.
    if !output.status.success()
        || lowered.contains("connection failure")
        || lowered.contains("failed to connect")
    {
        let reason = if stderr.trim().is_empty() {
            format!("pactl exited with {}", output.status)
        } else {
            stderr.trim().to_string()
        };
        return Err(ProbeFailure::Failed(reason));
    }

    Ok(parse_sink_inputs(&String::from_utf8_lossy(&output.stdout)))
}

/// Parses the text form of `pactl list sink-inputs`.
fn parse_sink_inputs(text: &str) -> Vec<StreamSample> {
    let mut samples = Vec::new();
    let mut current: Option<StreamSample> = None;
    let mut state_seen = false;

    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("Sink Input #") {
            if let Some(sample) = current.take() {
                samples.push(finish_sample(sample, state_seen));
            }
            current = Some(StreamSample {
                index: value.trim().parse().unwrap_or(0),
                ..StreamSample::default()
            });
            state_seen = false;
            continue;
        }
        let Some(sample) = current.as_mut() else {
            continue;
        };

        if let Some(value) = trimmed.strip_prefix("State:") {
            // [FR-026] An explicit State is honored; any non-RUNNING value is
            // inactive.
            sample.state_running = value.trim().eq_ignore_ascii_case("RUNNING");
            state_seen = true;
        } else if let Some(value) = trimmed.strip_prefix("Corked:") {
            // [FR-026] Corked means paused, so it never counts as active media.
            sample.corked = value.trim().eq_ignore_ascii_case("yes");
        } else if let Some(value) = trimmed.strip_prefix("Mute:") {
            sample.muted = value.trim().eq_ignore_ascii_case("yes");
        } else if let Some(value) = trimmed.strip_prefix("Volume:") {
            if let Some(volume) = parse_volume(value) {
                sample.volume = volume;
            }
        } else if let Some(value) = trimmed.strip_prefix("media.class =") {
            sample.media_class = unquote(value);
        } else if let Some(value) = trimmed.strip_prefix("media.role =") {
            sample.media_role = unquote(value);
        } else if let Some(value) = trimmed.strip_prefix("application.name =") {
            sample.application_name = unquote(value);
        } else if let Some(value) = trimmed.strip_prefix("node.name =") {
            sample.node_name = unquote(value);
        } else if let Some(value) = trimmed.strip_prefix("application.process.id =") {
            sample.application_process_id = unquote(value).parse::<u32>().ok();
        }
    }

    if let Some(sample) = current {
        samples.push(finish_sample(sample, state_seen));
    }
    samples
}

/// Completes one parsed stream.
///
/// [FR-026] PipeWire's `pactl` omits the `State:` line. An absent State defaults
/// to running; an explicit State is kept as parsed. An uncorked stream is then
/// the best available "may be playing" signal, and the measured peak decides
/// activity, so an idle but uncorked stream stays silent.
fn finish_sample(mut sample: StreamSample, state_seen: bool) -> StreamSample {
    if !state_seen {
        sample.state_running = true;
    }
    sample
}

/// Reads the largest channel percentage from a `Volume:` line as a factor.
fn parse_volume(value: &str) -> Option<f32> {
    let mut loudest: Option<f32> = None;
    for token in value.split_whitespace() {
        if let Some(percent) = token.strip_suffix('%')
            && let Ok(percent) = percent.parse::<f32>()
        {
            let gain = percent / 100.0;
            loudest = Some(loudest.map_or(gain, |current| current.max(gain)));
        }
    }
    loudest
}

/// Strips the surrounding quotes from a pactl property value.
fn unquote(value: &str) -> String {
    value.trim().trim_matches('"').to_string()
}

/// Reads the Gamescope session environment file when Gaming Mode is active.
fn gamescope_display() -> Option<String> {
    if let Ok(display) = std::env::var("SEUIL_GAMESCOPE_DISPLAY")
        && !display.trim().is_empty()
    {
        return Some(display);
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    let environment = PathBuf::from(runtime).join("gamescope-environment");
    let text = std::fs::read_to_string(environment).ok()?;
    text.lines().find_map(|line| {
        line.strip_prefix("DISPLAY=")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })
}

fn gamescope_session_available() -> bool {
    gamescope_display().is_some()
}

/// True when Gamescope currently reports a focused Steam game (not the Steam UI).
async fn focused_steam_game() -> bool {
    let Some(display) = gamescope_display() else {
        return false;
    };
    let command = tokio::process::Command::new("xprop")
        .args([
            "-display",
            &display,
            "-root",
            "GAMESCOPE_FOCUSED_APP_GFX",
            "GAMESCOPE_FOCUSED_APP",
        ])
        .kill_on_drop(true)
        .output();
    let output = match tokio::time::timeout(Duration::from_millis(300), command).await {
        Ok(Ok(output)) if output.status.success() => output.stdout,
        Ok(Ok(output)) => {
            debug!(
                status = %output.status,
                "Gamescope focus probe failed"
            );
            return false;
        }
        Ok(Err(error)) => {
            debug!(%error, "Gamescope focus probe unavailable");
            return false;
        }
        Err(_) => {
            debug!("Gamescope focus probe timed out");
            return false;
        }
    };
    parse_xprop_focused_game(&String::from_utf8_lossy(&output)).is_some()
}

/// Extracts the focused Steam app ID from xprop output; ID 769 is Steam UI.
fn parse_xprop_focused_game(output: &str) -> Option<u64> {
    let mut focused = None;
    let mut focused_gfx = None;
    for line in output.lines() {
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let Ok(value) = value.trim().parse::<u64>() else {
            continue;
        };
        if name.trim_start().starts_with("GAMESCOPE_FOCUSED_APP_GFX") {
            focused_gfx = Some(value);
        } else if name.trim_start().starts_with("GAMESCOPE_FOCUSED_APP") {
            focused = Some(value);
        }
    }
    let valid = |value: u64| value != 0 && value != 769;
    focused_gfx
        .filter(|value| valid(*value))
        .or_else(|| focused.filter(|value| valid(*value)))
}

/// True when the PID belongs to a Steam-launched game process tree.
fn process_is_steam_game(pid: u32) -> bool {
    if pid == 0 || pid == u32::MAX {
        return false;
    }
    if let Ok(cgroup) = std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
        && cgroup_is_steam_game(&cgroup)
    {
        return true;
    }
    if let Ok(environ) = std::fs::read(format!("/proc/{pid}/environ"))
        && environ_has_steam_game(&environ)
    {
        return true;
    }
    let mut current = pid;
    for _ in 0..12 {
        let Some(parent) = proc_ppid(current) else {
            break;
        };
        if parent <= 1 || parent == current {
            break;
        }
        if let Ok(cmdline) = std::fs::read(format!("/proc/{parent}/cmdline"))
            && cmdline_indicates_steam_launch(&cmdline)
        {
            return true;
        }
        current = parent;
    }
    false
}

fn cgroup_is_steam_game(cgroup: &str) -> bool {
    cgroup.lines().any(|line| {
        line.split('/')
            .any(|part| part.starts_with("app-steam-app") && part.ends_with(".scope"))
    })
}

fn cmdline_indicates_steam_launch(cmdline: &[u8]) -> bool {
    let text = String::from_utf8_lossy(cmdline);
    text.contains("reaper") && text.contains("SteamLaunch") && text.contains("AppId=")
}

fn environ_has_steam_game(environ: &[u8]) -> bool {
    environ.split(|byte| *byte == 0).any(|entry| {
        let text = String::from_utf8_lossy(entry);
        ["SteamAppId=", "SteamGameId=", "STEAM_COMPAT_APP_ID="]
            .iter()
            .any(|prefix| {
                text.strip_prefix(prefix)
                    .is_some_and(|value| !value.is_empty() && value != "0")
            })
    })
}

fn proc_ppid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rsplit_once(')')?.1.trim_start();
    after_comm.split_whitespace().nth(1)?.parse::<u32>().ok()
}

/// Owns the live peak taps and reconciles them with the stream listing.
///
/// [FR-016] One tap records one playback stream. Taps open for the first
/// RUNNING candidates up to [`MAX_TAPS`], survive across polls, and close when
/// their stream leaves the listing or stops being a candidate.
struct TapPool {
    taps: HashMap<u32, StreamTap>,
    cap_logged: bool,
}

impl TapPool {
    fn new() -> Self {
        Self {
            taps: HashMap::new(),
            cap_logged: false,
        }
    }

    /// Reconciles taps with the listing and returns whether any tapped stream
    /// is currently above the configured peak threshold, plus whether a game
    /// currently holds an eligible stream open. [FR-016]
    async fn is_active(
        &mut self,
        streams: &[StreamSample],
        settings: &MediaSettings,
        focus_game: bool,
    ) -> std::result::Result<ActivityReading, ProbeFailure> {
        let candidates: Vec<&StreamSample> = streams
            .iter()
            .filter(|stream| stream.is_tap_candidate())
            .collect();
        let candidate_indices: HashSet<u32> =
            candidates.iter().map(|stream| stream.index).collect();
        let game_held = candidates.iter().any(|stream| stream.is_game_stream())
            || (focus_game && !candidates.is_empty());

        // Existing taps stay while their stream is still a candidate; the rest
        // are killed and dropped so no subprocess outlives its stream.
        self.taps.retain(|index, tap| {
            if candidate_indices.contains(index) {
                true
            } else {
                tap.close();
                false
            }
        });

        // Fill the remaining slots in listing order, so already-tapped streams
        // and the first RUNNING candidates win under a flood.
        for stream in &candidates {
            if self.taps.len() >= MAX_TAPS {
                break;
            }
            if let std::collections::hash_map::Entry::Vacant(entry) = self.taps.entry(stream.index)
            {
                entry.insert(StreamTap::spawn(stream)?);
            }
        }

        let capped = candidates.len() > self.taps.len();
        if capped {
            if !self.cap_logged {
                debug!(
                    max_taps = MAX_TAPS,
                    candidates = candidates.len(),
                    "Tap limit reached; extra playback streams are not measured"
                );
                self.cap_logged = true;
            }
        } else {
            self.cap_logged = false;
        }

        let indices: Vec<u32> = self.taps.keys().copied().collect();
        let mut above = false;
        for index in indices {
            let peak = match self.taps.get_mut(&index) {
                Some(tap) => tap.sample_peak_dbfs().await,
                None => continue,
            };
            match peak {
                Ok(peak) => {
                    if let Some(stream) = streams.iter().find(|stream| stream.index == index) {
                        above |= stream.is_active_with_peak(peak, settings.threshold_dbfs);
                    }
                }
                Err(failure) => {
                    // A single stream tap closing must not blind the monitor to
                    // other streams. Drop it and continue; the next tick can
                    // respawn it if the stream is still listed.
                    if let Some(mut tap) = self.taps.remove(&index) {
                        tap.close();
                    }
                    debug!(
                        stream_index = index,
                        %failure,
                        "Stream tap failed; continuing with the remaining streams"
                    );
                }
            }
        }
        Ok(ActivityReading { above, game_held })
    }
}

/// One live `parec` tap over a playback stream.
struct StreamTap {
    index: u32,
    child: tokio::process::Child,
    stdout: Option<tokio::process::ChildStdout>,
    read_buf: Vec<u8>,
    /// Bytes that did not complete an s16 sample on the previous read.
    pending: Vec<u8>,
    /// Peak from the most recent read that returned bytes.
    last_peak: f32,
    /// When the most recent read returned bytes.
    last_data_at: Option<Instant>,
}

impl StreamTap {
    /// Spawns a tap for `stream` and starts reading its raw samples. [FR-016]
    fn spawn(stream: &StreamSample) -> std::result::Result<Self, ProbeFailure> {
        let (mut command, tool) = tap_command(stream.index);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => ProbeFailure::MissingTool(tool),
            _ => ProbeFailure::Failed(error.to_string()),
        })?;
        let stdout = child.stdout.take();
        debug!(
            stream_index = stream.index,
            gain_dbfs = stream.gain_dbfs(),
            "Opened a stream tap"
        );
        Ok(Self {
            index: stream.index,
            child,
            stdout,
            read_buf: vec![0u8; TAP_READ_BYTES],
            pending: Vec::new(),
            last_peak: f32::NEG_INFINITY,
            last_data_at: None,
        })
    }

    /// Reads the samples that arrived since the last poll and returns their
    /// peak in dBFS. [FR-016]
    async fn sample_peak_dbfs(&mut self) -> std::result::Result<f32, ProbeFailure> {
        let last_peak = self.last_peak;
        let last_data_at = self.last_data_at;
        let Some(stdout) = self.stdout.as_mut() else {
            return Err(ProbeFailure::Failed(
                "the stream tap has no output pipe".into(),
            ));
        };
        let read =
            match tokio::time::timeout(TAP_READ_TIMEOUT, stdout.read(&mut self.read_buf)).await {
                Ok(Ok(0)) => {
                    return Err(ProbeFailure::Failed(format!(
                        "the stream tap for #{} closed its output",
                        self.index
                    )));
                }
                Ok(Ok(read)) => read,
                Ok(Err(error)) => return Err(ProbeFailure::Failed(error.to_string())),
                // No bytes yet is a buffering gap, not silence. Reuse the last
                // peak briefly so a bursty tap cannot fabricate a stop edge.
                Err(_) => {
                    return Ok(match last_data_at {
                        Some(at) if at.elapsed() <= TAP_STALL_GRACE => last_peak,
                        _ => f32::NEG_INFINITY,
                    });
                }
            };
        self.pending.extend_from_slice(&self.read_buf[..read]);
        let complete = self.pending.len() - self.pending.len() % 2;
        if complete == 0 {
            return Ok(match last_data_at {
                Some(at) if at.elapsed() <= TAP_STALL_GRACE => last_peak,
                _ => f32::NEG_INFINITY,
            });
        }
        let peak = peak_dbfs(&self.pending[..complete]);
        self.pending.drain(..complete);
        self.last_peak = peak;
        self.last_data_at = Some(Instant::now());
        Ok(peak)
    }

    /// Stops the tap. `kill_on_drop` covers the drop path; this closes early.
    fn close(&mut self) {
        self.stdout.take();
        if let Err(error) = self.child.start_kill() {
            debug!(
                stream_index = self.index,
                %error,
                "Could not stop the stream tap"
            );
        }
    }
}

/// Builds the tap command for one stream index and names the tool for errors.
///
/// In test and debug builds `SEUIL_MEDIA_TAP` replaces `parec`; release builds
/// always run `parec`. [NFR-001]
fn tap_command(index: u32) -> (tokio::process::Command, &'static str) {
    #[cfg(any(test, debug_assertions))]
    {
        if let Ok(path) = std::env::var(TAP_COMMAND_ENV)
            && !path.trim().is_empty()
        {
            let mut command = tokio::process::Command::new(path);
            command.arg(index.to_string());
            return (command, "the stream tap command");
        }
    }
    let mut command = tokio::process::Command::new("parec");
    command.args([
        format!("--monitor-stream={index}"),
        "--raw".to_string(),
        "--format=s16le".to_string(),
        format!("--rate={TAP_SAMPLE_RATE}"),
        format!("--channels={TAP_CHANNELS}"),
    ]);
    (command, "parec")
}

/// Peak amplitude of little-endian signed 16-bit samples as dBFS.
///
/// Full scale is 0 dBFS and digital silence is `-inf` dBFS. [FR-016]
fn peak_dbfs(samples_le: &[u8]) -> f32 {
    let peak = samples_le
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u32::from(i16::from_le_bytes(*pair).unsigned_abs()))
        .max()
        .unwrap_or(0);
    if peak == 0 {
        f32::NEG_INFINITY
    } else {
        20.0 * (peak as f32 / 32768.0).log10()
    }
}

/// Control MPRIS media players
pub struct MprisController;

/// Result of a pause request across every MPRIS player. [FR-019]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PauseOutcome {
    pub attempted: usize,
    pub failed: usize,
}

impl PauseOutcome {
    /// True when every player that was asked to pause accepted it.
    pub fn succeeded(&self) -> bool {
        self.failed == 0
    }
}

impl MprisController {
    /// Pause all active MPRIS players.
    ///
    /// [FR-019] The caller gets a per-player failure count so a release reply
    /// can report a pause that did not take effect instead of claiming success.
    pub async fn pause_all() -> Result<PauseOutcome> {
        info!("Pausing all MPRIS players");

        let players = mpris::PlayerFinder::new()
            .map_err(|e| anyhow::anyhow!("Failed to find MPRIS players: {}", e))?;

        let all_players = players
            .find_all()
            .map_err(|e| anyhow::anyhow!("Failed to enumerate MPRIS players: {}", e))?;

        let mut outcome = PauseOutcome {
            attempted: all_players.len(),
            failed: 0,
        };
        for player in &all_players {
            match player.pause() {
                Ok(()) => debug!("Paused MPRIS player: {}", player.identity()),
                Err(e) => {
                    outcome.failed += 1;
                    warn!("Failed to pause {}: {}", player.identity(), e);
                }
            }
        }

        if outcome.failed > 0 {
            warn!(
                attempted = outcome.attempted,
                failed = outcome.failed,
                "Some MPRIS players did not pause"
            );
        }
        Ok(outcome)
    }

    /// Resume all paused MPRIS players
    #[allow(dead_code)] // Symmetric helper for future resume-on-return flows.
    pub async fn resume_all() -> Result<()> {
        info!("Resuming all MPRIS players");

        let players = mpris::PlayerFinder::new()
            .map_err(|e| anyhow::anyhow!("Failed to find MPRIS players: {}", e))?;

        let all_players = players
            .find_all()
            .map_err(|e| anyhow::anyhow!("Failed to enumerate MPRIS players: {}", e))?;

        for player in &all_players {
            match player.play() {
                Ok(()) => debug!("Resumed MPRIS player: {}", player.identity()),
                Err(e) => warn!("Failed to resume {}: {}", player.identity(), e),
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(state_running: bool, muted: bool, volume: f32) -> StreamSample {
        StreamSample {
            index: 1,
            state_running,
            muted,
            volume,
            media_class: "Stream/Output/Audio".into(),
            media_role: "Music".into(),
            ..StreamSample::default()
        }
    }

    #[test]
    fn muted_stream_is_not_active() {
        let muted = sample(true, true, 1.0);
        assert!(!muted.is_tap_candidate());
        assert!(!muted.is_active_with_peak(0.0, -60.0));
    }

    #[test]
    fn silent_peak_is_not_active() {
        // [FR-016] Unity session gain does not make a digitally-silent stream
        // active; the measured peak decides.
        let stream = sample(true, false, 1.0);
        assert!(stream.is_tap_candidate());
        assert!(!stream.is_active_with_peak(f32::NEG_INFINITY, -60.0));
        assert!(!stream.is_active_with_peak(-61.0, -60.0));
        assert!(stream.is_active_with_peak(-60.0, -60.0));
        assert!(stream.is_active_with_peak(-6.0, -60.0));
    }

    #[test]
    fn tap_candidates_require_a_playable_stream() {
        // [FR-016] The cheap gates decide which streams get a tap, not activity.
        let running = sample(true, false, 1.0);
        assert!(running.is_tap_candidate());
        let corked = StreamSample {
            corked: true,
            ..running.clone()
        };
        let paused = StreamSample {
            state_running: false,
            ..running.clone()
        };
        assert!(!corked.is_tap_candidate());
        assert!(!paused.is_tap_candidate());
    }

    #[test]
    fn peak_is_measured_from_raw_s16le_samples() {
        // [FR-016] Digital silence, full scale, and half scale in dBFS.
        assert_eq!(peak_dbfs(&[0, 0, 0, 0]), f32::NEG_INFINITY);
        // 0x7fff is full scale and -32768 is also full scale.
        assert!(peak_dbfs(&[0xff, 0x7f]).abs() < 0.001);
        assert!(peak_dbfs(&[0x00, 0x80, 0x00, 0x00]).abs() < 0.001);
        // 0x4000 is half scale, about -6.02 dBFS.
        assert!((peak_dbfs(&[0x00, 0x40]) + 6.02).abs() < 0.05);
    }

    #[test]
    fn capture_and_communication_streams_are_excluded() {
        let capture = StreamSample {
            media_class: "Stream/Input/Audio".into(),
            ..sample(true, false, 1.0)
        };
        let communication = StreamSample {
            media_role: "Communication".into(),
            ..sample(true, false, 1.0)
        };
        assert!(!capture.is_media_stream());
        assert!(!communication.is_media_stream());
        assert!(sample(true, false, 1.0).is_media_stream());
    }

    #[test]
    fn activity_needs_the_whole_window() {
        let start = Instant::now();
        let window = Duration::from_millis(200);
        let mut activity = ActivityWindow::default();
        assert!(!activity.update(true, start, window));
        assert!(!activity.update(true, start + Duration::from_millis(100), window));
        assert!(activity.update(true, start + window, window));
    }

    #[test]
    fn a_dip_resets_the_activity_window() {
        let start = Instant::now();
        let window = Duration::from_millis(200);
        let mut activity = ActivityWindow::default();
        assert!(!activity.update(true, start, window));
        assert!(!activity.update(false, start + Duration::from_millis(100), window));
        assert!(!activity.update(true, start + Duration::from_millis(150), window));
    }

    #[test]
    fn parses_process_identity_and_filters_non_media_roles() {
        let text = "\
Sink Input #88
\tCorked: no
\tMute: no
\tProperties:
\t\tapplication.name = \"speech-dispatcher-dummy\"
\t\tnode.name = \"speech-dispatcher-dummy\"
\t\tapplication.process.id = \"1234\"
\t\tmedia.class = \"Stream/Output/Audio\"
\t\tmedia.role = \"music\"
Sink Input #99
\tState: RUNNING
\tCorrupted: no
\tMute: no
\tProperties:
\t\tapplication.name = \"Firefox\"
\t\tapplication.process.id = \"4321\"
\t\tmedia.class = \"Stream/Output/Audio\"
\t\tmedia.role = \"Notification\"
";
        let samples = parse_sink_inputs(text);
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].application_process_id, Some(1234));
        assert!(!samples[0].is_tap_candidate(), "dummy sink is filtered");
        assert!(
            !samples[1].is_media_stream(),
            "notification role is not media"
        );
        assert!(
            !samples[1].is_tap_candidate(),
            "notification role is filtered"
        );
        assert_eq!(samples[1].application_process_id, Some(4321));
    }

    #[test]
    fn steam_game_process_markers_are_recognized() {
        assert!(cgroup_is_steam_game(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-steam-app413150-1234.scope"
        ));
        assert!(!cgroup_is_steam_game(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.mozilla.firefox-1.scope"
        ));
        assert!(cmdline_indicates_steam_launch(
            b"reaper\0SteamLaunch\0AppId=413150\0--\0game\0"
        ));
        assert!(!cmdline_indicates_steam_launch(b"firefox\0"));
        assert!(environ_has_steam_game(
            b"SteamAppId=413150\0PATH=/usr/bin\0"
        ));
        assert!(!environ_has_steam_game(b"SteamAppId=0\0"));
    }

    #[test]
    fn gamescope_xprop_focus_ignores_steam_ui() {
        assert_eq!(
            parse_xprop_focused_game(
                "GAMESCOPE_FOCUSED_APP(CARDINAL) = 769\nGAMESCOPE_FOCUSED_APP_GFX(CARDINAL) = 413150\n"
            ),
            Some(413150)
        );
        assert_eq!(
            parse_xprop_focused_game("GAMESCOPE_FOCUSED_APP(CARDINAL) = 413150\n"),
            Some(413150)
        );
        assert_eq!(
            parse_xprop_focused_game(
                "GAMESCOPE_FOCUSED_APP(CARDINAL) = 769\nGAMESCOPE_FOCUSED_APP_GFX(CARDINAL) = 769\n"
            ),
            None
        );
        assert_eq!(parse_xprop_focused_game("not X11 output"), None);
    }

    #[test]
    fn parses_sink_inputs_with_class_and_role() {
        let text = "\
Sink Input #12
\tState: RUNNING
\tCorked: no
\tMute: no
\tVolume: front-left: 65536 / 100% / 0.00 dB,   front-right: 32768 / 50% / -6.02 dB
\tProperties:
\t\tmedia.class = \"Stream/Output/Audio\"
\t\tmedia.role = \"Game\"
";
        let samples = parse_sink_inputs(text);
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].index, 12);
        assert!(samples[0].state_running);
        assert!(!samples[0].muted);
        assert!((samples[0].volume - 1.0).abs() < f32::EPSILON);
        assert_eq!(samples[0].media_class, "Stream/Output/Audio");
        assert_eq!(samples[0].media_role, "Game");
    }

    #[test]
    fn pipewire_streams_without_a_state_line_are_tap_candidates() {
        // PipeWire's pactl omits `State:`; the uncorked stream must still be
        // tapped so the peak can decide whether audio is playing.
        let text = "\
Sink Input #7
\tCorked: no
\tMute: no
\tProperties:
\t\tmedia.class = \"Stream/Output/Audio\"
\t\tmedia.role = \"Music\"
";
        let samples = parse_sink_inputs(text);
        assert_eq!(samples.len(), 1);
        assert!(samples[0].state_running);
        assert!(samples[0].is_tap_candidate());

        let corked = text.replace("Corked: no", "Corked: yes");
        let samples = parse_sink_inputs(&corked);
        assert!(!samples[0].is_tap_candidate());
    }

    #[test]
    fn explicit_non_running_state_overrides_the_absent_state_default() {
        // [FR-026] An absent State defaults to running, but an explicit
        // SUSPENDED or IDLE state is honored as inactive.
        for state in ["SUSPENDED", "IDLE", "RUNNING"] {
            let text = format!(
                "\
Sink Input #8
\tState: {state}
\tCorked: no
\tMute: no
\tProperties:
\t\tmedia.class = \"Stream/Output/Audio\"
\t\tmedia.role = \"Music\"
"
            );
            let samples = parse_sink_inputs(&text);
            assert_eq!(samples.len(), 1);
            assert_eq!(
                samples[0].is_tap_candidate(),
                state == "RUNNING",
                "State: {state} must be classified correctly"
            );
        }
    }

    #[test]
    fn corked_stream_is_paused_even_without_a_state_line() {
        // [FR-026] Corked: yes maps to paused, so it never counts as active
        // media even when the State line is absent (PipeWire) or RUNNING.
        for state in [None, Some("RUNNING")] {
            let state_line = state
                .map(|value| format!("\tState: {value}\n"))
                .unwrap_or_default();
            let text = format!(
                "\
Sink Input #9
{state_line}\tCorked: yes
\tMute: no
\tProperties:
\t\tmedia.class = \"Stream/Output/Audio\"
\t\tmedia.role = \"Music\"
"
            );
            let samples = parse_sink_inputs(&text);
            assert_eq!(samples.len(), 1);
            assert!(samples[0].corked);
            assert!(!samples[0].is_tap_candidate());
            assert!(!samples[0].is_active_with_peak(0.0, -60.0));
        }
    }

    #[test]
    fn starts_keep_the_window_and_stops_hold_for_stop_hold() {
        // [FR-026|NFR-008] A start needs the full 200 ms window. Once active, a
        // below-threshold sample holds activity until stop_hold expires.
        let t0 = Instant::now();
        let window = Duration::from_millis(200);
        let hold = Duration::from_millis(800);
        let mut activity = ActivityWindow::default();
        let mut below_since = None;

        assert!(!hold_active(
            true,
            activity.update(true, t0, window),
            false,
            &mut below_since,
            t0,
            hold,
        ));
        assert!(!hold_active(
            true,
            activity.update(true, t0 + Duration::from_millis(100), window),
            false,
            &mut below_since,
            t0 + Duration::from_millis(100),
            hold,
        ));
        assert!(hold_active(
            true,
            activity.update(true, t0 + Duration::from_millis(200), window),
            false,
            &mut below_since,
            t0 + Duration::from_millis(200),
            hold,
        ));

        let stopped = t0 + Duration::from_millis(300);
        assert!(hold_active(
            false,
            activity.update(false, stopped, window),
            true,
            &mut below_since,
            stopped,
            hold,
        ));
        assert!(hold_active(
            false,
            false,
            true,
            &mut below_since,
            stopped + Duration::from_millis(799),
            hold,
        ));
        assert!(!hold_active(
            false,
            false,
            true,
            &mut below_since,
            stopped + hold,
            hold,
        ));
    }

    #[test]
    fn activity_resuming_inside_the_stop_hold_clears_the_pending_stop() {
        // [FR-026] A bursty Bluetooth dip shorter than stop_hold never emits a
        // stop edge; activity resumes without another edge.
        let t0 = Instant::now();
        let window = Duration::from_millis(200);
        let hold = Duration::from_millis(800);
        let mut activity = ActivityWindow::default();
        let mut below_since = None;

        activity.update(true, t0, window);
        assert!(hold_active(false, false, true, &mut below_since, t0, hold));

        let resumed = t0 + Duration::from_millis(400);
        assert!(hold_active(
            true,
            activity.update(true, resumed, window),
            true,
            &mut below_since,
            resumed,
            hold,
        ));
        assert!(
            below_since.is_none(),
            "activity resumed, so no stop is pending"
        );

        // A later dip starts its own hold window.
        let stopped = resumed + Duration::from_millis(500);
        assert!(hold_active(
            false,
            false,
            true,
            &mut below_since,
            stopped,
            hold
        ));
        assert!(hold_active(
            false,
            false,
            true,
            &mut below_since,
            stopped + Duration::from_millis(799),
            hold,
        ));
        assert!(!hold_active(
            false,
            false,
            true,
            &mut below_since,
            stopped + hold,
            hold,
        ));
    }

    #[test]
    fn failure_reason_strips_controls_and_bounds_length() {
        // [FR-018] Logged probe stderr cannot inject newlines, escape codes,
        // or unbounded text.
        let dirty = format!("line1\nline2\t\x1b[31m{}", "x".repeat(300));
        let clean = sanitize_failure_reason(&dirty);
        assert!(!clean.chars().any(char::is_control));
        assert!(clean.chars().count() <= MAX_FAILURE_REASON_CHARS + 3);
        assert!(clean.ends_with("..."));
    }

    #[test]
    fn default_media_settings_carry_the_800ms_stop_hold() {
        assert_eq!(
            MediaSettings::default().stop_hold,
            Duration::from_millis(800)
        );
    }
}
