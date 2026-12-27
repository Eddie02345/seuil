//! Scripted black-box acceptance tests for the Desktop Mode GUI state machine.
//!
//! [AC-1 | SPEC-001 | FR-047 | FR-049 | FR-051 | FR-052 | FR-053 | NFR-012 | NFR-013 | UR-014 | UR-015 | BR-010]
//! Drives the GUI through the scripted dialog backend seam and a fake `seuil`
//! child executable with isolated HOME/XDG dirs and fake PATH tools. No
//! display, live BlueZ, network, physical Deck, or SteamOS VM is used; pending
//! live SteamOS checks remain unverified and are not claimed.

#![allow(dead_code)]
#![allow(unused_imports)]

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[path = "../src/protocol/mod.rs"]
mod protocol;

#[path = "../src/auth/mod.rs"]
mod auth;

#[path = "../src/config.rs"]
mod config;

#[path = "../src/cache.rs"]
mod cache;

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

async fn run_auth(_cli: &Cli) -> anyhow::Result<()> {
    Ok(())
}

#[path = "../src/gui/mod.rs"]
mod gui;

use gui::dialog::{DialogBackend, ScriptedBackend, ScriptedReply};
use gui::flow::{FlowOptions, run_with_backend};

static ENV_LOCK: Mutex<()> = Mutex::new(());

const ENV_KEYS: [&str; 17] = [
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    "MCFDS_CONFIG_DIR",
    "PATH",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "SEUIL_GUI_CHILD",
    "FAKE_LOG",
    "FAKE_STATE",
    "FAKE_DEVICES_FILE",
    "FAKE_APPLY_FILE",
    "FAKE_DOCTOR_STDOUT",
    "FAKE_DOCTOR_STDERR",
    "FAKE_ENROLL_MODE",
];

const ENV_KEYS_EXTRA: [&str; 9] = [
    "FAKE_APPLY_MODE",
    "FAKE_DEVICES_FIRST_EMPTY",
    "FAKE_DOCTOR_EXIT",
    "FAKE_CONSENT_MODE",
    "FAKE_CONSENT_SUCCESS_FILE",
    "FAKE_CONSENT_FAILURE_FILE",
    "FAKE_CONSENT_SIBLING_FILE",
    "DH_USED",
    "TEST_SENTINEL",
];

struct EnvGuard {
    saved: Vec<(String, Option<OsString>)>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl EnvGuard {
    fn acquire() -> Self {
        let lock = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut saved = Vec::new();
        for key in ENV_KEYS.iter().chain(ENV_KEYS_EXTRA.iter()) {
            saved.push(((*key).to_string(), std::env::var_os(key)));
        }
        Self { saved, _lock: lock }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: all environment mutations in this test binary are serialized
        // by ENV_LOCK, which is still held until after this drop body runs.
        unsafe {
            for (key, value) in &self.saved {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

struct Harness {
    root: PathBuf,
    home: PathBuf,
    config_dir: PathBuf,
    bin: PathBuf,
    log: PathBuf,
    state: PathBuf,
    fake_exe: PathBuf,
    guard: Option<EnvGuard>,
}

impl Harness {
    fn new(tag: &str) -> Self {
        let guard = EnvGuard::acquire();
        let token = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "seuil-gui-flow-{tag}-{}-{token}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        let config_dir = home.join(".config/seuil");
        let bin = root.join("bin");
        let log = root.join("fake.log");
        let state = root.join("state");
        fs::create_dir_all(&home).expect("HOME");
        fs::create_dir_all(root.join("run")).expect("runtime dir");
        fs::create_dir_all(&bin).expect("fake bin");
        fs::create_dir_all(&state).expect("state dir");
        fs::set_permissions(root.join("run"), fs::Permissions::from_mode(0o700)).unwrap();
        // Keep system `sleep` resolvable while this harness owns PATH: the
        // included auth tests run `exec sleep 30` concurrently in this binary.
        let system_sleep = ["/usr/bin", "/bin"]
            .iter()
            .map(|dir| PathBuf::from(dir).join("sleep"))
            .find(|path| path.is_file())
            .expect("system sleep binary");
        std::os::unix::fs::symlink(system_sleep, bin.join("sleep"))
            .expect("link sleep into fake bin");
        let fake_exe = bin.join("fake-seuil");
        // SAFETY: ENV_LOCK is held by the guard for the whole test.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
            std::env::set_var("XDG_CACHE_HOME", home.join(".cache"));
            std::env::set_var("XDG_DATA_HOME", home.join(".local/share"));
            std::env::set_var("XDG_RUNTIME_DIR", root.join("run"));
            std::env::set_var("MCFDS_CONFIG_DIR", &config_dir);
            std::env::set_var("PATH", &bin);
            std::env::remove_var("DISPLAY");
            std::env::remove_var("WAYLAND_DISPLAY");
            std::env::remove_var("SEUIL_GUI_CHILD");
            std::env::set_var("FAKE_LOG", &log);
            std::env::set_var("FAKE_STATE", &state);
        }
        Self {
            root,
            home,
            config_dir,
            bin,
            log,
            state,
            fake_exe,
            guard: Some(guard),
        }
    }

    fn write_script(&self, path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("script parent");
        }
        fs::write(path, contents).expect("write script");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod script");
    }

    fn install_fake_seuil(&self, body: &str) {
        let script = format!(
            "#!/bin/bash\n\
             log=\"${{FAKE_LOG:-/dev/null}}\"\n\
             {{\n\
               printf 'argv='\n\
               for a in \"$@\"; do printf '%s|' \"$a\"; done\n\
               printf '\\n'\n\
               printf 'marker=%s\\n' \"${{SEUIL_GUI_CHILD:-}}\"\n\
               printf 'tmpdir=%s\\n' \"${{TMPDIR:-}}\"\n\
             }} >> \"$log\"\n\
             {body}\n"
        );
        self.write_script(&self.fake_exe, &script);
    }

    fn install_desktop_refresh_recorder(&self) {
        let marker = self.root.join("update-desktop-called");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 0\n",
            marker.display()
        );
        self.write_script(&self.bin.join("update-desktop-database"), &script);
    }

    fn install_pkexec_recorder(&self) {
        let script = "#!/bin/sh\nprintf 'PKEXEC=%s\\n' \"$*\" >> \"$FAKE_LOG\"\nexit 1\n";
        self.write_script(&self.bin.join("pkexec"), script);
    }

    fn install_fake_konsole(&self) {
        let script = "#!/bin/bash\n\
             log=\"${FAKE_LOG:-/dev/null}\"\n\
             {\n\
               printf 'argv='\n\
               for a in \"$@\"; do printf '%s|' \"$a\"; done\n\
               printf '\\n'\n\
             } >> \"$log\"\n\
             result=\"\"\n\
             prev=\"\"\n\
             for a in \"$@\"; do\n\
               if [ \"$prev\" = \"--result-file\" ]; then result=\"$a\"; fi\n\
               prev=\"$a\"\n\
             done\n\
             printf 'result_path=%s\\n' \"$result\" >> \"$log\"\n\
             printf 'result_pre_mode=%s\\n' \"$(/usr/bin/stat -c %a \"$result\" 2>/dev/null)\" >> \"$log\"\n\
             case \"${FAKE_CONSENT_MODE:-success}\" in\n\
               success) /usr/bin/cp \"$FAKE_CONSENT_SUCCESS_FILE\" \"$result\" ;;\n\
               failure) /usr/bin/cp \"$FAKE_CONSENT_FAILURE_FILE\" \"$result\" ;;\n\
               sibling) : > \"$result\"; /usr/bin/cp \"$FAKE_CONSENT_SIBLING_FILE\" \"${result}.stderr\" ;;\n\
               empty) : > \"$result\" ;;\n\
             esac\n\
             exit 0\n";
        self.write_script(&self.bin.join("konsole"), script);
    }

    fn write_credentials(&self) {
        fs::create_dir_all(&self.config_dir).expect("config dir");
        fs::set_permissions(&self.config_dir, fs::Permissions::from_mode(0o700)).unwrap();
        let credentials = auth::Credentials {
            auth_server: "https://auth.test".into(),
            userauth_token: "XSENTRY_userauth_token_marker".into(),
            account_key: "XSENTRY_account_key_marker".into(),
            ..auth::Credentials::default()
        };
        credentials.save().expect("save credentials");
    }

    fn write_config(&self, phone: &str, buds: &str) {
        fs::create_dir_all(&self.config_dir).expect("config dir");
        fs::set_permissions(&self.config_dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            self.config_dir.join("config.toml"),
            format!("phone_mac = \"{phone}\"\nbuds_mac = \"{buds}\"\n"),
        )
        .expect("write config");
    }

    fn write_devices_file(&self, json: &str) -> String {
        let path = self.root.join("devices.json");
        fs::write(&path, json).expect("write devices json");
        let text = path.to_string_lossy().into_owned();
        // SAFETY: environment serialized by ENV_LOCK.
        unsafe { std::env::set_var("FAKE_DEVICES_FILE", &text) };
        text
    }

    fn write_apply_success_file(&self, phone: &str, buds: &str) -> String {
        let json = serde_json::json!({
            "config_path": self.config_dir.join("config.toml").to_string_lossy(),
            "unit_path": self.home.join(".config/systemd/user/seuil.service").to_string_lossy(),
            "service_status": "active",
            "dropin_copy_path": self.config_dir.join("bluetooth-override.conf").to_string_lossy(),
            "guidance_text": format!("Optional BlueZ guidance: /etc/systemd/system/bluetooth.service.d/override.conf; SteamOS allowlist caveat; phone {phone} buds {buds}"),
            "privileged_command": "sudo install -Dm644 /home/deck/.config/seuil/bluetooth-override.conf /etc/systemd/system/bluetooth.service.d/override.conf\nsudo systemctl daemon-reload\nsudo systemctl restart bluetooth"
        });
        let path = self.root.join("apply-success.json");
        fs::write(&path, serde_json::to_string(&json).unwrap()).expect("write apply json");
        let text = path.to_string_lossy().into_owned();
        // SAFETY: environment serialized by ENV_LOCK.
        unsafe { std::env::set_var("FAKE_APPLY_FILE", &text) };
        text
    }

    fn write_doctor_files(
        &self,
        stdout_json: &str,
        stderr_text: &str,
        exit_code: i32,
    ) -> (String, String) {
        let stdout_path = self.root.join("doctor.json");
        let stderr_path = self.root.join("doctor.err");
        fs::write(&stdout_path, stdout_json).expect("write doctor stdout");
        fs::write(&stderr_path, stderr_text).expect("write doctor stderr");
        let stdout_text = stdout_path.to_string_lossy().into_owned();
        let stderr_text_path = stderr_path.to_string_lossy().into_owned();
        // SAFETY: environment serialized by ENV_LOCK.
        unsafe {
            std::env::set_var("FAKE_DOCTOR_STDOUT", &stdout_text);
            std::env::set_var("FAKE_DOCTOR_STDERR", &stderr_text_path);
            std::env::set_var("FAKE_DOCTOR_EXIT", exit_code.to_string());
        }
        (stdout_text, stderr_text_path)
    }

    fn flow_options(&self) -> FlowOptions {
        FlowOptions {
            executable: self.fake_exe.clone(),
            adapter: "hci0".into(),
        }
    }

    fn run_flow(&self, backend: &ScriptedBackend) -> anyhow::Result<()> {
        run_with_backend(backend, &self.flow_options())
    }

    fn log_text(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn launcher_path(&self) -> PathBuf {
        self.home
            .join(".local/share/applications/seuil-setup.desktop")
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        // Restore PATH and other process environment variables while the fake
        // bin directory still exists, then remove the test root.
        drop(self.guard.take());
        let _ = fs::remove_dir_all(&self.root);
    }
}

const DEVICES_JSON: &str = r#"{"adapter":"hci0","devices":[{"address":"11:22:33:44:55:66","name":"Galaxy S24","role":"phone"},{"address":"11:22:33:44:55:77","name":"Buds3 Pro","role":"buds"},{"address":"11:22:33:44:55:88","name":"Keyboard","role":"device"}]}"#;

fn generic_seuil_body() -> &'static str {
    r#"
if [ "$1" = "setup" ] && [[ " $* " == *" --devices "* ]]; then
  if [ -n "${FAKE_DEVICES_FIRST_EMPTY:-}" ] && [ ! -e "${FAKE_STATE}/devices.count" ]; then
    : > "${FAKE_STATE}/devices.count"
    printf '%s\n' '{"adapter":"hci0","devices":[]}'
    exit 0
  fi
  /usr/bin/cat "$FAKE_DEVICES_FILE"
  exit 0
fi
if [ "$1" = "setup" ] && [[ " $* " == *" --enroll "* ]]; then
  case "${FAKE_ENROLL_MODE:-handoff}" in
    handoff)
      printf '%s\n' '{"event":"browser_started"}' '{"event":"waiting_callback"}'
      /usr/bin/sleep 0.2
      printf '%s\n' '{"event":"enrolled"}'
      if IFS= read -t 0.2 line; then printf 'STDIN_LINE=%s\n' "$line" >> "$log"; else printf 'STDIN_LINE=<none>\n' >> "$log"; fi
      exit 0
      ;;
    pasted)
      printf '%s\n' '{"event":"browser_started"}' '{"event":"waiting_callback"}'
      IFS= read -r line
      printf 'PASTED=%s\n' "$line" >> "$log"
      printf '%s\n' '{"event":"enrolled"}'
      exit 0
      ;;
    failed-timeout)
      printf '%s\n' '{"event":"browser_started"}' '{"event":"waiting_callback"}'
      printf '%s\n' '{"event":"failed","code":"timeout","message":"Samsung sign-in timed out"}'
      printf '%s\n' 'Samsung sign-in timed out' >&2
      exit 1
      ;;
    cancel)
      printf '%s\n' '{"event":"browser_started"}' '{"event":"waiting_callback"}'
      IFS= read -r line || true
      printf 'STDIN_EOF\n' >> "$log"
      printf '%s\n' '{"event":"failed","code":"cancel","message":"Samsung sign-in cancelled"}'
      printf '%s\n' 'Samsung sign-in cancelled' >&2
      exit 1
      ;;
    cancel-slow)
      printf '%s\n' '{"event":"browser_started"}' '{"event":"waiting_callback"}'
      IFS= read -r line || true
      printf 'STDIN_EOF\n' >> "$log"
      printf '%s\n' '{"event":"failed","code":"cancel","message":"Samsung sign-in cancelled"}'
      printf 'FAILED_EVENT_WRITTEN\n' >> "$log"
      printf '%s\n' 'Samsung sign-in cancelled' >&2
      exec /usr/bin/sleep 30
      ;;
    error)
      printf '%s\n' '{"event":"browser_started"}' '{"event":"waiting_callback"}'
      printf '%s\n' '{"event":"failed","code":"error","message":"Samsung sign-in failed"}'
      printf '%s\n' 'Samsung sign-in failed' >&2
      exit 1
      ;;
    stream-failure)
      printf '%s\n' 'not-json'
      exit 1
      ;;
    browser-only-linger)
      printf 'PID=%s\n' "$$" >> "$log"
      printf '%s\n' '{"event":"browser_started"}'
      exec /usr/bin/sleep 30
      ;;
  esac
fi
if [ "$1" = "setup" ] && [[ " $* " == *" --apply "* ]]; then
  case "${FAKE_APPLY_MODE:-success}" in
    success) /usr/bin/cat "$FAKE_APPLY_FILE"; exit 0 ;;
    error)
      printf '%s\n' 'error: apply failed: systemctl --user restart seuil.service failed token=XSENTRY_account_key_marker'
      printf '%s\n' 'error: apply failed: systemctl --user restart seuil.service failed token=XSENTRY_account_key_marker' >&2
      exit 1
      ;;
  esac
fi
if [ "$1" = "doctor" ]; then
  if [ -s "${FAKE_DOCTOR_STDERR:-/dev/null}" ]; then /usr/bin/cat "$FAKE_DOCTOR_STDERR" >&2; fi
  /usr/bin/cat "$FAKE_DOCTOR_STDOUT"
  exit "${FAKE_DOCTOR_EXIT:-0}"
fi
exit 2
"#
}

fn doctor_ok_json() -> String {
    serde_json::json!([
        {"blocking": true, "name": "pipewire", "status": "pass", "detail": "socket present; no action"},
        {"blocking": false, "name": "steamos", "status": "info", "detail": "not detected; generic Linux applies"}
    ])
    .to_string()
}

fn doctor_fail_json() -> String {
    serde_json::json!([
        {"blocking": true, "name": "pipewire", "status": "pass", "detail": "socket present"},
        {"blocking": false, "name": "steamos", "status": "info", "detail": "not detected"},
        {"blocking": false, "name": "user-unit", "status": "warn", "detail": "unit not enabled; run `seuil setup`"},
        {"blocking": true, "name": "credentials", "status": "fail", "detail": "credentials missing; run `seuil setup` in Desktop Mode"}
    ])
    .to_string()
}

fn text_result(calls: &[gui::dialog::DialogCall], title: &str) -> String {
    calls
        .iter()
        .rev()
        .find(|call| call.kind == "text_result" && call.title == title)
        .map(|call| call.text.clone())
        .unwrap_or_else(|| panic!("no text_result dialog titled {title}: {calls:?}"))
}

fn errors(calls: &[gui::dialog::DialogCall]) -> String {
    calls
        .iter()
        .filter(|call| call.kind == "error")
        .map(|call| call.text.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

// [AC-10 | SPEC-001 | FR-053] No Decky requirement may appear in dialog text,
// menu/list options, or the rendered repeat launcher.
fn assert_no_decky_calls(calls: &[gui::dialog::DialogCall], context: &str) {
    for call in calls {
        let text_lower = call.text.to_ascii_lowercase();
        assert!(
            !text_lower.contains("decky"),
            "{context}: no Decky requirement may appear in dialog text: {}",
            call.text
        );
        for option in &call.options {
            let option_lower = option.to_ascii_lowercase();
            assert!(
                !option_lower.contains("decky"),
                "{context}: no Decky requirement may appear in options: {option}"
            );
            assert!(
                !(option_lower.contains("loader") && option_lower.contains("install")),
                "{context}: no loader installation prompt may appear in options: {option}"
            );
        }
    }
}

fn assert_no_decky_launcher(path: &Path) {
    let contents = fs::read_to_string(path).expect("read repeat launcher");
    let lower = contents.to_ascii_lowercase();
    assert!(
        !lower.contains("decky"),
        "repeat launcher must not mention Decky: {contents}"
    );
    assert!(
        !(lower.contains("loader") && lower.contains("install")),
        "repeat launcher must not install a loader plugin: {contents}"
    );
}

// [AC-1 | SPEC-001 | FR-047 | UR-014 | BR-010] Session-gate refusal for `seuil
// gui` and its GUI-driven child phases writes no files and names Desktop Mode;
// direct terminal setup is unchanged.
#[test]
fn session_gate_refuses_gui_and_children_but_not_plain_setup() {
    let h = Harness::new("session-gate");
    // GUI refuses outside a graphical session.
    let output = Command::new(env!("CARGO_BIN_EXE_seuil"))
        .arg("gui")
        .env("HOME", &h.home)
        .env("PATH", &h.bin)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("SEUIL_GUI_CHILD")
        .output()
        .expect("run seuil gui");
    assert_ne!(
        output.status.code(),
        Some(0),
        "seuil gui must refuse without a display"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Desktop Mode"),
        "refusal must name Desktop Mode: {stderr}"
    );
    assert!(
        !h.home
            .join(".local/share/applications/seuil-setup.desktop")
            .exists(),
        "refusal must write no launcher"
    );
    assert!(
        !h.config_dir.exists(),
        "refusal must write no config or credentials"
    );

    // GUI-driven child phase refuses too.
    let child = Command::new(env!("CARGO_BIN_EXE_seuil"))
        .args(["setup", "--devices", "--json"])
        .env("HOME", &h.home)
        .env("MCFDS_CONFIG_DIR", &h.config_dir)
        .env("PATH", &h.bin)
        .env("SEUIL_GUI_CHILD", "1")
        .env(
            "DBUS_SYSTEM_BUS_ADDRESS",
            format!("unix:path={}", h.root.join("nobus").display()),
        )
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .expect("run GUI-driven child");
    assert_ne!(
        child.status.code(),
        Some(0),
        "GUI child must refuse without a display"
    );
    assert!(
        String::from_utf8_lossy(&child.stderr).contains("Desktop Mode"),
        "GUI child refusal must name Desktop Mode: {}",
        String::from_utf8_lossy(&child.stderr)
    );

    // Direct terminal setup has no session gate and reaches its normal path.
    let plain = Command::new(env!("CARGO_BIN_EXE_seuil"))
        .args(["setup", "--devices", "--json"])
        .env("HOME", &h.home)
        .env("MCFDS_CONFIG_DIR", &h.config_dir)
        .env("PATH", &h.bin)
        .env(
            "DBUS_SYSTEM_BUS_ADDRESS",
            format!("unix:path={}", h.root.join("nobus").display()),
        )
        .env_remove("SEUIL_GUI_CHILD")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .expect("run plain setup");
    let plain_stderr = String::from_utf8_lossy(&plain.stderr);
    assert!(
        !plain_stderr.contains("Desktop Mode"),
        "direct terminal setup must not be session-gated: {plain_stderr}"
    );
    assert!(
        plain_stderr.contains("paired Bluetooth devices") || plain_stderr.contains("error"),
        "direct terminal setup must reach its normal path: {plain_stderr}"
    );
}

// [AC-1 | SPEC-001 | FR-047 | FR-053] Missing dialog backend reports on stderr
// and exits non-zero in a graphical session without writing files.
#[test]
fn gui_missing_dialog_backend_reports_error_without_writing_files() {
    let h = Harness::new("missing-backend");
    let output = Command::new(env!("CARGO_BIN_EXE_seuil"))
        .arg("gui")
        .env("HOME", &h.home)
        .env("PATH", &h.bin)
        .env("DISPLAY", ":0")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .expect("run seuil gui");
    assert_ne!(
        output.status.code(),
        Some(0),
        "missing backend must exit non-zero"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("missing dialog backend")
            || stderr.contains("kdialog")
            || stderr.contains("zenity"),
        "stderr must name the missing dialog backend: {stderr}"
    );
    assert!(
        !h.home.join(".local/share/applications").exists(),
        "backend selection must write no file before launcher ensure"
    );
}

// [AC-1 | SPEC-001 | FR-047 | UR-014] Dialog backend selection prefers
// kdialog, falls back to zenity, fails when neither exists, and writes no file.
#[test]
fn dialog_backend_selection_order_writes_no_files() {
    let h = Harness::new("backend-select");
    let kdialog_marker = h.root.join("kdialog-used");
    let zenity_marker = h.root.join("zenity-used");
    h.write_script(
        &h.bin.join("kdialog"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 0\n",
            kdialog_marker.display()
        ),
    );
    h.write_script(
        &h.bin.join("zenity"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 0\n",
            zenity_marker.display()
        ),
    );
    let before: Vec<PathBuf> = fs::read_dir(&h.home)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    let backend = gui::dialog::select_backend().expect("kdialog present");
    backend.message("title", "text").expect("kdialog message");
    assert!(
        kdialog_marker.exists(),
        "kdialog must be preferred when present"
    );
    assert!(
        !zenity_marker.exists(),
        "zenity must not run when kdialog exists"
    );
    let after: Vec<PathBuf> = fs::read_dir(&h.home)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    assert_eq!(
        before.len(),
        after.len(),
        "backend selection must write no file in HOME"
    );

    // Only zenity: fallback.
    fs::remove_file(h.bin.join("kdialog")).unwrap();
    fs::remove_file(&kdialog_marker).unwrap();
    let backend = gui::dialog::select_backend().expect("zenity fallback");
    backend.message("title", "text").expect("zenity message");
    assert!(
        zenity_marker.exists(),
        "zenity must run when kdialog is absent"
    );
    assert!(!kdialog_marker.exists(), "kdialog must not run when absent");

    // Neither present: fail naming the backend.
    fs::remove_file(h.bin.join("zenity")).unwrap();
    let error = match gui::dialog::select_backend() {
        Ok(_) => panic!("missing backend must fail"),
        Err(error) => error,
    };
    let message = format!("{error:#}");
    assert!(
        message.contains("missing dialog backend")
            && message.contains("kdialog")
            && message.contains("zenity"),
        "error must name the missing backend: {message}"
    );
}

// [AC-1 | SPEC-001 | FR-047 | FR-055 | UR-014 | BR-002]
// LauncherEnsure writes the repeat launcher under HOME, refreshes the desktop
// database, and MainMenu Quit exits cleanly.
#[test]
fn gui_launcher_ensure_writes_entry_and_quit_exits_cleanly() {
    let h = Harness::new("launcher-ensure");
    h.install_desktop_refresh_recorder();
    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(4)));
    h.run_flow(&backend).expect("quit must succeed");
    let path = h.launcher_path();
    assert!(
        path.is_file(),
        "launcher entry must be written at {}",
        path.display()
    );
    let contents = fs::read_to_string(&path).expect("read launcher");
    assert!(contents.contains("Type=Application\n"));
    assert!(contents.contains("Name=Seuil Setup\n"));
    assert!(contents.contains("Terminal=false\n"));
    assert!(contents.contains("Exec=\"") && contents.contains("\" gui\n"));
    assert!(
        h.root.join("update-desktop-called").is_file(),
        "desktop database refresh must run"
    );
    let calls = backend.calls();
    assert_eq!(
        calls.len(),
        1,
        "quit must make one menu selection: {calls:?}"
    );
    assert_eq!(calls[0].kind, "select");
    assert!(calls[0].options.contains(&"Set up Seuil".to_string()));
    assert!(calls[0].options.contains(&"Run doctor".to_string()));
    assert!(
        calls[0]
            .options
            .contains(&"Optional BlueZ mode".to_string())
    );
    assert_no_decky_calls(&calls, "launcher-ensure");
    assert_no_decky_launcher(&path);
}

// [AC-5 | SPEC-001 | FR-049 | FR-050 | FR-053 | NFR-012 | NFR-013 | UR-014]
// Happy GUI flow: enrollment browser events with the `enrolled` event arriving
// while the paste prompt is open (prompt dismissed, no stray stdin line), device
// role defaults, apply success summary, BlueZ guidance decline with no sudo,
// doctor pass/info rendering, and no Decky requirement or secret leakage.
#[test]
fn gui_flow_browser_handoff_enrolled_while_prompt_open_to_doctor() {
    let h = Harness::new("happy-flow");
    h.install_fake_seuil(generic_seuil_body());
    h.write_devices_file(DEVICES_JSON);
    h.write_apply_success_file("11:22:33:44:55:66", "11:22:33:44:55:77");
    h.write_doctor_files(&doctor_ok_json(), "", 0);
    // SAFETY: environment serialized by ENV_LOCK.
    unsafe { std::env::set_var("FAKE_ENROLL_MODE", "handoff") };

    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(0))); // Set up Seuil
    backend.queue(ScriptedReply::Message); // browser_started explanation
    backend.queue(ScriptedReply::PendingInput); // waiting_callback paste prompt
    backend.queue(ScriptedReply::Select(Some(0))); // phone: first phone
    backend.queue(ScriptedReply::Select(Some(1))); // buds: first buds
    backend.queue(ScriptedReply::TextResult); // setup complete summary
    backend.queue(ScriptedReply::Confirm(false)); // drop-in declined
    backend.queue(ScriptedReply::TextResult); // doctor result
    backend.queue(ScriptedReply::Select(Some(1))); // doctor result Back
    backend.queue(ScriptedReply::Select(Some(4))); // main menu Quit
    h.run_flow(&backend).expect("happy flow must finish");

    let calls = backend.calls();
    let kinds: Vec<&str> = calls.iter().map(|call| call.kind).collect();
    assert_eq!(
        kinds,
        vec![
            "select",
            "message",
            "start_input",
            "select",
            "select",
            "text_result",
            "confirm",
            "text_result",
            "select",
            "select"
        ],
        "dialog order must follow the state machine: {calls:?}"
    );
    let prompt = calls
        .iter()
        .find(|call| call.kind == "start_input")
        .expect("paste prompt");
    assert!(
        prompt.text.contains("ms-app://"),
        "prompt explains callback URL: {}",
        prompt.text
    );
    assert!(
        backend
            .last_input()
            .is_some_and(|input| input.was_dismissed()),
        "the paste prompt must be dismissed when enrolled arrives"
    );
    let log = h.log_text();
    assert!(
        log.contains("STDIN_LINE=<none>"),
        "no stray stdin line may be written when enrolled arrives with prompt open: {log}"
    );
    let phone_call = calls
        .iter()
        .find(|call| call.kind == "select" && call.title == "Select phone")
        .expect("phone selection");
    let buds_call = calls
        .iter()
        .find(|call| call.kind == "select" && call.title == "Select Buds")
        .expect("buds selection");
    assert_eq!(phone_call.default, Some(0), "first phone preselected");
    assert_eq!(buds_call.default, Some(1), "first buds preselected");
    assert!(
        phone_call
            .options
            .iter()
            .any(|option| option.contains("phone") && option.contains("11:22:33:44:55:66"))
    );
    assert!(
        buds_call
            .options
            .iter()
            .any(|option| option.contains("buds") && option.contains("11:22:33:44:55:77"))
    );
    assert!(
        phone_call
            .options
            .iter()
            .any(|option| option.contains("device") && option.contains("Keyboard")),
        "device role must be listed: {:?}",
        phone_call.options
    );

    let summary = text_result(&calls, "Setup complete");
    assert!(
        summary.contains("Config: "),
        "summary shows config path: {summary}"
    );
    assert!(
        summary.contains("Unit: "),
        "summary shows unit path: {summary}"
    );
    assert!(
        summary.contains("Service status: active"),
        "summary shows status: {summary}"
    );
    assert!(
        summary.contains("BlueZ drop-in copy: "),
        "summary shows drop-in copy: {summary}"
    );
    assert!(
        summary.contains("Optional BlueZ guidance"),
        "summary shows guidance text: {summary}"
    );
    assert!(
        summary.contains("sudo install"),
        "summary shows exact privileged command: {summary}"
    );

    let confirm = calls
        .iter()
        .find(|call| call.kind == "confirm")
        .expect("consent dialog");
    assert!(
        confirm
            .text
            .contains("/etc/systemd/system/bluetooth.service.d/override.conf")
    );
    assert!(
        confirm.text.contains("sudo") && confirm.text.contains("admin password"),
        "consent dialog must explain sudo admin password and Bluetooth restart: {}",
        confirm.text
    );

    let doctor = text_result(&calls, "Doctor result");
    assert!(
        doctor.contains("Status: pass"),
        "doctor exit 0 renders pass: {doctor}"
    );
    assert!(doctor.contains("pass"), "pass marker rendered: {doctor}");
    assert!(doctor.contains("info"), "info marker rendered: {doctor}");
    assert!(doctor.contains("steamos"), "info check rendered: {doctor}");

    assert_no_decky_calls(&calls, "happy flow");
    assert!(
        h.launcher_path().is_file(),
        "repeat launcher self-installed"
    );
    assert!(
        !log.contains("--install-bluez-dropin"),
        "declined consent must not invoke the drop-in path: {log}"
    );
    assert!(
        !h.config_dir.join("config.toml").exists(),
        "GUI flow itself does not write config; apply child owns it"
    );
    for line in log.lines() {
        if let Some(tmpdir) = line.strip_prefix("tmpdir=") {
            assert!(
                !tmpdir.is_empty() && Path::new(tmpdir).starts_with(&h.home),
                "child TMPDIR must be under HOME: {line}"
            );
        }
        if let Some(marker) = line.strip_prefix("marker=") {
            assert_eq!(marker, "1", "child must carry the GUI child marker");
        }
    }
    assert!(
        log.contains("--devices|--json|"),
        "devices child args use JSON mode: {log}"
    );
    assert!(
        log.contains("--enroll|--json|"),
        "enroll child args use JSON mode: {log}"
    );
    assert!(
        log.contains("--apply|--phone|11:22:33:44:55:66|--buds|11:22:33:44:55:77|--json|"),
        "apply child args: {log}"
    );
    assert!(
        log.contains("doctor|--json|"),
        "doctor child args use JSON mode: {log}"
    );
    assert!(
        !log.contains("XSENTRY"),
        "no secret material may leak: {log}"
    );
}

// [AC-5 | SPEC-001 | FR-049 | FR-050 | UR-014 | BR-010]
// Pasted callback fallback: the GUI writes the pasted line to child stdin,
// does not log or persist it in dialogs/HOME files, and continuous onboarding
// succeeds with --reauth.
#[test]
fn gui_flow_pasted_callback_fallback_does_not_log_or_persist_url() {
    let h = Harness::new("pasted-callback");
    h.install_fake_seuil(generic_seuil_body());
    h.write_devices_file(DEVICES_JSON);
    h.write_apply_success_file("11:22:33:44:55:66", "11:22:33:44:55:77");
    h.write_doctor_files(&doctor_ok_json(), "", 0);
    // SAFETY: environment serialized by ENV_LOCK.
    unsafe { std::env::set_var("FAKE_ENROLL_MODE", "pasted") };
    let pasted = "'ms-app://s-1-15-2-callback/cb?code=SECRET_CALLBACK&state=new'";

    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(2))); // Re-authorize
    backend.queue(ScriptedReply::Message); // browser_started
    backend.queue(ScriptedReply::Input(Some(pasted.to_string())));
    backend.queue(ScriptedReply::Select(Some(0)));
    backend.queue(ScriptedReply::Select(Some(1)));
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Confirm(false));
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Select(Some(1)));
    backend.queue(ScriptedReply::Select(Some(4)));
    h.run_flow(&backend)
        .expect("pasted callback flow must succeed");

    let log = h.log_text();
    assert!(
        log.contains(&format!("PASTED={pasted}")),
        "the pasted line must be forwarded to child stdin: {log}"
    );
    assert!(
        log.contains("setup|--enroll|--json|--reauth|"),
        "reauth must pass --reauth: {log}"
    );
    let calls = backend.calls();
    for call in &calls {
        assert!(
            !call.text.contains("SECRET_CALLBACK")
                && !call.text.contains("ms-app://s-1-15-2-callback"),
            "callback URL must not appear in dialogs: {}",
            call.text
        );
    }
    // No HOME file (config, launcher, cache) may persist the callback URL.
    let mut stack = vec![h.home.clone()];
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
                    !text.contains("SECRET_CALLBACK"),
                    "callback URL must not be persisted in {}",
                    path.display()
                );
            }
        }
    }
}

// [AC-5 | SPEC-001 | FR-049 | FR-050 | UR-014 | BR-010]
// Enrollment timeout failure renders the terminal event code/message and
// offers Retry or Cancel; Cancel returns to the main menu with no config write.
#[test]
fn gui_flow_enrollment_timeout_offers_retry_or_cancel() {
    let h = Harness::new("enroll-timeout");
    h.install_fake_seuil(generic_seuil_body());
    // SAFETY: environment serialized by ENV_LOCK.
    unsafe { std::env::set_var("FAKE_ENROLL_MODE", "failed-timeout") };

    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(0))); // Set up Seuil -> enrollment
    backend.queue(ScriptedReply::Message); // browser_started
    backend.queue(ScriptedReply::PendingInput); // prompt opened then dismissed
    backend.queue(ScriptedReply::Error); // Enrollment failed dialog
    backend.queue(ScriptedReply::Select(Some(1))); // Cancel
    backend.queue(ScriptedReply::Select(Some(4))); // Quit
    h.run_flow(&backend).expect("timeout flow must finish");
    let calls = backend.calls();
    let error = errors(&calls);
    assert!(
        error.contains("timeout"),
        "failure dialog must surface the terminal timeout code: {error}"
    );
    assert!(
        error.contains("Samsung sign-in timed out"),
        "failure dialog must surface the redacted message: {error}"
    );
    assert!(
        backend
            .last_input()
            .is_some_and(|input| input.was_dismissed()),
        "failed event must dismiss the paste prompt"
    );
    assert!(
        !h.config_dir.join("config.toml").exists(),
        "timeout must write no config"
    );
    let retry_select = calls
        .iter()
        .find(|call| call.kind == "select" && call.title == "Enrollment failed")
        .expect("retry/cancel choice");
    assert_eq!(
        retry_select.options,
        vec!["Retry".to_string(), "Cancel".to_string()]
    );
}

// [AC-5 | SPEC-001 | FR-049 | UR-014 | NFR-012] Cancel-slow ordering: GUI
// closes child stdin, keeps reading stdout for the terminal event, waits the
// bounded exit grace, terminates only a still-running child, then shows the
// terminal cancel message and existing cleanup ran.
#[test]
fn gui_flow_cancel_slow_waits_bounded_grace_then_terminates_and_cleans_up() {
    let h = Harness::new("cancel-slow");
    h.install_fake_seuil(generic_seuil_body());
    // SAFETY: environment serialized by ENV_LOCK.
    unsafe { std::env::set_var("FAKE_ENROLL_MODE", "cancel-slow") };
    h.install_pkexec_recorder();
    // Pre-create the temporary sign-in handler and callback socket so the test
    // proves cleanup_registration_artifacts() actually removes them.
    let auth_socket = h.root.join("run/seuil-auth.sock");
    fs::write(&auth_socket, b"socket-placeholder").expect("precreate auth socket");
    let auth_desktop = h.home.join(".local/share/applications/seuil-auth.desktop");
    fs::create_dir_all(auth_desktop.parent().unwrap()).unwrap();
    fs::write(
        &auth_desktop,
        "[Desktop Entry]\nType=Application\nName=Seuil Auth Callback\nExec=seuil auth-callback %u\n",
    )
    .expect("precreate auth desktop entry");
    assert!(auth_socket.exists() && auth_desktop.exists());

    let start = Instant::now();
    let options = h.flow_options();
    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(0)));
    backend.queue(ScriptedReply::Message);
    backend.queue(ScriptedReply::PendingInput);
    backend.queue(ScriptedReply::Error);
    backend.queue(ScriptedReply::Select(Some(1))); // cancel -> main menu
    backend.queue(ScriptedReply::Select(Some(4))); // quit
    // Drive the flow with a custom cancel-capable backend wrapping Scripted.
    let cancelling = CancelAfterPrompt::new(backend);
    run_with_backend(&cancelling, &options).expect("cancel-slow flow must finish");
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_millis(2500) && elapsed < Duration::from_secs(9),
        "GUI must wait the bounded exit grace before terminating the child, elapsed={elapsed:?}"
    );
    let log = h.log_text();
    let eof_pos = log.find("STDIN_EOF").expect("child must observe stdin EOF");
    let failed_pos = log
        .find("FAILED_EVENT_WRITTEN")
        .expect("child must write the terminal event before sleeping");
    assert!(
        eof_pos < failed_pos,
        "child stdin closes before the terminal failed event: {log}"
    );
    let calls = cancelling.calls();
    let error = errors(&calls);
    assert!(
        error.contains("cancel") && error.contains("Samsung sign-in cancelled"),
        "terminal cancel event must be shown after the grace: {error}"
    );
    let pkexec_log = h.log_text();
    assert!(
        !pkexec_log.contains("PKEXEC="),
        "cancel and cleanup must not use pkexec: {pkexec_log}"
    );
    // Existing cleanup artifacts are removed after the child is terminated.
    assert!(
        !auth_socket.exists(),
        "existing sign-in cleanup must remove {}",
        auth_socket.display()
    );
    assert!(
        !auth_desktop.exists(),
        "existing sign-in handler cleanup must remove {}",
        auth_desktop.display()
    );
}

// [AC-5 | SPEC-001 | FR-049 | FR-050] Cancel by user closes stdin quickly when
// the child exits promptly after its terminal cancel event. Uses a backend
// whose pending input resolves None from a watchdog thread.
#[test]
fn gui_flow_user_cancel_returns_to_main_menu() {
    let h = Harness::new("user-cancel");
    h.install_fake_seuil(generic_seuil_body());
    // SAFETY: environment serialized by ENV_LOCK.
    unsafe { std::env::set_var("FAKE_ENROLL_MODE", "cancel") };
    let options = h.flow_options();
    let backend = CancelAfterPrompt::new(ScriptedBackend::new());
    backend.queue(ScriptedReply::Select(Some(0)));
    backend.queue(ScriptedReply::Message);
    backend.queue(ScriptedReply::PendingInput);
    backend.queue(ScriptedReply::Error);
    backend.queue(ScriptedReply::Select(Some(1)));
    backend.queue(ScriptedReply::Select(Some(4)));
    run_with_backend(&backend, &options).expect("user cancel flow must finish");
    let calls = backend.calls();
    let error = errors(&calls);
    assert!(
        error.contains("cancel"),
        "user cancel must surface the terminal cancel event: {error}"
    );
    let log = h.log_text();
    assert!(
        log.contains("STDIN_EOF"),
        "child stdin must close on user cancel: {log}"
    );
    assert!(
        log.contains("marker=1"),
        "child must carry GUI marker: {log}"
    );
}

// Cancel-capable scripted backend: when a pending input opens, resolve it as
// None (user cancel) from the flow's input-wait thread after the child has
// emitted waiting_callback.
struct CancelAfterPrompt {
    inner: ScriptedBackend,
}

impl CancelAfterPrompt {
    fn new(inner: ScriptedBackend) -> Self {
        Self { inner }
    }
    fn queue(&self, reply: ScriptedReply) {
        self.inner.queue(reply);
    }
    fn calls(&self) -> Vec<gui::dialog::DialogCall> {
        self.inner.calls()
    }
}

impl DialogBackend for CancelAfterPrompt {
    fn message(&self, title: &str, text: &str) -> anyhow::Result<()> {
        self.inner.message(title, text)
    }
    fn error(&self, title: &str, text: &str) -> anyhow::Result<()> {
        self.inner.error(title, text)
    }
    fn text_result(&self, title: &str, text: &str) -> anyhow::Result<()> {
        self.inner.text_result(title, text)
    }
    fn confirm(&self, title: &str, text: &str) -> anyhow::Result<bool> {
        self.inner.confirm(title, text)
    }
    fn select(
        &self,
        title: &str,
        text: &str,
        options: &[String],
        default: Option<usize>,
    ) -> anyhow::Result<Option<usize>> {
        self.inner.select(title, text, options, default)
    }
    fn start_input(
        &self,
        title: &str,
        label: &str,
    ) -> anyhow::Result<std::sync::Arc<dyn gui::dialog::InputDialog>> {
        let handle = self.inner.start_input(title, label)?;
        Ok(std::sync::Arc::new(CancelInput { inner: handle }))
    }
}

struct CancelInput {
    inner: std::sync::Arc<dyn gui::dialog::InputDialog>,
}

impl gui::dialog::InputDialog for CancelInput {
    fn wait(&self) -> anyhow::Result<Option<String>> {
        std::thread::sleep(Duration::from_millis(100));
        self.inner.dismiss();
        Ok(None)
    }
    fn dismiss(&self) {
        self.inner.dismiss();
    }
}

// [AC-5 | SPEC-001 | FR-049 | FR-050] User cancel by closing child stdin is
// exercised with a fake child that waits for EOF: the GUI must show the
// terminal cancel event after the child exits.
#[test]
fn gui_flow_cancel_event_and_empty_device_list_refresh() {
    let h = Harness::new("empty-list");
    h.install_fake_seuil(generic_seuil_body());
    h.write_credentials();
    h.write_devices_file(DEVICES_JSON);
    h.write_apply_success_file("11:22:33:44:55:66", "11:22:33:44:55:77");
    h.write_doctor_files(&doctor_ok_json(), "", 0);
    // SAFETY: environment serialized by ENV_LOCK.
    unsafe { std::env::set_var("FAKE_DEVICES_FIRST_EMPTY", "1") };

    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(0))); // Set up with valid creds -> DeviceList
    backend.queue(ScriptedReply::Message); // pairing guidance
    backend.queue(ScriptedReply::Select(Some(0))); // Refresh
    backend.queue(ScriptedReply::Select(Some(0))); // phone
    backend.queue(ScriptedReply::Select(Some(1))); // buds
    backend.queue(ScriptedReply::TextResult); // apply success
    backend.queue(ScriptedReply::Confirm(false)); // drop-in declined
    backend.queue(ScriptedReply::TextResult); // doctor
    backend.queue(ScriptedReply::Select(Some(1))); // back
    backend.queue(ScriptedReply::Select(Some(4))); // quit
    h.run_flow(&backend)
        .expect("empty list refresh flow must finish");
    let calls = backend.calls();
    let guidance = calls
        .iter()
        .find(|call| call.kind == "message" && call.title == "Pair your devices")
        .expect("pairing guidance message");
    assert!(
        guidance.text.contains("KDE Bluetooth settings") && guidance.text.contains("bluetoothctl"),
        "pairing guidance must name KDE Bluetooth settings and bluetoothctl: {}",
        guidance.text
    );
    let refresh = calls
        .iter()
        .find(|call| call.kind == "select" && call.title == "Pair your devices")
        .expect("refresh choice");
    assert_eq!(
        refresh.options,
        vec!["Refresh".to_string(), "Back".to_string()]
    );
    assert!(
        !h.config_dir.join("config.toml").exists(),
        "empty-list guidance and refresh must not write config"
    );
    let log = h.log_text();
    assert_eq!(
        log.matches("--devices|--json|").count(),
        2,
        "Refresh must list devices again: {log}"
    );
}

// [AC-6 | SPEC-001 | FR-049 | UR-014] Duplicate and unlisted device selections
// are rejected with re-prompt and no config write.
#[test]
fn gui_flow_rejects_duplicate_and_unlisted_device_selections() {
    let h = Harness::new("device-reject");
    h.install_fake_seuil(generic_seuil_body());
    h.write_credentials();
    h.write_devices_file(DEVICES_JSON);
    h.write_apply_success_file("11:22:33:44:55:66", "11:22:33:44:55:77");
    h.write_doctor_files(&doctor_ok_json(), "", 0);

    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(0))); // Set up -> DeviceList
    backend.queue(ScriptedReply::Select(Some(0))); // phone
    backend.queue(ScriptedReply::Select(Some(0))); // buds: same device -> reject
    backend.queue(ScriptedReply::Error); // Invalid selection dialog
    backend.queue(ScriptedReply::Select(Some(99))); // phone: unlisted index -> reject
    backend.queue(ScriptedReply::Select(Some(1))); // buds is asked before index check
    backend.queue(ScriptedReply::Error); // Invalid selection dialog
    backend.queue(ScriptedReply::Select(Some(0))); // phone valid
    backend.queue(ScriptedReply::Select(Some(1))); // buds valid
    backend.queue(ScriptedReply::TextResult); // apply success
    backend.queue(ScriptedReply::Confirm(false));
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Select(Some(1)));
    backend.queue(ScriptedReply::Select(Some(4)));
    h.run_flow(&backend)
        .expect("device rejection flow must finish");
    let calls = backend.calls();
    let error_text = errors(&calls);
    assert!(
        error_text.contains("different devices"),
        "duplicate selection must be rejected: {error_text}"
    );
    assert!(
        error_text.contains("not in the paired device list"),
        "unlisted selection must be rejected: {error_text}"
    );
    assert!(
        !h.config_dir.join("config.toml").exists(),
        "rejected selections must not write config"
    );
    let log = h.log_text();
    assert_eq!(
        log.matches("--apply|--phone|11:22:33:44:55:66|--buds|11:22:33:44:55:77|--json|")
            .count(),
        1,
        "only the valid selection reaches apply: {log}"
    );
}

// [AC-7 | SPEC-001 | FR-049 | UR-014 | NFR-012] Apply failure shows a redacted
// error naming the failed command and leaves previous config/credentials intact.
#[test]
fn gui_flow_apply_error_is_redacted_and_previous_files_stay_intact() {
    let h = Harness::new("apply-error");
    h.install_fake_seuil(generic_seuil_body());
    h.write_credentials();
    h.write_config("11:22:33:44:55:66", "11:22:33:44:55:77");
    h.write_devices_file(DEVICES_JSON);
    let config_before = fs::read(h.config_dir.join("config.toml")).unwrap();
    let cred_before = fs::read(h.config_dir.join("credentials.json")).unwrap();
    // SAFETY: environment serialized by ENV_LOCK.
    unsafe { std::env::set_var("FAKE_APPLY_MODE", "error") };

    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(0)));
    backend.queue(ScriptedReply::Select(Some(0)));
    backend.queue(ScriptedReply::Select(Some(1)));
    backend.queue(ScriptedReply::Error); // Setup failed
    backend.queue(ScriptedReply::Select(Some(2))); // Cancel
    backend.queue(ScriptedReply::Select(Some(4))); // Quit
    h.run_flow(&backend).expect("apply error flow must finish");
    let calls = backend.calls();
    let error = errors(&calls);
    assert!(
        error.contains("systemctl --user restart seuil.service"),
        "error must name the failing command: {error}"
    );
    assert!(
        !error.contains("XSENTRY_account_key_marker"),
        "error must redact secrets: {error}"
    );
    assert!(
        error.contains("[redacted]") || !error.contains("token="),
        "token material must be redacted: {error}"
    );
    let retry = calls
        .iter()
        .find(|call| call.kind == "select" && call.title == "Setup failed")
        .expect("apply failure options");
    assert_eq!(
        retry.options,
        vec![
            "Retry".to_string(),
            "Run doctor".to_string(),
            "Cancel".to_string()
        ]
    );
    assert_eq!(
        fs::read(h.config_dir.join("config.toml")).unwrap(),
        config_before
    );
    assert_eq!(
        fs::read(h.config_dir.join("credentials.json")).unwrap(),
        cred_before
    );
}

// [AC-8 | SPEC-001 | FR-051 | UR-015 | BR-003]
// Doctor blocking failure renders fail/warn/info markers with next actions and
// status blocking failure; doctor exit 2 renders the stderr internal error and
// never reports pass.
#[test]
fn gui_flow_doctor_blocking_failure_and_internal_error_rendering() {
    let h = Harness::new("doctor-render");
    h.install_fake_seuil(generic_seuil_body());
    h.write_doctor_files(&doctor_fail_json(), "", 1);
    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(1))); // Run doctor
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Select(Some(0))); // Run doctor again
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Select(Some(1))); // Back
    backend.queue(ScriptedReply::Select(Some(4))); // Quit
    // Second run uses exit 2 + empty stdout + one redacted stderr line.
    // The fake doctor reads its files on each invocation; switch files between
    // runs is not possible inside one flow, so test exit 1 here and exit 2 in
    // the next test.
    run_with_backend(&backend, &h.flow_options()).expect("doctor blocking flow");
    let calls = backend.calls();
    let renderings: Vec<String> = calls
        .iter()
        .filter(|call| call.kind == "text_result" && call.title == "Doctor result")
        .map(|call| call.text.clone())
        .collect();
    assert_eq!(renderings.len(), 2, "Run doctor again must rerun doctor");
    let text = &renderings[0];
    assert!(
        text.contains("Status: blocking failure"),
        "exit 1 means blocking failure: {text}"
    );
    assert!(text.contains("fail"), "fail marker rendered: {text}");
    assert!(text.contains("warn"), "warn marker rendered: {text}");
    assert!(text.contains("info"), "info marker rendered: {text}");
    assert!(
        text.contains("credentials missing"),
        "fail detail/next action shown: {text}"
    );
    assert!(
        text.contains("run `seuil setup`"),
        "next action shown: {text}"
    );
    assert!(
        !text.contains("Status: pass"),
        "exit 1 must never show pass: {text}"
    );
    let back = calls
        .iter()
        .find(|call| call.kind == "select" && call.title == "Doctor result")
        .expect("doctor result navigation");
    assert_eq!(
        back.options,
        vec!["Run doctor again".to_string(), "Back".to_string()]
    );
}

#[test]
fn gui_flow_doctor_internal_error_never_reports_pass() {
    let h = Harness::new("doctor-internal");
    h.install_fake_seuil(generic_seuil_body());
    h.write_doctor_files(
        "",
        "internal error: bluez subsystem failed to start; ms-app://callback/secret\n",
        2,
    );
    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(1))); // Run doctor
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Select(Some(1))); // Back
    backend.queue(ScriptedReply::Select(Some(4))); // Quit
    h.run_flow(&backend).expect("doctor internal error flow");
    let calls = backend.calls();
    let text = text_result(&calls, "Doctor result");
    assert!(
        text.contains("Status: internal error"),
        "exit 2 is internal error: {text}"
    );
    assert!(
        text.contains("bluez subsystem failed"),
        "stderr internal-error line must name the subsystem: {text}"
    );
    assert!(
        !text.contains("Status: pass"),
        "exit 2 must never report pass: {text}"
    );
    assert!(
        !text.contains("ms-app://"),
        "internal error line must be redacted: {text}"
    );
}

// [AC-7 | SPEC-001 | FR-052 | UR-015 | BR-010] Default BlueZ guidance shows the
// override path, exact privileged commands, and SteamOS allowlist caveat while
// writing nothing under /etc and invoking no sudo or elevation helper.
#[test]
fn gui_flow_bluez_guidance_default_writes_nothing_and_invokes_no_elevation() {
    let h = Harness::new("bluez-default");
    h.install_fake_seuil(generic_seuil_body());
    h.write_doctor_files(&doctor_ok_json(), "", 0);
    h.install_pkexec_recorder();
    let sudo_marker = h.root.join("sudo-called");
    h.write_script(
        &h.bin.join("sudo"),
        &format!("#!/bin/sh\n: > '{}'\nexit 1\n", sudo_marker.display()),
    );

    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(3))); // Optional BlueZ mode
    backend.queue(ScriptedReply::TextResult); // guidance preview
    backend.queue(ScriptedReply::Confirm(false)); // declined
    backend.queue(ScriptedReply::TextResult); // doctor
    backend.queue(ScriptedReply::Select(Some(1))); // Back
    backend.queue(ScriptedReply::Select(Some(4))); // Quit
    h.run_flow(&backend).expect("default BlueZ guidance flow");

    let calls = backend.calls();
    let guidance = text_result(&calls, "BlueZ experimental mode");
    assert!(
        guidance.contains("Optional BlueZ experimental mode"),
        "guidance must describe the optional experimental mode: {guidance}"
    );
    assert!(
        guidance.contains("Exact privileged commands:"),
        "guidance shows exact commands: {guidance}"
    );
    if guidance.contains("No bluetoothd executable was found") {
        assert!(
            guidance.contains("no bluetoothd executable resolved"),
            "no-bluetoothd guidance must explain manual installation: {guidance}"
        );
    } else {
        assert!(
            guidance.contains("/etc/systemd/system/bluetooth.service.d/override.conf")
                || guidance.contains("bluetooth-override.conf"),
            "resolved guidance must show override content/path: {guidance}"
        );
        assert!(
            guidance.contains("SteamOS") && guidance.to_ascii_lowercase().contains("allowlist"),
            "resolved guidance must show the SteamOS /etc allowlist caveat: {guidance}"
        );
    }
    assert!(
        !sudo_marker.exists(),
        "declined/default guidance must run no sudo"
    );
    assert!(
        !h.log_text().contains("PKEXEC="),
        "no pkexec may run: {}",
        h.log_text()
    );
    assert!(
        !calls.iter().any(|call| call.kind == "start_input"),
        "no password-capturing input asks for admin credentials"
    );
    assert!(!h.home.join(".config/systemd/user/seuil.service").exists());
}

// [AC-7 | SPEC-001 | FR-052 | UR-015 | BR-010] Explicit consent runs the
// existing flag-gated path through a terminal host with a mode 0600 result
// file, no GUI password capture, no pkexec, and cleans scratch/result files.
#[test]
fn gui_flow_consent_terminal_host_success_reads_result_file_and_cleans_up() {
    let h = Harness::new("consent-success");
    h.install_fake_seuil(generic_seuil_body());
    h.install_fake_konsole();
    h.install_pkexec_recorder();
    h.write_config("11:22:33:44:55:66", "11:22:33:44:55:77");
    h.write_doctor_files(&doctor_ok_json(), "", 0);
    let success_file = h.root.join("consent-success.json");
    let summary = serde_json::json!({
        "config_path": h.config_dir.join("config.toml").to_string_lossy(),
        "unit_path": h.home.join(".config/systemd/user/seuil.service").to_string_lossy(),
        "service_status": "active",
        "dropin_copy_path": h.config_dir.join("bluetooth-override.conf").to_string_lossy(),
        "guidance_text": "guidance",
        "privileged_command": "sudo install ... /etc/systemd/system/bluetooth.service.d/override.conf"
    });
    fs::write(&success_file, serde_json::to_string(&summary).unwrap()).unwrap();
    // SAFETY: environment serialized by ENV_LOCK.
    unsafe {
        std::env::set_var("FAKE_CONSENT_MODE", "success");
        std::env::set_var("FAKE_CONSENT_SUCCESS_FILE", &success_file);
    }

    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(3))); // Optional BlueZ mode
    backend.queue(ScriptedReply::TextResult); // guidance preview
    backend.queue(ScriptedReply::Confirm(true)); // explicit consent
    backend.queue(ScriptedReply::TextResult); // doctor
    backend.queue(ScriptedReply::Select(Some(1))); // Back
    backend.queue(ScriptedReply::Select(Some(4))); // Quit
    h.run_flow(&backend).expect("consent success flow");

    let log = h.log_text();
    assert!(
        log.contains("--install-bluez-dropin|--json|--result-file|"),
        "consent must use the existing flag path with result file: {log}"
    );
    assert!(log.contains("--phone|11:22:33:44:55:66|--buds|11:22:33:44:55:77|"));
    assert!(
        log.contains("result_pre_mode=600"),
        "the result file must be precreated mode 0600: {log}"
    );
    assert!(
        !log.contains("PKEXEC="),
        "consent must add no pkexec elevation: {log}"
    );
    let calls = backend.calls();
    assert!(
        !calls.iter().any(|call| call.kind == "start_input"),
        "GUI must not capture a password in a dialog"
    );
    assert!(
        errors(&calls).is_empty(),
        "successful consent must show no failure dialog: {}",
        errors(&calls)
    );
    // Scratch and result files are cleaned on exit.
    let mut leftovers = Vec::new();
    let cache_dir = h.home.join(".cache/seuil");
    if let Ok(entries) = fs::read_dir(&cache_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("scratch-") {
                leftovers.push(name);
            }
        }
    }
    assert!(
        leftovers.is_empty(),
        "consent scratch must be cleaned: {leftovers:?}"
    );
    // The terminal host is called argv-only with -e and the executable.
    assert!(
        log.contains("-e|") && log.contains("fake-seuil|"),
        "terminal host argv: {log}"
    );
    // Doctor remains available after consent.
    assert!(text_result(&calls, "Doctor result").contains("Status: pass"));
}

// [AC-7 | SPEC-001 | FR-052 | UR-015 | BR-010] Consent failure record names
// the failed command and states nothing was written under /etc; doctor stays
// available.
#[test]
fn gui_flow_consent_failure_names_failed_command_and_keeps_doctor_available() {
    let h = Harness::new("consent-failure");
    h.install_fake_seuil(generic_seuil_body());
    h.install_fake_konsole();
    h.write_config("11:22:33:44:55:66", "11:22:33:44:55:77");
    h.write_doctor_files(&doctor_ok_json(), "", 0);
    let failure_file = h.root.join("consent-failure.json");
    let record = serde_json::json!({
        "failed_command": "sudo install -Dm644 /home/deck/.config/seuil/bluetooth-override.conf /etc/systemd/system/bluetooth.service.d/override.conf",
        "error": "sudo: a password is required; token=XSENTRY_account_key_marker"
    });
    fs::write(&failure_file, serde_json::to_string(&record).unwrap()).unwrap();
    // SAFETY: environment serialized by ENV_LOCK.
    unsafe {
        std::env::set_var("FAKE_CONSENT_MODE", "failure");
        std::env::set_var("FAKE_CONSENT_FAILURE_FILE", &failure_file);
    }
    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(3)));
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Confirm(true));
    backend.queue(ScriptedReply::Error); // failure dialog
    backend.queue(ScriptedReply::TextResult); // doctor remains available
    backend.queue(ScriptedReply::Select(Some(1)));
    backend.queue(ScriptedReply::Select(Some(4)));
    h.run_flow(&backend).expect("consent failure flow");
    let calls = backend.calls();
    let error = errors(&calls);
    assert!(
        error.contains("BlueZ drop-in failed"),
        "failure must be labeled: {error}"
    );
    assert!(
        error.contains("sudo install -Dm644"),
        "failure must name the failed command: {error}"
    );
    assert!(
        error.contains("nothing was written under /etc"),
        "install failure must state nothing was written under /etc: {error}"
    );
    assert!(
        !error.contains("XSENTRY_account_key_marker"),
        "failure dialog must redact secrets: {error}"
    );
    assert!(
        text_result(&calls, "Doctor result").contains("Status: pass"),
        "doctor must remain available after a drop-in failure"
    );
}

// [AC-7 | SPEC-001 | FR-049 | FR-052 | NFR-012] When the result file is
// missing or empty, the GUI falls back to the child-written mode 0600 sibling
// `<result-file>.stderr`; when both are absent it shows a generic redacted
// error naming the consent apply action.
#[test]
fn gui_flow_consent_falls_back_to_sibling_stderr_then_generic_error() {
    // Sibling fallback path.
    let h = Harness::new("consent-sibling");
    h.install_fake_seuil(generic_seuil_body());
    h.install_fake_konsole();
    h.write_config("11:22:33:44:55:66", "11:22:33:44:55:77");
    h.write_doctor_files(&doctor_ok_json(), "", 0);
    let sibling_file = h.root.join("consent-sibling-source.txt");
    fs::write(
        &sibling_file,
        "BlueZ drop-in consent apply failed: sudo denied; nothing was written under /etc\n",
    )
    .unwrap();
    // SAFETY: environment serialized by ENV_LOCK.
    unsafe {
        std::env::set_var("FAKE_CONSENT_MODE", "sibling");
        std::env::set_var("FAKE_CONSENT_SIBLING_FILE", &sibling_file);
    }
    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(3)));
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Confirm(true));
    backend.queue(ScriptedReply::Error);
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Select(Some(1)));
    backend.queue(ScriptedReply::Select(Some(4)));
    h.run_flow(&backend).expect("sibling fallback flow");
    let calls = backend.calls();
    let error = errors(&calls);
    assert!(
        error.contains("sudo denied"),
        "sibling stderr message must reach the failure dialog: {error}"
    );
    assert!(
        error.contains("--install-bluez-dropin"),
        "sibling fallback must name the consent apply action: {error}"
    );
    // Both result and sibling files are cleaned with scratch.
    let cache_dir = h.home.join(".cache/seuil");
    if let Ok(entries) = fs::read_dir(&cache_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(
                !name.starts_with("scratch-"),
                "scratch must be cleaned after sibling fallback: {name}"
            );
        }
    }

    drop(h);

    // Both result file and sibling absent: generic redacted error.
    let h2 = Harness::new("consent-empty");
    h2.install_fake_seuil(generic_seuil_body());
    h2.install_fake_konsole();
    h2.write_config("11:22:33:44:55:66", "11:22:33:44:55:77");
    h2.write_doctor_files(&doctor_ok_json(), "", 0);
    // SAFETY: environment serialized by ENV_LOCK.
    unsafe { std::env::set_var("FAKE_CONSENT_MODE", "empty") };
    let backend2 = ScriptedBackend::new();
    backend2.queue(ScriptedReply::Select(Some(3)));
    backend2.queue(ScriptedReply::TextResult);
    backend2.queue(ScriptedReply::Confirm(true));
    backend2.queue(ScriptedReply::Error);
    backend2.queue(ScriptedReply::TextResult);
    backend2.queue(ScriptedReply::Select(Some(1)));
    backend2.queue(ScriptedReply::Select(Some(4)));
    h2.run_flow(&backend2).expect("empty result flow");
    let error2 = errors(&backend2.calls());
    assert!(
        error2.contains("--install-bluez-dropin")
            && error2.contains("failed without a result record"),
        "empty record must show a generic redacted error naming the action: {error2}"
    );
    assert!(
        text_result(&backend2.calls(), "Doctor result").contains("Status: pass"),
        "doctor must remain available when both result files are absent"
    );
}

// [AC-7 | SPEC-001 | FR-052 | NFR-012] Consent requires a terminal host; when
// no terminal host exists the GUI refuses with a redacted error and no sudo.
#[test]
fn gui_flow_consent_without_terminal_host_refuses_without_sudo() {
    let h = Harness::new("consent-no-terminal");
    h.install_fake_seuil(generic_seuil_body());
    h.write_config("11:22:33:44:55:66", "11:22:33:44:55:77");
    h.write_doctor_files(&doctor_ok_json(), "", 0);
    let sudo_marker = h.root.join("sudo-called");
    h.write_script(
        &h.bin.join("sudo"),
        &format!("#!/bin/sh\n: > '{}'\nexit 1\n", sudo_marker.display()),
    );
    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(3)));
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Confirm(true));
    backend.queue(ScriptedReply::Error);
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Select(Some(1)));
    backend.queue(ScriptedReply::Select(Some(4)));
    h.run_flow(&backend).expect("no terminal host flow");
    let error = errors(&backend.calls());
    assert!(
        error.contains("No terminal host") && error.contains("nothing was written under /etc"),
        "missing terminal host must be explained: {error}"
    );
    assert!(
        !sudo_marker.exists(),
        "no sudo may run without a terminal host"
    );
    assert!(
        !h.config_dir.join("bluetooth-override.conf").exists(),
        "no drop-in copy may be written by the GUI consent path"
    );
}

// [AC-10 | SPEC-001 | NFR-012 | BR-010] Hostile device name and error text stay
// argument data; shell metacharacters cannot inject commands or options.
#[test]
fn gui_flow_hostile_device_name_is_argument_data_not_shell_code() {
    let h = Harness::new("hostile-name");
    h.install_fake_seuil(generic_seuil_body());
    h.write_credentials();
    let marker = h.root.join("pwned");
    let hostile = format!(
        "Galaxy; touch {} # $(touch {}) `touch {}`",
        marker.display(),
        marker.display(),
        marker.display()
    );
    let devices = serde_json::json!({
        "adapter": "hci0",
        "devices": [
            {"address": "11:22:33:44:55:66", "name": hostile, "role": "phone"},
            {"address": "11:22:33:44:55:77", "name": "Buds; $(id)", "role": "buds"}
        ]
    })
    .to_string();
    h.write_devices_file(&devices);
    h.write_apply_success_file("11:22:33:44:55:66", "11:22:33:44:55:77");
    h.write_doctor_files(&doctor_ok_json(), "", 0);

    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(0)));
    backend.queue(ScriptedReply::Select(Some(0)));
    backend.queue(ScriptedReply::Select(Some(1)));
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Confirm(false));
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Select(Some(1)));
    backend.queue(ScriptedReply::Select(Some(4)));
    h.run_flow(&backend).expect("hostile name flow");
    assert!(
        !marker.exists(),
        "shell metacharacters in a device name must not execute"
    );
    let calls = backend.calls();
    let phone = calls
        .iter()
        .find(|call| call.kind == "select" && call.title == "Select phone")
        .expect("phone selection");
    assert!(
        phone.options.iter().any(|option| option.contains(&hostile)),
        "hostile device name must be passed as literal option data: {:?}",
        phone.options
    );
}

// [AC-10 | SPEC-001 | FR-053 | NFR-012] Decky Loader is absent from the flow
// and no elevation mechanism beyond the existing consent path is used.
#[test]
fn gui_flow_decky_absent_and_no_extra_elevation_mechanism() {
    let h = Harness::new("no-plugin-absent");
    h.install_fake_seuil(generic_seuil_body());
    h.install_pkexec_recorder();
    h.write_devices_file(DEVICES_JSON);
    h.write_apply_success_file("11:22:33:44:55:66", "11:22:33:44:55:77");
    h.write_doctor_files(&doctor_ok_json(), "", 0);
    h.write_credentials();
    let backend = ScriptedBackend::new();
    backend.queue(ScriptedReply::Select(Some(0)));
    backend.queue(ScriptedReply::Select(Some(0)));
    backend.queue(ScriptedReply::Select(Some(1)));
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Confirm(false));
    backend.queue(ScriptedReply::TextResult);
    backend.queue(ScriptedReply::Select(Some(1)));
    backend.queue(ScriptedReply::Select(Some(4)));
    h.run_flow(&backend).expect("decky-absent flow");
    let calls = backend.calls();
    assert_no_decky_calls(&calls, "decky-absent flow");
    assert!(
        !h.log_text().contains("PKEXEC="),
        "no pkexec may be used: {}",
        h.log_text()
    );
    assert!(
        !h.log_text().contains("--install-bluez-dropin"),
        "declined drop-in must not invoke sudo/drop-in path"
    );
    // The repeat launcher is under HOME and distinct from the bootstrap asset.
    let launcher = h.launcher_path();
    assert!(launcher.is_file());
    assert_no_decky_launcher(&launcher);
    assert_eq!(
        launcher.file_name().and_then(|name| name.to_str()),
        Some("seuil-setup.desktop")
    );
}

// [AC-10 | SPEC-001 | NFR-012 | BR-010] Hostile device names and error text
// reach the real kdialog and zenity backends as exact argument-vector entries
// with no shell parsing, no option injection, mode 0600 temp files cleaned, and
// no side effects.
#[test]
fn dialog_backends_pass_hostile_text_as_exact_argv_without_side_effects() {
    let h = Harness::new("backend-argv");
    let marker = h.root.join("pwned");
    let hostile_text = format!(
        "--title; touch {}; $(touch {}) `touch {}` $HOME %s 'quoted' \"double\"",
        marker.display(),
        marker.display(),
        marker.display()
    );
    let hostile_title = format!(
        "Title $(touch {}) `touch {}`",
        marker.display(),
        marker.display()
    );
    let backend_script = "#!/bin/bash\n\
         log=\"${FAKE_LOG:-/dev/null}\"\n\
         {\n\
           printf 'ARGV\\n'\n\
           for a in \"$@\"; do printf 'ARG=%s\\n' \"$a\"; done\n\
         } >> \"$log\"\n\
         prev=\"\"\n\
         for a in \"$@\"; do\n\
           if [ \"$prev\" = \"--textbox\" ] || [ \"$prev\" = \"--filename\" ]; then\n\
             printf 'FILE_MODE=%s\\n' \"$(/usr/bin/stat -c %a \"$a\" 2>/dev/null)\" >> \"$log\"\n\
             printf 'FILE_CONTENT=%s\\n' \"$(/usr/bin/cat \"$a\" 2>/dev/null)\" >> \"$log\"\n\
           fi\n\
           prev=\"$a\"\n\
         done\n\
         printf '1\\n'\n\
         exit 0\n";
    h.write_script(&h.bin.join("kdialog"), backend_script);
    h.write_script(&h.bin.join("zenity"), backend_script);

    let kdialog = gui::dialog::KdialogBackend;
    let zenity = gui::dialog::ZenityBackend;

    // kdialog message: exact argv, hostile text stays one argument.
    fs::write(&h.log, "").unwrap();
    kdialog.message(&hostile_title, &hostile_text).unwrap();
    let log = fs::read_to_string(&h.log).unwrap();
    assert_eq!(
        log,
        format!("ARGV\nARG=--title\nARG={hostile_title}\nARG=--msgbox\nARG={hostile_text}\n"),
        "kdialog message argv must be exact"
    );

    // kdialog error: exact argv.
    fs::write(&h.log, "").unwrap();
    kdialog.error(&hostile_title, &hostile_text).unwrap();
    let log = fs::read_to_string(&h.log).unwrap();
    assert_eq!(
        log,
        format!("ARGV\nARG=--title\nARG={hostile_title}\nARG=--error\nARG={hostile_text}\n"),
        "kdialog error argv must be exact"
    );

    // kdialog text_result: hostile text goes through a mode 0600 temp file
    // under the cache, and the file is removed after the dialog closes.
    fs::write(&h.log, "").unwrap();
    kdialog.text_result(&hostile_title, &hostile_text).unwrap();
    let log = fs::read_to_string(&h.log).unwrap();
    assert!(
        log.contains("ARG=--textbox\n"),
        "text_result uses --textbox: {log}"
    );
    assert!(
        log.contains("FILE_MODE=600\n"),
        "dialog text file must be mode 0600: {log}"
    );
    assert!(
        log.contains(&format!("FILE_CONTENT={hostile_text}\n")),
        "dialog text file must carry the hostile text unchanged: {log}"
    );
    let dialog_cache = h.home.join(".cache/seuil");
    if let Ok(entries) = fs::read_dir(&dialog_cache) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(
                !name.starts_with("dialog-"),
                "dialog temp file must be cleaned: {name}"
            );
        }
    }

    // kdialog select: a hostile option that looks like a flag stays a value.
    fs::write(&h.log, "").unwrap();
    let selected = kdialog
        .select(
            "Select",
            &hostile_text,
            &[hostile_text.clone(), "--help".to_string()],
            Some(1),
        )
        .unwrap();
    assert_eq!(selected, Some(1), "fake kdialog selects index 1");
    let log = fs::read_to_string(&h.log).unwrap();
    for expected in [
        "ARG=1\n",
        "ARG=--help\n",
        "ARG=0\n",
        &format!("ARG={hostile_text}\n"),
    ] {
        assert!(
            log.contains(expected),
            "kdialog select must pass each option as one argv entry ({expected}): {log}"
        );
    }

    // kdialog confirm.
    fs::write(&h.log, "").unwrap();
    assert!(kdialog.confirm(&hostile_title, &hostile_text).unwrap());
    let log = fs::read_to_string(&h.log).unwrap();
    assert_eq!(
        log,
        format!("ARGV\nARG=--title\nARG={hostile_title}\nARG=--yesno\nARG={hostile_text}\n"),
        "kdialog confirm argv must be exact"
    );

    // zenity message.
    fs::write(&h.log, "").unwrap();
    zenity.message(&hostile_title, &hostile_text).unwrap();
    let log = fs::read_to_string(&h.log).unwrap();
    assert_eq!(
        log,
        format!(
            "ARGV\nARG=--info\nARG=--title\nARG={hostile_title}\nARG=--text\nARG={hostile_text}\nARG=--no-markup\n"
        ),
        "zenity message argv must be exact"
    );

    // zenity error.
    fs::write(&h.log, "").unwrap();
    zenity.error(&hostile_title, &hostile_text).unwrap();
    let log = fs::read_to_string(&h.log).unwrap();
    assert_eq!(
        log,
        format!(
            "ARGV\nARG=--error\nARG=--title\nARG={hostile_title}\nARG=--text\nARG={hostile_text}\nARG=--no-markup\n"
        ),
        "zenity error argv must be exact"
    );

    // zenity text_result: mode 0600 temp file, cleaned after the call.
    fs::write(&h.log, "").unwrap();
    zenity.text_result(&hostile_title, &hostile_text).unwrap();
    let log = fs::read_to_string(&h.log).unwrap();
    assert!(
        log.contains("ARG=--filename\n"),
        "zenity text_result uses --filename: {log}"
    );
    assert!(
        log.contains("FILE_MODE=600\n"),
        "zenity text file must be mode 0600: {log}"
    );
    assert!(log.contains(&format!("FILE_CONTENT={hostile_text}\n")));
    if let Ok(entries) = fs::read_dir(&dialog_cache) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(
                !name.starts_with("dialog-"),
                "zenity temp file must be cleaned: {name}"
            );
        }
    }

    // zenity select: hostile options stay one argument each.
    fs::write(&h.log, "").unwrap();
    let selected = zenity
        .select(
            "Select",
            &hostile_text,
            &[hostile_text.clone(), "--help".to_string()],
            Some(1),
        )
        .unwrap();
    assert_eq!(selected, Some(1), "fake zenity selection maps to index 1");
    let log = fs::read_to_string(&h.log).unwrap();
    assert!(
        log.contains(&format!("ARG=0. {hostile_text}\n")),
        "zenity option 0 must be one argv: {log}"
    );
    assert!(
        log.contains("ARG=1. --help\n"),
        "zenity option 1 must be one argv: {log}"
    );
    assert!(log.contains("ARG=TRUE\n") && log.contains("ARG=FALSE\n"));

    // No shell metacharacter side effect from any backend call.
    assert!(
        !marker.exists(),
        "hostile dialog text must not execute shell commands"
    );
}

/// Dialog backend that fails on the first `message` call (the browser_started
/// explanation) and delegates all later dialogs to the scripted backend.
struct FailingMessageBackend {
    inner: ScriptedBackend,
    failed: std::sync::atomic::AtomicBool,
}

impl FailingMessageBackend {
    fn new(inner: ScriptedBackend) -> Self {
        Self {
            inner,
            failed: std::sync::atomic::AtomicBool::new(false),
        }
    }
    fn queue(&self, reply: ScriptedReply) {
        self.inner.queue(reply);
    }
    fn calls(&self) -> Vec<gui::dialog::DialogCall> {
        self.inner.calls()
    }
}

impl DialogBackend for FailingMessageBackend {
    fn message(&self, title: &str, text: &str) -> anyhow::Result<()> {
        if !self.failed.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return Err(anyhow::anyhow!(
                "dialog backend failed: token=XSENTRY_account_key_marker ms-app://s-1-15-2-dialog/cb?code=SECRET_CALLBACK"
            ));
        }
        self.inner.message(title, text)
    }
    fn error(&self, title: &str, text: &str) -> anyhow::Result<()> {
        self.inner.error(title, text)
    }
    fn text_result(&self, title: &str, text: &str) -> anyhow::Result<()> {
        self.inner.text_result(title, text)
    }
    fn confirm(&self, title: &str, text: &str) -> anyhow::Result<bool> {
        self.inner.confirm(title, text)
    }
    fn select(
        &self,
        title: &str,
        text: &str,
        options: &[String],
        default: Option<usize>,
    ) -> anyhow::Result<Option<usize>> {
        self.inner.select(title, text, options, default)
    }
    fn start_input(
        &self,
        title: &str,
        label: &str,
    ) -> anyhow::Result<std::sync::Arc<dyn gui::dialog::InputDialog>> {
        self.inner.start_input(title, label)
    }
}

// [AC-5 | SPEC-001 | FR-049 | UR-014 | NFR-012]
// A dialog backend error on the browser_started message while the enrollment
// child is live must redact the error, wait the bounded grace, kill/reap/join
// the child, remove callback socket and desktop artifacts, and return without
// hanging.
#[test]
fn gui_flow_enrollment_dialog_message_error_cleans_up_live_child_and_artifacts() {
    let h = Harness::new("dialog-message-error");
    h.install_fake_seuil(generic_seuil_body());
    // SAFETY: environment serialized by ENV_LOCK.
    unsafe { std::env::set_var("FAKE_ENROLL_MODE", "browser-only-linger") };
    h.install_pkexec_recorder();
    let auth_socket = h.root.join("run/seuil-auth.sock");
    fs::write(&auth_socket, b"socket-placeholder").expect("precreate auth socket");
    let auth_desktop = h.home.join(".local/share/applications/seuil-auth.desktop");
    fs::create_dir_all(auth_desktop.parent().unwrap()).unwrap();
    fs::write(
        &auth_desktop,
        "[Desktop Entry]\nType=Application\nName=Seuil Auth Callback\nExec=seuil auth-callback %u\n",
    )
    .expect("precreate auth desktop entry");
    assert!(auth_socket.exists() && auth_desktop.exists());

    let backend = FailingMessageBackend::new(ScriptedBackend::new());
    backend.queue(ScriptedReply::Select(Some(0))); // Set up Seuil -> enrollment
    backend.queue(ScriptedReply::Error); // Enrollment failed dialog
    backend.queue(ScriptedReply::Select(Some(1))); // Cancel -> main menu
    backend.queue(ScriptedReply::Select(Some(4))); // Quit

    let start = Instant::now();
    run_with_backend(&backend, &h.flow_options())
        .expect("dialog message error flow must finish without hanging");
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_millis(2500) && elapsed < Duration::from_secs(9),
        "flow must wait the bounded exit grace before terminating the live child, elapsed={elapsed:?}"
    );

    let calls = backend.calls();
    let error = errors(&calls);
    assert!(
        error.contains("could not show the browser sign-in explanation"),
        "failure must report the dialog backend error: {error}"
    );
    assert!(
        !error.contains("XSENTRY_account_key_marker")
            && !error.contains("ms-app://")
            && !error.contains("SECRET_CALLBACK"),
        "dialog failure must be redacted: {error}"
    );
    assert!(
        error.contains("[redacted]") || error.contains("[redacted-url]"),
        "redaction marker must appear in the reported failure: {error}"
    );
    assert!(
        !calls.iter().any(|call| call.kind == "start_input"),
        "no paste prompt may open after browser_started message failure: {calls:?}"
    );
    let log = h.log_text();
    let pid: u32 = log
        .lines()
        .find_map(|line| line.strip_prefix("PID="))
        .expect("fake child must record its PID")
        .parse()
        .expect("PID is numeric");
    assert!(
        !Path::new(&format!("/proc/{pid}")).exists(),
        "enrollment child {pid} must be killed, reaped, and joined"
    );
    assert!(
        !auth_socket.exists(),
        "callback socket must be removed after the failed enrollment"
    );
    assert!(
        !auth_desktop.exists(),
        "seuil-auth.desktop must be removed after the failed enrollment"
    );
    assert!(
        !h.log_text().contains("PKEXEC="),
        "cleanup must not use pkexec: {}",
        h.log_text()
    );
}
