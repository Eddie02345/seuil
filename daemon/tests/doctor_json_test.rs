//! Black-box acceptance tests for the `seuil doctor --json` contract.
//!
//! [AC-8 | SPEC-001 | FR-001 | FR-050 | UR-002 | UR-015 | BR-003]
//! [AC-9 | SPEC-001 | FR-050 | UR-015] Plain doctor output stays unchanged.
//! Exit-2 delivery uses a read-only stdout so the check runner fails
//! internally without touching the network, BlueZ, or hardware. Pending live
//! SteamOS checks remain unverified and are not claimed here.

#![allow(dead_code)]

use std::fs::{self, OpenOptions};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(tag: &str) -> PathBuf {
    let token = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "seuil-doctor-json-{tag}-{}-{token}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("create temp dir");
    path
}

struct Isolated {
    root: PathBuf,
    home: PathBuf,
    path_dir: PathBuf,
}

impl Isolated {
    fn new(tag: &str) -> Self {
        let root = temp_dir(tag);
        let home = root.join("home");
        let path_dir = root.join("bin");
        fs::create_dir_all(&home).expect("home");
        fs::create_dir_all(&path_dir).expect("empty PATH dir");
        Self {
            root,
            home,
            path_dir,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_seuil"));
        command
            .args(args)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("XDG_CACHE_HOME", self.home.join(".cache"))
            .env("XDG_RUNTIME_DIR", self.home.join("run"))
            .env("MCFDS_CONFIG_DIR", self.home.join(".config/seuil"))
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                format!("unix:path={}", self.home.join("no-system-bus").display()),
            )
            .env("DBUS_SESSION_BUS_ADDRESS", "")
            .env("PATH", &self.path_dir);
        command
    }
}

impl Drop for Isolated {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn run_json(isolated: &Isolated) -> (i32, String, String) {
    let output = isolated
        .command(&["doctor", "--json"])
        .output()
        .expect("run seuil doctor --json");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

// [AC-8 | SPEC-001 | FR-001 | FR-050 | UR-015 | BR-003]
// Valid: `seuil doctor --json` prints one JSON array of objects with exactly
// the documented fields and status markers; the blocking exit code is 1 in the
// isolated environment; stdout carries no human text.
#[test]
fn doctor_json_prints_documented_array_schema_and_exit_code() {
    let isolated = Isolated::new("schema");
    let (code, stdout, stderr) = run_json(&isolated);
    assert_eq!(
        code, 1,
        "isolated doctor must report a blocking failure: {stdout} {stderr}"
    );
    assert!(
        stderr.is_empty(),
        "healthy JSON output must not write stderr: {stderr}"
    );
    let lines: Vec<&str> = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "stdout must be one JSON array line: {stdout}"
    );
    assert!(
        !stdout.contains("pass  ") && !stdout.contains("fail  "),
        "JSON mode must not emit plain doctor text: {stdout}"
    );
    let value: serde_json::Value = serde_json::from_str(lines[0]).expect("stdout parses as JSON");
    let array = value.as_array().expect("doctor JSON is an array");
    assert!(!array.is_empty(), "doctor must return check objects");

    let mut names = Vec::new();
    for item in array {
        let object = item.as_object().expect("each check is an object");
        assert_eq!(
            object.len(),
            4,
            "each check object must carry exactly blocking, name, status, detail: {object:?}"
        );
        let blocking = object
            .get("blocking")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or_else(|| panic!("blocking must be a bool: {object:?}"));
        let name = object
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| panic!("name must be a string: {object:?}"));
        let status = object
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| panic!("status must be a string: {object:?}"));
        let detail = object
            .get("detail")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| panic!("detail must be a string: {object:?}"));
        assert!(
            matches!(status, "pass" | "info" | "warn" | "fail"),
            "status must be one of pass/info/warn/fail, got {status}"
        );
        if status == "info" || status == "warn" {
            assert!(!blocking, "info/warn checks must not block: {object:?}");
        }
        if status == "fail" {
            assert!(
                blocking,
                "a fail check in the blocking set must carry blocking=true: {object:?}"
            );
        }
        assert!(
            !detail.is_empty(),
            "detail must explain the check: {object:?}"
        );
        names.push(name.to_string());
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
            "user-unit"
        ],
        "doctor JSON must serialize the existing check set once per check"
    );
    // Info lines must exist and carry blocking=false.
    let info_checks = array
        .iter()
        .filter(|item| item.get("status").and_then(serde_json::Value::as_str) == Some("info"))
        .count();
    assert!(
        info_checks >= 1,
        "advisory info checks must remain in JSON output: {stdout}"
    );
    // No secret material or callback URL in details.
    for needle in [
        "ms-app://",
        "http://",
        "https://",
        "userauth_token",
        "account_key",
    ] {
        assert!(
            !stdout.contains(needle),
            "doctor JSON must not contain secret or URL material ({needle}): {stdout}"
        );
    }
    // Read-only doctor must not create configuration or unit files.
    assert!(
        !isolated.home.join(".config/seuil").exists(),
        "doctor --json must not create config or credential files"
    );
    assert!(
        !isolated
            .home
            .join(".config/systemd/user/seuil.service")
            .exists(),
        "doctor --json must not create a unit file"
    );
}

// [AC-9 | SPEC-001 | FR-001 | FR-050 | UR-002 | UR-015]
// Plain doctor output stays byte-for-byte plain text: one tagged line per
// check, no JSON, same names, and the same exit code contract.
#[test]
fn plain_doctor_output_stays_unchanged_with_json_flag_absent() {
    let isolated = Isolated::new("plain");
    let json_run = run_json(&isolated);
    let output = isolated
        .command(&["doctor"])
        .output()
        .expect("run plain seuil doctor");
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(
        code, json_run.0,
        "plain and JSON doctor must agree on exit code"
    );
    assert!(
        !stdout.trim_start().starts_with('['),
        "plain doctor must not print JSON: {stdout}"
    );
    let lines: Vec<&str> = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(
        lines.len(),
        8,
        "plain doctor prints one line per check: {stdout}"
    );
    let mut names = Vec::new();
    for line in &lines {
        let mut columns = line.split_whitespace();
        let tag = columns.next().unwrap_or("");
        assert!(
            matches!(tag, "pass" | "info" | "warn" | "fail"),
            "plain doctor lines keep their tag vocabulary: {line}"
        );
        let name = columns.next().unwrap_or("");
        assert!(
            !name.is_empty(),
            "plain doctor line lacks a check name: {line}"
        );
        names.push(name.to_string());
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
            "user-unit"
        ]
    );
}

// [AC-8 | SPEC-001 | FR-050 | FR-001 | UR-015 | BR-003]
// Boundary / internal error: when the check runner cannot write stdout it
// exits 2, leaves stdout empty, and writes exactly one redacted stderr line
// naming the failing subsystem.
#[test]
fn doctor_json_exit_two_has_empty_stdout_and_one_redacted_stderr_line() {
    let isolated = Isolated::new("exit2");
    // /dev/full fails every write with ENOSPC, forcing the check-runner output
    // path to fail internally; nothing can reach stdout in this mode.
    let full = OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .expect("open /dev/full");
    let output = isolated
        .command(&["doctor", "--json"])
        .stdout(Stdio::from(full))
        .output()
        .expect("run doctor --json with failing stdout");
    let code = output.status.code().unwrap_or(-1);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(
        code, 2,
        "internal check-runner failure must exit 2: {stderr}"
    );
    assert!(
        !stderr.contains("\"blocking\""),
        "stdout failure must not emit JSON on stderr: {stderr}"
    );
    let lines: Vec<&str> = stderr
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "exit 2 must write exactly one stderr line: {stderr}"
    );
    assert!(
        lines[0].starts_with("internal error:"),
        "stderr line must be a redacted internal error: {stderr}"
    );
    assert!(
        lines[0].contains("doctor stdout") || lines[0].contains("doctor"),
        "stderr line must name the failing subsystem: {stderr}"
    );
    for needle in ["ms-app://", "http://", "https://", "token"] {
        assert!(
            !stderr.contains(needle),
            "exit-2 stderr must be redacted ({needle}): {stderr}"
        );
    }
}

// [AC-8 | SPEC-001 | FR-050 | UR-015] Boundary: plain doctor uses the same
// exit-2 contract (non-zero, one error line, never a pass claim).
#[test]
fn plain_doctor_failure_to_write_stdout_exits_two() {
    let isolated = Isolated::new("plain-exit2");
    let full = OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .expect("open /dev/full");
    let output = isolated
        .command(&["doctor"])
        .stdout(Stdio::from(full))
        .output()
        .expect("run plain doctor with failing stdout");
    let code = output.status.code().unwrap_or(-1);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(
        code, 2,
        "plain doctor internal failure must exit 2: {stderr}"
    );
    let lines: Vec<&str> = stderr
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(lines.len(), 1, "exit 2 must write one error line: {stderr}");
    assert!(
        lines[0].contains("internal error"),
        "stderr must report an internal error: {stderr}"
    );
}
