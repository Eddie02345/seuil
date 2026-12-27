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

use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::fs::{self, DirBuilder};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt;
use zbus::MessageStream;
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedValue, Value};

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
    AdvertiserSupervisor, BASE_PAYLOAD_LEN, BlueZAdvertisementBackend, BluetoothdCandidateStage,
    BluetoothdVersionCandidate, BluetoothdVersionProbe, CandidateBuildError, CapabilityProfile,
    CapabilityQueryError, ERR_ALREADY_EXISTS, ERR_DBUS_INVALID_ARGS, ERR_IN_PROGRESS,
    ERR_INVALID_ARGUMENTS, ERR_NOT_PERMITTED, ERR_NOT_READY, ERR_NOT_SUPPORTED, FLAGS_AD_LEN,
    FULL_PAYLOAD_LEN, FallbackReason, LE_ADVERTISING_MANAGER_INTERFACE, LEGACY_ADV_MAX_LEN,
    LEGACY_MANUFACTURER_PAYLOAD_MAX_LEN, MANUFACTURER_AD_HEADER_LEN, OptionalSecondaryChannels,
    PowerEvent, RegistrationError, RejectionClass, RuntimeBlueZEvidence,
    SCAN_RESPONSE_FULL_ENTRY_LEN, SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY, SCAN_RESPONSE_MAX_LEN,
    SECONDARY_CHANNEL_PROPERTY, SupervisorAction, SupportedCapabilities, advertiser_loop,
    advertiser_task, advertising_manager_path, bluetoothd_version_candidates, carrier_order,
    classify_registration_error, confirm_experimental_property, experimental_flag_in_cmdline,
    legacy_advertising_total_len, parse_bluetoothd_version_output,
    parse_bluez_interface_definition, parse_bluez_version, parse_interface_properties,
    parse_le_advertisement_interface_xml, parse_required_capabilities,
    parse_supported_secondary_channels, probe_bluetoothd_version_from_candidates,
    query_capability_profile, register_account_state, register_candidates, runtime_bluez_evidence,
    scan_response_entry_len, validate_extended_manufacturer_payload,
    validate_legacy_manufacturer_payload, validate_scan_response_manufacturer_payload,
};
use ble::{AdvUpdate, BudsAdRecord};
use protocol::{AudioState, DeviceType};

const DEVICE_KIND_BUDS: u8 = 4;
const BLUEZ_FAILED: &str = "org.bluez.Error.Failed";
const BLUEZ_UNKNOWN: &str = "org.bluez.Error.SomethingElse";
const DBUS_UNKNOWN_PROPERTY: &str = "org.freedesktop.DBus.Error.UnknownProperty";
const DBUS_INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const DBUS_FAILED: &str = "org.freedesktop.DBus.Error.Failed";
const SUPPORTED_SECONDARY_CHANNELS_KEY: &str = "SupportedSecondaryChannels";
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

    fn with_query_error(self, error: CapabilityQueryError) -> Self {
        self.state.lock().unwrap().query = Some(Err(error));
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

    fn clear(&self) {
        self.buffer.lock().unwrap().clear();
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

fn runtime_evidence(version: Option<&str>, experimental_mode: bool) -> RuntimeBlueZEvidence {
    RuntimeBlueZEvidence {
        bluetoothd_pid: Some(4321),
        bluetoothd_version: version.map(str::to_string),
        bluetoothd_candidate: None,
        version_unavailable_reason: None,
        experimental_mode,
        installed_xml_files_present: false,
    }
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
        optional_property_missing: false,
        optional_property_error_name: None,
        optional_property_get_all_key_present: None,
        runtime_evidence: runtime_evidence(Some("5.83"), true),
    }
}

fn capabilities_with_runtime(
    max_adv_len: u8,
    max_scn_rsp_len: u8,
    channels: &[&str],
    version: Option<&str>,
    experimental_mode: bool,
) -> SupportedCapabilities {
    SupportedCapabilities {
        runtime_evidence: runtime_evidence(version, experimental_mode),
        ..confirmed_capabilities(max_adv_len, max_scn_rsp_len, channels)
    }
}

fn extended_and_scan_profile() -> CapabilityProfile {
    CapabilityProfile::from_capabilities(confirmed_capabilities(60, 30, &["2M"]))
}

fn extended_only_profile() -> CapabilityProfile {
    CapabilityProfile::from_capabilities(confirmed_capabilities(60, 7, &["2M"]))
}

fn scan_only_profile() -> CapabilityProfile {
    CapabilityProfile::from_capabilities(confirmed_capabilities(31, 30, &[]))
}

fn neither_profile() -> CapabilityProfile {
    CapabilityProfile::from_capabilities(confirmed_capabilities(31, 7, &[]))
}

fn owned(value: Value<'static>) -> OwnedValue {
    OwnedValue::try_from(value).expect("convert zvariant Value into OwnedValue")
}

fn required_map(entries: Vec<(&str, Value<'static>)>) -> HashMap<String, OwnedValue> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), owned(value)))
        .collect()
}

fn get_all_map(keys: &[&str]) -> HashMap<String, OwnedValue> {
    keys.iter()
        .map(|key| ((*key).to_string(), owned(Value::from(1u8))))
        .collect()
}

fn base_payload() -> Vec<u8> {
    vec![0x22; BASE_PAYLOAD_LEN]
}

fn full_payload() -> Vec<u8> {
    vec![0x26; FULL_PAYLOAD_LEN]
}

fn primary_payload(candidate: &AdvertisementCandidate) -> &[u8] {
    candidate
        .manufacturer_data
        .as_deref()
        .expect("candidate carries primary manufacturer data")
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

fn current_uid() -> io::Result<u32> {
    Ok(fs::metadata("/proc/self")?.uid())
}

/// Private random config directory owned by the current user, mode 0700,
/// verified after creation and cleaned up on drop.
struct PrivateConfigDir {
    path: PathBuf,
}

impl PrivateConfigDir {
    fn new(tag: &str) -> io::Result<Self> {
        let base = std::env::temp_dir();
        let own_uid = current_uid()?;
        for _ in 0..16 {
            let token = hex::encode(auth::crypto::random_bytes(16));
            let path = base.join(format!("seuil-ble-{tag}-{token}"));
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
                            "config directory is not a private owned directory",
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
            "could not create a unique config directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn write_script(&self, name: &str, body: &str) -> io::Result<PathBuf> {
        let path = self.path.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
        let mut permissions = fs::metadata(&path)?.permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&path, permissions)?;
        Ok(path)
    }
}

impl Drop for PrivateConfigDir {
    fn drop(&mut self) {
        if let Ok(meta) = fs::symlink_metadata(&self.path)
            && meta.file_type().is_dir()
            && current_uid().is_ok_and(|uid| uid == meta.uid())
        {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn run_ble_child(test_name: &str, envs: &[(&str, &OsStr)]) {
    let executable = std::env::current_exe().expect("current test binary resolves");
    let mut command = std::process::Command::new(executable);
    command.arg("--exact").arg(test_name).arg("--nocapture");
    for (key, value) in envs {
        command.env(key, value);
    }
    let output = command.output().expect("spawn the isolated ble child test");
    assert!(
        output.status.success(),
        "ble child test {test_name} failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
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

#[derive(Clone, Debug)]
struct RecordedDbusCall {
    destination: String,
    path: String,
    interface: String,
    member: String,
    body: Vec<u8>,
}

impl RecordedDbusCall {
    fn is_bluez_call(&self) -> bool {
        self.destination == "org.bluez" || self.path.starts_with("/org/bluez")
    }

    fn body_contains(&self, needle: &[u8]) -> bool {
        self.body
            .windows(needle.len())
            .any(|window| window == needle)
    }
}

struct PrivateBusCallRecorder {
    calls: Arc<Mutex<Vec<RecordedDbusCall>>>,
    task: tokio::task::JoinHandle<()>,
}

impl PrivateBusCallRecorder {
    async fn start(address: &str) -> Self {
        let monitor = zbus::connection::Builder::address(address)
            .expect("private bus monitor address parses")
            .build()
            .await
            .expect("monitor connects to the private bus");
        monitor
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus.Monitoring"),
                "BecomeMonitor",
                &(&[] as &[&str], 0u32),
            )
            .await
            .expect("monitor connection becomes a bus monitor");
        let own_name = monitor.unique_name().map(|name| name.to_string());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let sink = calls.clone();
        let mut stream = MessageStream::from(monitor);
        let task = tokio::spawn(async move {
            while let Some(item) = stream.next().await {
                let Ok(message) = item else {
                    break;
                };
                if message.message_type() != MessageType::MethodCall {
                    continue;
                }
                let header = message.header();
                if header.sender().map(|value| value.to_string()) == own_name {
                    continue;
                }
                let record = RecordedDbusCall {
                    destination: header
                        .destination()
                        .map(|value| value.to_string())
                        .unwrap_or_default(),
                    path: header
                        .path()
                        .map(|value| value.to_string())
                        .unwrap_or_default(),
                    interface: header
                        .interface()
                        .map(|value| value.to_string())
                        .unwrap_or_default(),
                    member: header
                        .member()
                        .map(|value| value.to_string())
                        .unwrap_or_default(),
                    body: message.body().data().bytes().to_vec(),
                };
                sink.lock().unwrap().push(record);
            }
        });
        Self { calls, task }
    }

    fn calls(&self) -> Vec<RecordedDbusCall> {
        self.calls.lock().unwrap().clone()
    }

    async fn wait_for_bluez_call(&self, timeout: Duration) -> Vec<RecordedDbusCall> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let calls = self.calls();
            if calls.iter().any(RecordedDbusCall::is_bluez_call) {
                return calls;
            }
            if tokio::time::Instant::now() >= deadline {
                return calls;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn stop(self) -> Vec<RecordedDbusCall> {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let calls = self.calls();
        self.task.abort();
        calls
    }
}

type ScriptedOptionalRead = Result<OwnedValue, zbus::fdo::Error>;
type ScriptedGetAll = Result<HashMap<String, OwnedValue>, zbus::fdo::Error>;
type ScriptedErrorCase<'a> = (&'a str, ScriptedOptionalRead, ScriptedGetAll);

/// Scriptable `org.bluez.LEAdvertisingManager1` fixture state for the private
/// bus. Each property read and `GetAll` result is controlled independently.
struct FakeAdvertisingManagerState {
    supported_capabilities: OwnedValue,
    optional_read: Result<OwnedValue, zbus::fdo::Error>,
    initial_get_all: Result<HashMap<String, OwnedValue>, zbus::fdo::Error>,
    diagnostic_get_all: Result<HashMap<String, OwnedValue>, zbus::fdo::Error>,
    get_all_calls: usize,
}

struct FakeAdvertisingManager {
    state: Arc<Mutex<FakeAdvertisingManagerState>>,
}

#[async_trait::async_trait]
impl zbus::object_server::Interface for FakeAdvertisingManager {
    fn name() -> zbus::names::InterfaceName<'static> {
        zbus::names::InterfaceName::from_static_str_unchecked("org.bluez.LEAdvertisingManager1")
    }

    async fn get(
        &self,
        property_name: &str,
        _server: &zbus::ObjectServer,
        _connection: &zbus::Connection,
        _header: Option<&zbus::message::Header<'_>>,
        _emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> Option<zbus::fdo::Result<OwnedValue>> {
        let state = self.state.lock().unwrap();
        match property_name {
            "SupportedCapabilities" => Some(Ok(state.supported_capabilities.clone())),
            "SupportedSecondaryChannels" => Some(state.optional_read.clone()),
            _ => None,
        }
    }

    async fn get_all(
        &self,
        _object_server: &zbus::ObjectServer,
        _connection: &zbus::Connection,
        _header: Option<&zbus::message::Header<'_>>,
        _emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::fdo::Result<HashMap<String, OwnedValue>> {
        let mut state = self.state.lock().unwrap();
        let result = if state.get_all_calls == 0 {
            state.initial_get_all.clone()
        } else {
            state.diagnostic_get_all.clone()
        };
        state.get_all_calls += 1;
        result
    }

    async fn set_mut(
        &mut self,
        _property_name: &str,
        _value: &Value<'_>,
        _object_server: &zbus::ObjectServer,
        _connection: &zbus::Connection,
        _header: Option<&zbus::message::Header<'_>>,
        _emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> Option<zbus::fdo::Result<()>> {
        None
    }

    fn call<'call>(
        &'call self,
        _server: &'call zbus::ObjectServer,
        _connection: &'call zbus::Connection,
        _message: &'call zbus::Message,
        _name: zbus::names::MemberName<'call>,
    ) -> zbus::object_server::DispatchResult2<'call> {
        zbus::object_server::DispatchResult2::NotFound
    }

    fn call_mut<'call>(
        &'call mut self,
        _server: &'call zbus::ObjectServer,
        _connection: &'call zbus::Connection,
        _message: &'call zbus::Message,
        _name: zbus::names::MemberName<'call>,
    ) -> zbus::object_server::DispatchResult2<'call> {
        zbus::object_server::DispatchResult2::NotFound
    }

    fn introspect_to_writer(&self, _writer: &mut dyn std::fmt::Write, _level: usize) {}
}

async fn serve_fake_advertising_manager(
    bus_address: &str,
    state: Arc<Mutex<FakeAdvertisingManagerState>>,
) -> zbus::Connection {
    zbus::connection::Builder::address(bus_address)
        .expect("private bus address parses")
        .name("org.bluez")
        .expect("org.bluez bus name is valid")
        .serve_at("/org/bluez/hci0", FakeAdvertisingManager { state })
        .expect("fake advertising manager serves on adapter path")
        .build()
        .await
        .expect("fake org.bluez service connects to the private bus")
}

/// [SCN-001 | spec-ble-advertisement | FR-042 | UR-013 | BR-009 | BT-001]
/// GIVEN capabilities have not been queried, WHEN the advertiser loop starts
/// with an injected Bluetooth address, THEN the backend receives the
/// capability query before the first registration attempt and the query runs
/// once without reading stored credentials.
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
        .expect("send initial audio state");
    tx.send(AdvUpdate::Buds(Some(BudsAdRecord {
        adv_id: 0x1234,
        flags: 0x6C,
    })))
    .await
    .expect("send initial Buds ownership so the host advertises");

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
/// Generic manufacturer AD-entry sizing includes the 4-byte manufacturer
/// header and omits Flags AD. Carrier capability uses a distinct 30-byte
/// threshold for the complete 26-byte envelope.
#[test]
fn scan_response_entry_length_includes_manufacturer_header() {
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
    assert_eq!(full.total_bytes, SCAN_RESPONSE_FULL_ENTRY_LEN);

    let exact = validate_scan_response_manufacturer_payload(AdvertisementCarrier::ScanResponse, 27)
        .expect("31-byte scan response entry is accepted");
    assert_eq!(exact.total_bytes, SCAN_RESPONSE_MAX_LEN);
    assert_eq!(exact.total_bytes, 31);

    let over = validate_scan_response_manufacturer_payload(AdvertisementCarrier::ScanResponse, 28)
        .expect_err("32-byte scan response entry is rejected");
    assert_eq!(over.payload_bytes, 28);
    assert_eq!(over.carrier, AdvertisementCarrier::ScanResponse);
    assert_eq!(over.required_bytes, 32);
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
/// Carrier order is always scan response, extended, then 22-byte base
/// fallback when a full payload exists; a base-only payload uses LegacyBase.
#[test]
fn carrier_order_follows_fr043_across_profiles() {
    use AdvertisementCarrier::{BaseFallback, Extended, LegacyBase, ScanResponse};

    assert_eq!(
        carrier_order(&extended_and_scan_profile(), true),
        vec![ScanResponse, Extended, BaseFallback],
        "scan response is preferred when both carriers are confirmed"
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
        CapabilityProfile::from_capabilities(confirmed_capabilities(33, 30, &["2M"]));
    assert!(
        adv_len_boundary.extended_advertising_available,
        "exact 33-byte extended packet fits MaxAdvLen 33"
    );
    let adv_len_too_small =
        CapabilityProfile::from_capabilities(confirmed_capabilities(32, 30, &["2M"]));
    assert!(
        !adv_len_too_small.extended_advertising_available,
        "33-byte extended packet must not fit MaxAdvLen 32"
    );

    let no_channels = CapabilityProfile::from_capabilities(confirmed_capabilities(60, 30, &[]));
    assert!(
        !no_channels.extended_advertising_available,
        "empty SupportedSecondaryChannels disables extended advertising"
    );
    assert!(
        no_channels.scan_response_available,
        "scan response is evaluated independently of SupportedSecondaryChannels"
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
    let extended_with_small_scan =
        CapabilityProfile::from_capabilities(confirmed_capabilities(60, 7, &["2M"]));
    assert!(extended_with_small_scan.extended_advertising_available);
    assert!(!extended_with_small_scan.scan_response_available);
    assert!(extended_with_small_scan.experimental_mode_enabled);

    let old_bluez = CapabilityProfile::from_capabilities(capabilities_with_runtime(
        60,
        30,
        &["2M"],
        Some("5.82"),
        true,
    ));
    assert!(!old_bluez.secondary_channel_confirmed);
    assert!(!old_bluez.scan_response_manufacturer_data_confirmed);
    assert!(!old_bluez.extended_advertising_available);
    assert!(!old_bluez.scan_response_available);

    let no_runtime_evidence = CapabilityProfile::from_capabilities(SupportedCapabilities {
        runtime_evidence: RuntimeBlueZEvidence::default(),
        optional_property_missing: true,
        ..confirmed_capabilities(60, 30, &["2M"])
    });
    assert!(!no_runtime_evidence.experimental_mode_enabled);
    assert!(!no_runtime_evidence.secondary_channel_confirmed);
    assert!(!no_runtime_evidence.scan_response_manufacturer_data_confirmed);
    assert!(!no_runtime_evidence.extended_advertising_available);
    assert!(!no_runtime_evidence.scan_response_available);

    let experimental_mode_off = CapabilityProfile::from_capabilities(capabilities_with_runtime(
        60,
        30,
        &["2M"],
        Some("5.88"),
        false,
    ));
    assert!(!experimental_mode_off.experimental_mode_enabled);
    assert!(!experimental_mode_off.secondary_channel_confirmed);
    assert!(!experimental_mode_off.scan_response_manufacturer_data_confirmed);
    assert!(!experimental_mode_off.extended_advertising_available);
    assert!(!experimental_mode_off.scan_response_available);

    let conservative = CapabilityProfile::conservative();
    assert!(!conservative.query_succeeded);
    assert!(!conservative.experimental_mode_enabled);
    assert!(!conservative.secondary_channel_confirmed);
    assert!(!conservative.scan_response_manufacturer_data_confirmed);
    assert!(!conservative.extended_advertising_available);
    assert!(!conservative.scan_response_available);
}

/// [SCN-039 | SCN-040 | SCN-041 | SCN-052 | spec-ble-advertisement | FR-042 |
/// FR-043 | NFR-011 | UR-013 | BR-009 | TC-010 | BT-011]
/// Support confirmation requires a parsed blueZ version at or above 5.83,
/// experimental mode enabled, and the carrier-specific BlueZ-reported adapter
/// capability. Missing inputs and experimental mode off fail closed.
#[test]
fn experimental_property_confirmation_requires_runtime_evidence() {
    assert_eq!(parse_bluez_version("5.83"), Some((5, 83)));
    assert_eq!(parse_bluez_version("5.83.1"), Some((5, 83)));
    assert_eq!(parse_bluez_version("5.90"), Some((5, 90)));
    assert_eq!(parse_bluez_version("6.0"), Some((6, 0)));
    assert_eq!(parse_bluez_version("5.82"), Some((5, 82)));
    assert_eq!(parse_bluez_version(""), None);
    assert_eq!(parse_bluez_version("not-a-version"), None);

    let channels = vec!["2M".to_string()];
    assert!(confirm_experimental_property(
        Some("5.83"),
        true,
        Some(30),
        &channels,
        SECONDARY_CHANNEL_PROPERTY
    ));
    assert!(confirm_experimental_property(
        Some("5.83"),
        true,
        Some(30),
        &channels,
        SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
    ));
    assert!(!confirm_experimental_property(
        Some("5.83"),
        true,
        Some(30),
        &channels,
        "UnknownProperty"
    ));

    // Version below 5.83 and absent version fail both carriers.
    for version in [Some("5.82"), None] {
        assert!(!confirm_experimental_property(
            version,
            true,
            Some(30),
            &channels,
            SECONDARY_CHANNEL_PROPERTY
        ));
        assert!(!confirm_experimental_property(
            version,
            true,
            Some(30),
            &channels,
            SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
        ));
    }
    assert!(confirm_experimental_property(
        Some("5.88"),
        true,
        Some(30),
        &channels,
        SECONDARY_CHANNEL_PROPERTY
    ));

    // Experimental mode off fails both experimental properties.
    assert!(!confirm_experimental_property(
        Some("5.88"),
        false,
        Some(30),
        &channels,
        SECONDARY_CHANNEL_PROPERTY
    ));
    assert!(!confirm_experimental_property(
        Some("5.88"),
        false,
        Some(30),
        &channels,
        SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
    ));

    // Carrier-specific capability inputs are independent.
    assert!(!confirm_experimental_property(
        Some("5.88"),
        true,
        Some(30),
        &[],
        SECONDARY_CHANNEL_PROPERTY
    ));
    assert!(confirm_experimental_property(
        Some("5.88"),
        true,
        Some(30),
        &[],
        SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
    ));
    assert!(!confirm_experimental_property(
        Some("5.88"),
        true,
        Some(7),
        &channels,
        SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
    ));
    assert!(!confirm_experimental_property(
        Some("5.88"),
        true,
        None,
        &channels,
        SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
    ));
    assert!(confirm_experimental_property(
        Some("5.88"),
        true,
        None,
        &channels,
        SECONDARY_CHANNEL_PROPERTY
    ));

    // Predicate includes the carrier property name and accepts only exact names.
    assert!(!confirm_experimental_property(
        Some("5.88"),
        true,
        Some(30),
        &channels,
        "SecondaryDirectory"
    ));
}

/// [SCN-039 | SCN-040 | SCN-041 | SCN-051 | spec-ble-advertisement | FR-042 |
/// FR-043 | UR-013 | BR-009 | TC-010 | BT-011]
/// Runtime helpers parse `/proc/<pid>/exe --version` output, match only exact
/// `-E` or `--experimental` cmdline arguments after argv[0], and keep missing
/// or unreadable cmdline/version evidence conservative.
#[test]
fn runtime_bluez_evidence_helpers_parse_version_and_exact_flags() {
    assert_eq!(
        parse_bluetoothd_version_output("bluetoothd 5.83\n"),
        Some("5.83".to_string())
    );
    assert_eq!(
        parse_bluetoothd_version_output("Bluetooth daemon 5.88"),
        Some("5.88".to_string())
    );
    assert_eq!(
        parse_bluetoothd_version_output("bluetoothd version 5.83.1\n"),
        Some("5.83.1".to_string())
    );
    assert_eq!(parse_bluetoothd_version_output(""), None);
    assert_eq!(parse_bluetoothd_version_output("   \n"), None);
    assert_eq!(parse_bluetoothd_version_output("bluetoothd"), None);
    assert_eq!(parse_bluetoothd_version_output("bluetoothd 5"), None);
    assert_eq!(parse_bluetoothd_version_output("not a version"), None);

    let experimental_short = b"/usr/lib/bluetooth/bluetoothd\0-E\0";
    let experimental_long = b"/usr/lib/bluetooth/bluetoothd\0--experimental\0";
    assert!(experimental_flag_in_cmdline(experimental_short));
    assert!(experimental_flag_in_cmdline(experimental_long));
    assert!(experimental_flag_in_cmdline(
        b"/usr/lib/bluetooth/bluetoothd\0-n\0-E\0--plugin=foo\0"
    ));

    // argv[0] is skipped; non-exact forms and config-file values do not match.
    assert!(!experimental_flag_in_cmdline(b"/path/-E\0"));
    assert!(!experimental_flag_in_cmdline(
        b"/usr/lib/bluetooth/bluetoothd\0-n\0--plugin=foo\0"
    ));
    assert!(!experimental_flag_in_cmdline(
        b"/usr/lib/bluetooth/bluetoothd\0-EE\0"
    ));
    assert!(!experimental_flag_in_cmdline(
        b"/usr/lib/bluetooth/bluetoothd\0-Experimental\0"
    ));
    assert!(!experimental_flag_in_cmdline(
        b"/usr/lib/bluetooth/bluetoothd\0--experimental=true\0"
    ));
    assert!(!experimental_flag_in_cmdline(
        b"/usr/lib/bluetooth/bluetoothd\0foo-E\0"
    ));
    assert!(!experimental_flag_in_cmdline(
        b"/usr/lib/bluetooth/bluetoothd\0-p\0/etc/bluetooth/main.conf\0"
    ));
    assert!(!experimental_flag_in_cmdline(
        b"/usr/lib/bluetooth/bluetoothd\0Experimental=true\0"
    ));
    assert!(!experimental_flag_in_cmdline(b""));
    assert!(!experimental_flag_in_cmdline(
        b"/usr/lib/bluetooth/bluetoothd"
    ));
    assert!(!experimental_flag_in_cmdline(b"\0\0"));

    let evidence = runtime_bluez_evidence(
        Some(4242),
        Some("bluetoothd 5.88\n"),
        Some(experimental_short),
        false,
    );
    assert_eq!(
        evidence,
        RuntimeBlueZEvidence {
            bluetoothd_pid: Some(4242),
            bluetoothd_version: Some("5.88".to_string()),
            bluetoothd_candidate: None,
            version_unavailable_reason: None,
            experimental_mode: true,
            installed_xml_files_present: false,
        }
    );

    let missing_cmdline = runtime_bluez_evidence(Some(7), Some("bluetoothd 5.83"), None, true);
    assert_eq!(missing_cmdline.bluetoothd_pid, Some(7));
    assert_eq!(missing_cmdline.bluetoothd_version.as_deref(), Some("5.83"));
    assert!(!missing_cmdline.experimental_mode);
    assert!(missing_cmdline.installed_xml_files_present);

    let unreadable_cmdline =
        runtime_bluez_evidence(Some(8), Some("bluetoothd 5.88"), Some(b""), false);
    assert!(!unreadable_cmdline.experimental_mode);
    assert_eq!(unreadable_cmdline.bluetoothd_pid, Some(8));

    let missing_all = runtime_bluez_evidence(None, None, None, false);
    assert_eq!(missing_all, RuntimeBlueZEvidence::default());
    assert!(missing_all.bluetoothd_version.is_none());
    assert!(!missing_all.experimental_mode);

    let bad_version =
        runtime_bluez_evidence(Some(9), Some("bluetoothd"), Some(experimental_long), true);
    assert!(bad_version.bluetoothd_version.is_none());
    assert!(bad_version.experimental_mode);
    assert!(bad_version.installed_xml_files_present);
}

/// [SCN-036 | SCN-037 | SCN-040 | SCN-052 | spec-ble-advertisement | FR-042 |
/// FR-043 | UR-013 | BR-009 | TC-001 | TC-004 | BT-001 | BT-005]
/// Installed interface XML parsing stays a pure parser seam and is inconclusive
/// evidence: it neither confirms nor denies experimental support, and the
/// confirmation predicate uses runtime version, experimental mode, and
/// BlueZ-reported adapter capabilities only.
#[test]
fn interface_xml_parser_is_inconclusive_and_not_support_confirmation() {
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

    // Both missing XML files equal an empty parse and remain inconclusive.
    assert!(parse_interface_properties("", "org.bluez.LEAdvertisement1").is_empty());
    let channels = vec!["2M".to_string()];
    assert!(confirm_experimental_property(
        Some("5.88"),
        true,
        Some(30),
        &channels,
        SECONDARY_CHANNEL_PROPERTY
    ));
    assert!(confirm_experimental_property(
        Some("5.88"),
        true,
        Some(30),
        &channels,
        SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
    ));
    // Properties parsed from installed XML cannot substitute for runtime inputs.
    assert!(!confirm_experimental_property(
        None,
        false,
        None,
        &[],
        SECONDARY_CHANNEL_PROPERTY
    ));
    assert!(!confirm_experimental_property(
        None,
        false,
        None,
        &[],
        SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
    ));
    // XML file presence recorded in runtime evidence does not change the result.
    for xml_present in [false, true] {
        let evidence = runtime_bluez_evidence(
            Some(10),
            Some("bluetoothd 5.88"),
            Some(b"/usr/lib/bluetooth/bluetoothd\0-E\0"),
            xml_present,
        );
        let confirmed = CapabilityProfile::from_capabilities(SupportedCapabilities {
            max_adv_len: 33,
            max_scn_rsp_len: 30,
            supported_secondary_channels: vec!["2M".to_string()],
            optional_property_missing: false,
            optional_property_error_name: None,
            optional_property_get_all_key_present: None,
            runtime_evidence: evidence,
        });
        assert!(confirmed.extended_advertising_available);
        assert!(confirmed.scan_response_available);
    }
    // Installed XML presence alone never confirms experimental support.
    let xml_only = CapabilityProfile::from_capabilities(SupportedCapabilities {
        max_adv_len: 60,
        max_scn_rsp_len: 30,
        supported_secondary_channels: vec!["2M".to_string()],
        optional_property_missing: false,
        optional_property_error_name: None,
        optional_property_get_all_key_present: None,
        runtime_evidence: RuntimeBlueZEvidence {
            installed_xml_files_present: true,
            ..RuntimeBlueZEvidence::default()
        },
    });
    assert!(!xml_only.secondary_channel_confirmed);
    assert!(!xml_only.scan_response_manufacturer_data_confirmed);
    assert!(!xml_only.extended_advertising_available);
    assert!(!xml_only.scan_response_available);
}

/// [SCN-038 | SCN-052 | spec-ble-advertisement | FR-042 | UR-013 | BR-009 |
/// TC-001 | BT-001]
/// Required `SupportedCapabilities` entries accept only D-Bus bytes (`y`);
/// missing keys, empty entries, and wrong types (including `u16`, `u32`,
/// signed integers, and strings) fail the query with a field-specific error.
#[test]
fn parse_required_capabilities_requires_u8_max_fields() {
    let valid = required_map(vec![
        ("MaxAdvLen", Value::from(31u8)),
        ("MaxScnRspLen", Value::from(31u8)),
    ]);
    assert_eq!(parse_required_capabilities(&valid), Ok((31, 31)));

    let boundary = required_map(vec![
        ("MaxAdvLen", Value::from(33u8)),
        ("MaxScnRspLen", Value::from(0u8)),
    ]);
    assert_eq!(parse_required_capabilities(&boundary), Ok((33, 0)));

    let max = required_map(vec![
        ("MaxAdvLen", Value::from(255u8)),
        ("MaxScnRspLen", Value::from(254u8)),
    ]);
    assert_eq!(parse_required_capabilities(&max), Ok((255, 254)));

    // Missing keys fail with the field-specific error name.
    let missing_max_adv = required_map(vec![("MaxScnRspLen", Value::from(30u8))]);
    let err = parse_required_capabilities(&missing_max_adv).expect_err("missing MaxAdvLen");
    assert_eq!(err.error_name, "invalid_MaxAdvLen");
    assert!(err.runtime_evidence.is_none());

    let missing_max_scn = required_map(vec![("MaxAdvLen", Value::from(31u8))]);
    let err = parse_required_capabilities(&missing_max_scn).expect_err("missing MaxScnRspLen");
    assert_eq!(err.error_name, "invalid_MaxScnRspLen");
    assert!(err.runtime_evidence.is_none());

    let empty_map = HashMap::new();
    assert_eq!(
        parse_required_capabilities(&empty_map)
            .expect_err("empty map must fail")
            .error_name,
        "invalid_MaxAdvLen"
    );

    // Empty entries fail validation instead of defaulting.
    for empty_value in [
        Value::from(""),
        Value::from(Vec::<u8>::new()),
        Value::from(Vec::<String>::new()),
    ] {
        let map = required_map(vec![
            ("MaxAdvLen", empty_value.clone()),
            ("MaxScnRspLen", Value::from(30u8)),
        ]);
        assert_eq!(
            parse_required_capabilities(&map)
                .expect_err("empty MaxAdvLen entry must fail")
                .error_name,
            "invalid_MaxAdvLen"
        );
        let map = required_map(vec![
            ("MaxAdvLen", Value::from(31u8)),
            ("MaxScnRspLen", empty_value),
        ]);
        assert_eq!(
            parse_required_capabilities(&map)
                .expect_err("empty MaxScnRspLen entry must fail")
                .error_name,
            "invalid_MaxScnRspLen"
        );
    }

    // Wrong types are rejected without numeric coercion.
    let wrong_types = [
        ("u16", Value::from(31u16)),
        ("u32", Value::from(31u32)),
        ("i16", Value::from(31i16)),
        ("i32", Value::from(31i32)),
        ("i64", Value::from(31i64)),
        ("u64", Value::from(31u64)),
        ("string", Value::from("31")),
        ("bool", Value::from(true)),
    ];
    for (label, wrong) in wrong_types {
        let map = required_map(vec![
            ("MaxAdvLen", wrong.clone()),
            ("MaxScnRspLen", Value::from(30u8)),
        ]);
        let err = parse_required_capabilities(&map)
            .expect_err("wrong-typed MaxAdvLen must not be coerced");
        assert_eq!(err.error_name, "invalid_MaxAdvLen", "MaxAdvLen {label}");

        let map = required_map(vec![
            ("MaxAdvLen", Value::from(31u8)),
            ("MaxScnRspLen", wrong),
        ]);
        let err = parse_required_capabilities(&map)
            .expect_err("wrong-typed MaxScnRspLen must not be coerced");
        assert_eq!(
            err.error_name, "invalid_MaxScnRspLen",
            "MaxScnRspLen {label}"
        );
    }
}

/// [SCN-036 | SCN-037 | SCN-051 | SCN-053 | SCN-054 | SCN-055 | SCN-056 |
/// SCN-057 | SCN-058 | spec-ble-advertisement | FR-042 | UR-013 | BR-009 |
/// TC-001 | TC-009 | BT-001 | BT-010]
/// Optional `SupportedSecondaryChannels` classification uses `GetAll` key
/// presence, keeps a successful read value even when `GetAll` omits the key,
/// accepts `UnknownProperty` or `InvalidArgs` as absent only when `GetAll`
/// lacks the key, fails with the exact error name for a present key, other
/// read errors, or named `GetAll` failures, and never parses message text.
#[test]
fn parse_supported_secondary_channels_optional_contract() {
    let lacking_key = get_all_map(&["OtherProperty"]);
    let present_key = get_all_map(&[SUPPORTED_SECONDARY_CHANNELS_KEY]);

    // Missing property resolved by GetAll lacking the key.
    assert_eq!(
        parse_supported_secondary_channels(None, None, Some(&lacking_key), None),
        Ok(OptionalSecondaryChannels {
            channels: Vec::new(),
            optional_property_missing: true,
            optional_property_error_name: None,
            get_all_key_present: Some(false),
        }),
        "missing property with GetAll lacking the key becomes an empty list with notice"
    );
    // UnknownProperty and InvalidArgs are absent only when GetAll lacks the key.
    for read_error in [DBUS_UNKNOWN_PROPERTY, DBUS_INVALID_ARGS] {
        assert_eq!(
            parse_supported_secondary_channels(None, Some(read_error), Some(&lacking_key), None),
            Ok(OptionalSecondaryChannels {
                channels: Vec::new(),
                optional_property_missing: true,
                optional_property_error_name: Some(read_error.to_string()),
                get_all_key_present: Some(false),
            }),
            "{read_error} with GetAll lacking the key becomes an empty list with notice"
        );
    }

    // Present key with UnknownProperty or InvalidArgs fails with that exact name.
    for read_error in [DBUS_UNKNOWN_PROPERTY, DBUS_INVALID_ARGS] {
        let err =
            parse_supported_secondary_channels(None, Some(read_error), Some(&present_key), None)
                .expect_err("present key with optional read error must fail");
        assert_eq!(err.error_name, read_error);
    }

    // A successful read keeps its value even when GetAll omits the key.
    let channels = owned(Value::from(vec![
        "2M".to_string(),
        String::new(),
        "   ".to_string(),
        "1M".to_string(),
    ]));
    assert_eq!(
        parse_supported_secondary_channels(Some(&channels), None, Some(&lacking_key), None),
        Ok(OptionalSecondaryChannels {
            channels: vec!["2M".to_string(), "1M".to_string()],
            optional_property_missing: false,
            optional_property_error_name: None,
            get_all_key_present: Some(false),
        }),
        "successful read ignores blank entries and keeps its value when GetAll omits the key"
    );
    let single = owned(Value::from(vec!["2M".to_string()]));
    assert_eq!(
        parse_supported_secondary_channels(Some(&single), None, Some(&present_key), None),
        Ok(OptionalSecondaryChannels {
            channels: vec!["2M".to_string()],
            optional_property_missing: false,
            optional_property_error_name: None,
            get_all_key_present: Some(true),
        }),
        "successful read keeps its value when GetAll contains the key"
    );
    assert_eq!(
        parse_supported_secondary_channels(Some(&single), None, None, None),
        Ok(OptionalSecondaryChannels {
            channels: vec!["2M".to_string()],
            optional_property_missing: false,
            optional_property_error_name: None,
            get_all_key_present: None,
        }),
        "successful read without a GetAll map reports unknown key presence"
    );

    let empty_array = owned(Value::from(Vec::<String>::new()));
    assert_eq!(
        parse_supported_secondary_channels(Some(&empty_array), None, Some(&lacking_key), None),
        Ok(OptionalSecondaryChannels {
            channels: Vec::new(),
            optional_property_missing: false,
            optional_property_error_name: None,
            get_all_key_present: Some(false),
        }),
        "explicit empty array is not a missing-property notice"
    );

    let wrong_type = owned(Value::from(1u8));
    let err = parse_supported_secondary_channels(Some(&wrong_type), None, Some(&lacking_key), None)
        .expect_err("wrong-typed optional property must fail");
    assert_eq!(err.error_name, "invalid_SupportedSecondaryChannels");

    let wrong_string = owned(Value::from("2M"));
    let err =
        parse_supported_secondary_channels(Some(&wrong_string), None, Some(&lacking_key), None)
            .expect_err("string optional property must fail");
    assert_eq!(err.error_name, "invalid_SupportedSecondaryChannels");

    // Other read error names fail regardless of GetAll key presence.
    for get_all in [None, Some(&lacking_key), Some(&present_key)] {
        let err = parse_supported_secondary_channels(
            None,
            Some("org.freedesktop.DBus.Error.AccessDenied"),
            get_all,
            None,
        )
        .expect_err("non-optional read error must fail");
        assert_eq!(err.error_name, "org.freedesktop.DBus.Error.AccessDenied");
        let err = parse_supported_secondary_channels(None, Some(DBUS_FAILED), get_all, None)
            .expect_err("other read error must fail");
        assert_eq!(err.error_name, DBUS_FAILED);
    }

    // A named GetAll failure fails the query even when the read succeeded.
    let err = parse_supported_secondary_channels(
        Some(&single),
        None,
        Some(&present_key),
        Some(DBUS_FAILED),
    )
    .expect_err("named GetAll failure must fail the query");
    assert_eq!(err.error_name, DBUS_FAILED);
    let err = parse_supported_secondary_channels(None, None, Some(&lacking_key), Some(DBUS_FAILED))
        .expect_err("named GetAll failure must fail without a read value");
    assert_eq!(err.error_name, DBUS_FAILED);

    // Classification uses exact error names, never message text or substrings.
    let err = parse_supported_secondary_channels(
        None,
        Some("org.example.Error.UnknownProperty.Description"),
        Some(&lacking_key),
        None,
    )
    .expect_err("error name merely containing UnknownProperty must not become absent");
    assert_eq!(
        err.error_name,
        "org.example.Error.UnknownProperty.Description"
    );
    let err = parse_supported_secondary_channels(
        None,
        Some("org.example.Error.Failed"),
        Some(&lacking_key),
        Some("org.example.Error.UnknownProperty.Note"),
    )
    .expect_err("GetAll error name is preserved without parsing substrings");
    assert_eq!(err.error_name, "org.example.Error.UnknownProperty.Note");

    // No value and no read error fails when GetAll says the key is present.
    let err = parse_supported_secondary_channels(None, None, Some(&present_key), None)
        .expect_err("present key without a read result must fail");
    assert_eq!(err.error_name, "invalid_SupportedSecondaryChannels");
}

/// [SCN-059 | SCN-060 | spec-ble-advertisement | FR-042 | NFR-011 | UR-013 |
/// BR-009 | TC-011 | BT-012]
/// Candidate resolution places `/proc/<pid>/exe`, an absolute
/// `/proc/<pid>/cmdline` argv[0], the known bluetoothd paths, then `PATH`
/// directories in order; relative argv[0] is omitted; PID lookup failure omits
/// both `/proc/<pid>` candidates while keeping known-path and `PATH` entries.
#[test]
fn bluetoothd_version_candidates_follow_ordered_resolution_contract() {
    let proc_exe = Path::new("/opt/custom/bluetoothd");
    let cmdline = b"/usr/libexec/bluetooth/bluetoothd\0-E\0--plugin=foo\0";
    let path_env = OsStr::new("/first/bin:/second/bin");

    let candidates =
        bluetoothd_version_candidates(Some(4321), Some(proc_exe), Some(cmdline), Some(path_env));
    let expected = [
        (
            PathBuf::from("/opt/custom/bluetoothd"),
            BluetoothdCandidateStage::ProcExe,
            "proc_exe",
        ),
        (
            PathBuf::from("/usr/libexec/bluetooth/bluetoothd"),
            BluetoothdCandidateStage::ProcCmdline,
            "proc_cmdline",
        ),
        (
            PathBuf::from("/usr/libexec/bluetooth/bluetoothd"),
            BluetoothdCandidateStage::KnownPath,
            "known_path",
        ),
        (
            PathBuf::from("/usr/lib/bluetooth/bluetoothd"),
            BluetoothdCandidateStage::KnownPath,
            "known_path",
        ),
        (
            PathBuf::from("/usr/sbin/bluetoothd"),
            BluetoothdCandidateStage::KnownPath,
            "known_path",
        ),
        (
            PathBuf::from("/first/bin/bluetoothd"),
            BluetoothdCandidateStage::Path,
            "path",
        ),
        (
            PathBuf::from("/second/bin/bluetoothd"),
            BluetoothdCandidateStage::Path,
            "path",
        ),
    ];
    assert_eq!(candidates.len(), expected.len());
    for (candidate, (path, stage, label)) in candidates.iter().zip(expected.clone()) {
        assert_eq!(candidate.path, path, "candidate path order");
        assert_eq!(candidate.stage, stage, "candidate stage order for {path:?}");
        assert_eq!(candidate.stage.as_str(), label, "redacted stage label");
    }

    // PID lookup failure skips both proc candidates and keeps the rest.
    let without_pid =
        bluetoothd_version_candidates(None, Some(proc_exe), Some(cmdline), Some(path_env));
    assert!(
        without_pid.iter().all(|candidate| !matches!(
            candidate.stage,
            BluetoothdCandidateStage::ProcExe | BluetoothdCandidateStage::ProcCmdline
        )),
        "PID lookup failure must omit both /proc/<pid> candidates: {without_pid:?}"
    );
    let expected_without_pid = expected[2..].to_vec();
    assert_eq!(without_pid.len(), expected_without_pid.len());
    for (candidate, (path, stage, label)) in without_pid.iter().zip(expected_without_pid) {
        assert_eq!(candidate.path, path, "PID-failure candidate path order");
        assert_eq!(candidate.stage, stage, "PID-failure candidate stage");
        assert_eq!(candidate.stage.as_str(), label);
    }

    // Relative argv[0] is omitted; trailing cmdline arguments are ignored.
    let relative_argv0 =
        bluetoothd_version_candidates(Some(4321), None, Some(b"bluetoothd\0-E\0"), None);
    assert_eq!(
        relative_argv0
            .iter()
            .map(|candidate| candidate.stage)
            .collect::<Vec<_>>(),
        vec![
            BluetoothdCandidateStage::KnownPath,
            BluetoothdCandidateStage::KnownPath,
            BluetoothdCandidateStage::KnownPath,
        ],
        "relative argv[0] must be omitted"
    );

    // Non-UTF-8 argv[0] is omitted.
    let non_utf8_argv0 =
        bluetoothd_version_candidates(Some(4321), None, Some(b"\xff\xfe\0-E\0"), None);
    assert_eq!(
        non_utf8_argv0
            .iter()
            .map(|candidate| candidate.stage)
            .collect::<Vec<_>>(),
        vec![
            BluetoothdCandidateStage::KnownPath,
            BluetoothdCandidateStage::KnownPath,
            BluetoothdCandidateStage::KnownPath,
        ],
        "non-UTF-8 argv[0] must be omitted"
    );
}

/// [SCN-059 | SCN-060 | SCN-065 | spec-ble-advertisement | FR-042 | NFR-011 |
/// UR-013 | BR-009 | TC-011 | BT-012]
/// Probe skips inaccessible, failing, unparseable, and timed-out candidates,
/// uses the first parseable stdout version, stops before later candidates, and
/// probes a `PATH`-derived candidate after PID lookup failure.
#[tokio::test]
async fn probe_bluetoothd_version_skips_bad_candidates_and_uses_first_parseable() {
    let dir = PrivateConfigDir::new("probe-skip").expect("private fixture dir");
    let missing = dir.path().join("missing-bluetoothd");
    let failing = dir
        .write_script("failing", "echo 'bluetoothd 5.99'; exit 1")
        .expect("write failing script");
    let unparseable = dir
        .write_script("unparseable", "echo 'not a version'")
        .expect("write unparseable script");
    let stderr_only = dir
        .write_script("stderr-only", "printf 'bluetoothd 5.90\\n' >&2")
        .expect("write stderr-only script");
    let slow = dir
        .write_script("slow", "exec sleep 5")
        .expect("write timeout script");
    let second = dir
        .write_script("second", "echo 'bluetoothd 5.83'")
        .expect("write parseable script");
    let later = dir
        .write_script("later", "echo 'bluetoothd 6.0'")
        .expect("write later parseable script");

    let candidate =
        |path: PathBuf, stage: BluetoothdCandidateStage| BluetoothdVersionCandidate { path, stage };
    let candidates = vec![
        candidate(missing, BluetoothdCandidateStage::ProcExe),
        candidate(failing, BluetoothdCandidateStage::ProcCmdline),
        candidate(unparseable, BluetoothdCandidateStage::KnownPath),
        candidate(stderr_only, BluetoothdCandidateStage::KnownPath),
        candidate(slow, BluetoothdCandidateStage::KnownPath),
        candidate(second.clone(), BluetoothdCandidateStage::Path),
        candidate(later, BluetoothdCandidateStage::Path),
    ];
    let started = Instant::now();
    let probe =
        probe_bluetoothd_version_from_candidates(&candidates, Duration::from_millis(200)).await;
    let elapsed = started.elapsed();

    assert_eq!(probe.version.as_deref(), Some("5.83"));
    assert_eq!(probe.candidate_path.as_deref(), Some(second.as_path()));
    assert_eq!(probe.candidate_stage, Some(BluetoothdCandidateStage::Path));
    assert!(
        probe.version_unavailable_reason.is_none(),
        "successful probe must not set an unavailable reason: {probe:?}"
    );
    for stage in [
        BluetoothdCandidateStage::ProcExe,
        BluetoothdCandidateStage::ProcCmdline,
        BluetoothdCandidateStage::KnownPath,
        BluetoothdCandidateStage::Path,
    ] {
        assert!(
            probe.attempted_stages.contains(&stage),
            "attempted stages must record {stage:?}: {:?}",
            probe.attempted_stages
        );
    }
    assert!(
        elapsed < Duration::from_secs(3),
        "timed-out candidate must be skipped promptly, elapsed {elapsed:?}"
    );

    // First parseable candidate wins and later candidates are not probed.
    let first = dir
        .write_script("first", "echo 'bluetoothd 5.88'")
        .expect("write first script");
    let stop = probe_bluetoothd_version_from_candidates(
        &[
            candidate(first.clone(), BluetoothdCandidateStage::ProcExe),
            candidate(second.clone(), BluetoothdCandidateStage::ProcCmdline),
        ],
        Duration::from_millis(200),
    )
    .await;
    assert_eq!(stop.version.as_deref(), Some("5.88"));
    assert_eq!(
        stop.candidate_stage,
        Some(BluetoothdCandidateStage::ProcExe)
    );
    assert_eq!(
        stop.attempted_stages,
        vec![BluetoothdCandidateStage::ProcExe],
        "probe must stop after the first parseable candidate"
    );
}

/// [SCN-061 | SCN-066 | SCN-031 | SCN-033 | SCN-045 |
/// spec-ble-advertisement | FR-042 | FR-043 | NFR-011 | UR-013 | BR-009 |
/// TC-009 | TC-011 | BT-010 | BT-012]
/// When every candidate fails, the probe returns an unknown version with a
/// redacted unavailable reason only after all candidates are attempted, keeps
/// experimental carriers unconfirmed, and selects the 22-byte base fallback
/// with redacted warning.
#[tokio::test]
async fn probe_bluetoothd_version_all_candidates_fail_leaves_unknown_redacted() {
    let dir = PrivateConfigDir::new("probe-fail").expect("private fixture dir");
    let missing = dir.path().join("missing-bluetoothd");
    let failing = dir
        .write_script("failing", "echo 'bluetoothd 5.88'; exit 3")
        .expect("write failing script");
    let empty = dir.write_script("empty", ":").expect("write empty script");
    let unparseable = dir
        .write_script("unparseable", "echo 'bluetoothd only'")
        .expect("write unparseable script");
    let slow = dir
        .write_script("slow", "exec sleep 5")
        .expect("write timeout script");
    let non_utf8 = dir
        .write_script("non-utf8", "printf '\\377\\376\\n'")
        .expect("write non-utf8 script");
    let candidate =
        |path: PathBuf, stage: BluetoothdCandidateStage| BluetoothdVersionCandidate { path, stage };
    let candidates = vec![
        candidate(missing, BluetoothdCandidateStage::ProcExe),
        candidate(failing, BluetoothdCandidateStage::ProcCmdline),
        candidate(empty, BluetoothdCandidateStage::KnownPath),
        candidate(unparseable, BluetoothdCandidateStage::KnownPath),
        candidate(slow, BluetoothdCandidateStage::KnownPath),
        candidate(non_utf8, BluetoothdCandidateStage::Path),
    ];

    let probe =
        probe_bluetoothd_version_from_candidates(&candidates, Duration::from_millis(200)).await;
    assert!(
        probe.version.is_none(),
        "all failed candidates leave version unknown: {probe:?}"
    );
    assert!(probe.candidate_path.is_none());
    assert!(probe.candidate_stage.is_none());
    for stage in [
        BluetoothdCandidateStage::ProcExe,
        BluetoothdCandidateStage::ProcCmdline,
        BluetoothdCandidateStage::KnownPath,
        BluetoothdCandidateStage::Path,
    ] {
        assert!(
            probe.attempted_stages.contains(&stage),
            "all candidate stages must be attempted before failure: {:?}",
            probe.attempted_stages
        );
    }
    let reason = probe
        .version_unavailable_reason
        .as_deref()
        .expect("all failed candidates set a redacted unavailable reason");
    assert!(!reason.is_empty());
    let dir_text = dir.path().to_string_lossy();
    assert!(
        !reason.contains(dir_text.as_ref()),
        "unavailable reason must be a redacted token, not a fixture path: {reason}"
    );
    assert_logs_do_not_leak(reason, SECRET_KEY, "unavailable reason");

    // An empty candidate list also yields unknown version with a reason.
    let empty_probe =
        probe_bluetoothd_version_from_candidates(&[], Duration::from_millis(50)).await;
    assert!(empty_probe.version.is_none());
    assert!(empty_probe.attempted_stages.is_empty());
    assert!(empty_probe.version_unavailable_reason.is_some());

    let evidence = RuntimeBlueZEvidence {
        bluetoothd_pid: Some(4321),
        bluetoothd_version: probe.version.clone(),
        bluetoothd_candidate: probe
            .candidate_stage
            .map(|stage| stage.as_str().to_string()),
        version_unavailable_reason: probe.version_unavailable_reason.clone(),
        experimental_mode: true,
        installed_xml_files_present: false,
    };
    let profile = CapabilityProfile::from_capabilities(SupportedCapabilities {
        max_adv_len: 60,
        max_scn_rsp_len: 30,
        supported_secondary_channels: vec!["2M".to_string()],
        optional_property_missing: false,
        optional_property_error_name: None,
        optional_property_get_all_key_present: None,
        runtime_evidence: evidence,
    });
    assert!(!profile.secondary_channel_confirmed);
    assert!(!profile.scan_response_manufacturer_data_confirmed);
    assert!(!profile.extended_advertising_available);
    assert!(!profile.scan_response_available);

    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let base = base_payload();
    let selected = register_candidates(&backend, &profile, base.clone(), Some(full_payload()))
        .await
        .expect("unknown version selects base fallback");
    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::BaseFallback);
    assert_eq!(primary_payload(&candidates[0]), base);
    assert_eq!(primary_payload(&candidates[0]).len(), BASE_PAYLOAD_LEN);
    let text = logs.text();
    let lower = text.to_ascii_lowercase();
    assert!(lower.contains(AdvertisementCarrier::BaseFallback.as_str()));
    assert!(lower.contains(FallbackReason::ScanResponseSupportUnconfirmed.as_str()));
    assert_logs_do_not_leak(&text, SECRET_KEY, "unknown version key");
    assert_logs_do_not_leak(&text, BASE_SECRET_PAYLOAD, "unknown version base payload");
    assert_logs_do_not_leak(&text, FULL_SECRET_PAYLOAD, "unknown version full payload");
}

/// [SCN-062 | SCN-063 | SCN-064 | SCN-033 | SCN-045 |
/// spec-ble-advertisement | FR-042 | FR-043 | UR-013 | BR-009 | TC-010 |
/// BT-011]
/// Numeric major.minor comparison accepts exact 5.83, places 5.82 below the
/// threshold with a base fallback warning, and treats 5.100 as greater than
/// 5.83 instead of comparing text.
#[tokio::test]
async fn bluetoothd_numeric_version_threshold_accepts_5_83_rejects_5_82_accepts_5_100() {
    for (output, token) in [
        ("bluetoothd 5.83\n", "5.83"),
        ("bluetoothd 5.82\n", "5.82"),
        ("bluetoothd 5.100\n", "5.100"),
    ] {
        assert_eq!(
            parse_bluetoothd_version_output(output).as_deref(),
            Some(token),
            "stdout version token for {output:?}"
        );
    }
    assert_eq!(parse_bluez_version("5.83"), Some((5, 83)));
    assert_eq!(parse_bluez_version("5.82"), Some((5, 82)));
    assert_eq!(parse_bluez_version("5.100"), Some((5, 100)));
    assert!(
        parse_bluez_version("5.100") > parse_bluez_version("5.83"),
        "5.100 must compare numerically greater than 5.83"
    );

    let channels = vec!["2M".to_string()];
    for (version, expected) in [("5.83", true), ("5.82", false), ("5.100", true)] {
        assert_eq!(
            confirm_experimental_property(
                Some(version),
                true,
                Some(30),
                &channels,
                SECONDARY_CHANNEL_PROPERTY
            ),
            expected,
            "secondary channel confirmation for {version}"
        );
        assert_eq!(
            confirm_experimental_property(
                Some(version),
                true,
                Some(30),
                &channels,
                SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY
            ),
            expected,
            "scan response confirmation for {version}"
        );
        let profile = CapabilityProfile::from_capabilities(capabilities_with_runtime(
            60,
            30,
            &["2M"],
            Some(version),
            true,
        ));
        assert_eq!(
            profile.extended_advertising_available, expected,
            "extended advertising for {version}"
        );
        assert_eq!(
            profile.scan_response_available, expected,
            "scan response for {version}"
        );
    }

    let old_profile = CapabilityProfile::from_capabilities(capabilities_with_runtime(
        60,
        30,
        &["2M"],
        Some("5.82"),
        true,
    ));
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let base = base_payload();
    let selected = register_candidates(&backend, &old_profile, base.clone(), Some(full_payload()))
        .await
        .expect("5.82 selects base fallback");
    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(primary_payload(&candidates[0]), base);
    assert_eq!(primary_payload(&candidates[0]).len(), BASE_PAYLOAD_LEN);
    assert!(candidates[0].validate(31).is_ok());
    let lower = logs.text().to_ascii_lowercase();
    assert!(lower.contains(AdvertisementCarrier::BaseFallback.as_str()));
    assert!(lower.contains(FallbackReason::ScanResponseSupportUnconfirmed.as_str()));
}

/// [SCN-060 | SCN-033 | SCN-045 | SCN-036 | SCN-037 |
/// spec-ble-advertisement | FR-042 | FR-043 | NFR-011 | UR-013 | BR-009 |
/// TC-008 | TC-011 | BT-009 | BT-012]
/// A PID lookup failure omits proc candidates, keeps `experimental_mode`
/// unconfirmed even when a `PATH` candidate yields 5.83, and selects the base
/// fallback with a warning.
#[tokio::test]
async fn pid_lookup_failure_omits_proc_candidates_and_falls_back_despite_version() {
    let dir = PrivateConfigDir::new("pid-failure").expect("private fixture dir");
    let proc_exe = dir
        .write_script("proc-exe", "echo 'bluetoothd 5.90'")
        .expect("write proc exe script");
    let cmdline_exe = dir
        .write_script("cmdline-exe", "echo 'bluetoothd 5.90'")
        .expect("write cmdline exe script");
    let path_bluetoothd = dir
        .write_script("bluetoothd", "echo 'bluetoothd 5.83'")
        .expect("write PATH bluetoothd script");
    let cmdline = format!("{}\0-E\0", cmdline_exe.display());
    let candidates = bluetoothd_version_candidates(
        None,
        Some(proc_exe.as_path()),
        Some(cmdline.as_bytes()),
        Some(dir.path().as_os_str()),
    );
    assert!(
        candidates.iter().all(|candidate| !matches!(
            candidate.stage,
            BluetoothdCandidateStage::ProcExe | BluetoothdCandidateStage::ProcCmdline
        )),
        "PID lookup failure must skip both proc candidates"
    );
    assert!(
        candidates.iter().any(|candidate| {
            candidate.stage == BluetoothdCandidateStage::Path && candidate.path == path_bluetoothd
        }),
        "PATH candidate must still be present: {candidates:?}"
    );

    let path_only: Vec<_> = candidates
        .into_iter()
        .filter(|candidate| candidate.stage == BluetoothdCandidateStage::Path)
        .collect();
    let probe =
        probe_bluetoothd_version_from_candidates(&path_only, Duration::from_millis(200)).await;
    assert_eq!(probe.version.as_deref(), Some("5.83"));
    assert_eq!(probe.candidate_stage, Some(BluetoothdCandidateStage::Path));

    // PID lookup failure means experimental mode is unconfirmed because the
    // cmdline of that bluetoothd process is unavailable.
    let version_output = format!(
        "bluetoothd {}",
        probe
            .version
            .as_deref()
            .expect("PATH candidate yielded a version")
    );
    let evidence = runtime_bluez_evidence(None, Some(&version_output), None, false);
    assert_eq!(evidence.bluetoothd_pid, None);
    assert_eq!(evidence.bluetoothd_version.as_deref(), Some("5.83"));
    assert!(
        !evidence.experimental_mode,
        "PID lookup failure must leave experimental mode unconfirmed"
    );
    let profile = CapabilityProfile::from_capabilities(SupportedCapabilities {
        max_adv_len: 60,
        max_scn_rsp_len: 30,
        supported_secondary_channels: vec!["2M".to_string()],
        optional_property_missing: false,
        optional_property_error_name: None,
        optional_property_get_all_key_present: None,
        runtime_evidence: evidence,
    });
    assert!(!profile.secondary_channel_confirmed);
    assert!(!profile.scan_response_manufacturer_data_confirmed);
    assert!(!profile.extended_advertising_available);
    assert!(!profile.scan_response_available);

    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let base = base_payload();
    let selected = register_candidates(&backend, &profile, base.clone(), Some(full_payload()))
        .await
        .expect("PID lookup failure falls back to base");
    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::BaseFallback);
    assert_eq!(primary_payload(&candidates[0]), base);
    assert_eq!(primary_payload(&candidates[0]).len(), BASE_PAYLOAD_LEN);
    let lower = logs.text().to_ascii_lowercase();
    assert!(lower.contains(AdvertisementCarrier::BaseFallback.as_str()));
    assert!(lower.contains(FallbackReason::ScanResponseSupportUnconfirmed.as_str()));
}

/// [SCN-036 | SCN-037 | SCN-051 | SCN-054 |
/// spec-ble-advertisement | FR-042 | FR-043 | UR-013 | BR-009 | TC-001 |
/// TC-008 | BT-001 | BT-009]
/// A successful optional property read keeps its value when `GetAll` omits the
/// key so extended advertising is evaluated from it; `InvalidArgs` with
/// `GetAll` lacking the key keeps an empty list and leaves scan response
/// independently available.
#[tokio::test]
async fn optional_property_read_value_kept_and_missing_key_keeps_scan_response_independent() {
    let get_all_lacking = get_all_map(&["OtherProperty"]);
    let read_value = owned(Value::from(vec!["2M".to_string()]));
    let parsed =
        parse_supported_secondary_channels(Some(&read_value), None, Some(&get_all_lacking), None)
            .expect("successful optional property read");
    assert_eq!(parsed.channels, vec!["2M".to_string()]);
    assert!(!parsed.optional_property_missing);
    assert_eq!(parsed.get_all_key_present, Some(false));

    let profile = CapabilityProfile::from_capabilities(SupportedCapabilities {
        max_adv_len: 60,
        max_scn_rsp_len: 30,
        supported_secondary_channels: parsed.channels.clone(),
        optional_property_missing: parsed.optional_property_missing,
        optional_property_error_name: parsed.optional_property_error_name.clone(),
        optional_property_get_all_key_present: parsed.get_all_key_present,
        runtime_evidence: runtime_evidence(Some("5.83"), true),
    });
    assert!(profile.secondary_channel_confirmed);
    assert!(profile.extended_advertising_available);
    assert!(profile.scan_response_available);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let selected = register_candidates(&backend, &profile, base_payload(), Some(full_payload()))
        .await
        .expect("scan response selected while extended remains available from kept optional value");
    assert_eq!(selected, AdvertisementCarrier::ScanResponse);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::ScanResponse);
    assert!(candidates[0].manufacturer_data.is_none());
    assert_eq!(candidates[0].secondary_channel, None);

    // InvalidArgs with GetAll lacking the key: empty list, notice state, and
    // scan response evaluated independently.
    let missing = parse_supported_secondary_channels(
        None,
        Some(DBUS_INVALID_ARGS),
        Some(&get_all_lacking),
        None,
    )
    .expect("InvalidArgs with GetAll lacking key keeps the query successful");
    assert!(missing.channels.is_empty());
    assert!(missing.optional_property_missing);
    assert_eq!(
        missing.optional_property_error_name.as_deref(),
        Some(DBUS_INVALID_ARGS)
    );
    assert_eq!(missing.get_all_key_present, Some(false));
    let profile = CapabilityProfile::from_capabilities(SupportedCapabilities {
        max_adv_len: 31,
        max_scn_rsp_len: 31,
        supported_secondary_channels: missing.channels.clone(),
        optional_property_missing: missing.optional_property_missing,
        optional_property_error_name: missing.optional_property_error_name.clone(),
        optional_property_get_all_key_present: missing.get_all_key_present,
        runtime_evidence: runtime_evidence(Some("5.83"), true),
    });
    assert!(!profile.extended_advertising_available);
    assert!(profile.scan_response_manufacturer_data_confirmed);
    assert!(profile.scan_response_available);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let selected = register_candidates(&backend, &profile, base_payload(), Some(full_payload()))
        .await
        .expect("scan response selected independently of missing optional property");
    assert_eq!(selected, AdvertisementCarrier::ScanResponse);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::ScanResponse);
    assert_eq!(
        candidates[0].scan_response_manufacturer_data,
        Some(full_payload())
    );
    assert!(candidates[0].manufacturer_data.is_none());
}

/// [SCN-055 | SCN-056 | SCN-057 | SCN-058 | SCN-052 | SCN-033 | SCN-046 |
/// SCN-031 | spec-ble-advertisement | FR-042 | FR-043 | UR-013 | BR-009 |
/// NFR-011 | TC-001 | TC-009 | BT-001 | BT-010]
/// Capability query errors preserve the exact D-Bus error name, fail both
/// carriers, select the 22-byte base fallback with a warning, and never parse
/// or echo D-Bus message text.
#[tokio::test]
async fn capability_query_dbus_errors_preserve_name_and_select_base_fallback() {
    for error_name in [
        DBUS_UNKNOWN_PROPERTY,
        DBUS_INVALID_ARGS,
        DBUS_FAILED,
        "org.example.Error.UnknownProperty.Description",
    ] {
        let logs = CapturedLogs::new();
        let _guard = capture_guard(&logs);
        let backend = ScriptedBackend::new().with_query_err(error_name);
        let profile = query_capability_profile(&backend).await;
        assert_eq!(profile, CapabilityProfile::conservative(), "{error_name}");
        assert!(!profile.query_succeeded, "{error_name}");
        assert!(!profile.extended_advertising_available, "{error_name}");
        assert!(!profile.scan_response_available, "{error_name}");

        let register_backend = ScriptedBackend::new().with_register_repeat(accepted());
        let base = base_payload();
        let selected = register_candidates(
            &register_backend,
            &profile,
            base.clone(),
            Some(full_payload()),
        )
        .await
        .unwrap_or_else(|error| panic!("{error_name} must select base fallback: {error:?}"));
        assert_eq!(selected, AdvertisementCarrier::BaseFallback, "{error_name}");
        let candidates = register_backend.candidates();
        assert_eq!(candidates.len(), 1, "{error_name}");
        assert_eq!(
            candidates[0].carrier,
            AdvertisementCarrier::BaseFallback,
            "{error_name}"
        );
        assert_eq!(primary_payload(&candidates[0]), base, "{error_name}");
        assert_eq!(
            primary_payload(&candidates[0]).len(),
            BASE_PAYLOAD_LEN,
            "{error_name}"
        );
        assert!(candidates[0].validate(31).is_ok(), "{error_name}");

        let text = logs.text();
        assert!(
            text.contains(error_name),
            "failure record must preserve exact error name {error_name}: {text}"
        );
        let lower = text.to_ascii_lowercase();
        assert!(
            lower.contains(FallbackReason::CapabilityQueryFailed.as_str()),
            "fallback warning must name capability_query_failed: {text}"
        );
        assert_logs_do_not_leak(&text, SECRET_KEY, "query failure key");
        assert_logs_do_not_leak(&text, BASE_SECRET_PAYLOAD, "query failure base payload");
        assert_logs_do_not_leak(&text, FULL_SECRET_PAYLOAD, "query failure full payload");
    }
}

/// [SCN-009 | SCN-010 | SCN-025 | spec-ble-advertisement | FR-043 | UR-013 |
/// BR-009 | BT-004 | TC-004]
/// Extended advertising carries the full 26-byte payload through
/// SecondaryChannel and does not depend on scan response data.
#[tokio::test]
async fn register_candidates_selects_extended_for_full_payload() {
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let profile = extended_only_profile();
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
    assert_eq!(primary_payload(candidate), full);
    assert_eq!(candidate.scan_response_manufacturer_data, None);
    assert_eq!(candidate.secondary_channel.as_deref(), Some("2M"));
    assert!(candidate.has_experimental_properties());
    assert!(candidate.validate(60).is_ok());
    assert_eq!(backend.unregister_count(), 0);
}

/// [SCN-011 | SCN-026 | spec-ble-advertisement | FR-043 | UR-013 | BR-009 |
/// NFR-011 | BT-005 | TC-004]
/// The complete envelope fits in scan-response data, while primary data is
/// absent.
#[tokio::test]
async fn register_candidates_selects_complete_scan_response_envelope() {
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let profile = CapabilityProfile::from_capabilities(confirmed_capabilities(31, 30, &[]));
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
    assert_eq!(candidate.manufacturer_data, None);
    assert_eq!(
        candidate.scan_response_manufacturer_data.as_deref(),
        Some(full.as_slice())
    );
    assert_eq!(candidate.secondary_channel, None);
    assert!(candidate.has_experimental_properties());
    assert!(candidate.validate(31).is_ok());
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

#[tokio::test]
async fn malformed_full_payloads_skip_full_carriers_and_use_valid_base_fallback() {
    for malformed_len in [0, FULL_PAYLOAD_LEN - 1, FULL_PAYLOAD_LEN + 1, 65] {
        let logs = CapturedLogs::new();
        let _guard = capture_guard(&logs);
        let backend = ScriptedBackend::new().with_register_repeat(accepted());
        let base = base_payload();
        let selected = register_candidates(
            &backend,
            &extended_and_scan_profile(),
            base.clone(),
            Some(vec![0xAA; malformed_len]),
        )
        .await
        .expect("malformed full payload should use a valid base fallback");

        assert_eq!(selected, AdvertisementCarrier::BaseFallback);
        let candidates = backend.candidates();
        assert_eq!(
            candidates.len(),
            1,
            "malformed full data is never submitted"
        );
        assert_eq!(candidates[0].carrier, AdvertisementCarrier::BaseFallback);
        assert_eq!(primary_payload(&candidates[0]), base);
        assert!(candidates[0].scan_response_manufacturer_data.is_none());

        let text = logs.text().to_ascii_lowercase();
        let invalid_lines: Vec<_> = text
            .lines()
            .filter(|line| line.contains("outcome=invalid_payload"))
            .collect();
        assert_eq!(
            invalid_lines.len(),
            2,
            "both full-payload carriers must reject malformed length {malformed_len}: {text}"
        );
        assert!(invalid_lines.iter().all(|line| {
            line.contains("payload_status=\"malformed\"")
                && !line.contains("required_bytes")
                && !line.contains("limit_bytes")
        }));
        assert!(!text.contains("payload_size_rejected"), "{text}");
        assert!(!text.contains("oversize_rejected_locally"), "{text}");
    }
}

#[tokio::test]
async fn missing_full_payload_uses_base_mode_without_invalid_payload_diagnostic() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let base = base_payload();

    let selected = register_candidates(&backend, &extended_and_scan_profile(), base.clone(), None)
        .await
        .expect("a missing full payload selects the ordinary legacy-base mode");

    assert_eq!(selected, AdvertisementCarrier::LegacyBase);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(primary_payload(&candidates[0]), base);
    assert!(candidates[0].scan_response_manufacturer_data.is_none());
    assert!(!logs.text().contains("invalid_payload"));
}

#[tokio::test]
async fn malformed_base_fallback_stops_with_invalid_payload_failure() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    for malformed_len in [0, BASE_PAYLOAD_LEN - 1, BASE_PAYLOAD_LEN + 1] {
        logs.clear();
        let backend = ScriptedBackend::new().with_register_repeat(accepted());
        let exit = register_candidates(
            &backend,
            &neither_profile(),
            vec![0xBB; malformed_len],
            Some(full_payload()),
        )
        .await
        .expect_err("malformed base fallback must stop advertisement construction");

        assert_eq!(
            exit,
            AdvertiserExit::CandidateBuildFailed {
                carrier: AdvertisementCarrier::BaseFallback,
                class: RejectionClass::InvalidPayload,
            }
        );
        assert_eq!(backend.register_count(), 0);
        let text = logs.text().to_ascii_lowercase();
        assert!(text.contains("outcome=invalid_payload"), "{text}");
        assert!(text.contains("expected_bytes=22"), "{text}");
        assert!(!text.contains("oversize_rejected_locally"), "{text}");
        assert!(!text.contains("required_bytes"), "{text}");
        assert!(!text.contains("limit_bytes"), "{text}");
    }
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
    assert_eq!(primary_payload(candidate), base);
    assert_eq!(candidate.scan_response_manufacturer_data, None);
    assert_eq!(candidate.secondary_channel, None);
    assert!(!candidate.has_experimental_properties());
    assert_eq!(primary_payload(candidate).len(), BASE_PAYLOAD_LEN);
    assert_eq!(
        legacy_advertising_total_len(primary_payload(candidate).len()),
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

/// [SCN-033 | SCN-028 | SCN-045 | spec-ble-advertisement | FR-043 | UR-013 |
/// BR-009 | NFR-011 | BT-005 | BT-009 | BT-010]
/// When MaxScnRspLen is at least 30 but the support-confirmation predicate is
/// unconfirmed, the experimental scan response property is never attempted
/// and the base fallback registers with a warning.
#[tokio::test]
async fn unconfirmed_scan_response_support_skips_experimental_carrier() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let capabilities = capabilities_with_runtime(31, 30, &[], Some("5.82"), true);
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
    assert_eq!(primary_payload(&candidates[0]), base);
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

/// [SCN-013 | SCN-017 | SCN-033 | SCN-034 | SCN-049 | spec-ble-advertisement | FR-043 |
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
    let keys = BleKeyDerivation::new(SECRET_KEY.to_vec());
    let base = ble::build_mcf_base_advertisement_with_account(
        DEVICE_KIND_BUDS,
        AudioState::Idle,
        &keys,
        [0; 6],
        0x0080,
    );
    let full = ble::build_mcf_advertisement_with_account(
        DEVICE_KIND_BUDS,
        AudioState::Idle,
        &keys,
        [0; 6],
        0x0080,
        Some(BudsAdRecord {
            adv_id: 0xB601,
            flags: 0x6C,
        }),
    );

    let selected = register_candidates(&backend, &profile, base.clone(), Some(full.clone()))
        .await
        .expect("scan response rejection must fall back to base");

    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 2, "must advance exactly once to fallback");
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::ScanResponse);
    assert!(candidates[0].has_experimental_properties());
    assert_eq!(candidates[1].carrier, AdvertisementCarrier::BaseFallback);
    assert!(!candidates[1].has_experimental_properties());
    assert_eq!(primary_payload(&candidates[1]), base);
    assert_eq!(
        classify_registration_error(Some(ERR_INVALID_ARGUMENTS), true),
        RejectionClass::CapabilityRejected
    );

    assert_eq!(
        candidates[0].scan_response_manufacturer_data.as_deref(),
        Some(full.as_slice())
    );
    assert_eq!(primary_payload(&candidates[1]).len(), 22);
    assert!(candidates[1].scan_response_manufacturer_data.is_none());
    let parsed_full =
        ble::parse_mcf_manufacturer_data(&full, &keys).expect("full MCF payload parses");
    let parsed_base =
        ble::parse_mcf_manufacturer_data(&base, &keys).expect("base MCF payload parses");
    assert_eq!(parsed_full.device_type, DeviceType::Buds);
    assert_eq!(parsed_base.device_type, DeviceType::Buds);
    assert_eq!(parsed_full.audio_state, AudioState::Idle);
    assert_eq!(parsed_base.audio_state, AudioState::Idle);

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

/// [SCN-018 | SCN-009 | SCN-011 | SCN-047 | spec-ble-advertisement | FR-043 | FR-044 |
/// UR-013 | BR-009 | BT-004 | BT-005 | BT-006 | TC-004 | TC-005]
/// Scan-response capability rejection advances in carrier order to extended
/// advertising when confirmed, without a backoff retry loop.
#[tokio::test]
async fn scan_response_capability_rejection_advances_to_extended() {
    let backend =
        ScriptedBackend::new().with_register_results(vec![rejected(ERR_NOT_SUPPORTED), accepted()]);
    let profile = extended_and_scan_profile();
    let base = base_payload();
    let full = full_payload();

    let selected = register_candidates(&backend, &profile, base, Some(full))
        .await
        .expect("scan-response rejection advances to extended");

    assert_eq!(selected, AdvertisementCarrier::Extended);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::ScanResponse);
    assert_eq!(candidates[1].carrier, AdvertisementCarrier::Extended);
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
/// Malformed legacy payloads are rejected distinctly from carrier-budget
/// failures before any BlueZ submission.
#[tokio::test]
async fn malformed_legacy_payload_is_never_submitted() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let profile = neither_profile();
    let malformed_base = vec![0x25; 25];

    let exit = register_candidates(&backend, &profile, malformed_base, None)
        .await
        .expect_err("non-22-byte legacy payload must be rejected locally");
    assert_eq!(
        exit,
        AdvertiserExit::CandidateBuildFailed {
            carrier: AdvertisementCarrier::LegacyBase,
            class: RejectionClass::InvalidPayload,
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
        vec![0x25; BASE_PAYLOAD_LEN + 1],
        Some(full_payload()),
    )
    .await
    .expect_err("malformed base fallback payload must be rejected locally");
    assert_eq!(
        exit,
        AdvertiserExit::CandidateBuildFailed {
            carrier: AdvertisementCarrier::BaseFallback,
            class: RejectionClass::InvalidPayload,
        }
    );
    assert_eq!(
        fallback_backend.register_count(),
        0,
        "malformed fallback must never be submitted to BlueZ"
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
    .expect("malformed full payload advances to the base fallback");
    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = extended_backend.candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::BaseFallback);
    assert_eq!(primary_payload(&candidates[0]).len(), BASE_PAYLOAD_LEN);
    let text = logs.text().to_ascii_lowercase();
    assert!(
        text.contains(FallbackReason::InvalidPayload.as_str()),
        "malformed full payload must record invalid_payload: {text}"
    );
    assert!(!text.contains("oversize_rejected_locally"));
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
            AdvertisementCarrier::ScanResponse,
            AdvertisementCarrier::Extended,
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
            carrier: AdvertisementCarrier::ScanResponse,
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
            carrier: AdvertisementCarrier::Extended,
            class: RejectionClass::Unknown,
        }
    );
    assert_eq!(
        backend.register_count(),
        2,
        "unknown rejection advances at most once"
    );
    let candidates = backend.candidates();
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::ScanResponse);
    assert_eq!(candidates[1].carrier, AdvertisementCarrier::Extended);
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

    assert_eq!(selected, AdvertisementCarrier::Extended);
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
    assert_eq!(primary_payload(&candidates[0]), base);
    assert_eq!(primary_payload(&candidates[0]).len(), BASE_PAYLOAD_LEN);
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
    assert_eq!(carrier, AdvertisementCarrier::ScanResponse);
    let full_candidates = full_backend.candidates();
    assert_eq!(full_candidates.len(), 1);
    assert_eq!(
        full_candidates[0].carrier,
        AdvertisementCarrier::ScanResponse
    );
    assert!(full_candidates[0].manufacturer_data.is_none());
    assert_eq!(
        full_candidates[0]
            .scan_response_manufacturer_data
            .as_ref()
            .map(Vec::len),
        Some(FULL_PAYLOAD_LEN)
    );
    assert!(full_candidates[0].secondary_channel.is_none());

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
    assert_eq!(primary_payload(&base_candidates[0]).len(), BASE_PAYLOAD_LEN);
    assert!(
        legacy_advertising_total_len(primary_payload(&base_candidates[0]).len())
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
    assert_eq!(primary_payload(candidate).len(), BASE_PAYLOAD_LEN);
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
    assert_logs_do_not_leak(&text, primary_payload(candidate), "base payload");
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
        adv_id: 0xB601,
        flags: 0x6C,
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
    assert_eq!(full.len(), 26);
    assert_eq!(full[15], 10);
    assert_eq!(base.len(), 22);
    assert_eq!(base[15], 6);
    let expected =
        ble::parse_mcf_manufacturer_data(&full, &keys).expect("direct full payload parses");

    let extended_backend = ScriptedBackend::new().with_register_repeat(accepted());
    let selected = register_candidates(
        &extended_backend,
        &extended_only_profile(),
        base.clone(),
        Some(full.clone()),
    )
    .await
    .expect("extended carrier registers");
    assert_eq!(selected, AdvertisementCarrier::Extended);
    let extended_payload = primary_payload(&extended_backend.candidates()[0]).to_vec();
    let parsed_extended = ble::parse_mcf_manufacturer_data(&extended_payload, &keys)
        .expect("extended payload parses");
    assert_parsed_mcf_equal(&parsed_extended, &expected);

    let scan_backend = ScriptedBackend::new().with_register_repeat(accepted());
    let selected = register_candidates(
        &scan_backend,
        &scan_only_profile(),
        base,
        Some(full.clone()),
    )
    .await
    .expect("scan response carrier registers");
    assert_eq!(selected, AdvertisementCarrier::ScanResponse);
    let candidates = scan_backend.candidates();
    let candidate = &candidates[0];
    assert!(candidate.manufacturer_data.is_none());
    let scan_payload = candidate
        .scan_response_manufacturer_data
        .as_deref()
        .expect("scan response carries the complete full envelope");
    assert_eq!(scan_payload, full);
    let parsed_scan = ble::parse_mcf_manufacturer_data(scan_payload, &keys)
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
    assert!(!fresh.is_waiting_for_power_on());
    assert_eq!(
        fresh.on_advertiser_exit(AdvertiserExit::CandidateBuildFailed {
            carrier: AdvertisementCarrier::BaseFallback,
            class: RejectionClass::InvalidPayload,
        }),
        SupervisorAction::None
    );
    assert!(
        !fresh.is_waiting_for_power_on(),
        "candidate-build failure does not wait for power"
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
        AdvertiserExit::CandidateBuildFailed {
            carrier: AdvertisementCarrier::BaseFallback,
            class: RejectionClass::InvalidPayload,
        }
        .to_string(),
        "candidate build failed on carrier base_fallback (invalid_payload)"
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

/// [SCN-018 | SCN-032 | SCN-048 | spec-ble-advertisement | FR-043 | FR-044 | UR-013 |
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
        text.contains(FallbackReason::ExtendedRejected.as_str()),
        "fallback warning must record extended_rejected: {text}"
    );
}

/// [SCN-014 | SCN-027 | SCN-030 | SCN-031 | spec-ble-advertisement | FR-043 |
/// FR-044 | UR-013 | BR-009 | BT-005 | BT-010 | TC-004 | TC-009]
/// The advertiser loop registers only while this host owns the Buds, updates
/// on changed audio/Buds state, ignores unchanged updates, logs unregister
/// failures, and exits cleanly when the update channel closes.
#[tokio::test]
async fn advertiser_loop_handles_updates_unregister_errors_and_shutdown() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new()
        .with_query_ok(confirmed_capabilities(31, 7, &[]))
        .with_unregister_error(RegistrationError::named("org.bluez.Error.Failed"));
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let mut keys = BleKeyDerivation::new(SECRET_KEY.to_vec());
    let bt_address = [0x02, 0x21, 0x22, 0x23, 0x24, 0x25];
    let buds = BudsAdRecord {
        adv_id: 0x1234,
        flags: 0x01,
    };

    tx.send(AdvUpdate::Buds(Some(buds)))
        .await
        .expect("send initial Buds ownership");
    tx.send(AdvUpdate::Audio(AudioState::Idle))
        .await
        .expect("send unchanged audio update");
    tx.send(AdvUpdate::Audio(AudioState::Streaming))
        .await
        .expect("send changed audio update");
    tx.send(AdvUpdate::Buds(None))
        .await
        .expect("send Buds loss");
    tx.send(AdvUpdate::Buds(Some(buds)))
        .await
        .expect("send Buds ownership again");
    drop(tx);

    let result = tokio::time::timeout(
        Duration::from_secs(2),
        advertiser_loop(&backend, &mut keys, &mut rx, bt_address),
    )
    .await
    .expect("advertiser loop exits when the update channel closes");
    assert_eq!(result, Ok(()));
    assert_eq!(
        backend.events(),
        vec![
            "query",
            "register",
            "unregister",
            "register",
            "unregister",
            "register"
        ],
        "registration follows Buds ownership and changed audio only"
    );
    assert_eq!(backend.register_count(), 3);
    assert_eq!(backend.unregister_count(), 2);
    let text = logs.text().to_ascii_lowercase();
    assert!(
        text.contains("unregister before update failed"),
        "unregister error must be logged with subscriber enabled: {text}"
    );
    assert!(
        text.contains("unregister when losing the buds failed"),
        "Buds-loss unregister error must be logged: {text}"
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
        .with_query_ok(confirmed_capabilities(31, 7, &[]))
        .with_unregister_error(RegistrationError::named("org.bluez.Error.Failed"));
    let backend_for_loop = backend.clone();
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    tx.send(AdvUpdate::Buds(Some(BudsAdRecord {
        adv_id: 0x1234,
        flags: 0x6C,
    })))
    .await
    .expect("send initial Buds ownership");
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
        text.contains("rotation refreshed"),
        "rotation refresh must be logged: {text}"
    );
    assert!(
        text.contains("unregister before rotation failed"),
        "unregister failure before rotation must be logged: {text}"
    );
}

/// [SCN-028 | spec-ble-advertisement | FR-042 | UR-013 | BR-009 | BT-009 |
/// TC-008]
/// `advertiser_task` reports the typed startup failure when no stored
/// credentials provide the Bluetooth address hint, without querying or
/// registering with the backend.
#[tokio::test]
async fn advertiser_task_reports_startup_failure_without_credentials() {
    let config_dir = PrivateConfigDir::new("advertiser").expect("private config dir");
    let child_envs = [
        (
            "SEUIL_TEST_BLE_CHILD",
            OsStr::new("advertiser-startup-failure"),
        ),
        ("MCFDS_CONFIG_DIR", config_dir.path().as_os_str()),
    ];
    run_ble_child("advertiser_task_startup_failure_child", &child_envs);
}

/// [SCN-028 | spec-ble-advertisement | FR-042 | UR-013 | BR-009 | BT-009 |
/// TC-008]
/// Child-process half of `advertiser_task_reports_startup_failure_without_credentials`.
/// Running in its own process keeps `MCFDS_CONFIG_DIR` out of parallel test threads.
#[tokio::test]
async fn advertiser_task_startup_failure_child() {
    if std::env::var("SEUIL_TEST_BLE_CHILD").as_deref() != Ok("advertiser-startup-failure") {
        return;
    }
    let backend = ScriptedBackend::new().with_query_ok(confirmed_capabilities(31, 7, &[]));
    let keys = BleKeyDerivation::new(SECRET_KEY.to_vec());
    let (_tx, rx) = tokio::sync::mpsc::channel(1);
    let result = advertiser_task(backend.clone(), keys, rx).await;
    assert_eq!(
        result,
        Err(AdvertiserExit::StartupFailed {
            reason: "bluetooth_address_unavailable",
        })
    );
    assert!(
        backend.events().is_empty(),
        "startup failure must not probe BlueZ"
    );
}

/// [SCN-001 | SCN-009 | SCN-011 | SCN-025 | SCN-029 | SCN-033 |
/// spec-ble-advertisement | FR-042 | FR-043 | NFR-011 | UR-013 | BR-009 |
/// BT-001 | BT-004 | BT-005 | BT-009 | TC-001 | TC-004 | TC-008]
/// Production `BlueZAdvertisementBackend` uses the adapter object path and
/// fails closed through real zbus/bluer error paths against a private empty
/// D-Bus bus with no live BlueZ service.
#[test]
fn bluez_backend_adapter_path_and_error_paths_are_hermetic() {
    let bus = PrivateBus::start();
    let isolated_path = PrivateConfigDir::new("bluez-hermetic-path").expect("empty PATH dir");
    let child_envs = [
        ("SEUIL_TEST_BLE_CHILD", OsStr::new("bluez-hermetic")),
        ("DBUS_SYSTEM_BUS_ADDRESS", OsStr::new(bus.address.as_str())),
        ("PATH", isolated_path.path().as_os_str()),
        ("SEUIL_TEST_DISABLE_KNOWN_BLUETOOTHD_PATHS", OsStr::new("1")),
    ];
    run_ble_child("bluez_backend_hermetic_child", &child_envs);
}

/// [SCN-001 | SCN-009 | SCN-011 | SCN-025 | SCN-029 | SCN-033 |
/// spec-ble-advertisement | FR-042 | FR-043 | NFR-011 | UR-013 | BR-009 |
/// BT-001 | BT-004 | BT-005 | BT-009 | TC-001 | TC-004 | TC-008]
/// Child-process half of `bluez_backend_adapter_path_and_error_paths_are_hermetic`.
/// Running in its own process supplies `DBUS_SYSTEM_BUS_ADDRESS` without
/// mutating the parent test process environment.
#[tokio::test]
async fn bluez_backend_hermetic_child() {
    if std::env::var("SEUIL_TEST_BLE_CHILD").as_deref() != Ok("bluez-hermetic") {
        return;
    }
    let bus_address =
        std::env::var("DBUS_SYSTEM_BUS_ADDRESS").expect("child private bus address env");
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);

    let session = bluer::Session::new()
        .await
        .expect("connect bluer to the private test bus");
    let adapter = Arc::new(session.adapter("hci0").expect("adapter name is accepted"));
    let backend = BlueZAdvertisementBackend::new(adapter);
    assert_eq!(backend.adapter_path(), "/org/bluez/hci0");
    let recorder = PrivateBusCallRecorder::start(&bus_address).await;

    let query = backend.query_capabilities().await;
    assert!(
        query.is_err(),
        "an empty private bus cannot supply BlueZ capabilities"
    );

    let legacy = AdvertisementCandidate {
        carrier: AdvertisementCarrier::LegacyBase,
        manufacturer_data: Some(base_payload()),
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
        manufacturer_data: Some(full_payload()),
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
        manufacturer_data: Some(full_payload()),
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
        manufacturer_data: None,
        scan_response_manufacturer_data: Some(full_payload()),
        secondary_channel: None,
    };
    assert!(scan.validate(31).is_ok(), "valid scan-response fields pass");
    let scan_with_channel = AdvertisementCandidate {
        secondary_channel: Some("2M".to_owned()),
        ..scan.clone()
    };
    assert!(matches!(
        scan_with_channel.validate(31),
        Err(CandidateBuildError::Malformed(_))
    ));
    for payload in [
        None,
        Some(Vec::new()),
        Some(vec![0xAA; FULL_PAYLOAD_LEN - 1]),
    ] {
        let malformed = AdvertisementCandidate {
            scan_response_manufacturer_data: payload,
            ..scan.clone()
        };
        assert!(matches!(
            malformed.validate(31),
            Err(CandidateBuildError::Malformed(_))
        ));
    }

    let extended_without_channel = AdvertisementCandidate {
        carrier: AdvertisementCarrier::Extended,
        manufacturer_data: Some(full_payload()),
        scan_response_manufacturer_data: None,
        secondary_channel: None,
    };
    assert!(matches!(
        extended_without_channel.validate(33),
        Err(CandidateBuildError::Malformed(_))
    ));
    let extended_empty_channel = AdvertisementCandidate {
        secondary_channel: Some(String::new()),
        ..extended_without_channel.clone()
    };
    assert!(matches!(
        extended_empty_channel.validate(33),
        Err(CandidateBuildError::Malformed(_))
    ));

    for carrier in [
        AdvertisementCarrier::LegacyBase,
        AdvertisementCarrier::BaseFallback,
    ] {
        let base = AdvertisementCandidate {
            carrier,
            manufacturer_data: Some(base_payload()),
            scan_response_manufacturer_data: None,
            secondary_channel: Some("2M".to_owned()),
        };
        assert!(matches!(
            base.validate(31),
            Err(CandidateBuildError::Malformed(_))
        ));
    }
    let malformed_scan = AdvertisementCandidate {
        scan_response_manufacturer_data: Some(vec![0xAA; 25]),
        ..scan.clone()
    };
    assert!(matches!(
        malformed_scan.validate(31),
        Err(CandidateBuildError::Malformed(_))
    ));
    assert!(
        validate_scan_response_manufacturer_payload(AdvertisementCarrier::ScanResponse, 28)
            .is_err()
    );
    assert!(matches!(
        malformed_scan.validate(31),
        Err(CandidateBuildError::Malformed(_))
    ));
    let scan_error = backend
        .register(&scan)
        .await
        .expect_err("scan response registration needs a BlueZ manager");
    assert!(!scan_error.to_string().is_empty());

    let missing_scan = AdvertisementCandidate {
        carrier: AdvertisementCarrier::ScanResponse,
        manufacturer_data: None,
        scan_response_manufacturer_data: None,
        secondary_channel: None,
    };
    let missing_scan_error = backend
        .register(&missing_scan)
        .await
        .expect_err("missing scan response data fails classification");
    assert!(missing_scan_error.error_name.is_none());

    recorder.wait_for_bluez_call(Duration::from_secs(2)).await;
    let calls = recorder.stop().await;
    let runtime_pid_probe = calls.iter().find(|call| {
        call.destination == "org.freedesktop.DBus"
            && call.path == "/org/freedesktop/DBus"
            && call.member == "GetConnectionUnixProcessID"
            && call.body_contains(b"org.bluez")
    });
    assert!(
        runtime_pid_probe.is_some(),
        "capability query must resolve the org.bluez PID via GetConnectionUnixProcessID on org.freedesktop.DBus: {calls:?}"
    );
    let advertisement_probe = calls.iter().find(|call| {
        call.interface == "org.bluez.LEAdvertisement1"
            || call.body_contains(b"org.bluez.LEAdvertisement1")
    });
    assert!(
        advertisement_probe.is_none(),
        "capability query and registration must not probe org.bluez.LEAdvertisement1: {advertisement_probe:?}"
    );
    let bluez_calls: Vec<&RecordedDbusCall> =
        calls.iter().filter(|call| call.is_bluez_call()).collect();
    assert!(
        !bluez_calls.is_empty(),
        "capability query and registration must contact BlueZ on the adapter path: {calls:?}"
    );
    for call in &bluez_calls {
        assert_eq!(
            call.path, "/org/bluez/hci0",
            "backend must target only the adapter object path: {call:?}"
        );
        let targets_manager = call.interface == "org.bluez.LEAdvertisingManager1"
            || (call.interface == "org.freedesktop.DBus.Properties"
                && call.body_contains(b"org.bluez.LEAdvertisingManager1"));
        assert!(
            targets_manager,
            "backend must touch only org.bluez.LEAdvertisingManager1 on the adapter: {call:?}"
        );
    }

    let text = logs.text().to_ascii_lowercase();
    assert!(
        text.contains("probing bluez advertising capabilities")
            || text.contains("ble advertisement"),
        "backend debug logs must execute under the capture subscriber: {text}"
    );
}

/// [SCN-001 | SCN-053 | SCN-054 | SCN-055 | SCN-056 | SCN-058 | SCN-036 |
/// SCN-061 | SCN-066 | SCN-031 | SCN-033 | spec-ble-advertisement | FR-042 |
/// FR-043 | NFR-011 | UR-013 | BR-009 | TC-001 | TC-009 | TC-011 | BT-001 |
/// BT-010 | BT-012]
/// Exercise `BlueZAdvertisementBackend::query_capabilities` against a private
/// D-Bus manager fixture so `GetAll` presence and optional read outcomes flow
/// through `query_capability_profile`, exact error names reach the fallback
/// warning, and the `advertisement.version_probe` failure record is emitted
/// once with all attempted stages and redacted fields.
#[test]
fn bluez_backend_capability_query_optional_property_wiring_uses_private_manager() {
    let bus = PrivateBus::start();
    let isolated_path = PrivateConfigDir::new("bluez-manager-path").expect("empty PATH dir");
    let child_envs = [
        ("SEUIL_TEST_BLE_CHILD", OsStr::new("bluez-manager-fixture")),
        ("DBUS_SYSTEM_BUS_ADDRESS", OsStr::new(bus.address.as_str())),
        ("PATH", isolated_path.path().as_os_str()),
        ("SEUIL_TEST_DISABLE_KNOWN_BLUETOOTHD_PATHS", OsStr::new("1")),
    ];
    run_ble_child("bluez_backend_capability_query_wiring_child", &child_envs);
}

#[tokio::test]
async fn bluez_backend_capability_query_wiring_child() {
    if std::env::var("SEUIL_TEST_BLE_CHILD").as_deref() != Ok("bluez-manager-fixture") {
        return;
    }
    let bus_address =
        std::env::var("DBUS_SYSTEM_BUS_ADDRESS").expect("child private bus address env");
    let state = Arc::new(Mutex::new(FakeAdvertisingManagerState {
        supported_capabilities: required_map(vec![
            ("MaxAdvLen", Value::from(31u8)),
            ("MaxScnRspLen", Value::from(31u8)),
        ])
        .into(),
        optional_read: Ok(owned(Value::from(vec!["2M".to_string()]))),
        initial_get_all: Ok(HashMap::new()),
        diagnostic_get_all: Ok(get_all_map(&["OtherProperty"])),
        get_all_calls: 0,
    }));
    let _service = serve_fake_advertising_manager(&bus_address, state.clone()).await;
    let session = bluer::Session::new()
        .await
        .expect("connect bluer to the private test bus");
    let adapter = Arc::new(session.adapter("hci0").expect("adapter name is accepted"));
    let backend = BlueZAdvertisementBackend::new(adapter);
    let recorder = PrivateBusCallRecorder::start(&bus_address).await;
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);

    // Successful optional read keeps its value when GetAll omits the key, and
    // the version probe emits exactly one redacted unavailable record after
    // attempting every candidate stage.
    {
        logs.clear();
        let profile = query_capability_profile(&backend).await;
        assert!(profile.query_succeeded);
        assert_eq!(
            profile.capabilities.supported_secondary_channels,
            vec!["2M".to_string()]
        );
        assert!(!profile.capabilities.optional_property_missing);
        assert_eq!(profile.capabilities.optional_property_error_name, None);
        assert_eq!(
            profile.capabilities.optional_property_get_all_key_present,
            Some(false)
        );
        assert_eq!(profile.capabilities.max_adv_len, 31);
        assert_eq!(profile.capabilities.max_scn_rsp_len, 31);

        let text = logs.text();
        let probe_lines: Vec<_> = text
            .lines()
            .filter(|line| line.contains("advertisement.version_probe"))
            .collect();
        assert_eq!(
            probe_lines.len(),
            1,
            "expected one advertisement.version_probe record: {text}"
        );
        let probe_line = probe_lines[0];
        assert!(
            probe_line.contains("WARN"),
            "version probe failure record must be a warning: {probe_line}"
        );
        assert!(
            probe_line.contains("parse_outcome=unavailable")
                || probe_line.contains("parse_outcome=\"unavailable\""),
            "expected unavailable parse outcome: {probe_line}"
        );
        assert!(
            probe_line.contains("reason=") && !probe_line.contains("reason=none"),
            "expected redacted reason token: {probe_line}"
        );
        for stage in ["proc_exe", "proc_cmdline", "path"] {
            assert!(
                probe_line.contains(stage),
                "version_probe record missing attempted stage {stage}: {probe_line}"
            );
        }
        assert!(
            !probe_line.contains("known_path"),
            "known-path probing must be disabled in this hermetic child: {probe_line}"
        );
        assert!(
            !probe_line.contains("/usr/"),
            "version_probe record must not include candidate paths: {probe_line}"
        );
        if let Ok(path_value) = std::env::var("PATH") {
            assert!(
                !path_value.is_empty() && !probe_line.contains(&path_value),
                "version_probe record must not include the PATH fixture: {probe_line}"
            );
        }
        assert_logs_do_not_leak(&text, SECRET_KEY, "version probe key");
        assert_logs_do_not_leak(&text, BASE_SECRET_PAYLOAD, "version probe base payload");
        assert_logs_do_not_leak(&text, FULL_SECRET_PAYLOAD, "version probe full payload");

        let optional_lines: Vec<_> = text
            .lines()
            .filter(|line| line.contains("advertisement.optional_property"))
            .collect();
        assert_eq!(
            optional_lines.len(),
            1,
            "expected one optional-property record: {text}"
        );
        assert!(optional_lines[0].contains("SupportedSecondaryChannels"));
        assert!(
            optional_lines[0].contains("get_all_key_present=Some(false)")
                || optional_lines[0].contains("get_all_key_present=false"),
            "successful optional record must report GetAll key absence: {}",
            optional_lines[0]
        );
    }

    // Missing-key InvalidArgs succeeds with an empty list and notice fields.
    {
        {
            let mut manager = state.lock().unwrap();
            manager.optional_read = Err(zbus::fdo::Error::InvalidArgs(
                "scripted InvalidArgs text".to_string(),
            ));
            manager.initial_get_all = Ok(HashMap::new());
            manager.diagnostic_get_all = Ok(get_all_map(&["OtherProperty"]));
            manager.get_all_calls = 0;
        }
        logs.clear();
        let profile = query_capability_profile(&backend).await;
        assert!(profile.query_succeeded);
        assert!(profile.capabilities.supported_secondary_channels.is_empty());
        assert!(profile.capabilities.optional_property_missing);
        assert_eq!(
            profile.capabilities.optional_property_error_name.as_deref(),
            Some(DBUS_INVALID_ARGS)
        );
        assert_eq!(
            profile.capabilities.optional_property_get_all_key_present,
            Some(false)
        );
        let text = logs.text();
        let optional_line = text
            .lines()
            .find(|line| line.contains("advertisement.optional_property"))
            .unwrap_or_else(|| panic!("missing optional property record: {text}"));
        assert!(optional_line.contains("SupportedSecondaryChannels"));
        assert!(optional_line.contains(DBUS_INVALID_ARGS));
        assert!(
            optional_line.contains("get_all_key_present=Some(false)")
                || optional_line.contains("get_all_key_present=false"),
            "notice must report GetAll key absence: {optional_line}"
        );
        assert!(
            !text.contains("scripted InvalidArgs text"),
            "D-Bus error message text must not be parsed or echoed: {text}"
        );
    }

    // Present-key, other read error, and named GetAll failure classes preserve
    // their exact error names into the conservative profile and base fallback.
    let error_cases: Vec<ScriptedErrorCase<'_>> = vec![
        (
            DBUS_INVALID_ARGS,
            Err(zbus::fdo::Error::InvalidArgs(
                "present-key InvalidArgs".to_string(),
            )),
            Ok(get_all_map(&[SUPPORTED_SECONDARY_CHANNELS_KEY])),
        ),
        (
            DBUS_UNKNOWN_PROPERTY,
            Err(zbus::fdo::Error::UnknownProperty(
                "present-key UnknownProperty".to_string(),
            )),
            Ok(get_all_map(&[SUPPORTED_SECONDARY_CHANNELS_KEY])),
        ),
        (
            DBUS_FAILED,
            Err(zbus::fdo::Error::Failed("other read error".to_string())),
            Ok(get_all_map(&["OtherProperty"])),
        ),
        (
            DBUS_FAILED,
            Ok(owned(Value::from(vec!["2M".to_string()]))),
            Err(zbus::fdo::Error::Failed("named GetAll failure".to_string())),
        ),
    ];
    for (expected_error, optional_read, diagnostic_get_all) in error_cases {
        {
            let mut manager = state.lock().unwrap();
            manager.optional_read = optional_read;
            manager.initial_get_all = Ok(HashMap::new());
            manager.diagnostic_get_all = diagnostic_get_all;
            manager.get_all_calls = 0;
        }
        logs.clear();
        let profile = query_capability_profile(&backend).await;
        assert!(
            !profile.query_succeeded,
            "error {expected_error} must fail the query"
        );
        assert_eq!(
            profile,
            CapabilityProfile::conservative(),
            "{expected_error}"
        );

        let register_backend = ScriptedBackend::new().with_register_repeat(accepted());
        let base = base_payload();
        let selected = register_candidates(
            &register_backend,
            &profile,
            base.clone(),
            Some(full_payload()),
        )
        .await
        .unwrap_or_else(|error| panic!("{expected_error} must fall back: {error:?}"));
        assert_eq!(
            selected,
            AdvertisementCarrier::BaseFallback,
            "{expected_error}"
        );
        let candidates = register_backend.candidates();
        assert_eq!(candidates.len(), 1, "{expected_error}");
        assert_eq!(primary_payload(&candidates[0]), base, "{expected_error}");
        assert_eq!(
            primary_payload(&candidates[0]).len(),
            BASE_PAYLOAD_LEN,
            "{expected_error}"
        );

        let text = logs.text();
        assert!(
            text.contains(expected_error),
            "failure record must preserve exact error name {expected_error}: {text}"
        );
        let lower = text.to_ascii_lowercase();
        assert!(
            lower.contains(AdvertisementCarrier::BaseFallback.as_str()),
            "fallback warning must name base_fallback for {expected_error}: {text}"
        );
        assert!(
            lower.contains(FallbackReason::CapabilityQueryFailed.as_str()),
            "fallback warning must name capability_query_failed for {expected_error}: {text}"
        );
        assert!(
            !text.contains("present-key")
                && !text.contains("other read error")
                && !text.contains("named GetAll failure"),
            "D-Bus message text must not be echoed: {text}"
        );
    }

    let calls = recorder.stop().await;
    let get_all_call = calls.iter().find(|call| {
        call.destination == "org.bluez"
            && call.path == "/org/bluez/hci0"
            && call.member == "GetAll"
            && call.body_contains(LE_ADVERTISING_MANAGER_INTERFACE.as_bytes())
    });
    let get_all_call = get_all_call.unwrap_or_else(|| {
        panic!(
            "query must call org.freedesktop.DBus.Properties.GetAll with interface {LE_ADVERTISING_MANAGER_INTERFACE}: {calls:?}"
        )
    });
    assert_eq!(
        get_all_call.interface, "org.freedesktop.DBus.Properties",
        "GetAll call must use the Properties interface: {calls:?}"
    );
    let optional_get_call = calls.iter().find(|call| {
        call.destination == "org.bluez"
            && call.path == "/org/bluez/hci0"
            && call.member == "Get"
            && call.body_contains(SUPPORTED_SECONDARY_CHANNELS_KEY.as_bytes())
    });
    assert!(
        optional_get_call.is_some(),
        "query must read SupportedSecondaryChannels via Properties.Get: {calls:?}"
    );
}

/// [SCN-039 | SCN-059 | SCN-060 | SCN-062 | SCN-064 | SCN-066 | SCN-031 |
/// spec-ble-advertisement | FR-042 | FR-043 | NFR-011 | UR-013 | BR-009 |
/// TC-009 | TC-011 | BT-010 | BT-011 | BT-012]
/// The version-probe success info record names the parsed candidate stage,
/// numeric version, and PID lookup outcome for both resolved and failed PID
/// lookups while omitting candidate paths, credentials, and payload bytes.
#[test]
fn version_probe_success_log_records_stage_version_pid_lookup_and_redacts_paths() {
    use ble::advertisement::log_bluetoothd_version_probe_for_test;

    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);

    let resolved_probe = BluetoothdVersionProbe {
        version: Some("5.100".to_string()),
        candidate_path: Some(PathBuf::from("/opt/private/bluetoothd")),
        candidate_stage: Some(BluetoothdCandidateStage::Path),
        attempted_stages: vec![
            BluetoothdCandidateStage::ProcExe,
            BluetoothdCandidateStage::Path,
        ],
        version_unavailable_reason: None,
    };
    log_bluetoothd_version_probe_for_test(Some(4242), &resolved_probe);
    let text = logs.text();
    let probe_lines: Vec<_> = text
        .lines()
        .filter(|line| line.contains("advertisement.version_probe"))
        .collect();
    assert_eq!(probe_lines.len(), 1, "expected one success record: {text}");
    let line = probe_lines[0];
    assert!(
        line.contains("INFO"),
        "version probe success record must be informational: {line}"
    );
    assert!(
        line.contains("candidate_stage=path") || line.contains("candidate_stage=\"path\""),
        "success record must name the parsed candidate stage: {line}"
    );
    assert!(
        line.contains("bluetoothd_version=5.100"),
        "success record must report the parsed numeric version: {line}"
    );
    assert!(
        line.contains("pid_lookup=\"resolved\"") || line.contains("pid_lookup=resolved"),
        "success record must report the resolved PID lookup outcome: {line}"
    );
    assert!(
        line.contains("bluetoothd_pid=Some(4242)"),
        "success record must report the resolved PID: {line}"
    );
    assert!(
        line.contains("parse_outcome=\"parsed\"") || line.contains("parse_outcome=parsed"),
        "success record must report the parsed outcome: {line}"
    );
    assert!(
        !line.contains("/opt/private") && !line.contains("bluetoothd/"),
        "success record must not include the candidate path: {line}"
    );
    assert_logs_do_not_leak(&text, SECRET_KEY, "version probe success key");
    assert_logs_do_not_leak(
        &text,
        BASE_SECRET_PAYLOAD,
        "version probe success base payload",
    );
    assert_logs_do_not_leak(
        &text,
        FULL_SECRET_PAYLOAD,
        "version probe success full payload",
    );

    logs.clear();
    let failed_pid_probe = BluetoothdVersionProbe {
        version: Some("5.83".to_string()),
        candidate_path: Some(PathBuf::from("/fixture/known/bluetoothd")),
        candidate_stage: Some(BluetoothdCandidateStage::KnownPath),
        attempted_stages: vec![BluetoothdCandidateStage::KnownPath],
        version_unavailable_reason: None,
    };
    log_bluetoothd_version_probe_for_test(None, &failed_pid_probe);
    let text = logs.text();
    let probe_lines: Vec<_> = text
        .lines()
        .filter(|line| line.contains("advertisement.version_probe"))
        .collect();
    assert_eq!(
        probe_lines.len(),
        1,
        "expected one PID-failure success record: {text}"
    );
    let line = probe_lines[0];
    assert!(line.contains("INFO"), "{line}");
    assert!(
        line.contains("candidate_stage=known_path")
            || line.contains("candidate_stage=\"known_path\""),
        "{line}"
    );
    assert!(line.contains("bluetoothd_version=5.83"), "{line}");
    assert!(
        line.contains("pid_lookup=\"failed\"") || line.contains("pid_lookup=failed"),
        "success record must report the failed PID lookup outcome: {line}"
    );
    assert!(
        line.contains("bluetoothd_pid=None"),
        "success record must report the failed PID lookup result: {line}"
    );
    assert!(
        line.contains("parse_outcome=\"parsed\"") || line.contains("parse_outcome=parsed"),
        "{line}"
    );
    assert!(
        !line.contains("/fixture") && !line.contains("bluetoothd/"),
        "success record must not include the candidate path: {line}"
    );
    assert_logs_do_not_leak(&text, SECRET_KEY, "PID-failure probe key");
    assert_logs_do_not_leak(&text, BASE_SECRET_PAYLOAD, "PID-failure probe base payload");
    assert_logs_do_not_leak(&text, FULL_SECRET_PAYLOAD, "PID-failure probe full payload");
}

/// [SCN-036 | SCN-037 | SCN-052 | SCN-031 | spec-ble-advertisement | FR-042 |
/// FR-043 | UR-013 | BR-009 | TC-001 | BT-001 | BT-005 | BT-010]
/// A missing or `UnknownProperty` `SupportedSecondaryChannels` maps to an
/// empty list with a redacted `advertisement.optional_property` warning while
/// the capability query succeeds and scan response is evaluated independently.
#[tokio::test]
async fn optional_property_missing_logs_redacted_notice_and_scan_response_still_confirms() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let lacking_key = get_all_map(&["OtherProperty"]);
    let parsed = parse_supported_secondary_channels(
        None,
        Some(DBUS_UNKNOWN_PROPERTY),
        Some(&lacking_key),
        None,
    )
    .expect("UnknownProperty with GetAll lacking the key succeeds");
    assert!(parsed.optional_property_missing);
    assert_eq!(
        parsed.optional_property_error_name.as_deref(),
        Some(DBUS_UNKNOWN_PROPERTY)
    );
    assert_eq!(parsed.get_all_key_present, Some(false));
    let capabilities = SupportedCapabilities {
        max_adv_len: 31,
        max_scn_rsp_len: 31,
        supported_secondary_channels: parsed.channels.clone(),
        optional_property_missing: parsed.optional_property_missing,
        optional_property_error_name: parsed.optional_property_error_name.clone(),
        optional_property_get_all_key_present: parsed.get_all_key_present,
        runtime_evidence: runtime_evidence(Some("5.88"), true),
    };
    let backend = ScriptedBackend::new().with_query_ok(capabilities);
    let profile = query_capability_profile(&backend).await;

    assert!(profile.query_succeeded);
    assert!(profile.capabilities.optional_property_missing);
    assert_eq!(
        profile.capabilities.optional_property_error_name.as_deref(),
        Some(DBUS_UNKNOWN_PROPERTY)
    );
    assert_eq!(
        profile.capabilities.optional_property_get_all_key_present,
        Some(false)
    );
    assert!(profile.capabilities.supported_secondary_channels.is_empty());
    assert!(!profile.secondary_channel_confirmed);
    assert!(!profile.extended_advertising_available);
    assert!(profile.scan_response_manufacturer_data_confirmed);
    assert!(profile.scan_response_available);
    assert_eq!(
        backend.events(),
        vec!["query"],
        "capability query must target only the manager query before registration"
    );

    let text = logs.text();
    let optional_line = text
        .lines()
        .find(|line| line.contains("advertisement.optional_property"))
        .unwrap_or_else(|| panic!("missing optional property log record: {text}"));
    assert!(
        optional_line.contains("SupportedSecondaryChannels"),
        "optional-property record must name SupportedSecondaryChannels: {optional_line}"
    );
    assert!(
        optional_line.contains(DBUS_UNKNOWN_PROPERTY),
        "optional-property record must name the D-Bus error name: {optional_line}"
    );
    assert!(
        optional_line.contains("get_all_key_present=Some(false)")
            || optional_line.contains("get_all_key_present=false"),
        "optional-property record must report GetAll key absence: {optional_line}"
    );
    assert!(
        !optional_line.contains(SCAN_RESPONSE_MANUFACTURER_DATA_PROPERTY),
        "optional-property record must not claim the scan response property: {optional_line}"
    );
    assert_logs_do_not_leak(&text, SECRET_KEY, "optional property log key");
    assert_logs_do_not_leak(
        &text,
        BASE_SECRET_PAYLOAD,
        "optional property log base payload",
    );
    assert_logs_do_not_leak(
        &text,
        FULL_SECRET_PAYLOAD,
        "optional property log full payload",
    );

    let register_backend = ScriptedBackend::new().with_register_repeat(accepted());
    let selected = register_candidates(
        &register_backend,
        &profile,
        base_payload(),
        Some(full_payload()),
    )
    .await
    .expect("scan response remains available independently");
    assert_eq!(selected, AdvertisementCarrier::ScanResponse);
    let candidates = register_backend.candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::ScanResponse);
    assert_eq!(candidates[0].secondary_channel, None);
    assert_eq!(
        candidates[0].scan_response_manufacturer_data,
        Some(full_payload())
    );
    assert!(candidates[0].manufacturer_data.is_none());
}

/// [SCN-031 | SCN-053 | SCN-054 | spec-ble-advertisement | FR-042 | FR-043 |
/// UR-013 | BR-009 | TC-009 | BT-010]
/// A successful optional-property read emits the info record with the
/// `GetAll` key-presence result for both omitted and present keys, without
/// credential or payload leakage.
#[tokio::test]
async fn optional_property_success_logs_get_all_key_presence_for_omitted_and_present_keys() {
    let read_value = owned(Value::from(vec!["2M".to_string()]));
    for (label, get_all, expected_key_present) in [
        ("omitted", get_all_map(&["OtherProperty"]), false),
        (
            "present",
            get_all_map(&[SUPPORTED_SECONDARY_CHANNELS_KEY]),
            true,
        ),
    ] {
        let logs = CapturedLogs::new();
        let _guard = capture_guard(&logs);
        let parsed =
            parse_supported_secondary_channels(Some(&read_value), None, Some(&get_all), None)
                .expect("successful optional property read");
        assert_eq!(
            parsed.get_all_key_present,
            Some(expected_key_present),
            "{label}"
        );
        let capabilities = SupportedCapabilities {
            max_adv_len: 60,
            max_scn_rsp_len: 30,
            supported_secondary_channels: parsed.channels.clone(),
            optional_property_missing: parsed.optional_property_missing,
            optional_property_error_name: parsed.optional_property_error_name.clone(),
            optional_property_get_all_key_present: parsed.get_all_key_present,
            runtime_evidence: runtime_evidence(Some("5.83"), true),
        };
        let backend = ScriptedBackend::new().with_query_ok(capabilities);
        let profile = query_capability_profile(&backend).await;
        assert!(profile.query_succeeded, "{label}");
        assert!(profile.extended_advertising_available, "{label}");

        let text = logs.text();
        let optional_lines: Vec<_> = text
            .lines()
            .filter(|line| line.contains("advertisement.optional_property"))
            .collect();
        assert_eq!(
            optional_lines.len(),
            1,
            "{label} must emit one optional-property info record: {text}"
        );
        let line = optional_lines[0];
        assert!(
            line.contains("SupportedSecondaryChannels"),
            "{label} record must name the property: {line}"
        );
        assert!(
            line.contains("error_name=none") || line.contains("error_name=\"none\""),
            "{label} successful read must not report an error name: {line}"
        );
        assert!(
            line.contains(&format!("get_all_key_present=Some({expected_key_present})"))
                || line.contains(&format!("get_all_key_present={expected_key_present}")),
            "{label} record must report GetAll key presence: {line}"
        );
        assert!(
            line.contains("channel_count=1"),
            "{label} record must report the channel count: {line}"
        );
        assert_logs_do_not_leak(&text, SECRET_KEY, "optional success key");
        assert_logs_do_not_leak(&text, BASE_SECRET_PAYLOAD, "optional success base");
        assert_logs_do_not_leak(&text, FULL_SECRET_PAYLOAD, "optional success full");
    }
}

/// [SCN-038 | SCN-046 | SCN-030 | SCN-031 | spec-ble-advertisement | FR-042 |
/// FR-043 | UR-013 | BR-009 | NFR-011 | TC-001 | BT-001 | BT-009 | BT-010]
/// Required `SupportedCapabilities` validation failures use the conservative
/// profile, treat both carriers as unavailable, and select the valid 22-byte
/// base fallback with a redacted warning.
#[tokio::test]
async fn required_capability_failure_selects_base_fallback_with_warning() {
    for error_name in ["invalid_MaxAdvLen", "invalid_MaxScnRspLen"] {
        let logs = CapturedLogs::new();
        let _guard = capture_guard(&logs);
        let backend = ScriptedBackend::new().with_query_err(error_name);
        let profile = query_capability_profile(&backend).await;
        assert_eq!(profile, CapabilityProfile::conservative(), "{error_name}");
        assert!(!profile.query_succeeded, "{error_name}");
        assert!(!profile.extended_advertising_available, "{error_name}");
        assert!(!profile.scan_response_available, "{error_name}");

        let register_backend = ScriptedBackend::new().with_register_repeat(accepted());
        let base = base_payload();
        let selected = register_candidates(
            &register_backend,
            &profile,
            base.clone(),
            Some(full_payload()),
        )
        .await
        .expect("capability failure falls back to base payload");
        assert_eq!(selected, AdvertisementCarrier::BaseFallback, "{error_name}");
        let candidates = register_backend.candidates();
        assert_eq!(candidates.len(), 1, "{error_name}");
        assert_eq!(candidates[0].carrier, AdvertisementCarrier::BaseFallback);
        assert_eq!(primary_payload(&candidates[0]), base);
        assert_eq!(primary_payload(&candidates[0]).len(), BASE_PAYLOAD_LEN);
        assert_eq!(
            legacy_advertising_total_len(primary_payload(&candidates[0]).len()),
            29
        );
        assert!(candidates[0].scan_response_manufacturer_data.is_none());
        assert!(candidates[0].secondary_channel.is_none());

        let text = logs.text();
        let lower = text.to_ascii_lowercase();
        assert!(
            lower.contains(FallbackReason::CapabilityQueryFailed.as_str()),
            "fallback warning must name capability_query_failed: {text}"
        );
        assert!(
            lower.contains(AdvertisementCarrier::BaseFallback.as_str()),
            "fallback warning must name the carrier: {text}"
        );
        assert!(text.contains("22") && text.contains("31"));
        assert_logs_do_not_leak(&text, SECRET_KEY, "capability failure key");
        assert_logs_do_not_leak(&text, BASE_SECRET_PAYLOAD, "capability failure base");
        assert_logs_do_not_leak(&text, FULL_SECRET_PAYLOAD, "capability failure full");
    }
}

/// [SCN-039 | SCN-036 | SCN-051 | SCN-031 | spec-ble-advertisement | FR-042 |
/// FR-043 | UR-013 | BR-009 | TC-001 | TC-010 | BT-001 | BT-011]
/// `advertisement.capability` success records emit runtime evidence and the
/// parsed confirmation inputs; failure records emit only runtime evidence with
/// conservative parsed defaults and never parsed confirmation inputs.
#[tokio::test]
async fn capability_logs_emit_runtime_evidence_and_conservative_failure_defaults() {
    {
        let logs = CapturedLogs::new();
        let _guard = capture_guard(&logs);
        let capabilities = SupportedCapabilities {
            max_adv_len: 33,
            max_scn_rsp_len: 30,
            supported_secondary_channels: vec!["2M".to_string()],
            optional_property_missing: false,
            optional_property_error_name: None,
            optional_property_get_all_key_present: None,
            runtime_evidence: RuntimeBlueZEvidence {
                bluetoothd_pid: Some(4242),
                bluetoothd_version: Some("5.88".to_string()),
                bluetoothd_candidate: None,
                version_unavailable_reason: None,
                experimental_mode: true,
                installed_xml_files_present: false,
            },
        };
        let backend = ScriptedBackend::new().with_query_ok(capabilities);
        let profile = query_capability_profile(&backend).await;
        assert!(profile.query_succeeded);
        assert_eq!(backend.events(), vec!["query"]);

        let text = logs.text();
        assert!(
            text.contains("advertisement.capability"),
            "missing success record: {text}"
        );
        assert!(
            text.contains("query_succeeded=true"),
            "missing success flag: {text}"
        );
        assert!(text.contains("4242"), "missing runtime pid: {text}");
        assert!(text.contains("5.88"), "missing runtime version: {text}");
        assert!(
            text.contains("experimental_mode=true"),
            "missing experimental mode: {text}"
        );
        assert!(
            text.contains("installed_xml_files_present=false"),
            "missing inconclusive XML evidence: {text}"
        );
        assert!(
            text.contains("max_scn_rsp_len_sufficient=true"),
            "missing parsed MaxScnRspLen >= 30 confirmation input: {text}"
        );
        assert!(
            text.contains("supported_secondary_channels_present=true"),
            "missing parsed non-empty SupportedSecondaryChannels input: {text}"
        );
        assert!(
            text.contains("secondary_channel_confirmed=true")
                && text.contains("scan_response_manufacturer_data_confirmed=true"),
            "missing predicate results in success record: {text}"
        );
        assert_logs_do_not_leak(&text, SECRET_KEY, "capability success key");
    }

    {
        let logs = CapturedLogs::new();
        let _guard = capture_guard(&logs);
        let error = CapabilityQueryError {
            error_name: "invalid_MaxAdvLen".to_string(),
            runtime_evidence: Some(RuntimeBlueZEvidence {
                bluetoothd_pid: Some(777),
                bluetoothd_version: Some("5.88".to_string()),
                bluetoothd_candidate: None,
                version_unavailable_reason: None,
                experimental_mode: true,
                installed_xml_files_present: true,
            }),
        };
        let backend = ScriptedBackend::new().with_query_error(error);
        let profile = query_capability_profile(&backend).await;
        assert_eq!(profile, CapabilityProfile::conservative());

        let text = logs.text();
        assert!(
            text.contains("advertisement.capability"),
            "missing failure record: {text}"
        );
        assert!(
            text.contains("query_succeeded=false"),
            "missing failure flag: {text}"
        );
        assert!(
            text.contains("invalid_MaxAdvLen"),
            "missing error name: {text}"
        );
        assert!(
            text.contains("runtime_evidence_collected=true")
                && (text.contains("runtime_evidence_status=\"collected\"")
                    || text.contains("runtime_evidence_status=collected")),
            "missing collected marker: {text}"
        );
        assert!(text.contains("777"), "missing failure runtime pid: {text}");
        assert!(
            text.contains("5.88"),
            "missing failure runtime version: {text}"
        );
        assert!(
            text.contains("experimental_mode=true"),
            "missing failure mode: {text}"
        );
        assert!(
            text.contains("installed_xml_files_present=true"),
            "missing failure XML evidence: {text}"
        );
        assert!(
            text.contains("max_scn_rsp_len=None"),
            "failure must use conservative parsed capability default: {text}"
        );
        assert!(
            text.contains("supported_secondary_channels=0"),
            "failure must use conservative parsed channel count: {text}"
        );
        assert!(
            !text.contains("max_scn_rsp_len_sufficient")
                && !text.contains("supported_secondary_channels_present"),
            "failure record must not emit parsed confirmation inputs: {text}"
        );
        assert_logs_do_not_leak(&text, FULL_SECRET_PAYLOAD, "capability failure full");
    }

    {
        let logs = CapturedLogs::new();
        let _guard = capture_guard(&logs);
        let backend = ScriptedBackend::new().with_query_err("invalid_MaxScnRspLen");
        let profile = query_capability_profile(&backend).await;
        assert_eq!(profile, CapabilityProfile::conservative());

        let text = logs.text();
        assert!(
            text.contains("advertisement.capability"),
            "missing failure record: {text}"
        );
        assert!(
            text.contains("runtime_evidence_collected=false")
                && (text.contains("runtime_evidence_status=\"not_collected\"")
                    || text.contains("runtime_evidence_status=not_collected")),
            "missing not-collected marker: {text}"
        );
        assert!(
            text.contains("bluetoothd_pid=None"),
            "missing conservative pid: {text}"
        );
        assert!(
            text.contains("bluetoothd_version=None"),
            "missing conservative version: {text}"
        );
        assert!(
            text.contains("experimental_mode=false"),
            "missing conservative mode: {text}"
        );
        assert!(
            text.contains("installed_xml_files_present=false"),
            "missing conservative XML presence: {text}"
        );
        assert!(
            text.contains("max_scn_rsp_len=None")
                && text.contains("supported_secondary_channels=0"),
            "missing conservative parsed capability defaults: {text}"
        );
        assert!(
            !text.contains("max_scn_rsp_len_sufficient")
                && !text.contains("supported_secondary_channels_present"),
            "failure record must not emit parsed confirmation inputs: {text}"
        );
    }
}

/// [SCN-037 | SCN-052 | SCN-009 | SCN-010 | SCN-011 |
/// spec-ble-advertisement | FR-042 | FR-043 | UR-013 | BR-009 | TC-004 |
/// BT-004 | BT-005]
/// After a successful query, an absent carrier-specific optional confirmation
/// input leaves only that carrier unconfirmed while the other carrier remains
/// confirmed and selected in FR-043 order.
#[tokio::test]
async fn carrier_scoped_missing_input_confirms_only_affected_carrier() {
    // SupportedSecondaryChannels absent: extended unconfirmed, scan response confirmed.
    let scan_only_capabilities = SupportedCapabilities {
        max_adv_len: 60,
        max_scn_rsp_len: 30,
        supported_secondary_channels: Vec::new(),
        optional_property_missing: true,
        optional_property_error_name: None,
        optional_property_get_all_key_present: None,
        runtime_evidence: runtime_evidence(Some("5.88"), true),
    };
    let scan_only = CapabilityProfile::from_capabilities(scan_only_capabilities);
    assert!(!scan_only.secondary_channel_confirmed);
    assert!(!scan_only.extended_advertising_available);
    assert!(scan_only.scan_response_manufacturer_data_confirmed);
    assert!(scan_only.scan_response_available);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let selected = register_candidates(&backend, &scan_only, base_payload(), Some(full_payload()))
        .await
        .expect("scan response remains confirmed");
    assert_eq!(selected, AdvertisementCarrier::ScanResponse);

    // MaxScnRspLen below 30: scan response unconfirmed, extended confirmed.
    let extended_only = CapabilityProfile::from_capabilities(capabilities_with_runtime(
        60,
        7,
        &["2M"],
        Some("5.88"),
        true,
    ));
    assert!(extended_only.secondary_channel_confirmed);
    assert!(extended_only.extended_advertising_available);
    assert!(!extended_only.scan_response_manufacturer_data_confirmed);
    assert!(!extended_only.scan_response_available);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let selected = register_candidates(
        &backend,
        &extended_only,
        base_payload(),
        Some(full_payload()),
    )
    .await
    .expect("extended advertising remains confirmed");
    assert_eq!(selected, AdvertisementCarrier::Extended);

    // Explicit empty array clears the missing notice but still leaves only
    // extended unconfirmed; scan response stays confirmed.
    let explicit_empty = CapabilityProfile::from_capabilities(SupportedCapabilities {
        max_adv_len: 60,
        max_scn_rsp_len: 30,
        supported_secondary_channels: Vec::new(),
        optional_property_missing: false,
        optional_property_error_name: None,
        optional_property_get_all_key_present: None,
        runtime_evidence: runtime_evidence(Some("5.88"), true),
    });
    assert!(!explicit_empty.extended_advertising_available);
    assert!(explicit_empty.scan_response_available);
}

/// [SCN-042 | SCN-043 | SCN-052 | SCN-012 | SCN-014 | SCN-033 |
/// spec-ble-advertisement | FR-042 | FR-043 | UR-013 | BR-009 | TC-004 |
/// BT-004 | BT-005 | BT-009]
/// Extended advertising accepts exactly the 33-byte packet at `MaxAdvLen=33`,
/// rejects it at 32 and advances to scan response, and selects the 22-byte
/// base fallback only when no confirmed carrier can carry the full payload.
#[tokio::test]
async fn extended_max_adv_len_boundaries_advance_in_carrier_order() {
    let exact_33 = CapabilityProfile::from_capabilities(confirmed_capabilities(33, 7, &["2M"]));
    assert!(exact_33.extended_advertising_available);
    assert!(!exact_33.scan_response_available);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let selected = register_candidates(&backend, &exact_33, base_payload(), Some(full_payload()))
        .await
        .expect("exact 33-byte extended packet fits");
    assert_eq!(selected, AdvertisementCarrier::Extended);
    let candidate = &backend.candidates()[0];
    assert_eq!(candidate.carrier, AdvertisementCarrier::Extended);
    assert_eq!(primary_payload(candidate), full_payload());
    assert_eq!(candidate.secondary_channel.as_deref(), Some("2M"));

    let too_small_with_scan =
        CapabilityProfile::from_capabilities(confirmed_capabilities(32, 30, &["2M"]));
    assert!(!too_small_with_scan.extended_advertising_available);
    assert!(too_small_with_scan.scan_response_available);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let selected = register_candidates(
        &backend,
        &too_small_with_scan,
        base_payload(),
        Some(full_payload()),
    )
    .await
    .expect("MaxAdvLen 32 advances to scan response");
    assert_eq!(selected, AdvertisementCarrier::ScanResponse);
    assert_eq!(backend.candidates().len(), 1);
    assert_eq!(
        backend.candidates()[0].carrier,
        AdvertisementCarrier::ScanResponse
    );

    let too_small_without_scan =
        CapabilityProfile::from_capabilities(confirmed_capabilities(32, 7, &["2M"]));
    assert!(!too_small_without_scan.extended_advertising_available);
    assert!(!too_small_without_scan.scan_response_available);
    assert!(too_small_without_scan.secondary_channel_confirmed);
    assert!(too_small_without_scan.experimental_mode_enabled);
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let base = base_payload();
    let selected = register_candidates(
        &backend,
        &too_small_without_scan,
        base.clone(),
        Some(full_payload()),
    )
    .await
    .expect("MaxAdvLen 32 with unsupported scan response falls back to base");
    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::BaseFallback);
    assert_eq!(primary_payload(&candidates[0]), base);
    assert_eq!(primary_payload(&candidates[0]).len(), BASE_PAYLOAD_LEN);
    assert_eq!(
        legacy_advertising_total_len(primary_payload(&candidates[0]).len()),
        29
    );
    assert!(!candidates[0].has_experimental_properties());
    let lower = logs.text().to_ascii_lowercase();
    assert!(lower.contains(FallbackReason::ScanResponseUnsupported.as_str()));
    assert!(lower.contains(AdvertisementCarrier::BaseFallback.as_str()));
}

/// [SCN-041 | SCN-044 | SCN-027 | SCN-030 |
/// spec-ble-advertisement | FR-043 | UR-013 | BR-009 | NFR-011 | TC-004 |
/// BT-005 | BT-009]
/// Experimental mode off treats both experimental carriers as unavailable and
/// registers the 22-byte base payload with a fallback warning.
#[tokio::test]
async fn experimental_mode_off_selects_base_fallback() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let profile = CapabilityProfile::from_capabilities(capabilities_with_runtime(
        60,
        30,
        &["2M"],
        Some("5.88"),
        false,
    ));
    assert!(!profile.experimental_mode_enabled);
    assert!(!profile.secondary_channel_confirmed);
    assert!(!profile.scan_response_manufacturer_data_confirmed);
    assert!(!profile.extended_advertising_available);
    assert!(!profile.scan_response_available);

    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let base = base_payload();
    let selected = register_candidates(&backend, &profile, base.clone(), Some(full_payload()))
        .await
        .expect("experimental mode off falls back to base");
    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1, "no experimental carrier is attempted");
    assert_eq!(candidates[0].carrier, AdvertisementCarrier::BaseFallback);
    assert!(!candidates[0].has_experimental_properties());
    assert_eq!(primary_payload(&candidates[0]), base);
    assert_eq!(primary_payload(&candidates[0]).len(), BASE_PAYLOAD_LEN);
    assert!(candidates[0].validate(31).is_ok());

    let lower = logs.text().to_ascii_lowercase();
    assert!(lower.contains(AdvertisementCarrier::BaseFallback.as_str()));
    assert!(lower.contains(FallbackReason::ScanResponseSupportUnconfirmed.as_str()));
    assert!(lower.contains("22") && lower.contains("31"));
}

/// [SCN-033 | SCN-045 | SCN-041 | SCN-027 |
/// spec-ble-advertisement | FR-042 | FR-043 | UR-013 | BR-009 | NFR-011 |
/// TC-004 | TC-008 | BT-005 | BT-009]
/// When `MaxScnRspLen >= 30` but runtime support is unconfirmed (version
/// below 5.83, absent version, experimental mode off, or runtime evidence not
/// collected) and extended cannot fit, the base fallback is reachable.
#[tokio::test]
async fn unconfirmed_scan_response_falls_back_to_base_payload() {
    let cases = [
        (
            "version_below_5_83",
            capabilities_with_runtime(31, 30, &["2M"], Some("5.82"), true),
        ),
        (
            "version_absent",
            capabilities_with_runtime(31, 30, &["2M"], None, true),
        ),
        (
            "experimental_mode_off",
            capabilities_with_runtime(31, 30, &["2M"], Some("5.88"), false),
        ),
        (
            "runtime_evidence_not_collected",
            SupportedCapabilities {
                max_adv_len: 31,
                max_scn_rsp_len: 30,
                supported_secondary_channels: vec!["2M".to_string()],
                optional_property_missing: false,
                optional_property_error_name: None,
                optional_property_get_all_key_present: None,
                runtime_evidence: RuntimeBlueZEvidence::default(),
            },
        ),
        (
            "max_scn_rsp_len_below_8",
            capabilities_with_runtime(31, 7, &["2M"], Some("5.88"), true),
        ),
    ];

    for (label, capabilities) in cases {
        let profile = CapabilityProfile::from_capabilities(capabilities);
        assert!(!profile.scan_response_available, "{label}");
        assert!(!profile.extended_advertising_available, "{label}");

        let logs = CapturedLogs::new();
        let _guard = capture_guard(&logs);
        let backend = ScriptedBackend::new().with_register_repeat(accepted());
        let base = base_payload();
        let selected = register_candidates(&backend, &profile, base.clone(), Some(full_payload()))
            .await
            .unwrap_or_else(|error| panic!("{label} must fall back to base: {error:?}"));
        assert_eq!(selected, AdvertisementCarrier::BaseFallback, "{label}");
        let candidates = backend.candidates();
        assert_eq!(candidates.len(), 1, "{label}");
        assert_eq!(
            candidates[0].carrier,
            AdvertisementCarrier::BaseFallback,
            "{label}"
        );
        assert_eq!(primary_payload(&candidates[0]), base, "{label}");
        assert_eq!(
            primary_payload(&candidates[0]).len(),
            BASE_PAYLOAD_LEN,
            "{label}"
        );
        assert!(candidates[0].validate(31).is_ok(), "{label}");
        let lower = logs.text().to_ascii_lowercase();
        assert!(
            lower.contains(AdvertisementCarrier::BaseFallback.as_str()),
            "{label} warning must name fallback carrier: {lower}"
        );
        assert!(
            lower.contains(FallbackReason::ScanResponseSupportUnconfirmed.as_str())
                || lower.contains(FallbackReason::ScanResponseUnsupported.as_str()),
            "{label} warning must name fallback reason: {lower}"
        );
    }
}

/// [SCN-051 | SCN-036 | SCN-037 | SCN-025 | SCN-027 | SCN-030 | SCN-031 |
/// spec-ble-advertisement | FR-042 | FR-043 | UR-013 | BR-009 | NFR-011 |
/// TC-001 | TC-004 | TC-009 | TC-010 | BT-001 | BT-005 | BT-009 | BT-010 |
/// BT-011]
/// BlueZ 5.88 QCA9377 profile (`MaxAdvLen=31`, `MaxScnRspLen=31`, missing
/// `SupportedSecondaryChannels`, experimental mode off) keeps a successful
/// query, redacted optional-property notice, independent scan response
/// evaluation, and a valid base advertisement within legacy limits.
#[tokio::test]
async fn bluez_5_88_qca9377_profile_keeps_valid_base_advertisement() {
    let logs = CapturedLogs::new();
    let _guard = capture_guard(&logs);
    let lacking_key = get_all_map(&["OtherProperty"]);
    let parsed = parse_supported_secondary_channels(
        None,
        Some(DBUS_UNKNOWN_PROPERTY),
        Some(&lacking_key),
        None,
    )
    .expect("QCA9377 UnknownProperty with GetAll lacking the key succeeds");
    let capabilities = SupportedCapabilities {
        max_adv_len: 31,
        max_scn_rsp_len: 31,
        supported_secondary_channels: parsed.channels.clone(),
        optional_property_missing: parsed.optional_property_missing,
        optional_property_error_name: parsed.optional_property_error_name.clone(),
        optional_property_get_all_key_present: parsed.get_all_key_present,
        runtime_evidence: RuntimeBlueZEvidence {
            bluetoothd_pid: Some(31337),
            bluetoothd_version: Some("5.88".to_string()),
            bluetoothd_candidate: None,
            version_unavailable_reason: None,
            experimental_mode: false,
            installed_xml_files_present: false,
        },
    };
    let backend = ScriptedBackend::new().with_query_ok(capabilities.clone());
    let profile = query_capability_profile(&backend).await;
    assert_eq!(profile, CapabilityProfile::from_capabilities(capabilities));
    assert!(profile.query_succeeded);
    assert!(profile.capabilities.optional_property_missing);
    assert_eq!(
        profile.capabilities.optional_property_error_name.as_deref(),
        Some(DBUS_UNKNOWN_PROPERTY)
    );
    assert_eq!(
        profile.capabilities.optional_property_get_all_key_present,
        Some(false)
    );
    assert!(profile.capabilities.supported_secondary_channels.is_empty());
    assert!(!profile.experimental_mode_enabled);
    assert!(!profile.extended_advertising_available);
    assert!(!profile.scan_response_available);
    assert_eq!(backend.events(), vec!["query"]);

    let text = logs.text();
    let optional_line = text
        .lines()
        .find(|line| line.contains("advertisement.optional_property"))
        .unwrap_or_else(|| panic!("missing optional property log record: {text}"));
    assert!(optional_line.contains("SupportedSecondaryChannels"));
    assert!(optional_line.contains(DBUS_UNKNOWN_PROPERTY));
    assert!(
        optional_line.contains("get_all_key_present=Some(false)")
            || optional_line.contains("get_all_key_present=false"),
        "optional-property record must report GetAll key absence: {optional_line}"
    );
    assert!(text.contains("advertisement.capability"));
    assert!(text.contains("5.88"));
    assert_logs_do_not_leak(&text, SECRET_KEY, "qca9377 optional log key");
    assert_logs_do_not_leak(&text, BASE_SECRET_PAYLOAD, "qca9377 optional log base");

    let register_backend = ScriptedBackend::new().with_register_repeat(accepted());
    let base = base_payload();
    let selected = register_candidates(
        &register_backend,
        &profile,
        base.clone(),
        Some(full_payload()),
    )
    .await
    .expect("BlueZ 5.88 profile keeps valid base advertisement");
    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = register_backend.candidates();
    assert_eq!(candidates.len(), 1);
    let candidate = &candidates[0];
    assert_eq!(candidate.carrier, AdvertisementCarrier::BaseFallback);
    assert_eq!(primary_payload(candidate), base);
    assert_eq!(primary_payload(candidate).len(), BASE_PAYLOAD_LEN);
    assert_eq!(
        legacy_advertising_total_len(primary_payload(candidate).len()),
        29
    );
    assert!(candidate.validate(31).is_ok());
    assert!(candidate.scan_response_manufacturer_data.is_none());
    assert!(candidate.secondary_channel.is_none());
    assert!(!candidate.has_experimental_properties());

    let fallback_text = logs.text();
    let lower = fallback_text.to_ascii_lowercase();
    assert!(lower.contains(AdvertisementCarrier::BaseFallback.as_str()));
    assert!(lower.contains(FallbackReason::ScanResponseSupportUnconfirmed.as_str()));
    assert_logs_do_not_leak(&fallback_text, SECRET_KEY, "qca9377 fallback key");
    assert_logs_do_not_leak(&fallback_text, BASE_SECRET_PAYLOAD, "qca9377 fallback base");
    assert_logs_do_not_leak(&fallback_text, FULL_SECRET_PAYLOAD, "qca9377 fallback full");

    // Scan response evaluation stays independent of Missing SupportedSecondaryChannels.
    let scan_profile = CapabilityProfile::from_capabilities(SupportedCapabilities {
        max_adv_len: 31,
        max_scn_rsp_len: 31,
        supported_secondary_channels: Vec::new(),
        optional_property_missing: true,
        optional_property_error_name: None,
        optional_property_get_all_key_present: None,
        runtime_evidence: runtime_evidence(Some("5.88"), true),
    });
    assert!(!scan_profile.extended_advertising_available);
    assert!(scan_profile.scan_response_available);
    let scan_backend = ScriptedBackend::new().with_register_repeat(accepted());
    let selected = register_candidates(&scan_backend, &scan_profile, base, Some(full_payload()))
        .await
        .expect("scan response remains available on the BlueZ 5.88 profile");
    assert_eq!(selected, AdvertisementCarrier::ScanResponse);
}

// --- Issue #23 capability detection acceptance (moved from open-issues) -----

/// [SCN-059 | SCN-060 | SCN-061 | SCN-065 | SCN-066 |
/// spec-ble-advertisement | FR-042 | NFR-011 | UR-013 | BR-009 | TC-011 |
/// BT-012]
/// End-to-end candidate ordering over temporary executable fixtures: an
/// unparseable proc target and failing cmdline executable are skipped, the
/// parseable PATH candidate wins, PID lookup failure omits proc candidates,
/// and all-failing candidates leave the version unknown with a redacted reason.
#[tokio::test]
async fn issue_23_bluetoothd_version_probe_orders_candidates_and_skips_failures() {
    let dir = PrivateConfigDir::new("issue23-probe").expect("private fixture dir");
    let proc_exe = dir
        .write_script("proc-exe", "echo 'not a version'")
        .expect("write proc exe script");
    let cmdline_exe = dir
        .write_script("cmdline-exe", "echo 'bluetoothd 5.99'\nexit 1")
        .expect("write failing cmdline script");
    let path_bluetoothd = dir
        .write_script("bluetoothd", "echo 'bluetoothd 5.83'")
        .expect("write PATH bluetoothd script");
    let cmdline = format!("{}\0-E\0", cmdline_exe.display());
    let candidates = bluetoothd_version_candidates(
        Some(4242),
        Some(proc_exe.as_path()),
        Some(cmdline.as_bytes()),
        Some(dir.path().as_os_str()),
    );
    assert_eq!(candidates.len(), 6, "proc, proc, three known, one PATH");
    assert_eq!(
        (candidates[0].path.clone(), candidates[0].stage),
        (proc_exe.clone(), BluetoothdCandidateStage::ProcExe)
    );
    assert_eq!(
        (candidates[1].path.clone(), candidates[1].stage),
        (cmdline_exe.clone(), BluetoothdCandidateStage::ProcCmdline)
    );
    let known_paths = [
        "/usr/libexec/bluetooth/bluetoothd",
        "/usr/lib/bluetooth/bluetoothd",
        "/usr/sbin/bluetoothd",
    ];
    for (candidate, expected_path) in candidates[2..5].iter().zip(known_paths) {
        assert_eq!(candidate.path, PathBuf::from(expected_path));
        assert_eq!(candidate.stage, BluetoothdCandidateStage::KnownPath);
    }
    assert_eq!(
        (candidates[5].path.clone(), candidates[5].stage),
        (path_bluetoothd.clone(), BluetoothdCandidateStage::Path)
    );

    let fixture_candidates: Vec<_> = candidates
        .into_iter()
        .filter(|candidate| candidate.stage != BluetoothdCandidateStage::KnownPath)
        .collect();
    let probe =
        probe_bluetoothd_version_from_candidates(&fixture_candidates, Duration::from_millis(200))
            .await;
    assert_eq!(probe.version.as_deref(), Some("5.83"));
    assert_eq!(
        probe.candidate_path.as_deref(),
        Some(path_bluetoothd.as_path())
    );
    assert_eq!(probe.candidate_stage, Some(BluetoothdCandidateStage::Path));
    assert!(probe.version_unavailable_reason.is_none());
    for stage in [
        BluetoothdCandidateStage::ProcExe,
        BluetoothdCandidateStage::ProcCmdline,
        BluetoothdCandidateStage::Path,
    ] {
        assert!(probe.attempted_stages.contains(&stage), "{probe:?}");
    }

    let without_pid = bluetoothd_version_candidates(
        None,
        Some(proc_exe.as_path()),
        Some(cmdline.as_bytes()),
        Some(dir.path().as_os_str()),
    );
    assert!(without_pid.iter().all(|candidate| !matches!(
        candidate.stage,
        BluetoothdCandidateStage::ProcExe | BluetoothdCandidateStage::ProcCmdline
    )));
    let path_only: Vec<_> = without_pid
        .into_iter()
        .filter(|candidate| candidate.stage == BluetoothdCandidateStage::Path)
        .collect();
    let path_probe =
        probe_bluetoothd_version_from_candidates(&path_only, Duration::from_millis(200)).await;
    assert_eq!(path_probe.version.as_deref(), Some("5.83"));
    assert_eq!(
        path_probe.candidate_stage,
        Some(BluetoothdCandidateStage::Path)
    );

    let missing = dir.path().join("missing-bluetoothd");
    let failing = dir
        .write_script("all-fail", "echo 'bluetoothd 5.88'\nexit 2")
        .expect("write failing script");
    let unparseable = dir
        .write_script("garbage", "echo 'bluetoothd'")
        .expect("write unparseable script");
    let slow = dir
        .write_script("slow", "exec sleep 5")
        .expect("write slow script");
    let all_bad = vec![
        BluetoothdVersionCandidate {
            path: missing,
            stage: BluetoothdCandidateStage::ProcExe,
        },
        BluetoothdVersionCandidate {
            path: failing,
            stage: BluetoothdCandidateStage::ProcCmdline,
        },
        BluetoothdVersionCandidate {
            path: unparseable,
            stage: BluetoothdCandidateStage::KnownPath,
        },
        BluetoothdVersionCandidate {
            path: slow,
            stage: BluetoothdCandidateStage::Path,
        },
    ];
    let started = Instant::now();
    let failed =
        probe_bluetoothd_version_from_candidates(&all_bad, Duration::from_millis(150)).await;
    assert!(failed.version.is_none());
    assert!(failed.candidate_path.is_none());
    assert!(failed.candidate_stage.is_none());
    for stage in [
        BluetoothdCandidateStage::ProcExe,
        BluetoothdCandidateStage::ProcCmdline,
        BluetoothdCandidateStage::KnownPath,
        BluetoothdCandidateStage::Path,
    ] {
        assert!(failed.attempted_stages.contains(&stage), "{failed:?}");
    }
    let reason = failed
        .version_unavailable_reason
        .as_deref()
        .expect("all failed candidates set a redacted reason");
    assert!(!reason.is_empty());
    assert!(
        !reason.contains(dir.path().to_string_lossy().as_ref()),
        "redacted reason must not contain fixture paths: {reason}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "timed-out candidate must be skipped promptly"
    );
}

/// [SCN-060 | SCN-062 | SCN-063 | SCN-064 | SCN-033 | SCN-045 |
/// spec-ble-advertisement | FR-042 | FR-043 | UR-013 | BR-009 | TC-010 |
/// BT-011]
/// Numeric threshold and PID-failure acceptance: 5.83 and 5.100 select extended
/// advertising, 5.82 selects the base fallback, and PID lookup failure leaves
/// experimental carriers unconfirmed even with a 5.88 version.
#[tokio::test]
async fn issue_23_numeric_version_threshold_and_pid_failure_select_expected_carrier() {
    assert_eq!(parse_bluez_version("5.83"), Some((5, 83)));
    assert_eq!(parse_bluez_version("5.82"), Some((5, 82)));
    assert_eq!(parse_bluez_version("5.100"), Some((5, 100)));
    assert!(parse_bluez_version("5.100") > parse_bluez_version("5.83"));
    assert_eq!(
        parse_bluetoothd_version_output("bluetoothd 5.83\n").as_deref(),
        Some("5.83")
    );
    assert_eq!(
        parse_bluetoothd_version_output("bluetoothd 5.100\n").as_deref(),
        Some("5.100")
    );

    let base = base_payload();
    let full = full_payload();
    for (version, expected_confirmed) in [("5.83", true), ("5.82", false), ("5.100", true)] {
        let channels = vec!["2M".to_string()];
        assert_eq!(
            confirm_experimental_property(
                Some(version),
                true,
                Some(30),
                &channels,
                SECONDARY_CHANNEL_PROPERTY
            ),
            expected_confirmed,
            "numeric threshold for {version}"
        );
        let profile = CapabilityProfile::from_capabilities(SupportedCapabilities {
            max_adv_len: 60,
            max_scn_rsp_len: 30,
            supported_secondary_channels: channels,
            optional_property_missing: false,
            optional_property_error_name: None,
            optional_property_get_all_key_present: None,
            runtime_evidence: RuntimeBlueZEvidence {
                bluetoothd_pid: Some(5151),
                bluetoothd_version: Some(version.to_string()),
                bluetoothd_candidate: Some("path".to_string()),
                version_unavailable_reason: None,
                experimental_mode: true,
                installed_xml_files_present: false,
            },
        });
        assert_eq!(
            profile.extended_advertising_available, expected_confirmed,
            "{version}"
        );
        assert_eq!(
            profile.scan_response_available, expected_confirmed,
            "{version}"
        );

        let backend = ScriptedBackend::new().with_register_repeat(accepted());
        let selected = register_candidates(&backend, &profile, base.clone(), Some(full.clone()))
            .await
            .unwrap_or_else(|error| panic!("{version} registration failed: {error:?}"));
        let expected_carrier = if expected_confirmed {
            AdvertisementCarrier::ScanResponse
        } else {
            AdvertisementCarrier::BaseFallback
        };
        assert_eq!(selected, expected_carrier, "{version}");
        let candidates = backend.candidates();
        assert_eq!(candidates.len(), 1, "{version}");
        if expected_confirmed {
            assert_eq!(candidates[0].carrier, AdvertisementCarrier::ScanResponse);
            assert!(candidates[0].manufacturer_data.is_none());
            assert_eq!(
                candidates[0]
                    .scan_response_manufacturer_data
                    .as_deref()
                    .map(<[u8]>::len),
                Some(FULL_PAYLOAD_LEN)
            );
        } else {
            assert_eq!(candidates[0].carrier, AdvertisementCarrier::BaseFallback);
            assert_eq!(primary_payload(&candidates[0]), base);
            assert_eq!(primary_payload(&candidates[0]).len(), BASE_PAYLOAD_LEN);
            assert!(candidates[0].validate(31).is_ok());
        }
    }

    let evidence = runtime_bluez_evidence(None, Some("bluetoothd 5.88"), None, false);
    assert_eq!(evidence.bluetoothd_pid, None);
    assert_eq!(evidence.bluetoothd_version.as_deref(), Some("5.88"));
    assert!(
        !evidence.experimental_mode,
        "PID lookup failure leaves experimental mode unconfirmed"
    );
    let profile = CapabilityProfile::from_capabilities(SupportedCapabilities {
        max_adv_len: 60,
        max_scn_rsp_len: 30,
        supported_secondary_channels: vec!["2M".to_string()],
        optional_property_missing: false,
        optional_property_error_name: None,
        optional_property_get_all_key_present: None,
        runtime_evidence: evidence,
    });
    assert!(!profile.extended_advertising_available);
    assert!(!profile.scan_response_available);
    let backend = ScriptedBackend::new().with_register_repeat(accepted());
    let selected = register_candidates(&backend, &profile, base.clone(), Some(full))
        .await
        .expect("PID lookup failure selects base fallback");
    assert_eq!(selected, AdvertisementCarrier::BaseFallback);
    let candidates = backend.candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(primary_payload(&candidates[0]), base);
    assert_eq!(primary_payload(&candidates[0]).len(), BASE_PAYLOAD_LEN);
    assert!(candidates[0].validate(31).is_ok());
}

/// [SCN-036 | SCN-037 | SCN-038 | SCN-053 | SCN-054 | SCN-055 | SCN-056 |
/// SCN-057 | SCN-058 | spec-ble-advertisement | FR-042 | UR-013 | BR-009 |
/// TC-001 | BT-001]
/// Optional-property presence and required-field acceptance: `GetAll` decides
/// absence, successful reads are kept, exact error names propagate, and the
/// required `SupportedCapabilities` fields remain required.
#[test]
fn issue_23_optional_property_get_all_and_required_field_contract() {
    let lacking_key = get_all_map(&["OtherProperty"]);
    let present_key = get_all_map(&[SUPPORTED_SECONDARY_CHANNELS_KEY]);
    let read_value = owned(Value::from(vec!["2M".to_string()]));

    for read_error in [DBUS_UNKNOWN_PROPERTY, DBUS_INVALID_ARGS] {
        let parsed =
            parse_supported_secondary_channels(None, Some(read_error), Some(&lacking_key), None)
                .expect("UnknownProperty/InvalidArgs with GetAll lacking key succeeds");
        assert!(parsed.channels.is_empty());
        assert!(parsed.optional_property_missing);
        assert_eq!(
            parsed.optional_property_error_name.as_deref(),
            Some(read_error)
        );
        assert_eq!(parsed.get_all_key_present, Some(false));

        let error =
            parse_supported_secondary_channels(None, Some(read_error), Some(&present_key), None)
                .expect_err("present key must fail the capability query");
        assert_eq!(error.error_name, read_error);
    }

    let kept =
        parse_supported_secondary_channels(Some(&read_value), None, Some(&lacking_key), None)
            .expect("successful read keeps its value when GetAll omits the key");
    assert_eq!(kept.channels, vec!["2M".to_string()]);
    assert!(!kept.optional_property_missing);
    assert_eq!(kept.optional_property_error_name, None);
    assert_eq!(kept.get_all_key_present, Some(false));

    let failed = parse_supported_secondary_channels(
        Some(&read_value),
        None,
        Some(&present_key),
        Some(DBUS_FAILED),
    )
    .expect_err("named GetAll failure must fail the capability query");
    assert_eq!(failed.error_name, DBUS_FAILED);

    let other_read =
        parse_supported_secondary_channels(None, Some(DBUS_FAILED), Some(&lacking_key), None)
            .expect_err("other read error name must fail the capability query");
    assert_eq!(other_read.error_name, DBUS_FAILED);

    let message_like = parse_supported_secondary_channels(
        None,
        Some("org.example.Error.UnknownProperty.Description"),
        Some(&lacking_key),
        None,
    )
    .expect_err("error name classification must not parse message text");
    assert_eq!(
        message_like.error_name,
        "org.example.Error.UnknownProperty.Description"
    );

    let missing_max_scn = required_map(vec![("MaxAdvLen", Value::from(31u8))]);
    let error = parse_required_capabilities(&missing_max_scn)
        .expect_err("required MaxScnRspLen remains required");
    assert_eq!(error.error_name, "invalid_MaxScnRspLen");

    let missing_max_adv = required_map(vec![("MaxScnRspLen", Value::from(31u8))]);
    let error = parse_required_capabilities(&missing_max_adv)
        .expect_err("required MaxAdvLen remains required");
    assert_eq!(error.error_name, "invalid_MaxAdvLen");
}
