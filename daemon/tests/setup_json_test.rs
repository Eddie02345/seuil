//! Black-box acceptance tests for the `seuil setup --json` contract.
//!
//! [AC-5 | SPEC-001 | FR-050 | FR-049 | UR-014 | UR-015 | BR-010]
//! [AC-6 | SPEC-001 | FR-049 | UR-014] Paired selection validation
//! [AC-7 | SPEC-001 | FR-050 | UR-014] Apply validation, redaction, result file
//! Uses isolated HOME/XDG dirs, fake PATH scripts, and an unreachable system bus
//! for BlueZ failure. No live BlueZ, network, display, or physical Deck is
//! used; pending live SteamOS checks remain unverified.

#![allow(dead_code)]
#![allow(unused_imports)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[path = "../src/protocol/mod.rs"]
mod protocol;

#[path = "../src/auth/mod.rs"]
mod auth;

#[path = "../src/config.rs"]
mod config;

#[path = "../src/setup.rs"]
mod setup;

mod doctor {
    pub fn command_available(_name: &str) -> bool {
        true
    }
}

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

/// Scriptable auth entry-point shim for the in-process `run_enroll_json`
/// tests. The real auth flow needs network and a live browser; this shim is
/// selected by the test-only `SEUIL_TEST_AUTH_MODE` variable in the included
/// setup module and emits the same NDJSON progress lines the auth module emits
/// under JSON output mode. [SPEC-001 | FR-050]
fn shim_event(name: &str) {
    // Write directly to fd 1 so libtest output capture does not intercept the
    // NDJSON lines emitted by the scripted auth shim.
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{{\"event\":\"{name}\"}}");
}

async fn run_auth(_cli: &Cli) -> anyhow::Result<()> {
    let mode = std::env::var("SEUIL_TEST_AUTH_MODE").unwrap_or_default();
    match mode.as_str() {
        "ordered" => {
            shim_event("browser_started");
            shim_event("waiting_callback");
            Ok(())
        }
        "pasted" => {
            shim_event("browser_started");
            shim_event("waiting_callback");
            let line = auth::read_stdin_line().await.ok_or_else(|| {
                anyhow::Error::new(auth::AuthError::Protocol(
                    "the terminal input closed before a callback URL was pasted".into(),
                ))
            })?;
            let normalized = auth::normalize_callback_input(&line);
            if let Some(path) = std::env::var_os("SEUIL_TEST_AUTH_RECORD") {
                let _ = fs::write(path, &normalized);
            }
            if normalized.is_empty() {
                return Err(anyhow::Error::new(auth::AuthError::Protocol(
                    "no Samsung callback URL was provided".into(),
                )));
            }
            Ok(())
        }
        "timeout" => {
            shim_event("browser_started");
            shim_event("waiting_callback");
            Err(anyhow::Error::new(auth::AuthError::Protocol(
                "Samsung sign-in callback timed out".into(),
            )))
        }
        "cancel" => {
            shim_event("browser_started");
            shim_event("waiting_callback");
            Err(anyhow::Error::new(auth::AuthError::Protocol(
                "the terminal input closed before a callback URL was pasted".into(),
            )))
        }
        "error" => {
            shim_event("browser_started");
            shim_event("waiting_callback");
            Err(anyhow::Error::new(auth::AuthError::Protocol(
                "Samsung sign-in failed token=XSENTRY_account_key_marker https://secret.example/callback"
                    .into(),
            )))
        }
        "interactive" => {
            let sign_in_uri = std::env::var("SEUIL_TEST_SIGNIN_URI").unwrap_or_else(|_| {
                "https://account.samsung.com/accounts/ANDROIDSDK/signIn?svcParam=SECRET_SIGNIN_SVC&state=STATE_SECRET".into()
            });
            if let Ok(ms) = std::env::var("SEUIL_TEST_CALLBACK_TIMEOUT_MS")
                && let Ok(ms) = ms.parse::<u64>()
            {
                auth::set_test_callback_timeout(std::time::Duration::from_millis(ms));
            }
            let oauth =
                auth::SamsungOAuth::new("eu-auth2.samsungosp.com").map_err(anyhow::Error::new)?;
            let result = oauth
                .interactive_login(&sign_in_uri)
                .await
                .map(|_| ())
                .map_err(anyhow::Error::new);
            auth::clear_test_callback_timeout();
            result
        }
        _ => Ok(()),
    }
}

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn temp_root(tag: &str) -> PathBuf {
    let token = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "seuil-setup-json-{tag}-{}-{token}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create temp root");
    root
}

struct Isolated {
    root: PathBuf,
    home: PathBuf,
    config_dir: PathBuf,
    path_dir: PathBuf,
}

impl Isolated {
    fn new(tag: &str) -> Self {
        let root = temp_root(tag);
        let home = root.join("home");
        let config_dir = home.join(".config/seuil");
        let path_dir = root.join("bin");
        fs::create_dir_all(&home).expect("create HOME");
        fs::create_dir_all(&path_dir).expect("create empty PATH dir");
        Self {
            root,
            home,
            config_dir,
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
            .env("MCFDS_CONFIG_DIR", &self.config_dir)
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                format!("unix:path={}", self.root.join("no-system-bus").display()),
            )
            .env("DBUS_SESSION_BUS_ADDRESS", "")
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .env("https_proxy", "http://127.0.0.1:1")
            .env("PATH", &self.path_dir);
        command
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        self.command(args).output().expect("run seuil")
    }
}

impl Drop for Isolated {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn secret_sentinel(field: &str) -> String {
    format!("XSENTRY_{field}_marker")
}

/// Writes valid credentials into the isolated config dir using the same
/// encrypted store format the binary reads.
fn store_credentials(config_dir: &Path) {
    // Callers hold the serial test lock.
    fs::create_dir_all(config_dir).expect("create config dir");
    fs::set_permissions(config_dir, fs::Permissions::from_mode(0o700)).expect("chmod config dir");
    let previous = std::env::var_os("MCFDS_CONFIG_DIR");
    // SAFETY: serialized by ENV_LOCK.
    unsafe { std::env::set_var("MCFDS_CONFIG_DIR", config_dir) };
    let credentials = auth::Credentials {
        auth_server: "https://auth.test".into(),
        userauth_token: secret_sentinel("userauth_token"),
        user_id: secret_sentinel("user_id"),
        access_token: secret_sentinel("access_token"),
        refresh_token: secret_sentinel("refresh_token"),
        cloud_token: secret_sentinel("cloud_token"),
        private_key: secret_sentinel("private_key"),
        account_key: secret_sentinel("account_key"),
        csr: secret_sentinel("csr"),
        bt_address: "AA:BB:CC:DD:EE:01".into(),
        ..auth::Credentials::default()
    };
    credentials.save().expect("save valid credentials");
    // SAFETY: restore under the lock.
    unsafe {
        match previous {
            Some(value) => std::env::set_var("MCFDS_CONFIG_DIR", value),
            None => std::env::remove_var("MCFDS_CONFIG_DIR"),
        }
    }
}

fn assert_redacted(text: &str) {
    for field in [
        "userauth_token",
        "access_token",
        "refresh_token",
        "cloud_token",
        "private_key",
        "account_key",
        "csr",
    ] {
        let needle = secret_sentinel(field);
        assert!(
            !text.contains(&needle),
            "secret field {field} leaked into output: {text}"
        );
    }
    assert!(
        !text.contains("ms-app://"),
        "callback URL leaked into output: {text}"
    );
}

// [AC-5 | SPEC-001 | FR-050 | UR-014 | UR-015 | BR-010]
// Invalid: BlueZ unreachable on an isolated bus exits non-zero with empty
// stdout and one redacted stderr line, writing no files.
#[test]
fn devices_json_bluez_failure_is_redacted_and_writes_nothing() {
    let _serial = serial();
    let isolated = Isolated::new("devices-failure");
    let output = isolated.run(&["setup", "--devices", "--json"]);
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_ne!(code, 0, "BlueZ failure must exit non-zero");
    assert!(
        stdout.trim().is_empty(),
        "failure must leave stdout empty: {stdout}"
    );
    let lines: Vec<&str> = stderr
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "failure must report one redacted stderr line: {stderr}"
    );
    assert!(
        lines[0].contains("paired Bluetooth devices") || lines[0].contains("error"),
        "stderr must name the failing action: {stderr}"
    );
    assert_redacted(&stderr);
    assert!(
        !lines[0].contains("https://") && !lines[0].contains("http://"),
        "bluez failure must not leak URLs: {stderr}"
    );
    assert!(
        !isolated.home.join(".config/seuil").exists(),
        "devices listing must not write config or credential files"
    );
}

// [AC-5 | SPEC-001 | FR-050 | UR-014] Invalid flag combinations exit non-zero
// with a clear stderr error and no JSON on stdout.
#[test]
fn setup_json_requires_exactly_one_mode_and_json_flag() {
    let _serial = serial();
    for args in [
        vec!["setup", "--json"],
        vec!["setup", "--devices"],
        vec!["setup", "--enroll"],
        vec![
            "setup",
            "--apply",
            "--phone",
            "AA:BB:CC:DD:EE:01",
            "--buds",
            "AA:BB:CC:DD:EE:02",
        ],
        vec!["setup", "--devices", "--enroll", "--json"],
    ] {
        let isolated = Isolated::new("flags");
        let output = isolated.run(&args);
        assert_ne!(
            output.status.code(),
            Some(0),
            "invalid flags must fail: {args:?}"
        );
        assert!(
            output.stdout.is_empty(),
            "invalid flags must print no JSON for {args:?}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(
            !output.stderr.is_empty(),
            "invalid flags must explain the error for {args:?}"
        );
        assert_redacted(&String::from_utf8_lossy(&output.stderr));
    }
}

// [AC-5 | SPEC-001 | FR-050 | FR-049 | UR-014]
// Valid + boundary: with credentials already present and no --reauth,
// `--enroll --json` emits the enrolled NDJSON event and exits 0 with clean
// stdout/stderr and no secret material.
#[test]
fn enroll_json_with_existing_credentials_emits_enrolled_event() {
    let _serial = serial();
    let isolated = Isolated::new("enrolled");
    store_credentials(&isolated.config_dir);
    let output = isolated.run(&["setup", "--enroll", "--json"]);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(
        output.status.code(),
        Some(0),
        "enrolled path must exit 0: {stderr}"
    );
    assert_eq!(stdout, "{\"event\":\"enrolled\"}\n");
    assert!(
        stderr.is_empty(),
        "successful enrollment emits no stderr: {stderr}"
    );
    assert_redacted(&stdout);
    assert_redacted(&stderr);
}

// [AC-5 | SPEC-001 | FR-050 | FR-049 | UR-014 | BR-010]
// Invalid: enrollment failure ends stdout with the terminal failed event,
// writes the same redacted message to stderr, exits non-zero, and prints no
// human progression text or sign-in URI on stdout.
#[test]
fn enroll_json_failure_ends_with_failed_event_and_redacted_stderr() {
    let _serial = serial();
    let isolated = Isolated::new("enroll-failure");
    let child = isolated
        .command(&["setup", "--enroll", "--json", "--bt-address", "not-a-mac"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn enroll");
    // The bt-address validation fails before any browser or network step.
    let output = child.wait_with_output().expect("wait enroll");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_ne!(output.status.code(), Some(0), "failure must exit non-zero");
    let lines: Vec<&str> = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert!(
        !lines.is_empty(),
        "failure must emit a terminal NDJSON event"
    );
    let mut parsed = Vec::new();
    for line in &lines {
        let value: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|error| panic!("non-JSON stdout line {line}: {error}"));
        assert!(
            value.is_object(),
            "each stdout line is a JSON object: {line}"
        );
        parsed.push(value);
    }
    let last = parsed.last().expect("terminal event");
    assert_eq!(
        last.get("event").and_then(serde_json::Value::as_str),
        Some("failed")
    );
    let code = last
        .get("code")
        .and_then(serde_json::Value::as_str)
        .expect("failed event carries a code");
    assert!(
        matches!(code, "timeout" | "cancel" | "error"),
        "failed code must be timeout, cancel, or error, got {code}"
    );
    let message = last
        .get("message")
        .and_then(serde_json::Value::as_str)
        .expect("failed event carries a message");
    assert!(
        !message.is_empty(),
        "failed event must carry a redacted message"
    );
    assert!(
        !stderr.trim().is_empty(),
        "failure must write the redacted message to stderr"
    );
    assert!(
        stderr.trim() == message,
        "stderr must carry the same redacted message: stdout={message:?} stderr={stderr:?}"
    );
    assert_redacted(&stdout);
    assert_redacted(&stderr);
    assert!(
        !stdout.contains("sign-in URL") && !stdout.contains("Samsung sign-in URL"),
        "stdout must carry only NDJSON events, no human progress text: {stdout}"
    );
    assert!(
        !isolated.config_dir.join("credentials.json").exists(),
        "a failed enrollment must not persist credentials"
    );
}

// [AC-5 | SPEC-001 | FR-049 | FR-050 | UR-014]
// Existing callback normalization strips quotes and extracts the `ms-app://`
// URL from a pasted console line; enrollment failure errors map to the
// terminal contract codes timeout, cancel (closed input), and error.
#[test]
fn pasted_callback_normalization_and_failure_code_mapping() {
    let _serial = serial();
    let pasted = "\"ms-app://s-1-15-2-abc/oauth?code=secret-token&state=new\"\n";
    assert_eq!(
        auth::normalize_callback_input(pasted),
        "ms-app://s-1-15-2-abc/oauth?code=secret-token&state=new"
    );
    let console_line =
        "Prevented navigation to ms-app://s-1-15-2-abc/cb?x=1 because unknown protocol";
    assert_eq!(
        auth::normalize_callback_input(console_line),
        "ms-app://s-1-15-2-abc/cb?x=1"
    );
    assert_eq!(
        auth::normalize_callback_input("'ms-app://one/two'"),
        "ms-app://one/two"
    );
    assert_eq!(auth::normalize_callback_input("   "), "");

    let timeout_error = anyhow::Error::new(auth::AuthError::Protocol(
        "Samsung sign-in callback timed out".into(),
    ));
    assert_eq!(auth::enrollment_failure_code(&timeout_error), "timeout");
    let closed_error = anyhow::Error::new(auth::AuthError::Protocol(
        "the terminal input closed before a callback URL was pasted".into(),
    ));
    assert_eq!(auth::enrollment_failure_code(&closed_error), "cancel");
    let cancelled_error = anyhow::Error::new(auth::AuthError::Protocol(
        "Samsung sign-in cancelled".into(),
    ));
    assert_eq!(auth::enrollment_failure_code(&cancelled_error), "cancel");
    let other_error = anyhow::Error::new(auth::AuthError::Protocol("unexpected failure".into()));
    assert_eq!(auth::enrollment_failure_code(&other_error), "error");
    let plain_error = anyhow::anyhow!("some other error");
    assert_eq!(auth::enrollment_failure_code(&plain_error), "error");
}

// [AC-7 | SPEC-001 | FR-050 | FR-049 | UR-014]
// Invalid: malformed MACs, identical phone and Buds addresses, missing
// credentials, and absent flags reject with a redacted stderr error, empty
// stdout, non-zero exit, and no file modifications.
#[test]
fn apply_json_validation_rejects_invalid_input_without_writing_files() {
    let _serial = serial();
    let cases: Vec<(Vec<&str>, Option<bool>, &str)> = vec![
        (
            vec!["setup", "--apply", "--json", "--buds", "11:22:33:44:55:66"],
            None,
            "phone",
        ),
        (
            vec!["setup", "--apply", "--json", "--phone", "11:22:33:44:55:66"],
            None,
            "buds",
        ),
        (
            vec![
                "setup",
                "--apply",
                "--json",
                "--phone",
                "not-a-mac",
                "--buds",
                "11:22:33:44:55:66",
            ],
            None,
            "Bluetooth address",
        ),
        (
            vec![
                "setup",
                "--apply",
                "--json",
                "--phone",
                "11:22:33:44:55:66",
                "--buds",
                "11:22:33:44:55:66",
            ],
            None,
            "different devices",
        ),
        (
            vec![
                "setup",
                "--apply",
                "--json",
                "--phone",
                "11:22:33:44:55:66",
                "--buds",
                "11:22:33:44:55:77",
            ],
            Some(false),
            "credentials",
        ),
    ];
    for (args, with_credentials, expected) in cases {
        let isolated = Isolated::new("apply-validation");
        if with_credentials == Some(true) {
            store_credentials(&isolated.config_dir);
        }
        let output = isolated.run(&args);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_ne!(
            output.status.code(),
            Some(0),
            "invalid apply must fail: {args:?}"
        );
        assert!(
            stdout.trim().is_empty(),
            "failure must print no JSON: {stdout}"
        );
        assert!(
            stderr.contains(expected),
            "stderr must name the rejected condition ({expected}), got: {stderr}"
        );
        assert_redacted(&stderr);
        assert!(
            !isolated.home.join(".config/seuil/config.toml").exists(),
            "rejected apply must not write config.toml: {args:?}"
        );
        assert!(
            !isolated
                .home
                .join(".config/systemd/user/seuil.service")
                .exists(),
            "rejected apply must not write the user unit: {args:?}"
        );
    }
}

// [AC-7 | SPEC-001 | FR-050 | FR-049 | UR-014 | BR-010]
// Invalid: with valid credentials but an unreachable BlueZ bus, apply fails on
// paired-list lookup with empty stdout, redacted stderr, non-zero exit, and no
// config or unit write; `--result-file` under the cache writes the redacted
// failure record and the child-written mode 0600 sibling `.stderr`. A direct
// invocation without `--result-file` follows the same empty-stdout failure
// contract and creates no result files.
#[test]
fn apply_json_bluez_failure_writes_result_record_and_sibling_stderr() {
    let _serial = serial();
    let isolated = Isolated::new("apply-bluez");
    store_credentials(&isolated.config_dir);
    let cache_seuil = isolated.home.join(".cache/seuil");
    fs::create_dir_all(&cache_seuil).unwrap();
    let result_file = cache_seuil.join("consent-result.json");
    let result_arg = result_file.to_string_lossy().into_owned();
    let output = isolated.run(&[
        "setup",
        "--apply",
        "--json",
        "--phone",
        "11:22:33:44:55:66",
        "--buds",
        "11:22:33:44:55:77",
        "--result-file",
        &result_arg,
    ]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_ne!(
        output.status.code(),
        Some(0),
        "BlueZ failure must exit non-zero"
    );
    assert!(
        stdout.trim().is_empty(),
        "no partial success JSON may be printed: {stdout}"
    );
    assert!(
        !stderr.trim().is_empty(),
        "failure must explain itself on stderr"
    );
    assert_redacted(&stderr);
    assert!(
        stderr.contains("paired Bluetooth devices") || stderr.contains("list paired devices"),
        "stderr must name the failing action: {stderr}"
    );

    assert!(
        result_file.starts_with(&isolated.home),
        "result file fixture must stay under $HOME: {}",
        result_file.display()
    );
    assert!(
        result_file.is_file(),
        "result file must be written on failure"
    );
    let mode = fs::metadata(&result_file)
        .expect("stat result file")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "result record must be mode 0600, got {mode:o}");
    let record: serde_json::Value = serde_json::from_str(
        fs::read_to_string(&result_file)
            .expect("read record")
            .trim(),
    )
    .expect("result record is JSON");
    let failed_command = record
        .get("failed_command")
        .and_then(serde_json::Value::as_str)
        .expect("failure record names failed_command");
    let error = record
        .get("error")
        .and_then(serde_json::Value::as_str)
        .expect("failure record carries error");
    assert!(!failed_command.is_empty(), "failed_command must be named");
    assert!(!error.is_empty(), "error must be redacted and non-empty");
    assert_redacted(&format!("{record}"));
    assert!(
        record.get("config_path").is_none(),
        "failure record must not look like a success object"
    );

    let sibling = PathBuf::from(format!("{result_arg}.stderr"));
    assert!(
        sibling.is_file(),
        "child-written sibling .stderr must exist"
    );
    let sibling_mode = fs::metadata(&sibling)
        .expect("stat sibling")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        sibling_mode, 0o600,
        "sibling .stderr must be mode 0600, got {sibling_mode:o}"
    );
    let sibling_text = fs::read_to_string(&sibling).expect("read sibling stderr");
    assert!(
        !sibling_text.trim().is_empty(),
        "sibling stderr must carry the redacted message"
    );
    assert_redacted(&sibling_text);

    // Direct failure contract without --result-file: same non-zero exit,
    // empty stdout, redacted stderr, and no result/sibling files created.
    let direct = Isolated::new("apply-bluez-direct");
    store_credentials(&direct.config_dir);
    let direct_cache = direct.home.join(".cache/seuil");
    fs::create_dir_all(&direct_cache).unwrap();
    let direct_output = direct.run(&[
        "setup",
        "--apply",
        "--json",
        "--phone",
        "11:22:33:44:55:66",
        "--buds",
        "11:22:33:44:55:77",
    ]);
    let direct_stdout = String::from_utf8_lossy(&direct_output.stdout);
    let direct_stderr = String::from_utf8_lossy(&direct_output.stderr);
    assert_ne!(
        direct_output.status.code(),
        Some(0),
        "direct apply failure must exit non-zero"
    );
    assert!(
        direct_stdout.trim().is_empty(),
        "direct apply failure must leave stdout empty: {direct_stdout}"
    );
    assert_redacted(&direct_stderr);
    assert!(
        !direct_stderr.trim().is_empty(),
        "direct apply failure must write redacted stderr"
    );
    assert!(
        !direct_cache.join("consent-result.json").exists()
            && !direct_cache.join("consent-result.json.stderr").exists(),
        "direct apply failure must not create result or sibling files"
    );

    // Validation rejects before any config or unit write.
    assert!(
        !isolated.home.join(".config/seuil/config.toml").exists(),
        "no config.toml may be written on failure"
    );
    assert!(
        !isolated
            .home
            .join(".config/systemd/user/seuil.service")
            .exists(),
        "no user unit may be written on failure"
    );
}

// [AC-7 | SPEC-001 | FR-050 | FR-049 | NFR-012 | UR-014]
// Pure validation helpers: MAC parsing and paired-list selection reject
// malformed, duplicate, and unlisted addresses; unit ExecStart uses the running
// path with systemd quoting.
#[test]
fn selection_validation_mac_normalization_and_unit_text_contract() {
    let _serial = serial();
    assert_eq!(
        setup::normalize_mac("  aa:bb:cc:dd:ee:ff ").expect("lowercase MAC"),
        "AA:BB:CC:DD:EE:FF"
    );
    for bad in [
        "",
        "AA:BB:CC:DD:EE",
        "AA:BB:CC:DD:EE:FF:00",
        "GA:BB:CC:DD:EE:FF",
        "AA-BB-CC-DD-EE-FF",
        "AA:BB:CC:DD:EE:FG",
    ] {
        assert!(
            setup::normalize_mac(bad).is_err(),
            "MAC must be rejected: {bad:?}"
        );
    }

    let paired = vec![
        "11:22:33:44:55:66".to_string(),
        "11:22:33:44:55:77".to_string(),
    ];
    let valid = setup::validate_selection("11:22:33:44:55:66", "11:22:33:44:55:77", &paired)
        .expect("valid distinct paired selection");
    assert_eq!(
        valid,
        (
            "11:22:33:44:55:66".to_string(),
            "11:22:33:44:55:77".to_string()
        )
    );
    assert!(
        setup::validate_selection("11:22:33:44:55:66", "11:22:33:44:55:66", &paired).is_err(),
        "same device selected twice must reject"
    );
    assert!(
        setup::validate_selection("11:22:33:44:55:66", "99:99:99:99:99:99", &paired).is_err(),
        "Buds address absent from paired list must reject"
    );
    assert!(
        setup::validate_selection("99:99:99:99:99:99", "11:22:33:44:55:77", &paired).is_err(),
        "phone address absent from paired list must reject"
    );
    assert!(
        setup::validate_selection("11:22:33:44:55:66", "11:22:33:44:55:77", &[]).is_err(),
        "empty paired list must reject"
    );
    assert!(
        setup::validate_selection("bad", "11:22:33:44:55:77", &paired).is_err(),
        "malformed MAC must reject"
    );

    // [FR-030 | UR-009] ExecStart uses the running path with systemd quoting.
    let portable = setup::unit_text_for(Path::new("/home/deck/.local/bin/seuil"));
    assert!(portable.contains("ExecStart=\"/home/deck/.local/bin/seuil\"\n"));
    let packaged = setup::unit_text_for(Path::new("/usr/bin/seuil"));
    assert!(packaged.contains("ExecStart=\"/usr/bin/seuil\"\n"));
    let spaced = setup::unit_text_for(Path::new("/home/deck/My Apps/seuil"));
    assert!(spaced.contains("ExecStart=\"/home/deck/My Apps/seuil\"\n"));
    let special = setup::unit_text_for(Path::new("/home/deck/a\"b\\c%h/seuil"));
    assert!(special.contains("ExecStart=\"/home/deck/a\\\"b\\\\c%%h/seuil\"\n"));
    assert!(
        !portable.contains("PartOf=graphical-session.target"),
        "user unit must not stop on session-mode switches"
    );
    assert!(portable.contains("WantedBy=default.target\n"));
    assert_eq!(
        setup::systemd_quote_argument("/a b/%h/$USER/\"q\""),
        "\"/a b/%%h/$$USER/\\\"q\\\"\""
    );
    for executable in ["/home/deck/.local/bin/seuil", "/usr/bin/seuil"] {
        let unit = setup::unit_text_for(Path::new(executable));
        assert!(
            unit.contains("ExecStart="),
            "unit must carry ExecStart for {executable}"
        );
    }
}

// [AC-7 | SPEC-001 | FR-050 | FR-052 | UR-014 | BR-003] BlueZ guidance text
// built in memory names the override path, exact privileged commands, and the
// SteamOS /etc allowlist caveat; the no-bluetoothd branch names the resolved
// candidates instead. Neither branch writes under /etc or the config dir.
#[test]
fn bluez_guidance_preview_names_dropin_and_allowlist_caveat() {
    let _serial = serial();
    let root = temp_root("bluez-guidance");
    let config_dir = root.join("home/.config/seuil");
    fs::create_dir_all(root.join("home")).unwrap();
    let previous_config = std::env::var_os("MCFDS_CONFIG_DIR");
    let previous_home = std::env::var_os("HOME");
    // SAFETY: serialized by the test serial lock.
    unsafe {
        std::env::set_var("MCFDS_CONFIG_DIR", &config_dir);
        std::env::set_var("HOME", root.join("home"));
    }
    let (guidance, command) = setup::bluez_guidance_preview();
    // SAFETY: restore environment under the lock.
    unsafe {
        match previous_config {
            Some(value) => std::env::set_var("MCFDS_CONFIG_DIR", value),
            None => std::env::remove_var("MCFDS_CONFIG_DIR"),
        }
        match previous_home {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
    }
    assert!(
        guidance.contains("Optional BlueZ experimental mode"),
        "guidance must describe the optional experimental mode: {guidance}"
    );
    if !command.is_empty() {
        assert!(
            command.contains("sudo install"),
            "privileged command must be exact: {command}"
        );
        assert!(
            command.contains("/etc/systemd/system/bluetooth.service.d/override.conf"),
            "privileged command must target the override path: {command}"
        );
        let lines: Vec<&str> = command.lines().collect();
        assert!(
            lines.iter().all(|line| line.contains("sudo")),
            "each privileged command line must be an exact command: {command}"
        );
        assert!(
            guidance.contains("/etc/systemd/system/bluetooth.service.d/override.conf")
                || guidance.contains("bluetooth-override.conf"),
            "resolved guidance must name the override path: {guidance}"
        );
        assert!(
            guidance.contains("SteamOS") && guidance.to_ascii_lowercase().contains("allowlist"),
            "resolved guidance must carry the SteamOS /etc allowlist caveat: {guidance}"
        );
    } else {
        assert!(
            guidance.contains("No bluetoothd executable was found"),
            "no-bluetoothd guidance must explain the manual path: {guidance}"
        );
    }
    // Both branches are covered directly, independent of the host's bluetoothd.
    let resolved = setup::bluez_dropin_guidance_text(Some("/usr/lib/bluetooth/bluetoothd"));
    assert!(resolved.contains("ExecStart=/usr/lib/bluetooth/bluetoothd -E"));
    assert!(resolved.contains("sudo install -Dm644"));
    assert!(resolved.contains("SteamOS") && resolved.to_ascii_lowercase().contains("allowlist"));
    let absent = setup::bluez_dropin_guidance_text(None);
    assert!(absent.contains("No bluetoothd executable was found"));
    assert!(absent.contains("/usr/lib/bluetooth/bluetoothd"));
    assert!(
        !config_dir.join("bluetooth-override.conf").exists(),
        "guidance preview must not write a drop-in copy"
    );
    let _ = fs::remove_dir_all(&root);
}

// [AC-9 | SPEC-001 | FR-050 | UR-014] Existing interactive/headless setup
// without JSON flags prints no NDJSON event lines and keeps its plain error
// behavior when run headlessly without credentials.
#[test]
fn plain_setup_without_json_flags_stays_plain_text() {
    let _serial = serial();
    let isolated = Isolated::new("plain-setup");
    let output = isolated
        .command(&["setup", "--bt-address", "not-a-mac"])
        .stdin(Stdio::null())
        .output()
        .expect("run plain setup");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stdout.contains("\"event\""),
        "plain setup must not emit NDJSON events: {stdout}"
    );
    assert!(
        !stdout.contains("\"config_path\""),
        "plain setup must not emit apply JSON: {stdout}"
    );
    // Plain setup may fail on missing credentials or invalid address; either
    // way the error is plain text and writes no container JSON.
    assert!(
        !output.status.success(),
        "headless setup without credentials cannot succeed"
    );
    assert!(
        !stderr.contains("\"event\"") && !stderr.contains("\"failed_command\""),
        "plain setup stderr must stay plain text: {stderr}"
    );
    assert!(
        !isolated.home.join(".config/seuil/config.toml").exists(),
        "plain setup failure must not write config.toml"
    );
}

#[derive(Default)]
struct InProcessRun {
    code: i32,
    stdout: String,
    stderr: String,
    root: PathBuf,
    home: PathBuf,
}

/// Ignored helper test invoked as a child of the setup JSON contract tests.
/// Running it in a child process provides real stdout/stderr file descriptors
/// without libtest input/output capture or environment races. The paired-device
/// and bluetoothd seams let devices/apply modes run without live BlueZ.
#[test]
#[ignore = "helper invoked by the setup JSON contract tests"]
fn enroll_shim_helper() {
    let setup_mode = std::env::var("SEUIL_TEST_SETUP_MODE").ok();
    let auth_mode = std::env::var("SEUIL_TEST_AUTH_MODE").ok();
    if setup_mode.is_none() && auth_mode.is_none() {
        return;
    }
    let mode = setup_mode.unwrap_or_else(|| "enroll".to_string());
    if let Some(json) = std::env::var_os("SEUIL_TEST_PAIRED_JSON") {
        let value: serde_json::Value = serde_json::from_str(&json.to_string_lossy())
            .expect("paired device fixture must be JSON");
        let devices = value
            .as_array()
            .expect("paired device fixture must be an array")
            .iter()
            .map(|device| {
                setup::TestPairedDevice::new(
                    device
                        .get("address")
                        .and_then(serde_json::Value::as_str)
                        .expect("fixture address"),
                    device
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .expect("fixture name"),
                    device
                        .get("role")
                        .and_then(serde_json::Value::as_str)
                        .expect("fixture role"),
                )
            })
            .collect();
        setup::set_test_paired_devices(devices);
    }
    if let Some(error) = std::env::var_os("SEUIL_TEST_PAIRED_ERROR") {
        setup::set_test_paired_devices_error(error.to_string_lossy().into_owned());
    }
    if let Some(bluetoothd) = std::env::var_os("SEUIL_TEST_BLUETOOTHD") {
        let value = bluetoothd.to_string_lossy().into_owned();
        if value == "__NONE__" {
            setup::set_test_bluetoothd(None);
        } else {
            setup::set_test_bluetoothd(Some(&value));
        }
    }
    let enabled = |name: &str| std::env::var(name).is_ok_and(|value| value == "1");
    let phone = std::env::var("SEUIL_TEST_PHONE").ok();
    let buds = std::env::var("SEUIL_TEST_BUDS").ok();
    let result_file = std::env::var_os("SEUIL_TEST_RESULT_FILE").map(PathBuf::from);
    let options = setup::SetupJsonOptions {
        reauth: enabled("SEUIL_TEST_REAUTH"),
        install_bluez_dropin: enabled("SEUIL_TEST_INSTALL_DROPIN"),
        devices: mode == "devices",
        enroll: mode == "enroll",
        apply: mode == "apply",
        json: true,
        phone: phone.as_deref(),
        buds: buds.as_deref(),
        result_file: result_file.as_deref(),
    };
    let cli = <Cli as clap::Parser>::try_parse_from(["seuil"]).expect("parse setup cli");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let code = runtime.block_on(setup::run_json(&cli, options));
    std::process::exit(code);
}

/// Runs `setup::run_json` in a child copy of this test binary with optional
/// fixture environment, scripted seams, captured stdout/stderr, and injected
/// stdin. [SPEC-001 | FR-050 | NFR-013]
fn run_setup_json_in_process(
    mode: &str,
    envs: &[(&str, &str)],
    stdin_data: Option<&str>,
    record_path: Option<&Path>,
) -> InProcessRun {
    let root = temp_root("inprocess-setup");
    let home = root.join("home");
    let config_dir = home.join(".config/seuil");
    fs::create_dir_all(&home).unwrap();
    let mut command = Command::new(std::env::current_exe().expect("current test binary"));
    command
        .args(["--exact", "enroll_shim_helper", "--ignored", "--nocapture"])
        .env("HOME", &home)
        .env("MCFDS_CONFIG_DIR", &config_dir)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_RUNTIME_DIR", root.join("run"))
        .env("SEUIL_TEST_SETUP_MODE", mode)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in envs {
        command.env(key, value);
    }
    if let Some(path) = record_path {
        command.env("SEUIL_TEST_AUTH_RECORD", path);
    }
    let output = if let Some(data) = stdin_data {
        command.stdin(Stdio::piped());
        let mut child = command.spawn().expect("spawn setup helper");
        {
            use std::io::Write as _;
            let mut stdin = child.stdin.take().expect("child stdin");
            stdin.write_all(data.as_bytes()).expect("write child stdin");
        }
        child.wait_with_output().expect("wait setup helper")
    } else {
        command.stdin(Stdio::null());
        command.output().expect("run setup helper")
    };
    let raw_stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stdout_lines: Vec<&str> = raw_stdout
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with("running 1 test"))
        .collect();
    let stdout = stdout_lines.join("\n") + if stdout_lines.is_empty() { "" } else { "\n" };
    let raw_stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stderr_lines: Vec<&str> = raw_stderr
        .lines()
        .filter(|line| {
            !line.trim().is_empty()
                && !line.starts_with("running 1 test")
                && !line.starts_with("test enroll_shim_helper")
                && !line.starts_with("test result: ok. 0 passed")
        })
        .collect();
    let stderr = stderr_lines.join("\n") + if stderr_lines.is_empty() { "" } else { "\n" };
    InProcessRun {
        code: output.status.code().unwrap_or(-1),
        stdout,
        stderr,
        root,
        home,
    }
}

/// Like [`run_setup_json_in_process`] but keeps the child stdin pipe open so
/// pasted-callback timeout paths wait on the timeout instead of closed input.
fn run_setup_json_with_open_stdin(mode: &str, envs: &[(&str, &str)]) -> InProcessRun {
    let root = temp_root("inprocess-setup-open-stdin");
    let home = root.join("home");
    let config_dir = home.join(".config/seuil");
    fs::create_dir_all(&home).unwrap();
    let mut command = Command::new(std::env::current_exe().expect("current test binary"));
    command
        .args(["--exact", "enroll_shim_helper", "--ignored", "--nocapture"])
        .env("HOME", &home)
        .env("MCFDS_CONFIG_DIR", &config_dir)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_RUNTIME_DIR", root.join("run"))
        .env("SEUIL_TEST_SETUP_MODE", mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in envs {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("spawn setup helper");
    let stdin = child.stdin.take().expect("child stdin");
    let output = child.wait_with_output().expect("wait setup helper");
    drop(stdin);
    let raw_stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stdout_lines: Vec<&str> = raw_stdout
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with("running 1 test"))
        .collect();
    let stdout = stdout_lines.join("\n") + if stdout_lines.is_empty() { "" } else { "\n" };
    let raw_stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stderr_lines: Vec<&str> = raw_stderr
        .lines()
        .filter(|line| {
            !line.trim().is_empty()
                && !line.starts_with("running 1 test")
                && !line.starts_with("test enroll_shim_helper")
                && !line.starts_with("test result: ok. 0 passed")
        })
        .collect();
    let stderr = stderr_lines.join("\n") + if stderr_lines.is_empty() { "" } else { "\n" };
    InProcessRun {
        code: output.status.code().unwrap_or(-1),
        stdout,
        stderr,
        root,
        home,
    }
}

fn run_setup_enroll_in_process(
    auth_mode: &str,
    stdin_data: Option<&str>,
    record_path: Option<&Path>,
) -> InProcessRun {
    run_setup_json_in_process(
        "enroll",
        &[("SEUIL_TEST_AUTH_MODE", auth_mode)],
        stdin_data,
        record_path,
    )
}

fn parse_ndjson(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("stdout line is not JSON ({line}): {error}"))
        })
        .collect()
}

// [AC-5 | SPEC-001 | FR-050 | FR-049 | UR-014]
// Valid: enrollment emits browser_started, waiting_callback, enrolled in order
// on stdout NDJSON, exits 0, writes no stderr, and persists no credentials.
#[test]
fn enroll_json_event_order_browser_started_waiting_callback_enrolled() {
    let _serial = serial();
    let run = run_setup_enroll_in_process("ordered", None, None);
    assert_eq!(run.code, 0, "enrollment must exit 0: {}", run.stderr);
    assert!(
        run.stderr.is_empty(),
        "successful enrollment has empty stderr: {}",
        run.stderr
    );
    let events = parse_ndjson(&run.stdout);
    let names: Vec<&str> = events
        .iter()
        .map(|event| {
            event
                .get("event")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
        })
        .collect();
    assert_eq!(
        names,
        vec!["browser_started", "waiting_callback", "enrolled"],
        "stdout must carry the ordered NDJSON events only: {}",
        run.stdout
    );
    for event in &events {
        assert_eq!(event.as_object().map(|object| object.len()), Some(1));
    }
    assert!(
        !run.home.join(".config/seuil/credentials.json").exists(),
        "failed/ordered shim must not persist credentials"
    );
    let _ = fs::remove_dir_all(&run.root);
}

// [AC-5 | SPEC-001 | FR-050 | FR-049 | UR-014 | BR-010]
// Pasted callback: one stdin line follows callback normalization, stdout keeps
// the ordered events, and the URL is never logged or persisted by setup.
#[test]
fn enroll_json_pasted_callback_is_normalized_and_not_logged() {
    let _serial = serial();
    let record = temp_root("pasted-record").join("normalized.txt");
    let pasted = "'ms-app://s-1-15-2-inproc/cb?code=SECRET_CALLBACK&state=new'\n";
    let run = run_setup_enroll_in_process("pasted", Some(pasted), Some(&record));
    assert_eq!(run.code, 0, "pasted callback must succeed: {}", run.stderr);
    assert!(
        run.stderr.is_empty(),
        "pasted callback writes no stderr: {}",
        run.stderr
    );
    let events = parse_ndjson(&run.stdout);
    let names: Vec<&str> = events
        .iter()
        .map(|event| {
            event
                .get("event")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
        })
        .collect();
    assert_eq!(
        names,
        vec!["browser_started", "waiting_callback", "enrolled"]
    );
    let normalized = fs::read_to_string(&record).expect("shim record");
    assert_eq!(
        normalized, "ms-app://s-1-15-2-inproc/cb?code=SECRET_CALLBACK&state=new",
        "pasted line must be normalized (quotes stripped, URL extracted)"
    );
    assert!(
        !run.stdout.contains("SECRET_CALLBACK") && !run.stdout.contains("ms-app://"),
        "pasted URL must not appear in stdout events: {}",
        run.stdout
    );
    assert!(
        !run.stderr.contains("SECRET_CALLBACK") && !run.stderr.contains("ms-app://"),
        "pasted URL must not appear in stderr: {}",
        run.stderr
    );
    // No HOME file may persist the pasted URL.
    let mut stack = vec![run.home.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(text) = fs::read_to_string(&path) {
                assert!(
                    !text.contains("SECRET_CALLBACK") && !text.contains("ms-app://"),
                    "pasted callback URL must not be persisted in {}",
                    path.display()
                );
            }
        }
    }
    let _ = fs::remove_dir_all(&run.root);
    let _ = fs::remove_dir_all(record.parent().unwrap());
}

// [AC-5 | SPEC-001 | FR-050 | FR-049 | UR-014]
// Invalid: timeout, closed input, and generic errors end stdout with the
// terminal failed event carrying the mapped code and a redacted message, write
// the same redacted message to stderr, and exit non-zero.
#[test]
fn enroll_json_terminal_failed_codes_timeout_cancel_error() {
    let _serial = serial();
    let cases = [
        ("timeout", "timeout"),
        ("cancel", "cancel"),
        ("error", "error"),
    ];
    for (mode, expected_code) in cases {
        let run = run_setup_enroll_in_process(mode, None, None);
        assert_ne!(run.code, 0, "{mode} must exit non-zero");
        let events = parse_ndjson(&run.stdout);
        let names: Vec<&str> = events
            .iter()
            .map(|event| {
                event
                    .get("event")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
            })
            .collect();
        assert_eq!(
            names.last().copied(),
            Some("failed"),
            "{mode} must end with a terminal failed event: {}",
            run.stdout
        );
        let failed = events.last().unwrap();
        let code = failed
            .get("code")
            .and_then(serde_json::Value::as_str)
            .expect("failed code");
        assert_eq!(
            code, expected_code,
            "{mode} failed code mismatch: {}",
            run.stdout
        );
        let message = failed
            .get("message")
            .and_then(serde_json::Value::as_str)
            .expect("failed message");
        assert!(
            !message.is_empty(),
            "{mode} failed message must be non-empty"
        );
        assert_eq!(
            run.stderr.trim(),
            message,
            "{mode} failure stderr must carry the same redacted message as the terminal event"
        );
        assert!(
            !run.stderr.contains("XSENTRY") && !run.stderr.contains("https://"),
            "{mode} stderr must be redacted: {}",
            run.stderr
        );
        assert_redacted(&run.stdout);
        assert_redacted(&run.stderr);
        if mode == "error" {
            assert!(
                run.stdout.contains("[redacted]") && run.stdout.contains("[redacted-url]"),
                "error message must redact tokens and URLs: {}",
                run.stdout
            );
        }
        assert!(
            !run.home.join(".config/seuil/credentials.json").exists(),
            "{mode} must not persist credentials"
        );
        let _ = fs::remove_dir_all(&run.root);
    }
}

// [AC-5 | SPEC-001 | FR-050 | UR-014] Valid: `--devices --json` prints one JSON
// object with `adapter` and `devices` entries carrying `address`, `name`, and
// `role` in `phone`, `buds`, or `device`; an empty paired list exits 0 with an
// empty `devices` array. Uses the test-only paired-device seam.
#[test]
fn devices_json_success_schema_and_empty_list_exit_zero() {
    let _serial = serial();
    let paired = serde_json::json!([
        {"address": "11:22:33:44:55:66", "name": "Galaxy S24", "role": "phone"},
        {"address": "11:22:33:44:55:77", "name": "Buds3 Pro", "role": "buds"},
        {"address": "11:22:33:44:55:88", "name": "Keyboard\u{1b}\n; $(id) `x`", "role": "device"}
    ])
    .to_string();
    let run = run_setup_json_in_process(
        "devices",
        &[("SEUIL_TEST_PAIRED_JSON", &paired)],
        None,
        None,
    );
    assert_eq!(run.code, 0, "devices listing must exit 0: {}", run.stderr);
    assert!(
        run.stderr.is_empty(),
        "devices success has empty stderr: {}",
        run.stderr
    );
    let lines: Vec<&str> = run
        .stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "devices output must be one JSON object line: {}",
        run.stdout
    );
    let value: serde_json::Value = serde_json::from_str(lines[0]).expect("devices JSON object");
    let object = value.as_object().expect("devices output is an object");
    assert_eq!(
        object.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["adapter", "devices"],
        "devices object carries exactly adapter and devices: {value}"
    );
    assert_eq!(
        object.get("adapter").and_then(serde_json::Value::as_str),
        Some("hci0"),
        "adapter must be reported"
    );
    let devices = object
        .get("devices")
        .and_then(serde_json::Value::as_array)
        .expect("devices array");
    assert_eq!(
        devices.len(),
        3,
        "all paired devices must be listed: {value}"
    );
    let mut roles = Vec::new();
    let mut names = Vec::new();
    for device in devices {
        let entry = device.as_object().expect("device entry is an object");
        assert_eq!(
            entry.len(),
            3,
            "each device entry has exactly address, name, role: {device}"
        );
        let address = entry
            .get("address")
            .and_then(serde_json::Value::as_str)
            .expect("address string");
        let name = entry
            .get("name")
            .and_then(serde_json::Value::as_str)
            .expect("name string");
        let role = entry
            .get("role")
            .and_then(serde_json::Value::as_str)
            .expect("role string");
        assert!(
            matches!(role, "phone" | "buds" | "device"),
            "role must be phone, buds, or device, got {role}"
        );
        assert!(
            address.contains(':') && address.len() == 17,
            "address shape: {address}"
        );
        assert!(!name.is_empty(), "device name must be present");
        assert!(
            !name.chars().any(char::is_control),
            "control characters must be stripped from device names: {name:?}"
        );
        roles.push((address.to_string(), role.to_string()));
        names.push(name.to_string());
    }
    assert_eq!(
        roles,
        vec![
            ("11:22:33:44:55:66".to_string(), "phone".to_string()),
            ("11:22:33:44:55:77".to_string(), "buds".to_string()),
            ("11:22:33:44:55:88".to_string(), "device".to_string())
        ],
        "devices must be sorted by role phone, buds, device: {value}"
    );
    assert_eq!(
        names,
        vec![
            "Galaxy S24".to_string(),
            "Buds3 Pro".to_string(),
            "Keyboard; $(id) `x`".to_string()
        ],
        "device names must strip ESC, newline, and other control characters while keeping the rest: {value}"
    );
    assert!(
        !run.home.join(".config/seuil").exists(),
        "devices listing must write no files"
    );
    let _ = fs::remove_dir_all(&run.root);

    let empty_run =
        run_setup_json_in_process("devices", &[("SEUIL_TEST_PAIRED_JSON", "[]")], None, None);
    assert_eq!(
        empty_run.code, 0,
        "empty device list must exit 0: {}",
        empty_run.stderr
    );
    assert!(
        empty_run.stderr.is_empty(),
        "empty list writes no stderr: {}",
        empty_run.stderr
    );
    let value: serde_json::Value =
        serde_json::from_str(empty_run.stdout.trim()).expect("empty devices JSON");
    assert_eq!(
        value,
        serde_json::json!({"adapter": "hci0", "devices": []}),
        "empty paired list must still print the adapter and empty devices array"
    );
    let _ = fs::remove_dir_all(&empty_run.root);
}

fn write_call_recorder(path: &Path, record: &Path, fail_on: Option<&str>) {
    let fail_branch = match fail_on {
        Some(token) => format!(
            "case \"$*\" in *{token}*) printf '%s\\n' 'restart failed token=XSENTRY_account_key_marker' >&2; exit 1 ;; esac\n"
        ),
        None => String::new(),
    };
    let script = format!(
        "#!/bin/sh\n\
         printf 'CALL=%s\\n' \"$*\" >> '{}'\n\
         {fail_branch}\
         case \"$*\" in *is-active*) printf 'active\\n' ;; esac\n\
         exit 0\n",
        record.display()
    );
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

// [AC-7 | SPEC-001 | FR-050 | FR-049 | UR-014 | BR-002 | NFR-012]
// Valid: `--apply --json` success prints the exact JSON schema, writes
// config.toml atomically mode 0600 in a mode 0700 directory, writes the user
// unit with the running ExecStart, runs `systemctl --user daemon-reload`,
// `enable`, `restart`, then `is-active` in order with no `start`, populates the
// drop-in fields, and runs no `sudo` without `--install-bluez-dropin`.
#[test]
fn apply_json_success_writes_files_runs_systemctl_and_skips_sudo_without_flag() {
    let _serial = serial();
    let isolated = Isolated::new("apply-success");
    store_credentials(&isolated.config_dir);
    // Relax the config dir mode so the test proves apply itself enforces 0700.
    fs::set_permissions(&isolated.config_dir, fs::Permissions::from_mode(0o755))
        .expect("relax config dir mode before apply");
    assert_eq!(
        fs::metadata(&isolated.config_dir)
            .expect("stat relaxed config dir")
            .permissions()
            .mode()
            & 0o777,
        0o755,
        "precondition: config dir must start non-private before apply"
    );
    let systemctl_record = isolated.root.join("systemctl-record.txt");
    let sudo_record = isolated.root.join("sudo-record.txt");
    write_call_recorder(
        &isolated.path_dir.join("systemctl"),
        &systemctl_record,
        None,
    );
    write_call_recorder(&isolated.path_dir.join("sudo"), &sudo_record, None);
    let paired = serde_json::json!([
        {"address": "11:22:33:44:55:66", "name": "Galaxy S24", "role": "phone"},
        {"address": "11:22:33:44:55:77", "name": "Buds3 Pro", "role": "buds"}
    ])
    .to_string();
    let path_text = isolated.path_dir.to_string_lossy().into_owned();
    let home_text = isolated.home.to_string_lossy().into_owned();
    let config_text = isolated.config_dir.to_string_lossy().into_owned();
    let xdg_config_text = isolated.home.join(".config").to_string_lossy().into_owned();
    let xdg_cache_text = isolated.home.join(".cache").to_string_lossy().into_owned();
    let xdg_runtime_text = isolated.home.join("run").to_string_lossy().into_owned();
    let envs = vec![
        ("SEUIL_TEST_PAIRED_JSON", paired.as_str()),
        ("SEUIL_TEST_BLUETOOTHD", "/usr/lib/bluetooth/bluetoothd"),
        ("SEUIL_TEST_PHONE", "11:22:33:44:55:66"),
        ("SEUIL_TEST_BUDS", "11:22:33:44:55:77"),
        ("PATH", path_text.as_str()),
        ("HOME", home_text.as_str()),
        ("MCFDS_CONFIG_DIR", config_text.as_str()),
        ("XDG_CONFIG_HOME", xdg_config_text.as_str()),
        ("XDG_CACHE_HOME", xdg_cache_text.as_str()),
        ("XDG_RUNTIME_DIR", xdg_runtime_text.as_str()),
    ];
    let run = run_setup_json_in_process("apply", &envs, None, None);
    assert_eq!(run.code, 0, "apply success must exit 0: {}", run.stderr);
    assert!(
        run.stderr.is_empty(),
        "apply success writes no stderr: {}",
        run.stderr
    );
    assert_redacted(&run.stdout);
    let lines: Vec<&str> = run
        .stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "apply prints one JSON object line: {}",
        run.stdout
    );
    let value: serde_json::Value = serde_json::from_str(lines[0]).expect("apply result JSON");
    let object = value.as_object().expect("apply result is an object");
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "config_path",
            "dropin_copy_path",
            "guidance_text",
            "privileged_command",
            "service_status",
            "unit_path"
        ],
        "apply result must carry exactly the six contract fields: {value}"
    );
    let config_path = object
        .get("config_path")
        .and_then(serde_json::Value::as_str)
        .unwrap();
    let unit_path = object
        .get("unit_path")
        .and_then(serde_json::Value::as_str)
        .unwrap();
    let dropin_copy_path = object
        .get("dropin_copy_path")
        .and_then(serde_json::Value::as_str)
        .unwrap();
    let guidance_text = object
        .get("guidance_text")
        .and_then(serde_json::Value::as_str)
        .unwrap();
    let privileged_command = object
        .get("privileged_command")
        .and_then(serde_json::Value::as_str)
        .unwrap();
    let expected_config = isolated.config_dir.join("config.toml");
    let expected_unit = isolated.home.join(".config/systemd/user/seuil.service");
    let expected_copy = isolated.config_dir.join("bluetooth-override.conf");
    assert_eq!(
        Path::new(config_path),
        expected_config.as_path(),
        "config_path must be absolute config.toml"
    );
    assert_eq!(
        Path::new(unit_path),
        expected_unit.as_path(),
        "unit_path must be absolute user unit path"
    );
    assert_eq!(
        object
            .get("service_status")
            .and_then(serde_json::Value::as_str),
        Some("active"),
        "service_status is active only after restart and is-active succeed"
    );
    assert_eq!(
        Path::new(dropin_copy_path),
        expected_copy.as_path(),
        "dropin_copy_path must be absolute drop-in copy path when bluetoothd resolves"
    );
    assert!(
        guidance_text.contains("/etc/systemd/system/bluetooth.service.d/override.conf")
            && guidance_text.contains("SteamOS")
            && guidance_text.to_ascii_lowercase().contains("allowlist"),
        "guidance_text must carry the override path and SteamOS allowlist caveat: {guidance_text}"
    );
    assert_eq!(
        privileged_command,
        format!(
            "sudo install -Dm644 {} /etc/systemd/system/bluetooth.service.d/override.conf\nsudo systemctl daemon-reload\nsudo systemctl restart bluetooth",
            expected_copy.display()
        ),
        "privileged_command must be one newline-separated exact command string"
    );

    let config_mode = fs::metadata(&expected_config).unwrap().permissions().mode() & 0o777;
    assert_eq!(config_mode, 0o600, "config.toml must be mode 0600");
    let dir_mode = fs::metadata(&isolated.config_dir)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700, "config directory must be mode 0700");
    let config_text = fs::read_to_string(&expected_config).unwrap();
    assert!(config_text.contains("phone_mac = \"11:22:33:44:55:66\""));
    assert!(config_text.contains("buds_mac = \"11:22:33:44:55:77\""));

    let unit_text = fs::read_to_string(&expected_unit).expect("unit file written");
    let current_exe = std::env::current_exe().expect("current exe");
    let quoted = setup::systemd_quote_argument(&current_exe.to_string_lossy());
    assert!(
        unit_text.contains(&format!("ExecStart={quoted}\n")),
        "unit ExecStart must use the running executable path systemd-quoted: {unit_text}"
    );
    assert!(
        expected_copy.is_file(),
        "drop-in copy must exist at {}",
        expected_copy.display()
    );
    let copy_text = fs::read_to_string(&expected_copy).unwrap();
    assert!(copy_text.contains("ExecStart=/usr/lib/bluetooth/bluetoothd -E"));

    let systemctl_calls = fs::read_to_string(&systemctl_record).expect("systemctl recorder");
    assert_eq!(
        systemctl_calls.lines().collect::<Vec<_>>(),
        vec![
            "CALL=--user daemon-reload",
            "CALL=--user enable seuil.service",
            "CALL=--user restart seuil.service",
            "CALL=--user is-active seuil.service"
        ],
        "systemctl --user order must be daemon-reload, enable, restart, is-active"
    );
    assert!(
        !systemctl_calls
            .lines()
            .any(|line| line == "CALL=--user start seuil.service"),
        "no separate start step may run"
    );
    assert!(
        !sudo_record.exists(),
        "no sudo may run without --install-bluez-dropin"
    );
}

// [AC-7 | SPEC-001 | FR-050 | FR-052 | UR-014 | BR-002 | BR-010]
// Explicit flag: `--install-bluez-dropin --json --result-file` runs the existing
// privileged path with exact sudo command order, writes the mode 0600 success
// result record, and keeps stdout identical to the result object.
#[test]
fn apply_json_success_with_dropin_flag_runs_exact_sudo_order_and_writes_result_file() {
    let _serial = serial();
    let isolated = Isolated::new("apply-dropin");
    store_credentials(&isolated.config_dir);
    let systemctl_record = isolated.root.join("systemctl-record.txt");
    let sudo_record = isolated.root.join("sudo-record.txt");
    write_call_recorder(
        &isolated.path_dir.join("systemctl"),
        &systemctl_record,
        None,
    );
    write_call_recorder(&isolated.path_dir.join("sudo"), &sudo_record, None);
    let cache_dir = isolated.home.join(".cache/seuil");
    fs::create_dir_all(&cache_dir).unwrap();
    let result_file = cache_dir.join("apply-result.json");
    let result_text = result_file.to_string_lossy().into_owned();
    let paired = serde_json::json!([
        {"address": "11:22:33:44:55:66", "name": "Galaxy S24", "role": "phone"},
        {"address": "11:22:33:44:55:77", "name": "Buds3 Pro", "role": "buds"}
    ])
    .to_string();
    let path_text = isolated.path_dir.to_string_lossy().into_owned();
    let home_text = isolated.home.to_string_lossy().into_owned();
    let config_text = isolated.config_dir.to_string_lossy().into_owned();
    let xdg_config_text = isolated.home.join(".config").to_string_lossy().into_owned();
    let xdg_cache_text = isolated.home.join(".cache").to_string_lossy().into_owned();
    let xdg_runtime_text = isolated.home.join("run").to_string_lossy().into_owned();
    let envs = vec![
        ("SEUIL_TEST_PAIRED_JSON", paired.as_str()),
        ("SEUIL_TEST_BLUETOOTHD", "/usr/lib/bluetooth/bluetoothd"),
        ("SEUIL_TEST_PHONE", "11:22:33:44:55:66"),
        ("SEUIL_TEST_BUDS", "11:22:33:44:55:77"),
        ("SEUIL_TEST_INSTALL_DROPIN", "1"),
        ("SEUIL_TEST_RESULT_FILE", result_text.as_str()),
        ("PATH", path_text.as_str()),
        ("HOME", home_text.as_str()),
        ("MCFDS_CONFIG_DIR", config_text.as_str()),
        ("XDG_CONFIG_HOME", xdg_config_text.as_str()),
        ("XDG_CACHE_HOME", xdg_cache_text.as_str()),
        ("XDG_RUNTIME_DIR", xdg_runtime_text.as_str()),
    ];
    let run = run_setup_json_in_process("apply", &envs, None, None);
    assert_eq!(
        run.code, 0,
        "apply with drop-in must succeed: {}",
        run.stderr
    );
    assert!(
        run.stderr.is_empty(),
        "successful drop-in apply writes no stderr: {}",
        run.stderr
    );
    let value: serde_json::Value =
        serde_json::from_str(run.stdout.trim()).expect("apply success JSON");
    assert_eq!(
        value
            .get("service_status")
            .and_then(serde_json::Value::as_str),
        Some("active")
    );
    let copy_path = isolated.config_dir.join("bluetooth-override.conf");
    let expected_privileged = format!(
        "sudo install -Dm644 {} /etc/systemd/system/bluetooth.service.d/override.conf\nsudo systemctl daemon-reload\nsudo systemctl restart bluetooth",
        copy_path.display()
    );
    assert_eq!(
        value
            .get("privileged_command")
            .and_then(serde_json::Value::as_str),
        Some(expected_privileged.as_str())
    );

    let sudo_calls = fs::read_to_string(&sudo_record).expect("sudo recorder");
    assert_eq!(
        sudo_calls.lines().collect::<Vec<_>>(),
        vec![
            format!(
                "CALL=install -Dm644 {} /etc/systemd/system/bluetooth.service.d/override.conf",
                copy_path.display()
            ),
            "CALL=systemctl daemon-reload".to_string(),
            "CALL=systemctl restart bluetooth".to_string()
        ],
        "sudo order must be install, daemon-reload, restart bluetooth"
    );
    let systemctl_calls = fs::read_to_string(&systemctl_record).expect("systemctl recorder");
    assert_eq!(
        systemctl_calls.lines().collect::<Vec<_>>(),
        vec![
            "CALL=--user daemon-reload",
            "CALL=--user enable seuil.service",
            "CALL=--user restart seuil.service",
            "CALL=--user is-active seuil.service"
        ]
    );
    assert!(
        result_file.is_file(),
        "result file must be written on success"
    );
    let result_mode = fs::metadata(&result_file).unwrap().permissions().mode() & 0o777;
    assert_eq!(result_mode, 0o600, "result record must be mode 0600");
    assert_eq!(
        fs::read_to_string(&result_file).unwrap().trim(),
        run.stdout.trim(),
        "result file must carry the same JSON object as stdout"
    );
    assert!(
        !PathBuf::from(format!("{result_text}.stderr")).exists(),
        "success must not write a sibling stderr file"
    );
}

// [AC-7 | SPEC-001 | FR-050 | FR-052 | UR-014] Boundary: when no bluetoothd
// executable resolves, apply still succeeds with dropin_copy_path and
// privileged_command empty while guidance explains manual installation; no
// sudo runs and no drop-in copy is written.
#[test]
fn apply_json_success_without_bluetoothd_leaves_dropin_fields_empty() {
    let _serial = serial();
    let isolated = Isolated::new("apply-no-bluez");
    store_credentials(&isolated.config_dir);
    let systemctl_record = isolated.root.join("systemctl-record.txt");
    let sudo_record = isolated.root.join("sudo-record.txt");
    write_call_recorder(
        &isolated.path_dir.join("systemctl"),
        &systemctl_record,
        None,
    );
    write_call_recorder(&isolated.path_dir.join("sudo"), &sudo_record, None);
    let paired = serde_json::json!([
        {"address": "11:22:33:44:55:66", "name": "Galaxy S24", "role": "phone"},
        {"address": "11:22:33:44:55:77", "name": "Buds3 Pro", "role": "buds"}
    ])
    .to_string();
    let path_text = isolated.path_dir.to_string_lossy().into_owned();
    let home_text = isolated.home.to_string_lossy().into_owned();
    let config_text = isolated.config_dir.to_string_lossy().into_owned();
    let xdg_config_text = isolated.home.join(".config").to_string_lossy().into_owned();
    let xdg_cache_text = isolated.home.join(".cache").to_string_lossy().into_owned();
    let xdg_runtime_text = isolated.home.join("run").to_string_lossy().into_owned();
    let envs = vec![
        ("SEUIL_TEST_PAIRED_JSON", paired.as_str()),
        ("SEUIL_TEST_BLUETOOTHD", "__NONE__"),
        ("SEUIL_TEST_PHONE", "11:22:33:44:55:66"),
        ("SEUIL_TEST_BUDS", "11:22:33:44:55:77"),
        ("PATH", path_text.as_str()),
        ("HOME", home_text.as_str()),
        ("MCFDS_CONFIG_DIR", config_text.as_str()),
        ("XDG_CONFIG_HOME", xdg_config_text.as_str()),
        ("XDG_CACHE_HOME", xdg_cache_text.as_str()),
        ("XDG_RUNTIME_DIR", xdg_runtime_text.as_str()),
    ];
    let run = run_setup_json_in_process("apply", &envs, None, None);
    assert_eq!(
        run.code, 0,
        "apply without bluetoothd must succeed: {}",
        run.stderr
    );
    let value: serde_json::Value =
        serde_json::from_str(run.stdout.trim()).expect("apply success JSON");
    assert_eq!(
        value
            .get("dropin_copy_path")
            .and_then(serde_json::Value::as_str),
        Some(""),
        "dropin_copy_path must be empty when no bluetoothd resolves"
    );
    assert_eq!(
        value
            .get("privileged_command")
            .and_then(serde_json::Value::as_str),
        Some(""),
        "privileged_command must be empty when no bluetoothd resolves"
    );
    let guidance = value
        .get("guidance_text")
        .and_then(serde_json::Value::as_str)
        .unwrap();
    assert!(
        guidance.contains("No bluetoothd executable was found"),
        "guidance must explain manual installation: {guidance}"
    );
    assert!(
        !isolated.config_dir.join("bluetooth-override.conf").exists(),
        "no drop-in copy may be written when no bluetoothd resolves"
    );
    assert!(!sudo_record.exists(), "no sudo may run");
    assert!(isolated.config_dir.join("config.toml").is_file());
    assert!(
        isolated
            .home
            .join(".config/systemd/user/seuil.service")
            .is_file()
    );
    let systemctl_calls = fs::read_to_string(&systemctl_record).unwrap();
    assert_eq!(
        systemctl_calls.lines().collect::<Vec<_>>(),
        vec![
            "CALL=--user daemon-reload",
            "CALL=--user enable seuil.service",
            "CALL=--user restart seuil.service",
            "CALL=--user is-active seuil.service"
        ]
    );
}

// [AC-7 | SPEC-001 | FR-050 | FR-049 | UR-014 | BR-010] Invalid: a failing
// `systemctl --user restart` exits non-zero with empty stdout and a redacted
// stderr naming the failed command, even after config and unit writes succeed.
#[test]
fn apply_json_systemctl_failure_reports_redacted_stderr_and_empty_stdout() {
    let _serial = serial();
    let isolated = Isolated::new("apply-systemctl-fail");
    store_credentials(&isolated.config_dir);
    let systemctl_record = isolated.root.join("systemctl-record.txt");
    write_call_recorder(
        &isolated.path_dir.join("systemctl"),
        &systemctl_record,
        Some("restart"),
    );
    let paired = serde_json::json!([
        {"address": "11:22:33:44:55:66", "name": "Galaxy S24", "role": "phone"},
        {"address": "11:22:33:44:55:77", "name": "Buds3 Pro", "role": "buds"}
    ])
    .to_string();
    let path_text = isolated.path_dir.to_string_lossy().into_owned();
    let home_text = isolated.home.to_string_lossy().into_owned();
    let config_text = isolated.config_dir.to_string_lossy().into_owned();
    let xdg_config_text = isolated.home.join(".config").to_string_lossy().into_owned();
    let xdg_cache_text = isolated.home.join(".cache").to_string_lossy().into_owned();
    let xdg_runtime_text = isolated.home.join("run").to_string_lossy().into_owned();
    let envs = vec![
        ("SEUIL_TEST_PAIRED_JSON", paired.as_str()),
        ("SEUIL_TEST_BLUETOOTHD", "/usr/lib/bluetooth/bluetoothd"),
        ("SEUIL_TEST_PHONE", "11:22:33:44:55:66"),
        ("SEUIL_TEST_BUDS", "11:22:33:44:55:77"),
        ("PATH", path_text.as_str()),
        ("HOME", home_text.as_str()),
        ("MCFDS_CONFIG_DIR", config_text.as_str()),
        ("XDG_CONFIG_HOME", xdg_config_text.as_str()),
        ("XDG_CACHE_HOME", xdg_cache_text.as_str()),
        ("XDG_RUNTIME_DIR", xdg_runtime_text.as_str()),
    ];
    let run = run_setup_json_in_process("apply", &envs, None, None);
    assert_ne!(run.code, 0, "systemctl failure must exit non-zero");
    assert!(
        run.stdout.trim().is_empty(),
        "systemctl failure must print no success JSON: {}",
        run.stdout
    );
    assert!(
        run.stderr
            .contains("systemctl --user restart seuil.service"),
        "failure stderr must name the failed command: {}",
        run.stderr
    );
    assert!(
        run.stderr.contains("[redacted]") && !run.stderr.contains("XSENTRY_account_key_marker"),
        "failure stderr must redact token material: {}",
        run.stderr
    );
    let calls = fs::read_to_string(&systemctl_record).unwrap();
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        vec![
            "CALL=--user daemon-reload",
            "CALL=--user enable seuil.service",
            "CALL=--user restart seuil.service"
        ],
        "systemctl must stop at restart and not run is-active"
    );
}

/// Ignored helper invoked as a child by the auth JSON-mode interaction tests.
/// Runs the production `SamsungOAuth::interactive_login` path with JSON output
/// enabled so progress events and stderr suppression are exercised directly.
#[test]
#[ignore = "helper invoked by auth JSON interactive tests"]
fn auth_interactive_json_helper() {
    if std::env::var_os("SEUIL_TEST_AUTH_INTERACTIVE_MODE").is_none() {
        return;
    }
    auth::set_json_output(true);
    let sign_in_uri = std::env::var("SEUIL_TEST_SIGNIN_URI").expect("sign-in uri fixture");
    let oauth = match auth::SamsungOAuth::new("eu-auth2.samsungosp.com") {
        Ok(oauth) => oauth,
        Err(_) => std::process::exit(2),
    };
    if let Ok(ms) = std::env::var("SEUIL_TEST_CALLBACK_TIMEOUT_MS")
        && let Ok(ms) = ms.parse::<u64>()
    {
        auth::set_test_callback_timeout(std::time::Duration::from_millis(ms));
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let outcome = runtime.block_on(oauth.interactive_login(&sign_in_uri));
    auth::clear_test_callback_timeout();
    let result_code = match outcome {
        Ok(_) => "ok".to_string(),
        Err(error) => auth::enrollment_failure_code(&anyhow::Error::new(error)).to_string(),
    };
    if let Some(path) = std::env::var_os("SEUIL_TEST_AUTH_RESULT") {
        let _ = fs::write(path, result_code);
    }
    std::process::exit(0);
}

unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

const AUTH_SIGNIN_URI: &str = "https://account.samsung.com/accounts/ANDROIDSDK/signIn?svcParam=SECRET_SIGNIN_SVC&state=STATE_SECRET";
const AUTH_CALLBACK_SECRET: &str = "SECRET_CALLBACK";
const AUTH_PASTED_LINE: &str = "'ms-app://s-1-15-2-auth/cb?code=SECRET_CALLBACK&state=new'\n";

struct AuthFixture {
    root: PathBuf,
    home: PathBuf,
    runtime_dir: PathBuf,
    bin: PathBuf,
    open_record: PathBuf,
    result_file: PathBuf,
    auth_socket: PathBuf,
}

impl AuthFixture {
    fn new(tag: &str, with_browser: bool) -> Self {
        let root = temp_root(&format!("auth-interactive-{tag}"));
        let home = root.join("home");
        let runtime_dir = root.join("run");
        let bin = root.join("bin");
        let open_record = root.join("xdg-open-record.txt");
        let result_file = root.join("auth-result.txt");
        let auth_socket = runtime_dir.join("seuil-auth.sock");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&runtime_dir).unwrap();
        fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir_all(&bin).unwrap();
        if with_browser {
            let script = format!(
                "#!/bin/sh\nprintf 'OPEN=%s\\n' \"$1\" >> '{}'\nexit 0\n",
                open_record.display()
            );
            let path = bin.join("xdg-open");
            fs::write(&path, script).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self {
            root,
            home,
            runtime_dir,
            bin,
            open_record,
            result_file,
            auth_socket,
        }
    }

    fn command(&self, sign_in_uri: &str, redirect_uri: Option<&str>) -> Command {
        let mut command = Command::new(std::env::current_exe().expect("current test binary"));
        command
            .args([
                "--exact",
                "auth_interactive_json_helper",
                "--ignored",
                "--nocapture",
            ])
            .env("HOME", &self.home)
            .env("XDG_RUNTIME_DIR", &self.runtime_dir)
            .env("XDG_DATA_HOME", self.home.join(".local/share"))
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("XDG_CACHE_HOME", self.home.join(".cache"))
            .env("MCFDS_CONFIG_DIR", self.home.join(".config/seuil"))
            .env("MCFDS_AUTH_SOCKET", &self.auth_socket)
            .env("PATH", &self.bin)
            .env("SEUIL_TEST_AUTH_INTERACTIVE_MODE", "1")
            .env("SEUIL_TEST_SIGNIN_URI", sign_in_uri)
            .env("SEUIL_TEST_AUTH_RESULT", &self.result_file)
            .env_remove("SEUIL_GUI_CHILD")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match redirect_uri {
            Some(uri) => {
                command.env("MCFDS_OAUTH_REDIRECT", uri);
            }
            None => {
                command.env_remove("MCFDS_OAUTH_REDIRECT");
            }
        }
        command
    }

    fn result_code(&self) -> String {
        fs::read_to_string(&self.result_file)
            .expect("auth helper result code")
            .trim()
            .to_string()
    }

    fn open_record(&self) -> String {
        fs::read_to_string(&self.open_record).unwrap_or_default()
    }

    fn wait_open_record(&self) -> String {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let text = self.open_record();
            if text.contains("OPEN=") || std::time::Instant::now() >= deadline {
                return text;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

impl Drop for AuthFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn filter_child_stream(raw: &str, helper_name: &str) -> String {
    let lines: Vec<&str> = raw
        .lines()
        .filter(|line| {
            !line.trim().is_empty()
                && !line.starts_with("running 1 test")
                && !line.starts_with(&format!("test {helper_name}"))
                && !line.starts_with("test result: ok. 0 passed")
        })
        .collect();
    lines.join("\n") + if lines.is_empty() { "" } else { "\n" }
}

fn run_auth_helper_sync(
    fixture: &AuthFixture,
    stdin_data: Option<&str>,
    redirect_uri: Option<&str>,
) -> (String, String) {
    let mut command = fixture.command(AUTH_SIGNIN_URI, redirect_uri);
    let output = if let Some(data) = stdin_data {
        command.stdin(Stdio::piped());
        let mut child = command.spawn().expect("spawn auth helper");
        {
            let mut stdin = child.stdin.take().expect("child stdin");
            stdin.write_all(data.as_bytes()).expect("write child stdin");
        }
        child.wait_with_output().expect("wait auth helper")
    } else {
        command.stdin(Stdio::null());
        command.output().expect("run auth helper")
    };
    let stdout = filter_child_stream(
        &String::from_utf8_lossy(&output.stdout),
        "auth_interactive_json_helper",
    );
    let stderr = filter_child_stream(
        &String::from_utf8_lossy(&output.stderr),
        "auth_interactive_json_helper",
    );
    (stdout, stderr)
}

fn assert_auth_json_events(stdout: &str) {
    let lines: Vec<&str> = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(
        lines,
        vec![
            "{\"event\":\"browser_started\"}",
            "{\"event\":\"waiting_callback\"}"
        ],
        "auth JSON mode must emit exactly browser_started then waiting_callback"
    );
    for line in lines {
        let value: serde_json::Value = serde_json::from_str(line).expect("NDJSON event line");
        assert_eq!(
            value.as_object().map(|object| object.len()),
            Some(1),
            "event line must carry only the event key: {line}"
        );
    }
    assert!(
        !stdout.contains("Samsung sign-in URL")
            && !stdout.contains("account.samsung.com")
            && !stdout.contains("SECRET_SIGNIN_SVC")
            && !stdout.contains("ms-app://")
            && !stdout.contains(AUTH_CALLBACK_SECRET),
        "stdout must carry only NDJSON events, no sign-in or callback URL: {stdout}"
    );
}

fn assert_auth_json_stderr_clean(stderr: &str) {
    let lines: Vec<&str> = stderr
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert!(
        lines.len() <= 1,
        "JSON mode may write at most one redacted stderr line: {stderr}"
    );
    let lower = stderr.to_ascii_lowercase();
    for forbidden in [
        "samsung sign-in url",
        "sign-in continues",
        "console",
        "unknown protocol",
        "ms-app://",
        "account.samsung.com",
        "secret_signin_svc",
        "warning: could not launch a browser",
        "secret_callback",
    ] {
        assert!(
            !lower.contains(forbidden),
            "JSON-mode stderr must suppress human instructions and URLs ({forbidden}): {stderr}"
        );
    }
}

fn assert_interactive_artifacts_clean(fixture: &AuthFixture) {
    assert!(
        !fixture.auth_socket.exists(),
        "callback socket must be removed after interactive login: {}",
        fixture.auth_socket.display()
    );
    assert!(
        !fixture
            .home
            .join(".local/share/applications/seuil-auth.desktop")
            .exists(),
        "callback desktop entry must be removed after interactive login"
    );
}

// [AC-5 | SPEC-001 | FR-050 | FR-049 | UR-014 | BR-010]
// The real included auth module with JSON output enabled emits the ordered
// browser_started and waiting_callback NDJSON events, opens the sign-in URI
// through xdg-open, suppresses human instructions, and maps closed stdin to
// the cancel failure code with no sign-in or callback URL in stdout/stderr.
#[test]
fn auth_json_interactive_closed_input_emits_events_and_maps_cancel() {
    let fixture = AuthFixture::new("closed", true);
    let (stdout, stderr) = run_auth_helper_sync(&fixture, None, None);
    assert_auth_json_events(&stdout);
    assert_auth_json_stderr_clean(&stderr);
    assert_eq!(
        fixture.result_code(),
        "cancel",
        "closed stdin awaiting callback must map to cancel"
    );
    let opened = fixture.wait_open_record();
    assert!(
        opened.contains("OPEN=")
            && opened.contains("account.samsung.com")
            && opened.contains("SECRET_SIGNIN_SVC"),
        "xdg-open must receive the full sign-in URI as its argument: {opened}"
    );
    assert_interactive_artifacts_clean(&fixture);
}

// [AC-5 | SPEC-001 | FR-050 | FR-049 | UR-014 | NFR-012]
// A pasted callback line exercises the real pasted-input branch: stdout keeps
// the exact NDJSON order, stderr suppresses console instructions and URLs, and
// the pasted callback URL is not leaked or persisted under HOME.
#[test]
fn auth_json_interactive_pasted_callback_suppresses_human_text_and_urls() {
    let fixture = AuthFixture::new("pasted", true);
    let (stdout, stderr) = run_auth_helper_sync(&fixture, Some(AUTH_PASTED_LINE), None);
    assert_auth_json_events(&stdout);
    assert_auth_json_stderr_clean(&stderr);
    assert_eq!(
        fixture.result_code(),
        "error",
        "an unreadable pasted callback state maps to the generic error code"
    );
    let opened = fixture.wait_open_record();
    assert!(opened.contains("OPEN=") && opened.contains("SECRET_SIGNIN_SVC"));
    assert_interactive_artifacts_clean(&fixture);
    // The pasted callback URL must not be persisted in any file under HOME.
    let mut stack = vec![fixture.home.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(text) = fs::read_to_string(&path) {
                assert!(
                    !text.contains(AUTH_CALLBACK_SECRET),
                    "pasted callback URL must not be persisted in {}",
                    path.display()
                );
            }
        }
    }
}

// [AC-5 | SPEC-001 | FR-050 | FR-049 | UR-014 | NFR-012]
// With JSON output enabled and no xdg-open on PATH, the browser launch failure
// must not print the manual sign-in URL or warning notice to stderr.
#[test]
fn auth_json_interactive_missing_browser_suppresses_signin_uri_notice() {
    let fixture = AuthFixture::new("no-browser", false);
    let (stdout, stderr) = run_auth_helper_sync(&fixture, None, None);
    assert_auth_json_events(&stdout);
    assert_auth_json_stderr_clean(&stderr);
    assert_eq!(fixture.result_code(), "cancel");
    assert!(
        !fixture.open_record.exists(),
        "no browser record may exist when xdg-open is absent"
    );
    assert!(
        !stderr.contains("warning") && !stderr.contains("account.samsung.com"),
        "JSON mode must suppress the browser failure notice and URL: {stderr}"
    );
}

// [AC-5 | SPEC-001 | FR-050 | FR-049 | UR-014]
// Ctrl-C while awaiting the pasted callback follows the real cancellation
// branch: ordered events are preserved, no URL leaks, and the failure maps to
// cancel.
#[test]
fn auth_json_interactive_ctrl_c_maps_to_cancel() {
    let fixture = AuthFixture::new("ctrl-c", true);
    let mut command = fixture.command(AUTH_SIGNIN_URI, None);
    command.stdin(Stdio::piped());
    let mut child = command.spawn().expect("spawn auth helper");
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().expect("child stdout");
    let stderr = child.stderr.take().expect("child stderr");
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let stdout_reader = std::thread::spawn(move || {
        let mut seen = Vec::new();
        {
            let mut reader = BufReader::new(stdout);
            // Forward each line and keep a copy for the final assertion.
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
                        let _ = tx.send(trimmed.clone());
                        seen.push(line);
                    }
                }
            }
        }
        seen.join("")
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut text = String::new();
        let mut reader = BufReader::new(stderr);
        let _ = reader.read_to_string(&mut text);
        text
    });
    let mut saw_waiting = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(line) if line == "{\"event\":\"waiting_callback\"}" => {
                saw_waiting = true;
                break;
            }
            Ok(_) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        }
    }
    assert!(
        saw_waiting,
        "waiting_callback event must be emitted before cancel"
    );
    std::thread::sleep(std::time::Duration::from_millis(200));
    // SAFETY: kill(2) sends SIGINT to the spawned helper process.
    let sent = unsafe { kill(child.id() as i32, 2) };
    assert_eq!(sent, 0, "SIGINT must be delivered to the helper");
    let status = child.wait().expect("wait auth helper");
    assert!(
        status.success(),
        "helper must handle SIGINT and exit cleanly"
    );
    drop(stdin);
    let raw_stdout = stdout_reader.join().expect("stdout reader");
    let raw_stderr = stderr_reader.join().expect("stderr reader");
    let stdout = filter_child_stream(&raw_stdout, "auth_interactive_json_helper");
    let stderr = filter_child_stream(&raw_stderr, "auth_interactive_json_helper");
    assert_auth_json_events(&stdout);
    assert_auth_json_stderr_clean(&stderr);
    assert_eq!(
        fixture.result_code(),
        "cancel",
        "Ctrl-C cancellation must map to the cancel failure code"
    );
    assert_interactive_artifacts_clean(&fixture);
}

// [AC-5 | SPEC-001 | FR-050 | FR-049 | UR-014 | BR-010]
// Loopback redirect branch: the real listener emits browser_started and
// waiting_callback, accepts one HTTP callback request, and keeps sign-in and
// callback URLs out of stdout and stderr.
#[test]
fn auth_json_interactive_loopback_handoff_emits_events_without_urls() {
    let fixture = AuthFixture::new("loopback", true);
    let probe = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("probe port");
    let port = probe.local_addr().expect("probe addr").port();
    drop(probe);
    let redirect = format!("http://127.0.0.1:{port}");
    let mut command = fixture.command(AUTH_SIGNIN_URI, Some(&redirect));
    command.stdin(Stdio::null());
    let child = command.spawn().expect("spawn loopback helper");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut stream = None;
    while std::time::Instant::now() < deadline {
        if let Ok(connected) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            stream = Some(connected);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let mut stream = stream.expect("loopback callback listener must open");
    stream
        .write_all(
            format!(
                "GET /cb?code={AUTH_CALLBACK_SECRET}&state=new HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .expect("send callback request");
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let output = child.wait_with_output().expect("wait loopback helper");
    assert!(output.status.success(), "loopback helper must exit cleanly");
    let stdout = filter_child_stream(
        &String::from_utf8_lossy(&output.stdout),
        "auth_interactive_json_helper",
    );
    let stderr = filter_child_stream(
        &String::from_utf8_lossy(&output.stderr),
        "auth_interactive_json_helper",
    );
    assert_auth_json_events(&stdout);
    assert_auth_json_stderr_clean(&stderr);
    assert_eq!(
        fixture.result_code(),
        "error",
        "an unreadable loopback callback state maps to the generic error code"
    );
    assert!(
        response.contains("Sign-in complete"),
        "loopback callback must receive the completion page: {response}"
    );
    let opened = fixture.wait_open_record();
    assert!(
        opened.contains("OPEN=") && opened.contains("SECRET_SIGNIN_SVC"),
        "loopback branch must open the sign-in URI through xdg-open: {opened}"
    );
    assert_interactive_artifacts_clean(&fixture);
}

fn fixture_setup_envs(fixture: &AuthFixture, extra: &[(&str, String)]) -> Vec<(String, String)> {
    let mut envs = vec![
        (
            "HOME".to_string(),
            fixture.home.to_string_lossy().into_owned(),
        ),
        (
            "MCFDS_CONFIG_DIR".to_string(),
            fixture
                .home
                .join(".config/seuil")
                .to_string_lossy()
                .into_owned(),
        ),
        (
            "XDG_CONFIG_HOME".to_string(),
            fixture.home.join(".config").to_string_lossy().into_owned(),
        ),
        (
            "XDG_CACHE_HOME".to_string(),
            fixture.home.join(".cache").to_string_lossy().into_owned(),
        ),
        (
            "XDG_DATA_HOME".to_string(),
            fixture
                .home
                .join(".local/share")
                .to_string_lossy()
                .into_owned(),
        ),
        (
            "XDG_RUNTIME_DIR".to_string(),
            fixture.runtime_dir.to_string_lossy().into_owned(),
        ),
        (
            "MCFDS_AUTH_SOCKET".to_string(),
            fixture.auth_socket.to_string_lossy().into_owned(),
        ),
        (
            "PATH".to_string(),
            fixture.bin.to_string_lossy().into_owned(),
        ),
    ];
    for (key, value) in extra {
        envs.push(((*key).to_string(), value.clone()));
    }
    envs
}

fn env_refs(envs: &[(String, String)]) -> Vec<(&str, &str)> {
    envs.iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect()
}

fn assert_enroll_timeout_contract(run: &InProcessRun, fixture: &AuthFixture, label: &str) {
    assert_eq!(run.code, 1, "{label}: timeout enrollment must exit 1");
    let lines: Vec<&str> = run
        .stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(
        lines.len(),
        3,
        "{label}: stdout must be exactly browser_started, waiting_callback, failed: {}",
        run.stdout
    );
    assert_eq!(lines[0], "{\"event\":\"browser_started\"}");
    assert_eq!(lines[1], "{\"event\":\"waiting_callback\"}");
    let failed: serde_json::Value =
        serde_json::from_str(lines[2]).expect("terminal failed event JSON");
    let object = failed.as_object().expect("failed event object");
    assert_eq!(
        object.len(),
        3,
        "{label}: failed event must have event, code, message: {failed}"
    );
    assert_eq!(
        object.get("event").and_then(serde_json::Value::as_str),
        Some("failed")
    );
    assert_eq!(
        object.get("code").and_then(serde_json::Value::as_str),
        Some("timeout"),
        "{label}: timeout must map to the timeout code"
    );
    let message = object
        .get("message")
        .and_then(serde_json::Value::as_str)
        .expect("failed event message");
    assert!(
        message.contains("timed out"),
        "{label}: failed message must name the timeout: {message}"
    );
    assert_eq!(
        run.stderr.trim(),
        message,
        "{label}: failure stderr must carry the same redacted message"
    );
    for needle in [
        "account.samsung.com",
        "SECRET_SIGNIN_SVC",
        "ms-app://",
        "SECRET_CALLBACK",
        "XSENTRY_account_key_marker",
    ] {
        assert!(
            !run.stdout.contains(needle),
            "{label}: stdout must not leak {needle}: {}",
            run.stdout
        );
        assert!(
            !run.stderr.contains(needle),
            "{label}: stderr must not leak {needle}: {}",
            run.stderr
        );
    }
    assert_redacted(&run.stdout);
    assert_redacted(&run.stderr);
    let opened = fixture.wait_open_record();
    assert!(
        opened.contains("OPEN=") && opened.contains("SECRET_SIGNIN_SVC"),
        "{label}: sign-in URI must still be handed to xdg-open: {opened}"
    );
    assert_interactive_artifacts_clean(fixture);
}

// [AC-5 | SPEC-001 | FR-050 | FR-049 | UR-014 | BR-010]
// The real pasted-callback timeout branch (shortened through the test timeout
// seam) emits browser_started, waiting_callback, and terminal failed/timeout,
// writes the same redacted stderr message, exits non-zero, leaks no URL, and
// removes the callback socket and desktop entry.
#[test]
fn enroll_json_real_pasted_callback_timeout_emits_terminal_failed_timeout() {
    let _serial = serial();
    let fixture = AuthFixture::new("enroll-pasted-timeout", true);
    let extra = vec![
        ("SEUIL_TEST_AUTH_MODE", "interactive".to_string()),
        ("SEUIL_TEST_SIGNIN_URI", AUTH_SIGNIN_URI.to_string()),
        ("SEUIL_TEST_CALLBACK_TIMEOUT_MS", "100".to_string()),
    ];
    let owned = fixture_setup_envs(&fixture, &extra);
    let refs = env_refs(&owned);
    let run = run_setup_json_with_open_stdin("enroll", &refs);
    assert_enroll_timeout_contract(&run, &fixture, "pasted timeout");
    let _ = fs::remove_dir_all(&run.root);
}

// [AC-5 | SPEC-001 | FR-050 | FR-049 | UR-014 | BR-010]
// The real loopback callback timeout branch emits the same ordered events and
// terminal failed/timeout contract with no URL leakage and clean artifacts.
#[test]
fn enroll_json_real_loopback_callback_timeout_emits_terminal_failed_timeout() {
    let _serial = serial();
    let fixture = AuthFixture::new("enroll-loopback-timeout", true);
    let probe = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("probe port");
    let port = probe.local_addr().expect("probe addr").port();
    drop(probe);
    let redirect = format!("http://127.0.0.1:{port}");
    let extra = vec![
        ("SEUIL_TEST_AUTH_MODE", "interactive".to_string()),
        ("SEUIL_TEST_SIGNIN_URI", AUTH_SIGNIN_URI.to_string()),
        ("SEUIL_TEST_CALLBACK_TIMEOUT_MS", "100".to_string()),
        ("MCFDS_OAUTH_REDIRECT", redirect),
    ];
    let owned = fixture_setup_envs(&fixture, &extra);
    let refs = env_refs(&owned);
    let run = run_setup_json_in_process("enroll", &refs, None, None);
    assert_enroll_timeout_contract(&run, &fixture, "loopback timeout");
    let _ = fs::remove_dir_all(&run.root);
}

fn run_apply_with_result_file(isolated: &Isolated, result_file: &Path) -> InProcessRun {
    let home_text = isolated.home.to_string_lossy().into_owned();
    let config_text = isolated.config_dir.to_string_lossy().into_owned();
    let xdg_config_text = isolated.home.join(".config").to_string_lossy().into_owned();
    let xdg_cache_text = isolated.home.join(".cache").to_string_lossy().into_owned();
    let xdg_runtime_text = isolated.home.join("run").to_string_lossy().into_owned();
    let path_text = isolated.path_dir.to_string_lossy().into_owned();
    let result_text = result_file.to_string_lossy().into_owned();
    let owned = vec![
        ("SEUIL_TEST_RESULT_FILE".to_string(), result_text),
        ("HOME".to_string(), home_text),
        ("MCFDS_CONFIG_DIR".to_string(), config_text),
        ("XDG_CONFIG_HOME".to_string(), xdg_config_text),
        ("XDG_CACHE_HOME".to_string(), xdg_cache_text),
        ("XDG_RUNTIME_DIR".to_string(), xdg_runtime_text),
        ("PATH".to_string(), path_text),
    ];
    let refs = env_refs(&owned);
    run_setup_json_in_process("apply", &refs, None, None)
}

// [AC-7 | SPEC-001 | FR-050 | UR-014 | BR-010] Invalid: a `--result-file` path
// outside the resolved cache is rejected before apply runs, with empty stdout,
// a redacted stderr naming containment, and no file or sibling written.
#[test]
fn apply_result_file_outside_cache_is_rejected_without_writing() {
    let _serial = serial();
    let isolated = Isolated::new("result-outside");
    let outside_dir = isolated.root.join("outside");
    fs::create_dir_all(&outside_dir).unwrap();
    let sentinel = outside_dir.join("keep.txt");
    fs::write(&sentinel, b"keep").unwrap();
    let bad = outside_dir.join("token=XSENTRY_account_key_marker-result.json");
    let run = run_apply_with_result_file(&isolated, &bad);
    assert_ne!(run.code, 0, "outside-cache result path must exit non-zero");
    assert!(
        run.stdout.trim().is_empty(),
        "outside-cache rejection must print no JSON: {}",
        run.stdout
    );
    let stderr = run.stderr.trim();
    assert!(
        stderr.contains("outside the resolved cache"),
        "stderr must name the cache containment rejection: {stderr}"
    );
    assert!(
        stderr.contains("[redacted]") && !stderr.contains("XSENTRY"),
        "stderr must redact secret-shaped path tokens: {stderr}"
    );
    assert!(!bad.exists(), "no result file may be written outside cache");
    assert!(
        !PathBuf::from(format!("{}.stderr", bad.display())).exists(),
        "no sibling stderr file may be written outside cache"
    );
    let entries: Vec<String> = fs::read_dir(&outside_dir)
        .unwrap()
        .filter_map(|entry| {
            entry
                .ok()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
        })
        .collect();
    assert_eq!(
        entries,
        vec!["keep.txt".to_string()],
        "outside dir must stay untouched"
    );
    let _ = fs::remove_dir_all(&run.root);
}

// [AC-7 | SPEC-001 | FR-050 | UR-014 | BR-010] Invalid: a symlinked component
// or final symlink inside the cache is rejected without writing through it.
#[test]
fn apply_result_file_symlinked_component_or_target_is_rejected() {
    let _serial = serial();
    let isolated = Isolated::new("result-symlink");
    let cache_seuil = isolated.home.join(".cache/seuil");
    fs::create_dir_all(&cache_seuil).unwrap();
    let outside_dir = isolated.root.join("outside-target");
    fs::create_dir_all(&outside_dir).unwrap();
    let link = cache_seuil.join("link");
    std::os::unix::fs::symlink(&outside_dir, &link).unwrap();
    let via_dir_link = link.join("result.json");
    let run = run_apply_with_result_file(&isolated, &via_dir_link);
    assert_ne!(run.code, 0, "symlinked component must exit non-zero");
    assert!(
        run.stdout.trim().is_empty(),
        "symlinked component prints no JSON"
    );
    assert!(
        run.stderr.contains("symlinked result file path"),
        "stderr must name the symlink rejection: {}",
        run.stderr
    );
    assert!(!outside_dir.join("result.json").exists());
    assert!(!outside_dir.join("result.json.stderr").exists());

    let outside_file = isolated.root.join("outside-file.json");
    fs::write(&outside_file, b"original").unwrap();
    let final_link = cache_seuil.join("final.json");
    std::os::unix::fs::symlink(&outside_file, &final_link).unwrap();
    let run = run_apply_with_result_file(&isolated, &final_link);
    assert_ne!(run.code, 0, "symlinked final file must exit non-zero");
    assert!(run.stdout.trim().is_empty());
    assert!(
        run.stderr.contains("symlinked result file path"),
        "stderr must name the final symlink rejection: {}",
        run.stderr
    );
    assert_eq!(
        fs::read(&outside_file).unwrap(),
        b"original",
        "symlink target must remain unchanged"
    );
    assert!(!PathBuf::from(format!("{}.stderr", final_link.display())).exists());
    let _ = fs::remove_dir_all(&run.root);
}

// [AC-7 | SPEC-001 | FR-050 | UR-014 | BR-010] Invalid: a directory result-file
// path is rejected with empty stdout, redacted stderr, and no write.
#[test]
fn apply_result_file_directory_path_is_rejected() {
    let _serial = serial();
    let isolated = Isolated::new("result-dir");
    let cache_seuil = isolated.home.join(".cache/seuil");
    let directory = cache_seuil.join("result-dir");
    fs::create_dir_all(&directory).unwrap();
    let run = run_apply_with_result_file(&isolated, &directory);
    assert_ne!(run.code, 0, "directory result path must exit non-zero");
    assert!(
        run.stdout.trim().is_empty(),
        "directory rejection prints no JSON"
    );
    assert!(
        run.stderr.contains("because it is a directory"),
        "stderr must name the directory rejection: {}",
        run.stderr
    );
    assert_eq!(
        fs::read_dir(&directory).unwrap().count(),
        0,
        "directory result path must stay empty"
    );
    assert!(
        !PathBuf::from(format!("{}.stderr", directory.display())).exists(),
        "no sibling stderr may be written for a directory result path"
    );
    let _ = fs::remove_dir_all(&run.root);
}

// [AC-7 | SPEC-001 | FR-050 | UR-014 | NFR-012] Boundary: an in-cache
// `--result-file` still receives the mode 0600 failure record and sibling
// stderr under the cache on an apply error.
#[test]
fn apply_result_file_in_cache_still_writes_failure_record() {
    let _serial = serial();
    let isolated = Isolated::new("result-in-cache");
    let cache_seuil = isolated.home.join(".cache/seuil");
    fs::create_dir_all(&cache_seuil).unwrap();
    let result_file = cache_seuil.join("apply-result.json");
    let run = run_apply_with_result_file(&isolated, &result_file);
    assert_ne!(run.code, 0, "missing phone must fail apply");
    assert!(
        run.stdout.trim().is_empty(),
        "failure prints no JSON success"
    );
    assert!(
        !run.stderr.trim().is_empty(),
        "failure must explain itself on stderr"
    );
    assert_redacted(&run.stderr);
    assert!(
        result_file.is_file(),
        "in-cache failure record must be written"
    );
    let mode = fs::metadata(&result_file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "failure record must be mode 0600");
    let record: serde_json::Value =
        serde_json::from_str(fs::read_to_string(&result_file).unwrap().trim())
            .expect("failure record JSON");
    assert!(
        record
            .get("failed_command")
            .and_then(serde_json::Value::as_str)
            .is_some()
    );
    assert!(
        record
            .get("error")
            .and_then(serde_json::Value::as_str)
            .is_some()
    );
    let sibling = PathBuf::from(format!("{}.stderr", result_file.display()));
    assert!(sibling.is_file(), "in-cache sibling stderr must be written");
    let sibling_mode = fs::metadata(&sibling).unwrap().permissions().mode() & 0o777;
    assert_eq!(sibling_mode, 0o600, "sibling stderr must be mode 0600");
    assert_redacted(&fs::read_to_string(&sibling).unwrap());
    let _ = fs::remove_dir_all(&run.root);
}

fn tree_snapshot(root: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && !fs::symlink_metadata(&path)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            {
                stack.push(path);
            } else {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths
}

// [AC-7 | SPEC-001 | FR-050 | UR-014 | BR-010] Invalid: a `--result-file`
// equal to the resolved cache root is rejected with empty stdout, redacted
// stderr naming the cache-root rule, and no writes anywhere.
#[test]
fn apply_result_file_equal_to_resolved_cache_root_is_rejected() {
    let _serial = serial();
    let isolated = Isolated::new("result-equals-root");
    let cache_root = isolated.home.join(".cache");
    fs::create_dir_all(&cache_root).unwrap();
    let resolved_root = fs::canonicalize(&cache_root).expect("canonical cache root");
    let before = tree_snapshot(&isolated.root);
    let run = run_apply_with_result_file(&isolated, &resolved_root);
    assert_ne!(run.code, 0, "cache-root result path must exit non-zero");
    assert!(
        run.stdout.trim().is_empty(),
        "cache-root rejection must print no JSON: {}",
        run.stdout
    );
    let stderr = run.stderr.trim();
    assert!(
        stderr.contains("because it equals the cache root"),
        "stderr must name the cache-root rejection: {stderr}"
    );
    assert_redacted(stderr);
    assert_eq!(
        tree_snapshot(&isolated.root),
        before,
        "cache-root rejection must write nothing inside or outside the cache"
    );
    let _ = fs::remove_dir_all(&run.root);
}

// [AC-7 | SPEC-001 | FR-050 | UR-014 | BR-010] Invalid: a sibling
// `<result-file>.stderr` that is a symlink resolving outside the cache is
// rejected before any write, leaving no partial result record and no modified
// outside target.
#[test]
fn apply_result_file_symlinked_sibling_rejected_before_any_write() {
    let _serial = serial();
    let isolated = Isolated::new("result-sibling-symlink");
    let cache_seuil = isolated.home.join(".cache/seuil");
    fs::create_dir_all(&cache_seuil).unwrap();
    let result_file = cache_seuil.join("apply-result.json");
    let sibling = PathBuf::from(format!("{}.stderr", result_file.display()));
    let outside_target = isolated.root.join("outside-sibling-target.txt");
    fs::write(&outside_target, b"original").unwrap();
    std::os::unix::fs::symlink(&outside_target, &sibling).unwrap();
    let before = tree_snapshot(&isolated.root);

    let run = run_apply_with_result_file(&isolated, &result_file);
    assert_ne!(run.code, 0, "symlinked sibling must exit non-zero");
    assert!(
        run.stdout.trim().is_empty(),
        "symlinked sibling rejection must print no JSON: {}",
        run.stdout
    );
    let stderr = run.stderr.trim();
    assert!(
        stderr.contains("symlinked result file path"),
        "stderr must name the sibling symlink rejection: {stderr}"
    );
    assert_redacted(stderr);
    assert!(
        !result_file.exists(),
        "no partial result record may be written when sibling validation fails"
    );
    assert_eq!(
        fs::read(&outside_target).unwrap(),
        b"original",
        "outside sibling target must remain unchanged"
    );
    assert_eq!(
        tree_snapshot(&isolated.root),
        before,
        "rejected sibling must leave the filesystem untouched"
    );
    let _ = fs::remove_dir_all(&run.root);
}

// [AC-7 | SPEC-001 | FR-050 | UR-014 | BR-010] Invalid: a symlinked sibling is
// rejected before overwriting a pre-existing result record.
#[test]
fn apply_result_file_symlinked_sibling_preserves_existing_record() {
    let _serial = serial();
    let isolated = Isolated::new("result-sibling-existing");
    let cache_seuil = isolated.home.join(".cache/seuil");
    fs::create_dir_all(&cache_seuil).unwrap();
    let result_file = cache_seuil.join("apply-result.json");
    fs::write(&result_file, b"previous-record").unwrap();
    let sibling = PathBuf::from(format!("{}.stderr", result_file.display()));
    let outside_dir = isolated.root.join("outside-sibling-dir");
    fs::create_dir_all(&outside_dir).unwrap();
    std::os::unix::fs::symlink(&outside_dir, &sibling).unwrap();

    let run = run_apply_with_result_file(&isolated, &result_file);
    assert_ne!(run.code, 0, "symlinked sibling must exit non-zero");
    assert!(run.stdout.trim().is_empty());
    assert!(
        run.stderr.contains("symlinked result file path"),
        "stderr must name the sibling symlink rejection: {}",
        run.stderr
    );
    assert_eq!(
        fs::read(&result_file).unwrap(),
        b"previous-record",
        "existing result record must stay intact when sibling validation fails"
    );
    assert_eq!(
        fs::read_dir(&outside_dir).unwrap().count(),
        0,
        "no sibling stderr may be written through the symlink target"
    );
    let _ = fs::remove_dir_all(&run.root);
}
