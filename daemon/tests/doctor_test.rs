//! Black-box tests for the doctor exit contract and output format.
//!
//! Covers:
//! - FR-001: `seuil doctor` runs every check, prints one line per check, and
//!   exits 0 when all pass, 1 when any blocking check fails
//! - NFR-005: one line per check, each naming the check, its result, and for
//!   failures the next action
//!
//! The isolated-home run always lacks credentials and exits 1, so the
//! blocking-failure test asserts exit 1 and a credentials fail line naming a
//! next action; the output-shape test accepts the machine-dependent {0, 1}.

#![allow(dead_code)]

use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;

fn current_uid() -> std::io::Result<u32> {
    Ok(fs::metadata("/proc/self")?.uid())
}

/// Private random test directory owned by the current user, cleaned up on drop.
struct DoctorTestDir {
    path: PathBuf,
}

impl DoctorTestDir {
    fn new(tag: &str) -> Self {
        let own_uid = current_uid().expect("read current test uid");
        let base = std::env::temp_dir();
        for _ in 0..16 {
            let path = base.join(format!("seuil-doctor-{tag}-{}", uuid::Uuid::new_v4()));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let meta = fs::symlink_metadata(&path).expect("stat doctor test dir");
                    if !meta.file_type().is_dir()
                        || meta.uid() != own_uid
                        || meta.mode() & 0o077 != 0
                    {
                        let _ = fs::remove_dir_all(&path);
                        panic!(
                            "doctor test directory is not a private owned directory: {}",
                            path.display()
                        );
                    }
                    return Self { path };
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create doctor test directory: {error}"),
            }
        }
        panic!("could not create a unique doctor test directory");
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for DoctorTestDir {
    fn drop(&mut self) {
        if let Ok(meta) = fs::symlink_metadata(&self.path)
            && meta.file_type().is_dir()
            && current_uid().is_ok_and(|uid| uid == meta.uid())
        {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn run_doctor() -> (i32, String, String) {
    let home = DoctorTestDir::new("run");
    let output = Command::new(env!("CARGO_BIN_EXE_seuil"))
        .arg("doctor")
        .env("HOME", home.path())
        .env("MCFDS_CONFIG_DIR", home.path())
        .env("XDG_RUNTIME_DIR", home.path())
        .output()
        .expect("the built binary must run");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn names_next_action(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "run `", "run ", "rerun ", "setup", "start ", "restart ", "install ", "fix ", "pass ",
    ]
    .iter()
    .any(|verb| lower.contains(verb))
}

// [FR-001 | FR-NFR 2.1 | NFR-005 | FR-NFR 3.4] The doctor prints one line per
// check with the settled tag vocabulary and exits 0 or 1 (machine-dependent).
#[test]
fn doctor_prints_one_line_per_check_with_tag_vocabulary() {
    let (code, stdout, _stderr) = run_doctor();
    assert!(
        code == 0 || code == 1,
        "the doctor exit code must be 0 or 1 on this machine, got {code}"
    );
    let lines: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut names = Vec::new();
    for line in &lines {
        let mut columns = line.split_whitespace();
        let tag = columns.next().unwrap_or("");
        assert!(
            matches!(tag, "pass" | "info" | "warn" | "fail"),
            "each doctor line must start with a result tag, got: {line}"
        );
        let name = columns.next().unwrap_or("");
        assert!(
            !name.is_empty(),
            "each doctor line must name the check in its second column, got: {line}"
        );
        assert!(
            columns.next().is_some(),
            "each doctor line must report the check result after its name, got: {line}"
        );
        names.push(name);
    }
    names.sort_unstable();
    assert_eq!(
        names,
        vec![
            "adapter",
            "bluez",
            "coc-psm",
            "credentials",
            "experimental",
            "pipewire",
            "steamos",
            "user-unit",
        ],
        "doctor must print exactly one line per check, naming each check once, got: {lines:?}"
    );
}

// [FR-001 | FR-NFR 2.1 Scenario "Credentials absent is blocking"] GIVEN no
// credentials in the test home, WHEN the doctor runs, THEN the credentials
// check fails and names a next action, and the run is not reported as a
// success.
#[test]
fn doctor_reports_blocking_failures_with_a_next_action() {
    let (code, stdout, _stderr) = run_doctor();
    assert_eq!(
        code, 1,
        "with no credentials in the isolated test home, the doctor must exit 1, got {code}: {stdout}"
    );
    let fail_lines: Vec<&str> = stdout
        .lines()
        .filter(|l| l.split_whitespace().next() == Some("fail"))
        .collect();
    assert!(
        !fail_lines.is_empty(),
        "with no credentials, at least one check must fail: {stdout}"
    );
    for line in &fail_lines {
        assert!(
            names_next_action(line),
            "a failing check must name the next action, got: {line}"
        );
    }
    let credentials_line = fail_lines
        .iter()
        .find(|line| line.split_whitespace().nth(1) == Some("credentials"))
        .unwrap_or_else(|| {
            panic!("with no credentials, the credentials check must emit a fail line: {stdout}")
        });
    assert!(
        names_next_action(credentials_line),
        "the credentials fail line must name a next action, got: {credentials_line}"
    );
}

// [FR-001 | FR-NFR 2.1 Scenario "PSM reported as observed"] The PSM check
// depends on a live advertisement, so only the line's presence and the
// default-constant note vocabulary can be asserted here. Live run must
// observe: a PSM 0x0081 advertisement reports as observed without failing,
// and a failed CoC connect fails the check.
#[test]
#[ignore = "needs a live PSM advertisement; the CoC PSM check needs BLE hardware"]
fn doctor_reports_observed_psm_without_failing_on_difference() {}

// [SCN-050 | spec-ble-advertisement | FR-043 | FR-046 | UR-013 | BR-009 |
// SC-109 | TC-007 | BT-008]
// GIVEN the doctor inspects the running bluetoothd, WHEN it prints the
// advisory experimental line, THEN the line mentions enabling BlueZ
// experimental mode for extended advertising and scan-response carriers and
// states the 22-byte base fallback remains valid without experimental mode.
#[test]
fn doctor_experimental_line_mentions_required_mode_and_base_fallback() {
    let (code, stdout, _stderr) = run_doctor();
    assert!(
        code == 0 || code == 1,
        "the doctor exit code must be 0 or 1 on this machine, got {code}"
    );
    let line = stdout
        .lines()
        .find(|line| line.contains("experimental"))
        .unwrap_or_else(|| panic!("doctor must print an experimental line, got: {stdout}"));
    let tag = line.split_whitespace().next().unwrap_or("");
    assert_eq!(
        tag, "info",
        "the experimental check is advisory and non-blocking, got: {line}"
    );
    let lower = line.to_ascii_lowercase();
    assert!(
        lower.contains("experimental mode"),
        "doctor line must mention experimental mode: {line}"
    );
    assert!(
        line.contains("-E") && line.contains("--experimental"),
        "doctor line must name -E and --experimental: {line}"
    );
    assert!(
        lower.contains("extended advertising"),
        "doctor line must mention extended advertising: {line}"
    );
    assert!(
        lower.contains("scan-response") || lower.contains("scan response"),
        "doctor line must mention scan-response carriers: {line}"
    );
    assert!(
        lower.contains("22-byte"),
        "doctor line must name the 22-byte base payload: {line}"
    );
    assert!(
        lower.contains("base-payload fallback") || lower.contains("base payload fallback"),
        "doctor line must name the base-payload fallback: {line}"
    );
    assert!(
        lower.contains("remains valid") && lower.contains("without it"),
        "doctor line must state the base fallback remains valid without experimental mode: {line}"
    );
    assert!(
        !lower.contains("not required for the current code path"),
        "doctor line must not claim the flag is unused: {line}"
    );
}
