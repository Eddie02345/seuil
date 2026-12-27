//! `seuil doctor`: read-only diagnostics for every runtime dependency.
//!
//! [FR-001|NFR-005] The blocking set is BlueZ reachability, adapter power, the
//! PipeWire socket, the credential store, and an observed CoC PSM. The advisory
//! set is the bluetoothd experimental flag, the user unit state, and SteamOS
//! detection. Each check prints one line and no probe aborts the run: a missing
//! tool or an unreachable bus becomes a line, not an error.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use bluer::{Adapter, AddressType};
use serde::Serialize;
use tokio::time::timeout;

use crate::auth::Credentials;
use crate::{Cli, auth, ble, config, status};

/// Upper bound on one probe that talks to D-Bus, BlueZ, or a helper tool.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Upper bound on the CoC connect probe. The L2CAP layer carries its own 10 s
/// timeout; doctor caps it lower so the whole run stays under 10 s.
const COC_TIMEOUT: Duration = Duration::from_secs(8);

/// PSM reported when the advertisement carries none. It is a reference value,
/// not a requirement: doctor reports the observed PSM and never asserts this.
const DEFAULT_PSM: u16 = ble::DEFAULT_COC;

/// Credential key file name, checked before `Credentials::load` so a missing
/// key is reported instead of silently regenerated.
const KEY_FILE: &str = "credentials.key";

/// Systemd user unit name.
const SERVICE: &str = "seuil.service";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Pass,
    Info,
    Warn,
    Fail,
}

/// One diagnostic line. Blocking lines can fail and set the exit code;
/// advisory lines only report.
struct CheckLine {
    blocking: bool,
    name: &'static str,
    status: Status,
    detail: String,
}

impl CheckLine {
    fn new(name: &'static str, blocking: bool, status: Status, detail: String) -> Self {
        Self {
            blocking,
            name,
            status,
            detail,
        }
    }

    fn pass(name: &'static str, detail: String) -> Self {
        Self::new(name, true, Status::Pass, detail)
    }

    fn fail(name: &'static str, detail: String) -> Self {
        Self::new(name, true, Status::Fail, detail)
    }

    fn info(name: &'static str, detail: String) -> Self {
        Self::new(name, false, Status::Info, detail)
    }

    fn warn(name: &'static str, detail: String) -> Self {
        Self::new(name, false, Status::Warn, detail)
    }

    fn tag(&self) -> &'static str {
        match self.status {
            Status::Pass => "pass",
            Status::Info => "info",
            Status::Warn => "warn",
            Status::Fail => "fail",
        }
    }
}

/// One check serialized for `seuil doctor --json`. [FR-050]
#[derive(Serialize)]
struct JsonCheck<'a> {
    blocking: bool,
    name: &'a str,
    status: &'a str,
    detail: &'a str,
}

/// Runs the checks and returns the process exit code.
///
/// 0 when every blocking check passes, 1 when a blocking check fails, 2 when
/// the check runner itself fails. [FR-001] [FR-050]
pub async fn run(cli: &Cli, json: bool) -> i32 {
    let outcome = if json {
        render_json(cli).await
    } else {
        render(cli).await
    };
    match outcome {
        Ok(failed) => {
            if failed {
                1
            } else {
                0
            }
        }
        Err(error) => {
            if json {
                let mut chain = error.chain();
                let subsystem = chain
                    .next()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "doctor check runner".to_string());
                let cause = chain.next().map(ToString::to_string).unwrap_or_default();
                let combined = if cause.is_empty() {
                    subsystem
                } else {
                    format!("{subsystem}: {cause}")
                };
                eprintln!("{}", internal_error_line(&combined));
            } else {
                eprintln!("fail  doctor          internal error: {error:#}");
            }
            2
        }
    }
}

fn internal_error_line(text: &str) -> String {
    let cleaned = text
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    let redacted = cleaned
        .split_whitespace()
        .map(|token| {
            if token.contains("ms-app://")
                || token.contains("https://")
                || token.contains("http://")
            {
                "[redacted-url]"
            } else {
                token
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let line: String = redacted.chars().take(400).collect();
    if line.is_empty() {
        "internal error: doctor check runner".to_string()
    } else {
        format!("internal error: {line}")
    }
}

/// Collects and prints the checks; returns whether a blocking check failed.
async fn render(cli: &Cli) -> Result<bool> {
    let lines = collect(cli).await?;
    let failed = has_blocking_failure(&lines);

    let mut out = std::io::stdout().lock();
    for line in &lines {
        writeln!(out, "{:<4}  {:<14}  {}", line.tag(), line.name, line.detail)?;
    }
    out.flush()?;
    Ok(failed)
}

/// Collects and prints the checks as one JSON array. [FR-050]
async fn render_json(cli: &Cli) -> Result<bool> {
    let lines = collect(cli).await.context("doctor check runner")?;
    let failed = has_blocking_failure(&lines);
    let items: Vec<JsonCheck<'_>> = lines
        .iter()
        .map(|line| JsonCheck {
            blocking: line.blocking,
            name: line.name,
            status: line.tag(),
            detail: &line.detail,
        })
        .collect();
    let payload = serde_json::to_string(&items).context("doctor JSON serializer")?;
    let mut out = std::io::stdout().lock();
    writeln!(out, "{payload}").context("doctor stdout")?;
    out.flush().context("doctor stdout")?;
    Ok(failed)
}

fn has_blocking_failure(lines: &[CheckLine]) -> bool {
    lines
        .iter()
        .any(|line| line.blocking && line.status == Status::Fail)
}

async fn collect(cli: &Cli) -> Result<Vec<CheckLine>> {
    let (bluez_line, adapter) = probe_bluez(cli).await;
    let mut lines = Vec::with_capacity(8);
    lines.push(bluez_line);
    lines.push(probe_adapter(cli, adapter.as_ref()).await);
    lines.push(probe_pipewire());
    lines.push(probe_credentials());
    lines.push(probe_psm(cli, adapter.as_ref()).await);
    lines.push(probe_experimental());
    lines.push(probe_user_unit().await);
    lines.push(probe_steamos());
    Ok(lines)
}

/// Checks the system bus and reports whether the adapter is present.
async fn probe_bluez(cli: &Cli) -> (CheckLine, Option<Adapter>) {
    let session = match timeout(PROBE_TIMEOUT, bluer::Session::new()).await {
        Ok(Ok(session)) => session,
        Ok(Err(error)) => {
            return (
                CheckLine::fail(
                    "bluez",
                    format!(
                        "org.bluez is not reachable on the system bus: {error}; start it: \
                         sudo systemctl start bluetooth"
                    ),
                ),
                None,
            );
        }
        Err(_) => {
            return (
                CheckLine::fail(
                    "bluez",
                    format!(
                        "no system-bus answer within {PROBE_TIMEOUT:?}; restart bluetoothd: \
                         sudo systemctl restart bluetooth"
                    ),
                ),
                None,
            );
        }
    };

    match session.adapter(&cli.adapter) {
        Ok(adapter) => (
            CheckLine::pass("bluez", "org.bluez is reachable on the system bus".into()),
            Some(adapter),
        ),
        Err(error) => (
            CheckLine::fail(
                "bluez",
                format!(
                    "org.bluez is reachable but adapter {} is missing ({error}); pass --adapter",
                    cli.adapter
                ),
            ),
            None,
        ),
    }
}

/// Checks that the configured adapter exists and is powered.
async fn probe_adapter(cli: &Cli, adapter: Option<&Adapter>) -> CheckLine {
    let Some(adapter) = adapter else {
        return CheckLine::fail(
            "adapter",
            format!(
                "{} could not be checked because BlueZ is unreachable; fix the bluez line \
                 first (start bluetoothd: sudo systemctl start bluetooth)",
                cli.adapter
            ),
        );
    };
    match timeout(PROBE_TIMEOUT, adapter.is_powered()).await {
        Ok(Ok(true)) => CheckLine::pass("adapter", format!("{} is powered on", cli.adapter)),
        Ok(Ok(false)) => CheckLine::fail(
            "adapter",
            format!(
                "{} is powered off; run `bluetoothctl power on`",
                cli.adapter
            ),
        ),
        Ok(Err(error)) => CheckLine::fail(
            "adapter",
            format!(
                "could not read Powered for {}: {error}; restart bluetoothd: \
                 sudo systemctl restart bluetooth",
                cli.adapter
            ),
        ),
        Err(_) => CheckLine::fail(
            "adapter",
            format!(
                "{} did not answer within {PROBE_TIMEOUT:?}; restart bluetoothd",
                cli.adapter
            ),
        ),
    }
}

/// Checks the PipeWire socket and reports the audio probe tools in the detail.
fn probe_pipewire() -> CheckLine {
    let tools = audio_tools_detail();
    let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") else {
        return CheckLine::fail(
            "pipewire",
            format!("XDG_RUNTIME_DIR is unset, so the PipeWire socket cannot be located; {tools}"),
        );
    };
    let socket = Path::new(&runtime).join("pipewire-0");
    if socket.exists() {
        CheckLine::pass(
            "pipewire",
            format!("socket {} present; {tools}", socket.display()),
        )
    } else {
        CheckLine::fail(
            "pipewire",
            format!(
                "socket {} is missing; start PipeWire in this user session; {tools}",
                socket.display()
            ),
        )
    }
}

fn audio_tools_detail() -> String {
    let pactl = if command_available("pactl") {
        "pactl present"
    } else {
        "pactl missing (PipeWire stream detection degraded)"
    };
    let playerctl = if command_available("playerctl") {
        "playerctl present"
    } else {
        "playerctl missing (MPRIS detection degraded)"
    };
    format!("{pactl}, {playerctl}")
}

/// Checks that both credential files exist and load.
fn probe_credentials() -> CheckLine {
    let path = auth::credentials_path();
    let key = path
        .parent()
        .map(|dir| dir.join(KEY_FILE))
        .unwrap_or_else(|| Path::new(KEY_FILE).to_path_buf());

    if !path.exists() {
        return CheckLine::fail(
            "credentials",
            format!(
                "{} is missing; run `seuil setup` in Desktop Mode",
                path.display()
            ),
        );
    }
    if !key.exists() {
        return CheckLine::fail(
            "credentials",
            format!(
                "{} is missing; re-enroll with `seuil setup --reauth` in Desktop Mode",
                key.display()
            ),
        );
    }

    match Credentials::load() {
        Ok(Some(credentials)) if !credentials.account_key.is_empty() => {
            CheckLine::pass("credentials", format!("loaded {}", path.display()))
        }
        Ok(_) => CheckLine::fail(
            "credentials",
            format!(
                "{} carries no account key; run `seuil setup` in Desktop Mode",
                path.display()
            ),
        ),
        Err(error) => CheckLine::fail(
            "credentials",
            format!(
                "{} could not be loaded: {error}; run `seuil setup --reauth` in Desktop Mode",
                path.display()
            ),
        ),
    }
}

/// Strips C0/C1 control characters (including ESC) from a device-controlled
/// string before embedding it in a diagnostic line.
fn sanitize_terminal_text(raw: &str) -> String {
    raw.chars()
        .filter(|character| !character.is_control())
        .collect()
}

/// Builds the failure line for a configured phone that is not a Bluetooth address.
fn psm_invalid_address_line(phone: &str) -> CheckLine {
    let shown_phone = sanitize_terminal_text(phone);
    CheckLine::fail(
        "coc-psm",
        format!(
            "configured phone address {shown_phone} is not a Bluetooth address; rerun `seuil setup`"
        ),
    )
}

/// Builds the failure line for an advertisement carrying no type-1 PSM.
fn psm_missing_advertisement_line(phone: &str) -> CheckLine {
    let shown_phone = sanitize_terminal_text(phone);
    CheckLine::fail(
        "coc-psm",
        format!(
            "no type-1 PSM in the latest advertisement from {shown_phone}; keep the phone \
             unlocked and the Continuity service running"
        ),
    )
}

/// Builds the failure line for an advertisement read that timed out.
fn psm_timeout_line(phone: &str) -> CheckLine {
    let shown_phone = sanitize_terminal_text(phone);
    CheckLine::fail(
        "coc-psm",
        format!(
            "timed out after {PROBE_TIMEOUT:?} reading the advertisement from {shown_phone}; \
             keep the phone unlocked and near this machine"
        ),
    )
}

/// Reports the PSM observed in the phone's advertisement and probes the CoC.
async fn probe_psm(cli: &Cli, adapter: Option<&Adapter>) -> CheckLine {
    let Some(adapter) = adapter else {
        return CheckLine::fail(
            "coc-psm",
            "not checked: no BlueZ adapter; fix the adapter check first (restart bluetoothd \
             or verify the adapter name)"
                .into(),
        );
    };
    let Some(phone) = phone_address(cli) else {
        return CheckLine::fail(
            "coc-psm",
            "no phone address; run `seuil setup` in Desktop Mode or pass --phone".into(),
        );
    };
    let address = match phone.parse::<bluer::Address>() {
        Ok(address) => address,
        Err(_) => return psm_invalid_address_line(&phone),
    };

    let keys = ble::scanning_keys(fingerprint(cli).as_deref());
    let observed = timeout(
        PROBE_TIMEOUT,
        ble::read_phone_coc_psm(adapter, &address, &keys),
    )
    .await;
    let psm = match observed {
        Ok(Some(psm)) => psm,
        Ok(None) => return psm_missing_advertisement_line(&phone),
        Err(_) => return psm_timeout_line(&phone),
    };

    let device = adapter.device(address).ok();
    let channel_active = crate::ble::daemon_channel_active();
    probe_observed_psm(
        psm,
        channel_active,
        COC_TIMEOUT,
        PROBE_TIMEOUT,
        device.as_ref().map(|device| || device.address_type()),
        |address_type| async move {
            ble::l2cap::connect_l2cap_coc(&phone, address_type, psm)
                .await
                .map(drop)
                .map_err(|error| format!("{error:#}"))
        },
    )
    .await
}

/// Finishes the coc-psm check after a PSM has been observed, taking the
/// address-type lookup and connect operation as seams.
///
/// [FR-029] An active daemon channel passes with an active-channel note and
/// runs neither lookup nor the second connect probe.
async fn probe_observed_psm<A, AFut, C, CFut>(
    psm: u16,
    daemon_channel_active: bool,
    probe_timeout: Duration,
    lookup_timeout: Duration,
    address_lookup: Option<A>,
    connect: C,
) -> CheckLine
where
    A: FnOnce() -> AFut,
    AFut: std::future::Future<Output = std::result::Result<AddressType, bluer::Error>>,
    C: FnOnce(AddressType) -> CFut,
    CFut: std::future::Future<Output = std::result::Result<(), String>>,
{
    probe_coc_result(psm, daemon_channel_active, probe_timeout, || async {
        let address_type = resolve_address_type(address_lookup, lookup_timeout).await;
        connect(address_type).await
    })
    .await
}

/// Resolves the configured phone's advertised address type, defaulting to LE
/// public when BlueZ cannot answer within `lookup_timeout`. [FR-029]
async fn resolve_address_type<F, Fut>(lookup: Option<F>, lookup_timeout: Duration) -> AddressType
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = std::result::Result<AddressType, bluer::Error>>,
{
    let Some(lookup) = lookup else {
        return AddressType::LePublic;
    };
    timeout(lookup_timeout, lookup())
        .await
        .ok()
        .and_then(|result| result.ok())
        .unwrap_or(AddressType::LePublic)
}

/// Finishes the coc-psm check after a PSM has been observed.
///
/// [FR-029] An active daemon channel passes with an active-channel note and
/// skips the connect probe. Without an active channel, a successful probe
/// passes and a failed or timed-out probe is a blocking failure naming it.
async fn probe_coc_result<F, Fut>(
    psm: u16,
    daemon_channel_active: bool,
    probe_timeout: Duration,
    connect: F,
) -> CheckLine
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = std::result::Result<(), String>>,
{
    if daemon_channel_active {
        return CheckLine::pass(
            "coc-psm",
            format!(
                "observed PSM {psm:#06x} (default constant {DEFAULT_PSM}); daemon channel is active"
            ),
        );
    }
    match timeout(probe_timeout, connect()).await {
        Ok(Ok(())) => CheckLine::pass(
            "coc-psm",
            format!(
                "observed PSM {psm:#06x} (default constant {DEFAULT_PSM}); CoC connect succeeded"
            ),
        ),
        Ok(Err(error)) => CheckLine::fail(
            "coc-psm",
            format!(
                "observed PSM {psm:#06x} (default constant {DEFAULT_PSM}); CoC connect failed: {error}"
            ),
        ),
        Err(_) => CheckLine::fail(
            "coc-psm",
            format!(
                "observed PSM {psm:#06x} (default constant {DEFAULT_PSM}); CoC connect timed out after {probe_timeout:?}"
            ),
        ),
    }
}

/// Reports whether bluetoothd runs the experimental interfaces and whether the
/// optional drop-in is installed. Advisory only: BlueZ experimental mode
/// (`-E` or `--experimental`) is required for the extended advertising and
/// scan-response carriers, while the 22-byte base-payload fallback remains
/// valid without it.
fn probe_experimental() -> CheckLine {
    let dropin = if Path::new(crate::setup::BLUEZ_DROPIN_PATH).exists() {
        "drop-in present"
    } else {
        "drop-in absent"
    };
    let sdp = if command_available("sdptool") {
        "sdptool present"
    } else {
        "sdptool missing, phone SDP check skipped"
    };
    let guidance = "BlueZ experimental mode (`-E` or `--experimental`) is required for the extended \
                    advertising and scan-response carriers; the 22-byte base-payload \
                    fallback remains valid without it";
    experimental_line(dropin, sdp, bluetoothd_experimental(), guidance)
}

/// Formats the advisory experimental-mode line for the observed bluetoothd state.
fn experimental_line(
    dropin: &str,
    sdp: &str,
    experimental: Option<bool>,
    guidance: &str,
) -> CheckLine {
    let mode = match experimental {
        Some(true) => "bluetoothd runs with --experimental",
        Some(false) => "bluetoothd runs without --experimental",
        None => "bluetoothd command line not readable",
    };
    CheckLine::info(
        "experimental",
        format!("{dropin}; {sdp}; {mode}; {guidance}"),
    )
}

fn bluetoothd_experimental() -> Option<bool> {
    let entries = std::fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let args: Vec<&[u8]> = raw
            .split(|byte| *byte == 0)
            .filter(|arg| !arg.is_empty())
            .collect();
        let Some(program) = args.first() else {
            continue;
        };
        if !program.ends_with(b"bluetoothd") {
            continue;
        }
        return Some(
            args[1..]
                .iter()
                .any(|arg| *arg == b"-E" || *arg == b"--experimental"),
        );
    }
    None
}

async fn systemctl_state(verb: &str) -> std::result::Result<(bool, String), String> {
    let output = timeout(
        Duration::from_secs(2),
        tokio::process::Command::new("systemctl")
            .args(["--user", verb, SERVICE])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "systemctl did not answer within 2 s; is the user manager running?".to_string())?
    .map_err(|error| format!("could not run systemctl: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let state = if stdout.is_empty() {
        String::from_utf8_lossy(&output.stderr).trim().to_string()
    } else {
        stdout
    };
    Ok((output.status.success(), state))
}

fn runtime_status_suffix() -> String {
    let Some(runtime) = status::read_runtime_status() else {
        return String::new();
    };
    if !runtime.is_live(status::RuntimeStatus::now_secs()) {
        return String::new();
    }
    format!(
        "; runtime: audio={} owner={} advertiser={} carrier={} phone_channels={} (run `seuil status`)",
        runtime.audio,
        if runtime.buds_owned { "yes" } else { "no" },
        if runtime.advertiser_registered {
            "registered"
        } else {
            "cleared"
        },
        runtime.advertiser_carrier.as_deref().unwrap_or("none"),
        runtime.command_channels
    )
}

async fn probe_user_unit() -> CheckLine {
    if !command_available("systemctl") {
        return CheckLine::warn(
            "user-unit",
            format!("systemctl is not installed; cannot read whether {SERVICE} is enabled"),
        );
    }
    let enabled = systemctl_state("is-enabled").await;
    let active = systemctl_state("is-active").await;
    match (enabled, active) {
        (Ok((enabled_ok, enabled_state)), Ok((active_ok, active_state))) => {
            if active_ok {
                let enablement = if enabled_ok {
                    enabled_state
                } else {
                    format!("enabled={enabled_state}")
                };
                CheckLine::pass(
                    "user-unit",
                    format!(
                        "{SERVICE} is {active_state} ({enablement}){}",
                        runtime_status_suffix()
                    ),
                )
            } else if enabled_ok {
                CheckLine::warn(
                    "user-unit",
                    format!(
                        "{SERVICE} is enabled but not active ({active_state}); start it with                          `systemctl --user start {SERVICE}` and inspect                          `journalctl --user -u {SERVICE} -n 100 --no-pager`{}",
                        runtime_status_suffix()
                    ),
                )
            } else {
                CheckLine::warn(
                    "user-unit",
                    format!(
                        "{SERVICE} is not enabled ({enabled_state}); run `seuil setup` in Desktop Mode"
                    ),
                )
            }
        }
        (Err(error), _) | (_, Err(error)) => CheckLine::warn("user-unit", error),
    }
}

/// Reports SteamOS/Steam Deck detection. Advisory only.
fn probe_steamos() -> CheckLine {
    let os_release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let steamos = os_release.lines().any(|line| {
        let line = line.trim().to_ascii_lowercase();
        (line.starts_with("id=") || line.starts_with("id_like=")) && line.contains("steamos")
    });
    let deck = std::fs::read_to_string("/sys/devices/virtual/dmi/id/product_name")
        .map(|name| {
            let name = name.to_ascii_lowercase();
            name.contains("jupiter") || name.contains("galileo")
        })
        .unwrap_or(false);

    if steamos || deck {
        CheckLine::info(
            "steamos",
            "SteamOS/Steam Deck detected; install under $HOME and run setup in Desktop Mode".into(),
        )
    } else {
        CheckLine::info(
            "steamos",
            "not detected; a generic Linux install applies".into(),
        )
    }
}

/// Resolves the phone address from the flag, config.toml, or the enrolled
/// account device list.
fn phone_address(cli: &Cli) -> Option<String> {
    if !cli.phone.is_empty() {
        return Some(cli.phone.clone());
    }
    let file = config::load();
    if let Some(phone) = file.phone_mac {
        return Some(phone);
    }
    let credentials = Credentials::load().ok().flatten();
    config::discover_phone(credentials.as_ref())
}

/// Reads the account fingerprint used to deobfuscate the advertisement.
fn fingerprint(cli: &Cli) -> Option<Vec<u8>> {
    if let Some(value) = cli.account_fingerprint.as_deref()
        && let Ok(bytes) = hex::decode(value)
        && !bytes.is_empty()
    {
        return Some(bytes);
    }
    let credentials = Credentials::load().ok().flatten()?;
    let bytes = hex::decode(credentials.user_fingerprint).ok()?;
    if bytes.is_empty() { None } else { Some(bytes) }
}

/// Reports whether `name` resolves to an executable on `PATH` without running
/// it, so a probe never hangs on a tool that is merely slow.
pub fn command_available(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let candidate = dir.join(name);
        std::fs::metadata(&candidate)
            .map(|metadata| metadata.is_file() && is_executable(&metadata))
            .unwrap_or(false)
    })
}

fn is_executable(metadata: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[tokio::test]
    async fn active_daemon_channel_passes_without_a_second_probe() {
        let looked_up = Cell::new(false);
        let probed = Cell::new(false);
        let line = probe_observed_psm(
            0x0081,
            true,
            COC_TIMEOUT,
            PROBE_TIMEOUT,
            Some(|| {
                looked_up.set(true);
                std::future::ready(Ok::<AddressType, bluer::Error>(AddressType::LePublic))
            }),
            |_| {
                probed.set(true);
                async { Ok::<(), String>(()) }
            },
        )
        .await;

        assert!(
            !looked_up.get(),
            "the address lookup must be skipped when the channel is active"
        );
        assert!(!probed.get(), "the second connect probe must be skipped");
        assert_eq!(line.status, Status::Pass);
        assert!(line.blocking);
        assert!(line.detail.contains("observed PSM 0x0081"));
        assert!(line.detail.contains("default constant 128"));
        assert!(line.detail.contains("daemon channel is active"));
    }

    #[tokio::test]
    async fn connect_success_passes_without_an_active_channel() {
        let line = probe_observed_psm(
            0x0080,
            false,
            COC_TIMEOUT,
            PROBE_TIMEOUT,
            Some(|| std::future::ready(Ok::<AddressType, bluer::Error>(AddressType::LeRandom))),
            |address_type| async move {
                assert!(matches!(address_type, AddressType::LeRandom));
                Ok::<(), String>(())
            },
        )
        .await;

        assert_eq!(line.status, Status::Pass);
        assert!(line.blocking);
        assert!(line.detail.contains("CoC connect succeeded"));
        assert!(!line.detail.contains("daemon channel is active"));
    }

    #[tokio::test]
    async fn connect_failure_without_an_active_channel_is_blocking() {
        let line = probe_observed_psm(
            0x0080,
            false,
            COC_TIMEOUT,
            PROBE_TIMEOUT,
            Some(|| std::future::ready(Ok::<AddressType, bluer::Error>(AddressType::LePublic))),
            |_| async { Err("connection refused".to_string()) },
        )
        .await;

        assert_eq!(line.status, Status::Fail);
        assert!(line.blocking);
        assert!(
            line.detail
                .contains("CoC connect failed: connection refused")
        );
    }

    #[tokio::test]
    async fn connect_timeout_without_an_active_channel_is_blocking() {
        let timeout = Duration::from_millis(20);
        let line = probe_observed_psm(
            0x0080,
            false,
            timeout,
            PROBE_TIMEOUT,
            Some(|| std::future::ready(Ok::<AddressType, bluer::Error>(AddressType::LePublic))),
            |_| async { std::future::pending::<std::result::Result<(), String>>().await },
        )
        .await;

        assert_eq!(line.status, Status::Fail);
        assert!(line.blocking);
        assert!(line.detail.contains("CoC connect timed out after 20ms"));
    }

    type AddressLookup = fn() -> std::future::Ready<std::result::Result<AddressType, bluer::Error>>;

    #[tokio::test]
    async fn missing_device_falls_back_to_le_public() {
        let lookup: Option<AddressLookup> = None;
        assert!(matches!(
            resolve_address_type(lookup, Duration::from_millis(20)).await,
            AddressType::LePublic
        ));
    }

    #[tokio::test]
    async fn address_type_lookup_uses_the_reported_type() {
        let lookup = Some(|| std::future::ready(Ok(AddressType::LeRandom)));
        assert!(matches!(
            resolve_address_type(lookup, Duration::from_millis(20)).await,
            AddressType::LeRandom
        ));
    }

    #[tokio::test]
    async fn address_type_lookup_timeout_falls_back_to_le_public() {
        let lookup = Some(|| async {
            std::future::pending::<std::result::Result<AddressType, bluer::Error>>().await
        });
        assert!(matches!(
            resolve_address_type(lookup, Duration::from_millis(20)).await,
            AddressType::LePublic
        ));
    }

    #[test]
    fn sanitize_terminal_text_strips_c0_c1_controls_and_escape() {
        let cleaned = sanitize_terminal_text("A\x00B\x1b[31mC\x7fD\u{0085}E\tF\nG café 🦀");
        assert_eq!(cleaned, "AB[31mCDEFG café 🦀");
        assert!(!cleaned.chars().any(char::is_control));
        assert!(!cleaned.contains('\u{1b}'));
        assert!(cleaned.contains("café 🦀"));
    }

    #[test]
    fn sanitize_terminal_text_leaves_printable_unicode_unchanged() {
        assert_eq!(sanitize_terminal_text("phone AA:BB:CC"), "phone AA:BB:CC");
        assert_eq!(sanitize_terminal_text("日本語 ✨"), "日本語 ✨");
        assert_eq!(sanitize_terminal_text(""), "");
    }

    #[test]
    fn psm_invalid_address_line_sanitizes_phone() {
        let line = psm_invalid_address_line("not-a-mac\x1b[31m\u{0085}");
        assert_eq!(line.status, Status::Fail);
        assert!(line.blocking);
        assert!(
            line.detail.contains(
                "configured phone address not-a-mac[31m is not a Bluetooth address; rerun `seuil setup`"
            ),
            "unexpected detail: {}",
            line.detail
        );
        assert!(!line.detail.chars().any(char::is_control));
    }

    #[test]
    fn psm_missing_advertisement_line_sanitizes_phone() {
        let line = psm_missing_advertisement_line("AA:BB\x00:CC:DD:EE:FF");
        assert_eq!(line.status, Status::Fail);
        assert!(line.blocking);
        assert!(
            line.detail.contains(
                "no type-1 PSM in the latest advertisement from AA:BB:CC:DD:EE:FF; keep the phone \
                 unlocked and the Continuity service running"
            ),
            "unexpected detail: {}",
            line.detail
        );
        assert!(!line.detail.chars().any(char::is_control));
    }

    #[test]
    fn psm_timeout_line_sanitizes_phone() {
        let line = psm_timeout_line("AA:BB\x1b\u{009b}:CC:DD:EE:FF");
        assert_eq!(line.status, Status::Fail);
        assert!(line.blocking);
        assert!(
            line.detail.contains(
                "timed out after 3s reading the advertisement from AA:BB:CC:DD:EE:FF; keep the phone \
                 unlocked and near this machine"
            ),
            "unexpected detail: {}",
            line.detail
        );
        assert!(!line.detail.chars().any(char::is_control));
    }

    #[test]
    fn experimental_line_reports_all_three_bluetoothd_states() {
        let guidance = "BlueZ experimental mode (`-E` or `--experimental`) is required for the \
                        extended advertising and scan-response carriers; the 22-byte base-payload \
                        fallback remains valid without it";

        let enabled = experimental_line("drop-in present", "sdptool present", Some(true), guidance);
        assert_eq!(enabled.status, Status::Info);
        assert!(!enabled.blocking);
        assert!(enabled.detail.contains("drop-in present"));
        assert!(enabled.detail.contains("sdptool present"));
        assert!(
            enabled
                .detail
                .contains("bluetoothd runs with --experimental")
        );
        assert!(enabled.detail.contains(guidance));

        let disabled = experimental_line(
            "drop-in absent",
            "sdptool missing, phone SDP check skipped",
            Some(false),
            guidance,
        );
        assert_eq!(disabled.status, Status::Info);
        assert!(!disabled.blocking);
        assert!(disabled.detail.contains("drop-in absent"));
        assert!(
            disabled
                .detail
                .contains("sdptool missing, phone SDP check skipped")
        );
        assert!(
            disabled
                .detail
                .contains("bluetoothd runs without --experimental")
        );
        assert!(disabled.detail.contains(guidance));

        let unknown = experimental_line("drop-in present", "sdptool present", None, guidance);
        assert_eq!(unknown.status, Status::Info);
        assert!(!unknown.blocking);
        assert!(
            unknown
                .detail
                .contains("bluetoothd command line not readable")
        );
        assert!(unknown.detail.contains(guidance));
    }
}
