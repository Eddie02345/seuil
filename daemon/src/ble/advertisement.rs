//! Capability-aware BLE advertisement budgets, carrier selection, and
//! registration supervision.
//!
//! [FR-042] Legacy advertising data must stay within 31 bytes total including
//! Flags AD and manufacturer AD overhead, and a legacy manufacturer payload
//! must stay within 24 bytes with Flags present. Scan response data omits Flags
//! AD and its manufacturer AD entry must stay within 31 bytes.
//! [FR-043] Carrier order is extended advertising, then BlueZ scan response,
//! then the 22-byte base payload with a warning. Experimental
//! `ScanResponseManufacturerData` and `SecondaryChannel` properties are used
//! only when the support-confirmation predicate confirms them.
//! [FR-044] Backoff retries apply only to transient registration collisions;
//! payload-size, capability, and unknown rejections advance carriers without a
//! retry loop, and adapter-not-ready reports failure without advancing.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::fmt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use tokio::sync::Mutex;
use tracing::{debug, error, info, warn};

use crate::auth::ble_keys::BleKeyDerivation;
use crate::protocol::{AudioState, SAMSUNG_COMPANY_ID};

use super::{
    AdvUpdate, BudsAdRecord, DEFAULT_COC, DEVICE_KIND_PHONE, build_mcf_advertisement_with_account,
    build_mcf_base_advertisement_with_account,
};

/// Legacy advertising data limit including Flags AD and manufacturer AD header.
pub const LEGACY_ADV_MAX_LEN: usize = 31;
/// Single legacy manufacturer-data payload limit when Flags AD is present.
pub const LEGACY_MANUFACTURER_PAYLOAD_MAX_LEN: usize = 24;
/// Scan response data limit; Flags AD is omitted.
pub const SCAN_RESPONSE_MAX_LEN: usize = 31;
/// Flags AD structure length (`02 01 06`).
pub const FLAGS_AD_LEN: usize = 3;
/// Manufacturer AD header: length, type, 2-byte company id.
pub const MANUFACTURER_AD_HEADER_LEN: usize = 4;
/// Length of the 22-byte Samsung MCF base manufacturer payload.
#[allow(dead_code)] // Public budget constant used by tests and diagnostics.
pub const BASE_PAYLOAD_LEN: usize = 22;
/// Length of the 26-byte full Samsung MCF payload including the type-3 record.
pub const FULL_PAYLOAD_LEN: usize = 26;
/// Scan response AD entry for the complete full envelope.
pub const SCAN_RESPONSE_FULL_ENTRY_LEN: usize = MANUFACTURER_AD_HEADER_LEN + FULL_PAYLOAD_LEN;

/// BlueZ error names classified by the retry-scope contract. [FR-044]
pub const ERR_ALREADY_EXISTS: &str = "org.bluez.Error.AlreadyExists";
pub const ERR_IN_PROGRESS: &str = "org.bluez.Error.InProgress";
pub const ERR_INVALID_ARGUMENTS: &str = "org.bluez.Error.InvalidArguments";
pub const ERR_DBUS_INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
pub const ERR_NOT_SUPPORTED: &str = "org.bluez.Error.NotSupported";
pub const ERR_NOT_PERMITTED: &str = "org.bluez.Error.NotPermitted";
pub const ERR_NOT_READY: &str = "org.bluez.Error.NotReady";

/// BlueZ advertising manager D-Bus interface on the adapter object. [FR-042]
pub const LE_ADVERTISING_MANAGER_INTERFACE: &str = "org.bluez.LEAdvertisingManager1";

/// BlueZ adapter object path (`/org/bluez/hciN`) that owns the advertising
/// manager interface. [FR-042]
pub fn advertising_manager_path(adapter_name: &str) -> String {
    format!("/org/bluez/{adapter_name}")
}

/// Experimental `org.bluez.LEAdvertisement1` properties. [FR-043]
pub const SECONDARY_CHANNEL_PROPERTY: &str = "SecondaryChannel";
pub const SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY: &str = "ScanResponseManufacturerData";

/// D-Bus error name returned when an optional BlueZ property is unknown.
const UNKNOWN_PROPERTY_ERROR: &str = "org.freedesktop.DBus.Error.UnknownProperty";

/// Requirement key for the optional `SupportedSecondaryChannels` property.
const SUPPORTED_SECONDARY_CHANNELS_PROPERTY: &str = "SupportedSecondaryChannels";

/// Known bluetoothd executable paths probed after `/proc/<pid>` candidates.
/// [FR-042][NFR-011]
const KNOWN_BLUETOOTHD_PATHS: &[&str] = &[
    "/usr/libexec/bluetooth/bluetoothd",
    "/usr/lib/bluetooth/bluetoothd",
    "/usr/sbin/bluetoothd",
];

/// Two-second timeout for each bluetoothd `--version` candidate probe,
/// `GetConnectionUnixProcessID`, property read, and `GetAll` query.
const BLUETOOTHD_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Redacted error name reported when a capability property read times out.
const CAPABILITY_PROBE_TIMEOUT_ERROR: &str = "capability_probe_timeout";

/// Initial delay for transient-collision retries under the existing policy.
pub const REGISTRATION_BACKOFF_START: Duration = Duration::from_secs(1);
/// Maximum delay for transient-collision retries.
pub const REGISTRATION_BACKOFF_MAX: Duration = Duration::from_secs(60);

/// Runtime evidence about the running BlueZ daemon used for experimental
/// carrier confirmation. [FR-042][FR-043]
///
/// Installed D-Bus XML presence is recorded only as inconclusive evidence; the
/// running bluetoothd PID, version, and experimental mode are collected from
/// the `org.bluez` bus name, `/proc`, ordered `/proc`, known-path, and `PATH`
/// executable candidates, and their `--version` stdout. Unreadable evidence
/// maps to conservative defaults.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimeBlueZEvidence {
    pub bluetoothd_pid: Option<u32>,
    pub bluetoothd_version: Option<String>,
    /// Winning bluetoothd candidate stage label, or `None` when unresolved.
    pub bluetoothd_candidate: Option<String>,
    /// Redacted reason token set only after every candidate failed.
    pub version_unavailable_reason: Option<String>,
    pub experimental_mode: bool,
    pub installed_xml_files_present: bool,
}

/// BlueZ adapter advertising capabilities probed before registration.
///
/// [FR-042] The parsed adapter capabilities and runtime BlueZ evidence feed the
/// explicit support-confirmation predicate for the experimental properties.
/// BlueZ 5.83 availability remains `[NEEDS VALIDATION]`; unconfirmed support
/// treats the experimental carrier as unavailable.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SupportedCapabilities {
    pub max_adv_len: u8,
    pub max_scn_rsp_len: u8,
    pub supported_secondary_channels: Vec<String>,
    pub optional_property_missing: bool,
    /// Preserved D-Bus error name when the optional property was treated as absent.
    pub optional_property_error_name: Option<String>,
    /// Whether `GetAll` reported the optional property key, when `GetAll` ran.
    pub optional_property_get_all_key_present: Option<bool>,
    pub runtime_evidence: RuntimeBlueZEvidence,
}

/// Recorded capability profile used for carrier selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityProfile {
    pub capabilities: SupportedCapabilities,
    pub query_succeeded: bool,
    pub experimental_mode_enabled: bool,
    pub secondary_channel_confirmed: bool,
    pub scan_response_manufacturer_data_confirmed: bool,
    pub extended_advertising_available: bool,
    pub scan_response_available: bool,
}

impl CapabilityProfile {
    /// Conservative profile used when the capability query fails. [NFR-011]
    pub fn conservative() -> Self {
        Self {
            capabilities: SupportedCapabilities {
                max_adv_len: LEGACY_ADV_MAX_LEN as u8,
                max_scn_rsp_len: 0,
                supported_secondary_channels: Vec::new(),
                optional_property_missing: false,
                optional_property_error_name: None,
                optional_property_get_all_key_present: None,
                runtime_evidence: RuntimeBlueZEvidence::default(),
            },
            query_succeeded: false,
            experimental_mode_enabled: false,
            secondary_channel_confirmed: false,
            scan_response_manufacturer_data_confirmed: false,
            extended_advertising_available: false,
            scan_response_available: false,
        }
    }

    /// Build a profile from a successful capability query. [FR-042][FR-043]
    pub fn from_capabilities(capabilities: SupportedCapabilities) -> Self {
        let evidence = &capabilities.runtime_evidence;
        let secondary_channel_confirmed = confirm_experimental_property(
            evidence.bluetoothd_version.as_deref(),
            evidence.experimental_mode,
            Some(capabilities.max_scn_rsp_len),
            &capabilities.supported_secondary_channels,
            SECONDARY_CHANNEL_PROPERTY,
        );
        let scan_response_manufacturer_data_confirmed = confirm_experimental_property(
            evidence.bluetoothd_version.as_deref(),
            evidence.experimental_mode,
            Some(capabilities.max_scn_rsp_len),
            &capabilities.supported_secondary_channels,
            SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY,
        );
        // [FR-043] The 33-byte extended packet (Flags AD, manufacturer AD
        // header, and the full 26-byte payload) must fit within MaxAdvLen.
        let extended_advertising_available = validate_extended_manufacturer_payload(
            AdvertisementCarrier::Extended,
            FULL_PAYLOAD_LEN,
            capabilities.max_adv_len,
        )
        .is_ok()
            && !capabilities.supported_secondary_channels.is_empty()
            && secondary_channel_confirmed;
        let scan_response_available = (capabilities.max_scn_rsp_len as usize)
            >= SCAN_RESPONSE_FULL_ENTRY_LEN
            && scan_response_manufacturer_data_confirmed;
        let experimental_mode_enabled = evidence.experimental_mode;
        Self {
            capabilities,
            query_succeeded: true,
            experimental_mode_enabled,
            secondary_channel_confirmed,
            scan_response_manufacturer_data_confirmed,
            extended_advertising_available,
            scan_response_available,
        }
    }
}

/// Parse a BlueZ version string such as `5.83` or `5.83.1`.
///
/// Every dot-separated component must be ASCII digits, with at least major and
/// minor components; suffixes and control characters are rejected.
pub fn parse_bluez_version(version: &str) -> Option<(u16, u16)> {
    let token = version.split_whitespace().last()?;
    let mut parts = token.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    if !is_numeric_version_component(major) || !is_numeric_version_component(minor) {
        return None;
    }
    if !parts.all(is_numeric_version_component) {
        return None;
    }
    Some((major.parse().ok()?, minor.parse().ok()?))
}

fn is_numeric_version_component(component: &str) -> bool {
    !component.is_empty() && component.bytes().all(|byte| byte.is_ascii_digit())
}

/// Extract the version token from bluetoothd `--version` stdout output.
///
/// The output comes from probing ordered `/proc/<pid>` candidates, known
/// bluetoothd paths, and `PATH` directories. Returns the trimmed last
/// whitespace token only when `parse_bluez_version` accepts it; empty or
/// unparseable output yields `None`.
pub fn parse_bluetoothd_version_output(output: &str) -> Option<String> {
    let token = output.split_whitespace().last()?;
    parse_bluez_version(token)?;
    Some(token.to_owned())
}

/// Whether bluetoothd's runtime command line enables BlueZ experimental mode.
///
/// Splits NUL-separated arguments, skips argv[0], and matches only exact `-E`
/// or `--experimental` arguments. Empty or unreadable cmdline maps to false.
pub fn experimental_flag_in_cmdline(cmdline: &[u8]) -> bool {
    cmdline
        .split(|byte| *byte == 0)
        .skip(1)
        .any(|argument| argument == b"-E" || argument == b"--experimental")
}

/// Origin stage of a bluetoothd version-probe candidate. [FR-042][NFR-011]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BluetoothdCandidateStage {
    ProcExe,
    ProcCmdline,
    KnownPath,
    Path,
}

impl BluetoothdCandidateStage {
    /// Redacted stage label safe for logs.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProcExe => "proc_exe",
            Self::ProcCmdline => "proc_cmdline",
            Self::KnownPath => "known_path",
            Self::Path => "path",
        }
    }
}

/// Accessible-candidate probe entry for the bluetoothd executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothdVersionCandidate {
    pub path: PathBuf,
    pub stage: BluetoothdCandidateStage,
}

/// Outcome of probing the ordered bluetoothd version candidates.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BluetoothdVersionProbe {
    pub version: Option<String>,
    pub candidate_path: Option<PathBuf>,
    pub candidate_stage: Option<BluetoothdCandidateStage>,
    pub attempted_stages: Vec<BluetoothdCandidateStage>,
    pub version_unavailable_reason: Option<String>,
}

/// Build the ordered bluetoothd version-probe candidates structurally.
///
/// [FR-042][NFR-011] Order: `/proc/<pid>/exe` readlink target, absolute
/// `/proc/<pid>/cmdline` argv[0], the known bluetoothd paths, then absolute
/// `PATH` directories (relative entries are omitted). Both `/proc/<pid>`
/// entries require a resolved PID. This seam performs no filesystem access;
/// existence and accessibility are decided when each candidate is probed.
pub fn bluetoothd_version_candidates(
    pid: Option<u32>,
    proc_exe_target: Option<&Path>,
    cmdline: Option<&[u8]>,
    path_env: Option<&OsStr>,
) -> Vec<BluetoothdVersionCandidate> {
    let mut candidates = Vec::new();
    if pid.is_some() {
        if let Some(target) = proc_exe_target {
            candidates.push(BluetoothdVersionCandidate {
                path: target.to_path_buf(),
                stage: BluetoothdCandidateStage::ProcExe,
            });
        }
        if let Some(argv0) = cmdline.and_then(|bytes| {
            let first = bytes.split(|byte| *byte == 0).next()?;
            std::str::from_utf8(first).ok()
        }) && argv0.starts_with('/')
        {
            candidates.push(BluetoothdVersionCandidate {
                path: PathBuf::from(argv0),
                stage: BluetoothdCandidateStage::ProcCmdline,
            });
        }
    }
    for path in KNOWN_BLUETOOTHD_PATHS {
        candidates.push(BluetoothdVersionCandidate {
            path: PathBuf::from(path),
            stage: BluetoothdCandidateStage::KnownPath,
        });
    }
    if let Some(path_env) = path_env {
        for directory in std::env::split_paths(path_env) {
            if directory.is_absolute() {
                candidates.push(BluetoothdVersionCandidate {
                    path: directory.join("bluetoothd"),
                    stage: BluetoothdCandidateStage::Path,
                });
            }
        }
    }
    candidates
}

/// Probe candidate executables in order and return the first parseable
/// numeric major.minor version. [FR-042][NFR-011]
///
/// Candidates must resolve to a canonical absolute regular executable that is
/// not group or world writable. Candidates that cannot be spawned, exit
/// non-zero, time out, emit empty or non-UTF-8 stdout, or yield unparseable
/// output are skipped. The redacted unavailable reason is set only after every
/// candidate fails.
#[allow(dead_code)] // Public probe seam used by tests.
pub async fn probe_bluetoothd_version_from_candidates(
    candidates: &[BluetoothdVersionCandidate],
    timeout: Duration,
) -> BluetoothdVersionProbe {
    probe_bluetoothd_version_from_candidates_for_owner(candidates, timeout, None).await
}

async fn probe_bluetoothd_version_from_candidates_for_owner(
    candidates: &[BluetoothdVersionCandidate],
    timeout: Duration,
    required_owner: Option<u32>,
) -> BluetoothdVersionProbe {
    let mut probe = BluetoothdVersionProbe::default();
    for candidate in candidates {
        if !probe.attempted_stages.contains(&candidate.stage) {
            probe.attempted_stages.push(candidate.stage);
        }
        let Some(stdout) =
            bluetoothd_version_stdout(&candidate.path, timeout, required_owner).await
        else {
            continue;
        };
        if let Some(version) = parse_bluetoothd_version_output(&stdout) {
            probe.version = Some(version);
            probe.candidate_path = Some(candidate.path.clone());
            probe.candidate_stage = Some(candidate.stage);
            return probe;
        }
    }
    probe.version_unavailable_reason = Some(if candidates.is_empty() {
        "no_candidates_available".to_owned()
    } else {
        "all_candidates_failed".to_owned()
    });
    probe
}

async fn secure_bluetoothd_executable(path: &Path, required_owner: Option<u32>) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let canonical = tokio::fs::canonicalize(path).await.ok()?;
    if !canonical.is_absolute() {
        return None;
    }
    let metadata = tokio::fs::metadata(&canonical).await.ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mode = metadata.permissions().mode();
    if mode & 0o111 == 0 || mode & 0o022 != 0 {
        return None;
    }
    if let Some(owner) = required_owner
        && metadata.uid() != owner
    {
        return None;
    }
    Some(canonical)
}

async fn bluetoothd_version_stdout(
    path: &Path,
    timeout: Duration,
    required_owner: Option<u32>,
) -> Option<String> {
    let executable = secure_bluetoothd_executable(path, required_owner).await?;
    let output = tokio::time::timeout(
        timeout,
        tokio::process::Command::new(executable)
            .arg("--version")
            .env_clear()
            .current_dir("/")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    if stdout.trim().is_empty() {
        return None;
    }
    Some(stdout)
}

/// Build runtime BlueZ evidence from probed process inputs. [FR-042]
pub fn runtime_bluez_evidence(
    bluetoothd_pid: Option<u32>,
    version_output: Option<&str>,
    cmdline: Option<&[u8]>,
    installed_xml_files_present: bool,
) -> RuntimeBlueZEvidence {
    RuntimeBlueZEvidence {
        bluetoothd_pid,
        bluetoothd_version: version_output.and_then(parse_bluetoothd_version_output),
        bluetoothd_candidate: None,
        version_unavailable_reason: None,
        experimental_mode: cmdline.is_some_and(experimental_flag_in_cmdline),
        installed_xml_files_present,
    }
}

/// Explicit support-confirmation predicate for experimental properties.
///
/// [FR-043] Confirmation requires all three runtime inputs: a parsed BlueZ
/// version at or above the 5.83 compatibility baseline, BlueZ experimental mode
/// enabled, and BlueZ-reported adapter capabilities for the requested property
/// (`MaxScnRspLen >= 30` for scan response, non-empty
/// `SupportedSecondaryChannels` for extended advertising). Installed XML file
/// presence is inconclusive and D-Bus acceptance of a property is not
/// confirmation.
pub fn confirm_experimental_property(
    bluetoothd_version: Option<&str>,
    experimental_mode: bool,
    max_scn_rsp_len: Option<u8>,
    supported_secondary_channels: &[String],
    property: &str,
) -> bool {
    let version_confirmed = bluetoothd_version
        .and_then(parse_bluez_version)
        .is_some_and(|(major, minor)| (major, minor) >= (5, 83));
    if !version_confirmed || !experimental_mode {
        return false;
    }
    match property {
        SECONDARY_CHANNEL_PROPERTY => !supported_secondary_channels.is_empty(),
        SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY => {
            max_scn_rsp_len.is_some_and(|len| len as usize >= SCAN_RESPONSE_FULL_ENTRY_LEN)
        }
        _ => false,
    }
}

/// Parse the required `SupportedCapabilities` dictionary entries.
///
/// [FR-042] `MaxAdvLen` and `MaxScnRspLen` must be present and carry a D-Bus
/// byte (`y`); a missing, empty, or wrong-typed entry fails the capability
/// query for both carriers.
pub fn parse_required_capabilities(
    properties: &HashMap<String, zbus::zvariant::OwnedValue>,
) -> Result<(u8, u8), CapabilityQueryError> {
    let max_adv_len = required_capability_byte(properties, "MaxAdvLen")?;
    let max_scn_rsp_len = required_capability_byte(properties, "MaxScnRspLen")?;
    Ok((max_adv_len, max_scn_rsp_len))
}

fn required_capability_byte(
    properties: &HashMap<String, zbus::zvariant::OwnedValue>,
    key: &str,
) -> Result<u8, CapabilityQueryError> {
    let Some(value) = properties.get(key) else {
        return Err(CapabilityQueryError::new(format!("invalid_{key}")));
    };
    match &**value {
        zbus::zvariant::Value::U8(byte) => Ok(*byte),
        _ => Err(CapabilityQueryError::new(format!("invalid_{key}"))),
    }
}

/// Result of the optional `SupportedSecondaryChannels` property read and
/// `GetAll` key-presence check. [FR-042]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OptionalSecondaryChannels {
    pub channels: Vec<String>,
    pub optional_property_missing: bool,
    pub optional_property_error_name: Option<String>,
    pub get_all_key_present: Option<bool>,
}

/// Map the optional `SupportedSecondaryChannels` property read and `GetAll`
/// key presence onto the channel list and notice state.
///
/// [FR-042] A named `GetAll` failure fails the query with that error name. A
/// successful `as` array read keeps its value even when `GetAll` omits the key,
/// ignores empty or blank entries, and clears the missing notice. Read errors
/// `UnknownProperty` and `InvalidArgs` mean absent only when `GetAll` lacks the
/// key; present-key, other error names, and wrong-typed values fail the query
/// with the exact error name. D-Bus message text is never parsed.
pub fn parse_supported_secondary_channels(
    read_value: Option<&zbus::zvariant::OwnedValue>,
    read_error_name: Option<&str>,
    get_all: Option<&HashMap<String, zbus::zvariant::OwnedValue>>,
    get_all_error_name: Option<&str>,
) -> Result<OptionalSecondaryChannels, CapabilityQueryError> {
    if let Some(error_name) = get_all_error_name {
        return Err(CapabilityQueryError::new(error_name));
    }
    let get_all_key_present =
        get_all.map(|properties| properties.contains_key(SUPPORTED_SECONDARY_CHANNELS_PROPERTY));
    if let Some(value) = read_value {
        if value.value_signature().to_string() != "as" {
            return Err(CapabilityQueryError::new(
                "invalid_SupportedSecondaryChannels",
            ));
        }
        let owned = value
            .try_clone()
            .map_err(|_| CapabilityQueryError::new("invalid_SupportedSecondaryChannels"))?;
        let entries = Vec::<String>::try_from(owned)
            .map_err(|_| CapabilityQueryError::new("invalid_SupportedSecondaryChannels"))?;
        let channels = entries
            .into_iter()
            .filter(|entry| !entry.trim().is_empty())
            .collect();
        return Ok(OptionalSecondaryChannels {
            channels,
            optional_property_missing: false,
            optional_property_error_name: None,
            get_all_key_present,
        });
    }
    if let Some(error_name) = read_error_name {
        if (error_name == UNKNOWN_PROPERTY_ERROR || error_name == ERR_DBUS_INVALID_ARGS)
            && get_all_key_present == Some(false)
        {
            return Ok(OptionalSecondaryChannels {
                channels: Vec::new(),
                optional_property_missing: true,
                optional_property_error_name: Some(error_name.to_owned()),
                get_all_key_present,
            });
        }
        return Err(CapabilityQueryError::new(error_name));
    }
    match get_all_key_present {
        Some(false) => Ok(OptionalSecondaryChannels {
            channels: Vec::new(),
            optional_property_missing: true,
            optional_property_error_name: None,
            get_all_key_present,
        }),
        _ => Err(CapabilityQueryError::new(
            "invalid_SupportedSecondaryChannels",
        )),
    }
}

/// Byte usage for a candidate advertisement.
#[allow(dead_code)] // Public budget result fields are read by tests and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetUsage {
    pub payload_bytes: usize,
    pub total_bytes: usize,
    pub limit_bytes: usize,
}

/// Local budget rejection recorded before any BlueZ submission. [FR-042]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetRejection {
    pub carrier: AdvertisementCarrier,
    pub budget: &'static str,
    pub payload_bytes: usize,
    pub required_bytes: usize,
    pub limit_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MalformedPayload {
    pub carrier: AdvertisementCarrier,
    pub actual_bytes: usize,
    pub expected_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateBuildError {
    Malformed(MalformedPayload),
    Budget(BudgetRejection),
}

fn malformed_payload(
    carrier: AdvertisementCarrier,
    actual_bytes: usize,
    expected_bytes: usize,
) -> CandidateBuildError {
    CandidateBuildError::Malformed(MalformedPayload {
        carrier,
        actual_bytes,
        expected_bytes,
    })
}

impl fmt::Display for BudgetRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "carrier={} budget={} required={} limit={} payload_bytes={}",
            self.carrier, self.budget, self.required_bytes, self.limit_bytes, self.payload_bytes
        )
    }
}

/// Total legacy advertising bytes for a manufacturer payload with Flags AD.
pub fn legacy_advertising_total_len(manufacturer_payload_len: usize) -> usize {
    FLAGS_AD_LEN + MANUFACTURER_AD_HEADER_LEN + manufacturer_payload_len
}

/// Scan response manufacturer AD entry length; Flags AD is omitted.
pub fn scan_response_entry_len(manufacturer_payload_len: usize) -> usize {
    MANUFACTURER_AD_HEADER_LEN + manufacturer_payload_len
}

/// Validate a legacy manufacturer payload against the 24-byte payload and
/// 31-byte total budgets. Exact boundaries are accepted. [FR-042]
pub fn validate_legacy_manufacturer_payload(
    carrier: AdvertisementCarrier,
    payload_len: usize,
) -> Result<BudgetUsage, BudgetRejection> {
    let total_bytes = legacy_advertising_total_len(payload_len);
    if payload_len > LEGACY_MANUFACTURER_PAYLOAD_MAX_LEN {
        return Err(BudgetRejection {
            carrier,
            budget: "legacy_manufacturer_payload",
            payload_bytes: payload_len,
            required_bytes: payload_len,
            limit_bytes: LEGACY_MANUFACTURER_PAYLOAD_MAX_LEN,
        });
    }
    if total_bytes > LEGACY_ADV_MAX_LEN {
        return Err(BudgetRejection {
            carrier,
            budget: "legacy_total",
            payload_bytes: payload_len,
            required_bytes: total_bytes,
            limit_bytes: LEGACY_ADV_MAX_LEN,
        });
    }
    Ok(BudgetUsage {
        payload_bytes: payload_len,
        total_bytes,
        limit_bytes: LEGACY_ADV_MAX_LEN,
    })
}

/// Validate a scan response manufacturer payload against the 31-byte entry
/// budget. Flags AD is omitted from scan response data. [FR-042]
pub fn validate_scan_response_manufacturer_payload(
    carrier: AdvertisementCarrier,
    payload_len: usize,
) -> Result<BudgetUsage, BudgetRejection> {
    let total_bytes = scan_response_entry_len(payload_len);
    if total_bytes > SCAN_RESPONSE_MAX_LEN {
        return Err(BudgetRejection {
            carrier,
            budget: "scan_response_entry",
            payload_bytes: payload_len,
            required_bytes: total_bytes,
            limit_bytes: SCAN_RESPONSE_MAX_LEN,
        });
    }
    Ok(BudgetUsage {
        payload_bytes: payload_len,
        total_bytes,
        limit_bytes: SCAN_RESPONSE_MAX_LEN,
    })
}

/// Validate an extended advertising candidate against the reported maximum.
pub fn validate_extended_manufacturer_payload(
    carrier: AdvertisementCarrier,
    payload_len: usize,
    max_adv_len: u8,
) -> Result<BudgetUsage, BudgetRejection> {
    let required_bytes = legacy_advertising_total_len(payload_len);
    if required_bytes > max_adv_len as usize {
        return Err(BudgetRejection {
            carrier,
            budget: "extended_data",
            payload_bytes: payload_len,
            required_bytes,
            limit_bytes: max_adv_len as usize,
        });
    }
    Ok(BudgetUsage {
        payload_bytes: payload_len,
        total_bytes: required_bytes,
        limit_bytes: max_adv_len as usize,
    })
}

/// Advertisement carrier selected in FR-043 order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AdvertisementCarrier {
    Extended,
    ScanResponse,
    LegacyBase,
    BaseFallback,
}

impl AdvertisementCarrier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Extended => "extended",
            Self::ScanResponse => "scan_response",
            Self::LegacyBase => "legacy_base",
            Self::BaseFallback => "base_fallback",
        }
    }
}

impl fmt::Display for AdvertisementCarrier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Reason recorded for a base-payload fallback. [FR-043]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackReason {
    CapabilityQueryFailed,
    ScanResponseUnsupported,
    ScanResponseSupportUnconfirmed,
    ScanResponseRejected,
    ExtendedRejected,
    InvalidPayload,
}

impl FallbackReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CapabilityQueryFailed => "capability_query_failed",
            Self::ScanResponseUnsupported => "scan_response_unsupported",
            Self::ScanResponseSupportUnconfirmed => {
                "experimental_scan_response_manufacturer_data_unavailable"
            }
            Self::ScanResponseRejected => "scan_response_rejected",
            Self::ExtendedRejected => "extended_rejected",
            Self::InvalidPayload => "invalid_payload",
        }
    }
}

impl fmt::Display for FallbackReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Outcome class for registration and local candidate-build results. [FR-044]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectionClass {
    TransientCollision,
    PayloadSizeRejected,
    InvalidPayload,
    CapabilityRejected,
    AdapterNotReady,
    Unknown,
}

impl RejectionClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TransientCollision => "transient_collision",
            Self::PayloadSizeRejected => "payload_size_rejected",
            Self::InvalidPayload => "invalid_payload",
            Self::CapabilityRejected => "capability_rejected",
            Self::AdapterNotReady => "adapter_not_ready",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for RejectionClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Classify a BlueZ/D-Bus registration error by name and candidate context.
///
/// [FR-044] Only the D-Bus error name and whether the candidate carries
/// experimental properties are used; error message text is never inspected.
pub fn classify_registration_error(
    error_name: Option<&str>,
    has_experimental_properties: bool,
) -> RejectionClass {
    match error_name {
        Some(ERR_ALREADY_EXISTS | ERR_IN_PROGRESS) => RejectionClass::TransientCollision,
        Some(ERR_NOT_READY) => RejectionClass::AdapterNotReady,
        Some(ERR_NOT_SUPPORTED | ERR_NOT_PERMITTED) => RejectionClass::CapabilityRejected,
        Some(ERR_INVALID_ARGUMENTS) => {
            if has_experimental_properties {
                RejectionClass::CapabilityRejected
            } else {
                RejectionClass::PayloadSizeRejected
            }
        }
        Some(ERR_DBUS_INVALID_ARGS) if has_experimental_properties => {
            RejectionClass::CapabilityRejected
        }
        _ => RejectionClass::Unknown,
    }
}

/// Candidate advertisement submitted through the backend boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvertisementCandidate {
    pub carrier: AdvertisementCarrier,
    /// Advertising-data manufacturer payload, absent when carried by scan response.
    pub manufacturer_data: Option<Vec<u8>>,
    /// Scan-response manufacturer payload when the carrier is scan response.
    pub scan_response_manufacturer_data: Option<Vec<u8>>,
    /// Secondary channel when the carrier is extended advertising.
    pub secondary_channel: Option<String>,
}

impl AdvertisementCandidate {
    /// Whether the carrier uses an experimental `LEAdvertisement1` property.
    pub fn has_experimental_properties(&self) -> bool {
        self.scan_response_manufacturer_data.is_some() || self.secondary_channel.is_some()
    }

    /// Validate the candidate against the byte budgets before submission.
    pub fn validate(&self, max_adv_len: u8) -> Result<(), CandidateBuildError> {
        match self.carrier {
            AdvertisementCarrier::Extended => {
                let payload = self
                    .manufacturer_data
                    .as_ref()
                    .ok_or_else(|| malformed_payload(self.carrier, 0, FULL_PAYLOAD_LEN))?;
                if payload.len() != FULL_PAYLOAD_LEN
                    || self.scan_response_manufacturer_data.is_some()
                    || self.secondary_channel.as_deref().is_none_or(str::is_empty)
                {
                    return Err(malformed_payload(
                        self.carrier,
                        payload.len(),
                        FULL_PAYLOAD_LEN,
                    ));
                }
                validate_extended_manufacturer_payload(self.carrier, payload.len(), max_adv_len)
                    .map(|_| ())
                    .map_err(CandidateBuildError::Budget)
            }
            AdvertisementCarrier::ScanResponse => {
                if self.manufacturer_data.is_some() || self.secondary_channel.is_some() {
                    return Err(malformed_payload(
                        self.carrier,
                        self.manufacturer_data.as_ref().map_or(0, Vec::len),
                        FULL_PAYLOAD_LEN,
                    ));
                }
                let payload = self
                    .scan_response_manufacturer_data
                    .as_ref()
                    .ok_or_else(|| malformed_payload(self.carrier, 0, FULL_PAYLOAD_LEN))?;
                if payload.is_empty() || payload.len() != FULL_PAYLOAD_LEN {
                    return Err(malformed_payload(
                        self.carrier,
                        payload.len(),
                        FULL_PAYLOAD_LEN,
                    ));
                }
                validate_scan_response_manufacturer_payload(self.carrier, payload.len())
                    .map(|_| ())
                    .map_err(CandidateBuildError::Budget)
            }
            AdvertisementCarrier::LegacyBase | AdvertisementCarrier::BaseFallback => {
                let payload = self
                    .manufacturer_data
                    .as_ref()
                    .ok_or_else(|| malformed_payload(self.carrier, 0, BASE_PAYLOAD_LEN))?;
                if payload.is_empty()
                    || payload.len() != BASE_PAYLOAD_LEN
                    || self.scan_response_manufacturer_data.is_some()
                    || self.secondary_channel.is_some()
                {
                    return Err(malformed_payload(
                        self.carrier,
                        payload.len(),
                        BASE_PAYLOAD_LEN,
                    ));
                }
                validate_legacy_manufacturer_payload(self.carrier, payload.len())
                    .map(|_| ())
                    .map_err(CandidateBuildError::Budget)
            }
        }
    }
}

/// Error returned by the BlueZ registration boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationError {
    /// D-Bus error name only; error message text is never carried.
    pub error_name: Option<String>,
}

impl RegistrationError {
    pub fn named(error_name: impl Into<String>) -> Self {
        Self {
            error_name: Some(error_name.into()),
        }
    }

    pub fn unknown() -> Self {
        Self { error_name: None }
    }
}

impl fmt::Display for RegistrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.error_name.as_deref().unwrap_or("unknown"))
    }
}

/// Error returned by the capability query boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityQueryError {
    pub error_name: String,
    /// Runtime BlueZ evidence collected before parsing, when collection ran.
    pub runtime_evidence: Option<RuntimeBlueZEvidence>,
}

impl CapabilityQueryError {
    pub fn new(error_name: impl Into<String>) -> Self {
        Self {
            error_name: error_name.into(),
            runtime_evidence: None,
        }
    }

    /// Attach the runtime BlueZ evidence collected before this failure.
    pub fn with_runtime_evidence(mut self, runtime_evidence: RuntimeBlueZEvidence) -> Self {
        self.runtime_evidence = Some(runtime_evidence);
        self
    }
}

impl fmt::Display for CapabilityQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.error_name)
    }
}

/// BlueZ advertisement backend seam. [FR-042][FR-043]
#[async_trait::async_trait]
pub trait AdvertisementBackend: Send + Sync {
    /// Query `org.bluez.LEAdvertisingManager1` on `/org/bluez/hciN`.
    async fn query_capabilities(&self) -> Result<SupportedCapabilities, CapabilityQueryError>;

    /// Register the candidate advertisement, replacing any active registration.
    async fn register(&self, candidate: &AdvertisementCandidate) -> Result<(), RegistrationError>;

    /// Unregister the active advertisement, when any.
    async fn unregister(&self) -> Result<(), RegistrationError>;
}

/// Typed advertiser task exit propagated to the lifecycle supervisor. [FR-044]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdvertiserExit {
    /// Adapter reported `org.bluez.Error.NotReady`; wait for power-on.
    AdapterNotReady { carrier: AdvertisementCarrier },
    /// Carrier order exhausted or a registration was rejected without recovery.
    RegistrationFailed {
        carrier: AdvertisementCarrier,
        class: RejectionClass,
    },
    /// A locally built carrier candidate was invalid and no fallback remained.
    CandidateBuildFailed {
        carrier: AdvertisementCarrier,
        class: RejectionClass,
    },
    /// The task could not start, for example the account hint was unavailable.
    StartupFailed { reason: &'static str },
}

impl fmt::Display for AdvertiserExit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AdapterNotReady { carrier } => {
                write!(f, "adapter not ready while registering carrier {carrier}")
            }
            Self::RegistrationFailed { carrier, class } => {
                write!(f, "registration failed on carrier {carrier} ({class})")
            }
            Self::CandidateBuildFailed { carrier, class } => {
                write!(f, "candidate build failed on carrier {carrier} ({class})")
            }
            Self::StartupFailed { reason } => write!(f, "advertiser startup failed: {reason}"),
        }
    }
}

impl std::error::Error for AdvertiserExit {}

/// Power lifecycle event fed to the advertiser supervisor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerEvent {
    Resume,
    PoweredOn,
    Reacquired,
}

/// Action returned by the pure advertiser supervisor state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupervisorAction {
    Restart,
    WaitForPowerOn,
    None,
}

/// Pure state machine deciding whether to respawn the advertiser task.
///
/// [FR-044] Adapter-not-ready exits wait for the next power event instead of
/// respawning immediately; the next `Resume`, `PoweredOn`, or adapter
/// re-acquisition returns `Restart`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdvertiserSupervisor {
    waiting_for_power_on: bool,
}

impl AdvertiserSupervisor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_waiting_for_power_on(&self) -> bool {
        self.waiting_for_power_on
    }

    pub fn on_advertiser_exit(&mut self, exit: AdvertiserExit) -> SupervisorAction {
        match exit {
            AdvertiserExit::AdapterNotReady { .. } => {
                self.waiting_for_power_on = true;
                SupervisorAction::WaitForPowerOn
            }
            AdvertiserExit::RegistrationFailed { .. }
            | AdvertiserExit::CandidateBuildFailed { .. }
            | AdvertiserExit::StartupFailed { .. } => SupervisorAction::None,
        }
    }

    pub fn on_power_event(&mut self, _event: PowerEvent) -> SupervisorAction {
        if self.waiting_for_power_on {
            self.waiting_for_power_on = false;
            SupervisorAction::Restart
        } else {
            SupervisorAction::None
        }
    }
}

/// Carrier order for the given profile. [FR-043]
pub fn carrier_order(
    profile: &CapabilityProfile,
    has_full_payload: bool,
) -> Vec<AdvertisementCarrier> {
    if !has_full_payload {
        return vec![AdvertisementCarrier::LegacyBase];
    }
    let mut order = Vec::new();
    // Prefer scan response: Samsung MCFDS receivers are verified to consume
    // the complete MCF envelope there, while extended advertising is not
    // proven to reach legacy scanning stacks.
    if profile.scan_response_available {
        order.push(AdvertisementCarrier::ScanResponse);
    }
    if profile.extended_advertising_available {
        order.push(AdvertisementCarrier::Extended);
    }
    order.push(AdvertisementCarrier::BaseFallback);
    order
}

fn initial_fallback_reason(profile: &CapabilityProfile) -> FallbackReason {
    if !profile.query_succeeded {
        return FallbackReason::CapabilityQueryFailed;
    }
    if (profile.capabilities.max_scn_rsp_len as usize) < SCAN_RESPONSE_FULL_ENTRY_LEN {
        return FallbackReason::ScanResponseUnsupported;
    }
    FallbackReason::ScanResponseSupportUnconfirmed
}

fn fallback_reason(
    profile: &CapabilityProfile,
    previous_rejection: Option<(AdvertisementCarrier, RejectionClass)>,
) -> FallbackReason {
    if previous_rejection.is_some_and(|(_, class)| class == RejectionClass::InvalidPayload) {
        return FallbackReason::InvalidPayload;
    }
    match previous_rejection {
        Some((AdvertisementCarrier::ScanResponse, _)) => FallbackReason::ScanResponseRejected,
        Some((AdvertisementCarrier::Extended, _)) => FallbackReason::ExtendedRejected,
        _ => initial_fallback_reason(profile),
    }
}

fn selection_reason(
    carrier: AdvertisementCarrier,
    profile: &CapabilityProfile,
    previous_rejection: Option<(AdvertisementCarrier, RejectionClass)>,
) -> String {
    match carrier {
        AdvertisementCarrier::Extended => "extended_advertising_confirmed".to_owned(),
        AdvertisementCarrier::ScanResponse => {
            if previous_rejection.is_some() {
                "scan_response_after_rejection".to_owned()
            } else {
                "scan_response_confirmed".to_owned()
            }
        }
        AdvertisementCarrier::LegacyBase => "base_payload_without_full_record".to_owned(),
        AdvertisementCarrier::BaseFallback => fallback_reason(profile, previous_rejection)
            .as_str()
            .to_owned(),
    }
}

fn build_candidate(
    carrier: AdvertisementCarrier,
    profile: &CapabilityProfile,
    base_payload: &[u8],
    full_payload: Option<&[u8]>,
) -> Result<AdvertisementCandidate, CandidateBuildError> {
    match carrier {
        AdvertisementCarrier::Extended => {
            let payload =
                full_payload.ok_or_else(|| malformed_payload(carrier, 0, FULL_PAYLOAD_LEN))?;
            if payload.len() != FULL_PAYLOAD_LEN {
                return Err(malformed_payload(carrier, payload.len(), FULL_PAYLOAD_LEN));
            }
            let secondary_channel = profile
                .capabilities
                .supported_secondary_channels
                .first()
                .cloned()
                .unwrap_or_else(|| "1M".to_owned());
            let candidate = AdvertisementCandidate {
                carrier,
                manufacturer_data: Some(payload.to_vec()),
                scan_response_manufacturer_data: None,
                secondary_channel: Some(secondary_channel),
            };
            candidate.validate(profile.capabilities.max_adv_len)?;
            Ok(candidate)
        }
        AdvertisementCarrier::ScanResponse => {
            let full_payload =
                full_payload.ok_or_else(|| malformed_payload(carrier, 0, FULL_PAYLOAD_LEN))?;
            if full_payload.len() != FULL_PAYLOAD_LEN {
                return Err(malformed_payload(
                    carrier,
                    full_payload.len(),
                    FULL_PAYLOAD_LEN,
                ));
            }
            let candidate = AdvertisementCandidate {
                carrier,
                manufacturer_data: None,
                scan_response_manufacturer_data: Some(full_payload.to_vec()),
                secondary_channel: None,
            };
            candidate.validate(profile.capabilities.max_adv_len)?;
            Ok(candidate)
        }
        AdvertisementCarrier::LegacyBase | AdvertisementCarrier::BaseFallback => {
            let candidate = AdvertisementCandidate {
                carrier,
                manufacturer_data: Some(base_payload.to_vec()),
                scan_response_manufacturer_data: None,
                secondary_channel: None,
            };
            candidate.validate(profile.capabilities.max_adv_len)?;
            Ok(candidate)
        }
    }
}

/// Query capabilities and record the conservative profile on failure. [FR-042]
pub async fn query_capability_profile<B: AdvertisementBackend>(backend: &B) -> CapabilityProfile {
    match backend.query_capabilities().await {
        Ok(capabilities) => {
            let profile = CapabilityProfile::from_capabilities(capabilities);
            let evidence = &profile.capabilities.runtime_evidence;
            let max_scn_rsp_len_sufficient =
                (profile.capabilities.max_scn_rsp_len as usize) >= SCAN_RESPONSE_FULL_ENTRY_LEN;
            let supported_secondary_channels_present =
                !profile.capabilities.supported_secondary_channels.is_empty();
            info!(
                event = "advertisement.capability",
                query_succeeded = true,
                max_adv_len = profile.capabilities.max_adv_len,
                max_scn_rsp_len = profile.capabilities.max_scn_rsp_len,
                supported_secondary_channels = profile.capabilities.supported_secondary_channels.len(),
                max_scn_rsp_len_sufficient = max_scn_rsp_len_sufficient,
                supported_secondary_channels_present = supported_secondary_channels_present,
                optional_property_missing = profile.capabilities.optional_property_missing,
                optional_property_error_name = ?profile.capabilities.optional_property_error_name,
                optional_property_get_all_key_present =
                    ?profile.capabilities.optional_property_get_all_key_present,
                bluetoothd_pid = ?evidence.bluetoothd_pid,
                bluetoothd_version = ?evidence.bluetoothd_version,
                bluetoothd_candidate = ?evidence.bluetoothd_candidate,
                version_unavailable_reason = ?evidence.version_unavailable_reason,
                experimental_mode = evidence.experimental_mode,
                experimental_mode_enabled = profile.experimental_mode_enabled,
                installed_xml_files_present = evidence.installed_xml_files_present,
                secondary_channel_confirmed = profile.secondary_channel_confirmed,
                scan_response_manufacturer_data_confirmed =
                    profile.scan_response_manufacturer_data_confirmed,
                extended_available = profile.extended_advertising_available,
                scan_response_available = profile.scan_response_available,
                "Queried BlueZ advertising capabilities"
            );
            let optional_error_name = profile
                .capabilities
                .optional_property_error_name
                .as_deref()
                .unwrap_or("none");
            if profile.capabilities.optional_property_missing {
                warn!(
                    event = "advertisement.optional_property",
                    property = SUPPORTED_SECONDARY_CHANNELS_PROPERTY,
                    error_name = optional_error_name,
                    get_all_key_present = ?profile.capabilities.optional_property_get_all_key_present,
                    reason = "missing_or_unknown_property",
                    "Optional BlueZ advertising capability property unavailable; using an empty list"
                );
            } else {
                info!(
                    event = "advertisement.optional_property",
                    property = SUPPORTED_SECONDARY_CHANNELS_PROPERTY,
                    error_name = optional_error_name,
                    get_all_key_present = ?profile.capabilities.optional_property_get_all_key_present,
                    channel_count = profile.capabilities.supported_secondary_channels.len(),
                    "Optional BlueZ advertising capability property read succeeded"
                );
            }
            profile
        }
        Err(error) => {
            let profile = CapabilityProfile::conservative();
            let collected = error.runtime_evidence.is_some();
            let defaults = RuntimeBlueZEvidence::default();
            let evidence = error.runtime_evidence.as_ref().unwrap_or(&defaults);
            let runtime_evidence_status = if collected {
                "collected"
            } else {
                "not_collected"
            };
            let max_scn_rsp_len: Option<u8> = None;
            let supported_secondary_channels = 0usize;
            warn!(
                event = "advertisement.capability",
                query_succeeded = false,
                error_name = %error.error_name,
                runtime_evidence_collected = collected,
                runtime_evidence_status = runtime_evidence_status,
                bluetoothd_pid = ?evidence.bluetoothd_pid,
                bluetoothd_version = ?evidence.bluetoothd_version,
                bluetoothd_candidate = ?evidence.bluetoothd_candidate,
                version_unavailable_reason = ?evidence.version_unavailable_reason,
                experimental_mode = evidence.experimental_mode,
                experimental_mode_enabled = false,
                installed_xml_files_present = evidence.installed_xml_files_present,
                max_scn_rsp_len = ?max_scn_rsp_len,
                supported_secondary_channels = supported_secondary_channels,
                secondary_channel_confirmed = false,
                scan_response_manufacturer_data_confirmed = false,
                extended_available = false,
                scan_response_available = false,
                "Capability query failed; using conservative advertisement profile"
            );
            profile
        }
    }
}

/// Register the advertisement for the current account state.
pub async fn register_account_state<B: AdvertisementBackend>(
    backend: &B,
    profile: &CapabilityProfile,
    key_derivation: &BleKeyDerivation,
    audio_state: AudioState,
    bt_address: [u8; 6],
    buds: Option<BudsAdRecord>,
) -> Result<AdvertisementCarrier, AdvertiserExit> {
    let base_payload = build_mcf_base_advertisement_with_account(
        DEVICE_KIND_PHONE,
        audio_state,
        key_derivation,
        bt_address,
        DEFAULT_COC,
    );
    let full_payload = buds.map(|record| {
        build_mcf_advertisement_with_account(
            DEVICE_KIND_PHONE,
            audio_state,
            key_derivation,
            bt_address,
            DEFAULT_COC,
            Some(record),
        )
    });
    register_candidates(backend, profile, base_payload, full_payload).await
}

/// Select and register a carrier, advancing on deterministic rejections.
///
/// [FR-043][FR-044] Transient collisions retry with backoff on the same
/// carrier. Payload-size, capability, and unknown rejections advance to the
/// next untried carrier without a backoff loop; unknown advances at most once.
/// Adapter-not-ready returns without advancing or retrying.
pub async fn register_candidates<B: AdvertisementBackend>(
    backend: &B,
    profile: &CapabilityProfile,
    base_payload: Vec<u8>,
    full_payload: Option<Vec<u8>>,
) -> Result<AdvertisementCarrier, AdvertiserExit> {
    let has_full_payload = full_payload.is_some();
    let order = carrier_order(profile, has_full_payload);
    let mut index = 0usize;
    let mut unknown_advanced = false;
    let mut previous_rejection: Option<(AdvertisementCarrier, RejectionClass)> = None;

    while index < order.len() {
        let carrier = order[index];
        let selection_reason = selection_reason(carrier, profile, previous_rejection);
        info!(
            event = "advertisement.carrier.selected",
            carrier = %carrier,
            reason = %selection_reason,
            full_payload = has_full_payload,
            "Selected BLE advertisement carrier"
        );

        if carrier == AdvertisementCarrier::BaseFallback {
            let reason = fallback_reason(profile, previous_rejection);
            let payload_bytes = base_payload.len();
            warn!(
                event = "advertisement.fallback",
                carrier = %carrier,
                reason = %reason,
                payload_bytes = payload_bytes,
                legacy_total_bytes = legacy_advertising_total_len(payload_bytes),
                legacy_total_limit = LEGACY_ADV_MAX_LEN,
                manufacturer_payload_limit = LEGACY_MANUFACTURER_PAYLOAD_MAX_LEN,
                "Using base-payload fallback for BLE advertisement"
            );
        }

        let candidate =
            match build_candidate(carrier, profile, &base_payload, full_payload.as_deref()) {
                Ok(candidate) => candidate,
                Err(CandidateBuildError::Budget(rejection)) => {
                    let class = RejectionClass::PayloadSizeRejected;
                    warn!(
                        event = "advertisement.registration",
                        carrier = %carrier,
                        outcome = %class,
                        dbus_error = "none",
                        budget = rejection.budget,
                        payload_bytes = rejection.payload_bytes,
                        required_bytes = rejection.required_bytes,
                        limit_bytes = rejection.limit_bytes,
                        budget_status = "oversize_rejected_locally",
                        "BLE advertisement candidate rejected locally before BlueZ submission"
                    );
                    previous_rejection = Some((carrier, class));
                    if index + 1 >= order.len() {
                        error!(
                            event = "advertisement.registration",
                            carrier = %carrier,
                            outcome = %class,
                            dbus_error = "none",
                            budget = rejection.budget,
                            payload_bytes = rejection.payload_bytes,
                            required_bytes = rejection.required_bytes,
                            limit_bytes = rejection.limit_bytes,
                            budget_status = "oversize_rejected_locally",
                            "BLE advertisement registration failed with no remaining carriers"
                        );
                        return Err(AdvertiserExit::RegistrationFailed { carrier, class });
                    }
                    index += 1;
                    continue;
                }
                Err(CandidateBuildError::Malformed(malformed)) => {
                    let class = RejectionClass::InvalidPayload;
                    warn!(
                        event = "advertisement.registration",
                        carrier = %malformed.carrier,
                        outcome = %class,
                        payload_bytes = malformed.actual_bytes,
                        expected_bytes = malformed.expected_bytes,
                        payload_status = "malformed",
                        "BLE advertisement candidate has malformed manufacturer data"
                    );
                    previous_rejection = Some((carrier, class));
                    if index + 1 >= order.len() {
                        error!(
                            event = "advertisement.registration",
                            carrier = %malformed.carrier,
                            outcome = %class,
                            payload_bytes = malformed.actual_bytes,
                            expected_bytes = malformed.expected_bytes,
                            payload_status = "malformed",
                            "BLE advertisement construction failed with no remaining carriers"
                        );
                        return Err(AdvertiserExit::CandidateBuildFailed { carrier, class });
                    }
                    index += 1;
                    continue;
                }
            };

        let mut delay = REGISTRATION_BACKOFF_START;
        let mut accepted = false;
        let mut rejected: Option<RejectionClass> = None;
        let experimental = candidate.has_experimental_properties();

        loop {
            match backend.register(&candidate).await {
                Ok(()) => {
                    info!(
                        event = "advertisement.registration",
                        carrier = %carrier,
                        outcome = "accepted",
                        dbus_error = "none",
                        budget_status = "within_limits",
                        "BLE advertisement registration accepted"
                    );
                    accepted = true;
                    break;
                }
                Err(failure) => {
                    let error_name = failure.error_name.as_deref();
                    let class = classify_registration_error(error_name, experimental);
                    match class {
                        RejectionClass::TransientCollision => {
                            warn!(
                                event = "advertisement.registration",
                                carrier = %carrier,
                                outcome = %class,
                                dbus_error = error_name.unwrap_or("unknown"),
                                budget_status = "within_limits",
                                retry_delay_ms = delay.as_millis() as u64,
                                "BLE advertisement registration collided transiently; retrying with backoff"
                            );
                            tokio::time::sleep(delay).await;
                            delay = (delay * 2).min(REGISTRATION_BACKOFF_MAX);
                            continue;
                        }
                        RejectionClass::AdapterNotReady => {
                            error!(
                                event = "advertisement.registration",
                                carrier = %carrier,
                                outcome = %class,
                                dbus_error = error_name.unwrap_or("unknown"),
                                budget_status = "within_limits",
                                "BLE advertisement registration failed: adapter not ready"
                            );
                            return Err(AdvertiserExit::AdapterNotReady { carrier });
                        }
                        RejectionClass::PayloadSizeRejected
                        | RejectionClass::InvalidPayload
                        | RejectionClass::CapabilityRejected
                        | RejectionClass::Unknown => {
                            warn!(
                                event = "advertisement.registration",
                                carrier = %carrier,
                                outcome = %class,
                                dbus_error = error_name.unwrap_or("unknown"),
                                budget_status = "within_limits",
                                "BLE advertisement registration rejected"
                            );
                            rejected = Some(class);
                            break;
                        }
                    }
                }
            }
        }

        if accepted {
            return Ok(carrier);
        }

        let class = rejected.unwrap_or(RejectionClass::Unknown);
        previous_rejection = Some((carrier, class));
        if class == RejectionClass::Unknown {
            if unknown_advanced {
                error!(
                    event = "advertisement.registration",
                    carrier = %carrier,
                    outcome = %class,
                    budget_status = "within_limits",
                    "BLE advertisement registration failed after unknown error"
                );
                return Err(AdvertiserExit::RegistrationFailed { carrier, class });
            }
            unknown_advanced = true;
        }
        if index + 1 >= order.len() {
            error!(
                event = "advertisement.registration",
                carrier = %carrier,
                outcome = %class,
                budget_status = "within_limits",
                "BLE advertisement registration failed with no remaining carriers"
            );
            return Err(AdvertiserExit::RegistrationFailed { carrier, class });
        }
        warn!(
            carrier = %carrier,
            outcome = %class,
            next_carrier = %order[index + 1],
            "Advancing to the next untried BLE advertisement carrier"
        );
        index += 1;
    }

    Err(AdvertiserExit::RegistrationFailed {
        carrier: AdvertisementCarrier::BaseFallback,
        class: RejectionClass::Unknown,
    })
}

/// Runtime view of the production advertiser for diagnostics and `seuil status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvertiserSnapshot {
    pub registered: bool,
    pub carrier: Option<AdvertisementCarrier>,
    pub buds_owned: bool,
    pub audio_state: AudioState,
}

impl Default for AdvertiserSnapshot {
    fn default() -> Self {
        Self {
            registered: false,
            carrier: None,
            buds_owned: false,
            audio_state: AudioState::Idle,
        }
    }
}

/// Shared advertiser snapshot updated by the advertiser task.
pub type SharedAdvertiserSnapshot = Arc<StdMutex<AdvertiserSnapshot>>;

fn publish_advertiser_snapshot(
    status: Option<&SharedAdvertiserSnapshot>,
    snapshot: AdvertiserSnapshot,
) {
    if let Some(status) = status {
        *status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = snapshot;
    }
}

/// Keep an account-bound MCF advertisement in sync with local state.
///
/// [FR-042][FR-043][FR-044] Capabilities are queried before the first
/// registration attempt; rotating or changing state re-registers through the
/// same backend. Adapter-not-ready and exhausted registration return a typed
/// exit instead of looping.
#[allow(dead_code)] // Public lightweight seam used by tests; production passes a snapshot.
pub async fn advertiser_task<B: AdvertisementBackend>(
    backend: B,
    key_derivation: BleKeyDerivation,
    update_rx: tokio::sync::mpsc::Receiver<AdvUpdate>,
) -> Result<(), AdvertiserExit> {
    advertiser_task_with_status(backend, key_derivation, update_rx, None).await
}

/// Production advertiser task that also publishes its runtime snapshot.
pub async fn advertiser_task_with_status<B: AdvertisementBackend>(
    backend: B,
    mut key_derivation: BleKeyDerivation,
    mut update_rx: tokio::sync::mpsc::Receiver<AdvUpdate>,
    status: Option<SharedAdvertiserSnapshot>,
) -> Result<(), AdvertiserExit> {
    let bt_address = super::load_bt_address().map_err(|_| AdvertiserExit::StartupFailed {
        reason: "bluetooth_address_unavailable",
    })?;
    let result = advertiser_loop_with_status(
        &backend,
        &mut key_derivation,
        &mut update_rx,
        bt_address,
        status.clone(),
    )
    .await;
    if result.is_err() {
        publish_advertiser_snapshot(status.as_ref(), AdvertiserSnapshot::default());
    }
    result
}

/// Advertiser loop with the Bluetooth address hint supplied by the caller.
#[allow(dead_code)] // Public seam used by tests; production uses the snapshot variant.
pub async fn advertiser_loop<B: AdvertisementBackend>(
    backend: &B,
    key_derivation: &mut BleKeyDerivation,
    update_rx: &mut tokio::sync::mpsc::Receiver<AdvUpdate>,
    bt_address: [u8; 6],
) -> Result<(), AdvertiserExit> {
    advertiser_loop_with_status(backend, key_derivation, update_rx, bt_address, None).await
}

/// Advertiser loop that optionally publishes a diagnostics snapshot.
pub async fn advertiser_loop_with_status<B: AdvertisementBackend>(
    backend: &B,
    key_derivation: &mut BleKeyDerivation,
    update_rx: &mut tokio::sync::mpsc::Receiver<AdvUpdate>,
    bt_address: [u8; 6],
    status: Option<SharedAdvertiserSnapshot>,
) -> Result<(), AdvertiserExit> {
    let profile = query_capability_profile(backend).await;
    let mut audio_state = AudioState::Idle;
    let mut buds: Option<BudsAdRecord> = None;
    // Only the host that owns the Buds advertises to the phone. Everything is
    // derived from the coordinator's latest desired state so a restarted
    // advertiser cannot stay unsuppressed or keep stale audio/Buds state.
    let mut registered = false;
    let mut snapshot = AdvertiserSnapshot::default();
    publish_advertiser_snapshot(status.as_ref(), snapshot.clone());
    info!("BLE advertiser ready; waiting for Buds ownership");

    let rotation_period = Duration::from_secs(43_200);
    let mut rotation_timer = tokio::time::interval_at(
        tokio::time::Instant::now() + rotation_period,
        rotation_period,
    );

    loop {
        tokio::select! {
            _ = rotation_timer.tick() => {
                let rotated = key_derivation.refresh();
                if !registered {
                    continue;
                }
                if let Err(error) = backend.unregister().await {
                    warn!("BLE advertisement unregister before rotation failed: {error}");
                }
                let carrier = register_account_state(
                    backend,
                    &profile,
                    key_derivation,
                    audio_state,
                    bt_address,
                    buds,
                )
                .await?;
                snapshot = AdvertiserSnapshot {
                    registered: true,
                    carrier: Some(carrier),
                    buds_owned: buds.is_some(),
                    audio_state,
                };
                publish_advertiser_snapshot(status.as_ref(), snapshot.clone());
                info!(rotated, %carrier, "BLE advertisement rotation refreshed");
            }
            next_update = update_rx.recv() => {
                let Some(next_update) = next_update else {
                    break;
                };
                let rotated = key_derivation.refresh();
                let changed = match next_update {
                    AdvUpdate::Audio(next_state) => {
                        let changed = next_state != audio_state;
                        audio_state = next_state;
                        changed
                    }
                    AdvUpdate::Buds(next_buds) => {
                        let changed = next_buds != buds;
                        buds = next_buds;
                        changed
                    }
                };
                let want_registered = buds.is_some();
                if registered == want_registered && !changed && !rotated {
                    continue;
                }
                if !want_registered {
                    if registered {
                        if let Err(error) = backend.unregister().await {
                            warn!("BLE advertisement unregister when losing the Buds failed: {error}");
                        }
                        registered = false;
                        info!("BLE advertisement cleared: this host does not own the Buds");
                    }
                    snapshot = AdvertiserSnapshot {
                        registered: false,
                        carrier: None,
                        buds_owned: buds.is_some(),
                        audio_state,
                    };
                    publish_advertiser_snapshot(status.as_ref(), snapshot.clone());
                    continue;
                }
                if registered
                    && let Err(error) = backend.unregister().await
                {
                    warn!("BLE advertisement unregister before update failed: {error}");
                }
                let carrier = register_account_state(
                    backend,
                    &profile,
                    key_derivation,
                    audio_state,
                    bt_address,
                    buds,
                )
                .await?;
                registered = true;
                snapshot = AdvertiserSnapshot {
                    registered: true,
                    carrier: Some(carrier),
                    buds_owned: buds.is_some(),
                    audio_state,
                };
                publish_advertiser_snapshot(status.as_ref(), snapshot.clone());
                info!(?audio_state, ?buds, rotated, %carrier, "BLE advertisement updated");
            }
        }
    }

    Ok(())
}

/// Production backend using `zbus` for the BlueZ manager and custom
/// `org.bluez.LEAdvertisement1` object, and `bluer` for legacy base registration.
pub struct BlueZAdvertisementBackend {
    adapter: Arc<bluer::Adapter>,
    adapter_path: String,
    active: Mutex<Option<ActiveRegistration>>,
}

enum ActiveRegistration {
    Legacy(bluer::adv::AdvertisementHandle),
    CustomExtended {
        connection: zbus::Connection,
        path: String,
    },
    CustomScanResponse {
        connection: zbus::Connection,
        path: String,
    },
}

impl BlueZAdvertisementBackend {
    pub fn new(adapter: Arc<bluer::Adapter>) -> Self {
        let adapter_path = advertising_manager_path(adapter.name());
        Self {
            adapter,
            adapter_path,
            active: Mutex::new(None),
        }
    }

    pub fn adapter_path(&self) -> &str {
        &self.adapter_path
    }

    async fn register_legacy(
        &self,
        candidate: &AdvertisementCandidate,
    ) -> Result<(), RegistrationError> {
        let payload = candidate
            .manufacturer_data
            .as_ref()
            .filter(|payload| !payload.is_empty())
            .ok_or_else(RegistrationError::unknown)?;
        let mut mfg_map = BTreeMap::new();
        mfg_map.insert(SAMSUNG_COMPANY_ID, payload.clone());
        let le_adv = bluer::adv::Advertisement {
            advertisement_type: bluer::adv::Type::Peripheral,
            manufacturer_data: mfg_map,
            ..Default::default()
        };
        match self.adapter.advertise(le_adv).await {
            Ok(handle) => {
                *self.active.lock().await = Some(ActiveRegistration::Legacy(handle));
                Ok(())
            }
            Err(error) => Err(match bluer_error_name(&error) {
                Some(name) => RegistrationError::named(name),
                None => RegistrationError::unknown(),
            }),
        }
    }

    async fn register_extended(
        &self,
        candidate: &AdvertisementCandidate,
    ) -> Result<(), RegistrationError> {
        let Some(secondary_channel) = candidate.secondary_channel.clone() else {
            return Err(RegistrationError::unknown());
        };
        let connection = zbus::Connection::system()
            .await
            .map_err(|error| registration_error_from_zbus(&error))?;
        let path = next_advertisement_path();
        connection
            .object_server()
            .at(
                path.as_str(),
                ExtendedAdvertisement {
                    manufacturer_data: candidate.manufacturer_data.clone(),
                    secondary_channel: secondary_channel.clone(),
                },
            )
            .await
            .map_err(|error| registration_error_from_zbus(&error))?;
        if let Err(error) = self.call_register(&connection, path.as_str()).await {
            let _ = connection
                .object_server()
                .remove::<ExtendedAdvertisement, _>(path.as_str())
                .await;
            return Err(error);
        }
        *self.active.lock().await = Some(ActiveRegistration::CustomExtended { connection, path });
        Ok(())
    }

    async fn register_scan_response(
        &self,
        candidate: &AdvertisementCandidate,
    ) -> Result<(), RegistrationError> {
        let Some(scan_response) = candidate.scan_response_manufacturer_data.clone() else {
            return Err(RegistrationError::unknown());
        };
        let connection = zbus::Connection::system()
            .await
            .map_err(|error| registration_error_from_zbus(&error))?;
        let path = next_advertisement_path();
        connection
            .object_server()
            .at(
                path.as_str(),
                ScanResponseAdvertisement {
                    manufacturer_data: candidate.manufacturer_data.clone(),
                    scan_response_manufacturer_data: scan_response,
                },
            )
            .await
            .map_err(|error| registration_error_from_zbus(&error))?;
        if let Err(error) = self.call_register(&connection, path.as_str()).await {
            let _ = connection
                .object_server()
                .remove::<ScanResponseAdvertisement, _>(path.as_str())
                .await;
            return Err(error);
        }
        *self.active.lock().await =
            Some(ActiveRegistration::CustomScanResponse { connection, path });
        Ok(())
    }

    async fn call_register(
        &self,
        connection: &zbus::Connection,
        path: &str,
    ) -> Result<(), RegistrationError> {
        let proxy = zbus::Proxy::new(
            connection,
            "org.bluez",
            self.adapter_path.clone(),
            LE_ADVERTISING_MANAGER_INTERFACE,
        )
        .await
        .map_err(|error| registration_error_from_zbus(&error))?;
        let adv_path =
            zbus::zvariant::ObjectPath::try_from(path).map_err(|_| RegistrationError::unknown())?;
        let options: HashMap<String, zbus::zvariant::OwnedValue> = HashMap::new();
        proxy
            .call_method("RegisterAdvertisement", &(adv_path, options))
            .await
            .map_err(|error| registration_error_from_zbus(&error))?;
        Ok(())
    }

    async fn call_unregister(
        &self,
        connection: &zbus::Connection,
        path: &str,
    ) -> Result<(), RegistrationError> {
        let proxy = zbus::Proxy::new(
            connection,
            "org.bluez",
            self.adapter_path.clone(),
            LE_ADVERTISING_MANAGER_INTERFACE,
        )
        .await
        .map_err(|error| registration_error_from_zbus(&error))?;
        let adv_path =
            zbus::zvariant::ObjectPath::try_from(path).map_err(|_| RegistrationError::unknown())?;
        proxy
            .call_method("UnregisterAdvertisement", &(adv_path,))
            .await
            .map_err(|error| registration_error_from_zbus(&error))?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl AdvertisementBackend for BlueZAdvertisementBackend {
    async fn query_capabilities(&self) -> Result<SupportedCapabilities, CapabilityQueryError> {
        debug!(
            event = "advertisement.capability",
            adapter_path = %self.adapter_path(),
            "Probing BlueZ advertising capabilities"
        );
        let connection = zbus::Connection::system()
            .await
            .map_err(|error| capability_error_from_zbus(&error))?;
        let proxy = zbus::Proxy::new(
            &connection,
            "org.bluez",
            self.adapter_path.clone(),
            LE_ADVERTISING_MANAGER_INTERFACE,
        )
        .await
        .map_err(|error| capability_error_from_zbus(&error))?;

        let runtime_evidence = probe_runtime_bluez_evidence(&connection).await;

        let capabilities: HashMap<String, zbus::zvariant::OwnedValue> = tokio::time::timeout(
            BLUETOOTHD_PROBE_TIMEOUT,
            proxy.get_property("SupportedCapabilities"),
        )
        .await
        .map_err(|_| {
            CapabilityQueryError::new(CAPABILITY_PROBE_TIMEOUT_ERROR)
                .with_runtime_evidence(runtime_evidence.clone())
        })?
        .map_err(|error| {
            capability_error_from_zbus(&error).with_runtime_evidence(runtime_evidence.clone())
        })?;
        let (max_adv_len, max_scn_rsp_len) = parse_required_capabilities(&capabilities)
            .map_err(|error| error.with_runtime_evidence(runtime_evidence.clone()))?;
        let (secondary_value, secondary_error_name) = match tokio::time::timeout(
            BLUETOOTHD_PROBE_TIMEOUT,
            proxy.get_property::<zbus::zvariant::OwnedValue>(SUPPORTED_SECONDARY_CHANNELS_PROPERTY),
        )
        .await
        {
            Ok(Ok(value)) => (Some(value), None),
            Ok(Err(error)) => (None, Some(capability_error_name(&error))),
            Err(_) => (None, Some(CAPABILITY_PROBE_TIMEOUT_ERROR.to_owned())),
        };
        let (get_all_properties, get_all_error_name) =
            probe_advertising_manager_properties(&connection, &self.adapter_path).await;
        let optional_secondary_channels = parse_supported_secondary_channels(
            secondary_value.as_ref(),
            secondary_error_name.as_deref(),
            get_all_properties.as_ref(),
            get_all_error_name.as_deref(),
        )
        .map_err(|error| error.with_runtime_evidence(runtime_evidence.clone()))?;

        Ok(SupportedCapabilities {
            max_adv_len,
            max_scn_rsp_len,
            supported_secondary_channels: optional_secondary_channels.channels,
            optional_property_missing: optional_secondary_channels.optional_property_missing,
            optional_property_error_name: optional_secondary_channels.optional_property_error_name,
            optional_property_get_all_key_present: optional_secondary_channels.get_all_key_present,
            runtime_evidence,
        })
    }

    async fn register(&self, candidate: &AdvertisementCandidate) -> Result<(), RegistrationError> {
        let _ = self.unregister().await;
        match candidate.carrier {
            AdvertisementCarrier::Extended => self.register_extended(candidate).await,
            AdvertisementCarrier::ScanResponse => self.register_scan_response(candidate).await,
            AdvertisementCarrier::LegacyBase | AdvertisementCarrier::BaseFallback => {
                self.register_legacy(candidate).await
            }
        }
    }

    async fn unregister(&self) -> Result<(), RegistrationError> {
        let active = self.active.lock().await.take();
        match active {
            None => Ok(()),
            Some(ActiveRegistration::Legacy(handle)) => {
                drop(handle);
                Ok(())
            }
            Some(ActiveRegistration::CustomExtended { connection, path }) => {
                let result = self.call_unregister(&connection, &path).await;
                let _ = connection
                    .object_server()
                    .remove::<ExtendedAdvertisement, _>(path.as_str())
                    .await;
                result
            }
            Some(ActiveRegistration::CustomScanResponse { connection, path }) => {
                let result = self.call_unregister(&connection, &path).await;
                let _ = connection
                    .object_server()
                    .remove::<ScanResponseAdvertisement, _>(path.as_str())
                    .await;
                result
            }
        }
    }
}

fn next_advertisement_path() -> String {
    format!("/org/seuil/advertising/{}", uuid::Uuid::new_v4().simple())
}

fn manufacturer_property(
    payload: Option<&[u8]>,
) -> zbus::fdo::Result<HashMap<u16, zbus::zvariant::OwnedValue>> {
    let Some(payload) = payload else {
        return Ok(HashMap::new());
    };
    if payload.is_empty() {
        return Err(zbus::fdo::Error::InvalidArgs(
            "empty manufacturer payload".into(),
        ));
    }
    let value = zbus::zvariant::OwnedValue::try_from(zbus::zvariant::Value::from(payload.to_vec()))
        .map_err(|error| zbus::fdo::Error::Failed(format!("encode manufacturer data: {error}")))?;
    Ok(HashMap::from([(SAMSUNG_COMPANY_ID, value)]))
}

#[cfg(test)]
mod manufacturer_property_tests {
    use super::*;

    #[test]
    fn scan_response_interface_getters_expose_empty_primary_and_complete_payload() {
        let payload = (0..FULL_PAYLOAD_LEN as u8).collect::<Vec<_>>();
        let advertisement = ScanResponseAdvertisement {
            manufacturer_data: None,
            scan_response_manufacturer_data: payload.clone(),
        };
        let primary = advertisement
            .manufacturer_data()
            .expect("primary property getter succeeds");
        assert!(primary.is_empty(), "no primary Samsung entry is emitted");
        let response = advertisement
            .scan_response_manufacturer_data()
            .expect("scan-response property getter succeeds");
        assert_eq!(response.len(), 1);
        let emitted = Vec::<u8>::try_from(
            response
                .get(&SAMSUNG_COMPANY_ID)
                .expect("scan response has the Samsung company entry")
                .clone(),
        )
        .expect("scan-response value is a byte array");
        assert_eq!(emitted, payload);
        assert_eq!(emitted.len(), FULL_PAYLOAD_LEN);
    }

    #[test]
    fn manufacturer_property_preserves_absence_and_rejects_empty_payloads() {
        assert!(
            manufacturer_property(None)
                .expect("absent data produces an empty property map")
                .is_empty()
        );
        assert!(manufacturer_property(Some(&[])).is_err());

        let map = manufacturer_property(Some(&[0x22, 0x26]))
            .expect("non-empty data produces one manufacturer entry");
        assert_eq!(map.len(), 1);
        let payload = Vec::<u8>::try_from(
            map.get(&SAMSUNG_COMPANY_ID)
                .expect("Samsung company ID is present")
                .clone(),
        )
        .expect("D-Bus manufacturer value is a byte array");
        assert_eq!(payload, [0x22, 0x26]);
    }
}

/// Custom `org.bluez.LEAdvertisement1` object carrying extended advertising.
struct ExtendedAdvertisement {
    manufacturer_data: Option<Vec<u8>>,
    secondary_channel: String,
}

#[zbus::interface(name = "org.bluez.LEAdvertisement1")]
impl ExtendedAdvertisement {
    #[zbus(property, name = "Type")]
    fn advertisement_type(&self) -> String {
        "peripheral".to_owned()
    }

    #[zbus(property)]
    fn manufacturer_data(&self) -> zbus::fdo::Result<HashMap<u16, zbus::zvariant::OwnedValue>> {
        manufacturer_property(self.manufacturer_data.as_deref())
    }

    #[zbus(property)]
    fn secondary_channel(&self) -> String {
        self.secondary_channel.clone()
    }

    /// BlueZ calls Release when it tears down a registered advertisement.
    fn release(&self) {
        debug!("BlueZ released the extended BLE advertisement object");
    }
}

/// Custom `org.bluez.LEAdvertisement1` object carrying a scan-response MCF envelope.
struct ScanResponseAdvertisement {
    manufacturer_data: Option<Vec<u8>>,
    scan_response_manufacturer_data: Vec<u8>,
}

#[zbus::interface(name = "org.bluez.LEAdvertisement1")]
impl ScanResponseAdvertisement {
    #[zbus(property, name = "Type")]
    fn advertisement_type(&self) -> String {
        "peripheral".to_owned()
    }

    #[zbus(property)]
    fn manufacturer_data(&self) -> zbus::fdo::Result<HashMap<u16, zbus::zvariant::OwnedValue>> {
        manufacturer_property(self.manufacturer_data.as_deref())
    }

    #[zbus(property)]
    fn scan_response_manufacturer_data(
        &self,
    ) -> zbus::fdo::Result<HashMap<u16, zbus::zvariant::OwnedValue>> {
        manufacturer_property(Some(&self.scan_response_manufacturer_data))
    }

    /// BlueZ calls Release when it tears down a registered advertisement.
    fn release(&self) {
        debug!("BlueZ released the scan response BLE advertisement object");
    }
}

/// Installed BlueZ D-Bus XML interface locations recorded only as inconclusive
/// evidence. Missing or present XML files neither confirm nor deny client-side
/// experimental property support; running BlueZ evidence drives confirmation.
const INSTALLED_BLUEZ_INTERFACE_FILES: &[&str] = &[
    "/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml",
    "/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml",
];

async fn installed_xml_files_present() -> bool {
    for path in INSTALLED_BLUEZ_INTERFACE_FILES {
        if tokio::fs::metadata(path).await.is_ok() {
            return true;
        }
    }
    false
}

/// Parse installed BlueZ D-Bus XML data for the client
/// `org.bluez.LEAdvertisement1` property list. Returns an empty list when the
/// interface definition or its properties are absent.
#[allow(dead_code)] // Pure XML parsing seam used by tests; inconclusive for support decisions.
pub fn parse_bluez_interface_definition(content: &str) -> Vec<String> {
    parse_le_advertisement_interface_xml(content)
}

/// Focused pure parser for the client `org.bluez.LEAdvertisement1` interface
/// definition in D-Bus XML.
#[allow(dead_code)] // Pure XML parsing seam used by tests; inconclusive for support decisions.
pub fn parse_le_advertisement_interface_xml(xml: &str) -> Vec<String> {
    parse_interface_properties(xml, "org.bluez.LEAdvertisement1")
}

/// Extract property names declared for one interface in D-Bus introspection XML.
#[allow(dead_code)] // Pure XML parsing seam used by tests; inconclusive for support decisions.
pub fn parse_interface_properties(xml: &str, interface: &str) -> Vec<String> {
    let marker = format!("name=\"{interface}\"");
    let Some(start) = xml.find(&marker) else {
        return Vec::new();
    };
    let after = &xml[start..];
    let end = after.find("</interface>").unwrap_or(after.len());
    let mut block = &after[..end];
    let mut properties = Vec::new();
    while let Some(index) = block.find("<property") {
        block = &block[index + "<property".len()..];
        let tag_end = block.find('>').unwrap_or(block.len());
        let tag = &block[..tag_end];
        if let Some(name) = xml_attribute(tag, "name") {
            properties.push(name.to_owned());
        }
        block = &block[tag_end..];
    }
    properties
}

#[allow(dead_code)] // Helper for the pure XML parsing seam used by tests.
fn xml_attribute<'a>(tag: &'a str, attribute: &str) -> Option<&'a str> {
    let needle = format!("{attribute}=\"");
    let start = tag.find(&needle)? + needle.len();
    let rest = &tag[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

async fn probe_runtime_bluez_evidence(connection: &zbus::Connection) -> RuntimeBlueZEvidence {
    let installed_xml_files_present = installed_xml_files_present().await;
    let bluetoothd_pid = probe_bluetoothd_pid(connection).await;
    let (proc_exe_target, cmdline) = match bluetoothd_pid {
        Some(pid) => (
            tokio::fs::read_link(format!("/proc/{pid}/exe")).await.ok(),
            tokio::fs::read(format!("/proc/{pid}/cmdline")).await.ok(),
        ),
        None => (None, None),
    };
    let path_env = std::env::var_os("PATH");
    let candidates = bluetoothd_version_candidates(
        bluetoothd_pid,
        proc_exe_target.as_deref(),
        cmdline.as_deref(),
        path_env.as_deref(),
    );
    #[cfg(test)]
    let candidates = filter_known_bluetoothd_paths_for_test(candidates);
    // [FR-042][NFR-011] System-bus org.bluez candidates must be root-owned.
    let probe = probe_bluetoothd_version_from_candidates_for_owner(
        &candidates,
        BLUETOOTHD_PROBE_TIMEOUT,
        Some(0),
    )
    .await;
    log_bluetoothd_version_probe(bluetoothd_pid, &probe);
    let mut evidence = runtime_bluez_evidence(
        bluetoothd_pid,
        probe.version.as_deref(),
        cmdline.as_deref(),
        installed_xml_files_present,
    );
    evidence.bluetoothd_candidate = probe.candidate_stage.map(|stage| stage.as_str().to_owned());
    evidence.version_unavailable_reason = probe.version_unavailable_reason;
    evidence
}

#[cfg(test)]
fn filter_known_bluetoothd_paths_for_test(
    mut candidates: Vec<BluetoothdVersionCandidate>,
) -> Vec<BluetoothdVersionCandidate> {
    if std::env::var_os("SEUIL_TEST_DISABLE_KNOWN_BLUETOOTHD_PATHS").is_some() {
        candidates.retain(|candidate| candidate.stage != BluetoothdCandidateStage::KnownPath);
    }
    candidates
}

#[cfg(test)]
#[allow(dead_code)] // Test seam for exercising the version-probe log under CapturedLogs.
pub(crate) fn log_bluetoothd_version_probe_for_test(
    bluetoothd_pid: Option<u32>,
    probe: &BluetoothdVersionProbe,
) {
    log_bluetoothd_version_probe(bluetoothd_pid, probe);
}

fn log_bluetoothd_version_probe(bluetoothd_pid: Option<u32>, probe: &BluetoothdVersionProbe) {
    let pid_lookup = if bluetoothd_pid.is_some() {
        "resolved"
    } else {
        "failed"
    };
    if let (Some(version), Some(stage)) = (probe.version.as_deref(), probe.candidate_stage) {
        info!(
            event = "advertisement.version_probe",
            bluetoothd_pid = ?bluetoothd_pid,
            pid_lookup = pid_lookup,
            candidate_stage = stage.as_str(),
            parse_outcome = "parsed",
            bluetoothd_version = %version,
            "Probed bluetoothd version from accessible candidate"
        );
        return;
    }
    let reason = probe
        .version_unavailable_reason
        .as_deref()
        .unwrap_or("all_candidates_failed");
    let attempted_stages = if probe.attempted_stages.is_empty() {
        "none".to_owned()
    } else {
        probe
            .attempted_stages
            .iter()
            .map(|stage| stage.as_str())
            .collect::<Vec<_>>()
            .join(",")
    };
    warn!(
        event = "advertisement.version_probe",
        bluetoothd_pid = ?bluetoothd_pid,
        pid_lookup = pid_lookup,
        reason = %reason,
        attempted_stages = %attempted_stages,
        parse_outcome = "unavailable",
        "bluetoothd version unavailable after probing every candidate"
    );
}

async fn probe_bluetoothd_pid(connection: &zbus::Connection) -> Option<u32> {
    let proxy = zbus::Proxy::new(
        connection,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .await
    .ok()?;
    let reply = tokio::time::timeout(
        BLUETOOTHD_PROBE_TIMEOUT,
        proxy.call_method("GetConnectionUnixProcessID", &("org.bluez",)),
    )
    .await
    .ok()?
    .ok()?;
    reply.body().deserialize::<u32>().ok()
}

async fn probe_advertising_manager_properties(
    connection: &zbus::Connection,
    adapter_path: &str,
) -> (
    Option<HashMap<String, zbus::zvariant::OwnedValue>>,
    Option<String>,
) {
    let proxy = match zbus::Proxy::new(
        connection,
        "org.bluez",
        adapter_path,
        "org.freedesktop.DBus.Properties",
    )
    .await
    {
        Ok(proxy) => proxy,
        Err(error) => return (None, Some(capability_error_name(&error))),
    };
    let reply = match tokio::time::timeout(
        BLUETOOTHD_PROBE_TIMEOUT,
        proxy.call_method("GetAll", &(LE_ADVERTISING_MANAGER_INTERFACE,)),
    )
    .await
    {
        Ok(Ok(reply)) => reply,
        Ok(Err(error)) => return (None, Some(capability_error_name(&error))),
        Err(_) => return (None, None),
    };
    match reply
        .body()
        .deserialize::<HashMap<String, zbus::zvariant::OwnedValue>>()
    {
        Ok(properties) => (Some(properties), None),
        Err(_) => (None, None),
    }
}

fn bluer_error_name(error: &bluer::Error) -> Option<String> {
    use bluer::ErrorKind;
    let name = match &error.kind {
        ErrorKind::AlreadyExists => ERR_ALREADY_EXISTS,
        ErrorKind::InProgress => ERR_IN_PROGRESS,
        ErrorKind::InvalidArguments => ERR_INVALID_ARGUMENTS,
        ErrorKind::InvalidLength => "org.bluez.Error.InvalidLength",
        ErrorKind::NotSupported => ERR_NOT_SUPPORTED,
        ErrorKind::NotPermitted => ERR_NOT_PERMITTED,
        ErrorKind::NotReady => ERR_NOT_READY,
        ErrorKind::Failed => "org.bluez.Error.Failed",
        ErrorKind::NotAvailable => "org.bluez.Error.NotAvailable",
        ErrorKind::NotAuthorized => "org.bluez.Error.NotAuthorized",
        ErrorKind::AlreadyConnected => "org.bluez.Error.AlreadyConnected",
        ErrorKind::Internal(bluer::InternalErrorKind::DBus(name)) => return Some(name.clone()),
        _ => return None,
    };
    Some(name.to_owned())
}

fn zbus_error_name(error: &zbus::Error) -> Option<String> {
    match error {
        zbus::Error::MethodError(name, _, _) => Some(name.to_string()),
        zbus::Error::FDO(error) => {
            use zbus::DBusError;
            Some(error.name().to_string())
        }
        _ => None,
    }
}

fn registration_error_from_zbus(error: &zbus::Error) -> RegistrationError {
    RegistrationError {
        error_name: zbus_error_name(error),
    }
}

fn capability_error_name(error: &zbus::Error) -> String {
    zbus_error_name(error).unwrap_or_else(|| "probe_failed".to_owned())
}

fn capability_error_from_zbus(error: &zbus::Error) -> CapabilityQueryError {
    CapabilityQueryError::new(capability_error_name(error))
}
