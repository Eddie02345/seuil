//! Black-box acceptance tests for capability-aware BLE advertising (issue #23).
//!
//! Covers the capability probe, legacy and scan response byte budgets, FR-043
//! carrier ordering and fallback, FR-044 registration error classification and
//! retry scope, unchanged FR-045 parser results, the NFR-011 adapter profile
//! matrix, and redacted fallback/error observability.
//!
//! Tests drive the advertiser through the public `AdvertisementBackend` seam
//! with a scripted test double; no live BlueZ service or Bluetooth hardware is
//! used. Physical adapter behavior remains unverified hardware territory.

#![allow(dead_code)]
// Included source modules carry items this harness does not consume.
#![allow(unused_imports)]

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[path = "../src/protocol/mod.rs"]
mod protocol;

#[path = "../src/auth/mod.rs"]
mod auth;

#[path = "../src/config.rs"]
mod config;

#[path = "../src/ble/mod.rs"]
mod ble;

use auth::ble_keys::BleKeyDerivation;
use ble::advertisement::{
    AdvertisementBackend, AdvertisementCandidate, AdvertisementCarrier, AdvertiserExit,
    AdvertiserSupervisor, BASE_PAYLOAD_LEN, BlueZAdvertisementBackend, CapabilityProfile,
    CapabilityQueryError, ERR_ALREADY_EXISTS, ERR_DBUS_INVALID_ARGS, ERR_IN_PROGRESS,
    ERR_INVALID_ARGUMENTS, ERR_NOT_PERMITTED, ERR_NOT_READY, ERR_NOT_SUPPORTED, FLAGS_AD_LEN,
    FULL_PAYLOAD_LEN, FallbackReason, InterfaceProbeResult, LE_ADVERTISING_MANAGER_INTERFACE,
    LEGACY_ADV_MAX_LEN, LEGACY_MANUFACTURER_PAYLOAD_MAX_LEN, MANUFACTURER_AD_HEADER_LEN,
    PowerEvent, RegistrationError, RejectionClass, SCAN_RESPONSE_FULL_ENTRY_LEN,
    SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY, SCAN_RESPONSE_MAX_LEN, SECONDARY_CHANNEL_PROPERTY,
    SupervisorAction, SupportedCapabilities, advertiser_loop, advertiser_task,
    advertising_manager_path, carrier_order, classify_registration_error,
    confirm_experimental_property, legacy_advertising_total_len, parse_bluez_interface_definition,
    parse_bluez_version, parse_interface_properties, parse_le_advertisement_interface_xml,
    query_capability_profile, register_account_state, register_candidates, scan_response_entry_len,
    validate_extended_manufacturer_payload, validate_legacy_manufacturer_payload,
    validate_scan_response_manufacturer_payload,
};
use ble::{AdvUpdate, BudsAdRecord};
use protocol::{AudioState, DeviceType};

const DEVICE_KIND_BUDS: u8 = 4;
const BLUEZ_FAILED: &str = "org.bluez.Error.Failed";
const BLUEZ_UNKNOWN: &str = "org.bluez.Error.SomethingElse";
const INSTALLED_INTERFACE_XML: &str = r#"
<node>
  <interface name="org.bluez.LEAdvertisement1">
    <method name="Release"/>
    <property name="Type" type="s" access="readwrite"/>
    <property name="ManufacturerData" type="a{qv}" access="readwrite"/>
    <property name="ScanResponseManufacturerData" type="a{qv}" access="readwrite"/>
    <property name="SecondaryChannel" type="s" access="readwrite"/>
  </interface>
</node>
"#;

const SECRET_KEY: &[u8] = b"SECRET-ACCOUNT-KEY-0123456789ABC";
const BASE_SECRET_PAYLOAD: &[u8] = b"BASE-SECRET-PAYLOAD-01";
const FULL_SECRET_PAYLOAD: &[u8] = b"FULL-PAYLOAD-BYTES-SECRET!";

/// Scripted test double for `AdvertisementBackend`.
#[derive(Clone)]
struct ScriptedBackend {
    state: Arc<Mutex<BackendState>>,
}

struct BackendState {
    events: Vec<&'static str>,
    query: Option<Result<SupportedCapabilities, CapabilityQueryError>>,
    register_results: VecDeque<Result<(), RegistrationError>>,
    repeat_result: Option<Result<(), RegistrationError>>,
    candidates: Vec<AdvertisementCandidate>,
    unregister_count: usize,
    unregister_result: Option<RegistrationError>,
}

impl ScriptedBackend {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(BackendState {
                events: Vec::new(),
                query: None,
                register_results: VecDeque::new(),
                repeat_result: None,
                candidates: Vec::new(),
                unregister_count: 0,
                unregister_result: None,
            })),
        }
    }

    fn with_query_ok(self, capabilities: SupportedCapabilities) -> Self {
        self.state.lock().unwrap().query = Some(Ok(capabilities));
        self
    }

    fn with_query_err(self, error_name: &str) -> Self {
        self.state.lock().unwrap().query = Some(Err(CapabilityQueryError::new(error_name)));
        self
    }

    fn with_register_results(self, results: Vec<Result<(), RegistrationError>>) -> Self {
        {
            let mut state = self.state.lock().unwrap();
            state.register_results = results.into();
            state.repeat_result = None;
        }
        self
    }

    fn with_register_repeat(self, result: Result<(), RegistrationError>) -> Self {
        {
            let mut state = self.state.lock().unwrap();
            state.repeat_result = Some(result);
            state.register_results.clear();
        }
        self
    }

    fn with_unregister_error(self, error: RegistrationError) -> Self {
        self.state.lock().unwrap().unregister_result = Some(error);
        self
    }

    fn events(&self) -> Vec<&'static str> {
        self.state.lock().unwrap().events.clone()
    }

    fn candidates(&self) -> Vec<AdvertisementCandidate> {
        self.state.lock().unwrap().candidates.clone()
    }

    fn register_count(&self) -> usize {
        self.state.lock().unwrap().candidates.len()
    }

    fn unregister_count(&self) -> usize {
        self.state.lock().unwrap().unregister_count
    }
}

#[async_trait::async_trait]
impl AdvertisementBackend for ScriptedBackend {
    async fn query_capabilities(&self) -> Result<SupportedCapabilities, CapabilityQueryError> {
        let mut state = self.state.lock().unwrap();
        state.events.push("query");
        state
            .query
            .clone()
            .unwrap_or_else(|| Err(CapabilityQueryError::new("unscripted capability query")))
    }

    async fn register(&self, candidate: &AdvertisementCandidate) -> Result<(), RegistrationError> {
        let mut state = self.state.lock().unwrap();
        state.events.push("register");
        state.candidates.push(candidate.clone());
        state
            .register_results
            .pop_front()
            .or_else(|| state.repeat_result.clone())
            .unwrap_or(Ok(()))
    }

    async fn unregister(&self) -> Result<(), RegistrationError> {
        let mut state = self.state.lock().unwrap();
        state.events.push("unregister");
        state.unregister_count += 1;
        match state.unregister_result.clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// Captures `tracing` output for redaction and warning-content assertions.
#[derive(Clone, Default)]
struct CapturedLogs {
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl CapturedLogs {
    fn new() -> Self {
        Self::default()
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.buffer.lock().unwrap()).into_owned()
    }
}

struct CapturedWriter(Arc<Mutex<Vec<u8>>>);

impl Write for CapturedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedLogs {
    type Writer = CapturedWriter;

    fn make_writer(&'a self) -> Self::Writer {
        CapturedWriter(self.buffer.clone())
    }
}

fn capture_guard(logs: &CapturedLogs) -> tracing::subscriber::DefaultGuard {
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    tracing::subscriber::set_default(subscriber)
}

fn confirmed_capabilities(
    max_adv_len: u8,
    max_scn_rsp_len: u8,
    channels: &[&str],
) -> SupportedCapabilities {
    SupportedCapabilities {
        max_adv_len,
        max_scn_rsp_len,
        supported_secondary_channels: channels.iter().map(|c| (*c).to_string()).collect(),
        bluez_version: Some("5.83".to_string()),
        interface_probe: InterfaceProbeResult::Confirmed,
        interface_properties: vec![
            SECONDARY_CHANNEL_PROPERTY.to_string(),
            SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY.to_string(),
        ],
    }
}

fn extended_and_scan_profile() -> CapabilityProfile {
    CapabilityProfile::from_capabilities(confirmed_capabilities(60, 30, &["2M"]))
}

fn extended_only_profile() -> CapabilityProfile {
    CapabilityProfile::from_capabilities(confirmed_capabilities(60, 29, &["2M"]))
}

fn scan_only_profile() -> CapabilityProfile {
    CapabilityProfile::from_capabilities(confirmed_capabilities(31, 30, &[]))
}

fn neither_profile() -> CapabilityProfile {
    CapabilityProfile::from_capabilities(confirmed_capabilities(31, 29, &[]))
}

fn base_payload() -> Vec<u8> {
    vec![0x22; BASE_PAYLOAD_LEN]
}

fn full_payload() -> Vec<u8> {
    vec![0x26; FULL_PAYLOAD_LEN]
}

fn accepted() -> Result<(), RegistrationError> {
    Ok(())
}

fn rejected(error_name: &str) -> Result<(), RegistrationError> {
    Err(RegistrationError::named(error_name))
}

fn hex_and_debug_forms(bytes: &[u8]) -> Vec<String> {
    let mut forms = vec![
        hex::encode(bytes),
        hex::encode_upper(bytes),
        format!("{bytes:?}"),
        bytes
            .iter()
            .map(|b| b.to_string())
            .collect::<Vec<_>>()
            .join(", "),
    ];
    if let Ok(text) = std::str::from_utf8(bytes) {
        forms.push(text.to_string());
    }
    forms
}

fn assert_logs_do_not_leak(logs: &str, sensitive: &[u8], label: &str) {
    let lower = logs.to_ascii_lowercase();
    for form in hex_and_debug_forms(sensitive) {
        let needle = form.to_ascii_lowercase();
        assert!(
            !needle.is_empty() && !lower.contains(&needle),
            "{label} leaked sensitive bytes in form {form:?}: {logs}"
        );
    }
}

struct ConfigDirGuard {
    previous: Option<OsString>,
}

impl ConfigDirGuard {
    fn set(path: &std::path::Path) -> Self {
        let previous = std::env::var_os("MCFDS_CONFIG_DIR");
        // SAFETY: tests in this binary only guard this variable locally; the
        // config test skips its override assertion while the variable is set.
        unsafe {
            std::env::set_var("MCFDS_CONFIG_DIR", path);
        }
        Self { previous }
    }
}

impl Drop for ConfigDirGuard {
    fn drop(&mut self) {
        // SAFETY: restores the value captured when the guard was created.
        unsafe {
            match &self.previous {
                Some(previous) => std::env::set_var("MCFDS_CONFIG_DIR", previous),
                None => std::env::remove_var("MCFDS_CONFIG_DIR"),
            }
        }
    }
}

struct EnvVarGuard {
    key: &'static str,
    previous: Option<OsString>,
}

impl EnvVarGuard {
    fn set(key: &'static str, value: impl Into<OsString>) -> Self {
        let previous = std::env::var_os(key);
        let value = value.into();
        // SAFETY: test-local environment override restored by Drop.
        unsafe {
            std::env::set_var(key, value);
        }
        Self { key, previous }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        // SAFETY: restores the value captured when the guard was created.
        unsafe {
            match &self.previous {
                Some(previous) => std::env::set_var(self.key, previous),
                None => std::env::remove_var(self.key),
            }
        }
    }
}

struct PrivateBus {
    address: String,
    pid: u32,
}

impl PrivateBus {
    fn start() -> Self {
        let output = std::process::Command::new("dbus-daemon")
            .args(["--session", "--fork", "--print-address=1", "--print-pid=1"])
            .output()
            .expect("dbus-daemon must be available");
        assert!(
            output.status.success(),
            "dbus-daemon failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut lines = stdout.lines();
        let address = lines
            .next()
            .expect("dbus-daemon prints an address")
            .trim()
            .to_string();
        let pid = lines
            .next()
            .expect("dbus-daemon prints a pid")
            .trim()
            .parse()
            .expect("dbus-daemon pid parses");
        Self { address, pid }
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = std::process::Command::new("kill")
            .arg(self.pid.to_string())
            .status();
    }
}

/// [SCN-001 | spec-ble-advertisement | FR-042 | UR-013 | BR-009 | BT-001]
/// GIVEN capabilities have not been queried, WHEN the advertiser loop starts
/// with an injected Bluetooth address, THEN the backend receives the
/// capability query before the first registration attempt and the query runs
/// once without reading stored credentials.
#[tokio::test]
async fn capability_query_precedes_first_registration() {
    let backend = ScriptedBackend::new().with_query_ok(confirmed_capabilities(60, 30, &["2M"]));
    let backend_for_loop = backend.clone();
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let mut keys = BleKeyDerivation::new(SECRET_KEY.to_vec());
    let bt_address = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    tx.send(AdvUpdate::Audio(AudioState::Streaming))
        .await
        .expect("send initial state update");

    let handle = tokio::spawn(async move {
        advertiser_loop(&backend_for_loop, &mut keys, &mut rx, bt_address).await
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while backend.register_count() == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "advertiser did not reach first registration: events={:?}",
            backend.events()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    handle.abort();
    let _ = handle.await;
    drop(tx);

    let events = backend.events();
    let query_pos = events
        .iter()
        .position(|event| *event == "query")
        .expect("capability query must be observable");
    let register_pos = events
        .iter()
        .position(|event| *event == "register")
        .expect("registration must be observable");
    assert!(
        query_pos < register_pos,
        "query must precede first registration: {events:?}"
    );
    assert_eq!(
        events.iter().filter(|event| **event == "query").count(),
        1,
        "capability query must run before registration: {events:?}"
    );
}

/// [SCN-001 | SCN-025 | SCN-026 | spec-ble-advertisement | FR-042 | FR-043 |
/// NFR-011 | UR-013 | BR-009 | BT-001 | TC-001]
/// The capability probe targets `org.bluez.LEAdvertisingManager1` on the
/// adapter object `/org/bluez/hciN` for every adapter name.
#[test]
fn capability_query_targets_advertising_manager_on_adapter_path() {
    assert_eq!(
        LE_ADVERTISING_MANAGER_INTERFACE,
        "org.bluez.LEAdvertisingManager1"
    );
    assert_eq!(advertising_manager_path("hci0"), "/org/bluez/hci0");
    assert_eq!(advertising_manager_path("hci1"), "/org/bluez/hci1");
    assert_eq!(advertising_manager_path("hci7"), "/org/bluez/hci7");
    assert_eq!(advertising_manager_path("hci10"), "/org/bluez/hci10");
    for adapter in ["hci0", "hci1", "hci12"] {
        let path = advertising_manager_path(adapter);
        assert!(
            path.starts_with("/org/bluez/"),
            "adapter path must be rooted at /org/bluez/: {path}"
        );
        assert_eq!(path, format!("/org/bluez/{adapter}"));
    }
}

/// [SCN-001 | spec-ble-advertisement | FR-042 | UR-013 | BR-009 | BT-001]
/// A successful capability query maps backend-reported capabilities through
/// the support-confirmation predicate into the profile used for registration.
#[tokio::test]
async fn capability_query_profile_matches_confirmed_capabilities() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let capabilities = confirmed_capabilities(60, 30, &["2M"]);
    let backend = ScriptedBackend::new().with_query_ok(capabilities.clone());
    let profile = query_capability_profile(&backend).await;
    assert_eq!(profile, CapabilityProfile::from_capabilities(capabilities));
    assert_eq!(backend.events(), vec!["query"]);
    assert!(profile.query_succeeded);
    assert!(profile.extended_advertising_available);
    assert!(profile.scan_response_available);
}

/// [SCN-002 | SCN-003 | SCN-004 | SCN-005 | spec-ble-advertisement | FR-042 |
/// UR-013 | BR-009 | BT-001 | BT-002]
/// Legacy budgets: 22-byte base payload is 29 bytes total; exact 31-byte
/// total and 24-byte manufacturer payload boundaries are accepted; 32-byte
/// total, 25-byte payload, and the 26-byte full payload are rejected.
#[test]
fn legacy_budget_accepts_exact_boundary_and_rejects_oversize() {
    assert_eq!(legacy_advertising_total_len(22), 29);
    assert_eq!(
        legacy_advertising_total_len(22),
        FLAGS_AD_LEN + MANUFACTURER_AD_HEADER_LEN + 22
    );
    assert!(legacy_advertising_total_len(22) <= LEGACY_ADV_MAX_LEN);

    let base = validate_legacy_manufacturer_payload(AdvertisementCarrier::BaseFallback, 22)
        .expect("22-byte base payload fits legacy limits");
    assert_eq!(base.payload_bytes, 22);
    assert_eq!(base.total_bytes, 29);

    let exact_payload =
        validate_legacy_manufacturer_payload(AdvertisementCarrier::BaseFallback, 24)
            .expect("24-byte payload is the exact accepted boundary");
    assert_eq!(exact_payload.total_bytes, 31);
    assert_eq!(legacy_advertising_total_len(24), 31);

    let exact_total = validate_legacy_manufacturer_payload(AdvertisementCarrier::LegacyBase, 24)
        .expect("31-byte total is the exact accepted boundary");
    assert_eq!(exact_total.total_bytes, LEGACY_ADV_MAX_LEN);

    let oversize_payload =
        validate_legacy_manufacturer_payload(AdvertisementCarrier::BaseFallback, 25)
            .expect_err("25-byte payload exceeds the 24-byte limit with Flags AD");
    assert_eq!(oversize_payload.payload_bytes, 25);
    assert_eq!(oversize_payload.carrier, AdvertisementCarrier::BaseFallback);
    assert!(!oversize_payload.budget.is_empty());
    assert!(oversize_payload.required_bytes > oversize_payload.limit_bytes);

    let oversize_total = validate_legacy_manufacturer_payload(AdvertisementCarrier::LegacyBase, 26)
        .expect_err("26-byte payload is 33 bytes total and must be rejected");
    assert_eq!(legacy_advertising_total_len(26), 33);
    assert!(oversize_total.required_bytes > oversize_total.limit_bytes);

    let empty = validate_legacy_manufacturer_payload(AdvertisementCarrier::LegacyBase, 0)
        .expect("empty payload is within legacy limits");
    assert_eq!(empty.payload_bytes, 0);
    assert_eq!(empty.total_bytes, FLAGS_AD_LEN + MANUFACTURER_AD_HEADER_LEN);
}

/// [SCN-006 | SCN-007 | SCN-008 | spec-ble-advertisement | FR-042 | UR-013 |
/// BR-009 | BT-003]
/// Scan response budgets: Flags AD is omitted; 26-byte payload yields a
/// 30-byte entry; 31-byte entry (27-byte payload) accepted; 32-byte entry
/// (28-byte payload) rejected.
#[test]
fn scan_response_budget_omits_flags_and_checks_31_byte_entry() {
    assert_eq!(scan_response_entry_len(26), 30);
    assert_eq!(SCAN_RESPONSE_FULL_ENTRY_LEN, 30);
    assert_eq!(scan_response_entry_len(26), 26 + MANUFACTURER_AD_HEADER_LEN);
    assert_eq!(
        scan_response_entry_len(26),
        legacy_advertising_total_len(26) - FLAGS_AD_LEN,
        "scan response must omit the 3-byte Flags AD"
    );
    assert!(scan_response_entry_len(26) <= SCAN_RESPONSE_MAX_LEN);

    let full = validate_scan_response_manufacturer_payload(AdvertisementCarrier::ScanResponse, 26)
        .expect("30-byte scan response entry fits 31 bytes");
    assert_eq!(full.payload_bytes, 26);
    assert_eq!(full.total_bytes, 30);

    let exact = validate_scan_response_manufacturer_payload(AdvertisementCarrier::ScanResponse, 27)
        .expect("31-byte scan response entry is accepted");
    assert_eq!(exact.total_bytes, SCAN_RESPONSE_MAX_LEN);

    let over = validate_scan_response_manufacturer_payload(AdvertisementCarrier::ScanResponse, 28)
        .expect_err("32-byte scan response entry is rejected");
    assert_eq!(over.payload_bytes, 28);
    assert_eq!(over.carrier, AdvertisementCarrier::ScanResponse);
    assert!(over.required_bytes > over.limit_bytes);

    let empty = validate_scan_response_manufacturer_payload(AdvertisementCarrier::ScanResponse, 0)
        .expect("empty scan response is valid");
    assert_eq!(empty.total_bytes, MANUFACTURER_AD_HEADER_LEN);
}

/// [SCN-009 | spec-ble-advertisement | FR-042 | FR-043 | UR-013 | BR-009 |
/// BT-004 | TC-004]
/// Extended advertising validator honors the reported MaxAdvLen capacity,
/// including Flags AD and manufacturer AD overhead.
#[test]
fn extended_budget_honors_max_adv_len() {
    assert_eq!(
        legacy_advertising_total_len(FULL_PAYLOAD_LEN),
        FLAGS_AD_LEN + MANUFACTURER_AD_HEADER_LEN + FULL_PAYLOAD_LEN
    );
    let fits = validate_extended_manufacturer_payload(AdvertisementCarrier::Extended, 26, 33)
        .expect("26-byte payload plus AD overhead fits MaxAdvLen 33");
    assert_eq!(fits.payload_bytes, 26);
    assert_eq!(fits.total_bytes, 33);

    let too_small = validate_extended_manufacturer_payload(AdvertisementCarrier::Extended, 26, 32)
        .expect_err("26-byte payload plus AD overhead exceeds MaxAdvLen 32");
    assert_eq!(too_small.carrier, AdvertisementCarrier::Extended);
    assert!(too_small.required_bytes > too_small.limit_bytes);

    let rejects = validate_extended_manufacturer_payload(AdvertisementCarrier::Extended, 65, 64)
        .expect_err("payload over MaxAdvLen is rejected");
    assert_eq!(rejects.carrier, AdvertisementCarrier::Extended);
    assert!(rejects.required_bytes > rejects.limit_bytes);
}

/// [SCN-009 | SCN-010 | SCN-011 | SCN-012 | SCN-025 | SCN-026 | SCN-027 |
/// SCN-028 | SCN-033 | spec-ble-advertisement | FR-043 | UR-013 | BR-009 |
/// NFR-011 | BT-004 | BT-005 | BT-009]
/// Carrier order is always extended, scan response, then 22-byte base
/// fallback when a full payload exists; a base-only payload uses LegacyBase.
#[test]
fn carrier_order_follows_fr043_across_profiles() {
    use AdvertisementCarrier::{BaseFallback, Extended, LegacyBase, ScanResponse};

    assert_eq!(
        carrier_order(&extended_and_scan_profile(), true),
        vec![Extended, ScanResponse, BaseFallback],
        "extended is preferred when both carriers are confirmed"
    );
    assert_eq!(
        carrier_order(&extended_only_profile(), true),
        vec![Extended, BaseFallback]
    );
    assert_eq!(
        carrier_order(&scan_only_profile(), true),
        vec![ScanResponse, BaseFallback]
    );
    assert_eq!(carrier_order(&neither_profile(), true), vec![BaseFallback]);
    assert_eq!(
        carrier_order(&CapabilityProfile::conservative(), true),
        vec![BaseFallback],
        "conservative profile keeps base fallback"
    );
    assert_eq!(
        carrier_order(&extended_and_scan_profile(), false),
        vec![LegacyBase],
        "22-byte base advertisement does not use extended or scan response"
    );
}

/// [SCN-025 | SCN-026 | SCN-027 | SCN-028 | SCN-029 | SCN-033 |
/// spec-ble-advertisement | FR-042 | FR-043 | NFR-011 | UR-013 | BR-009 |
/// TC-008 | BT-009]
/// Capability profiles enable carriers only at both boundaries and only when
/// the support-confirmation predicate is true.
#[test]
fn capability_profile_derivation_boundaries_and_predicates() {
    let both = CapabilityProfile::from_capabilities(confirmed_capabilities(60, 30, &["2M"]));
    assert!(both.query_succeeded);
    assert!(both.secondary_channel_confirmed);
    assert!(both.scan_response_manufacturer_data_confirmed);
    assert!(both.extended_advertising_available);
    assert!(both.scan_response_available);

    let adv_len_boundary =
        CapabilityProfile::from_capabilities(confirmed_capabilities(32, 30, &["2M"]));
    assert!(adv_len_boundary.extended_advertising_available);
    let adv_len_too_small =
        CapabilityProfile::from_capabilities(confirmed_capabilities(31, 30, &["2M"]));
    assert!(
        !adv_len_too_small.extended_advertising_available,
        "MaxAdvLen must be above the 31-byte legacy limit"
    );

    let no_channels = CapabilityProfile::from_capabilities(confirmed_capabilities(60, 30, &[]));
    assert!(
        !no_channels.extended_advertising_available,
        "empty SupportedSecondaryChannels disables extended advertising"
    );

    let scn_len_boundary =
        CapabilityProfile::from_capabilities(confirmed_capabilities(31, 30, &[]));
    assert!(scn_len_boundary.scan_response_available);
    let scn_len_too_small =
        CapabilityProfile::from_capabilities(confirmed_capabilities(31, 29, &[]));
    assert!(
        !scn_len_too_small.scan_response_available,
        "MaxScnRspLen below 30 disables scan response"
    );

    let old_bluez = CapabilityProfile::from_capabilities(SupportedCapabilities {
        bluez_version: Some("5.82".to_string()),
        ..confirmed_capabilities(60, 30, &["2M"])
    });
    assert!(!old_bluez.secondary_channel_confirmed);
    assert!(!old_bluez.scan_response_manufacturer_data_confirmed);
    assert!(!old_bluez.extended_advertising_available);
    assert!(!old_bluez.scan_response_available);

    let unconfirmed_probe = CapabilityProfile::from_capabilities(SupportedCapabilities {
        interface_probe: InterfaceProbeResult::Unconfirmed,
        ..confirmed_capabilities(60, 30, &["2M"])
    });
    assert!(!unconfirmed_probe.secondary_channel_confirmed);
    assert!(!unconfirmed_probe.scan_response_manufacturer_data_confirmed);
    assert!(!unconfirmed_probe.extended_advertising_available);
    assert!(!unconfirmed_probe.scan_response_available);

    let missing_scan_property = CapabilityProfile::from_capabilities(SupportedCapabilities {
        interface_properties: vec![SECONDARY_CHANNEL_PROPERTY.to_string()],
        ..confirmed_capabilities(60, 30, &["2M"])
    });
    assert!(missing_scan_property.extended_advertising_available);
    assert!(!missing_scan_property.scan_response_available);

    let missing_secondary_property = CapabilityProfile::from_capabilities(SupportedCapabilities {
        interface_properties: vec![SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY.to_string()],
        ..confirmed_capabilities(60, 30, &["2M"])
    });
    assert!(!missing_secondary_property.extended_advertising_available);
    assert!(missing_secondary_property.scan_response_available);

    let conservative = CapabilityProfile::conservative();
    assert!(!conservative.query_succeeded);
    assert!(!conservative.secondary_channel_confirmed);
    assert!(!conservative.scan_response_manufacturer_data_confirmed);
    assert!(!conservative.extended_advertising_available);
    assert!(!conservative.scan_response_available);
}

/// [SCN-029 | SCN-033 | spec-ble-advertisement | FR-043 | UR-013 | BR-009 |
/// TC-008 | BT-005 | BT-009]
/// Support confirmation requires an installed BlueZ version at least 5.83 and
/// interface data listing the exact experimental property.
#[test]
fn experimental_property_confirmation_requires_version_and_interface_data() {
    assert_eq!(parse_bluez_version("5.83"), Some((5, 83)));
    assert_eq!(parse_bluez_version("5.83.1"), Some((5, 83)));
    assert_eq!(parse_bluez_version("5.90"), Some((5, 90)));
    assert_eq!(parse_bluez_version("6.0"), Some((6, 0)));
    assert_eq!(parse_bluez_version("5.82"), Some((5, 82)));
    assert_eq!(parse_bluez_version(""), None);
    assert_eq!(parse_bluez_version("not-a-version"), None);

    let confirmed = confirmed_capabilities(60, 30, &["2M"]);
    assert!(confirm_experimental_property(
        &confirmed,
        SECONDARY_CHANNEL_PROPERTY
    ));
    assert!(confirm_experimental_property(
        &confirmed,
        SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
    ));
    assert!(!confirm_experimental_property(
        &confirmed,
        "UnknownProperty"
    ));

    let old = SupportedCapabilities {
        bluez_version: Some("5.82".to_string()),
        ..confirmed.clone()
    };
    assert!(!confirm_experimental_property(
        &old,
        SECONDARY_CHANNEL_PROPERTY
    ));
    assert!(!confirm_experimental_property(
        &old,
        SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
    ));

    let no_version = SupportedCapabilities {
        bluez_version: None,
        ..confirmed.clone()
    };
    assert!(!confirm_experimental_property(
        &no_version,
        SECONDARY_CHANNEL_PROPERTY
    ));

    let unconfirmed = SupportedCapabilities {
        interface_probe: InterfaceProbeResult::Unconfirmed,
        ..confirmed.clone()
    };
    assert!(!confirm_experimental_property(
        &unconfirmed,
        SECONDARY_CHANNEL_PROPERTY
    ));
    assert!(!confirm_experimental_property(
        &unconfirmed,
        SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
    ));

    let missing_property = SupportedCapabilities {
        interface_properties: vec![SECONDARY_CHANNEL_PROPERTY.to_string()],
        ..confirmed
    };
    assert!(!confirm_experimental_property(
        &missing_property,
        SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
    ));
}

/// [SCN-029 | SCN-033 | spec-ble-advertisement | FR-042 | FR-043 | UR-013 |
/// BR-009 | TC-001 | TC-004 | BT-005 | BT-009]
/// Installed D-Bus interface XML data supplies the property list read by the
/// support-confirmation predicate; empty or unrelated XML yields no support.
#[test]
fn interface_xml_parser_feeds_experimental_property_predicate() {
    let properties =
        parse_interface_properties(INSTALLED_INTERFACE_XML, "org.bluez.LEAdvertisement1");
    assert!(properties.iter().any(|p| p == "ManufacturerData"));
    assert!(
        properties
            .iter()
            .any(|p| p == SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY)
    );
    assert!(properties.iter().any(|p| p == SECONDARY_CHANNEL_PROPERTY));

    assert_eq!(
        parse_le_advertisement_interface_xml(INSTALLED_INTERFACE_XML),
        properties
    );
    assert_eq!(
        parse_bluez_interface_definition(INSTALLED_INTERFACE_XML),
        properties
    );

    assert!(parse_interface_properties("", "org.bluez.LEAdvertisement1").is_empty());
    assert!(parse_interface_properties(INSTALLED_INTERFACE_XML, "org.example.Other").is_empty());
    assert!(parse_le_advertisement_interface_xml("<node/>").is_empty());
    assert!(parse_bluez_interface_definition("not xml").is_empty());
    let nameless_property = r#"<node><interface name="org.bluez.LEAdvertisement1"><property type="a{qv}"/></interface></node>"#;
    assert!(parse_interface_properties(nameless_property, "org.bluez.LEAdvertisement1").is_empty());
    let unclosed_name = r#"<node><interface name="org.bluez.LEAdvertisement1"><property name="Broken></interface></node>"#;
    assert!(parse_interface_properties(unclosed_name, "org.bluez.LEAdvertisement1").is_empty());
    let unterminated_interface =
        r#"<interface name="org.bluez.LEAdvertisement1"><property name="OnlyOne"/>"#;
    assert_eq!(
        parse_interface_properties(unterminated_interface, "org.bluez.LEAdvertisement1"),
        vec!["OnlyOne".to_string()]
    );

    let capabilities = SupportedCapabilities {
        max_adv_len: 60,
        max_scn_rsp_len: 30,
        supported_secondary_channels: vec!["2M".to_string()],
        bluez_version: Some("5.83".to_string()),
        interface_probe: InterfaceProbeResult::Confirmed,
        interface_properties: properties,
    };
    assert!(confirm_experimental_property(
        &capabilities,
        SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
    ));
    assert!(confirm_experimental_property(
        &capabilities,
        SECONDARY_CHANNEL_PROPERTY
    ));
}

/// [SCN-009 | SCN-010 | SCN-025 | spec-ble-advertisement | FR-043 | UR-013 |
/// BR-009 | BT-004 | TC-004]
/// Extended advertising carries the full 26-byte payload through
/// SecondaryChannel and does not depend on scan response data.
#[tokio::test]
async fn register_candidates_selects_extended_for_full_payload() {
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let profile = extended_and_scan_profile();
    let base = base_payload();
    let full = full_payload();

    let selected = register_candidates(&backend, &profile, base.clone(), Some(full.clone()))
        .await
        .expect("extended registration must succeed");

    assert_eq!(selected, AdvertisementCarrier::Extended);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    let candidate = &candidates[0];
    assert_eq!(candidate.carrier, AdvertisementCarrier::Extended);
    assert_eq!(candidate.manufacturer_data, full);
    assert_eq!(candidate.scan_response_manufacturer_data, None);
    assert_eq!(candidate.secondary_channel.as_deref(), Some("2M"));
    assert!(candidate.has_experimental_properties());
    assert!(candidate.validate(60).is_ok());
    assert_eq!(backend.unregister_count(), 0);
}

/// [SCN-011 | SCN-026 | spec-ble-advertisement | FR-043 | UR-013 | BR-009 |
/// NFR-011 | BT-005 | TC-004]
/// Scan response carries the full 26-byte payload in
/// ScanResponseManufacturerData while ManufacturerData carries the valid
/// 22-byte base advertisement within legacy limits.
#[tokio::test]
async fn register_candidates_selects_scan_response_with_valid_base() {
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let profile = scan_only_profile();
    let base = base_payload();
    let full = full_payload();

    let selected = register_candidates(&backend, &profile, base.clone(), Some(full.clone()))
        .await
        .expect("scan response registration must succeed");

    assert_eq!(selected, AdvertisementCarrier::ScanResponse);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    let candidate = &candidates[0];
    assert_eq!(candidate.carrier, AdvertisementCarrier::ScanResponse);
    assert_eq!(candidate.manufacturer_data, base);
    assert_eq!(candidate.scan_response_manufacturer_data, Some(full));
    assert_eq!(candidate.secondary_channel, None);
    assert!(candidate.has_experimental_properties());
    assert!(candidate.validate(31).is_ok());
    assert!(
        validate_legacy_manufacturer_payload(
            AdvertisementCarrier::LegacyBase,
            candidate.manufacturer_data.len()
        )
        .is_ok()
    );
    assert_eq!(
        scan_response_entry_len(
            candidate
                .scan_response_manufacturer_data
                .as_ref()
                .unwrap()
                .len()
        ),
        30
    );
}

/// [SCN-012 | SCN-014 | SCN-027 | SCN-030 | spec-ble-advertisement | FR-042 |
/// FR-043 | UR-013 | BR-009 | NFR-011 | BT-005 | BT-009 | BT-010]
/// With neither carrier supported the 22-byte base payload is registered
/// within legacy limits and a fallback warning names carrier, budget, and
/// reason.
#[tokio::test]
async fn register_candidates_falls_back_to_base_payload_with_warning() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let profile = neither_profile();
    let base = base_payload();
    let full = full_payload();

    let selected = register_candidates(&backend, &profile, base.clone(), Some(full))
        .await
        .expect("base fallback registration must succeed");

    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    let candidate = &candidates[0];
    assert_eq!(candidate.carrier, AdvertisementCarrier::BaseFallback);
    assert_eq!(candidate.manufacturer_data, base);
    assert_eq!(candidate.scan_response_manufacturer_data, None);
    assert_eq!(candidate.secondary_channel, None);
    assert!(!candidate.has_experimental_properties());
    assert_eq!(candidate.manufacturer_data.len(), BASE_PAYLOAD_LEN);
    assert_eq!(
        legacy_advertising_total_len(candidate.manufacturer_data.len()),
        29
    );
    assert!(candidate.validate(31).is_ok());

    let text = logs.text().to_ascii_lowercase();
    assert!(
        text.contains(
            &AdvertisementCarrier::BaseFallback
                .as_str()
                .to_ascii_lowercase()
        ),
        "fallback warning must name the carrier: {text}"
    );
    assert!(
        text.contains(
            &FallbackReason::ScanResponseUnsupported
                .as_str()
                .to_ascii_lowercase()
        ),
        "fallback warning must name the reason: {text}"
    );
    assert!(
        text.contains("22") && text.contains("31"),
        "fallback warning must name payload and budget bytes: {text}"
    );
}

/// [SCN-033 | SCN-028 | spec-ble-advertisement | FR-043 | UR-013 | BR-009 |
/// NFR-011 | BT-005 | BT-009 | BT-010]
/// When MaxScnRspLen is at least 30 but the support-confirmation predicate is
/// unconfirmed, the experimental scan response property is never attempted
/// and the base fallback registers with a warning.
#[tokio::test]
async fn unconfirmed_scan_response_support_skips_experimental_carrier() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let capabilities = SupportedCapabilities {
        bluez_version: Some("5.82".to_string()),
        ..confirmed_capabilities(31, 30, &[])
    };
    let profile = CapabilityProfile::from_capabilities(capabilities);
    assert!(!profile.scan_response_available);

    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let base = base_payload();
    let full = full_payload();

    let selected = register_candidates(&backend, &profile, base.clone(), Some(full))
        .await
        .expect("unconfirmed scan response falls back to base");

    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    assert_eq!(
        backend.register_count(),
        1,
        "unconfirmed experimental property must not be attempted"
    );
    let candidates = backend.candidates();
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::BaseFallback);
    assert!(!candidates[0].has_experimental_properties());
    assert_eq!(candidates[0].manufacturer_data, base);
    assert_eq!(candidates[0].scan_response_manufacturer_data, None);

    let text = logs.text().to_ascii_lowercase();
    assert!(
        text.contains(
            &FallbackReason::ScanResponseSupportUnconfirmed
                .as_str()
                .to_ascii_lowercase()
        ),
        "warning must name unconfirmed scan response support: {text}"
    );
}

/// [SCN-013 | SCN-017 | SCN-033 | SCN-034 | spec-ble-advertisement | FR-043 |
/// FR-044 | UR-013 | BR-009 | BT-005 | BT-006 | TC-005]
/// A confirmed scan response property rejected by BlueZ is a capability
/// rejection that advances to the base fallback without a backoff loop.
#[tokio::test]
async fn rejected_scan_response_property_advances_to_base_fallback() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new()
        .with_register_results(vec![rejected(ERR_INVALID_ARGUMENTS), accepted()]);
    let profile = scan_only_profile();
    let base = base_payload();
    let full = full_payload();

    let selected = register_candidates(&backend, &profile, base.clone(), Some(full))
        .await
        .expect("scan response rejection must fall back to base");

    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 2, "must advance exactly once to fallback");
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::ScanResponse);
    assert!(candidates[0].has_experimental_properties());
    assert_eq!(candidates[1].carrier, AdvertisementCarrier::BaseFallback);
    assert!(!candidates[1].has_experimental_properties());
    assert_eq!(candidates[1].manufacturer_data, base);
    assert_eq!(
        classify_registration_error(Some(ERR_INVALID_ARGUMENTS), true),
        RejectionClass::CapabilityRejected
    );

    let text = logs.text().to_ascii_lowercase();
    assert!(
        text.contains(
            &AdvertisementCarrier::BaseFallback
                .as_str()
                .to_ascii_lowercase()
        ),
        "fallback warning must name the carrier: {text}"
    );
    assert!(
        text.contains(
            &FallbackReason::ScanResponseRejected
                .as_str()
                .to_ascii_lowercase()
        ),
        "fallback warning must name the rejected reason: {text}"
    );
}

/// [SCN-018 | SCN-009 | SCN-011 | spec-ble-advertisement | FR-043 | FR-044 |
/// UR-013 | BR-009 | BT-004 | BT-005 | BT-006 | TC-004 | TC-005]
/// Extended advertising capability rejection advances in FR-043 order to scan
/// response when confirmed, without a backoff retry loop.
#[tokio::test]
async fn extended_capability_rejection_advances_to_scan_response() {
    let backend =
        ScriptedBackend::new().with_register_results(vec![rejected(ERR_NOT_SUPPORTED), accepted()]);
    let profile = extended_and_scan_profile();
    let base = base_payload();
    let full = full_payload();

    let selected = register_candidates(&backend, &profile, base, Some(full))
        .await
        .expect("extended rejection advances to scan response");

    assert_eq!(selected, AdvertisementCarrier::ScanResponse);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::Extended);
    assert_eq!(candidates[1].carrier, AdvertisementCarrier::ScanResponse);
    assert_eq!(backend.unregister_count(), 0);
}

/// [SCN-015 | SCN-034 | spec-ble-advertisement | FR-044 | UR-013 | BR-009 |
/// BT-006 | TC-005]
/// AlreadyExists is a transient registration collision retried on the same
/// carrier with backoff under the existing policy.
#[tokio::test]
async fn already_exists_retries_same_carrier_with_backoff() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new()
        .with_register_results(vec![rejected(ERR_ALREADY_EXISTS), accepted()]);
    let profile = neither_profile();

    let selected = tokio::time::timeout(
        Duration::from_secs(5),
        register_candidates(&backend, &profile, base_payload(), None),
    )
    .await
    .expect("AlreadyExists retry must finish within the retry window")
    .expect("retry after AlreadyExists succeeds");

    assert_eq!(selected, AdvertisementCarrier::LegacyBase);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 2, "one retry after transient collision");
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::LegacyBase);
    assert_eq!(candidates[1].carrier, AdvertisementCarrier::LegacyBase);
    assert_eq!(
        candidates[0].manufacturer_data,
        candidates[1].manufacturer_data
    );
}

/// [SCN-015 | SCN-034 | spec-ble-advertisement | FR-044 | UR-013 | BR-009 |
/// BT-006 | TC-005]
/// InProgress is a transient registration collision retried on the same
/// carrier with backoff under the existing policy.
#[tokio::test]
async fn in_progress_retries_same_carrier_with_backoff() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend =
        ScriptedBackend::new().with_register_results(vec![rejected(ERR_IN_PROGRESS), accepted()]);
    let profile = neither_profile();

    let selected = tokio::time::timeout(
        Duration::from_secs(5),
        register_candidates(&backend, &profile, base_payload(), Some(full_payload())),
    )
    .await
    .expect("InProgress retry must finish within the retry window")
    .expect("retry after InProgress succeeds");

    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 2, "one retry after transient collision");
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::BaseFallback);
    assert_eq!(candidates[1].carrier, AdvertisementCarrier::BaseFallback);
}

/// [SCN-016 | SCN-032 | SCN-034 | spec-ble-advertisement | FR-044 | UR-013 |
/// BR-009 | BT-006 | TC-005]
/// BlueZ InvalidArguments on a legacy candidate without experimental
/// properties maps to payload-size rejection and does not loop or retry.
#[tokio::test]
async fn legacy_payload_size_rejection_does_not_retry() {
    let backend = ScriptedBackend::new().with_register_repeat(rejected(ERR_INVALID_ARGUMENTS));
    let profile = neither_profile();

    let exit = register_candidates(&backend, &profile, base_payload(), Some(full_payload()))
        .await
        .expect_err("payload-size rejection must not succeed");

    assert_eq!(
        exit,
        AdvertiserExit::RegistrationFailed {
            carrier: AdvertisementCarrier::BaseFallback,
            class: RejectionClass::PayloadSizeRejected,
        }
    );
    assert_eq!(
        backend.register_count(),
        1,
        "payload-size rejection must not enter a backoff retry loop"
    );
}

/// [SCN-005 | SCN-003 | SCN-017 | spec-ble-advertisement | FR-042 | FR-044 |
/// UR-013 | BR-009 | BT-002 | TC-002]
/// Locally oversize legacy candidates are rejected before any BlueZ
/// submission, including both the base-only and fallback paths.
#[tokio::test]
async fn local_oversize_legacy_payload_is_never_submitted() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let profile = neither_profile();
    let oversize_base = vec![0x25; 25];

    let exit = register_candidates(&backend, &profile, oversize_base.clone(), None)
        .await
        .expect_err("25-byte legacy payload must be rejected locally");
    assert_eq!(
        exit,
        AdvertiserExit::RegistrationFailed {
            carrier: AdvertisementCarrier::LegacyBase,
            class: RejectionClass::PayloadSizeRejected,
        }
    );
    assert_eq!(
        backend.register_count(),
        0,
        "no BlueZ submission is allowed"
    );

    let fallback_backend = ScriptedBackend::new().with_register_repeat(accepted());
    let exit = register_candidates(
        &fallback_backend,
        &profile,
        oversize_base,
        Some(full_payload()),
    )
    .await
    .expect_err("oversize base fallback payload must be rejected locally");
    assert_eq!(
        exit,
        AdvertiserExit::RegistrationFailed {
            carrier: AdvertisementCarrier::BaseFallback,
            class: RejectionClass::PayloadSizeRejected,
        }
    );
    assert_eq!(
        fallback_backend.register_count(),
        0,
        "oversize fallback must never be submitted to BlueZ"
    );

    let extended_backend = ScriptedBackend::new().with_register_repeat(accepted());
    let oversize_full = vec![0x41; 65];
    let selected = register_candidates(
        &extended_backend,
        &extended_only_profile(),
        base_payload(),
        Some(oversize_full),
    )
    .await
    .expect("local extended rejection advances to the base fallback");
    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = extended_backend.candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::BaseFallback);
    assert_eq!(candidates[0].manufacturer_data.len(), BASE_PAYLOAD_LEN);
    let text = logs.text().to_ascii_lowercase();
    assert!(
        text.contains(&FallbackReason::ExtendedRejected.as_str()),
        "extended local rejection must record the extended_rejected reason: {text}"
    );
}

/// [SCN-019 | SCN-032 | SCN-034 | spec-ble-advertisement | FR-043 | FR-044 |
/// UR-013 | BR-009 | BT-006 | BT-010 | TC-005 | TC-009]
/// Exhausting the carrier order reports failure naming the final carrier and
/// rejection class without an oversize submission or backoff loop.
#[tokio::test]
async fn exhausting_carrier_order_reports_final_carrier_and_class() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new().with_register_results(vec![
        rejected(ERR_NOT_SUPPORTED),
        rejected(ERR_NOT_PERMITTED),
        rejected(ERR_INVALID_ARGUMENTS),
    ]);
    let profile = extended_and_scan_profile();
    let base = BASE_SECRET_PAYLOAD.to_vec();
    let full = FULL_SECRET_PAYLOAD.to_vec();

    let exit = register_candidates(&backend, &profile, base, Some(full))
        .await
        .expect_err("all carriers rejected must report failure");

    assert_eq!(
        exit,
        AdvertiserExit::RegistrationFailed {
            carrier: AdvertisementCarrier::BaseFallback,
            class: RejectionClass::PayloadSizeRejected,
        }
    );
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 3, "each carrier attempted once");
    assert_eq!(
        candidates
            .iter()
            .map(|candidate| candidate.carrier)
            .collect::<Vec<_>>(),
        vec![
            AdvertisementCarrier::Extended,
            AdvertisementCarrier::ScanResponse,
            AdvertisementCarrier::BaseFallback,
        ]
    );

    let text = logs.text();
    let lower = text.to_ascii_lowercase();
    assert!(
        lower.contains(
            &AdvertisementCarrier::BaseFallback
                .as_str()
                .to_ascii_lowercase()
        ),
        "rejection record must name the final carrier: {text}"
    );
    assert!(
        lower.contains(
            &RejectionClass::PayloadSizeRejected
                .as_str()
                .to_ascii_lowercase()
        ),
        "rejection record must name the rejection class: {text}"
    );
    assert_logs_do_not_leak(&text, BASE_SECRET_PAYLOAD, "legacy rejection error");
    assert_logs_do_not_leak(&text, FULL_SECRET_PAYLOAD, "fallback rejection warning");
}

/// [SCN-034 | spec-ble-advertisement | FR-044 | UR-013 | BR-009 | BT-006 |
/// TC-005]
/// Adapter-not-ready returns a typed failure for the current carrier without
/// advancing to the next carrier and without backoff retry.
#[tokio::test]
async fn adapter_not_ready_does_not_advance_or_retry() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend =
        ScriptedBackend::new().with_register_results(vec![rejected(ERR_NOT_READY), accepted()]);
    let profile = extended_and_scan_profile();

    let exit = register_candidates(&backend, &profile, base_payload(), Some(full_payload()))
        .await
        .expect_err("adapter not ready must not be treated as success");

    assert_eq!(
        exit,
        AdvertiserExit::AdapterNotReady {
            carrier: AdvertisementCarrier::Extended,
        }
    );
    assert_eq!(
        backend.register_count(),
        1,
        "adapter not ready must not advance carriers or retry"
    );
    assert!(
        logs.text()
            .to_ascii_lowercase()
            .contains("adapter not ready"),
        "adapter-not-ready failure must be logged: {}",
        logs.text()
    );
}

/// [SCN-035 | SCN-034 | spec-ble-advertisement | FR-044 | UR-013 | BR-009 |
/// BT-006 | TC-005]
/// Unknown errors (including org.bluez.Error.Failed) advance at most once to
/// the next untried carrier and never enter a backoff retry loop.
#[tokio::test]
async fn unknown_registration_error_advances_at_most_once() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new().with_register_repeat(rejected(BLUEZ_FAILED));
    let profile = extended_and_scan_profile();

    let exit = register_candidates(&backend, &profile, base_payload(), Some(full_payload()))
        .await
        .expect_err("unknown rejection with repeated failure must fail");

    assert_eq!(
        exit,
        AdvertiserExit::RegistrationFailed {
            carrier: AdvertisementCarrier::ScanResponse,
            class: RejectionClass::Unknown,
        }
    );
    assert_eq!(
        backend.register_count(),
        2,
        "unknown rejection advances at most once"
    );
    let candidates = backend.candidates();
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::Extended);
    assert_eq!(candidates[1].carrier, AdvertisementCarrier::ScanResponse);
}

/// [SCN-035 | SCN-018 | spec-ble-advertisement | FR-044 | UR-013 | BR-009 |
/// BT-006 | TC-005]
/// GIVEN an unknown error on one carrier and an accepting next carrier, WHEN
/// the advertiser processes the rejection, THEN it advances once and succeeds
/// without a backoff loop.
#[tokio::test]
async fn unknown_registration_error_advances_once_to_next_carrier() {
    let backend =
        ScriptedBackend::new().with_register_results(vec![rejected(BLUEZ_UNKNOWN), accepted()]);
    let profile = extended_and_scan_profile();

    let selected = register_candidates(&backend, &profile, base_payload(), Some(full_payload()))
        .await
        .expect("unknown rejection advances once to an available carrier");

    assert_eq!(selected, AdvertisementCarrier::ScanResponse);
    assert_eq!(backend.register_count(), 2);
}

/// [SCN-034 | SCN-035 | SCN-016 | spec-ble-advertisement | FR-044 | UR-013 |
/// BR-009 | TC-005]
/// D-Bus error names map to every outcome class in the classification table;
/// `None` and unrecognized names map to `Unknown`.
#[test]
fn classify_registration_error_maps_every_error_class() {
    assert_eq!(
        classify_registration_error(Some(ERR_ALREADY_EXISTS), false),
        RejectionClass::TransientCollision
    );
    assert_eq!(
        classify_registration_error(Some(ERR_ALREADY_EXISTS), true),
        RejectionClass::TransientCollision
    );
    assert_eq!(
        classify_registration_error(Some(ERR_IN_PROGRESS), false),
        RejectionClass::TransientCollision
    );
    assert_eq!(
        classify_registration_error(Some(ERR_IN_PROGRESS), true),
        RejectionClass::TransientCollision
    );
    assert_eq!(
        classify_registration_error(Some(ERR_INVALID_ARGUMENTS), false),
        RejectionClass::PayloadSizeRejected
    );
    assert_eq!(
        classify_registration_error(Some(ERR_INVALID_ARGUMENTS), true),
        RejectionClass::CapabilityRejected
    );
    assert_eq!(
        classify_registration_error(Some(ERR_DBUS_INVALID_ARGS), true),
        RejectionClass::CapabilityRejected
    );
    assert_eq!(
        classify_registration_error(Some(ERR_NOT_SUPPORTED), true),
        RejectionClass::CapabilityRejected
    );
    assert_eq!(
        classify_registration_error(Some(ERR_NOT_PERMITTED), true),
        RejectionClass::CapabilityRejected
    );
    assert_eq!(
        classify_registration_error(Some(ERR_NOT_READY), false),
        RejectionClass::AdapterNotReady
    );
    assert_eq!(
        classify_registration_error(Some(ERR_NOT_READY), true),
        RejectionClass::AdapterNotReady
    );
    assert_eq!(
        classify_registration_error(Some(BLUEZ_FAILED), false),
        RejectionClass::Unknown
    );
    assert_eq!(
        classify_registration_error(Some(BLUEZ_FAILED), true),
        RejectionClass::Unknown
    );
    assert_eq!(
        classify_registration_error(Some(BLUEZ_UNKNOWN), true),
        RejectionClass::Unknown
    );
    assert_eq!(
        classify_registration_error(None, false),
        RejectionClass::Unknown
    );
    assert_eq!(
        classify_registration_error(None, true),
        RejectionClass::Unknown
    );
    assert_eq!(
        classify_registration_error(Some(""), true),
        RejectionClass::Unknown
    );
}

/// [SCN-028 | SCN-027 | SCN-030 | spec-ble-advertisement | FR-042 | FR-043 |
/// NFR-011 | UR-013 | BR-009 | BT-009 | BT-010]
/// Capability query failure yields the conservative profile, logs a capability
/// warning, and registers the 22-byte base fallback within legacy limits.
#[tokio::test]
async fn capability_query_failure_uses_conservative_profile_and_fallback() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend =
        ScriptedBackend::new().with_query_err("org.freedesktop.DBus.Error.ServiceUnknown");
    let base = base_payload();
    let full = full_payload();

    let profile = query_capability_profile(&backend).await;
    assert_eq!(profile, CapabilityProfile::conservative());
    assert!(!profile.query_succeeded);
    assert!(!profile.extended_advertising_available);
    assert!(!profile.scan_response_available);

    let selected = register_candidates(&backend, &profile, base.clone(), Some(full))
        .await
        .expect("conservative profile falls back to base payload");
    assert_eq!(selected, AdvertisementCarrier::BaseFallback);

    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::BaseFallback);
    assert_eq!(candidates[0].manufacturer_data, base);
    assert_eq!(candidates[0].manufacturer_data.len(), BASE_PAYLOAD_LEN);
    assert!(candidates[0].scan_response_manufacturer_data.is_none());
    assert!(candidates[0].secondary_channel.is_none());

    let text = logs.text().to_ascii_lowercase();
    assert!(
        text.contains(
            &FallbackReason::CapabilityQueryFailed
                .as_str()
                .to_ascii_lowercase()
        ),
        "capability query failure warning must name the reason: {text}"
    );
    assert!(
        text.contains(
            &AdvertisementCarrier::BaseFallback
                .as_str()
                .to_ascii_lowercase()
        ),
        "fallback warning must name the carrier: {text}"
    );
    assert!(
        text.contains("capabil") || text.contains("query"),
        "capability query failure must emit a capability warning: {text}"
    );
}

/// [SCN-002 | SCN-014 | SCN-009 | SCN-025 | spec-ble-advertisement | FR-042 |
/// FR-043 | UR-013 | BR-009 | NFR-011 | BT-001 | BT-004 | BT-009]
/// Registration for an account state with connected Buds uses the 26-byte full
/// payload on an extended-capable adapter; without Buds it registers the
/// 22-byte legacy base advertisement.
#[tokio::test]
async fn register_account_state_uses_full_or_base_payload_by_buds_presence() {
    let keys = BleKeyDerivation::new(SECRET_KEY.to_vec());
    let bt = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
    let profile = extended_and_scan_profile();

    let full_backend = ScriptedBackend::new().with_register_repeat(accepted());
    let carrier = register_account_state(
        &full_backend,
        &profile,
        &keys,
        AudioState::Streaming,
        bt,
        Some(BudsAdRecord {
            adv_id: 0x1234,
            flags: 0x01,
        }),
    )
    .await
    .expect("full payload registration succeeds");
    assert_eq!(carrier, AdvertisementCarrier::Extended);
    let full_candidates = full_backend.candidates();
    assert_eq!(full_candidates.len(), 1);
    assert_eq!(full_candidates[0].carrier, AdvertisementCarrier::Extended);
    assert_eq!(full_candidates[0].manufacturer_data.len(), FULL_PAYLOAD_LEN);
    assert!(full_candidates[0].scan_response_manufacturer_data.is_none());
    assert!(full_candidates[0].secondary_channel.is_some());

    let base_backend = ScriptedBackend::new().with_register_repeat(accepted());
    let carrier = register_account_state(
        &base_backend,
        &profile,
        &keys,
        AudioState::Streaming,
        bt,
        None,
    )
    .await
    .expect("base payload registration succeeds");
    assert_eq!(carrier, AdvertisementCarrier::LegacyBase);
    let base_candidates = base_backend.candidates();
    assert_eq!(base_candidates.len(), 1);
    assert_eq!(base_candidates[0].carrier, AdvertisementCarrier::LegacyBase);
    assert_eq!(base_candidates[0].manufacturer_data.len(), BASE_PAYLOAD_LEN);
    assert!(
        legacy_advertising_total_len(base_candidates[0].manufacturer_data.len())
            <= LEGACY_ADV_MAX_LEN
    );
}

/// [SCN-012 | SCN-014 | SCN-027 | SCN-030 | SCN-031 | spec-ble-advertisement |
/// FR-042 | FR-043 | UR-013 | BR-009 | NFR-011 | BT-005 | BT-010 | TC-009]
/// The base-payload fallback warning names the carrier, budget, and reason
/// while excluding account key material and raw manufacturer payload bytes.
#[tokio::test]
async fn fallback_warning_redacts_credentials_and_payload_bytes() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let profile = neither_profile();
    let keys = BleKeyDerivation::new(SECRET_KEY.to_vec());
    let bt = [0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f];

    let carrier = register_account_state(
        &backend,
        &profile,
        &keys,
        AudioState::Idle,
        bt,
        Some(BudsAdRecord {
            adv_id: 0xbeef,
            flags: 0x02,
        }),
    )
    .await
    .expect("base fallback registration succeeds");
    assert_eq!(carrier, AdvertisementCarrier::BaseFallback);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    let candidate = &candidates[0];
    assert_eq!(candidate.carrier, AdvertisementCarrier::BaseFallback);
    assert_eq!(candidate.manufacturer_data.len(), BASE_PAYLOAD_LEN);
    assert!(candidate.scan_response_manufacturer_data.is_none());

    let text = logs.text();
    let lower = text.to_ascii_lowercase();
    assert!(
        lower.contains(
            &AdvertisementCarrier::BaseFallback
                .as_str()
                .to_ascii_lowercase()
        ),
        "fallback warning must name the carrier: {text}"
    );
    assert!(
        lower.contains(
            &FallbackReason::ScanResponseUnsupported
                .as_str()
                .to_ascii_lowercase()
        ),
        "fallback warning must name the reason: {text}"
    );
    assert!(
        text.contains("22") && text.contains("31"),
        "fallback warning must name payload and budget bytes: {text}"
    );
    assert_logs_do_not_leak(&text, SECRET_KEY, "account key");
    assert_logs_do_not_leak(&text, &candidate.manufacturer_data, "base payload");
    assert_logs_do_not_leak(&text, SECRET_KEY, "key material");
}

/// [SCN-020 | SCN-021 | SCN-022 | spec-ble-advertisement | FR-045 | UR-013 |
/// BR-009 | BT-007 | TC-006]
/// Type-1 context parsing and builder payload lengths stay unchanged for the
/// 22-byte base payload and the 26-byte full payload containing the type-3
/// Buds record, independent of the delivery carrier.
#[test]
fn parser_results_unchanged_for_base_and_full_payloads() {
    assert_eq!(SECRET_KEY.len(), 32);
    let keys = BleKeyDerivation::new(SECRET_KEY.to_vec());
    let audio = AudioState::Streaming;
    let bt = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
    let buds = BudsAdRecord {
        adv_id: 0x1234,
        flags: 0x01,
    };

    let base =
        ble::build_mcf_base_advertisement_with_account(DEVICE_KIND_BUDS, audio, &keys, bt, 0x0080);
    let without_buds =
        ble::build_mcf_advertisement_with_account(DEVICE_KIND_BUDS, audio, &keys, bt, 0x0080, None);
    let full = ble::build_mcf_advertisement_with_account(
        DEVICE_KIND_BUDS,
        audio,
        &keys,
        bt,
        0x0080,
        Some(buds),
    );

    assert_eq!(base.len(), BASE_PAYLOAD_LEN);
    assert_eq!(without_buds, base);
    assert_eq!(full.len(), FULL_PAYLOAD_LEN);

    let parsed_base = ble::parse_mcf_manufacturer_data(&base, &keys)
        .expect("type-1 base payload parses unchanged");
    let parsed_full = ble::parse_mcf_manufacturer_data(&full, &keys)
        .expect("full payload with type-3 record still parses type-1 unchanged");

    assert_eq!(parsed_base.device_type, DeviceType::Buds);
    assert_eq!(parsed_full.device_type, DeviceType::Buds);
    assert_eq!(parsed_base.audio_state, audio);
    assert_eq!(parsed_full.audio_state, audio);
    assert_eq!(parsed_base.coc_psm, Some(0x0080));
    assert_eq!(parsed_full.coc_psm, Some(0x0080));
    assert_eq!(parsed_base.context, parsed_full.context);
    assert_eq!(parsed_base.peer_network, parsed_full.peer_network);
    assert!(parsed_base.context.is_some());
}

/// [SCN-020 | SCN-021 | SCN-022 | SCN-009 | SCN-011 |
/// spec-ble-advertisement | FR-045 | FR-043 | UR-013 | BR-009 | BT-007]
/// The parser result is carrier-independent: the same full MCF payload parsed
/// after delivery through extended advertising or a scan response matches the
/// direct builder result.
#[tokio::test]
async fn parser_results_are_carrier_independent() {
    let keys = BleKeyDerivation::new(SECRET_KEY.to_vec());
    let audio = AudioState::Streaming;
    let bt = [0x0f, 0x1e, 0x2d, 0x3c, 0x4b, 0x5a];
    let buds = BudsAdRecord {
        adv_id: 0x4321,
        flags: 0x03,
    };
    let full = ble::build_mcf_advertisement_with_account(
        DEVICE_KIND_BUDS,
        audio,
        &keys,
        bt,
        0x0080,
        Some(buds),
    );
    let base =
        ble::build_mcf_base_advertisement_with_account(DEVICE_KIND_BUDS, audio, &keys, bt, 0x0080);
    let expected =
        ble::parse_mcf_manufacturer_data(&full, &keys).expect("direct full payload parses");

    let extended_backend = ScriptedBackend::new().with_register_repeat(accepted());
    let selected = register_candidates(
        &extended_backend,
        &extended_and_scan_profile(),
        base.clone(),
        Some(full.clone()),
    )
    .await
    .expect("extended carrier registers");
    assert_eq!(selected, AdvertisementCarrier::Extended);
    let extended_payload = extended_backend.candidates()[0].manufacturer_data.clone();
    let parsed_extended = ble::parse_mcf_manufacturer_data(&extended_payload, &keys)
        .expect("extended payload parses");
    assert_parsed_mcf_equal(&parsed_extended, &expected);

    let scan_backend = ScriptedBackend::new().with_register_repeat(accepted());
    let selected = register_candidates(&scan_backend, &scan_only_profile(), base, Some(full))
        .await
        .expect("scan response carrier registers");
    assert_eq!(selected, AdvertisementCarrier::ScanResponse);
    let scan_payload = scan_backend.candidates()[0]
        .scan_response_manufacturer_data
        .clone()
        .expect("scan response carries full payload");
    let parsed_scan = ble::parse_mcf_manufacturer_data(&scan_payload, &keys)
        .expect("scan response payload parses");
    assert_parsed_mcf_equal(&parsed_scan, &expected);
}

fn assert_parsed_mcf_equal(left: &ble::ParsedMcfAdv, right: &ble::ParsedMcfAdv) {
    assert_eq!(left.header, right.header);
    assert_eq!(left.device_type, right.device_type);
    assert_eq!(left.context, right.context);
    assert_eq!(left.audio_state, right.audio_state);
    assert_eq!(left.peer_network, right.peer_network);
    assert_eq!(left.coc_psm, right.coc_psm);
}

/// [SCN-034 | spec-ble-advertisement | FR-044 | UR-013 | BR-009 | BT-006 |
/// TC-005]
/// Pure AdvertiserSupervisor transitions: adapter-not-ready waits for power,
/// then only the next Resume, PoweredOn, or adapter reacquisition restarts.
#[test]
fn advertiser_supervisor_waits_for_power_and_restarts_once() {
    let mut fresh = AdvertiserSupervisor::new();
    assert!(!fresh.is_waiting_for_power_on());
    assert_eq!(
        fresh.on_power_event(PowerEvent::Resume),
        SupervisorAction::None
    );
    assert_eq!(
        fresh.on_advertiser_exit(AdvertiserExit::RegistrationFailed {
            carrier: AdvertisementCarrier::BaseFallback,
            class: RejectionClass::PayloadSizeRejected,
        }),
        SupervisorAction::None,
        "non-adapter-not-ready exit does not wait for power"
    );
    assert_eq!(
        fresh.on_advertiser_exit(AdvertiserExit::StartupFailed {
            reason: "test startup failure",
        }),
        SupervisorAction::None
    );

    for event in [
        PowerEvent::Resume,
        PowerEvent::PoweredOn,
        PowerEvent::Reacquired,
    ] {
        let mut supervisor = AdvertiserSupervisor::new();
        assert_eq!(
            supervisor.on_advertiser_exit(AdvertiserExit::AdapterNotReady {
                carrier: AdvertisementCarrier::Extended,
            }),
            SupervisorAction::WaitForPowerOn
        );
        assert!(supervisor.is_waiting_for_power_on());
        assert_eq!(
            supervisor.on_power_event(event),
            SupervisorAction::Restart,
            "next {event:?} after adapter-not-ready must restart the advertiser"
        );
        assert!(!supervisor.is_waiting_for_power_on());
        assert_eq!(
            supervisor.on_power_event(event),
            SupervisorAction::None,
            "a second same power event must not restart without a new wait"
        );
    }
}

/// [SCN-030 | SCN-031 | SCN-032 | spec-ble-advertisement | FR-043 | FR-044 |
/// UR-013 | BR-009 | BT-010 | TC-009]
/// Redaction contract: fallback warnings must not contain raw payload bytes
/// even when the submitted payload has distinctive secret-like content.
#[tokio::test]
async fn fallback_warning_redacts_distinctive_payload_bytes() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let profile = neither_profile();
    let base = BASE_SECRET_PAYLOAD.to_vec();
    let full = FULL_SECRET_PAYLOAD.to_vec();

    let selected = register_candidates(&backend, &profile, base.clone(), Some(full))
        .await
        .expect("fallback registers base payload");
    assert_eq!(selected, AdvertisementCarrier::BaseFallback);

    let text = logs.text();
    assert_logs_do_not_leak(&text, BASE_SECRET_PAYLOAD, "fallback warning base payload");
    assert_logs_do_not_leak(&text, FULL_SECRET_PAYLOAD, "fallback warning full payload");
    assert!(
        text.to_ascii_lowercase().contains("base")
            && text.to_ascii_lowercase().contains("fallback"),
        "fallback warning must still describe the fallback: {text}"
    );
}

/// [SCN-030 | SCN-031 | SCN-032 | SCN-034 | spec-ble-advertisement | FR-042 |
/// FR-043 | FR-044 | UR-013 | BR-009 | BT-001 | BT-006 | TC-001 | TC-005 |
/// TC-009]
/// Public display and string contracts for carriers, fallback reasons,
/// rejection classes, budget rejections, and boundary errors.
#[test]
fn display_and_string_contracts_cover_error_and_reason_types() {
    for (carrier, expected) in [
        (AdvertisementCarrier::Extended, "extended"),
        (AdvertisementCarrier::ScanResponse, "scan_response"),
        (AdvertisementCarrier::LegacyBase, "legacy_base"),
        (AdvertisementCarrier::BaseFallback, "base_fallback"),
    ] {
        assert_eq!(carrier.as_str(), expected);
        assert_eq!(carrier.to_string(), expected);
    }
    for (reason, expected) in [
        (
            FallbackReason::CapabilityQueryFailed,
            "capability_query_failed",
        ),
        (
            FallbackReason::ScanResponseUnsupported,
            "scan_response_unsupported",
        ),
        (
            FallbackReason::ScanResponseSupportUnconfirmed,
            "experimental_scan_response_manufacturer_data_unavailable",
        ),
        (
            FallbackReason::ScanResponseRejected,
            "scan_response_rejected",
        ),
        (FallbackReason::ExtendedRejected, "extended_rejected"),
    ] {
        assert_eq!(reason.as_str(), expected);
        assert_eq!(reason.to_string(), expected);
    }
    for (class, expected) in [
        (RejectionClass::TransientCollision, "transient_collision"),
        (RejectionClass::PayloadSizeRejected, "payload_size_rejected"),
        (RejectionClass::CapabilityRejected, "capability_rejected"),
        (RejectionClass::AdapterNotReady, "adapter_not_ready"),
        (RejectionClass::Unknown, "unknown"),
    ] {
        assert_eq!(class.as_str(), expected);
        assert_eq!(class.to_string(), expected);
    }

    let rejection = validate_legacy_manufacturer_payload(AdvertisementCarrier::LegacyBase, 25)
        .expect_err("oversize payload produces a displayable rejection");
    let rendered_rejection = rejection.to_string();
    assert!(rendered_rejection.contains("carrier=legacy_base"));
    assert!(rendered_rejection.contains("budget=legacy_manufacturer_payload"));
    assert!(rendered_rejection.contains("payload_bytes=25"));

    let named = RegistrationError::named("org.bluez.Error.Failed");
    assert_eq!(named.to_string(), "org.bluez.Error.Failed");
    let unknown = RegistrationError::unknown();
    assert_eq!(unknown.to_string(), "unknown");
    assert_eq!(
        CapabilityQueryError::new("org.example.Error").to_string(),
        "org.example.Error"
    );

    assert_eq!(
        AdvertiserExit::AdapterNotReady {
            carrier: AdvertisementCarrier::Extended,
        }
        .to_string(),
        "adapter not ready while registering carrier extended"
    );
    assert_eq!(
        AdvertiserExit::RegistrationFailed {
            carrier: AdvertisementCarrier::BaseFallback,
            class: RejectionClass::PayloadSizeRejected,
        }
        .to_string(),
        "registration failed on carrier base_fallback (payload_size_rejected)"
    );
    assert_eq!(
        AdvertiserExit::StartupFailed {
            reason: "bluetooth_address_unavailable",
        }
        .to_string(),
        "advertiser startup failed: bluetooth_address_unavailable"
    );
}

/// [SCN-009 | SCN-010 | spec-ble-advertisement | FR-043 | UR-013 | BR-009 |
/// BT-004 | TC-004]
/// An extended profile with no reported secondary channel defaults the
/// candidate to `1M`; the public profile field is still validated against the
/// candidate budget.
#[tokio::test]
async fn extended_candidate_defaults_secondary_channel_to_1m() {
    let mut profile = CapabilityProfile::from_capabilities(confirmed_capabilities(60, 29, &[]));
    profile.extended_advertising_available = true;
    let backend = ScriptedBackend::new().with_register_repeat(accepted());

    let selected = register_candidates(&backend, &profile, base_payload(), Some(full_payload()))
        .await
        .expect("extended registration succeeds with default channel");
    assert_eq!(selected, AdvertisementCarrier::Extended);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].secondary_channel.as_deref(), Some("1M"));
}

/// [SCN-018 | SCN-032 | spec-ble-advertisement | FR-043 | FR-044 | UR-013 |
/// BR-009 | BT-006 | BT-010 | TC-004 | TC-005 | TC-009]
/// An extended registration rejection with scan response unavailable advances
/// directly to the base fallback with the extended-rejected reason.
#[tokio::test]
async fn extended_capability_rejection_falls_back_with_extended_reason() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend =
        ScriptedBackend::new().with_register_results(vec![rejected(ERR_NOT_SUPPORTED), accepted()]);
    let profile = extended_only_profile();

    let selected = register_candidates(&backend, &profile, base_payload(), Some(full_payload()))
        .await
        .expect("extended rejection advances to base fallback");
    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::Extended);
    assert_eq!(candidates[1].carrier, AdvertisementCarrier::BaseFallback);

    let text = logs.text().to_ascii_lowercase();
    assert!(
        text.contains(&FallbackReason::ExtendedRejected.as_str()),
        "fallback warning must record extended_rejected: {text}"
    );
}

/// [SCN-014 | SCN-027 | SCN-030 | SCN-031 | spec-ble-advertisement | FR-043 |
/// FR-044 | UR-013 | BR-009 | BT-005 | BT-010 | TC-004 | TC-009]
/// The advertiser loop re-registers on a Buds update, ignores an unchanged
/// audio update, logs unregister failures, and exits cleanly when the update
/// channel closes.
#[tokio::test]
async fn advertiser_loop_handles_updates_unregister_errors_and_shutdown() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new()
        .with_query_ok(confirmed_capabilities(31, 29, &[]))
        .with_unregister_error(RegistrationError::named("org.bluez.Error.Failed"));
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let mut keys = BleKeyDerivation::new(SECRET_KEY.to_vec());
    let bt_address = [0x02, 0x21, 0x22, 0x23, 0x24, 0x25];

    tx.send(AdvUpdate::Buds(Some(BudsAdRecord {
        adv_id: 0x1234,
        flags: 0x01,
    })))
    .await
    .expect("send Buds update");
    tx.send(AdvUpdate::Audio(AudioState::Idle))
        .await
        .expect("send unchanged audio update");
    drop(tx);

    let result = tokio::time::timeout(
        Duration::from_secs(2),
        advertiser_loop(&backend, &mut keys, &mut rx, bt_address),
    )
    .await
    .expect("advertiser loop exits when the update channel closes");
    assert_eq!(result, Ok(()));
    assert!(
        backend.register_count() >= 2,
        "initial plus Buds update registration must occur"
    );
    assert!(backend.unregister_count() >= 1, "update path unregisters");
    let text = logs.text().to_ascii_lowercase();
    assert!(
        text.contains("unregister before update failed"),
        "unregister error must be logged with subscriber enabled: {text}"
    );
}

/// [SCN-001 | SCN-025 | SCN-028 | spec-ble-advertisement | FR-042 | FR-043 |
/// NFR-011 | UR-013 | BR-009 | BT-001 | BT-009 | TC-001]
/// With tokio time paused, the 12-hour rotation timer fires and re-registers
/// the advertisement while logging unregister failure and rotation refresh.
#[tokio::test(start_paused = true)]
async fn advertiser_loop_rotation_timer_refreshes_registration() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new()
        .with_query_ok(confirmed_capabilities(31, 29, &[]))
        .with_unregister_error(RegistrationError::named("org.bluez.Error.Failed"));
    let backend_for_loop = backend.clone();
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let mut keys = BleKeyDerivation::new(SECRET_KEY.to_vec());
    let bt_address = [0x02, 0x31, 0x32, 0x33, 0x34, 0x35];

    let handle = tokio::spawn(async move {
        advertiser_loop(&backend_for_loop, &mut keys, &mut rx, bt_address).await
    });
    for _ in 0..100 {
        if backend.register_count() >= 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    let initial = backend.register_count();
    assert!(initial >= 1, "initial registration must occur");

    tokio::time::advance(Duration::from_secs(43_200)).await;
    for _ in 0..200 {
        if backend.register_count() > initial {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        backend.register_count() > initial,
        "rotation timer must refresh the registration"
    );

    drop(tx);
    let result = tokio::time::timeout(Duration::from_secs(1), handle)
        .await
        .expect("advertiser loop joins after channel close")
        .expect("advertiser task joins");
    assert_eq!(result, Ok(()));
    let text = logs.text().to_ascii_lowercase();
    assert!(
        text.contains("rotation refreshed") || text.contains("unregister before rotation failed"),
        "rotation logs must be emitted: {text}"
    );
}

/// [SCN-028 | spec-ble-advertisement | FR-042 | UR-013 | BR-009 | BT-009 |
/// TC-008]
/// `advertiser_task` reports the typed startup failure when no stored
/// credentials provide the Bluetooth address hint, without querying or
/// registering with the backend.
#[tokio::test]
async fn advertiser_task_reports_startup_failure_without_credentials() {
    let dir = std::env::temp_dir().join(format!(
        "seuil-advertiser-task-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("create empty config dir");
    let backend = ScriptedBackend::new().with_query_ok(confirmed_capabilities(31, 29, &[]));
    let keys = BleKeyDerivation::new(SECRET_KEY.to_vec());
    let (_tx, rx) = tokio::sync::mpsc::channel(1);
    {
        let _env = ConfigDirGuard::set(&dir);
        let result = advertiser_task(backend.clone(), keys, rx).await;
        assert_eq!(
            result,
            Err(AdvertiserExit::StartupFailed {
                reason: "bluetooth_address_unavailable",
            })
        );
    }
    assert!(
        backend.events().is_empty(),
        "startup failure must not probe BlueZ"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// [SCN-001 | SCN-009 | SCN-011 | SCN-025 | SCN-029 | SCN-033 |
/// spec-ble-advertisement | FR-042 | FR-043 | NFR-011 | UR-013 | BR-009 |
/// BT-001 | BT-004 | BT-005 | BT-009 | TC-001 | TC-004 | TC-008]
/// Production `BlueZAdvertisementBackend` uses the adapter object path and
/// fails closed through real zbus/bluer error paths against a private empty
/// D-Bus bus with no live BlueZ service.
#[tokio::test]
async fn bluez_backend_adapter_path_and_error_paths_are_hermetic() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let bus = PrivateBus::start();
    let _bus_env = EnvVarGuard::set("DBUS_SYSTEM_BUS_ADDRESS", OsString::from(&bus.address));

    let session = bluer::Session::new()
        .await
        .expect("connect bluer to the private test bus");
    let adapter = Arc::new(session.adapter("hci0").expect("adapter name is accepted"));
    let backend = BlueZAdvertisementBackend::new(adapter);
    assert_eq!(backend.adapter_path(), "/org/bluez/hci0");

    let query = backend.query_capabilities().await;
    assert!(
        query.is_err(),
        "an empty private bus cannot supply BlueZ capabilities"
    );

    let legacy = AdvertisementCandidate {
        carrier: AdvertisementCarrier::LegacyBase,
        manufacturer_data: base_payload(),
        scan_response_manufacturer_data: None,
        secondary_channel: None,
    };
    let legacy_error = backend
        .register(&legacy)
        .await
        .expect_err("no BlueZ advertising manager exists on the private bus");
    assert!(!legacy_error.to_string().is_empty());
    assert!(backend.unregister().await.is_ok());

    let extended = AdvertisementCandidate {
        carrier: AdvertisementCarrier::Extended,
        manufacturer_data: full_payload(),
        scan_response_manufacturer_data: None,
        secondary_channel: Some("2M".to_string()),
    };
    let extended_error = backend
        .register(&extended)
        .await
        .expect_err("extended registration needs a BlueZ manager");
    assert!(!extended_error.to_string().is_empty());

    let missing_channel = AdvertisementCandidate {
        carrier: AdvertisementCarrier::Extended,
        manufacturer_data: full_payload(),
        scan_response_manufacturer_data: None,
        secondary_channel: None,
    };
    let missing_channel_error = backend
        .register(&missing_channel)
        .await
        .expect_err("missing secondary channel fails classification");
    assert!(missing_channel_error.error_name.is_none());

    let scan = AdvertisementCandidate {
        carrier: AdvertisementCarrier::ScanResponse,
        manufacturer_data: base_payload(),
        scan_response_manufacturer_data: Some(full_payload()),
        secondary_channel: None,
    };
    let scan_error = backend
        .register(&scan)
        .await
        .expect_err("scan response registration needs a BlueZ manager");
    assert!(!scan_error.to_string().is_empty());

    let missing_scan = AdvertisementCandidate {
        carrier: AdvertisementCarrier::ScanResponse,
        manufacturer_data: base_payload(),
        scan_response_manufacturer_data: None,
        secondary_channel: None,
    };
    let missing_scan_error = backend
        .register(&missing_scan)
        .await
        .expect_err("missing scan response data fails classification");
    assert!(missing_scan_error.error_name.is_none());

    let text = logs.text().to_ascii_lowercase();
    assert!(
        text.contains("probing bluez advertising capabilities")
            || text.contains("ble advertisement"),
        "backend debug logs must execute under the capture subscriber: {text}"
    );
}
