//! Interactive first-time setup.
//!
//! `seuil setup [--reauth]` enrolls the Samsung account when needed, lists the
//! BlueZ paired devices for the user to pick from, writes the config, and
//! installs and starts the systemd user unit.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use clap::Parser;
use serde::Serialize;
use tracing::info;

use crate::auth::Credentials;
use crate::doctor::command_available;
use crate::{Cli, config};

#[cfg(test)]
#[allow(dead_code)]
#[allow(clippy::duplicate_mod)]
#[path = "cache.rs"]
mod cache_for_tests;

/// Options for a non-interactive `seuil setup --json` mode.
pub struct SetupJsonOptions<'a> {
    pub reauth: bool,
    pub install_bluez_dropin: bool,
    pub devices: bool,
    pub enroll: bool,
    pub apply: bool,
    pub json: bool,
    pub phone: Option<&'a str>,
    pub buds: Option<&'a str>,
    pub result_file: Option<&'a Path>,
}

/// Systemd unit name, also the service name.
const SERVICE: &str = "seuil.service";

/// Path systemd reads the BlueZ drop-in from.
pub const BLUEZ_DROPIN_PATH: &str = "/etc/systemd/system/bluetooth.service.d/override.conf";

/// Standard bluetoothd locations, tried in order when the drop-in is built.
/// SteamOS and Arch ship `/usr/lib/bluetooth/bluetoothd`; the Debian family and
/// Fedora ship `/usr/libexec/bluetooth/bluetoothd`. [FR-005]
const BLUEZD_CANDIDATES: [&str; 2] = [
    "/usr/lib/bluetooth/bluetoothd",
    "/usr/libexec/bluetooth/bluetoothd",
];

/// Resolves the bluetoothd executable this system ships, so the printed drop-in
/// never carries an `ExecStart` path from another distribution.
fn resolve_bluetoothd() -> Option<String> {
    #[cfg(test)]
    if let Some(override_value) = test_bluetoothd_override() {
        return override_value;
    }
    BLUEZD_CANDIDATES
        .iter()
        .copied()
        .find(|candidate| executable_file(Path::new(candidate)))
        .map(str::to_string)
}

/// Builds the optional drop-in that starts the resolved bluetoothd with BlueZ
/// experimental mode. Experimental mode is required for the extended
/// advertising and scan-response carriers; the 22-byte base-payload fallback
/// remains valid without it. The drop-in is printed and only installed behind
/// `--install-bluez-dropin`. [FR-005][FR-043][FR-046]
fn bluez_dropin(bluetoothd: &str) -> String {
    format!(
        "# The ExecStart path below was detected on this system at setup time; edit it\n\
         # if your distribution installs bluetoothd elsewhere.\n\
         [Service]\n\
         ExecStart=\n\
         ExecStart={bluetoothd} -E\n"
    )
}

/// User-facing guidance for the optional BlueZ experimental drop-in.
///
/// [FR-005][FR-043][FR-046] Builds the guidance text without touching `/etc` so
/// setup tests can assert the wording without capturing stdout.
pub fn bluez_dropin_guidance_text(bluetoothd: Option<&str>) -> String {
    let mut text = String::from(
        "\nOptional BlueZ experimental mode (required for extended advertising and scan-response carriers)\n\
         BlueZ experimental mode (`-E` or `--experimental`) is required for the extended advertising and \
         scan-response carriers. \
         Without experimental mode, the 22-byte base-payload fallback remains valid and keeps the base \
         advertisement within legacy limits.\n",
    );
    match bluetoothd {
        Some(bluetoothd) => {
            let dropin = bluez_dropin(bluetoothd);
            for line in dropin.lines() {
                text.push_str("  ");
                text.push_str(line);
                text.push('\n');
            }
            let path = config::config_dir().join("bluetooth-override.conf");
            text.push_str("\nInstall the drop-in with:\n");
            text.push_str(&format!(
                "  sudo install -Dm644 {} {BLUEZ_DROPIN_PATH}\n",
                path.display()
            ));
            text.push_str("  sudo systemctl daemon-reload\n");
            text.push_str("  sudo systemctl restart bluetooth\n");
            text.push_str(
                "\nSteamOS 3.6 and newer migrate /etc by allowlist only. Add an entry such as\n  \
                 systemd/system/bluetooth.service.d/override.conf\nto /etc/atomic-update.conf.d/ (for \
                 example /etc/atomic-update.conf.d/seuil-bluez.conf), or the override is dropped on the \
                 next OS update.\n",
            );
            text.push_str(
                "\nNothing is written under /etc unless `seuil setup --install-bluez-dropin` is passed.\n",
            );
        }
        None => {
            let candidates = BLUEZD_CANDIDATES.join(", ");
            text.push_str(&format!(
                "No bluetoothd executable was found at {candidates}. A drop-in whose ExecStart \
                 names a nonexistent binary would stop bluetoothd, so none was written; locate \
                 your distribution's bluetoothd before installing the drop-in.\n"
            ));
        }
    }
    text
}

fn write_dropin(config_dir: &Path, dropin: &str) -> Result<PathBuf> {
    let path = config_dir.join("bluetooth-override.conf");
    write_atomic(&path, dropin.as_bytes(), 0o644)
        .with_context(|| format!("write {}", path.display()))?;
    Ok(path)
}

/// Reports whether `path` is a regular file with an execute bit set.
fn executable_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Which role a paired device most likely plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Phone,
    Buds,
    Other,
}

impl Role {
    fn label(self) -> &'static str {
        match self {
            Role::Phone => "phone",
            Role::Buds => "buds",
            Role::Other => "device",
        }
    }
}

/// One paired BlueZ device shown in the picker.
#[derive(Debug, Clone)]
struct PairedDevice {
    address: String,
    name: String,
    role: Role,
}

/// Classifies a device by Bluetooth major device class and its name.
fn classify(class: Option<u32>, name: &str) -> Role {
    let major = class.map(|value| (value >> 8) & 0x1F).unwrap_or(0);
    let lower = name.to_ascii_lowercase();
    if lower.contains("buds") {
        return Role::Buds;
    }
    if major == 0x04 {
        return Role::Buds;
    }
    if major == 0x02 || lower.contains("galaxy") || lower.contains("samsung") {
        return Role::Phone;
    }
    Role::Other
}

/// Normalizes a Bluetooth MAC address to uppercase `AA:BB:CC:DD:EE:FF`.
/// [FR-049|FR-050]
pub fn normalize_mac(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() != 6
        || parts
            .iter()
            .any(|part| part.len() != 2 || !part.chars().all(|c| c.is_ascii_hexdigit()))
    {
        anyhow::bail!("invalid Bluetooth address; expected AA:BB:CC:DD:EE:FF");
    }
    Ok(trimmed.to_ascii_uppercase())
}

/// Validates a phone/Buds selection against the paired device list. Used by
/// both `--apply --json` and the GUI pre-check. [FR-049|FR-050]
pub fn validate_selection(
    phone_raw: &str,
    buds_raw: &str,
    paired_addresses: &[String],
) -> Result<(String, String)> {
    let phone = normalize_mac(phone_raw).context("validate phone address")?;
    let buds = normalize_mac(buds_raw).context("validate buds address")?;
    if phone == buds {
        anyhow::bail!("the phone and the Buds must be different devices");
    }
    let mut paired: Vec<String> = paired_addresses
        .iter()
        .map(|address| {
            normalize_mac(address).unwrap_or_else(|_| address.trim().to_ascii_uppercase())
        })
        .collect();
    paired.sort();
    paired.dedup();
    if !paired.iter().any(|address| address == &phone) {
        anyhow::bail!("the selected phone address is not in the paired device list");
    }
    if !paired.iter().any(|address| address == &buds) {
        anyhow::bail!("the selected Buds address is not in the paired device list");
    }
    Ok((phone, buds))
}

/// Removes secrets, callback URLs, and control characters from error text
/// written to stderr, JSON, or the cache error log. [NFR-012]
pub fn redact_sensitive_text(input: &str) -> String {
    let flattened = input
        .chars()
        .map(|character| {
            if character.is_control() || character == '\t' || character == '\n' {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    let redacted = flattened
        .split_whitespace()
        .map(|token| {
            if token.contains("ms-app://")
                || token.contains("https://")
                || token.contains("http://")
            {
                "[redacted-url]"
            } else if token.to_ascii_lowercase().contains("token=")
                || token.to_ascii_lowercase().contains("account_key")
            {
                "[redacted]"
            } else {
                token
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    redacted.chars().take(600).collect()
}

fn privileged_command_text(copy_path: &Path) -> String {
    format!(
        "sudo install -Dm644 {} {BLUEZ_DROPIN_PATH}\nsudo systemctl daemon-reload\n\
         sudo systemctl restart bluetooth",
        copy_path.display()
    )
}

/// Returns the BlueZ guidance and exact privileged command for display in the
/// GUI without writing a file. [FR-052]
pub fn bluez_guidance_preview() -> (String, String) {
    let config_dir = config::config_dir();
    match resolve_bluetoothd() {
        Some(bluetoothd) => (
            bluez_dropin_guidance_text(Some(&bluetoothd)),
            privileged_command_text(&config_dir.join("bluetooth-override.conf")),
        ),
        None => (bluez_dropin_guidance_text(None), String::new()),
    }
}

/// Runs the setup wizard.
pub async fn run(cli: &Cli, reauth: bool, install_bluez_dropin: bool) -> Result<()> {
    println!("Seuil setup");
    if !command_available("bluetoothctl") {
        println!(
            "warning: `bluetoothctl` is not installed; pairing the phone and the Buds will fail"
        );
    }
    println!(
        "On a Steam Deck, run setup in Desktop Mode: sign-in opens a browser and the daemon \
         needs your user session."
    );

    ensure_enrolled(cli, reauth).await?;

    let devices = paired_devices(&cli.adapter).await?;
    if devices.is_empty() {
        anyhow::bail!(
            "no paired Bluetooth devices found; pair the phone and the Buds in \
             bluetoothctl first, then re-run `seuil setup`"
        );
    }

    println!("\nPaired Bluetooth devices:");
    for (index, device) in devices.iter().enumerate() {
        println!(
            "{:>3}. {:<32} {}  [{}]",
            index + 1,
            device.name,
            device.address,
            device.role.label()
        );
    }

    let phone_default = devices.iter().position(|d| d.role == Role::Phone);
    let buds_default = devices.iter().position(|d| d.role == Role::Buds);
    println!("\nEnter a list number, or press Enter to accept the default.");
    let phone_index = prompt_index(
        "Select the phone by list number",
        phone_default,
        devices.len(),
    )
    .await?;
    let buds_index = prompt_index(
        "Select the Buds by list number",
        buds_default,
        devices.len(),
    )
    .await?;
    if phone_index == buds_index {
        anyhow::bail!("the phone and the Buds must be different devices");
    }
    let phone = devices[phone_index].address.clone();
    let buds = devices[buds_index].address.clone();

    let dir = config::try_config_dir()?;
    ensure_private_dir(&dir)?;
    let config_path = dir.join("config.toml");
    let text = format!(
        "# Seuil configuration\nphone_mac = \"{phone}\"\nbuds_mac = \"{buds}\"\n# adapter = \"{}\"\n# discover = true\n",
        cli.adapter
    );
    write_atomic(&config_path, text.as_bytes(), 0o600)?;
    println!("\nWrote {}", config_path.display());

    report_optional_tools();
    install_service()?;
    println!("Installed and started {SERVICE}");
    print_bluez_dropin(install_bluez_dropin)?;
    println!("Check the connection with: journalctl --user -u {SERVICE} -f");
    println!("Verify the install with: seuil doctor");
    Ok(())
}

struct AuthJsonGuard;

impl AuthJsonGuard {
    fn enable() -> Self {
        crate::auth::set_json_output(true);
        Self
    }
}

impl Drop for AuthJsonGuard {
    fn drop(&mut self) {
        crate::auth::set_json_output(false);
    }
}

#[derive(Serialize)]
struct ProgressEvent<'a> {
    event: &'a str,
}

#[derive(Serialize)]
struct FailedEvent<'a> {
    event: &'a str,
    code: &'a str,
    message: &'a str,
}

fn emit_json<T: Serialize>(value: &T) {
    if let Ok(line) = serde_json::to_string(value) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

fn emit_event(event: &str) {
    emit_json(&ProgressEvent { event });
}

fn emit_failed_event(code: &str, message: &str) {
    emit_json(&FailedEvent {
        event: "failed",
        code,
        message,
    });
}

/// Runs one of the non-interactive JSON setup modes and returns the process
/// exit code. Stdout carries only the JSON/NDJSON contract. [FR-050]
pub async fn run_json(cli: &Cli, options: SetupJsonOptions<'_>) -> i32 {
    let selected = [options.devices, options.enroll, options.apply]
        .iter()
        .filter(|flag| **flag)
        .count();
    if selected != 1 || !options.json {
        let message = if selected > 1 {
            "choose only one of --devices, --enroll, or --apply"
        } else if selected == 0 {
            "--json requires --devices, --enroll, or --apply"
        } else {
            "--devices, --enroll, and --apply require --json"
        };
        eprintln!("error: {message}");
        return 1;
    }
    if options.devices {
        return run_devices_json(cli).await;
    }
    if options.enroll {
        return run_enroll_json(cli, options.reauth).await;
    }
    run_apply_json(
        cli,
        options.install_bluez_dropin,
        options.phone,
        options.buds,
        options.result_file,
    )
    .await
}

#[derive(Serialize)]
struct DeviceJson {
    address: String,
    name: String,
    role: &'static str,
}

#[derive(Serialize)]
struct DevicesJson {
    adapter: String,
    devices: Vec<DeviceJson>,
}

async fn run_devices_json(cli: &Cli) -> i32 {
    let devices = match paired_devices(&cli.adapter).await {
        Ok(devices) => devices,
        Err(error) => {
            let message = redact_sensitive_text(&format!(
                "could not list paired Bluetooth devices: {error:#}"
            ));
            eprintln!("error: {message}");
            return 1;
        }
    };
    let payload = DevicesJson {
        adapter: cli.adapter.clone(),
        devices: devices
            .into_iter()
            .map(|device| DeviceJson {
                address: device.address,
                name: device.name,
                role: device.role.label(),
            })
            .collect(),
    };
    match serde_json::to_string(&payload) {
        Ok(line) => {
            println!("{line}");
            0
        }
        Err(error) => {
            eprintln!(
                "error: {}",
                redact_sensitive_text(&format!("could not serialize devices: {error}"))
            );
            1
        }
    }
}

async fn run_enroll_json(cli: &Cli, reauth: bool) -> i32 {
    match Credentials::load() {
        Ok(Some(stored)) if !stored.account_key.is_empty() && !reauth => {
            emit_event("enrolled");
            return 0;
        }
        Ok(_) => {}
        Err(error) => {
            let message =
                redact_sensitive_text(&format!("could not load Samsung credentials: {error:#}"));
            emit_failed_event("error", &message);
            eprintln!("{message}");
            return 1;
        }
    }

    let mut auth_args: Vec<String> = vec![
        "seuil".into(),
        "--auth-login".into(),
        "--auth-server".into(),
        cli.auth_server.clone(),
        "--adapter".into(),
        cli.adapter.clone(),
    ];
    if let Some(address) = &cli.bt_address {
        auth_args.push("--bt-address".into());
        auth_args.push(address.clone());
    }
    let auth_cli = Cli::parse_from(auth_args);
    let _guard = AuthJsonGuard::enable();
    match crate::run_auth(&auth_cli).await {
        Ok(()) => {
            emit_event("enrolled");
            0
        }
        Err(error) => {
            let code = crate::auth::enrollment_failure_code(&error);
            let message = redact_sensitive_text(&format!("{error:#}"));
            let message = if message.is_empty() {
                "Samsung account enrollment failed".to_string()
            } else {
                message
            };
            emit_failed_event(code, &message);
            eprintln!("{message}");
            1
        }
    }
}

#[derive(Serialize)]
struct ApplySuccess {
    config_path: String,
    unit_path: String,
    service_status: String,
    dropin_copy_path: String,
    guidance_text: String,
    privileged_command: String,
}

struct ApplyError {
    failed_command: String,
    message: String,
}

impl ApplyError {
    fn new(failed_command: impl Into<String>, message: impl AsRef<str>) -> Self {
        let message = redact_sensitive_text(message.as_ref());
        Self {
            failed_command: failed_command.into(),
            message: if message.is_empty() {
                "apply failed".to_string()
            } else {
                message
            },
        }
    }
}

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn sibling_stderr_path(result_file: &Path) -> PathBuf {
    let mut path = result_file.as_os_str().to_os_string();
    path.push(".stderr");
    PathBuf::from(path)
}

fn write_checkpoint_file(path: &Path, contents: &str) -> std::result::Result<(), String> {
    write_atomic(path, contents.as_bytes(), 0o600)
        .map_err(|error| redact_sensitive_text(&format!("write {}: {error:#}", path.display())))
}

fn command_failure(command: &str, output: &std::process::Output) -> ApplyError {
    let mut detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if detail.is_empty() {
        detail = String::from_utf8_lossy(&output.stdout).trim().to_string();
    }
    if detail.is_empty() {
        ApplyError::new(command, format!("{command} failed with {}", output.status))
    } else {
        ApplyError::new(
            command,
            format!("{command} failed with {}: {detail}", output.status),
        )
    }
}

fn run_systemctl_json(args: &[&str]) -> std::result::Result<(), ApplyError> {
    let command = format!("systemctl {}", args.join(" "));
    let output = Command::new("systemctl")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| ApplyError::new(&command, format!("could not run {command}: {error}")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(command_failure(&command, &output))
    }
}

struct DropinApplyState {
    copy_path: Option<PathBuf>,
    guidance_text: String,
    privileged_command: String,
}

fn prepare_dropin_for_apply(
    config_dir: &Path,
    install: bool,
) -> std::result::Result<DropinApplyState, ApplyError> {
    let Some(bluetoothd) = resolve_bluetoothd() else {
        let guidance_text = bluez_dropin_guidance_text(None);
        if install {
            let candidates = BLUEZD_CANDIDATES.join(", ");
            return Err(ApplyError::new(
                "--install-bluez-dropin",
                format!(
                    "--install-bluez-dropin was passed but no bluetoothd executable was found at \
                     {candidates}; nothing was written under /etc; install the drop-in manually \
                     with the correct ExecStart path"
                ),
            ));
        }
        return Ok(DropinApplyState {
            copy_path: None,
            guidance_text,
            privileged_command: String::new(),
        });
    };
    let dropin = bluez_dropin(&bluetoothd);
    let copy_path = write_dropin(config_dir, &dropin)
        .map_err(|error| ApplyError::new("write BlueZ drop-in copy", format!("{error:#}")))?;
    let copy_path = absolute_path(&copy_path);
    let guidance_text = bluez_dropin_guidance_text(Some(&bluetoothd));
    let privileged_command = privileged_command_text(&copy_path);

    if install {
        let install_command = format!(
            "sudo install -Dm644 {} {BLUEZ_DROPIN_PATH}",
            copy_path.display()
        );
        let output = Command::new("sudo")
            .args(["install", "-Dm644"])
            .arg(&copy_path)
            .arg(BLUEZ_DROPIN_PATH)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|error| {
                ApplyError::new(
                    &install_command,
                    format!(
                        "could not run `{install_command}`: {error}; nothing was written under /etc"
                    ),
                )
            })?;
        if !output.status.success() {
            let mut failure = command_failure(&install_command, &output);
            failure.message = format!("{}; nothing was written under /etc", failure.message);
            return Err(failure);
        }
        let output = Command::new("sudo")
            .args(["systemctl", "daemon-reload"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|error| {
                ApplyError::new(
                    "sudo systemctl daemon-reload",
                    format!(
                        "could not run `sudo systemctl daemon-reload`: {error}; the drop-in was \
                         written but not activated; run `seuil doctor` to check"
                    ),
                )
            })?;
        if !output.status.success() {
            let mut failure = command_failure("sudo systemctl daemon-reload", &output);
            failure.message = format!(
                "{}; the drop-in was written but not activated; run `seuil doctor` to check",
                failure.message
            );
            return Err(failure);
        }
        let output = Command::new("sudo")
            .args(["systemctl", "restart", "bluetooth"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|error| {
                ApplyError::new(
                    "sudo systemctl restart bluetooth",
                    format!(
                        "could not run `sudo systemctl restart bluetooth`: {error}; the drop-in \
                         was written but not activated; run `seuil doctor` to check"
                    ),
                )
            })?;
        if !output.status.success() {
            let mut failure = command_failure("sudo systemctl restart bluetooth", &output);
            failure.message = format!(
                "{}; the drop-in was written but not activated; run `seuil doctor` to check",
                failure.message
            );
            return Err(failure);
        }
    }
    Ok(DropinApplyState {
        copy_path: Some(copy_path),
        guidance_text,
        privileged_command,
    })
}

async fn apply_json(
    cli: &Cli,
    install_bluez_dropin: bool,
    phone_raw: Option<&str>,
    buds_raw: Option<&str>,
) -> std::result::Result<ApplySuccess, ApplyError> {
    let phone_raw = phone_raw
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ApplyError::new("validate phone address", "--phone is required"))?;
    let buds_raw = buds_raw
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ApplyError::new("validate buds address", "--buds is required"))?;
    let phone = normalize_mac(phone_raw)
        .map_err(|error| ApplyError::new("validate phone address", format!("{error:#}")))?;
    let buds = normalize_mac(buds_raw)
        .map_err(|error| ApplyError::new("validate buds address", format!("{error:#}")))?;
    if phone == buds {
        return Err(ApplyError::new(
            "validate distinct addresses",
            "the phone and the Buds must be different devices",
        ));
    }

    match Credentials::load() {
        Ok(Some(stored)) if !stored.account_key.is_empty() => {}
        Ok(_) => {
            return Err(ApplyError::new(
                "validate credentials",
                "Samsung credentials are missing; enroll first",
            ));
        }
        Err(error) => {
            return Err(ApplyError::new(
                "validate credentials",
                format!("could not load Samsung credentials: {error:#}"),
            ));
        }
    }

    let devices = paired_devices(&cli.adapter).await.map_err(|error| {
        ApplyError::new(
            "list paired devices",
            format!("could not list paired Bluetooth devices: {error:#}"),
        )
    })?;
    let paired_addresses: Vec<String> = devices.into_iter().map(|device| device.address).collect();
    let (phone, buds) = validate_selection(&phone, &buds, &paired_addresses)
        .map_err(|error| ApplyError::new("validate paired devices", format!("{error:#}")))?;

    let config_dir = config::try_config_dir()
        .map_err(|error| ApplyError::new("write config", format!("{error:#}")))?;
    ensure_private_dir(&config_dir)
        .map_err(|error| ApplyError::new("write config", format!("{error:#}")))?;
    let config_path = config_dir.join("config.toml");
    let config_text = format!(
        "# Seuil configuration\nphone_mac = \"{phone}\"\nbuds_mac = \"{buds}\"\n# adapter = \"{}\"\n# discover = true\n",
        cli.adapter
    );
    write_atomic(&config_path, config_text.as_bytes(), 0o600)
        .map_err(|error| ApplyError::new("write config", format!("{error:#}")))?;

    let unit_path =
        unit_path().map_err(|error| ApplyError::new("write user unit", format!("{error:#}")))?;
    write_unit_file(&unit_path)
        .map_err(|error| ApplyError::new("write user unit", format!("{error:#}")))?;

    run_systemctl_json(&["--user", "daemon-reload"])?;
    run_systemctl_json(&["--user", "enable", SERVICE])?;
    run_systemctl_json(&["--user", "restart", SERVICE])?;
    run_systemctl_json(&["--user", "is-active", SERVICE])?;

    let dropin = prepare_dropin_for_apply(&config_dir, install_bluez_dropin)?;
    Ok(ApplySuccess {
        config_path: absolute_path(&config_path).to_string_lossy().into_owned(),
        unit_path: absolute_path(&unit_path).to_string_lossy().into_owned(),
        service_status: "active".into(),
        dropin_copy_path: dropin
            .copy_path
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default(),
        guidance_text: dropin.guidance_text,
        privileged_command: dropin.privileged_command,
    })
}

fn cache_root_for_result_file() -> Result<PathBuf> {
    #[cfg(test)]
    {
        cache_for_tests::cache_root()
    }
    #[cfg(not(test))]
    {
        crate::cache::cache_root()
    }
}

fn validate_result_file_path(path: &Path) -> Result<PathBuf> {
    let root = cache_root_for_result_file()?;
    #[cfg(test)]
    let validated = cache_for_tests::validate_contained_file_path(&root, path)?;
    #[cfg(not(test))]
    let validated = crate::cache::validate_contained_file_path(&root, path)?;
    Ok(validated)
}

struct ValidatedResultFiles {
    result: PathBuf,
    stderr: PathBuf,
}

fn validate_result_file_paths(path: &Path) -> Result<ValidatedResultFiles> {
    let result = validate_result_file_path(path)?;
    let stderr = validate_result_file_path(&sibling_stderr_path(&result))?;
    Ok(ValidatedResultFiles { result, stderr })
}

async fn run_apply_json(
    cli: &Cli,
    install_bluez_dropin: bool,
    phone: Option<&str>,
    buds: Option<&str>,
    result_file: Option<&Path>,
) -> i32 {
    let validated_result_files = match result_file {
        Some(path) => match validate_result_file_paths(path) {
            Ok(validated) => Some(validated),
            Err(error) => {
                eprintln!("error: {}", redact_sensitive_text(&format!("{error:#}")));
                return 1;
            }
        },
        None => None,
    };
    match apply_json(cli, install_bluez_dropin, phone, buds).await {
        Ok(success) => {
            let payload = match serde_json::to_string(&success) {
                Ok(payload) => payload,
                Err(error) => {
                    let message = redact_sensitive_text(&format!(
                        "could not serialize apply result: {error}"
                    ));
                    write_apply_failure(
                        validated_result_files.as_ref(),
                        "serialize apply result",
                        &message,
                    );
                    eprintln!("{message}");
                    return 1;
                }
            };
            if let Some(files) = validated_result_files.as_ref()
                && let Err(error) = write_checkpoint_file(&files.result, &payload)
            {
                write_apply_failure(
                    validated_result_files.as_ref(),
                    "write result file",
                    &redact_sensitive_text(&error),
                );
                eprintln!("error: {error}");
                return 1;
            }
            println!("{payload}");
            0
        }
        Err(failure) => {
            write_apply_failure(
                validated_result_files.as_ref(),
                &failure.failed_command,
                &failure.message,
            );
            eprintln!("{}", failure.message);
            1
        }
    }
}

#[derive(Serialize)]
struct ApplyFailureRecord<'a> {
    failed_command: &'a str,
    error: &'a str,
}

fn write_apply_failure(
    result_files: Option<&ValidatedResultFiles>,
    failed_command: &str,
    message: &str,
) {
    let Some(files) = result_files else {
        return;
    };
    let record = ApplyFailureRecord {
        failed_command,
        error: message,
    };
    if let Ok(serialized) = serde_json::to_string(&record) {
        let _ = write_checkpoint_file(&files.result, &serialized);
    }
    let _ = write_checkpoint_file(&files.stderr, &format!("{message}\n"));
}

/// Enrolls the Samsung account when no credentials exist or `--reauth` is set.
async fn ensure_enrolled(cli: &Cli, reauth: bool) -> Result<()> {
    let credentials = Credentials::load()?;
    let enrolled = credentials
        .as_ref()
        .is_some_and(|stored| !stored.account_key.is_empty());
    if enrolled && !reauth {
        println!("Samsung account already enrolled");
        return Ok(());
    }

    println!("Samsung account enrollment (a browser window opens for sign-in)");
    let mut auth_args: Vec<String> = vec![
        "seuil".into(),
        "--auth-login".into(),
        "--auth-server".into(),
        cli.auth_server.clone(),
        "--adapter".into(),
        cli.adapter.clone(),
    ];
    if let Some(address) = &cli.bt_address {
        auth_args.push("--bt-address".into());
        auth_args.push(address.clone());
    }
    let auth_cli = Cli::parse_from(auth_args);
    crate::run_auth(&auth_cli).await?;
    info!("Samsung account enrollment complete");
    Ok(())
}

/// Strips C0/C1 control characters (including ESC) from a device-controlled
/// name so the setup picker cannot emit terminal escape sequences.
fn sanitize_device_label(raw: &str) -> String {
    raw.chars()
        .filter(|character| !character.is_control())
        .collect()
}

fn sort_paired_devices(devices: &mut [PairedDevice]) {
    devices.sort_by(|a, b| {
        let rank = |role: Role| match role {
            Role::Phone => 0,
            Role::Buds => 1,
            Role::Other => 2,
        };
        rank(a.role)
            .cmp(&rank(b.role))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Lists paired BlueZ devices with a likely role.
async fn paired_devices(adapter_name: &str) -> Result<Vec<PairedDevice>> {
    #[cfg(test)]
    if let Some(override_value) = test_paired_devices() {
        return override_value
            .map(|mut devices| {
                sort_paired_devices(&mut devices);
                devices
            })
            .map_err(anyhow::Error::msg);
    }
    let session = bluer::Session::new().await?;
    let adapter = session.adapter(adapter_name)?;
    adapter.set_powered(true).await?;

    let mut devices = Vec::new();
    for address in adapter.device_addresses().await? {
        let Ok(device) = adapter.device(address) else {
            continue;
        };
        if !device.is_paired().await.unwrap_or(false) {
            continue;
        }
        let alias = sanitize_device_label(&device.alias().await.unwrap_or_default());
        let name = sanitize_device_label(&device.name().await.ok().flatten().unwrap_or_default());
        let label = if !alias.is_empty() { alias } else { name };
        let class = device.class().await.unwrap_or(None);
        devices.push(PairedDevice {
            address: address.to_string(),
            role: classify(class, &label),
            name: label,
        });
    }
    sort_paired_devices(&mut devices);
    Ok(devices)
}

/// Reads a 1-based list number, defaulting to `suggested` on an empty line.
async fn prompt_index(label: &str, suggested: Option<usize>, len: usize) -> Result<usize> {
    loop {
        match suggested {
            Some(index) => print!("{label} (1-{len}) [default {}]: ", index + 1),
            None => print!("{label} (1-{len}): "),
        }
        std::io::stdout().flush()?;
        let Some(line) = crate::auth::read_stdin_line().await else {
            anyhow::bail!("no input available; pass the MACs with flags or config.toml");
        };
        let line = line.trim();
        if line.is_empty() {
            if let Some(index) = suggested {
                return Ok(index);
            }
            continue;
        }
        match line.parse::<usize>() {
            Ok(value) if (1..=len).contains(&value) => return Ok(value - 1),
            _ => println!("Enter a number between 1 and {len}."),
        }
    }
}

/// Writes the systemd user unit and enables it.
fn install_service() -> Result<()> {
    let unit_path = unit_path()?;
    write_unit_file(&unit_path)?;

    run_systemctl(&["--user", "daemon-reload"])?;
    run_systemctl(&["--user", "enable", SERVICE])?;
    // `enable --now` leaves an already-running unit untouched, so a re-run of
    // setup would keep the daemon on the previous phone/Buds addresses.
    run_systemctl(&["--user", "restart", SERVICE])?;
    Ok(())
}

fn write_unit_file(unit_path: &Path) -> Result<()> {
    if let Some(parent) = unit_path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    write_atomic(unit_path, unit_text()?.as_bytes(), 0o644)
}

/// Path of the user unit.
pub fn unit_path() -> Result<PathBuf> {
    Ok(unit_path_for(&config::try_config_dir()?))
}

fn unit_path_for(config_dir: &Path) -> PathBuf {
    config_dir
        .parent()
        .map(|base| base.join("systemd/user").join(SERVICE))
        .unwrap_or_else(|| PathBuf::from(SERVICE))
}

/// Contents of the user unit for the executable running setup.
///
/// [FR-003] User-scope ordering only: a user unit cannot depend on system units
/// such as `bluetooth.target`, and `PartOf=graphical-session.target` would stop
/// the daemon on a Gaming Mode to Desktop Mode switch.
/// `WantedBy=default.target` starts it on a pure Gaming Mode boot.
/// [FR-030] ExecStart uses the resolved running executable, quoted as one
/// systemd argument with quotes/backslashes escaped and `%` doubled.
pub fn unit_text() -> Result<String> {
    let executable = std::env::current_exe().context("locate the running seuil executable")?;
    Ok(unit_text_for(&executable))
}

pub(crate) fn unit_text_for(executable: &Path) -> String {
    let exec_start = systemd_quote_argument(&executable.to_string_lossy());
    format!(
        "[Unit]\n\
         Description=Seuil Samsung Continuity daemon (Galaxy Buds Auto Switch)\n\
         After=pipewire.service\n\
         Wants=pipewire.service\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={exec_start}\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         Environment=RUST_LOG=info\n\
         ExecStartPre=-/usr/bin/bluetoothctl show\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    )
}

/// Renders `argument` as one double-quoted systemd ExecStart argument.
///
/// [FR-030] Embedded `"` and `\` are escaped per systemd unit quoting rules,
/// each `%` is doubled so no specifier expands, and each `$` is doubled so
/// systemd does not substitute an environment variable.
pub(crate) fn systemd_quote_argument(argument: &str) -> String {
    let mut quoted = String::with_capacity(argument.len() + 2);
    quoted.push('"');
    for character in argument.chars() {
        match character {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '%' => quoted.push_str("%%"),
            '$' => quoted.push_str("$$"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

/// Prints the optional BlueZ drop-in and installs it only when asked.
/// [FR-005][FR-043][FR-046]
fn print_bluez_dropin(install: bool) -> Result<()> {
    let Some(bluetoothd) = resolve_bluetoothd() else {
        print!("{}", bluez_dropin_guidance_text(None));
        if install {
            let candidates = BLUEZD_CANDIDATES.join(", ");
            anyhow::bail!(
                "--install-bluez-dropin was passed but no bluetoothd executable was found at \
                 {candidates}; install the drop-in manually with the correct ExecStart path"
            );
        }
        return Ok(());
    };
    let dropin = bluez_dropin(&bluetoothd);
    let path = write_dropin(&config::try_config_dir()?, &dropin)?;
    print!("{}", bluez_dropin_guidance_text(Some(&bluetoothd)));

    if !install {
        return Ok(());
    }

    let mut command = Command::new("sudo");
    command
        .args(["install", "-Dm644"])
        .arg(&path)
        .arg(BLUEZ_DROPIN_PATH);
    let status = command.status().context("run sudo install")?;
    if !status.success() {
        anyhow::bail!(
            "`sudo install -Dm644 {} {BLUEZ_DROPIN_PATH}` failed with {status}; nothing was \
             written under /etc",
            path.display()
        );
    }

    for args in [
        &["systemctl", "daemon-reload"][..],
        &["systemctl", "restart", "bluetooth"][..],
    ] {
        let status = Command::new("sudo")
            .args(args)
            .status()
            .with_context(|| format!("run sudo {}", args.join(" ")))?;
        if !status.success() {
            anyhow::bail!(
                "`sudo {}` failed with {status}; the drop-in was written but not activated; run \
                 `seuil doctor` to check",
                args.join(" ")
            );
        }
    }
    println!("Installed {BLUEZ_DROPIN_PATH} and restarted bluetooth");
    Ok(())
}

/// Warns about optional tools that only degrade a feature. [FR-004]
fn report_optional_tools() {
    for (tool, feature) in [
        (
            "sdptool",
            "the phone SDP check is skipped (normal on SteamOS)",
        ),
        ("pactl", "PipeWire stream activity detection is degraded"),
        ("playerctl", "MPRIS playback detection is degraded"),
    ] {
        if !command_available(tool) {
            println!("warning: `{tool}` is not installed; {feature}");
        }
    }
}

fn reject_symlink(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            anyhow::bail!("refusing to use symlinked setup path {}", path.display())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Creates `dir` if needed and tightens it to owner-only. [FR-022]
fn ensure_private_dir(dir: &Path) -> Result<()> {
    reject_symlink(dir)?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        .with_context(|| format!("set permissions on {}", dir.display()))?;
    Ok(())
}

/// Writes `contents` to `path` through a same-directory temporary file and a
/// rename, so a crash leaves the previous content intact. [FR-022]
fn write_atomic(path: &Path, contents: &[u8], mode: u32) -> Result<()> {
    reject_symlink(path)?;
    let parent = path
        .parent()
        .with_context(|| format!("{} has no parent directory", path.display()))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .with_context(|| format!("{} has no file name", path.display()))?;
    let unique = hex::encode(crate::auth::crypto::random_bytes(8));
    let temp = parent.join(format!(".{name}.{}.{unique}.tmp", std::process::id()));
    reject_symlink(&temp)?;

    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temp)
            .with_context(|| format!("create {}", temp.display()))?;
        file.set_permissions(std::fs::Permissions::from_mode(mode))
            .with_context(|| format!("set permissions on {}", temp.display()))?;
        file.write_all(contents)
            .with_context(|| format!("write {}", temp.display()))?;
        file.sync_all()
            .with_context(|| format!("sync {}", temp.display()))?;
        std::fs::rename(&temp, path)
            .with_context(|| format!("rename {} to {}", temp.display(), path.display()))?;
        // Persist the rename itself. A failure here only weakens crash
        // durability, so it does not fail setup.
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();

    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn run_systemctl(args: &[&str]) -> Result<()> {
    let status = Command::new("systemctl")
        .args(args)
        .status()
        .context("run systemctl")?;
    if !status.success() {
        anyhow::bail!("systemctl {} exited with {status}", args.join(" "));
    }
    Ok(())
}

/// Test-only paired-device fixture; absent from non-test builds.
#[cfg(test)]
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct TestPairedDevice {
    pub address: String,
    pub name: String,
    pub role: String,
}

#[cfg(test)]
#[allow(dead_code)]
impl TestPairedDevice {
    pub fn new(
        address: impl Into<String>,
        name: impl Into<String>,
        role: impl Into<String>,
    ) -> Self {
        Self {
            address: address.into(),
            name: name.into(),
            role: role.into(),
        }
    }
}

/// Test-only paired-device source; `None` uses the real BlueZ session.
#[cfg(test)]
static TEST_PAIRED_DEVICES: std::sync::Mutex<
    Option<std::result::Result<Vec<PairedDevice>, String>>,
> = std::sync::Mutex::new(None);

/// Test-only bluetoothd override; `None` uses the real candidate probe and
/// `Some(None)` simulates no resolved bluetoothd executable.
#[cfg(test)]
static TEST_BLUETOOTHD: std::sync::Mutex<Option<Option<String>>> = std::sync::Mutex::new(None);

/// Supplies the paired-device list returned by `paired_devices` in tests.
#[cfg(test)]
#[allow(dead_code)]
pub fn set_test_paired_devices(devices: Vec<TestPairedDevice>) {
    let converted = devices
        .into_iter()
        .map(|device| PairedDevice {
            address: device.address,
            name: sanitize_device_label(&device.name),
            role: match device.role.trim().to_ascii_lowercase().as_str() {
                "phone" => Role::Phone,
                "buds" => Role::Buds,
                _ => Role::Other,
            },
        })
        .collect();
    *TEST_PAIRED_DEVICES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Ok(converted));
}

/// Makes `paired_devices` fail with a test error message. [FR-050]
#[cfg(test)]
#[allow(dead_code)]
pub fn set_test_paired_devices_error(message: impl Into<String>) {
    *TEST_PAIRED_DEVICES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Err(message.into()));
}

/// Restores the real BlueZ paired-device lookup after a test override.
#[cfg(test)]
#[allow(dead_code)]
pub fn clear_test_paired_devices() {
    *TEST_PAIRED_DEVICES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// Overrides `resolve_bluetoothd` with a test path, or `None` for the
/// no-bluetoothd branch. [FR-052]
#[cfg(test)]
#[allow(dead_code)]
pub fn set_test_bluetoothd(path: Option<&str>) {
    *TEST_BLUETOOTHD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(path.map(str::to_string));
}

/// Restores the real bluetoothd candidate probe. [FR-052]
#[cfg(test)]
#[allow(dead_code)]
pub fn clear_test_bluetoothd() {
    *TEST_BLUETOOTHD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

#[cfg(test)]
fn test_paired_devices() -> Option<std::result::Result<Vec<PairedDevice>, String>> {
    TEST_PAIRED_DEVICES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

#[cfg(test)]
fn test_bluetoothd_override() -> Option<Option<String>> {
    TEST_BLUETOOTHD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_buds_by_name() {
        assert_eq!(classify(None, "Buds Core"), Role::Buds);
        assert_eq!(classify(Some(0x240404), "Headset"), Role::Buds);
    }

    #[test]
    fn classifies_phones_by_major_class() {
        assert_eq!(classify(Some(0x005A020C), "Galaxy A57"), Role::Phone);
        assert_eq!(classify(None, "Galaxy S24"), Role::Phone);
    }

    #[test]
    fn classifies_unknown_devices_as_other() {
        assert_eq!(classify(Some(0x001F0100), "Keyboard"), Role::Other);
    }

    #[test]
    fn unit_starts_the_rebranded_binary() {
        let unit = unit_text().unwrap();
        assert!(unit.contains("ExecStart=\""));
        assert!(unit.contains("After=pipewire.service"));
        assert!(!unit.contains("bluetooth.target"));
        assert!(!unit.contains("graphical-session.target"));
    }

    #[test]
    fn unit_exec_start_uses_the_running_executable() {
        let executable = std::env::current_exe().unwrap();
        let unit = unit_text().unwrap();
        let expected = format!(
            "ExecStart={}",
            systemd_quote_argument(&executable.to_string_lossy())
        );
        assert!(unit.contains(&expected), "missing {expected} in:\n{unit}");
    }

    #[test]
    fn unit_exec_start_supports_packaged_and_portable_paths() {
        let packaged = unit_text_for(Path::new("/usr/bin/seuil"));
        assert!(packaged.contains("ExecStart=\"/usr/bin/seuil\"\n"));

        let portable = unit_text_for(Path::new("/home/deck/.local/bin/seuil"));
        assert!(portable.contains("ExecStart=\"/home/deck/.local/bin/seuil\"\n"));
    }

    #[test]
    fn unit_exec_start_quotes_spaces_as_one_argument() {
        let unit = unit_text_for(Path::new("/home/deck/My Apps/seuil"));
        assert!(unit.contains("ExecStart=\"/home/deck/My Apps/seuil\"\n"));
    }

    #[test]
    fn unit_exec_start_escapes_quotes_and_backslashes() {
        let unit = unit_text_for(Path::new(r#"/opt/My "Seuil"\bin/seuil"#));
        assert!(
            unit.contains("ExecStart=\"/opt/My \\\"Seuil\\\"\\\\bin/seuil\"\n"),
            "unexpected unit:\n{unit}"
        );
    }

    #[test]
    fn unit_exec_start_doubles_percent_for_specifiers() {
        let unit = unit_text_for(Path::new("/opt/%h/%u 100%/seuil"));
        assert!(
            unit.contains("ExecStart=\"/opt/%%h/%%u 100%%/seuil\"\n"),
            "unexpected unit:\n{unit}"
        );
    }

    #[test]
    fn unit_exec_start_escapes_dollar_variable_expansion() {
        let unit = unit_text_for(Path::new("/home/deck/$Apps/${USER}/seuil"));
        assert!(
            unit.contains("ExecStart=\"/home/deck/$$Apps/$${USER}/seuil\"\n"),
            "unexpected unit:\n{unit}"
        );
    }

    #[test]
    fn write_atomic_rejects_symlinked_target() {
        let dir = std::env::temp_dir().join(format!("seuil-setup-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("victim");
        std::fs::write(&victim, b"original").unwrap();
        let link = dir.join("config.toml");
        std::os::unix::fs::symlink(&victim, &link).unwrap();

        assert!(write_atomic(&link, b"changed", 0o600).is_err());
        assert_eq!(std::fs::read(&victim).unwrap(), b"original");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_writes_mode_and_leaves_no_temp_file() {
        let dir = std::env::temp_dir().join(format!("seuil-setup-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("config.toml");

        write_atomic(&target, b"contents", 0o600).unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), b"contents");
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unit_path_places_the_user_unit_under_the_config_root() {
        let path = unit_path_for(Path::new("/home/deck/.config/seuil"));
        assert_eq!(
            path,
            Path::new("/home/deck/.config/systemd/user/seuil.service")
        );
        if config::try_config_dir().is_ok() {
            let path = unit_path().unwrap();
            assert!(path.ends_with("systemd/user/seuil.service"));
        }
    }

    #[test]
    fn write_unit_file_creates_parent_directories_and_unit() {
        let dir = std::env::temp_dir().join(format!("seuil-setup-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("systemd/user/seuil.service");

        write_unit_file(&path).unwrap();

        let unit = std::fs::read_to_string(&path).unwrap();
        assert!(unit.contains("ExecStart=\""));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_dropin_writes_the_detected_bluetoothd_path() {
        let dir = std::env::temp_dir().join(format!("seuil-setup-dropin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dropin = bluez_dropin("/usr/lib/bluetooth/bluetoothd");

        let path = write_dropin(&dir, &dropin).unwrap();

        assert_eq!(path, dir.join("bluetooth-override.conf"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), dropin);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reject_symlink_accepts_regular_and_missing_paths_and_reports_errors() {
        let dir = std::env::temp_dir().join(format!("seuil-setup-reject-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let regular = dir.join("regular");
        std::fs::write(&regular, b"ok").unwrap();

        reject_symlink(&regular).unwrap();
        reject_symlink(&dir.join("missing")).unwrap();
        assert!(reject_symlink(&regular.join("child")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_private_dir_rejects_symlinks_and_sets_owner_only_mode() {
        let dir = std::env::temp_dir().join(format!("seuil-setup-private-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("victim");
        std::fs::create_dir_all(&victim).unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&victim, &link).unwrap();

        assert!(ensure_private_dir(&link).is_err());

        let private = dir.join("private");
        ensure_private_dir(&private).unwrap();
        let mode = std::fs::metadata(&private).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
