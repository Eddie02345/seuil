//! Black-box tests for the media activity monitor.
//!
//! Covers:
//! - FR-016: the silent-tab, game-audio, communication-class, and
//!   capture-side audio cases with default settings
//! - NFR-001: activity settling within 1 s of the underlying stream change
//! - FR-018: probe hangs, missing tools, and service outages hold state
//!   without fabricating stop/start edges
//!
//! The monitor is driven through its documented test hooks: the
//! `SEUIL_MEDIA_PROBE` environment variable names a script that emits
//! `pactl list sink-inputs`-style text, and `SEUIL_MEDIA_TAP` names a script
//! that receives the stream index and writes raw s16le samples to stdout.

#![allow(dead_code)]
// The env-var lock is deliberately held for the whole async test so the
// monitor polls the scripts pinned for that test; contention resolves by
// blocking in acquire, never by waiting while held.
#![allow(clippy::await_holding_lock)]

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[path = "../src/media/mod.rs"]
mod media;

use media::{MediaEvent, MediaSettings, monitor_pipewire};

/// Serializes process environment mutation across tests in this binary.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("seuil-media-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Seconds elapsed since the epoch as seen by a shell script.
const NOW_SECS: &str = "$(date +%s)";

fn write_script(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

/// Restores process environment variables when a test finishes.
struct EnvRestore {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvRestore {
    fn capture(keys: &[&'static str]) -> Self {
        let saved = keys
            .iter()
            .map(|&key| (key, std::env::var_os(key)))
            .collect();
        Self { saved }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            // SAFETY: each test binary serializes environment mutation on ENV_LOCK.
            unsafe {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

/// A script body that records the child environment to `snapshot` and then
/// emits one RUNNING playback stream in C-locale `pactl list sink-inputs` form.
fn env_recording_body(snapshot: &std::path::Path) -> String {
    format!(
        r#"tmp="{snap}.$$"
printf 'LC_ALL=%s\nLANGUAGE=%s\n' "${{LC_ALL-__UNSET__}}" "${{LANGUAGE-__UNSET__}}" > "$tmp"
mv "$tmp" "{snap}"
cat <<'EOF'
Sink Input #7
	State: RUNNING
	Properties:
		application.name = "locale-recorder"
		media.class = "Stream/Output/Audio"
		media.role = "music"
EOF
"#,
        snap = snapshot.display()
    )
}

/// Waits until the atomic snapshot file appears and returns its contents.
async fn wait_for_file(path: &std::path::Path, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && !text.trim().is_empty()
        {
            return text;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {timeout:?} waiting for {}",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn assert_c_locale_snapshot(snapshot: &str, context: &str) {
    let lines: Vec<&str> = snapshot.lines().collect();
    assert!(
        lines.contains(&"LC_ALL=C"),
        "{context}: the child must run with LC_ALL=C, got {lines:?}"
    );
    assert!(
        lines.contains(&"LANGUAGE=__UNSET__"),
        "{context}: the child must run without LANGUAGE, got {lines:?}"
    );
}

/// A probe script that always reports one RUNNING playback stream.
fn always_running_probe(dir: &std::path::Path, role: &str, class: &str) -> PathBuf {
    write_script(
        dir,
        "probe",
        &format!(
            r#"cat <<'EOF'
Sink Input #7
	State: RUNNING
	Mute: no
	Volume: front-left: 65536 / 100% / 0.00 dB
	Properties:
		application.name = "test-app"
		media.class = "{class}"
		media.role = "{role}"
EOF
"#
        ),
    )
}

/// A tap script that stays silent until a trigger file appears, then emits a
/// loud square wave while the trigger file exists.
fn trigger_tap(dir: &std::path::Path) -> PathBuf {
    let trigger = dir.join("loud");
    write_script(
        dir,
        "tap",
        &format!(
            r#"while :; do
    if [ -f "{}" ]; then
        printf '\377\177\377\177\377\177\377\177'
    else
        printf '\000\000\000\000\000\000\000\000'
    fi
done
"#,
            trigger.display()
        ),
    )
}

/// A tap script emitting a fixed mid-level tone (-26 dBFS peak, 1600/32768).
fn quiet_tap(dir: &std::path::Path) -> PathBuf {
    write_script(
        dir,
        "tap",
        r#"while :; do printf '\100\006\100\006\100\006\100\006'; done
"#,
    )
}

fn default_settings() -> MediaSettings {
    MediaSettings::default()
}

/// Starts the monitor against the scripts in `dir` and returns the event
/// receiver plus the moment the monitor was started.
fn start_monitor(
    probe: &std::path::Path,
    tap: &std::path::Path,
    settings: MediaSettings,
) -> (tokio::sync::mpsc::Receiver<MediaEvent>, Instant) {
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    // SAFETY: tests in this binary serialize on ENV_LOCK; no other thread
    // reads the environment concurrently during mutation.
    unsafe {
        std::env::set_var("SEUIL_MEDIA_PROBE", probe.display().to_string());
        std::env::set_var("SEUIL_MEDIA_TAP", tap.display().to_string());
    }
    monitor_pipewire(tx, settings);
    (rx, Instant::now())
}

/// Starts the monitor with an explicit custom stop hold.
fn start_monitor_with_stop_hold(
    probe: &std::path::Path,
    tap: &std::path::Path,
    settings: MediaSettings,
    stop_hold: Duration,
) -> (tokio::sync::mpsc::Receiver<MediaEvent>, Instant) {
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    // SAFETY: tests in this binary serialize on ENV_LOCK; no other thread
    // reads the environment concurrently during mutation.
    unsafe {
        std::env::set_var("SEUIL_MEDIA_PROBE", probe.display().to_string());
        std::env::set_var("SEUIL_MEDIA_TAP", tap.display().to_string());
    }
    media::monitor_pipewire_with_stop_hold(tx, settings, stop_hold);
    (rx, Instant::now())
}

/// Collects events for `duration`, enforcing a silence budget when `quiet`.
async fn collect(
    rx: &mut tokio::sync::mpsc::Receiver<MediaEvent>,
    duration: Duration,
) -> Vec<MediaEvent> {
    let deadline = Instant::now() + duration;
    let mut events = Vec::new();
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Some(event)) => events.push(event),
            Ok(None) => break,
            Err(_) => break,
        }
    }
    events
}

// [FR-016 | spec-media-activity-filtering Requirement 1 Scenario "Silent tab"]
// GIVEN a RUNNING stream whose peak stays below -60 dBFS across the window,
// WHEN the monitor evaluates it, THEN it is not active and no handoff
// request event fires.
#[tokio::test]
async fn silent_running_stream_never_becomes_activity() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = scratch_dir("silent");
    let probe = always_running_probe(&dir, "music", "Stream/Output/Audio");
    let tap = trigger_tap(&dir); // trigger never created: silent throughout
    let (mut rx, started) = start_monitor(&probe, &tap, default_settings());
    let events = collect(&mut rx, Duration::from_millis(1600)).await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, MediaEvent::AudioStarted { .. })),
        "a digitally silent RUNNING stream must not produce an AudioStarted edge, got {events:?}"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(1600),
        "the monitor must have been given a full evaluation window"
    );
}

// Gaming Mode: a running game holds its audio stream open even through silent
// menus/loading gaps, so the stream must stay active without depending on a
// fresh loud sample edge.
#[tokio::test]
async fn silent_game_role_stream_is_held_active() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _restore = EnvRestore::capture(&[
        "SEUIL_MEDIA_PROBE",
        "SEUIL_MEDIA_TAP",
        "SEUIL_GAMESCOPE_DISPLAY",
    ]);
    let dir = scratch_dir("silent-game");
    let probe = always_running_probe(&dir, "Game", "Stream/Output/Audio");
    let tap = trigger_tap(&dir); // silent throughout
    let (mut rx, _) = start_monitor(&probe, &tap, default_settings());
    let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("a held game stream must become active")
        .expect("channel must stay open");
    assert!(
        matches!(event, MediaEvent::AudioStarted { .. }),
        "got {event:?}"
    );
}

// System notification sounds must not trigger a media handoff even when loud.
#[tokio::test]
async fn notification_role_is_not_media_activity() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _restore = EnvRestore::capture(&[
        "SEUIL_MEDIA_PROBE",
        "SEUIL_MEDIA_TAP",
        "SEUIL_GAMESCOPE_DISPLAY",
    ]);
    let dir = scratch_dir("notification");
    let probe = always_running_probe(&dir, "Notification", "Stream/Output/Audio");
    let tap = quiet_tap(&dir);
    let (mut rx, _) = start_monitor(&probe, &tap, default_settings());
    let events = collect(&mut rx, Duration::from_millis(900)).await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, MediaEvent::AudioStarted { .. })),
        "notification role must stay inactive, got {events:?}"
    );
}

// accessibility speech-dispatcher dummy stream stays listed permanently on
// SteamOS but never produces audio; it must not trigger activity or tap noise.
#[tokio::test]
async fn speech_dispatcher_dummy_stream_is_ignored() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _restore = EnvRestore::capture(&[
        "SEUIL_MEDIA_PROBE",
        "SEUIL_MEDIA_TAP",
        "SEUIL_GAMESCOPE_DISPLAY",
    ]);
    let dir = scratch_dir("speech-dummy");
    let probe = write_script(
        &dir,
        "probe",
        r#"cat <<'EOF'
Sink Input #88
	Corked: no
	Mute: no
	Volume: mono: 65536 / 100% / 0.00 dB
	Properties:
		application.name = "speech-dispatcher-dummy"
		node.name = "speech-dispatcher-dummy"
		media.class = "Stream/Output/Audio"
EOF
"#,
    );
    let tap = quiet_tap(&dir);
    let (mut rx, _) = start_monitor(&probe, &tap, default_settings());
    let events = collect(&mut rx, Duration::from_millis(900)).await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, MediaEvent::AudioStarted { .. })),
        "speech-dispatcher-dummy must be ignored, got {events:?}"
    );
}

// [FR-016 | FR-NFR 2.16 Scenario "Real game audio is activity"] and
// [NFR-001 | FR-NFR 3.1] GIVEN a RUNNING stream that switches from silence to
// a peak above the threshold, WHEN the monitor settles, THEN AudioStarted
// fires within 1 s of the change at default settings, exactly once.
#[tokio::test]
async fn stream_change_to_loud_settles_within_one_second_exactly_once() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = scratch_dir("latency");
    let probe = always_running_probe(&dir, "music", "Stream/Output/Audio");
    let tap = trigger_tap(&dir);
    let (mut rx, _) = start_monitor(&probe, &tap, default_settings());

    // Give the monitor a first window on silence, then flip the stream.
    tokio::time::sleep(Duration::from_millis(700)).await;
    let flip = Instant::now();
    std::fs::write(dir.join("loud"), b"1").unwrap();

    let event = tokio::time::timeout(Duration::from_secs(4), rx.recv())
        .await
        .expect("a loud stream must eventually produce an AudioStarted edge")
        .expect("channel must stay open");
    assert!(
        matches!(event, MediaEvent::AudioStarted { .. }),
        "got {event:?}"
    );
    let settle = flip.elapsed();
    assert!(
        settle <= Duration::from_secs(1),
        "activity must settle within 1 s of the stream change, took {settle:?}"
    );

    // Exactly one media-reason edge: a further silent-then-loud window must
    // not fabricate a duplicate start without an intervening stop.
    std::fs::remove_file(dir.join("loud")).unwrap();
    let events = collect(&mut rx, Duration::from_millis(1200)).await;
    let stops = events
        .iter()
        .filter(|e| matches!(e, MediaEvent::AudioStopped { .. }))
        .count();
    assert_eq!(
        stops, 1,
        "removing the loud samples must produce one stop, got {events:?}"
    );
    std::fs::write(dir.join("loud"), b"1").unwrap();
    let events = collect(&mut rx, Duration::from_millis(1600)).await;
    let starts = events
        .iter()
        .filter(|e| matches!(e, MediaEvent::AudioStarted { .. }))
        .count();
    assert_eq!(
        starts, 1,
        "re-adding loud samples must produce exactly one new start edge, got {events:?}"
    );
}

// [FR-026 | UR-008 | NFR-008 | spec-open-issues-fixes Requirement "PipeWire
// state mapping and stop hold" Scenario "stop_hold_ms configurable"]
// [FR-026 | NFR-008 | spec-media-activity-filtering.md Requirement "Hold stop
// transitions for stop_hold_ms" Scenario "stop_hold_ms configurable"]
// GIVEN a custom stop_hold_ms of 1600 ms and active media, WHEN a stop sample
// arrives, THEN the custom hold controls stop settling instead of the 800 ms
// default, while the 200 ms start window still settles a start within 1 s.
#[tokio::test]
async fn custom_stop_hold_controls_stop_settling_and_keeps_start_window() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _restore = EnvRestore::capture(&["SEUIL_MEDIA_PROBE", "SEUIL_MEDIA_TAP"]);
    let dir = scratch_dir("custom-stop-hold");
    let probe = always_running_probe(&dir, "music", "Stream/Output/Audio");
    let tap = trigger_tap(&dir);
    let custom_hold = Duration::from_millis(1600);
    let (mut rx, _) = start_monitor_with_stop_hold(&probe, &tap, default_settings(), custom_hold);

    // Establish the idle state before making the stream loud.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let start_change = Instant::now();
    std::fs::write(dir.join("loud"), b"1").unwrap();
    let start_event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("a loud stream must emit AudioStarted")
        .expect("channel must stay open");
    assert!(
        matches!(start_event, MediaEvent::AudioStarted { .. }),
        "got {start_event:?}"
    );
    let start_settle = start_change.elapsed();
    assert!(
        start_settle <= Duration::from_millis(1000),
        "the start window must stay within the 1 s bound under a custom stop hold, took {start_settle:?}"
    );

    // Bursty stop: 1000 ms of silence exceeds the 800 ms default hold but
    // resumes before the configured 1600 ms hold expires, so no stop edge.
    std::fs::remove_file(dir.join("loud")).unwrap();
    tokio::time::sleep(Duration::from_millis(1000)).await;
    std::fs::write(dir.join("loud"), b"1").unwrap();
    let bursty = collect(&mut rx, Duration::from_millis(300)).await;
    assert!(
        !bursty
            .iter()
            .any(|e| matches!(e, MediaEvent::AudioStopped { .. })),
        "resuming before the custom 1600 ms hold expires must emit no stop edge, got {bursty:?}"
    );

    // Sustained stop: no edge before the configured hold, one edge once past it.
    std::fs::remove_file(dir.join("loud")).unwrap();
    let stop_change = Instant::now();
    let early = collect(&mut rx, Duration::from_millis(1300)).await;
    assert!(
        !early
            .iter()
            .any(|e| matches!(e, MediaEvent::AudioStopped { .. })),
        "a configured 1600 ms stop hold must not emit a stop at 1300 ms, got {early:?}"
    );
    let stop_event = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("a sustained stop must emit AudioStopped after the configured hold")
        .expect("channel must stay open");
    assert!(
        matches!(stop_event, MediaEvent::AudioStopped { .. }),
        "got {stop_event:?}"
    );
    let stop_settle = stop_change.elapsed();
    assert!(
        stop_settle >= Duration::from_millis(1400),
        "the stop edge must wait for the custom hold instead of the 800 ms default, took {stop_settle:?}"
    );
    assert!(
        stop_settle <= custom_hold + Duration::from_millis(700),
        "the stop edge must settle within the configured hold plus poll margin, took {stop_settle:?}"
    );
}

// [FR-038 | UR-008 | spec-open-issues-fixes Requirement "Locale-independent
// pactl invocation" Scenario "Non-C user locale"]
// [FR-038 | spec-media-activity-filtering.md Requirement "Locale-independent
// pactl invocation" Scenario "Non-C user locale"]
// GIVEN a non-C user locale with LANGUAGE set, WHEN the monitor invokes the
// SEUIL_MEDIA_PROBE override path, THEN the child receives LC_ALL=C and no
// LANGUAGE, and its C-locale output still parses into media activity.
#[tokio::test]
async fn probe_override_path_runs_with_c_locale_without_language() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _restore =
        EnvRestore::capture(&["LC_ALL", "LANGUAGE", "SEUIL_MEDIA_PROBE", "SEUIL_MEDIA_TAP"]);
    let dir = scratch_dir("locale-probe");
    let snapshot = dir.join("probe-env.txt");
    let probe = write_script(&dir, "probe", &env_recording_body(&snapshot));
    let tap = quiet_tap(&dir);
    // SAFETY: tests in this binary serialize on ENV_LOCK; no other thread
    // reads the environment concurrently during mutation.
    unsafe {
        std::env::set_var("LC_ALL", "fr_FR.UTF-8");
        std::env::set_var("LANGUAGE", "fr_FR:fr");
        std::env::set_var("SEUIL_MEDIA_PROBE", probe.display().to_string());
        std::env::set_var("SEUIL_MEDIA_TAP", tap.display().to_string());
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    monitor_pipewire(tx, default_settings());
    let observed = wait_for_file(&snapshot, Duration::from_secs(3)).await;
    assert_c_locale_snapshot(&observed, "probe override path");
    let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("the C-locale probe output must be parsed and yield activity")
        .expect("channel must stay open");
    assert!(
        matches!(event, MediaEvent::AudioStarted { .. }),
        "got {event:?}"
    );
}

// [FR-038 | UR-008 | spec-open-issues-fixes Requirement "Locale-independent
// pactl invocation" Scenario "Non-C user locale"]
// [FR-038 | spec-media-activity-filtering.md Requirement "Locale-independent
// pactl invocation" Scenario "Non-C user locale"]
// GIVEN a non-C user locale with LANGUAGE set and no probe override, WHEN the
// monitor invokes `pactl` on PATH, THEN the child receives LC_ALL=C and no
// LANGUAGE, and its C-locale output still parses into media activity.
#[tokio::test]
async fn plain_pactl_path_runs_with_c_locale_without_language() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _restore = EnvRestore::capture(&[
        "PATH",
        "LC_ALL",
        "LANGUAGE",
        "SEUIL_MEDIA_PROBE",
        "SEUIL_MEDIA_TAP",
    ]);
    let dir = scratch_dir("locale-pactl");
    let snapshot = dir.join("pactl-env.txt");
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    write_script(&bin, "pactl", &env_recording_body(&snapshot));
    let tap = quiet_tap(&dir);
    let mut paths = vec![bin.clone()];
    if let Some(existing) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&existing));
    }
    let path = std::env::join_paths(paths).expect("the test PATH must be valid");
    // SAFETY: tests in this binary serialize on ENV_LOCK; no other thread
    // reads the environment concurrently during mutation.
    unsafe {
        std::env::set_var("PATH", path);
        std::env::set_var("LC_ALL", "fr_FR.UTF-8");
        std::env::set_var("LANGUAGE", "fr_FR:fr");
        std::env::remove_var("SEUIL_MEDIA_PROBE");
        std::env::set_var("SEUIL_MEDIA_TAP", tap.display().to_string());
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    monitor_pipewire(tx, default_settings());
    let observed = wait_for_file(&snapshot, Duration::from_secs(3)).await;
    assert_c_locale_snapshot(&observed, "plain pactl path");
    let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("the C-locale pactl output must be parsed and yield activity")
        .expect("channel must stay open");
    assert!(
        matches!(event, MediaEvent::AudioStarted { .. }),
        "got {event:?}"
    );
}

// [FR-016 | spec-media-activity-filtering Requirement 1 Scenario "Voice chat"]
// GIVEN a communication-class stream, WHEN the monitor evaluates it, THEN it
// does not count as media activity even when its peak clears the threshold.
#[tokio::test]
async fn communication_role_stream_is_excluded() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = scratch_dir("comm");
    let probe = always_running_probe(&dir, "phone", "Stream/Output/Audio");
    let tap = trigger_tap(&dir);
    std::fs::write(dir.join("loud"), b"1").unwrap(); // loud from the start
    let (mut rx, _) = start_monitor(&probe, &tap, default_settings());
    let events = collect(&mut rx, Duration::from_millis(1600)).await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, MediaEvent::AudioStarted { .. })),
        "a communication-role stream must be excluded from media activity, got {events:?}"
    );
}

// [FR-016 | RULE-002] Boundary: capture-side streams never count as media.
#[tokio::test]
async fn capture_class_stream_is_excluded() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = scratch_dir("capture");
    let probe = always_running_probe(&dir, "music", "Stream/Input/Audio");
    let tap = trigger_tap(&dir);
    std::fs::write(dir.join("loud"), b"1").unwrap();
    let (mut rx, _) = start_monitor(&probe, &tap, default_settings());
    let events = collect(&mut rx, Duration::from_millis(1600)).await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, MediaEvent::AudioStarted { .. })),
        "a capture-class stream must be excluded from media activity, got {events:?}"
    );
}

// [FR-016 | spec-media-activity-filtering Requirement 1 Scenario "Custom
// thresholds"] Boundary: a custom threshold above the tap's peak (-26 dBFS)
// keeps the stream inactive, while the default threshold accepts the same
// peak, proving the configured value is used.
#[tokio::test]
async fn custom_threshold_is_honored_over_the_default() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = scratch_dir("threshold");
    let probe = always_running_probe(&dir, "music", "Stream/Output/Audio");
    let tap = quiet_tap(&dir); // peak around -26 dBFS

    // Custom settings: threshold above the tap peak.
    let custom = MediaSettings {
        threshold_dbfs: -20.0,
        window: Duration::from_millis(200),
        probe_timeout: Duration::from_millis(500),
        ..MediaSettings::default()
    };
    let (mut rx, _) = start_monitor(&probe, &tap, custom);
    let events = collect(&mut rx, Duration::from_millis(1500)).await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, MediaEvent::AudioStarted { .. })),
        "a -26 dBFS peak must stay inactive under a -20 dBFS threshold, got {events:?}"
    );

    // Default settings on the same tap: the same peak clears -60 dBFS.
    let dir2 = scratch_dir("threshold-default");
    let probe2 = always_running_probe(&dir2, "music", "Stream/Output/Audio");
    let (mut rx2, _) = start_monitor(&probe2, &tap, MediaSettings::default());
    let event = tokio::time::timeout(Duration::from_secs(6), rx2.recv())
        .await
        .expect("the same peak must be active under the default threshold")
        .expect("channel must stay open");
    assert!(
        matches!(event, MediaEvent::AudioStarted { .. }),
        "got {event:?}"
    );
}

// [FR-018 | FR-NFR 2.18 Scenario "Probe tool absent"] GIVEN the probe command
// missing, WHEN the monitor runs, THEN the last known state is held and no
// stop/start edge pair is emitted.
#[tokio::test]
async fn missing_probe_tool_holds_state_without_edges() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = scratch_dir("no-probe");
    let missing = dir.join("definitely-not-on-path");
    let tap = trigger_tap(&dir);
    let (mut rx, _) = start_monitor(&missing, &tap, default_settings());
    let events = collect(&mut rx, Duration::from_millis(1500)).await;
    assert!(
        events.is_empty(),
        "a missing probe must hold state and emit no edges, got {events:?}"
    );
}

// [FR-018 | FR-NFR 2.18 Scenario "Probe hangs"] GIVEN a probe that never
// returns at first, WHEN its timeout expires, THEN the tick completes and
// later ticks continue once the probe starts answering.
#[tokio::test]
async fn hanging_probe_recovers_and_later_ticks_continue() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = scratch_dir("hang");
    // The probe hangs for the first 1.2 s, then answers immediately.
    let marker = dir.join("started");
    std::fs::write(&marker, b"1").unwrap();
    let probe = write_script(
        &dir,
        "probe",
        &format!(
            r#"start=$(stat -c %Y "{}")
now={NOW_SECS}
elapsed=$((now - start))
if [ "$elapsed" -lt 2 ]; then
    sleep 5
fi
echo 'Sink Input #7'
echo '	State: RUNNING'
echo '	Properties:'
echo '		media.role = "music"'
echo '		media.class = "Stream/Output/Audio"'
"#,
            marker.display()
        ),
    );
    let tap = trigger_tap(&dir);
    std::fs::write(dir.join("loud"), b"1").unwrap();
    let settings = MediaSettings {
        threshold_dbfs: -60.0,
        window: Duration::from_millis(200),
        probe_timeout: Duration::from_millis(400),
        ..MediaSettings::default()
    };
    let (mut rx, started) = start_monitor(&probe, &tap, settings);
    // The first probes hang past their timeout; the monitor must survive.
    tokio::time::sleep(Duration::from_millis(2300)).await;
    let events = collect(&mut rx, Duration::from_millis(2500)).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, MediaEvent::AudioStarted { .. })),
        "after the hang clears, later ticks must resume and detect activity, got {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, MediaEvent::AudioStopped { .. })),
        "a hung probe must not fabricate a stop edge, got {events:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "the tick with the hang must have completed, not blocked forever"
    );
}

// [FR-018 | FR-NFR 2.18 Scenario "Service unreachable" and Scenario "PipeWire
// restart recovery"] GIVEN the probe service failing for a stretch and then
// recovering, WHEN the monitor reconnects, THEN activity evaluation resumes
// without a fabricated edge pair and the last known state is held.
#[tokio::test]
async fn service_outage_holds_state_and_recovery_does_not_fabricate_edges() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = scratch_dir("outage");
    std::fs::write(dir.join("started"), b"1").unwrap();
    // Timeline: 0-0.8 s healthy RUNNING; 0.8-2.2 s probe exits 1
    // (service unreachable); 2.2 s onward healthy RUNNING again.
    let marker = dir.join("started");
    let probe = write_script(
        &dir,
        "probe",
        &format!(
            r#"start=$(stat -c %Y "{}")
now={NOW_SECS}
elapsed=$((now - start))
if [ "$elapsed" -ge 1 ] && [ "$elapsed" -lt 3 ]; then
    exit 1
fi
echo 'Sink Input #7'
echo '	State: RUNNING'
echo '	Properties:'
echo '		media.role = "music"'
echo '		media.class = "Stream/Output/Audio"'
"#,
            marker.display()
        ),
    );
    let tap = trigger_tap(&dir);
    std::fs::write(dir.join("loud"), b"1").unwrap();
    let settings = MediaSettings {
        threshold_dbfs: -60.0,
        window: Duration::from_millis(200),
        probe_timeout: Duration::from_millis(500),
        ..MediaSettings::default()
    };
    let (mut rx, _) = start_monitor(&probe, &tap, settings);
    // Span the whole outage: healthy, outage, recovery.
    let events = collect(&mut rx, Duration::from_millis(4200)).await;
    let starts = events
        .iter()
        .filter(|e| matches!(e, MediaEvent::AudioStarted { .. }))
        .count();
    let stops = events
        .iter()
        .filter(|e| matches!(e, MediaEvent::AudioStopped { .. }))
        .count();
    assert_eq!(starts, 1, "exactly one start edge, got {events:?}");
    assert_eq!(
        stops, 0,
        "the outage must hold the active state and emit no stop edge, got {events:?}"
    );
}

// [FR-018 | FR-NFR 2.18 Scenario "Monitor task dies"] The supervised restart
// of a dead monitor task cannot be forced hermetically: it requires the inner
// task to exit or panic on demand. Live run must observe: the monitor task
// restarts after SUPERVISOR_RESTART_DELAY, an error line is logged, and no
// duplicate start edge is replayed.
#[tokio::test]
#[ignore = "needs a live monitor fault; requires forcing the inner task to panic"]
async fn monitor_death_is_restarted_by_the_supervisor() {
    let _ = monitor_pipewire;
}
