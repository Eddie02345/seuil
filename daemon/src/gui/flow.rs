//! GUI state machine and child-process orchestration. [FR-047|FR-049|FR-051|FR-052|NFR-012|NFR-013]
//!
//! Every state is rendered through the dialog backend seam so scripted tests
//! drive the transitions without a display. Child `seuil` processes receive
//! argument vectors, the GUI child session marker, and a `TMPDIR` under the
//! resolved cache.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;

use super::dialog::{DialogBackend, InputDialog};
use super::{GUI_CHILD_MARKER, launcher};
use crate::{auth, cache, config, setup};

/// Bounded wait for a cancelled enrollment child to finish its cleanup.
const EXIT_GRACE: Duration = Duration::from_secs(3);

/// GUI state names from the specification's state diagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuiState {
    SessionGate,
    BackendSelect,
    LauncherEnsure,
    MainMenu,
    Enrollment,
    WaitingCallback,
    EnrollmentFailed,
    DeviceList,
    PairingGuidance,
    DeviceSelect,
    Apply,
    ApplyFailed,
    BlueZGuidance,
    DropInExistingPath,
    Doctor,
    DoctorResult,
    Refused,
}

/// Executable and adapter used for GUI-driven child processes.
pub struct FlowOptions {
    pub executable: PathBuf,
    pub adapter: String,
}

impl FlowOptions {
    /// Builds the production options from the running executable and adapter.
    pub fn from_environment(adapter: &str) -> Result<Self> {
        let executable = std::env::current_exe().context("locate the running seuil executable")?;
        Ok(Self {
            executable,
            adapter: if adapter.is_empty() {
                "hci0".into()
            } else {
                adapter.into()
            },
        })
    }
}

struct ScratchGuard(PathBuf);

impl Drop for ScratchGuard {
    fn drop(&mut self) {
        cache::cleanup_scratch(&self.0);
    }
}

#[derive(Clone, Deserialize)]
struct DeviceEntry {
    address: String,
    name: String,
    role: String,
}

#[derive(Deserialize)]
struct DevicesResponse {
    devices: Vec<DeviceEntry>,
}

#[derive(Deserialize)]
struct ApplyResult {
    config_path: String,
    unit_path: String,
    service_status: String,
    dropin_copy_path: String,
    guidance_text: String,
    privileged_command: String,
}

#[derive(Deserialize)]
struct DoctorCheck {
    #[allow(dead_code)]
    blocking: bool,
    name: String,
    status: String,
    detail: String,
}

enum AttemptOutcome {
    Enrolled,
    Failed { code: String, message: String },
}

enum FlowMessage {
    Event(Value),
    StreamError(String),
    Eof,
    Paste(std::result::Result<Option<String>, String>),
}

/// Runs the complete GUI flow including session gate and backend selection.
pub fn run(adapter: &str) -> Result<()> {
    let mut state = GuiState::SessionGate;
    tracing::debug!(?state, "gui state");
    if let Err(error) = super::ensure_graphical_session() {
        state = GuiState::Refused;
        tracing::debug!(?state, "gui refused outside a graphical session");
        return Err(error);
    }
    state = GuiState::BackendSelect;
    tracing::debug!(?state, "gui state");
    let backend = match super::dialog::select_backend() {
        Ok(backend) => backend,
        Err(error) => {
            state = GuiState::Refused;
            tracing::debug!(?state, "gui refused without a dialog backend");
            return Err(error);
        }
    };
    let options = FlowOptions::from_environment(adapter)?;
    let scratch = ScratchGuard(cache::create_scratch_dir()?);
    let mut flow = Flow {
        backend: backend.as_ref(),
        options: &options,
        tmpdir: &scratch.0,
        state: GuiState::LauncherEnsure,
        reauth: false,
        devices: Vec::new(),
        last_selection: None,
        enrollment_failure: None,
        apply_failure: None,
    };
    flow.run()
}

/// Runs the GUI flow with an injected dialog backend and no display check.
/// [NFR-013]
#[allow(dead_code)] // Used by the scripted GUI tests.
pub fn run_with_backend(backend: &dyn DialogBackend, options: &FlowOptions) -> Result<()> {
    let scratch = ScratchGuard(cache::create_scratch_dir()?);
    let mut flow = Flow {
        backend,
        options,
        tmpdir: &scratch.0,
        state: GuiState::LauncherEnsure,
        reauth: false,
        devices: Vec::new(),
        last_selection: None,
        enrollment_failure: None,
        apply_failure: None,
    };
    flow.run()
}

struct Flow<'a> {
    backend: &'a dyn DialogBackend,
    options: &'a FlowOptions,
    tmpdir: &'a Path,
    state: GuiState,
    reauth: bool,
    devices: Vec<DeviceEntry>,
    last_selection: Option<(String, String)>,
    enrollment_failure: Option<(String, String)>,
    apply_failure: Option<String>,
}

impl Flow<'_> {
    fn transition(&mut self, next: GuiState) {
        self.state = next;
        tracing::debug!(state = ?self.state, "gui state");
    }

    fn run(&mut self) -> Result<()> {
        loop {
            match self.state {
                GuiState::LauncherEnsure => {
                    launcher::ensure_repeat_launcher()?;
                    self.transition(GuiState::MainMenu);
                }
                GuiState::MainMenu => {
                    if !self.main_menu()? {
                        return Ok(());
                    }
                }
                GuiState::Enrollment | GuiState::WaitingCallback => {
                    match self.run_enrollment_attempt()? {
                        AttemptOutcome::Enrolled => {
                            self.reauth = false;
                            self.transition(GuiState::DeviceList);
                        }
                        AttemptOutcome::Failed { code, message } => {
                            self.enrollment_failure = Some((code, message));
                            self.transition(GuiState::EnrollmentFailed);
                        }
                    }
                }
                GuiState::EnrollmentFailed => {
                    let (code, message) = self.enrollment_failure.clone().unwrap_or_else(|| {
                        ("error".into(), "Samsung account enrollment failed".into())
                    });
                    self.backend.error(
                        "Enrollment failed",
                        &format!("Enrollment failed ({code}): {message}"),
                    )?;
                    let choice = self.backend.select(
                        "Enrollment failed",
                        "Retry Samsung account enrollment or cancel?",
                        &["Retry".into(), "Cancel".into()],
                        Some(0),
                    )?;
                    if choice == Some(0) {
                        self.transition(GuiState::Enrollment);
                    } else {
                        self.transition(GuiState::MainMenu);
                    }
                }
                GuiState::DeviceList => self.device_list()?,
                GuiState::PairingGuidance => self.pairing_guidance()?,
                GuiState::DeviceSelect => self.device_select()?,
                GuiState::Apply => self.apply()?,
                GuiState::ApplyFailed => {
                    let message = self
                        .apply_failure
                        .clone()
                        .unwrap_or_else(|| "Setup apply failed".into());
                    self.backend.error("Setup failed", &message)?;
                    let choice = self.backend.select(
                        "Setup failed",
                        "Retry apply, run doctor, or cancel?",
                        &["Retry".into(), "Run doctor".into(), "Cancel".into()],
                        Some(0),
                    )?;
                    match choice {
                        Some(0) => self.transition(GuiState::Apply),
                        Some(1) => self.transition(GuiState::Doctor),
                        _ => self.transition(GuiState::MainMenu),
                    }
                }
                GuiState::BlueZGuidance => {
                    let consent = self.backend.confirm(
                        "Install BlueZ drop-in?",
                        "Install the optional BlueZ experimental drop-in at \
                         /etc/systemd/system/bluetooth.service.d/override.conf? sudo will ask for \
                         your admin password in a terminal and restart Bluetooth. Nothing is \
                         written under /etc without your consent.",
                    )?;
                    if consent {
                        self.transition(GuiState::DropInExistingPath);
                    } else {
                        self.transition(GuiState::Doctor);
                    }
                }
                GuiState::DropInExistingPath => {
                    self.drop_in_existing_path()?;
                    self.transition(GuiState::Doctor);
                }
                GuiState::Doctor => self.doctor()?,
                GuiState::DoctorResult => {
                    let choice = self.backend.select(
                        "Doctor result",
                        "Run doctor again or go back?",
                        &["Run doctor again".into(), "Back".into()],
                        Some(0),
                    )?;
                    if choice == Some(0) {
                        self.transition(GuiState::Doctor);
                    } else {
                        self.transition(GuiState::MainMenu);
                    }
                }
                GuiState::SessionGate | GuiState::BackendSelect | GuiState::Refused => {
                    anyhow::bail!("Seuil Setup refused to run")
                }
            }
        }
    }

    fn main_menu(&mut self) -> Result<bool> {
        let choice = self.backend.select(
            "Seuil Setup",
            "Choose an action:",
            &[
                "Set up Seuil".into(),
                "Run doctor".into(),
                "Re-authorize".into(),
                "Optional BlueZ mode".into(),
                "Quit".into(),
            ],
            Some(0),
        )?;
        match choice {
            None | Some(4) => Ok(false),
            Some(0) => {
                if credentials_valid() {
                    self.transition(GuiState::DeviceList);
                } else {
                    self.reauth = false;
                    self.transition(GuiState::Enrollment);
                }
                Ok(true)
            }
            Some(1) => {
                self.transition(GuiState::Doctor);
                Ok(true)
            }
            Some(2) => {
                self.reauth = true;
                self.transition(GuiState::Enrollment);
                Ok(true)
            }
            Some(3) => {
                let (guidance, command) = setup::bluez_guidance_preview();
                self.backend.text_result(
                    "BlueZ experimental mode",
                    &bluez_guidance_view(&guidance, &command),
                )?;
                self.transition(GuiState::BlueZGuidance);
                Ok(true)
            }
            Some(_) => Ok(true),
        }
    }

    fn device_list(&mut self) -> Result<()> {
        let mut args = vec!["setup".to_string(), "--devices".into(), "--json".into()];
        args.extend(adapter_args(&self.options.adapter));
        match run_child_json(self.options, &args, self.tmpdir) {
            Ok(output) if output.status.success() => {
                let parsed: std::result::Result<DevicesResponse, _> =
                    serde_json::from_slice(&output.stdout);
                match parsed {
                    Ok(response) if response.devices.is_empty() => {
                        self.devices.clear();
                        self.transition(GuiState::PairingGuidance);
                        Ok(())
                    }
                    Ok(response) => {
                        self.devices = response.devices;
                        self.transition(GuiState::DeviceSelect);
                        Ok(())
                    }
                    Err(error) => self.device_list_error(format!(
                        "Could not read the paired device list: {error}"
                    )),
                }
            }
            Ok(output) => {
                let message = child_error_message(&output, "listing paired devices");
                self.device_list_error(message)
            }
            Err(error) => self.device_list_error(format!(
                "Could not start the paired device listing: {error}"
            )),
        }
    }

    fn device_list_error(&mut self, message: String) -> Result<()> {
        let message = setup::redact_sensitive_text(&message);
        self.backend.error("Device list failed", &message)?;
        let choice = self.backend.select(
            "Device list failed",
            "Retry listing paired devices or go back?",
            &["Retry".into(), "Back".into()],
            Some(0),
        )?;
        if choice == Some(0) {
            self.transition(GuiState::DeviceList);
        } else {
            self.transition(GuiState::MainMenu);
        }
        Ok(())
    }

    fn pairing_guidance(&mut self) -> Result<()> {
        let guidance = "No paired Bluetooth devices were found. Pair your phone and the Buds in \
                        the KDE Bluetooth settings or with `bluetoothctl`, then choose Refresh.";
        self.backend.message("Pair your devices", guidance)?;
        let choice = self.backend.select(
            "Pair your devices",
            guidance,
            &["Refresh".into(), "Back".into()],
            Some(0),
        )?;
        if choice == Some(0) {
            self.transition(GuiState::DeviceList);
        } else {
            self.transition(GuiState::MainMenu);
        }
        Ok(())
    }

    fn device_select(&mut self) -> Result<()> {
        let devices = self.devices.clone();
        let labels: Vec<String> = devices
            .iter()
            .map(|device| {
                format!(
                    "{}  {}  {}",
                    display_text(&device.role),
                    display_text(&device.address),
                    display_text(&device.name)
                )
            })
            .collect();
        let phone_default = devices
            .iter()
            .position(|device| device.role.eq_ignore_ascii_case("phone"));
        let buds_default = devices
            .iter()
            .position(|device| device.role.eq_ignore_ascii_case("buds"));
        let addresses: Vec<String> = devices
            .iter()
            .map(|device| device.address.clone())
            .collect();

        loop {
            let phone_index = self.backend.select(
                "Select phone",
                "Choose the device that is your Samsung phone:",
                &labels,
                phone_default,
            )?;
            let Some(phone_index) = phone_index else {
                self.transition(GuiState::MainMenu);
                return Ok(());
            };
            let buds_index = self.backend.select(
                "Select Buds",
                "Choose the device that is your Galaxy Buds:",
                &labels,
                buds_default,
            )?;
            let Some(buds_index) = buds_index else {
                self.transition(GuiState::MainMenu);
                return Ok(());
            };
            let Some(phone) = devices.get(phone_index) else {
                self.backend.error(
                    "Invalid selection",
                    "The selected phone address is not in the paired device list.",
                )?;
                continue;
            };
            let Some(buds) = devices.get(buds_index) else {
                self.backend.error(
                    "Invalid selection",
                    "The selected Buds address is not in the paired device list.",
                )?;
                continue;
            };
            match setup::validate_selection(&phone.address, &buds.address, &addresses) {
                Ok((phone, buds)) => {
                    self.last_selection = Some((phone, buds));
                    self.transition(GuiState::Apply);
                    return Ok(());
                }
                Err(error) => {
                    self.backend.error(
                        "Invalid selection",
                        &setup::redact_sensitive_text(&format!("{error:#}")),
                    )?;
                }
            }
        }
    }

    fn apply(&mut self) -> Result<()> {
        let Some((phone, buds)) = self.last_selection.clone() else {
            self.apply_failure = Some("No phone and Buds selection is available".into());
            self.transition(GuiState::ApplyFailed);
            return Ok(());
        };
        let mut args = vec![
            "setup".to_string(),
            "--apply".into(),
            "--phone".into(),
            phone,
            "--buds".into(),
            buds,
            "--json".into(),
        ];
        args.extend(adapter_args(&self.options.adapter));
        match run_child_json(self.options, &args, self.tmpdir) {
            Ok(output) if output.status.success() => {
                match serde_json::from_slice::<ApplyResult>(&output.stdout) {
                    Ok(result) => {
                        let summary = apply_summary(&result);
                        self.backend.text_result("Setup complete", &summary)?;
                        self.transition(GuiState::BlueZGuidance);
                    }
                    Err(error) => {
                        self.apply_failure =
                            Some(format!("Setup apply returned an invalid result: {error}"));
                        self.transition(GuiState::ApplyFailed);
                    }
                }
            }
            Ok(output) => {
                self.apply_failure = Some(child_error_message(&output, "apply"));
                self.transition(GuiState::ApplyFailed);
            }
            Err(error) => {
                self.apply_failure = Some(format!("Could not start setup apply: {error}"));
                self.transition(GuiState::ApplyFailed);
            }
        }
        Ok(())
    }

    fn drop_in_existing_path(&mut self) -> Result<()> {
        let selection = self.last_selection.clone().or_else(|| {
            let file = config::load();
            match (file.phone_mac, file.buds_mac) {
                (Some(phone), Some(buds)) if !phone.is_empty() && !buds.is_empty() => {
                    Some((phone, buds))
                }
                _ => None,
            }
        });
        let Some((phone, buds)) = selection else {
            self.backend.error(
                "BlueZ drop-in",
                "No configured phone and Buds addresses; run Set up Seuil first. Nothing was \
                 written under /etc.",
            )?;
            return Ok(());
        };
        self.run_consent_apply(&phone, &buds)
    }

    fn run_consent_apply(&self, phone: &str, buds: &str) -> Result<()> {
        let scratch = match cache::create_scratch_dir() {
            Ok(path) => ScratchGuard(path),
            Err(error) => {
                self.backend.error(
                    "BlueZ drop-in failed",
                    &format!(
                        "Could not prepare the consent result path: {error}; nothing was written \
                         under /etc"
                    ),
                )?;
                return Ok(());
            }
        };
        let result_file = scratch.0.join("apply-result.json");
        let sibling = sibling_stderr_path(&result_file);
        if let Err(error) = precreate_private_file(&result_file) {
            self.backend.error(
                "BlueZ drop-in failed",
                &format!(
                    "Could not prepare the consent result file: {error}; nothing was written \
                     under /etc"
                ),
            )?;
            return Ok(());
        }
        let mut args = vec![
            "setup".to_string(),
            "--apply".into(),
            "--phone".into(),
            phone.into(),
            "--buds".into(),
            buds.into(),
        ];
        args.extend(adapter_args(&self.options.adapter));
        args.extend([
            "--install-bluez-dropin".into(),
            "--json".into(),
            "--result-file".into(),
            result_file.to_string_lossy().into_owned(),
        ]);
        let Some(terminal) = terminal_host() else {
            self.backend.error(
                "BlueZ drop-in failed",
                "No terminal host (konsole, xterm, or x-terminal-emulator) is available for the \
                 sudo prompt; nothing was written under /etc",
            )?;
            return Ok(());
        };
        let status = Command::new(&terminal)
            .arg("-e")
            .arg(&self.options.executable)
            .args(&args)
            .env(GUI_CHILD_MARKER, "1")
            .env("TMPDIR", &scratch.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let status = match status {
            Ok(status) => status,
            Err(error) => {
                self.backend.error(
                    "BlueZ drop-in failed",
                    &format!(
                        "Could not start the consent apply in {terminal}: {error}; nothing was \
                         written under /etc"
                    ),
                )?;
                return Ok(());
            }
        };

        let result_text = std::fs::read_to_string(&result_file).unwrap_or_default();
        let trimmed = result_text.trim();
        if !trimmed.is_empty() {
            match serde_json::from_str::<Value>(trimmed) {
                Ok(value)
                    if value.get("failed_command").is_some() || value.get("error").is_some() =>
                {
                    let failed_command = value
                        .get("failed_command")
                        .and_then(Value::as_str)
                        .unwrap_or("consent apply");
                    let error = value
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("privileged BlueZ drop-in install failed");
                    self.backend.error(
                        "BlueZ drop-in failed",
                        &setup::redact_sensitive_text(&consent_failure_message(
                            failed_command,
                            error,
                        )),
                    )?;
                    return Ok(());
                }
                Ok(value) if value.get("config_path").is_some() => return Ok(()),
                _ => {
                    self.backend.error(
                        "BlueZ drop-in failed",
                        &format!("The consent apply did not return a valid result (exit {status})"),
                    )?;
                    return Ok(());
                }
            }
        }

        let sibling_text = std::fs::read_to_string(&sibling).unwrap_or_default();
        let sibling_trimmed = sibling_text.trim();
        if !sibling_trimmed.is_empty() {
            self.backend.error(
                "BlueZ drop-in failed",
                &setup::redact_sensitive_text(&format!(
                    "BlueZ drop-in consent apply failed (seuil setup --apply \
                     --install-bluez-dropin): {sibling_trimmed}"
                )),
            )?;
            return Ok(());
        }
        self.backend.error(
            "BlueZ drop-in failed",
            "BlueZ drop-in consent apply action (seuil setup --apply --install-bluez-dropin) \
             failed without a result record",
        )?;
        Ok(())
    }

    fn doctor(&mut self) -> Result<()> {
        let mut args = vec!["doctor".to_string(), "--json".into()];
        args.extend(adapter_args(&self.options.adapter));
        let rendered = match run_child_json(self.options, &args, self.tmpdir) {
            Ok(output) => render_doctor_output(&output),
            Err(error) => format!(
                "Status: internal error\ninternal error: could not run doctor: {}",
                setup::redact_sensitive_text(&format!("{error}"))
            ),
        };
        self.backend.text_result("Doctor result", &rendered)?;
        self.transition(GuiState::DoctorResult);
        Ok(())
    }

    fn run_enrollment_attempt(&mut self) -> Result<AttemptOutcome> {
        let mut args = vec!["setup".to_string(), "--enroll".into(), "--json".into()];
        if self.reauth {
            args.push("--reauth".into());
        }
        args.extend(adapter_args(&self.options.adapter));
        let mut command = Command::new(&self.options.executable);
        command
            .args(&args)
            .env(GUI_CHILD_MARKER, "1")
            .env("TMPDIR", self.tmpdir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                return Ok(AttemptOutcome::Failed {
                    code: "error".into(),
                    message: setup::redact_sensitive_text(&format!(
                        "could not start enrollment: {error}"
                    )),
                });
            }
        };
        let mut child_stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (tx, rx) = mpsc::channel::<FlowMessage>();
        let stdout_handle = stdout.map(|stdout| {
            let tx = tx.clone();
            thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    match line {
                        Ok(line) if line.trim().is_empty() => continue,
                        Ok(line) => match serde_json::from_str::<Value>(&line) {
                            Ok(value) => {
                                if tx.send(FlowMessage::Event(value)).is_err() {
                                    return;
                                }
                            }
                            Err(_) => {
                                let _ = tx.send(FlowMessage::StreamError(
                                    "enrollment emitted a non-JSON output line".into(),
                                ));
                                return;
                            }
                        },
                        Err(error) => {
                            let _ = tx.send(FlowMessage::StreamError(format!(
                                "reading enrollment output failed: {error}"
                            )));
                            return;
                        }
                    }
                }
                let _ = tx.send(FlowMessage::Eof);
            })
        });
        let stderr_handle = stderr.map(|mut stderr| {
            thread::spawn(move || {
                let mut text = String::new();
                let _ = stderr.read_to_string(&mut text);
                text
            })
        });

        let mut prompt: Option<Arc<dyn InputDialog>> = None;
        let mut awaiting_callback = false;
        let mut enrolled_event = false;
        let mut terminal_failed: Option<(String, String)> = None;
        let mut stream_error: Option<String> = None;
        let mut cancel_requested = false;
        let mut exited: Option<ExitStatus> = None;
        let mut eof = stdout_handle.is_none();
        let mut deadline: Option<Instant> = None;
        let mut prompt_started = false;

        while !(eof && exited.is_some()) {
            let wait = Duration::from_millis(100);
            match rx.recv_timeout(wait) {
                Ok(FlowMessage::Event(value)) => {
                    let event = value
                        .get("event")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if event == "failed" && terminal_failed.is_none() {
                        let code = value
                            .get("code")
                            .and_then(Value::as_str)
                            .unwrap_or("error")
                            .to_string();
                        let message = value
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Samsung account enrollment failed");
                        terminal_failed = Some((code, setup::redact_sensitive_text(message)));
                        awaiting_callback = false;
                        if let Some(handle) = prompt.take() {
                            handle.dismiss();
                        }
                        if deadline.is_none() {
                            deadline = Some(Instant::now() + EXIT_GRACE);
                        }
                        continue;
                    }
                    if cancel_requested
                        || enrolled_event
                        || terminal_failed.is_some()
                        || stream_error.is_some()
                    {
                        continue;
                    }
                    match event {
                        "browser_started" => {
                            if !prompt_started
                                && let Err(error) = self.backend.message(
                                    "Samsung sign-in",
                                    "A browser window opens for Samsung sign-in. Choose \"Open\" \
                                     for Seuil Auth Callback when the browser asks, or use the \
                                     callback prompt if the browser cannot hand it over.",
                                )
                            {
                                terminal_failed = Some((
                                    "error".into(),
                                    setup::redact_sensitive_text(&format!(
                                        "could not show the browser sign-in explanation: {error}"
                                    )),
                                ));
                                awaiting_callback = false;
                                child_stdin.take();
                                if let Some(handle) = prompt.take() {
                                    handle.dismiss();
                                }
                                if deadline.is_none() {
                                    deadline = Some(Instant::now() + EXIT_GRACE);
                                }
                            }
                        }
                        "waiting_callback" => {
                            awaiting_callback = true;
                            self.transition(GuiState::WaitingCallback);
                            if prompt.is_none() && !prompt_started {
                                match self.backend.start_input(
                                    "Samsung sign-in callback",
                                    "Paste the ms-app:// callback URL (or the copied console line) \
                                     and press OK:",
                                ) {
                                    Ok(handle) => {
                                        let wait_handle = Arc::clone(&handle);
                                        let tx = tx.clone();
                                        thread::spawn(move || {
                                            let result = wait_handle
                                                .wait()
                                                .map_err(|error| format!("{error:#}"));
                                            let _ = tx.send(FlowMessage::Paste(result));
                                        });
                                        prompt = Some(handle);
                                        prompt_started = true;
                                    }
                                    Err(error) => {
                                        terminal_failed = Some((
                                            "error".into(),
                                            setup::redact_sensitive_text(&format!(
                                                "could not open the callback prompt: {error}"
                                            )),
                                        ));
                                        awaiting_callback = false;
                                        child_stdin.take();
                                        if deadline.is_none() {
                                            deadline = Some(Instant::now() + EXIT_GRACE);
                                        }
                                    }
                                }
                            }
                        }
                        "enrolled" => {
                            enrolled_event = true;
                            awaiting_callback = false;
                            if let Some(handle) = prompt.take() {
                                handle.dismiss();
                            }
                            if deadline.is_none() {
                                deadline = Some(Instant::now() + EXIT_GRACE);
                            }
                        }
                        _ => {
                            stream_error = Some("enrollment emitted an unknown event".into());
                            awaiting_callback = false;
                            child_stdin.take();
                            if let Some(handle) = prompt.take() {
                                handle.dismiss();
                            }
                            if deadline.is_none() {
                                deadline = Some(Instant::now() + EXIT_GRACE);
                            }
                        }
                    }
                }
                Ok(FlowMessage::StreamError(message)) => {
                    stream_error = Some(message);
                    awaiting_callback = false;
                    child_stdin.take();
                    if let Some(handle) = prompt.take() {
                        handle.dismiss();
                    }
                    if deadline.is_none() {
                        deadline = Some(Instant::now() + EXIT_GRACE);
                    }
                }
                Ok(FlowMessage::Eof) => {
                    eof = true;
                    if deadline.is_none() && exited.is_none() {
                        deadline = Some(Instant::now() + EXIT_GRACE);
                    }
                }
                Ok(FlowMessage::Paste(result)) => {
                    if enrolled_event || terminal_failed.is_some() || cancel_requested {
                        continue;
                    }
                    match result {
                        Ok(Some(text)) => {
                            if awaiting_callback {
                                if let Some(stdin) = child_stdin.as_mut() {
                                    let _ = stdin.write_all(text.as_bytes());
                                    let _ = stdin.write_all(b"\n");
                                    let _ = stdin.flush();
                                    awaiting_callback = false;
                                }
                                prompt = None;
                            }
                        }
                        Ok(None) => {
                            if awaiting_callback {
                                awaiting_callback = false;
                                child_stdin.take();
                                if let Some(handle) = prompt.take() {
                                    handle.dismiss();
                                }
                                cancel_requested = true;
                                if deadline.is_none() {
                                    deadline = Some(Instant::now() + EXIT_GRACE);
                                }
                            }
                        }
                        Err(error) => {
                            stream_error = Some(format!("callback prompt failed: {error}"));
                            awaiting_callback = false;
                            child_stdin.take();
                            if let Some(handle) = prompt.take() {
                                handle.dismiss();
                            }
                            if deadline.is_none() {
                                deadline = Some(Instant::now() + EXIT_GRACE);
                            }
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if exited.is_none()
                        && let Ok(Some(status)) = child.try_wait()
                    {
                        exited = Some(status);
                    }
                    if deadline.is_some_and(|when| Instant::now() >= when) {
                        if exited.is_none() {
                            let _ = child.kill();
                        }
                        if exited.is_none() {
                            exited = child.wait().ok();
                        }
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    eof = true;
                    if exited.is_none()
                        && let Ok(Some(status)) = child.try_wait()
                    {
                        exited = Some(status);
                    }
                    if exited.is_none() {
                        if deadline.is_none() {
                            deadline = Some(Instant::now() + EXIT_GRACE);
                        }
                    } else {
                        break;
                    }
                }
            }
        }

        if let Some(handle) = prompt.take() {
            handle.dismiss();
        }
        child_stdin.take();
        if exited.is_none()
            && let Ok(status) = child.wait()
        {
            exited = Some(status);
        }
        if let Some(handle) = stdout_handle {
            let _ = handle.join();
        }
        let stderr_text = stderr_handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        crate::auth::browser::cleanup_registration_artifacts();

        let status = exited;
        let exit_ok = status.and_then(|status| status.code()) == Some(0);
        if enrolled_event && exit_ok {
            return Ok(AttemptOutcome::Enrolled);
        }
        if let Some((code, message)) = terminal_failed {
            return Ok(AttemptOutcome::Failed { code, message });
        }
        if cancel_requested {
            return Ok(AttemptOutcome::Failed {
                code: "cancel".into(),
                message: "Samsung sign-in canceled".into(),
            });
        }
        if let Some(error) = stream_error {
            return Ok(AttemptOutcome::Failed {
                code: "error".into(),
                message: setup::redact_sensitive_text(&format!(
                    "enrollment stream failed: {error}"
                )),
            });
        }
        if enrolled_event {
            return Ok(AttemptOutcome::Failed {
                code: "error".into(),
                message: format!(
                    "enrollment exited with {} after reporting enrolled",
                    status
                        .map(|status| status.to_string())
                        .unwrap_or_else(|| "no status".into())
                ),
            });
        }
        let stderr_redacted = setup::redact_sensitive_text(stderr_text.trim());
        let detail = if !stderr_redacted.is_empty() {
            stderr_redacted
        } else {
            format!(
                "exited with {} without a terminal event",
                status
                    .map(|status| status.to_string())
                    .unwrap_or_else(|| "no status".into())
            )
        };
        Ok(AttemptOutcome::Failed {
            code: "error".into(),
            message: format!("enrollment stream failed: {detail}"),
        })
    }
}

fn credentials_valid() -> bool {
    auth::Credentials::load()
        .ok()
        .flatten()
        .is_some_and(|credentials| !credentials.account_key.is_empty())
}

fn display_text(raw: &str) -> String {
    raw.chars()
        .filter(|character| !character.is_control())
        .collect()
}

fn adapter_args(adapter: &str) -> Vec<String> {
    if adapter.is_empty() || adapter == "hci0" {
        Vec::new()
    } else {
        vec!["--adapter".into(), adapter.into()]
    }
}

fn child_error_message(output: &std::process::Output, action: &str) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let message = if stderr.is_empty() {
        format!("{action} failed with {}", output.status)
    } else {
        format!("{action} failed with {}: {stderr}", output.status)
    };
    setup::redact_sensitive_text(&message)
}

fn run_child_json(
    options: &FlowOptions,
    args: &[String],
    tmpdir: &Path,
) -> Result<std::process::Output> {
    Command::new(&options.executable)
        .args(args)
        .env(GUI_CHILD_MARKER, "1")
        .env("TMPDIR", tmpdir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("run {}", options.executable.display()))
}

fn bluez_guidance_view(guidance: &str, command: &str) -> String {
    let command_text = if command.is_empty() {
        "(none: no bluetoothd executable resolved; follow the manual guidance)"
    } else {
        command
    };
    format!("{guidance}\nExact privileged commands:\n{command_text}")
}

fn apply_summary(result: &ApplyResult) -> String {
    let copy_path = if result.dropin_copy_path.is_empty() {
        "(none: no bluetoothd executable resolved)"
    } else {
        result.dropin_copy_path.as_str()
    };
    let privilege_text = if result.privileged_command.is_empty() {
        "(none: no bluetoothd executable resolved; follow the manual guidance)"
    } else {
        result.privileged_command.as_str()
    };
    format!(
        "Seuil setup complete.\nConfig: {}\nUnit: {}\nService status: {}\nBlueZ drop-in copy: \
         {}\n\n{}\nExact privileged commands:\n{}",
        result.config_path,
        result.unit_path,
        result.service_status,
        copy_path,
        result.guidance_text,
        privilege_text
    )
}

fn render_doctor_output(output: &std::process::Output) -> String {
    let code = output.status.code().unwrap_or(-1);
    let stderr = String::from_utf8_lossy(&output.stderr);
    match code {
        0 | 1 => match serde_json::from_slice::<Vec<DoctorCheck>>(&output.stdout) {
            Ok(checks) => {
                let status = if code == 0 {
                    "pass"
                } else {
                    "blocking failure"
                };
                let mut lines = vec![format!("Status: {status}")];
                for check in checks {
                    let marker = match check.status.as_str() {
                        "pass" | "info" | "warn" | "fail" => check.status.as_str(),
                        _ => "fail",
                    };
                    lines.push(format!(
                        "{marker:<4}  {:<14}  {}",
                        display_text(&check.name),
                        display_text(&check.detail)
                    ));
                }
                lines.join("\n")
            }
            Err(error) => format!(
                "Status: internal error\ninternal error: doctor returned invalid JSON: {error}"
            ),
        },
        2 => {
            let stderr_line = stderr
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("doctor check runner failed");
            format!(
                "Status: internal error\n{}",
                setup::redact_sensitive_text(stderr_line)
            )
        }
        other => {
            format!("Status: internal error\ninternal error: doctor exited with status {other}")
        }
    }
}

fn consent_failure_message(failed_command: &str, error: &str) -> String {
    let base = format!("BlueZ drop-in failed at {failed_command}: {error}");
    let is_install_failure =
        failed_command == "--install-bluez-dropin" || failed_command.starts_with("sudo install");
    if is_install_failure
        && !base
            .to_ascii_lowercase()
            .contains("nothing was written under /etc")
    {
        format!("{base}; nothing was written under /etc")
    } else {
        base
    }
}

fn sibling_stderr_path(result_file: &Path) -> PathBuf {
    let mut path = result_file.as_os_str().to_os_string();
    path.push(".stderr");
    PathBuf::from(path)
}

fn precreate_private_file(path: &Path) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    match options.open(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error).with_context(|| format!("create {}", path.display())),
    }
}

fn command_on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let candidate = dir.join(name);
        std::fs::metadata(&candidate)
            .map(|metadata| {
                metadata.is_file() && {
                    use std::os::unix::fs::PermissionsExt;
                    metadata.permissions().mode() & 0o111 != 0
                }
            })
            .unwrap_or(false)
    })
}

fn terminal_host() -> Option<String> {
    ["konsole", "xterm", "x-terminal-emulator"]
        .iter()
        .find(|name| command_on_path(name))
        .map(|name| (*name).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_summary_contains_every_contract_field() {
        let result = ApplyResult {
            config_path: "/home/deck/.config/seuil/config.toml".into(),
            unit_path: "/home/deck/.config/systemd/user/seuil.service".into(),
            service_status: "active".into(),
            dropin_copy_path: "/home/deck/.config/seuil/bluetooth-override.conf".into(),
            guidance_text: "guidance".into(),
            privileged_command: "sudo install".into(),
        };
        let summary = apply_summary(&result);
        assert!(summary.contains("Config: /home/deck/.config/seuil/config.toml"));
        assert!(summary.contains("Unit: /home/deck/.config/systemd/user/seuil.service"));
        assert!(summary.contains("Service status: active"));
        assert!(
            summary
                .contains("BlueZ drop-in copy: /home/deck/.config/seuil/bluetooth-override.conf")
        );
        assert!(summary.contains("guidance"));
        assert!(summary.contains("sudo install"));
    }

    #[test]
    fn doctor_exit_two_never_reports_pass() {
        let output = std::process::Output {
            status: std::os::unix::process::ExitStatusExt::from_raw(2 << 8),
            stdout: Vec::new(),
            stderr: b"internal error: doctor check runner\n".to_vec(),
        };
        let rendered = render_doctor_output(&output);
        assert!(rendered.contains("Status: internal error"));
        assert!(rendered.contains("doctor check runner"));
        assert!(!rendered.contains("Status: pass"));
    }
}
