//! Black-box acceptance tests for the open-issues fix set (#10, #11, #12,
//! #13, #18).
//!
//! Covers the end-to-end and contract scenarios for the open-issues spec:
//! - FR-026: `pactl` sink-input state mapping (absent State, explicit state,
//!   Corked) and the configurable stop hold
//! - FR-027: detached browser spawn (returns without waiting, spawn failure)
//! - FR-029: the daemon-channel marker read path used by doctor's coc-psm
//!   check and the doctor coc-psm output line
//! - FR-030: ExecStart running-executable path and systemd quoting
//! - FR-031/FR-032/FR-033/FR-034: coordinator authority, acquisition gating,
//!   pending exchange lifecycle (delayed, duplicate, rejected, reconnect,
//!   overlapping), dwell and call policies, and release teardown ordering
//! - FR-035/FR-036: peer NS/AP network metadata separation, unchanged earbud
//!   NS parsing, and explicit call-state observations
//! - FR-037: CoC readiness gate checks
//! - FR-039/NFR-010: profile-ownership and route-readiness instrumentation
//!
//! Physical Bluetooth checks remain unverified hardware items; nothing in
//! this file claims hardware verification.
//!
//! Reached through the crate-include mechanism sanctioned by the task plan:
//! `#[path = "../src/..."] mod ...;` on a binary-only crate.

#![allow(dead_code)]
// Included source modules carry items this harness does not consume.
#![allow(unused_imports)]

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

#[path = "../src/protocol/mod.rs"]
mod protocol;

#[path = "../src/auth/mod.rs"]
mod auth;

#[path = "../src/config.rs"]
mod config;

#[path = "../src/ble/mod.rs"]
mod ble;

#[path = "../src/buds/mod.rs"]
mod buds;

#[path = "../src/rfcomm/mod.rs"]
mod rfcomm;

#[path = "../src/handoff/mod.rs"]
mod handoff;

#[path = "../src/media/mod.rs"]
mod media;

#[path = "../src/setup.rs"]
mod setup;

/// Cache module included so auth/setup references to `crate::cache` resolve.
/// [SPEC-001 | FR-048 | NFR-012]
#[path = "../src/cache.rs"]
mod cache;

/// Minimal GUI module shim used when included setup/auth code references
/// `crate::gui`; the GUI flow has its own scripted test harness.
/// [SPEC-001 | FR-047 | NFR-013]
mod gui {
    pub const GUI_CHILD_MARKER: &str = "SEUIL_GUI_CHILD";

    pub fn is_gui_child() -> bool {
        false
    }

    pub fn ensure_gui_child_session() -> anyhow::Result<()> {
        Ok(())
    }
}

/// Minimal doctor symbol needed by the included setup module; doctor's real
/// checks are exercised through the built binary in the doctor test below.
mod doctor {
    pub fn command_available(_name: &str) -> bool {
        true
    }
}

/// Minimal CLI surface used when compiling the included setup module. The
/// setup tests only call the unit-text helpers, never `setup::run`.
#[derive(clap::Parser, Debug)]
#[command(name = "seuil")]
struct Cli {
    #[arg(long, default_value = "hci0", global = true)]
    adapter: String,
    #[arg(long, default_value = "eu-auth2.samsungosp.com", global = true)]
    auth_server: String,
    #[arg(long, global = true)]
    bt_address: Option<String>,
    #[arg(long)]
    auth_login: bool,
    #[arg(long)]
    auth_refresh: bool,
}

async fn run_auth(_cli: &Cli) -> anyhow::Result<()> {
    Ok(())
}

/// Linux `O_NOFOLLOW`; used with `OpenOptions::custom_flags` so test files
/// cannot be opened through a symlink swapped into the private test directory.
const O_NOFOLLOW: i32 = 0o400000;

fn current_uid() -> io::Result<u32> {
    Ok(fs::metadata("/proc/self")?.uid())
}

fn validate_component(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\0')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid test path component",
        ));
    }
    Ok(())
}

/// Private random test directory owned by the current user, cleaned up on drop.
struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new(tag: &str) -> io::Result<Self> {
        validate_component(tag)?;
        let base = std::env::temp_dir();
        let own_uid = current_uid()?;
        for _ in 0..16 {
            let token = hex::encode(auth::crypto::random_bytes(16));
            let path = base.join(format!("seuil-open-issues-{tag}-{token}"));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let meta = fs::symlink_metadata(&path)?;
                    if !meta.file_type().is_dir()
                        || meta.uid() != own_uid
                        || meta.mode() & 0o077 != 0
                    {
                        let _ = fs::remove_dir_all(&path);
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "test directory is not a private owned directory",
                        ));
                    }
                    return Ok(Self { path });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create a unique test directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn verify_self(&self) -> io::Result<()> {
        let meta = fs::symlink_metadata(&self.path)?;
        if !meta.file_type().is_dir()
            || meta.uid() != current_uid()?
            || meta.mode() & 0o077 != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "test directory changed type, owner, or permissions",
            ));
        }
        Ok(())
    }

    fn create_subdir(&self, name: &str) -> io::Result<PathBuf> {
        self.verify_self()?;
        validate_component(name)?;
        let path = self.path.join(name);
        DirBuilder::new().mode(0o700).create(&path)?;
        let meta = fs::symlink_metadata(&path)?;
        if !meta.file_type().is_dir()
            || meta.uid() != current_uid()?
            || meta.mode() & 0o077 != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "subdirectory is not a private owned directory",
            ));
        }
        Ok(path)
    }

    fn write_script(&self, name: &str, body: &str) -> io::Result<PathBuf> {
        self.verify_self()?;
        validate_component(name)?;
        let path = self.path.join(name);
        let mut options = OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            .mode(0o700)
            .custom_flags(O_NOFOLLOW);
        let mut file = options.open(&path)?;
        let mut permissions = file.metadata()?.permissions();
        permissions.set_mode(0o700);
        file.set_permissions(permissions)?;
        file.write_all(format!("#!/bin/sh\n{body}").as_bytes())?;
        Ok(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        if let Ok(meta) = fs::symlink_metadata(&self.path)
            && meta.file_type().is_dir()
            && current_uid().is_ok_and(|uid| uid == meta.uid())
        {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn create_trigger_file(path: &Path) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW);
    let mut file = options.open(path)?;
    let mut permissions = file.metadata()?.permissions();
    permissions.set_mode(0o600);
    file.set_permissions(permissions)?;
    file.write_all(b"1")
}

/// Kills and reaps a spawned browser child even when an assertion panics.
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn as_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("child guard still owns the child")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// --- Media monitor harness -------------------------------------------------

fn probe_script(dir: &TestDir, name: &str, block: &str) -> PathBuf {
    dir.write_script(name, &format!("cat <<'EOF'\n{block}\nEOF\n"))
        .expect("write probe script")
}

/// Tap that stays silent until `dir/loud` exists, then emits a loud square wave.
fn trigger_tap(dir: &TestDir) -> PathBuf {
    dir.write_script(
        "tap",
        r#"target="${0%/*}/loud"
while :; do
    if [ -f "$target" ]; then
        printf '\377\177\377\177\377\177\377\177'
    else
        printf '\000\000\000\000\000\000\000\000'
    fi
done
"#,
    )
    .expect("write trigger tap")
}

/// Tap that is always loud (peak at +0 dBFS full-scale).
fn always_loud_tap(dir: &TestDir) -> PathBuf {
    dir.write_script(
        "tap",
        r#"while :; do printf '\377\177\377\177\377\177\377\177'; done
"#,
    )
    .expect("write loud tap")
}

fn start_media_monitor(
    settings: media::MediaSettings,
) -> tokio::sync::mpsc::Receiver<media::MediaEvent> {
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    media::monitor_pipewire(tx, settings);
    rx
}

/// Runs a media scenario in an isolated child test process so the monitor's
/// documented `SEUIL_MEDIA_PROBE`/`SEUIL_MEDIA_TAP` env hook is set through
/// `Command::env` instead of mutating this process's environment.
fn run_media_child(case: &str, dir: &TestDir, probe: &Path, tap: &Path) {
    let executable = std::env::current_exe().expect("current test binary resolves");
    let output = std::process::Command::new(executable)
        .arg("--exact")
        .arg("media_child_scenario")
        .arg("--nocapture")
        .env("SEUIL_TEST_CHILD_CASE", case)
        .env("SEUIL_TEST_DIR", dir.path().as_os_str())
        .env("SEUIL_MEDIA_PROBE", probe.as_os_str())
        .env("SEUIL_MEDIA_TAP", tap.as_os_str())
        .output()
        .expect("spawn the isolated media child test");
    assert!(
        output.status.success(),
        "media child case {case} failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn collect_events(
    rx: &mut tokio::sync::mpsc::Receiver<media::MediaEvent>,
    duration: Duration,
) -> Vec<media::MediaEvent> {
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

fn has_audio_started(events: &[media::MediaEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, media::MediaEvent::AudioStarted { .. }))
}

fn has_audio_stopped(events: &[media::MediaEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, media::MediaEvent::AudioStopped { .. }))
}

// [FR-026 | UR-008 | NFR-008 | BR-007 | SC-101 | spec-open-issues-fixes
// Requirement "PipeWire state mapping and stop hold" Scenario "Absent State
// line defaults to running"]
// GIVEN a Debian 13 `pactl list sink-inputs` block with no `State:` line and a
// loud stream, WHEN the monitor parses the block, THEN the stream counts as
// running media and emits AudioStarted.
#[test]
fn absent_state_line_treats_stream_as_running() {
    let dir = TestDir::new("absent-state").expect("private test dir");
    let probe = probe_script(
        &dir,
        "probe",
        "Sink Input #7\n\
         \tVolume: front-left: 65536 / 100% / 0.00 dB\n\
         \tProperties:\n\
         \t\tapplication.name = \"debian-13\"\n\
         \t\tmedia.class = \"Stream/Output/Audio\"\n\
         \t\tmedia.role = \"music\"",
    );
    let tap = always_loud_tap(&dir);
    run_media_child("absent-state", &dir, &probe, &tap);
}

// [FR-026 | UR-008 | NFR-008 | BR-007 | SC-101 | spec-open-issues-fixes
// Requirement "PipeWire state mapping and stop hold" Scenario "Explicit State
// honored"]
// GIVEN a sink-input block with an explicit non-RUNNING State (SUSPENDED),
// WHEN the monitor parses the block, THEN the stream is inactive and never
// produces an AudioStarted edge even with loud samples.
#[test]
fn explicit_suspended_state_is_inactive() {
    let dir = TestDir::new("explicit-suspended").expect("private test dir");
    let probe = probe_script(
        &dir,
        "probe",
        "Sink Input #8\n\
         \tState: SUSPENDED\n\
         \tVolume: front-left: 65536 / 100% / 0.00 dB\n\
         \tProperties:\n\
         \t\tapplication.name = \"suspended-app\"\n\
         \t\tmedia.class = \"Stream/Output/Audio\"\n\
         \t\tmedia.role = \"music\"",
    );
    let tap = always_loud_tap(&dir);
    run_media_child("explicit-suspended", &dir, &probe, &tap);
}

// [FR-026 | UR-008 | NFR-008 | BR-007 | SC-101 | spec-open-issues-fixes
// Requirement "PipeWire state mapping and stop hold" Scenario "Corked is
// paused"]
// GIVEN a RUNNING sink-input block with `Corked: yes`, WHEN the monitor parses
// the block, THEN the stream is paused and does not count as active media.
#[test]
fn corked_stream_is_paused_and_not_active_media() {
    let dir = TestDir::new("corked").expect("private test dir");
    let probe = probe_script(
        &dir,
        "probe",
        "Sink Input #9\n\
         \tState: RUNNING\n\
         \tCorked: yes\n\
         \tVolume: front-left: 65536 / 100% / 0.00 dB\n\
         \tProperties:\n\
         \t\tapplication.name = \"corked-app\"\n\
         \t\tmedia.class = \"Stream/Output/Audio\"\n\
         \t\tmedia.role = \"music\"",
    );
    let tap = always_loud_tap(&dir);
    run_media_child("corked", &dir, &probe, &tap);
}

// [FR-026 | UR-008 | NFR-008 | BR-007 | SC-101 | spec-open-issues-fixes
// Requirement "PipeWire state mapping and stop hold" Scenario "Bursty stop
// held for stop_hold_ms"]
// GIVEN active media and the 800 ms default stop hold, WHEN loud samples stop,
// THEN no AudioStopped edge fires before the hold elapses and one edge fires
// once the stop is sustained past the hold.
#[test]
fn default_stop_hold_delays_and_then_emits_stop_edge() {
    let dir = TestDir::new("default-stop-hold").expect("private test dir");
    let probe = probe_script(
        &dir,
        "probe",
        "Sink Input #7\n\
         \tState: RUNNING\n\
         \tVolume: front-left: 65536 / 100% / 0.00 dB\n\
         \tProperties:\n\
         \t\tapplication.name = \"player\"\n\
         \t\tmedia.class = \"Stream/Output/Audio\"\n\
         \t\tmedia.role = \"music\"",
    );
    let tap = trigger_tap(&dir);
    run_media_child("default-stop-hold", &dir, &probe, &tap);
}

/// Isolated media child process for the scenarios above. It is selected by
/// name through the child test command and does nothing when run normally in
/// the parent test binary.
#[tokio::test]
async fn media_child_scenario() {
    let Ok(case) = std::env::var("SEUIL_TEST_CHILD_CASE") else {
        return;
    };
    let dir = PathBuf::from(std::env::var_os("SEUIL_TEST_DIR").expect("child test dir env"));
    let settings = media::MediaSettings::default();
    let mut rx = start_media_monitor(settings);

    match case.as_str() {
        "absent-state" => {
            let event = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .expect("a block without a State line must be treated as running and yield AudioStarted")
                .expect("channel must stay open");
            assert!(
                matches!(event, media::MediaEvent::AudioStarted { .. }),
                "got {event:?}"
            );
        }
        "explicit-suspended" | "corked" => {
            let events = collect_events(&mut rx, Duration::from_millis(1200)).await;
            assert!(
                !has_audio_started(&events),
                "case {case}: stream must not count as active media, got {events:?}"
            );
        }
        "default-stop-hold" => {
            assert_eq!(
                settings.stop_hold,
                Duration::from_millis(config::DEFAULT_STOP_HOLD_MS)
            );
            assert_eq!(settings.stop_hold, Duration::from_millis(800));

            // Settle in the idle state, then make the stream loud.
            tokio::time::sleep(Duration::from_millis(500)).await;
            let loud = dir.join("loud");
            create_trigger_file(&loud).expect("create loud trigger file");
            let start = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .expect("a loud stream must emit AudioStarted")
                .expect("channel must stay open");
            assert!(
                matches!(start, media::MediaEvent::AudioStarted { .. }),
                "got {start:?}"
            );

            // Remove the loud samples: no stop edge may fire before the 800 ms hold.
            std::fs::remove_file(&loud).expect("remove loud trigger file");
            let stop_change = Instant::now();
            let early = collect_events(&mut rx, Duration::from_millis(600)).await;
            assert!(
                !has_audio_stopped(&early),
                "the default 800 ms stop hold must not emit a stop at 600 ms, got {early:?}"
            );

            let stop = tokio::time::timeout(Duration::from_secs(4), rx.recv())
                .await
                .expect("a sustained stop must emit AudioStopped after the default hold")
                .expect("channel must stay open");
            assert!(
                matches!(stop, media::MediaEvent::AudioStopped { .. }),
                "got {stop:?}"
            );
            let settle = stop_change.elapsed();
            assert!(
                settle >= Duration::from_millis(750),
                "the stop edge must wait for the 800 ms hold, took {settle:?}"
            );
            assert!(
                settle <= Duration::from_millis(800) + Duration::from_millis(1500),
                "the stop edge must settle within the default hold plus poll margin, took {settle:?}"
            );
        }
        other => panic!("unknown media child case {other}"),
    }
}

// [FR-026 | UR-008 | NFR-008 | BR-007 | SC-101 | spec-open-issues-fixes
// Requirement "PipeWire state mapping and stop hold" Scenario "stop_hold_ms
// configurable"]
// Default boundary and custom override: stop_hold_ms defaults to 800 ms and a
// configured value replaces it.
#[test]
fn stop_hold_config_defaults_to_800ms_and_honors_override() {
    let default_cfg: config::FileConfig =
        toml::from_str("").expect("an empty config must deserialize defaults");
    assert_eq!(default_cfg.stop_hold(), Duration::from_millis(800));
    assert_eq!(config::DEFAULT_STOP_HOLD_MS, 800);

    let custom_cfg: config::FileConfig =
        toml::from_str("stop_hold_ms = 1200\n").expect("a valid config value must deserialize");
    assert_eq!(custom_cfg.stop_hold(), Duration::from_millis(1200));
}

// --- Setup browser spawn and unit path quoting ----------------------------

// [FR-027 | UR-011 | BR-007 | SC-102 | spec-open-issues-fixes Requirement
// "Setup browser launch detached and unit path safe"]
// Contract: the browser spawn boundary returns immediately with the child
// still running. Setup continuation past the launch belongs to the caller and
// is not asserted at this crate-level boundary.
#[test]
fn spawn_browser_returns_without_waiting_for_a_hanging_browser() {
    let dir = TestDir::new("browser-spawn").expect("private test dir");
    let script = dir
        .write_script("xdg-open", "exec sleep 3\n")
        .expect("write xdg-open stub");
    let started = Instant::now();
    let child = auth::spawn_browser(script.to_str().unwrap(), "https://example.invalid/sign-in")
        .expect("the stub xdg-open must spawn");
    let mut child = ChildGuard::new(child);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(1500),
        "spawn_browser must not wait for the browser to exit, took {elapsed:?}"
    );
    let status = child.as_mut().try_wait().expect("try_wait must succeed");
    assert!(
        status.is_none(),
        "the hanging browser child must still be running, got {status:?}"
    );
}

// [FR-027 | UR-011 | BR-007 | SC-102 | spec-open-issues-fixes Requirement
// "Setup browser launch detached and unit path safe"]
// Contract: the browser spawn boundary reports a missing launcher as an error
// to its caller. The user-facing notice with the manual URL is below this
// boundary and is not asserted here.
#[test]
fn spawn_browser_reports_missing_launcher_as_error() {
    let dir = TestDir::new("browser-missing").expect("private test dir");
    let missing = dir.path().join("no-such-xdg-open");
    match auth::spawn_browser(missing.to_str().unwrap(), "https://example.invalid/sign-in") {
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::NotFound),
        Ok(child) => {
            let _guard = ChildGuard::new(child);
            panic!("a missing browser launcher must return an error");
        }
    }
}

// [FR-030 | UR-009 | BR-007 | SC-102 | spec-open-issues-fixes Requirement
// "Setup browser launch detached and unit path safe" Scenarios "Portable
// executable path" and "Packaged executable path"]
// GIVEN setup runs from a packaged or portable executable path, WHEN it writes
// the user unit, THEN ExecStart carries that running executable path.
#[test]
fn unit_execstart_uses_packaged_and_portable_executable_paths() {
    let packaged = setup::unit_text_for(Path::new("/usr/bin/seuil"));
    assert!(
        packaged.lines().any(|line| line == "ExecStart=\"/usr/bin/seuil\""),
        "packaged path must appear quoted as one argument, got {packaged}"
    );
    let portable = setup::unit_text_for(Path::new("/home/deck/.local/bin/seuil"));
    assert!(
        portable
            .lines()
            .any(|line| line == "ExecStart=\"/home/deck/.local/bin/seuil\""),
        "portable path must appear quoted as one argument, got {portable}"
    );
    let running = setup::unit_text().expect("unit_text must resolve the running executable");
    let executable = std::env::current_exe().expect("current exe must resolve");
    let executable_text = executable.to_string_lossy().into_owned();
    let expected = format!(
        "ExecStart={}",
        setup::systemd_quote_argument(&executable_text)
    );
    assert!(
        running.lines().any(|line| line == expected),
        "ExecStart must use the running executable path {executable_text}, got {running}"
    );
}

// [FR-030 | UR-009 | BR-007 | SC-102 | spec-open-issues-fixes Requirement
// "Setup browser launch detached and unit path safe" Scenarios "Path with
// spaces quoted as one argument", "Quotes and backslashes escaped", "Percent
// doubled for specifier safety"]
// GIVEN a running executable path containing spaces, quotes, backslashes,
// percent signs, or dollar signs, WHEN ExecStart is rendered, THEN it is one
// systemd-quoted argument with quotes/backslashes escaped, each `%` doubled,
// and each `$` doubled for systemd substitution safety.
#[test]
fn unit_execstart_quotes_spaces_specials_and_specifier_characters() {
    let spaced = setup::unit_text_for(Path::new("/home/deck/My Apps/seuil"));
    assert!(
        spaced.lines().any(|line| line == "ExecStart=\"/home/deck/My Apps/seuil\""),
        "a path with spaces must stay one quoted argument, got {spaced}"
    );

    let quoted_path = "/opt/My \"Seuil\"\\bin/seuil";
    let quoted = setup::systemd_quote_argument(quoted_path);
    assert_eq!(
        quoted, "\"/opt/My \\\"Seuil\\\"\\\\bin/seuil\"",
        "embedded quotes and backslashes must be escaped per systemd quoting"
    );
    let unit = setup::unit_text_for(Path::new(quoted_path));
    assert!(
        unit.lines()
            .any(|line| line == "ExecStart=\"/opt/My \\\"Seuil\\\"\\\\bin/seuil\""),
        "ExecStart must carry the escaped quote/backslash path, got {unit}"
    );

    assert_eq!(
        setup::systemd_quote_argument("/opt/%h/%u 100%/seuil"),
        "\"/opt/%%h/%%u 100%%/seuil\"",
        "each percent must be doubled so systemd does not expand a specifier"
    );
    let percent_unit = setup::unit_text_for(Path::new("/opt/%h/%u 100%/seuil"));
    assert!(
        percent_unit
            .lines()
            .any(|line| line == "ExecStart=\"/opt/%%h/%%u 100%%/seuil\""),
        "ExecStart must double every percent, got {percent_unit}"
    );

    assert_eq!(
        setup::systemd_quote_argument("/home/deck/$Apps/${USER}/seuil"),
        "\"/home/deck/$$Apps/$${USER}/seuil\"",
        "each dollar sign must be doubled so systemd does not substitute a variable"
    );
}

// --- Doctor coc-psm line and daemon-channel marker read path ---------------

// [FR-029 | UR-011 | BR-007 | SC-102 | spec-open-issues-fixes] Contract:
// `seuil doctor` prints one tagged line
// naming the coc-psm check and exits 0 or 1 according to the blocking checks.
// The active-channel pass note, skipped second probe, and exit-0 path require
// an observed PSM with a live daemon channel and are not asserted end-to-end
// here.
#[test]
fn doctor_prints_a_tagged_coc_psm_check_line() {
    let home = TestDir::new("doctor-cli").expect("private test dir");
    let runtime = home.create_subdir("runtime").expect("private runtime subdir");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_seuil"))
        .arg("doctor")
        .env("HOME", home.path())
        .env("MCFDS_CONFIG_DIR", home.path())
        .env("XDG_RUNTIME_DIR", &runtime)
        .output()
        .expect("the built binary must run");
    let code = output.status.code().unwrap_or(-1);
    assert!(
        code == 0 || code == 1,
        "doctor exit code must be 0 or 1, got {code}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let coc_psm = stdout
        .lines()
        .find(|line| line.contains("coc-psm"))
        .unwrap_or_else(|| panic!("doctor must print a coc-psm line, got: {stdout}"));
    let tag = coc_psm.split(' ').next().unwrap_or("");
    assert!(
        matches!(tag, "pass" | "info" | "warn" | "fail"),
        "the coc-psm line must start with a result tag, got: {coc_psm}"
    );
}

// [FR-029 | UR-011 | BR-007 | SC-102 | spec-open-issues-fixes Requirement
// "Documentation deliverables and unverified hardware checklist"]
// Contract for the marker read path doctor consults: GIVEN a runtime
// directory, WHEN the daemon publishes then clears its channel-active marker,
// THEN the public read path reports active then inactive.
#[test]
fn daemon_channel_marker_read_path_reports_active_then_inactive() {
    // The included ble unit tests also use these test seams; hold the shared
    // lock so the runtime-directory override cannot race this test body.
    let _runtime_guard = ble::lock_xdg_runtime_test();
    let _runtime = ble::XdgRuntimeTestDir::new("open-issues-marker");

    ble::set_daemon_channel_active(false).expect("clear any initial marker");
    assert!(
        !ble::daemon_channel_active(),
        "missing marker must report inactive"
    );
    ble::set_daemon_channel_active(true).expect("publish active marker");
    assert!(
        ble::daemon_channel_active(),
        "a live same-process marker must report active"
    );
    ble::set_daemon_channel_active(false).expect("clear active marker");
    assert!(
        !ble::daemon_channel_active(),
        "cleared marker must report inactive"
    );
}

// --- Peer NS/AP network metadata separation --------------------------------

fn peer_payload(ns: u8, ap: u8) -> [u8; 11] {
    [
        0x02,
        0x18,
        0x00,
        0x01,
        ble::DEVICE_KIND_PHONE,
        100,
        0x07,
        ns,
        0x00,
        ap,
        0x00,
    ]
}

fn unbound_keys() -> auth::ble_keys::BleKeyDerivation {
    auth::ble_keys::BleKeyDerivation::new(Vec::new())
}

fn peer_event(ns: u8, ap: u8) -> ble::BleAdvEvent {
    let payload = peer_payload(ns, ap);
    let parsed = ble::parse_mcf_manufacturer_data(&payload, &unbound_keys())
        .expect("the peer fixture must parse");
    ble::BleAdvEvent {
        address: "AA:BB:CC:DD:EE:01".to_string(),
        address_type: bluer::AddressType::LePublic,
        rssi: -60,
        header: parsed.header,
        device_type: parsed.device_type,
        context: parsed.context,
        audio_state: parsed.audio_state,
        coc_psm: parsed.coc_psm,
        raw_data: payload.to_vec(),
    }
}

// [FR-035 | UR-012 | BR-008 | SC-104 | spec-open-issues-fixes Requirement
// "Peer NS/AP network metadata mapping" Scenarios "Peer NS bit 2 reports Wi-Fi
// association" and "Peer AP derives from Wi-Fi BSSID"]
// GIVEN a Galaxy A54 peer device-context advertisement and a Wi-Fi BSSID, WHEN
// the parser evaluates peer NS and derives the AP byte, THEN bit 2 (0x04)
// reports Wi-Fi association and the AP derives from the BSSID for comparison.
#[test]
fn peer_ns_bit_2_reports_wifi_association_and_ap_derives_from_bssid() {
    let bssid: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x0E];
    // Independent XOR folding of the fixed BSSID bytes: 0x48.
    let expected_ap = 0x48u8;
    assert_eq!(
        protocol::derive_peer_ap_from_bssid(&bssid),
        expected_ap,
        "fixed BSSID [02:11:22:33:44:0e] must fold to 0x48"
    );
    assert_eq!(protocol::peer_ap_from_bssid(&bssid), expected_ap);
    let second_bssid: [u8; 6] = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
    // Independent XOR folding of the second fixed BSSID bytes: 0x11.
    assert_eq!(
        protocol::derive_peer_ap_from_bssid(&second_bssid),
        0x11u8,
        "fixed BSSID [aa:bb:cc:dd:ee:ff] must fold to 0x11"
    );

    for ns in [0x00u8, 0x04, 0x08, 0x48, 0xfb] {
        let parsed = ble::parse_mcf_manufacturer_data_with_bssid(
            &peer_payload(ns, 0x5A),
            &unbound_keys(),
            Some(&bssid),
        )
        .expect("the peer fixture must parse");
        let peer = parsed
            .peer_network
            .expect("peer context must expose NS/AP as network metadata");
        assert_eq!(peer.network_status, ns, "peer NS must be the raw bitset");
        assert_eq!(
            peer.wifi_associated(),
            ns & protocol::PEER_NS_WIFI_ASSOCIATED != 0,
            "NS 0x{ns:02x}: bit 2 (0x04) alone reports Wi-Fi association"
        );
        assert_eq!(
            peer.access_point,
            Some(expected_ap),
            "the AP byte must be the 0x48 fold of the Wi-Fi BSSID"
        );
        assert!(
            peer.matches_bssid(&bssid),
            "the derived AP must compare equal to its source BSSID"
        );
        assert!(
            !peer.matches_bssid(&second_bssid),
            "a BSSID folding to a different AP byte must not match"
        );
    }

    let second = ble::parse_mcf_manufacturer_data_with_bssid(
        &peer_payload(0x04, 0x5A),
        &unbound_keys(),
        Some(&second_bssid),
    )
    .expect("the peer fixture must parse");
    assert_eq!(
        second.peer_network.expect("peer metadata").access_point,
        Some(0x11),
        "the second fixed BSSID must derive AP 0x11"
    );
}

// [FR-035 | UR-012 | BR-008 | SC-104 | spec-open-issues-fixes Requirement
// "Peer NS/AP network metadata mapping" Scenarios "Peer NS/AP not treated as
// audio state" and "Earbud NS parsing unchanged"]
// GIVEN a peer advertisement carrying NS and AP bytes, WHEN audio state is
// evaluated, THEN peer NS/AP never change audio state and stay network
// metadata only, while earbud-format NS 0x48/0x08/0x00 keeps Streaming/Idle/
// Disconnected.
#[test]
fn peer_metadata_stays_network_metadata_and_earbud_ns_parsing_is_unchanged() {
    for (ns, ap) in [(0x04u8, 0x48u8), (0x48, 0x08), (0x08, 0x48)] {
        let parsed = ble::parse_mcf_manufacturer_data(&peer_payload(ns, ap), &unbound_keys())
            .expect("the peer fixture must parse");
        assert_eq!(
            parsed.audio_state,
            protocol::AudioState::Disconnected,
            "peer NS 0x{ns:02x} AP 0x{ap:02x} must not derive audio state"
        );
        let peer = parsed.peer_network.expect("peer NS/AP is network metadata");
        assert_eq!(peer.network_status, ns);
        if ns & protocol::PEER_NS_WIFI_ASSOCIATED != 0 {
            assert_eq!(
                peer.access_point,
                Some(ap),
                "with peer NS bit 2 set the transmitted AP byte is network metadata"
            );
        }
    }

    let peer = peer_event(0x04, 0x5A);
    assert!(
        peer.peer_network(None).is_some(),
        "a phone peer event exposes NS/AP network metadata"
    );

    for (ns, expected) in [
        (0x48u8, protocol::AudioState::Streaming),
        (0x08, protocol::AudioState::Idle),
        (0x00, protocol::AudioState::Disconnected),
    ] {
        let context = protocol::DeviceContext {
            coc: 0x0080,
            device_state: 0x07,
            notification_state: ns,
            features: 0x00,
            audio_playback: Some(0x48),
        };
        assert_eq!(
            context.buds_audio_state(),
            expected,
            "earbud NS 0x{ns:02x} must keep its audio-state mapping"
        );
    }

    let buds_context = protocol::DeviceContext {
        coc: 0x0080,
        device_state: 0x07,
        notification_state: 0x48,
        features: 0x00,
        audio_playback: Some(0x48),
    };
    let buds_event = ble::BleAdvEvent {
        address: "AA:BB:CC:DD:EE:02".to_string(),
        address_type: bluer::AddressType::LePublic,
        rssi: -60,
        header: protocol::BleHeader {
            version: protocol::BleHeader::EXPECTED_VERSION,
            subtype: protocol::BleHeader::EXPECTED_SUBTYPE,
            flags: protocol::BleHeader::FLAG_EXTENDED_ADV,
        },
        device_type: protocol::DeviceType::Buds,
        context: Some(buds_context),
        audio_state: protocol::AudioState::Streaming,
        coc_psm: None,
        raw_data: Vec::new(),
    };
    assert!(
        buds_event.peer_network(None).is_none(),
        "earbud events must not expose peer network metadata"
    );
}

// --- Handoff coordinator ---------------------------------------------------

const PHONE: &str = "AA:BB:CC:DD:EE:01";
const BUDS: &str = "AA:BB:CC:DD:EE:02";

fn handoff_config() -> handoff::HandoffConfig {
    handoff::HandoffConfig {
        phone_address: PHONE.to_string(),
        buds_address: BUDS.to_string(),
        auto_switch_enabled: true,
        priority: handoff::DevicePriority::FirstComeFirstServed,
    }
}

fn coordinator() -> handoff::HandoffCoordinator {
    handoff::HandoffCoordinator::new(handoff_config(), Duration::from_secs(10))
}

fn start_acquisition(
    coordinator: &mut handoff::HandoffCoordinator,
    now: Instant,
) -> (u64, u16, [u8; 6]) {
    let effects = coordinator.request_acquisition(handoff::SwitchReason::Media, now);
    effects
        .iter()
        .find_map(|effect| match effect {
            handoff::CoordinatorEffect::SendSwitchRequest {
                exchange_id,
                adv_id,
                address,
                ..
            } => Some((*exchange_id, *adv_id, *address)),
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!("request_acquisition must dispatch one SendSwitchRequest, got {effects:?}")
        })
}

fn count_pull_effects(effects: &[handoff::CoordinatorEffect]) -> usize {
    effects
        .iter()
        .filter(|effect| matches!(effect, handoff::CoordinatorEffect::PullA2dp))
        .count()
}

fn has_switch_request(effects: &[handoff::CoordinatorEffect]) -> bool {
    effects
        .iter()
        .any(|effect| matches!(effect, handoff::CoordinatorEffect::SendSwitchRequest { .. }))
}

fn release_effect(effects: &[handoff::CoordinatorEffect]) -> Option<u64> {
    effects.iter().find_map(|effect| match effect {
        handoff::CoordinatorEffect::BeginRelease { release_id, .. } => Some(*release_id),
        _ => None,
    })
}

fn has_switch_response(effects: &[handoff::CoordinatorEffect]) -> bool {
    effects
        .iter()
        .any(|effect| matches!(effect, handoff::CoordinatorEffect::SendSwitchResponse { .. }))
}

// [FR-036 | UR-012 | BR-008 | SC-104 | spec-open-issues-fixes
// Requirement "Explicit call-state observation" Scenarios "Explicit active
// call state", "Explicit inactive call state", "Peer metadata does not drive
// call policy"]
// GIVEN explicit call-state observations and peer NS/AP advertisements, WHEN
// call policy evaluates, THEN only the explicit observation drives the call
// decision; peer metadata changes leave the decision unchanged.
#[test]
fn explicit_call_state_observation_drives_call_policy_not_peer_metadata() {
    let now = Instant::now();
    let mut coordinator = coordinator();
    coordinator.observe_call_state(handoff::CallStateObservation::Inactive);
    assert!(!coordinator.call_active(), "explicit inactive call state");
    assert!(
        coordinator.may_request(now, handoff::SwitchReason::Media),
        "media may proceed when the explicit call state is inactive"
    );

    coordinator.observe_ble_event(&peer_event(0x04, 0x5A));
    assert!(
        !coordinator.call_active(),
        "peer NS/AP changes must not mark a call active"
    );
    assert!(
        coordinator.may_request(now, handoff::SwitchReason::Media),
        "peer metadata alone must not block media"
    );

    coordinator.observe_call_state(handoff::CallStateObservation::Active);
    assert!(coordinator.call_active(), "explicit active call state");
    assert!(
        !coordinator.may_request(now, handoff::SwitchReason::Media),
        "an explicit active call must block media-reason handoff"
    );
    assert!(
        coordinator.may_request(now, handoff::SwitchReason::Call),
        "call-reason switching must stay allowed during a call"
    );

    coordinator.observe_ble_event(&peer_event(0x48, 0x08));
    assert!(
        coordinator.call_active(),
        "peer NS/AP changes must not clear an explicit active call state"
    );
    assert!(
        !coordinator.may_request(now, handoff::SwitchReason::Media),
        "media stays blocked while the explicit active call persists"
    );
}

// [FR-032 | FR-031 | BR-006 | UR-010 | SC-103 | spec-open-issues-fixes
// Requirement "Acquisition gating and bearer compatibility" Scenarios "Skip
// acquisition while Linux holds audio profile" and "Allow acquisition on
// residual generic connection"]
// GIVEN Linux holds the Buds A2DP or HFP audio profile, WHEN acquisition
// triggers, THEN acquisition is skipped with a recorded reason; GIVEN only a
// residual generic BlueZ connection, THEN acquisition is allowed.
#[test]
fn acquisition_skips_while_linux_holds_audio_profile_and_allows_residual_generic() {
    let now = Instant::now();
    let held_cases = [
        handoff::ProfileOwnershipObservation::linux_a2dp(),
        handoff::ProfileOwnershipObservation::linux_hfp(),
        handoff::ProfileOwnershipObservation::linux_both(),
        handoff::ProfileOwnershipObservation::from_observations(false, true, false),
        handoff::ProfileOwnershipObservation::from_observations(false, false, true),
    ];
    for observation in held_cases {
        assert!(observation.linux_holds_audio_profile());
        let mut coordinator = coordinator();
        coordinator.observe_profile_ownership(observation, "profile-held");
        let effects = coordinator.request_acquisition(handoff::SwitchReason::Media, now);
        assert!(
            !has_switch_request(&effects),
            "acquisition must be skipped while Linux holds the audio profile, got {effects:?}"
        );
        assert!(
            coordinator.pending_exchange().is_none(),
            "a skipped acquisition must not create a pending exchange"
        );
        let reason = coordinator
            .last_acquisition_skip()
            .expect("the acquisition skip must record a reason");
        assert!(!reason.is_empty(), "the skip reason must not be empty");
    }

    let residual = handoff::ProfileOwnershipObservation::residual_generic();
    assert!(!residual.linux_holds_audio_profile());
    let mut coordinator = coordinator();
    coordinator.observe_profile_ownership(residual, "generic-connection");
    let effects = coordinator.request_acquisition(handoff::SwitchReason::Media, now);
    assert!(
        has_switch_request(&effects),
        "a residual generic BlueZ connection must allow acquisition, got {effects:?}"
    );
    assert!(
        coordinator.pending_exchange().is_some(),
        "allowed acquisition must create a pending exchange"
    );
    assert!(
        coordinator.last_acquisition_skip().is_none(),
        "allowed acquisition must not record a skip reason"
    );
}

// [FR-033 | FR-031 | BR-006 | UR-010 | SC-103 | spec-open-issues-fixes
// Requirement "Pending exchange lifecycle" Scenario "Delayed reply for current
// exchange"]
// GIVEN a current pending exchange whose successful reply is delayed, WHEN the
// success reply arrives, THEN the exchange completes and clears before the
// pull is dispatched and one A2DP pull is emitted.
#[test]
fn delayed_success_reply_pulls_a2dp_once_and_clears_exchange() {
    let now = Instant::now();
    let mut coordinator = coordinator();
    let (exchange_id, adv_id, address) = start_acquisition(&mut coordinator, now);
    let pending = coordinator
        .pending_exchange()
        .expect("acquisition must leave one current pending exchange");
    assert_eq!(pending.id, exchange_id);
    assert_eq!(pending.adv_id, adv_id);
    assert_eq!(pending.address, address);

    let delayed = now + Duration::from_secs(5);
    let effects = coordinator.on_phone_switch_response(1, adv_id, address, delayed);
    assert_eq!(
        count_pull_effects(&effects),
        1,
        "a successful reply for the current exchange must pull A2DP exactly once, got {effects:?}"
    );
    assert!(
        coordinator.pending_exchange().is_none(),
        "the successful reply must complete and clear the pending exchange atomically before the pull"
    );
}

// [FR-033 | FR-031 | BR-006 | UR-010 | SC-103 | spec-open-issues-fixes
// Requirement "Pending exchange lifecycle" Scenario "Duplicate success reply
// after completion"]
// GIVEN an exchange completed and cleared after its success reply pulled A2DP,
// WHEN a duplicate success reply for the same exchange arrives, THEN no second
// pull occurs because the exchange is no longer current.
#[test]
fn duplicate_success_reply_after_completion_does_not_pull_again() {
    let now = Instant::now();
    let mut coordinator = coordinator();
    let (_exchange_id, adv_id, address) = start_acquisition(&mut coordinator, now);

    let first = coordinator.on_phone_switch_response(1, adv_id, address, now + Duration::from_secs(1));
    assert_eq!(count_pull_effects(&first), 1, "first success reply pulls once");
    assert!(coordinator.pending_exchange().is_none());

    let duplicate =
        coordinator.on_phone_switch_response(1, adv_id, address, now + Duration::from_secs(2));
    assert_eq!(
        count_pull_effects(&duplicate),
        0,
        "a duplicate success reply must not pull A2DP again, got {duplicate:?}"
    );
    assert!(coordinator.pending_exchange().is_none());
}

// [FR-033 | FR-031 | BR-006 | UR-010 | SC-103 | spec-open-issues-fixes
// Requirement "Pending exchange lifecycle" Scenario "Rejected reply"]
// GIVEN a current pending exchange, WHEN the phone answers with a rejection,
// THEN no A2DP pull occurs and the pending exchange is cleared (for any
// non-success result byte).
#[test]
fn rejected_reply_clears_exchange_without_a2dp_pull() {
    let now = Instant::now();
    for rejection in [0u8, 2, 0xff] {
        let mut coordinator = coordinator();
        let (_exchange_id, adv_id, address) = start_acquisition(&mut coordinator, now);
        let effects = coordinator.on_phone_switch_response(
            rejection,
            adv_id,
            address,
            now + Duration::from_secs(1),
        );
        assert_eq!(
            count_pull_effects(&effects),
            0,
            "rejected result {rejection} must never pull A2DP, got {effects:?}"
        );
        assert!(
            coordinator.pending_exchange().is_none(),
            "rejected result {rejection} must clear the pending exchange"
        );
    }
}

// [FR-033 | FR-031 | BR-006 | UR-010 | SC-103 | spec-open-issues-fixes
// Requirement "Pending exchange lifecycle" Scenario "Reconnect invalidates old
// exchange"]
// GIVEN a pending exchange exists and the phone channel reconnects, WHEN the
// old exchange's reply arrives after the reconnect, THEN the old reply is
// ignored and only a newly current exchange may trigger an A2DP pull.
#[test]
fn reconnect_invalidates_old_exchange_and_only_current_exchange_pulls() {
    let now = Instant::now();
    let mut coordinator = coordinator();
    let (_exchange_id, adv_id, address) = start_acquisition(&mut coordinator, now);

    coordinator.on_channel_reconnected();
    assert!(
        coordinator.pending_exchange().is_none(),
        "a reconnect must invalidate the old pending exchange"
    );

    let stale = coordinator.on_phone_switch_response(1, adv_id, address, now + Duration::from_secs(1));
    assert_eq!(
        count_pull_effects(&stale),
        0,
        "a stale reply after reconnect must be ignored, got {stale:?}"
    );

    let later = now + Duration::from_secs(11);
    let (_new_id, new_adv_id, new_address) = start_acquisition(&mut coordinator, later);
    let current = coordinator.on_phone_switch_response(
        1,
        new_adv_id,
        new_address,
        later + Duration::from_secs(1),
    );
    assert_eq!(
        count_pull_effects(&current),
        1,
        "a current exchange after reconnect must still pull A2DP once, got {current:?}"
    );
}

// [FR-033 | FR-031 | BR-006 | UR-010 | SC-103 | spec-open-issues-fixes
// Requirement "Pending exchange lifecycle" Scenario "Overlapping local playback
// and phone request"]
// GIVEN a phone handoff exchange is pending, WHEN a local playback watcher
// observation arrives while it is current, THEN the coordinator keeps one
// current pending exchange without a duplicate request or pull, and the single
// successful reply yields exactly one A2DP pull.
#[test]
fn overlapping_local_playback_and_phone_request_keep_one_exchange() {
    let now = Instant::now();
    let mut coordinator = coordinator();
    let (exchange_id, adv_id, address) = start_acquisition(&mut coordinator, now);

    let overlap = coordinator.observe_media(handoff::MediaObservation::AudioStarted, now);
    assert_eq!(
        count_pull_effects(&overlap),
        0,
        "an overlapping media observation must not pull A2DP, got {overlap:?}"
    );
    assert!(
        !has_switch_request(&overlap),
        "an overlapping media observation must not dispatch a second exchange, got {overlap:?}"
    );
    let pending = coordinator
        .pending_exchange()
        .expect("one current pending exchange must remain");
    assert_eq!(
        pending.id, exchange_id,
        "the pending exchange identity must stay unchanged under overlap"
    );

    let reply = coordinator.on_phone_switch_response(1, adv_id, address, now + Duration::from_secs(1));
    assert_eq!(
        count_pull_effects(&reply),
        1,
        "the serialized exchange must pull A2DP exactly once, got {reply:?}"
    );
    assert!(coordinator.pending_exchange().is_none());
}

// [FR-034 | BR-006 | UR-010 | SC-103 | spec-open-issues-fixes Requirement
// "Preserved handoff policies" Scenarios "Dwell suppresses rapid transfer" and
// "Call handling preserved"]
// GIVEN a handoff request was sent less than 10 s ago and GIVEN an active HFP
// call, WHEN a new trigger reaches the policy, THEN the request is suppressed
// inside the 10 s dwell (boundary at 10 s proceeds), media-reason requests are
// blocked during the call, and call-reason requests remain allowed.
#[test]
fn dwell_and_call_policy_are_preserved() {
    let now = Instant::now();
    let dwell = Duration::from_secs(10);
    let mut state = handoff::SwitchState::default();
    assert!(state.dwell_elapsed(now, dwell), "no prior request allows the first transfer");
    state.last_request = Some(now);

    assert!(
        !state.dwell_elapsed(now + Duration::from_millis(9_999), dwell),
        "9999 ms is inside the 10 s dwell boundary"
    );
    assert!(
        state.dwell_elapsed(now + dwell, dwell),
        "the 10 s dwell boundary must allow a new transfer"
    );
    assert!(!state.may_request(
        now + Duration::from_secs(9),
        dwell,
        handoff::SwitchReason::Media
    ));
    assert!(state.may_request(now + dwell, dwell, handoff::SwitchReason::Media));

    state.call.observe_call_state(true);
    assert!(
        !state.may_request(
            now + Duration::from_secs(20),
            dwell,
            handoff::SwitchReason::Media
        ),
        "an active HFP call must block media-reason switching"
    );
    assert!(
        state.may_request(
            now + Duration::from_secs(20),
            dwell,
            handoff::SwitchReason::Call
        ),
        "call-reason switching must remain allowed during an active call"
    );
    state.call.observe_call_state(false);
    assert!(state.may_request(
        now + Duration::from_secs(20),
        dwell,
        handoff::SwitchReason::Media
    ));
}

// [FR-034 | BR-006 | UR-010 | SC-103 | spec-open-issues-fixes Requirement
// "Preserved handoff policies" Scenario "Release reply after teardown"]
// GIVEN a phone release request, WHEN the coordinator answers the phone, THEN
// pause verification and profile teardown completion (or its reported failure)
// precede the single release reply, in either report order. The reply carries
// result 1 for verified success and result 0 when a report failed.
#[test]
fn release_reply_waits_for_pause_and_teardown_reports() {
    let now = Instant::now();
    let address = ble::coc_session::parse_address(BUDS).expect("fixture BUDS address parses");
    let adv_id = ble::coc_session::advertisement_id(address);

    // Success, pause reported before teardown.
    let mut pause_first = coordinator();
    let begin = pause_first.on_phone_switch_request(
        adv_id,
        address,
        ble::coc_session::REASON_MEDIA,
        now,
    );
    let release_id = release_effect(&begin).expect("a phone request must begin a release");
    assert!(
        !has_switch_response(&begin),
        "the release reply must not be emitted before pause and teardown reports, got {begin:?}"
    );
    let after_pause = pause_first.report_release_pause(release_id, true);
    assert!(
        !has_switch_response(&after_pause),
        "the release reply must wait for profile teardown, got {after_pause:?}"
    );
    let after_teardown = pause_first.report_release_teardown(release_id, true);
    assert_eq!(
        switch_responses(&after_teardown),
        vec![(1, adv_id, address)],
        "exactly one success reply (result 1) follows verified pause and teardown, got {after_teardown:?}"
    );

    // Success, teardown reported before pause: still no reply until pause.
    let mut teardown_first = coordinator();
    let begin = teardown_first.on_phone_switch_request(
        adv_id,
        address,
        ble::coc_session::REASON_MEDIA,
        now,
    );
    let release_id = release_effect(&begin).expect("a phone request must begin a release");
    let teardown_only = teardown_first.report_release_teardown(release_id, true);
    assert!(
        switch_responses(&teardown_only).is_empty(),
        "teardown without pause verification must not reply yet, got {teardown_only:?}"
    );
    let after_pause = teardown_first.report_release_pause(release_id, true);
    assert_eq!(
        switch_responses(&after_pause),
        vec![(1, adv_id, address)],
        "exactly one reply follows once pause is verified after teardown, got {after_pause:?}"
    );

    // Failed teardown report: the failure is reported before the reply, which
    // carries result 0 so the phone does not see a success.
    let mut failed = coordinator();
    let begin = failed.on_phone_switch_request(
        adv_id,
        address,
        ble::coc_session::REASON_MEDIA,
        now,
    );
    let release_id = release_effect(&begin).expect("a phone request must begin a release");
    let _ = failed.report_release_pause(release_id, true);
    let failed_reply = failed.report_release_teardown(release_id, false);
    assert_eq!(
        switch_responses(&failed_reply),
        vec![(0, adv_id, address)],
        "a reported teardown failure must produce exactly one failure reply (result 0), got {failed_reply:?}"
    );

    // Failed pause report after teardown: also produces a failure reply.
    let mut failed_pause = coordinator();
    let begin = failed_pause.on_phone_switch_request(
        adv_id,
        address,
        ble::coc_session::REASON_MEDIA,
        now,
    );
    let release_id = release_effect(&begin).expect("a phone request must begin a release");
    let teardown_only = failed_pause.report_release_teardown(release_id, true);
    assert!(
        switch_responses(&teardown_only).is_empty(),
        "a successful teardown alone must wait for the pause report, got {teardown_only:?}"
    );
    let failed_pause_reply = failed_pause.report_release_pause(release_id, false);
    assert_eq!(
        switch_responses(&failed_pause_reply),
        vec![(0, adv_id, address)],
        "a failed pause report must produce exactly one failure reply (result 0), got {failed_pause_reply:?}"
    );
}

fn switch_responses(effects: &[handoff::CoordinatorEffect]) -> Vec<(u8, u16, [u8; 6])> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            handoff::CoordinatorEffect::SendSwitchResponse {
                result,
                adv_id,
                address,
            } => Some((*result, *adv_id, *address)),
            _ => None,
        })
        .collect()
}

// --- CoC readiness gate ----------------------------------------------------

// [FR-037 | UR-010 | BR-006 | SC-105 | spec-open-issues-fixes
// Requirement "CoC readiness gate before the Samsung handshake"]
// Contract: CocReadiness::check accepts only a connected socket with
// negotiated high security and reports the failed check. The handshake
// consumer that logs and blocks on this result is not exercised here.
#[test]
fn coc_readiness_gate_requires_connectivity_and_negotiated_security() {
    let ready = ble::coc_session::CocReadiness::new(true, Some(bluer::l2cap::SecurityLevel::High));
    assert!(ready.check().is_ok(), "connected and secured channel is ready");

    let disconnected =
        ble::coc_session::CocReadiness::new(false, Some(bluer::l2cap::SecurityLevel::High));
    let failure = disconnected
        .check()
        .expect_err("a disconnected CoC socket must block the handshake");
    assert_eq!(
        failure,
        ble::coc_session::ReadinessFailure::NotConnected
    );
    assert!(
        failure.to_string().contains("connect"),
        "the connectivity failure must name the connection problem, got {failure}"
    );

    let unsecured = ble::coc_session::CocReadiness::new(true, None);
    let failure = unsecured
        .check()
        .expect_err("a connected socket without negotiated security must block the handshake");
    assert_eq!(
        failure,
        ble::coc_session::ReadinessFailure::SecurityNotNegotiated
    );
    assert!(
        failure.to_string().contains("security"),
        "the security failure must name the security problem, got {failure}"
    );

    let unconnected_unsecured = ble::coc_session::CocReadiness::new(false, None);
    assert_eq!(
        unconnected_unsecured.check().expect_err("both checks fail"),
        ble::coc_session::ReadinessFailure::NotConnected,
        "connectivity is checked before negotiated security"
    );
}

// --- Profile ownership and route readiness instrumentation ----------------

// [FR-039 | NFR-010 | UR-012 | BR-006 | SC-105 | spec-open-issues-fixes
// Requirement "Profile ownership and route readiness instrumentation"
// Scenarios "Profile ownership change observed", "Route readiness change
// observed", "No credential exposure"]
// GIVEN Linux acquires/releases the Buds audio profile and the route
// transitions between ready and not ready, WHEN instrumentation records are
// observed, THEN they state the new owner/reason and readiness state, stay
// bounded single-line human-readable text, and carry no credential material.
#[test]
fn ownership_and_route_records_are_observable_bounded_and_credential_free() {
    let mut coordinator = coordinator();

    coordinator.observe_profile_ownership(
        handoff::ProfileOwnershipObservation::linux_a2dp(),
        "a2dp-acquired",
    );
    let owner = coordinator
        .last_ownership_record()
        .expect("profile ownership change must leave an observable record")
        .to_string();
    assert!(owner.contains("owner=linux"), "got {owner}");
    assert!(owner.contains("reason=a2dp-acquired"), "got {owner}");

    coordinator.observe_route_readiness(true, "route-ready");
    let ready = coordinator
        .last_route_record()
        .expect("route readiness transition must leave an observable record")
        .to_string();
    assert!(ready.contains("ready=true"), "got {ready}");
    assert!(ready.contains("reason=route-ready"), "got {ready}");

    coordinator.observe_route_readiness(false, "route-lost");
    let not_ready = coordinator
        .last_route_record()
        .expect("route not-ready transition must leave an observable record")
        .to_string();
    assert!(not_ready.contains("ready=false"), "got {not_ready}");

    let long_owner = format!("owner-{}", "x".repeat(200));
    let long_reason = format!("reason\nwith\nlines-{}", "y".repeat(200));
    let bounded = handoff::profile_ownership_record(&long_owner, &long_reason);
    assert!(
        !bounded.contains('\n'),
        "instrumentation records must be single-line, got {bounded}"
    );
    assert!(
        bounded.chars().count() <= 200,
        "instrumentation records must stay bounded, got {} chars",
        bounded.chars().count()
    );
    assert!(bounded.starts_with("profile-ownership "), "got {bounded}");
    assert!(bounded.contains("owner="), "got {bounded}");
    assert!(bounded.contains("reason="), "got {bounded}");

    let bounded_route = handoff::route_readiness_record(false, &long_reason);
    assert!(
        !bounded_route.contains('\n'),
        "route records must be single-line, got {bounded_route}"
    );
    assert!(
        bounded_route.chars().count() <= 200,
        "route records must stay bounded, got {} chars",
        bounded_route.chars().count()
    );
    assert!(bounded_route.starts_with("route-readiness "), "got {bounded_route}");
    assert!(bounded_route.contains("ready=false"), "got {bounded_route}");

    for record in [
        owner.as_str(),
        ready.as_str(),
        not_ready.as_str(),
        bounded.as_str(),
        bounded_route.as_str(),
    ] {
        let lower = record.to_ascii_lowercase();
        for secret in ["account_key", "password", "bearer ", "certificate=", "token="] {
            assert!(
                !lower.contains(secret),
                "instrumentation record must not expose credentials ({secret}): {record}"
            );
        }
    }
}

// --- Setup guidance for BlueZ experimental mode -----------------------------

// [SCN-050 | spec-ble-advertisement | FR-043 | FR-046 | UR-013 | BR-009 |
// SC-109 | TC-007 | BT-008]
// GIVEN a user reads setup guidance, WHEN they inspect the experimental mode
// text, THEN it mentions enabling BlueZ experimental mode for extended
// advertising and scan-response carriers and states the 22-byte base-payload
// fallback remains valid without experimental mode.
#[test]
fn bluez_dropin_guidance_mentions_experimental_carriers_and_base_fallback() {
    for bluetoothd in [Some("/usr/lib/bluetooth/bluetoothd"), None] {
        let text = setup::bluez_dropin_guidance_text(bluetoothd);
        let lower = text.to_ascii_lowercase();
        assert!(
            lower.contains("experimental mode"),
            "guidance must mention experimental mode: {text}"
        );
        assert!(
            text.contains("-E") && text.contains("--experimental"),
            "guidance must name -E and --experimental: {text}"
        );
        assert!(
            lower.contains("extended advertising"),
            "guidance must mention extended advertising: {text}"
        );
        assert!(
            lower.contains("scan-response") || lower.contains("scan response"),
            "guidance must mention scan-response carriers: {text}"
        );
        assert!(
            lower.contains("22-byte"),
            "guidance must name the 22-byte base payload: {text}"
        );
        assert!(
            lower.contains("base-payload fallback") || lower.contains("base payload fallback"),
            "guidance must name the base-payload fallback: {text}"
        );
        assert!(
            lower.contains("remains valid") && lower.contains("without experimental mode"),
            "guidance must state the base fallback remains valid without experimental mode: {text}"
        );
        assert!(
            !lower.contains("not required for the current code path"),
            "guidance must not claim experimental mode is unused: {text}"
        );
    }

    let installed = setup::bluez_dropin_guidance_text(Some("/usr/lib/bluetooth/bluetoothd"));
    assert!(installed.contains("ExecStart="), "got {installed}");
    let exec_line = installed
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("ExecStart=") && line.contains(" -E"))
        .unwrap_or_else(|| {
            panic!("drop-in guidance must include an ExecStart= line with -E: {installed}")
        });
    assert!(
        exec_line.contains("/usr/lib/bluetooth/bluetoothd"),
        "drop-in ExecStart must run bluetoothd with -E: {exec_line}"
    );
    assert!(
        installed.contains("sudo install -Dm644"),
        "guidance must show the optional drop-in install command: {installed}"
    );
    assert!(
        installed.to_ascii_lowercase().contains("steamos"),
        "guidance must keep the SteamOS note: {installed}"
    );

    let missing = setup::bluez_dropin_guidance_text(None);
    assert!(
        missing.contains("No bluetoothd executable was found"),
        "missing-bluetoothd guidance must stay explicit: {missing}"
    );
}
