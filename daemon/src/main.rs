//! Seuil: pass Galaxy Buds audio between a Samsung phone and Linux over
//! Samsung Continuity (`mcfds`), BLE 0x0075 advertisements, and an L2CAP CoC.
//! for Galaxy Buds Auto Switch (Dynamic Stream Handoff)
//!
//! Implements:
//! - BLE Manufacturer Specific Data advertising/scanning (Company ID 0x0075)
//! - CONTINUITY_MSG_SPP RFCOMM communication
//! - Galaxy Buds Core SPP control (SET_SEAMLESS_CONNECTION)
//! - PipeWire + MPRIS media state integration
//! - Auto Switch handoff state machine

mod auth;
mod ble;
mod buds;
mod cache;
mod config;
mod doctor;
mod gui;
mod handoff;
mod media;
mod protocol;
mod rfcomm;
mod sdp;
mod setup;
mod status;

use anyhow::{Context, Result};
use bluer::Adapter;
use clap::Parser;
use futures::StreamExt;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};
use tracing_subscriber::EnvFilter;

use handoff::{
    CallStateObservation, CoordinatorEffect, DevicePriority, HandoffAction, HandoffConfig,
    HandoffCoordinator, MediaObservation, ProfileOwnershipObservation, SwitchReason,
};
use protocol::AudioState;

#[derive(Parser, Debug)]
#[command(name = "seuil")]
#[command(version)]
#[command(about = "Pass Galaxy Buds audio between a Samsung phone and Linux")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Phone Bluetooth MAC address
    #[arg(long, default_value = "")]
    phone: String,

    /// Galaxy Buds Bluetooth MAC address
    #[arg(long, default_value = "")]
    buds: String,

    /// Bluetooth adapter name (default: hci0)
    #[arg(long, default_value = "hci0", global = true)]
    adapter: String,

    /// Enable debug logging
    #[arg(short, long, global = true)]
    debug: bool,

    /// Dry-run mode (scan and log only, no handoff actions)
    #[arg(long)]
    dry_run: bool,

    /// Disable auto-switch (monitoring only)
    #[arg(long)]
    monitor_only: bool,

    /// Samsung account fingerprint (hex) used to derive the MCF advertisement keys.
    ///
    /// Advertise only this identity; the phone ignores payloads it cannot decode.
    #[arg(long)]
    account_fingerprint: Option<String>,

    /// Sign in with a Samsung account, enroll this device, and print the account key
    #[arg(long)]
    auth_login: bool,

    /// Refresh stored Samsung tokens and certificate without a browser login
    #[arg(long)]
    auth_refresh: bool,

    /// Samsung account auth server host (regional)
    #[arg(long, default_value = "eu-auth2.samsungosp.com", global = true)]
    auth_server: String,

    /// Local Bluetooth address to enroll (default: adapter sysfs address)
    #[arg(long, global = true)]
    bt_address: Option<String>,
}

/// Top-level subcommands. The daemon runs when none is given.
#[derive(clap::Subcommand, Debug)]
enum Commands {
    /// Interactive setup: enroll, pick phone and Buds, install the service
    Setup {
        /// Re-run Samsung account enrollment
        #[arg(long)]
        reauth: bool,
        /// Install the optional BlueZ experimental drop-in under /etc (uses sudo)
        #[arg(long)]
        install_bluez_dropin: bool,
        /// List paired BlueZ devices as JSON (requires --json)
        #[arg(long)]
        devices: bool,
        /// Enroll the Samsung account and emit NDJSON events (requires --json)
        #[arg(long)]
        enroll: bool,
        /// Validate and apply a phone/Buds selection as JSON (requires --json)
        #[arg(long)]
        apply: bool,
        /// Use the non-interactive JSON output contract
        #[arg(long)]
        json: bool,
        /// Phone Bluetooth MAC address for --apply --json
        #[arg(long)]
        phone: Option<String>,
        /// Galaxy Buds Bluetooth MAC address for --apply --json
        #[arg(long)]
        buds: Option<String>,
        /// Internal consented-terminal result record path; mode 0600
        #[arg(long, hide = true)]
        result_file: Option<std::path::PathBuf>,
    },

    /// Check runtime dependencies and state without changing anything
    Doctor {
        /// Serialize the check set as a JSON array
        #[arg(long)]
        json: bool,
    },

    /// Show the running daemon's current handoff state (for debugging)
    Status {
        /// Print the runtime snapshot as JSON
        #[arg(long)]
        json: bool,
    },

    /// Run the Desktop Mode setup, doctor, and BlueZ guidance GUI
    Gui,

    /// Receive the ms-app:// OAuth callback from the browser
    #[command(hide = true)]
    AuthCallback {
        /// Callback URL handed over by the desktop entry
        url: String,
    },
}

/// Observation delivered by the Buds ownership watcher. [FR-031]
struct BudsObservation {
    connected: bool,
    record: Option<ble::BudsAdRecord>,
    profile: ProfileOwnershipObservation,
    reason: &'static str,
}

/// Completion report from a phone command-channel transport task. [FR-031]
enum ChannelReport {
    Connected { address: String },
    Closed { address: String },
}

/// Runtime handles used while executing coordinator effects.
struct EffectContext {
    adapter: Option<Arc<Adapter>>,
    buds_address: Option<[u8; 6]>,
    spp_tx: mpsc::Sender<rfcomm::SppCommand>,
    command_channels: CommandChannels,
    advertiser: Option<mpsc::Sender<ble::AdvUpdate>>,
    local_playback: Arc<AtomicBool>,
    dry_run: bool,
    response_peer: Option<String>,
}

/// Peer network metadata summary for one BLE observation. [FR-035]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PeerNetworkObservation {
    network_status: u8,
    wifi_associated: bool,
    access_point: Option<u8>,
    same_access_point: Option<bool>,
}

fn peer_network_observation(
    event: &ble::BleAdvEvent,
    local_wifi_bssid: Option<[u8; 6]>,
) -> Option<PeerNetworkObservation> {
    let transmitted = event.peer_network(None)?;
    let same_access_point = local_wifi_bssid.map(|bssid| {
        let expected_ap = protocol::derive_peer_ap_from_bssid(&bssid);
        event
            .peer_network(Some(&bssid))
            .is_some_and(|derived| derived.access_point == Some(expected_ap))
            && transmitted.access_point == Some(expected_ap)
    });
    Some(PeerNetworkObservation {
        network_status: transmitted.network_status,
        wifi_associated: transmitted.wifi_associated(),
        access_point: transmitted.access_point,
        same_access_point,
    })
}

fn media_observation(event: &media::MediaEvent) -> MediaObservation {
    match event {
        media::MediaEvent::AudioStarted { .. } => MediaObservation::AudioStarted,
        media::MediaEvent::AudioStopped { .. } => MediaObservation::AudioStopped,
        media::MediaEvent::PlayerStateChanged { playing, .. } => {
            MediaObservation::PlayerPlaying(*playing)
        }
        // A focused Steam game is a fresh request opportunity when local
        // playback is already continuously active (for example after the phone
        // held the Buds during a game).
        media::MediaEvent::GameFocus => MediaObservation::AudioStarted,
    }
}

fn next_hfp_call_observation(
    previous: &mut Option<bool>,
    hfp_call: bool,
) -> Option<CallStateObservation> {
    match previous {
        None => {
            *previous = Some(hfp_call);
            hfp_call.then_some(CallStateObservation::Active)
        }
        Some(last) if *last != hfp_call => {
            *previous = Some(hfp_call);
            Some(if hfp_call {
                CallStateObservation::Active
            } else {
                CallStateObservation::Inactive
            })
        }
        _ => None,
    }
}

/// Replays the coordinator's complete desired advertisement state to a newly
/// started advertiser. Audio and Buds are sent as one ordered pair so a
/// transport restart while the Buds are streaming cannot leave stale state.
async fn sync_advertiser_state(
    coordinator: &HandoffCoordinator,
    sender: Option<tokio::sync::mpsc::Sender<ble::AdvUpdate>>,
) {
    let Some(tx) = sender else {
        return;
    };
    let desired = coordinator.desired_advertising();
    if tx.send(ble::AdvUpdate::Audio(desired.audio)).await.is_err() {
        warn!("BLE advertiser stopped; audio state not replayed");
        return;
    }
    if tx.send(ble::AdvUpdate::Buds(desired.buds)).await.is_err() {
        warn!("BLE advertiser stopped; Buds ownership not replayed");
    }
}

/// Writes the runtime status snapshot when meaningful state changes or as a
/// 10-second heartbeat for liveness checks. Failures are logged, never fatal.
#[allow(clippy::too_many_arguments)]
fn write_runtime_status_if_changed(
    cli: &Cli,
    coordinator: &HandoffCoordinator,
    transport: &TransportSessions,
    command_channels: &CommandChannels,
    last_status: &mut Option<status::RuntimeStatus>,
    last_write: &mut Instant,
    now: Instant,
) {
    let desired = coordinator.desired_advertising();
    let advertiser = transport.advertiser_snapshot();
    let snapshot = status::RuntimeStatus {
        pid: std::process::id(),
        updated_at: status::RuntimeStatus::now_secs(),
        phone: cli.phone.clone(),
        buds: cli.buds.clone(),
        audio: match desired.audio {
            AudioState::Streaming => "streaming".to_string(),
            AudioState::Idle => "idle".to_string(),
            AudioState::Disconnected => "disconnected".to_string(),
        },
        buds_owned: desired.buds.is_some(),
        call_active: coordinator.call_active(),
        command_channels: lock_or_recover(command_channels).len(),
        advertiser_registered: advertiser.registered,
        advertiser_carrier: advertiser
            .carrier
            .map(|carrier| carrier.as_str().to_string()),
        advertiser_buds_owned: advertiser.buds_owned,
        advertiser_audio: match advertiser.audio_state {
            AudioState::Streaming => "streaming".to_string(),
            AudioState::Idle => "idle".to_string(),
            AudioState::Disconnected => "disconnected".to_string(),
        },
        last_ownership_record: coordinator.last_ownership_record().map(str::to_string),
        last_route_record: coordinator.last_route_record().map(str::to_string),
        last_acquisition_skip: coordinator.last_acquisition_skip().map(str::to_string),
    };
    let unchanged = last_status
        .as_ref()
        .is_some_and(|previous| previous.same_content(&snapshot));
    if unchanged && now.duration_since(*last_write) < Duration::from_secs(10) {
        return;
    }
    match status::write_runtime_status(&snapshot) {
        Ok(()) => {
            *last_status = Some(snapshot);
            *last_write = now;
        }
        Err(error) => {
            warn!("Could not write runtime status snapshot: {error:#}");
            *last_write = now;
        }
    }
}

fn apply_channel_report(
    coordinator: &mut HandoffCoordinator,
    report: &ChannelReport,
    local_playback: bool,
    now: Instant,
) -> Vec<CoordinatorEffect> {
    match report {
        ChannelReport::Closed { address } => {
            info!(
                %address,
                "Phone command channel closed; invalidating the pending exchange"
            );
            coordinator.on_channel_closed();
            Vec::new()
        }
        ChannelReport::Connected { address } => {
            info!(%address, "Phone command channel connected");
            coordinator.on_channel_reconnected();
            if local_playback {
                coordinator.request_acquisition(SwitchReason::Media, now)
            } else {
                Vec::new()
            }
        }
    }
}

fn apply_incoming_command(
    coordinator: &mut HandoffCoordinator,
    peer: &str,
    incoming: ble::coc_session::IncomingCommand,
    now: Instant,
) -> Vec<CoordinatorEffect> {
    match incoming {
        ble::coc_session::IncomingCommand::BudsSwitchRequest {
            adv_id,
            address,
            reason,
        } => {
            info!(
                peer = %peer,
                adv_id,
                reason,
                address = %hex::encode(address),
                "Phone requested a Buds handoff"
            );
            coordinator.on_phone_switch_request(adv_id, address, reason, now)
        }
        ble::coc_session::IncomingCommand::BudsSwitchResponse {
            result,
            adv_id,
            address,
        } => {
            info!(
                peer = %peer,
                result,
                adv_id,
                address = %hex::encode(address),
                "Phone answered the Buds handoff request"
            );
            coordinator.on_phone_switch_response(result, adv_id, address, now)
        }
    }
}

fn apply_buds_observation(
    coordinator: &mut HandoffCoordinator,
    observation: BudsObservation,
    now: Instant,
) -> Vec<CoordinatorEffect> {
    coordinator.observe_profile_ownership(observation.profile, observation.reason);
    coordinator.observe_route_readiness(
        observation.profile.linux_holds_audio_profile(),
        observation.reason,
    );
    coordinator.observe_buds_connection(
        observation.connected,
        observation.record,
        observation.reason,
        now,
    )
}

/// Shared event-loop handles used to build effect contexts. [FR-031]
#[derive(Clone)]
struct EventWiring {
    adapter: Option<Arc<Adapter>>,
    buds_address: Option<[u8; 6]>,
    spp_tx: mpsc::Sender<rfcomm::SppCommand>,
    command_channels: CommandChannels,
    local_playback: Arc<AtomicBool>,
    dry_run: bool,
}

impl EventWiring {
    fn effect_context(
        &self,
        advertiser: Option<mpsc::Sender<ble::AdvUpdate>>,
        response_peer: Option<String>,
    ) -> EffectContext {
        EffectContext {
            adapter: self.adapter.clone(),
            buds_address: self.buds_address,
            spp_tx: self.spp_tx.clone(),
            command_channels: self.command_channels.clone(),
            advertiser,
            local_playback: self.local_playback.clone(),
            dry_run: self.dry_run,
            response_peer,
        }
    }
}

async fn handle_ble_event(
    coordinator: &mut HandoffCoordinator,
    event: &ble::BleAdvEvent,
    wiring: &EventWiring,
    advertiser: Option<mpsc::Sender<ble::AdvUpdate>>,
) {
    if event.peer_network(None).is_some() {
        let local_wifi_bssid = read_local_wifi_bssid().await;
        if let Some(observation) = peer_network_observation(event, local_wifi_bssid) {
            debug!(
                address = %event.address,
                network_status = observation.network_status,
                wifi_associated = observation.wifi_associated,
                access_point = ?observation.access_point,
                same_access_point = ?observation.same_access_point,
                "Peer network metadata observation"
            );
        }
    }
    let effects = coordinator.observe_ble_event(event);
    let ctx = wiring.effect_context(advertiser, None);
    run_effects(effects, &ctx, coordinator).await;
}

async fn handle_rfcomm_event(
    coordinator: &mut HandoffCoordinator,
    event: &rfcomm::RfcommEvent,
    wiring: &EventWiring,
    advertiser: Option<mpsc::Sender<ble::AdvUpdate>>,
) {
    let effects = coordinator.observe_rfcomm_event(event);
    let ctx = wiring.effect_context(advertiser, None);
    run_effects(effects, &ctx, coordinator).await;
}

async fn handle_incoming_phone_command(
    coordinator: &mut HandoffCoordinator,
    peer: &str,
    incoming: ble::coc_session::IncomingCommand,
    wiring: &EventWiring,
    advertiser: Option<mpsc::Sender<ble::AdvUpdate>>,
    now: Instant,
) {
    if let ble::coc_session::IncomingCommand::BudsSwitchRequest { address, .. } = &incoming
        && let Some(expected) = wiring.buds_address
        && *address != expected
    {
        warn!(
            peer = %peer,
            requested = %hex::encode(address),
            configured = %hex::encode(expected),
            "Ignoring a phone handoff request for a different Buds address"
        );
        return;
    }
    let effects = apply_incoming_command(coordinator, peer, incoming, now);
    if !effects.is_empty() {
        let ctx = wiring.effect_context(advertiser, Some(peer.to_string()));
        run_effects(effects, &ctx, coordinator).await;
    }
}

fn apply_hfp_call_transition(
    coordinator: &mut HandoffCoordinator,
    previous: &mut Option<bool>,
    hfp_call: bool,
) {
    if let Some(observation) = next_hfp_call_observation(previous, hfp_call) {
        coordinator.observe_call_state(observation);
    }
}

async fn handle_media_event(
    coordinator: &mut HandoffCoordinator,
    event: &media::MediaEvent,
    wiring: &EventWiring,
    advertiser: Option<mpsc::Sender<ble::AdvUpdate>>,
    now: Instant,
) {
    let observation = media_observation(event);
    if is_playback_start(event) {
        let _ = refresh_profile_ownership(
            wiring.adapter.as_ref(),
            wiring.buds_address,
            coordinator,
            "acquisition-trigger",
        )
        .await;
    }
    let effects = coordinator.observe_media(observation, now);
    let ctx = wiring.effect_context(advertiser, None);
    run_effects(effects, &ctx, coordinator).await;
}

async fn handle_buds_observation(
    coordinator: &mut HandoffCoordinator,
    observation: BudsObservation,
    wiring: &EventWiring,
    advertiser: Option<mpsc::Sender<ble::AdvUpdate>>,
    now: Instant,
) {
    let effects = apply_buds_observation(coordinator, observation, now);
    let ctx = wiring.effect_context(advertiser, None);
    run_effects(effects, &ctx, coordinator).await;
}

async fn handle_channel_report(
    coordinator: &mut HandoffCoordinator,
    report: &ChannelReport,
    wiring: &EventWiring,
    advertiser: Option<mpsc::Sender<ble::AdvUpdate>>,
    now: Instant,
) {
    let local_playback = wiring.local_playback.load(Ordering::Relaxed);
    let effects = apply_channel_report(coordinator, report, local_playback, now);
    if !effects.is_empty() {
        let ctx = wiring.effect_context(advertiser, None);
        run_effects(effects, &ctx, coordinator).await;
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut cli = Cli::parse();
    init_logging(&cli);

    if let Some(Commands::Doctor { json }) = cli.command.as_ref() {
        std::process::exit(doctor::run(&cli, *json).await);
    }
    if let Some(Commands::Status { json }) = cli.command.as_ref() {
        std::process::exit(status::run(*json));
    }
    if let Some(Commands::Setup {
        reauth,
        install_bluez_dropin,
        devices,
        enroll,
        apply,
        json,
        phone,
        buds,
        result_file,
    }) = cli.command.as_ref()
    {
        if let Err(error) = gui::ensure_gui_child_session() {
            eprintln!(
                "error: {}",
                setup::redact_sensitive_text(&format!("{error:#}"))
            );
            std::process::exit(1);
        }
        if *devices || *enroll || *apply || *json {
            let code = setup::run_json(
                &cli,
                setup::SetupJsonOptions {
                    reauth: *reauth,
                    install_bluez_dropin: *install_bluez_dropin,
                    devices: *devices,
                    enroll: *enroll,
                    apply: *apply,
                    json: *json,
                    phone: phone.as_deref(),
                    buds: buds.as_deref(),
                    result_file: result_file.as_deref(),
                },
            )
            .await;
            std::process::exit(code);
        }
        return setup::run(&cli, *reauth, *install_bluez_dropin).await;
    }
    if let Some(Commands::Gui) = cli.command.as_ref() {
        return gui::run(&cli.adapter);
    }
    if let Some(Commands::AuthCallback { url }) = cli.command.as_ref() {
        return auth::browser::send_callback(url).await;
    }
    let file_config = config::load_strict()?;
    // [FR-010] Timing keys land in config.toml with these defaults.
    let handoff_dwell = file_config.handoff_dwell();
    let backoff_start = file_config.backoff_start();
    let backoff_cap = file_config.backoff_cap();
    let peer_limit = file_config.peer_limit();
    let channel_timeouts = ble::coc_session::ChannelTimeouts {
        keepalive: file_config.keepalive_timeout(),
        frame: file_config.frame_timeout(),
    };
    if cli.phone.is_empty() {
        cli.phone = file_config
            .phone_mac
            .clone()
            .or_else(|| config::discover_phone(auth::Credentials::load().ok().flatten().as_ref()))
            .unwrap_or_default();
    }
    if cli.buds.is_empty() {
        cli.buds = file_config.buds_mac.clone().unwrap_or_default();
    }
    if cli.adapter == "hci0"
        && let Some(adapter) = file_config.adapter.clone()
    {
        cli.adapter = adapter;
    }
    let discover_buds = file_config.discover;

    if cli.auth_login || cli.auth_refresh {
        return run_auth(&cli).await;
    }
    if cli.phone.is_empty() {
        anyhow::bail!(
            "no phone address: set phone_mac in ~/.config/seuil/config.toml, enroll with \
             --auth-login, or pass --phone"
        );
    }

    info!("seuil starting");
    info!(
        "Phone: {}, Buds: {}, Adapter: {}",
        cli.phone, cli.buds, cli.adapter
    );

    // Get Bluetooth adapter
    // [FR-003] Wait for BlueZ instead of exiting when the unit beats bluetoothd.
    let (session, adapter) = acquire_startup_adapter(&cli.adapter).await?;
    let adapter = Arc::new(adapter);

    info!("Bluetooth adapter {} powered on", cli.adapter);

    // Discover the Buds by name when neither the flag nor the config names them.
    if cli.buds.is_empty() && discover_buds {
        cli.buds = discover_buds_address(&adapter).await.unwrap_or_default();
    }
    if cli.buds.is_empty() {
        anyhow::bail!(
            "no Buds address: set buds_mac in ~/.config/seuil/config.toml or pass --buds"
        );
    }
    info!("Using Buds address {}", cli.buds);
    spawn_device_name_sync(
        cli.auth_server.clone(),
        cli.adapter.clone(),
        cli.bt_address.clone(),
    );

    // Register SDP record
    sdp::register_sdp_record().await?;

    // Query phone SDP records. [FR-004] `sdptool` is absent from SteamOS
    // bluez-utils: a missing tool or a failed query disables only the
    // SDP-dependent check and never aborts startup.
    let phone_sdp = match sdp::query_remote_sdp(&cli.phone).await {
        Ok(records) => Some(records),
        Err(error) => {
            if doctor::command_available("sdptool") {
                warn!("SDP query failed; continuing without the phone SDP check: {error:#}");
            } else {
                warn!(
                    "`sdptool` is not installed; skipping the phone SDP check. This is normal \
                     on SteamOS, where bluez-utils ships no sdptool"
                );
            }
            None
        }
    };
    if let Some(records) = &phone_sdp {
        if records.iter().any(|record| record.is_continuity) {
            info!("CONTINUITY_MSG_SPP found on phone SDP records");
        } else {
            warn!("CONTINUITY_MSG_SPP NOT found on phone - phone may need Samsung MCF app running");
        }
    }

    // Create event channels
    let (ble_tx, mut ble_rx) = mpsc::channel::<ble::BleAdvEvent>(64);
    let (rfcomm_tx, mut rfcomm_rx) = mpsc::channel::<rfcomm::RfcommEvent>(64);
    let (spp_tx, spp_rx) = mpsc::channel::<rfcomm::SppCommand>(8);
    let (media_tx, mut media_rx) = mpsc::channel::<media::MediaEvent>(32);
    let (buds_obs_tx, mut buds_obs_rx) = mpsc::channel::<BudsObservation>(16);
    // Lossless control reports: a dropped close/open report would skip
    // coordinator channel invalidation. [FR-033]
    let (channel_report_tx, mut channel_report_rx) = mpsc::unbounded_channel::<ChannelReport>();

    // [FR-013] SPP carries Buds opcodes over an RFCOMM Profile1 handler.
    match cli.buds.parse::<bluer::Address>() {
        Ok(buds) => {
            let spp_session = session.clone();
            tokio::spawn(async move {
                rfcomm::run_buds_spp(spp_session, buds, spp_rx, rfcomm_tx).await;
            });
        }
        Err(_) => warn!(
            address = %cli.buds,
            "Buds address is invalid; SPP opcodes are disabled"
        ),
    }

    // Account identity used by the scanner, the advertiser, and the dial guard.
    let fingerprint = account_fingerprint(&cli);
    let refresh_keys = ble::scanning_keys(fingerprint.as_deref());

    // [FR-031] One coordinator owns every handoff transfer decision.
    let config = HandoffConfig {
        phone_address: cli.phone.clone(),
        buds_address: cli.buds.clone(),
        auto_switch_enabled: !cli.monitor_only,
        priority: DevicePriority::PhoneWins,
    };
    let mut coordinator = HandoffCoordinator::new(config, handoff_dwell);

    // [FR-014] Command channels keyed by peer address. Map access is a short
    // synchronous lock so no await ever runs with one held.
    let command_channels: CommandChannels = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let channel_tasks: ChannelTasks = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let inflight_dials: Arc<std::sync::Mutex<HashSet<String>>> =
        Arc::new(std::sync::Mutex::new(HashSet::new()));
    // Incoming Auto Switch traffic from the phone's command channels.
    let (command_in_tx, mut command_in_rx) =
        mpsc::channel::<(String, ble::coc_session::IncomingCommand)>(16);
    // Buds address bytes for the Auto Switch request body.
    let buds_address = match ble::coc_session::parse_address(&cli.buds) {
        Ok(address) => Some(address),
        Err(e) => {
            warn!(
                "Buds address {:?} is invalid; Auto Switch requests disabled: {e}",
                cli.buds
            );
            None
        }
    };
    let local_playback = Arc::new(AtomicBool::new(false));

    // [FR-044] Typed advertiser exits feed the pure no-respawn supervisor.
    let (advertiser_exit_tx, mut advertiser_exit_rx) =
        mpsc::channel::<(u64, ble::AdvertiserExit)>(4);
    let mut advertiser_supervisor = ble::AdvertiserSupervisor::new();

    // Supervised transport sessions: scan, advertiser, and Buds ownership watch.
    let mut transport = TransportSessions::new(
        adapter,
        ble_tx,
        fingerprint,
        peer_limit,
        buds_address,
        command_channels.clone(),
        channel_tasks.clone(),
        buds_obs_tx,
        advertiser_exit_tx,
    );
    transport.start().await?;
    let mut wiring = EventWiring {
        adapter: Some(transport.adapter.clone()),
        buds_address,
        spp_tx: spp_tx.clone(),
        command_channels: command_channels.clone(),
        local_playback: local_playback.clone(),
        dry_run: cli.dry_run,
    };

    // [FR-009] Suspend/resume and adapter-power supervision.
    let mut lifecycle_rx =
        start_lifecycle_supervisor(cli.adapter.clone(), transport.adapter.clone());

    let dial_attempts: Arc<std::sync::Mutex<HashMap<String, DialAttempt>>> =
        Arc::new(std::sync::Mutex::new(HashMap::new()));

    let dial = DialContext {
        channels: command_channels.clone(),
        channel_tasks,
        inflight: inflight_dials,
        attempts: dial_attempts,
        incoming: command_in_tx.clone(),
        reports: channel_report_tx,
        timeouts: channel_timeouts,
        peer_limit,
        backoff_start,
        backoff_cap,
        handshake_failures: Arc::new(AtomicU32::new(0)),
    };

    // Last peer that advertised a CoC PSM, used to retry the authenticated
    // channel without waiting for a fresh advertisement.
    let mut last_coc_target: Option<(ble::BleAdvEvent, u16)> = None;
    let mut lifecycle_enabled = true;
    // [FR-009] Tracks whether the transport sessions are up, so a logind resume
    // and an adapter power-on for the same wake start them (and redial) once.
    let mut transport_active = true;
    // A one-second tick lets the per-peer backoff schedule dial attempts at
    // 1 s, 2 s, 4 s, and so on; the dial gate rejects early ticks. [FR-010]
    let mut reconnect_timer = tokio::time::interval(Duration::from_secs(1));
    reconnect_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    reconnect_timer.tick().await;

    // [FR-036] Explicit HFP/SCO call-state watcher: call state comes from the
    // real call transport, never from peer NS or audio-state bytes.
    let mut call_state_timer = tokio::time::interval(Duration::from_secs(2));
    call_state_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    call_state_timer.tick().await;
    let mut last_hfp_call: Option<bool> = None;
    sync_advertiser_state(&coordinator, transport.advertiser_sender()).await;
    let mut last_status: Option<status::RuntimeStatus> = None;
    let mut last_status_write = Instant::now();
    let mut advertiser_retry_at: Option<Instant> = None;

    // [FR-023] Refresh expiring tokens in the background without user action.
    spawn_token_refresh(
        cli.auth_server.clone(),
        cli.adapter.clone(),
        cli.bt_address.clone(),
    );

    // Start media monitor
    // [FR-016] Threshold and window come from config.toml; the monitor is
    // supervised and restarts itself if the task dies. [FR-018]
    media::monitor_pipewire(
        media_tx,
        media::MediaSettings {
            threshold_dbfs: file_config.media_threshold_dbfs(),
            window: file_config.media_window(),
            stop_hold: file_config.stop_hold(),
            ..media::MediaSettings::default()
        },
    );

    // Main event loop
    info!("Entering main event loop");

    loop {
        tokio::select! {
            lifecycle = lifecycle_rx.recv(), if lifecycle_enabled => {
                let Some(lifecycle) = lifecycle else {
                    warn!("Lifecycle supervisor stopped; suspend teardown is disabled");
                    lifecycle_enabled = false;
                    continue;
                };
                let power_event = match &lifecycle {
                    LifecycleEvent::Resume => Some(ble::PowerEvent::Resume),
                    LifecycleEvent::PoweredOn => Some(ble::PowerEvent::PoweredOn),
                    _ => None,
                };
                match lifecycle {
                    LifecycleEvent::Suspend | LifecycleEvent::PoweredOff => {
                        if transport_active {
                            info!("Transport teardown requested");
                            transport.stop().await;
                            transport_active = false;
                        }
                        advertiser_retry_at = None;
                        lock_or_recover(&dial.attempts).clear();
                    }
                    LifecycleEvent::Resume | LifecycleEvent::PoweredOn => {
                        // A wake fires once even when logind and the adapter
                        // both report it. A pending adapter-not-ready
                        // advertiser exit restarts only on this power event.
                        let restart_advertiser = !transport_active
                            || advertiser_supervisor.is_waiting_for_power_on();
                        if !restart_advertiser {
                            continue;
                        }
                        if restart_transport_with_backoff(&mut transport).await {
                            // Clear the supervisor wait only after the restart
                            // actually succeeds so a failed restart keeps the
                            // pending power-on recovery.
                            if let Some(event) = power_event {
                                let _ = advertiser_supervisor.on_power_event(event);
                            }
                            transport_active = true;
                            sync_advertiser_state(&coordinator, transport.advertiser_sender())
                                .await;
                            if let Some((event, psm)) = last_coc_target.clone()
                                // [FR-009] Exactly one redial attempt follows a
                                // wake, and only for an authentic phone
                                // advertisement.
                                && dial_authentic(&event, &cli.phone, &refresh_keys)
                            {
                                maybe_connect_coc(
                                    transport.adapter.clone(),
                                    &event,
                                    psm,
                                    &dial,
                                )
                                .await;
                            }
                        } else {
                            transport_active = false;
                        }
                    }
                    LifecycleEvent::AdapterLost => {
                        if transport_active {
                            warn!("Bluetooth adapter lost; tearing down transport sessions");
                            transport.stop().await;
                            transport_active = false;
                        }
                        advertiser_retry_at = None;
                        lock_or_recover(&dial.attempts).clear();
                    }
                    LifecycleEvent::AdapterAvailable(adapter) => {
                        info!("Bluetooth adapter available again; re-initializing transport");
                        transport.replace_adapter(adapter);
                        wiring.adapter = Some(transport.adapter.clone());
                        if restart_transport_with_backoff(&mut transport).await {
                            let _ =
                                advertiser_supervisor.on_power_event(ble::PowerEvent::Reacquired);
                            transport_active = true;
                            sync_advertiser_state(&coordinator, transport.advertiser_sender())
                                .await;
                            if let Some((event, psm)) = last_coc_target.clone()
                                && dial_authentic(&event, &cli.phone, &refresh_keys)
                            {
                                maybe_connect_coc(
                                    transport.adapter.clone(),
                                    &event,
                                    psm,
                                    &dial,
                                )
                                .await;
                            }
                        } else {
                            transport_active = false;
                        }
                    }
                }
            }
            Some((epoch, exit)) = advertiser_exit_rx.recv() => {
                if epoch != transport.epoch {
                    debug!(epoch, current_epoch = transport.epoch, "Ignoring a stale BLE advertiser exit");
                    continue;
                }
                match advertiser_supervisor.on_advertiser_exit(exit) {
                    ble::SupervisorAction::WaitForPowerOn => {
                        advertiser_retry_at = None;
                        info!("BLE advertiser is waiting for the next adapter power-on event");
                    }
                    ble::SupervisorAction::Restart => {
                        advertiser_retry_at = None;
                        if restart_transport_with_backoff(&mut transport).await {
                            transport_active = true;
                            sync_advertiser_state(&coordinator, transport.advertiser_sender())
                                .await;
                        }
                    }
                    ble::SupervisorAction::None => {
                        let retry_at = Instant::now() + Duration::from_secs(10);
                        advertiser_retry_at = Some(retry_at);
                        warn!(
                            retry_in = ?retry_at.saturating_duration_since(Instant::now()),
                            "BLE advertiser failed; scheduling a transport retry"
                        );
                    }
                }
            }
            Some(mut ble_event) = ble_rx.recv() => {
                if ble::is_peer_seuil_host(&ble_event) {
                    debug!(
                        address = %ble_event.address,
                        streaming = ble::is_peer_seuil_host_streaming(&ble_event),
                        "Peer Seuil host advertisement observed"
                    );
                    if ble::is_peer_seuil_host_streaming(&ble_event) {
                        let effects = coordinator.on_peer_host_streaming(Instant::now());
                        if !effects.is_empty() {
                            let ctx =
                                wiring.effect_context(transport.advertiser_sender(), None);
                            run_effects(effects, &ctx, &mut coordinator).await;
                        }
                    }
                    continue;
                }
                // The phone advertises from a rotating BLE privacy address that
                // BlueZ only resolves when it holds the phone's IRK. When the
                // payload still proves the account (checksum plus a decrypted
                // type 1 record), normalize the event onto the configured
                // identity address so every consumer dials and tracks one peer.
                if !ble_event.address.eq_ignore_ascii_case(&cli.phone)
                    && ble_event.device_type == protocol::DeviceType::Phone
                    && ble::advertisement_checksum_matches(&ble_event.raw_data, &refresh_keys)
                {
                    debug!(
                        advertised = %ble_event.address,
                        phone = %cli.phone,
                        "Mapping a phone privacy address to the configured identity"
                    );
                    ble_event.address = cli.phone.clone();
                    ble_event.address_type =
                        identity_address_type(&transport.adapter, &cli.phone).await;
                }
                // [FR-035][FR-031] The watcher delivers the observation; the
                // coordinator alone decides any transfer. [FR-036] Call policy
                // is never inferred from BLE audio-state or peer NS bytes.
                handle_ble_event(
                    &mut coordinator,
                    &ble_event,
                    &wiring,
                    transport.advertiser_sender(),
                )
                .await;
                if let Some(psm) = ble_event.coc_psm {
                    // [FR-011] Pair and dial only the configured phone, and
                    // only after the account checksum validates.
                    if !ble_event.address.eq_ignore_ascii_case(&cli.phone) {
                        debug!(
                            address = %ble_event.address,
                            "Ignoring a CoC advertisement from an unconfigured address"
                        );
                    } else if !ble::advertisement_checksum_matches(&ble_event.raw_data, &refresh_keys) {
                        warn!(
                            address = %ble_event.address,
                            "Ignoring a phone advertisement whose checksum does not match the account"
                        );
                    } else {
                        last_coc_target = Some((ble_event.clone(), psm));
                        maybe_connect_coc(
                            transport.adapter.clone(),
                            &ble_event,
                            psm,
                            &dial,
                        )
                        .await;
                    }
                }
            }
            Some(rfcomm_event) = rfcomm_rx.recv() => {
                handle_rfcomm_event(
                    &mut coordinator,
                    &rfcomm_event,
                    &wiring,
                    transport.advertiser_sender(),
                )
                .await;
            }
            Some((peer, incoming)) = command_in_rx.recv() => {
                handle_incoming_phone_command(
                    &mut coordinator,
                    &peer,
                    incoming,
                    &wiring,
                    transport.advertiser_sender(),
                    Instant::now(),
                )
                .await;
            }
            _ = call_state_timer.tick() => {
                if let Some(buds) = buds_address {
                    let hfp_call = read_buds_hfp_call_active(wiring.adapter.as_ref(), buds).await;
                    apply_hfp_call_transition(&mut coordinator, &mut last_hfp_call, hfp_call);
                }
            }
            _ = reconnect_timer.tick() => {
                // Re-establish a dropped command channel. Never dial from a
                // cached PSM: read the phone's current advertisement first so a
                // restarted mcfds server or a rotated address is picked up.
                let attempt_allowed = last_coc_target.as_ref().is_none_or(|(event, _)| {
                    dial_allowed(
                        lock_or_recover(&dial.attempts).get(&event.address),
                        Instant::now(),
                    )
                });
                if let Some((event, cached_psm)) = last_coc_target.clone()
                    && !lock_or_recover(&command_channels).contains_key(&event.address)
                    && dial_authentic(&event, &cli.phone, &refresh_keys)
                    && attempt_allowed
                {
                    let fresh_psm = match event.address.parse::<bluer::Address>() {
                        Ok(address) => {
                            ble::read_phone_coc_psm(&transport.adapter, &address, &refresh_keys)
                                .await
                        }
                        Err(_) => None,
                    };
                    // The identity address may not carry the MCF payload in
                    // BlueZ's cache when the phone advertises under a privacy
                    // address, so fall back to the PSM that advertisement
                    // supplied. A rotated PSM arrives with the next accepted
                    // advertisement and updates `last_coc_target`.
                    let psm = fresh_psm.unwrap_or(cached_psm);
                    if fresh_psm.is_some_and(|fresh| fresh != cached_psm) {
                        info!(
                            address = %event.address,
                            cached = cached_psm,
                            fresh = psm,
                            "Refreshed the CoC PSM from the current advertisement"
                        );
                    } else if fresh_psm.is_none() {
                        debug!(
                            address = %event.address,
                            psm,
                            "No readable PSM in the current advertisement; retrying with the last observed PSM"
                        );
                    }
                    last_coc_target = Some((event.clone(), psm));
                    info!(
                        address = %event.address,
                        psm,
                        "Retrying the authenticated command channel"
                    );
                    maybe_connect_coc(
                        transport.adapter.clone(),
                        &event,
                        psm,
                        &dial,
                    )
                    .await;
                }
                if advertiser_retry_at.is_some_and(|retry_at| Instant::now() >= retry_at) {
                    advertiser_retry_at = None;
                    match transport.start().await {
                        Ok(()) => {
                            info!("BLE advertiser transport retry succeeded");
                            sync_advertiser_state(&coordinator, transport.advertiser_sender())
                                .await;
                        }
                        Err(error) => {
                            advertiser_retry_at = Some(Instant::now() + Duration::from_secs(10));
                            warn!("BLE advertiser transport retry failed: {error:#}");
                        }
                    }
                }
                write_runtime_status_if_changed(
                    &cli,
                    &coordinator,
                    &transport,
                    &command_channels,
                    &mut last_status,
                    &mut last_status_write,
                    Instant::now(),
                );
            }
            Some(media_event) = media_rx.recv() => {
                handle_media_event(
                    &mut coordinator,
                    &media_event,
                    &wiring,
                    transport.advertiser_sender(),
                    Instant::now(),
                )
                .await;
            }
            Some(observation) = buds_obs_rx.recv() => {
                handle_buds_observation(
                    &mut coordinator,
                    observation,
                    &wiring,
                    transport.advertiser_sender(),
                    Instant::now(),
                )
                .await;
            }
            Some(report) = channel_report_rx.recv() => {
                handle_channel_report(
                    &mut coordinator,
                    &report,
                    &wiring,
                    transport.advertiser_sender(),
                    Instant::now(),
                )
                .await;
            }
            else => {
                info!("All event channels closed, exiting");
                break;
            }
        }
    }

    Ok(())
}

fn init_logging(cli: &Cli) {
    let json_mode = matches!(
        cli.command.as_ref(),
        Some(Commands::Doctor { json: true } | Commands::Setup { json: true, .. })
    );
    if json_mode {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(EnvFilter::new("off"))
            .with_writer(std::io::stderr)
            .try_init();
        return;
    }
    let filter = if cli.debug {
        EnvFilter::new("debug")
    } else {
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))
    };
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

async fn run_auth(cli: &Cli) -> Result<()> {
    gui::ensure_gui_child_session()?;
    let stored = auth::Credentials::load()?;
    if cli.auth_refresh && stored.is_none() {
        anyhow::bail!("no stored Samsung credentials; run --auth-login first");
    }

    let mut oauth = match &stored {
        Some(stored) => auth::SamsungOAuth::from_credentials(stored)?,
        None => auth::SamsungOAuth::new(&cli.auth_server)?,
    };

    let address = match cli.bt_address.clone() {
        Some(address) => Some(address),
        None => read_adapter_address(&cli.adapter).await.or_else(|| {
            stored
                .as_ref()
                .map(|stored| stored.bt_address.clone())
                .filter(|address| !address.is_empty())
        }),
    };
    let Some(address) = address else {
        anyhow::bail!(
            "could not read the address of {}; pass --bt-address XX:XX:XX:XX:XX:XX, \
             for example `seuil setup --bt-address XX:XX:XX:XX:XX:XX`",
            cli.adapter
        );
    };
    oauth.set_bt_address(&address)?;
    if cli.auth_refresh
        && let Some(previous) = stored
            .as_ref()
            .filter(|stored| !stored.bt_address.is_empty())
        && auth::normalize_bt_address(&previous.bt_address)?
            != auth::normalize_bt_address(&address)?
    {
        anyhow::bail!(
            "the Bluetooth identity changed; re-enroll with --auth-login or remove {}",
            auth::credentials_path().display()
        );
    }

    if cli.auth_login {
        let entry = oauth.get_entry_point().await?;
        let svc_param = oauth.build_svc_param(&entry)?;
        let url = oauth.authorize_url(&entry, &svc_param)?;
        let callback = oauth.interactive_login(&url).await?;
        oauth.authenticate(&callback).await?;
    }

    oauth.get_service_token().await?;

    let registration = if let Some(stored) = stored.as_ref().filter(|stored| {
        cli.auth_refresh
            || (!stored.registration_id.is_empty()
                && oauth.user_id() == Some(stored.user_id.as_str()))
    }) {
        let current = auth::DeviceRegistration {
            registration_id: stored.registration_id.clone(),
            cloud_token: stored.cloud_token.clone(),
            expires_at: stored.cloud_expires,
        };
        if current.registration_id.is_empty() || current.cloud_token.is_empty() {
            oauth.register_device().await?
        } else if current.expires_at <= unix_now() + 120 {
            oauth.renew_cloud_token(&current).await?
        } else {
            current
        }
    } else {
        oauth.register_device().await?
    };
    oauth.set_registration(&registration);

    let bundle = oauth.enroll_certificate(&registration).await?;
    oauth.credentials(&bundle).save()?;

    if cli.auth_login || cli.auth_refresh {
        if !auth::json_output_enabled() {
            // [FR-021] The account key stays out of stdout; it is written to the
            // encrypted credential store above.
            println!("Account key: stored in the credential envelope (redacted)");
            println!(
                "Enrolled device: {} ({})",
                bundle.this_device.bt_address, bundle.this_device.device_name
            );
            println!("User fingerprint: redacted");
            println!("Certificate revision: {}", bundle.revision);
            println!("Peer devices: {}", bundle.devices.len());
            println!(
                "Credentials saved to {}",
                auth::credentials_path().display()
            );
        }
    } else {
        info!(
            device_name = %bundle.this_device.device_name,
            revision = bundle.revision,
            "Synced local device name with Samsung Continuity certificate"
        );
    }
    Ok(())
}

/// Checks in the background whether the enrolled Samsung certificate's
/// `device_name` differs from `auth::local_device_name()`, and refreshes the
/// certificate automatically when it does.
fn spawn_device_name_sync(auth_server: String, adapter: String, bt_address: Option<String>) {
    let Ok(Some(stored)) = auth::Credentials::load() else {
        return;
    };
    if stored.refresh_token.is_empty() {
        return;
    }
    let desired = auth::local_device_name();
    if stored.device_name == desired {
        return;
    }
    tokio::spawn(async move {
        // [FR-023] Name both identities before a re-enroll changes the enrolled
        // device identity, so the switch is visible in the log.
        warn!(
            current = %stored.device_name,
            desired = %desired,
            "Resolved device name differs from the enrolled certificate; re-enrolling this \
             device identity in the background"
        );
        let refresh_cli = Cli {
            command: None,
            phone: String::new(),
            buds: String::new(),
            adapter,
            debug: false,
            dry_run: false,
            monitor_only: false,
            account_fingerprint: None,
            auth_login: false,
            auth_refresh: false,
            auth_server,
            bt_address,
        };
        if let Err(error) = run_auth(&refresh_cli).await {
            warn!("Could not auto-sync device name with Samsung Cloud: {error:#}");
        }
    });
}

/// Background token refresh window and retry bounds. [FR-023]
const TOKEN_REFRESH_MARGIN_SECS: i64 = 120;
const TOKEN_REFRESH_CHECK: Duration = Duration::from_secs(30);
const MAX_TOKEN_REFRESH_ATTEMPTS: u32 = 3;
/// Handshake failures before the daemon tells the user to re-enroll.
const MAX_HANDSHAKE_FAILURES: u32 = 3;

/// Whether an access token has entered the refresh margin.
fn token_needs_refresh(expires_at: i64, now: i64) -> bool {
    expires_at != 0 && expires_at <= now + TOKEN_REFRESH_MARGIN_SECS
}

/// Refreshes an expiring service token at runtime.
///
/// [FR-023] Runs the existing refresh path without user action, persists the
/// refreshed store, and escalates after bounded failures instead of retrying
/// forever.
fn spawn_token_refresh(auth_server: String, adapter: String, bt_address: Option<String>) {
    tokio::spawn(async move {
        let mut failures = 0u32;
        loop {
            tokio::time::sleep(TOKEN_REFRESH_CHECK).await;
            let credentials = match auth::Credentials::load() {
                Ok(Some(credentials)) => credentials,
                Ok(None) => continue,
                Err(error) => {
                    warn!("Could not read credentials for token refresh: {error}");
                    continue;
                }
            };
            if credentials.refresh_token.is_empty() {
                continue;
            }
            if !token_needs_refresh(credentials.access_expires, unix_now()) {
                failures = 0;
                continue;
            }
            info!("Service token entered the refresh margin; refreshing");
            let refresh_cli = Cli {
                command: None,
                phone: String::new(),
                buds: String::new(),
                adapter: adapter.clone(),
                debug: false,
                dry_run: false,
                monitor_only: false,
                account_fingerprint: None,
                auth_login: false,
                auth_refresh: true,
                auth_server: auth_server.clone(),
                bt_address: bt_address.clone(),
            };
            match run_auth(&refresh_cli).await {
                Ok(()) => {
                    failures = 0;
                    info!("Service token refreshed and persisted");
                }
                Err(error) => {
                    failures += 1;
                    warn!(
                        attempt = failures,
                        "Service token refresh failed: {error:#}"
                    );
                    if failures >= MAX_TOKEN_REFRESH_ATTEMPTS {
                        error!(
                            attempts = failures,
                            "Samsung credentials could not be refreshed; rerun `seuil setup \
                             --reauth` to re-enroll this device"
                        );
                        return;
                    }
                    tokio::time::sleep(Duration::from_secs(30 * u64::from(failures))).await;
                }
            }
        }
    });
}

async fn read_adapter_address(adapter: &str) -> Option<String> {
    // Try sysfs first
    let path = format!("/sys/class/bluetooth/{adapter}/address");
    if let Ok(address) = std::fs::read_to_string(&path) {
        let address = address.trim().to_string();
        if !address.is_empty() {
            return Some(address);
        }
    }

    // BlueZ exposes the adapter address even when sysfs does not.
    if let Ok(session) = bluer::Session::new().await
        && let Ok(adapter) = session.adapter(adapter)
        && let Ok(address) = adapter.address().await
    {
        return Some(address.to_string());
    }

    // Fallback to hciconfig
    if let Ok(output) = std::process::Command::new("hciconfig")
        .arg(adapter)
        .output()
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            if line.contains("BD Address")
                && let Some(addr) = line.split_whitespace().nth(2)
            {
                return Some(addr.to_string());
            }
        }
    }

    tracing::debug!(adapter, "Could not read adapter address");
    None
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

/// Account fingerprint from the CLI override, else from stored credentials.
///
/// Never log the fingerprint itself: it is the account identity.
fn account_fingerprint(cli: &Cli) -> Option<Vec<u8>> {
    if let Some(hex_fingerprint) = cli.account_fingerprint.as_deref() {
        match hex::decode(hex_fingerprint) {
            Ok(fingerprint) if !fingerprint.is_empty() => return Some(fingerprint),
            Ok(_) => warn!("Empty --account-fingerprint, ignoring it"),
            Err(e) => warn!("Invalid --account-fingerprint ({}), ignoring it", e),
        }
    }

    match auth::Credentials::load() {
        Ok(Some(credentials)) if !credentials.user_fingerprint.is_empty() => {
            match hex::decode(&credentials.user_fingerprint) {
                Ok(fingerprint) if !fingerprint.is_empty() => Some(fingerprint),
                Ok(_) => {
                    warn!("Stored account fingerprint is empty");
                    None
                }
                Err(e) => {
                    warn!("Stored account fingerprint is not valid hex: {}", e);
                    None
                }
            }
        }
        Ok(_) => None,
        Err(e) => {
            warn!("Could not load Samsung credentials: {}", e);
            None
        }
    }
}

/// Upper bound on the account handshake exchange.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Upper bound on one BLE pairing attempt, so a hung pair cannot accumulate.
const PAIR_TIMEOUT: Duration = Duration::from_secs(10);

/// Credentials the Continuity account handshake needs, reloaded per attempt.
#[derive(Clone)]
struct HandshakeCredentials {
    account_key: [u8; 32],
    bt_address: [u8; 6],
    revision: u32,
}

/// Loads the enrolled account key, Bluetooth address, and certificate revision.
fn handshake_credentials() -> Option<HandshakeCredentials> {
    let credentials = match auth::Credentials::load() {
        Ok(Some(credentials)) => credentials,
        Ok(None) => return None,
        Err(e) => {
            warn!("Could not load Samsung credentials for the handshake: {e}");
            return None;
        }
    };
    let Some(account_key) = credentials.account_key() else {
        warn!("Stored Samsung account key is missing or invalid");
        return None;
    };
    let bt_address = match credentials.bt_address_bytes() {
        Ok(address) => address,
        Err(e) => {
            warn!("Stored Bluetooth address is invalid: {e}");
            return None;
        }
    };
    Some(HandshakeCredentials {
        account_key,
        bt_address,
        revision: credentials.revision,
    })
}

/// Per-peer CoC dial state: failures drive the exponential backoff.
#[derive(Debug, Clone, Copy, Default)]
struct DialAttempt {
    /// Consecutive failed or unconfirmed attempts.
    failures: u32,
    /// Earliest instant the next attempt may start.
    next_allowed: Option<Instant>,
}

/// Whether a CoC connect attempt to a peer may start now.
///
/// [FR-010] Replacement for the flat retry interval: the delay comes from
/// [`dial_backoff`] and is stored on the peer's [`DialAttempt`].
fn dial_allowed(attempt: Option<&DialAttempt>, now: Instant) -> bool {
    attempt
        .and_then(|attempt| attempt.next_allowed)
        .is_none_or(|next_allowed| now >= next_allowed)
}

/// Exponential delay for repeated connect failures: `start`, doubling to `cap`.
///
/// [FR-010] The sequence is 1 s, 2 s, 4 s, and so on, staying at the cap.
fn dial_backoff(failures: u32, start: Duration, cap: Duration) -> Duration {
    let start = start.max(Duration::from_millis(1));
    let cap = cap.max(start);
    let mut delay = start;
    for _ in 0..failures {
        delay = (delay * 2).min(cap);
        if delay >= cap {
            break;
        }
    }
    delay.min(cap)
}

/// Upper bound on one A2DP pull attempt and the retry budget on a granted
/// media switch. [FR-019]
const A2DP_PULL_ATTEMPTS: u32 = 3;
const A2DP_PULL_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);
const A2DP_PULL_RETRY_DELAY: Duration = Duration::from_millis(500);

/// A2DP Sink profile UUID (`0000110b-...`), the audio link the Buds use.
const A2DP_SINK_UUID: &str = "0000110b-0000-1000-8000-00805f9b34fb";
/// A2DP Source profile UUID (`0000110a-...`), also an audio-profile transport.
const A2DP_SOURCE_UUID: &str = "0000110a-0000-1000-8000-00805f9b34fb";

/// Handsfree profile UUID (`0000111e-...`), disconnected on a call handoff.
const HFP_UUID: &str = "0000111e-0000-1000-8000-00805f9b34fb";
/// Handsfree Audio Gateway profile UUID (`0000111f-...`).
const HFP_AG_UUID: &str = "0000111f-0000-1000-8000-00805f9b34fb";

/// True when a media event starts local playback.
///
/// [FR-016] Only the peak-window verdict starts a handoff. MPRIS state is a
/// secondary signal and never triggers on its own.
fn is_playback_start(event: &media::MediaEvent) -> bool {
    matches!(
        event,
        media::MediaEvent::AudioStarted { .. } | media::MediaEvent::GameFocus
    )
}

/// Dispatches a coordinator-decided switch request to the phone channel(s).
///
/// Returns whether at least one open phone channel accepted the request so the
/// coordinator can clear an undelivered pending exchange. [FR-031]
async fn dispatch_switch_request(
    adapter: Option<&Arc<Adapter>>,
    channels: CommandChannels,
    adv_id: u16,
    buds_address: [u8; 6],
    reason: u8,
) -> bool {
    let senders: Vec<_> = lock_or_recover(&channels).values().cloned().collect();
    if senders.is_empty() {
        info!("No authenticated phone channel is open for the handoff request");
        return false;
    }
    let Some(adapter) = adapter else {
        warn!("No Bluetooth adapter is available for the handoff request");
        return false;
    };
    let buds_string = format_address(buds_address);
    let Ok(device_address) = buds_string.parse::<bluer::Address>() else {
        warn!(address = %buds_string, "Could not parse the Buds address for a switch request");
        return false;
    };
    if adapter.device(device_address).is_err() {
        warn!(address = %buds_string, "Could not resolve the Buds device for a switch request");
        return false;
    }

    let request = ble::coc_session::CommandRequest::BudsSwitch {
        adv_id,
        address: buds_address,
        reason,
    };
    send_switch_request_to_senders(&senders, request, &buds_string, reason).await
}

async fn send_switch_request_to_senders(
    senders: &[mpsc::Sender<ble::coc_session::CommandRequest>],
    request: ble::coc_session::CommandRequest,
    buds_string: &str,
    reason: u8,
) -> bool {
    let reason_label = if reason == ble::coc_session::REASON_CALL {
        "call"
    } else {
        "media"
    };
    let mut delivered = false;
    for sender in senders {
        info!(
            address = %buds_string,
            reason = reason_label,
            "Requesting Buds handoff from the phone"
        );
        match sender.send(request.clone()).await {
            Ok(()) => delivered = true,
            Err(_) => warn!("Command channel closed while sending the switch request"),
        }
    }
    delivered
}

/// Formats a six-byte Bluetooth address for BlueZ calls.
fn format_address(address: [u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        address[0], address[1], address[2], address[3], address[4], address[5]
    )
}

/// Pauses local MPRIS playback and reports whether it took effect. [FR-019]
async fn pause_media_verified() -> bool {
    match media::MprisController::pause_all().await {
        Ok(outcome) if outcome.succeeded() => {
            debug!(
                attempted = outcome.attempted,
                "Local MPRIS playback paused for the handoff"
            );
            true
        }
        Ok(outcome) => {
            warn!(
                attempted = outcome.attempted,
                failed = outcome.failed,
                "MPRIS pause failed for some players"
            );
            false
        }
        Err(error) => {
            error!("Failed to pause MPRIS players: {error}");
            false
        }
    }
}

/// Disconnects the Buds A2DP and HFP profiles.
///
/// [FR-019] Returns true only when every profile disconnect completed, so a
/// release reply can report a partial teardown.
async fn teardown_buds_profiles(adapter: &Arc<Adapter>, buds_address: [u8; 6]) -> bool {
    let buds_string = format_address(buds_address);
    let Ok(device_address) = buds_string.parse::<bluer::Address>() else {
        warn!(
            address = %buds_string,
            "Could not parse the Buds address during profile teardown"
        );
        return false;
    };
    let Ok(device) = adapter.device(device_address) else {
        warn!(
            address = %buds_string,
            "Could not resolve the Buds device during profile teardown"
        );
        return false;
    };

    let mut complete = true;
    for profile in [A2DP_SINK_UUID, HFP_UUID] {
        let Ok(uuid) = uuid::Uuid::parse_str(profile) else {
            complete = false;
            continue;
        };
        match device.disconnect_profile(&uuid).await {
            Ok(()) => debug!(profile = %uuid, "Disconnected the Buds profile"),
            Err(error) => {
                complete = false;
                warn!(profile = %uuid, "Could not disconnect the Buds profile: {error}");
            }
        }
    }
    complete
}

/// Pulls the Buds A2DP link to Linux with bounded retries. [FR-019]
///
/// Returns whether the profile connect succeeded so the coordinator can mark
/// the route ready and move to LinuxActive. [FR-031]
async fn pull_a2dp(adapter: &Arc<Adapter>, buds_address: [u8; 6]) -> bool {
    let buds_string = format_address(buds_address);
    let Ok(device_address) = buds_string.parse::<bluer::Address>() else {
        warn!(
            address = %buds_string,
            "Could not parse the Buds address after a granted handoff"
        );
        return false;
    };
    let Ok(device) = adapter.device(device_address) else {
        warn!(
            address = %buds_string,
            "Could not resolve the Buds device after a granted handoff"
        );
        return false;
    };
    let Ok(uuid) = uuid::Uuid::parse_str(A2DP_SINK_UUID) else {
        return false;
    };

    info!(address = %buds_string, "Pulling the Buds A2DP link to Linux");
    for attempt in 1..=A2DP_PULL_ATTEMPTS {
        match tokio::time::timeout(A2DP_PULL_ATTEMPT_TIMEOUT, device.connect_profile(&uuid)).await {
            Ok(Ok(())) => {
                info!(address = %buds_string, attempt, "Pulled the Buds A2DP link to Linux");
                return true;
            }
            Ok(Err(error)) => warn!(
                address = %buds_string,
                attempt,
                "Could not connect the A2DP profile: {error}"
            ),
            Err(_) => warn!(
                address = %buds_string,
                attempt,
                "The A2DP connect timed out"
            ),
        }
        if attempt < A2DP_PULL_ATTEMPTS {
            tokio::time::sleep(A2DP_PULL_RETRY_DELAY).await;
        }
    }
    warn!(
        address = %buds_string,
        attempts = A2DP_PULL_ATTEMPTS,
        "Giving up on the Buds A2DP pull"
    );
    false
}

/// Command senders keyed by peer address.
///
/// The lock is synchronous and only held for map access, so no await ever runs
/// with it held. [FR-014]
type CommandChannels =
    Arc<std::sync::Mutex<HashMap<String, mpsc::Sender<ble::coc_session::CommandRequest>>>>;

/// Join handles for command-channel tasks, aborted on teardown. [FR-009]
type ChannelTasks = Arc<std::sync::Mutex<HashMap<String, JoinHandle<()>>>>;

/// Locks a map, recovering from a poisoned mutex rather than panicking.
fn lock_or_recover<T>(map: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match map.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Whether an event is an authentic advertisement from the configured phone.
///
/// [FR-011] Both the address and the account checksum must match before the
/// daemon pairs or dials.
fn dial_authentic(
    event: &ble::BleAdvEvent,
    phone: &str,
    keys: &auth::ble_keys::BleKeyDerivation,
) -> bool {
    event.address.eq_ignore_ascii_case(phone.trim())
        && ble::advertisement_checksum_matches(&event.raw_data, keys)
}

/// Address type BlueZ reports for the configured phone.
///
/// A dial after a privacy-address advertisement targets the phone's identity
/// address, whose type can differ from the randomized address in the payload.
async fn identity_address_type(adapter: &Adapter, phone: &str) -> bluer::AddressType {
    let Ok(address) = phone.parse::<bluer::Address>() else {
        return bluer::AddressType::LePublic;
    };
    let Ok(device) = adapter.device(address) else {
        return bluer::AddressType::LePublic;
    };
    device
        .address_type()
        .await
        .unwrap_or(bluer::AddressType::LePublic)
}

/// Removes a channel's map entries when its task ends, including on abort,
/// and reports the close so the coordinator can invalidate a pending exchange.
struct ChannelEntryGuard {
    address: String,
    channels: CommandChannels,
    tasks: ChannelTasks,
    reports: mpsc::UnboundedSender<ChannelReport>,
}

impl Drop for ChannelEntryGuard {
    fn drop(&mut self) {
        lock_or_recover(&self.channels).remove(&self.address);
        lock_or_recover(&self.tasks).remove(&self.address);
        let _ = self.reports.send(ChannelReport::Closed {
            address: self.address.clone(),
        });
    }
}

/// Removes the in-flight marker when a dial attempt ends.
struct InflightGuard {
    address: String,
    inflight: Arc<std::sync::Mutex<HashSet<String>>>,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        lock_or_recover(&self.inflight).remove(&self.address);
    }
}

/// Runtime knobs for the CoC channel manager.
#[derive(Clone)]
struct DialContext {
    channels: CommandChannels,
    channel_tasks: ChannelTasks,
    inflight: Arc<std::sync::Mutex<HashSet<String>>>,
    /// Per-peer dial state; the dial task clears it after a successful handshake.
    attempts: Arc<std::sync::Mutex<HashMap<String, DialAttempt>>>,
    incoming: mpsc::Sender<(String, ble::coc_session::IncomingCommand)>,
    /// Transport completion reports back to the coordinator. [FR-031]
    reports: mpsc::UnboundedSender<ChannelReport>,
    timeouts: ble::coc_session::ChannelTimeouts,
    peer_limit: usize,
    backoff_start: Duration,
    backoff_cap: Duration,
    handshake_failures: Arc<std::sync::atomic::AtomicU32>,
}

/// Connect to a peer that advertised a CoC PSM.
///
/// Skips the attempt when a channel is already open or an attempt is in flight,
/// and applies the exponential connect backoff. The connect runs in its own
/// task so a slow or unreachable peer cannot stall the event loop. After a
/// successful handshake the channel task owns its map entry and the dial task
/// clears the peer's failure count. Credentials are reloaded per attempt, so a
/// re-enrollment applies without a restart.
async fn maybe_connect_coc(
    adapter: Arc<Adapter>,
    event: &ble::BleAdvEvent,
    psm: u16,
    ctx: &DialContext,
) {
    let address = event.address.clone();
    {
        if lock_or_recover(&ctx.channels).contains_key(&address) {
            lock_or_recover(&ctx.attempts).remove(&address);
            return;
        }
        // [FR-014] A hung attempt does not accumulate duplicates.
        if lock_or_recover(&ctx.inflight).contains(&address) {
            debug!(%address, "CoC connect already in flight; skipping the duplicate");
            return;
        }
    }

    let now = Instant::now();
    let previous = lock_or_recover(&ctx.attempts)
        .get(&address)
        .copied()
        .unwrap_or_default();
    if !dial_allowed(Some(&previous), now) {
        debug!(%address, "CoC connect is still backing off");
        return;
    }

    // [FR-010] The delay grows on each failure: start, doubling to the cap.
    let delay = dial_backoff(previous.failures, ctx.backoff_start, ctx.backoff_cap);
    {
        let mut attempts = lock_or_recover(&ctx.attempts);
        if attempts.len() >= ctx.peer_limit {
            attempts.clear();
        }
        attempts.insert(
            address.clone(),
            DialAttempt {
                failures: previous.failures.saturating_add(1),
                next_allowed: Some(now + delay),
            },
        );
    }
    lock_or_recover(&ctx.inflight).insert(address.clone());
    let inflight_guard = InflightGuard {
        address: address.clone(),
        inflight: ctx.inflight.clone(),
    };

    let address_type = event.address_type;
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let _inflight = inflight_guard;
        // Reload the credential store when preparing each attempt, so a key
        // replaced by re-enrollment is used on the next attempt without a
        // daemon restart.
        let credentials = handshake_credentials();

        let Ok(peer_address) = address.parse::<bluer::Address>() else {
            error!(address = %address, "Could not parse the phone address; skipping the dial");
            return;
        };

        // Pair only when the phone is not bonded. Pairing an existing bond
        // produces "Already Exists" noise and can race a healthy link.
        match adapter.device(peer_address) {
            Ok(device) => match device.is_paired().await {
                Ok(true) => debug!(address = %address, "BLE peer already paired; skipping pairing"),
                Ok(false) => {
                    info!(address = %address, "Attempting BLE pairing");
                    match tokio::time::timeout(PAIR_TIMEOUT, device.pair()).await {
                        Ok(Ok(())) => info!(address = %address, "BLE pairing successful"),
                        Ok(Err(error)) => {
                            debug!(address = %address, "BLE pairing failed: {error}")
                        }
                        Err(_) => warn!(
                            address = %address,
                            timeout = ?PAIR_TIMEOUT,
                            "BLE pairing timed out"
                        ),
                    }
                }
                Err(error) => debug!(
                    address = %address,
                    "Could not read the phone pairing state: {error}"
                ),
            },
            Err(error) => debug!(
                address = %address,
                "Could not resolve the phone device for pairing: {error}"
            ),
        }

        let channel = match ble::l2cap::connect_l2cap_coc(&address, address_type, psm).await {
            Ok(channel) => channel,
            Err(error) => {
                warn!(address = %address, psm, "BLE L2CAP CoC connect failed: {error:#}");
                return;
            }
        };
        // [FR-037] Verify socket connectivity and negotiated security before
        // starting the Samsung handshake; write readiness alone is insufficient.
        if !channel_ready_for_handshake(&channel, &address, psm) {
            return;
        }
        let mut channel = channel;
        info!(address = %address, psm, "BLE L2CAP CoC ready");

        let session_key = match credentials {
            Some(credentials) => {
                let handshake = match auth::handshake::AuthHandshake::new(
                    credentials.account_key,
                    credentials.bt_address,
                    credentials.revision,
                ) {
                    Ok(handshake) => handshake,
                    Err(error) => {
                        warn!(address = %address, "Could not start the Continuity handshake: {error}");
                        return;
                    }
                };
                match handshake
                    .authenticate(&mut channel.stream, HANDSHAKE_TIMEOUT)
                    .await
                {
                    Ok(session_key) => {
                        ctx.handshake_failures.store(0, Ordering::Relaxed);
                        // [FR-010] A successful handshake ends the peer's
                        // failure streak, so a later drop redials from a clean
                        // count instead of the stale one.
                        lock_or_recover(&ctx.attempts).remove(&address);
                        info!(address = %address, "Continuity account handshake complete");
                        session_key
                    }
                    Err(error) => {
                        // [FR-023] Bound the retries and escalate visibly when
                        // the certificate is likely rotated.
                        let failures = ctx.handshake_failures.fetch_add(1, Ordering::Relaxed) + 1;
                        warn!(
                            address = %address,
                            attempts = failures,
                            "Continuity account handshake failed: {error}"
                        );
                        if failures >= MAX_HANDSHAKE_FAILURES {
                            error!(
                                address = %address,
                                attempts = failures,
                                "Continuity handshake keeps failing; the stored certificate may \
                                 have rotated. Rerun `seuil setup --reauth`"
                            );
                        }
                        return;
                    }
                }
            }
            None => {
                warn!(address = %address, "L2CAP channel opened without authentication");
                return;
            }
        };

        // Hand the authenticated stream to the command-channel task. It sends
        // the ready event immediately so the phone routes Auto Switch requests
        // to this PC, then serves requests and responses.
        //
        // [FR-014] The sender is inserted before the task spawns, and the task
        // owns both map entries, so an immediate close leaves no stale sender.
        let (out_tx, out_rx) = mpsc::channel(8);
        {
            let mut channels = lock_or_recover(&ctx.channels);
            if channels.len() >= ctx.peer_limit {
                warn!(
                    limit = ctx.peer_limit,
                    "Command-channel map is at its cap; skipping a new peer"
                );
                return;
            }
            channels.insert(address.clone(), out_tx);
        }
        let guard = ChannelEntryGuard {
            address: address.clone(),
            channels: ctx.channels.clone(),
            tasks: ctx.channel_tasks.clone(),
            reports: ctx.reports.clone(),
        };
        // Report the channel before spawning its reader so an immediate close
        // can never be delivered ahead of its connected report.
        notify_channel_connected(&ctx.reports, address.clone());
        let peer = address.clone();
        let incoming = ctx.incoming.clone();
        let timeouts = ctx.timeouts;
        let task = tokio::spawn(async move {
            let _guard = guard;
            if let Err(error) = ble::coc_session::run_command_channel(
                channel.stream,
                session_key,
                peer.clone(),
                out_rx,
                incoming,
                timeouts,
            )
            .await
            {
                warn!(address = %peer, "Command channel ended: {error:#}");
            }
        });
        lock_or_recover(&ctx.channel_tasks).insert(address.clone(), task);
    });
}

fn channel_ready_for_handshake(
    channel: &ble::l2cap::L2capChannel,
    address: &str,
    psm: u16,
) -> bool {
    let readiness = channel.readiness();
    if let Err(failure) = readiness.check() {
        warn!(
            address = %address,
            psm,
            check = %failure,
            connected = readiness.connected,
            negotiated_security = ?readiness.negotiated_security,
            "CoC readiness check failed; not starting the Samsung handshake"
        );
        return false;
    }
    true
}

fn notify_channel_connected(reports: &mpsc::UnboundedSender<ChannelReport>, address: String) {
    if reports.send(ChannelReport::Connected { address }).is_err() {
        debug!("Coordinator report receiver is gone; channel-open report not delivered");
    }
}

/// Watches the Buds' BlueZ device and reports ownership observations.
///
/// [FR-031] The watcher only delivers observations. The coordinator decides
/// the desired type-3 record, local playback pause, dwell, and all transfers.
///
/// BlueZ's `Device1.Connected` is true for any link, including the LE link
/// Galaxy Buds open now and then to a bonded host. Only the audio-capable
/// BR/EDR link means this PC owns the Buds, so BlueZ 5.8x's
/// `Bearer.BREDR1.Connected` is preferred; older BlueZ falls back to
/// `Device1.Connected`.
async fn watch_buds_ownership(
    adapter: Arc<Adapter>,
    buds_address: bluer::Address,
    adv_id: u16,
    tx: mpsc::Sender<BudsObservation>,
) {
    use futures::StreamExt;

    let system_bus = zbus::Connection::system().await.ok();
    let bredr_path = bredr_bearer_path(adapter.name(), buds_address);

    let mut last: Option<bool> = None;
    loop {
        if let Some(bus) = &system_bus
            && let Some(proxy) = bredr_bearer_proxy(bus, &bredr_path).await
        {
            // Subscribe before the first read so no change is missed.
            let mut changes = proxy.receive_property_changed::<bool>("Connected").await;
            let connected = proxy
                .get_property::<bool>("Connected")
                .await
                .unwrap_or(false);
            if !publish_buds_observation(
                connected,
                &mut last,
                Some(&adapter),
                buds_address,
                adv_id,
                &tx,
            )
            .await
            {
                return;
            }
            while let Some(change) = changes.next().await {
                let Ok(connected) = change.get().await else {
                    continue;
                };
                if !publish_buds_observation(
                    connected,
                    &mut last,
                    Some(&adapter),
                    buds_address,
                    adv_id,
                    &tx,
                )
                .await
                {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }

        let device = match adapter.device(buds_address) {
            Ok(device) => device,
            Err(error) => {
                warn!(%buds_address, "Could not resolve the Buds device: {error}");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };

        let connected = device.is_connected().await.unwrap_or(false);
        if !publish_buds_observation(
            connected,
            &mut last,
            Some(&adapter),
            buds_address,
            adv_id,
            &tx,
        )
        .await
        {
            return;
        }

        let mut events = match device.events().await {
            Ok(events) => events,
            Err(error) => {
                warn!(%buds_address, "Could not watch the Buds device: {error}");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        while let Some(event) = events.next().await {
            if let bluer::DeviceEvent::PropertyChanged(bluer::DeviceProperty::Connected(connected)) =
                event
                && !publish_buds_observation(
                    connected,
                    &mut last,
                    Some(&adapter),
                    buds_address,
                    adv_id,
                    &tx,
                )
                .await
            {
                return;
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// Builds the BlueZ device object path for the Buds' BR/EDR bearer.
fn bredr_bearer_path(adapter_name: &str, buds_address: bluer::Address) -> String {
    format!(
        "/org/bluez/{}/dev_{}",
        adapter_name,
        buds_address.to_string().replace(':', "_")
    )
}

/// Reports an ownership change once to the coordinator observation channel.
async fn publish_buds_observation(
    connected: bool,
    last: &mut Option<bool>,
    adapter: Option<&Arc<Adapter>>,
    buds_address: bluer::Address,
    adv_id: u16,
    tx: &mpsc::Sender<BudsObservation>,
) -> bool {
    if *last == Some(connected) {
        return true;
    }
    *last = Some(connected);
    report_buds_observation(adapter, buds_address, adv_id, connected, tx).await
}

async fn report_buds_observation(
    adapter: Option<&Arc<Adapter>>,
    buds_address: bluer::Address,
    adv_id: u16,
    connected: bool,
    tx: &mpsc::Sender<BudsObservation>,
) -> bool {
    let record = connected.then_some(ble::BudsAdRecord {
        adv_id,
        flags: ble::BUDS_AD_FLAGS_CONNECTED,
    });
    let profile = if connected {
        read_buds_profile_ownership(adapter, buds_address).await
    } else {
        ProfileOwnershipObservation::none()
    };
    let reason = "bluez-connected-property";
    info!(%buds_address, connected, "Buds ownership changed; reporting the observation");
    tx.send(BudsObservation {
        connected,
        record,
        profile,
        reason,
    })
    .await
    .is_ok()
}

/// Refreshes Buds profile ownership and reports it to the coordinator.
async fn refresh_profile_ownership(
    adapter: Option<&Arc<Adapter>>,
    buds_address: Option<[u8; 6]>,
    coordinator: &mut HandoffCoordinator,
    reason: &str,
) -> ProfileOwnershipObservation {
    let (Some(adapter), Some(buds_address)) = (adapter, buds_address) else {
        return ProfileOwnershipObservation::none();
    };
    let buds_string = format_address(buds_address);
    let Ok(address) = buds_string.parse::<bluer::Address>() else {
        return ProfileOwnershipObservation::none();
    };
    let observation = read_buds_profile_ownership(Some(adapter), address).await;
    coordinator.observe_profile_ownership(observation, reason);
    coordinator.observe_route_readiness(observation.linux_holds_audio_profile(), reason);
    observation
}

fn profile_ownership_from_read(
    buds_address: bluer::Address,
    result: Result<BluezAudioProfileState, String>,
) -> ProfileOwnershipObservation {
    match result {
        Ok(state) => {
            ProfileOwnershipObservation::from_observations(true, state.linux_a2dp, state.linux_hfp)
        }
        Err(error) => {
            debug!(%buds_address, "Could not read Buds audio profile ownership: {error}");
            ProfileOwnershipObservation::from_observations(true, false, false)
        }
    }
}

/// A proxy for the Buds' BR/EDR bearer, when this BlueZ exposes one.
async fn bredr_bearer_proxy(bus: &zbus::Connection, path: &str) -> Option<zbus::Proxy<'static>> {
    let proxy = zbus::Proxy::new(bus, "org.bluez", path.to_owned(), "org.bluez.Bearer.BREDR1")
        .await
        .ok()?;
    proxy.get_property::<bool>("Connected").await.ok()?;
    Some(proxy)
}

/// Reads the Buds connection and actual BlueZ audio-profile ownership.
///
/// [FR-032] A generic BlueZ connection without MediaTransport1 audio transport
/// records remains a residual connection and does not block acquisition.
async fn read_buds_profile_ownership(
    adapter: Option<&Arc<Adapter>>,
    buds_address: bluer::Address,
) -> ProfileOwnershipObservation {
    let Some(adapter) = adapter else {
        return ProfileOwnershipObservation::none();
    };
    let connected = match adapter.device(buds_address) {
        Ok(device) => device.is_connected().await.unwrap_or(false),
        Err(_) => false,
    };
    if !connected {
        return ProfileOwnershipObservation::none();
    }
    let result = read_bluez_audio_profiles(&buds_address.to_string())
        .await
        .map_err(|error| format!("{error:#}"));
    profile_ownership_from_read(buds_address, result)
}

/// Observed BlueZ audio profile and HFP/SCO call transport state. [FR-032][FR-036]
#[derive(Debug, Clone, Copy, Default)]
struct BluezAudioProfileState {
    linux_a2dp: bool,
    linux_hfp: bool,
    hfp_call_active: bool,
}

/// Reports whether the Buds HFP/SCO call transport is currently active.
async fn read_buds_hfp_call_active(adapter: Option<&Arc<Adapter>>, buds_address: [u8; 6]) -> bool {
    let Some(adapter) = adapter else {
        return false;
    };
    let buds_string = format_address(buds_address);
    let Ok(address) = buds_string.parse::<bluer::Address>() else {
        return false;
    };
    let connected = match adapter.device(address) {
        Ok(device) => device.is_connected().await.unwrap_or(false),
        Err(_) => false,
    };
    if !connected {
        return false;
    }
    read_bluez_audio_profiles(&buds_string)
        .await
        .map(|state| state.hfp_call_active)
        .unwrap_or(false)
}

/// Reads BlueZ MediaTransport1 objects for a remote device address.
async fn read_bluez_audio_profiles(address: &str) -> Result<BluezAudioProfileState> {
    let connection = zbus::Connection::system()
        .await
        .context("connect to the system bus")?;
    let proxy = zbus::fdo::ObjectManagerProxy::builder(&connection)
        .destination("org.bluez")?
        .path("/")?
        .build()
        .await
        .context("create the BlueZ ObjectManager proxy")?;
    let objects = proxy
        .get_managed_objects()
        .await
        .context("read BlueZ managed objects")?;
    let device_suffix = format!("dev_{}", address.replace(':', "_").to_ascii_lowercase());
    let mut state = BluezAudioProfileState::default();
    for (_path, interfaces) in objects {
        let Some(properties) = interfaces
            .iter()
            .find(|(name, _)| name.as_ref() == "org.bluez.MediaTransport1")
            .map(|(_, properties)| properties)
        else {
            continue;
        };
        let Some(device_path) = properties.get("Device").and_then(owned_value_as_string) else {
            continue;
        };
        if !device_path.to_ascii_lowercase().ends_with(&device_suffix) {
            continue;
        }
        let Some(uuid) = properties.get("UUID").and_then(owned_value_as_string) else {
            continue;
        };
        let uuid = uuid.to_ascii_lowercase();
        let transport_state = properties
            .get("State")
            .and_then(owned_value_as_string)
            .map(|value| value.to_ascii_lowercase());
        if uuid == A2DP_SINK_UUID || uuid == A2DP_SOURCE_UUID {
            state.linux_a2dp = true;
        }
        if uuid == HFP_UUID || uuid == HFP_AG_UUID {
            state.linux_hfp = true;
            if transport_state
                .as_deref()
                .is_some_and(|value| matches!(value, "active" | "pending"))
            {
                state.hfp_call_active = true;
            }
        }
    }
    Ok(state)
}

/// Parses the connected BSSID from `iw dev` output.
fn parse_iw_connected_bssid(output: &str) -> Option<[u8; 6]> {
    for line in output.lines() {
        let Some(rest) = line.trim().strip_prefix("Connected to ") else {
            continue;
        };
        let address = rest.split_whitespace().next()?;
        if let Ok(bytes) = ble::coc_session::parse_address(address) {
            return Some(bytes);
        }
    }
    None
}

/// Reads the local Wi-Fi access point BSSID when a wireless interface is up.
async fn read_local_wifi_bssid() -> Option<[u8; 6]> {
    let output = tokio::process::Command::new("iw")
        .arg("dev")
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_iw_connected_bssid(&String::from_utf8_lossy(&output.stdout))
}

fn owned_value_as_string(value: &zbus::zvariant::OwnedValue) -> Option<String> {
    match &**value {
        zbus::zvariant::Value::Str(text) => Some(text.to_string()),
        zbus::zvariant::Value::ObjectPath(path) => Some(path.to_string()),
        _ => None,
    }
}

/// Finds a paired BlueZ device whose name mentions the Buds.
async fn discover_buds_address(adapter: &Arc<Adapter>) -> Option<String> {
    let addresses = adapter.device_addresses().await.ok()?;
    for address in addresses {
        let Ok(device) = adapter.device(address) else {
            continue;
        };
        let name = device.name().await.ok().flatten().unwrap_or_default();
        if name.to_ascii_lowercase().contains("buds") {
            info!(%address, name, "Discovered the Buds from BlueZ");
            return Some(address.to_string());
        }
    }
    warn!("No BlueZ device with \"Buds\" in its name; set buds_mac in config.toml");
    None
}

/// Lifecycle signal for the session supervisor.
#[derive(Debug)]
enum LifecycleEvent {
    /// logind is preparing to suspend.
    Suspend,
    /// logind finished resuming.
    Resume,
    /// The adapter reported `Powered=false`.
    PoweredOff,
    /// The adapter reported `Powered=true`.
    PoweredOn,
    /// The D-Bus adapter watch died (bluetoothd restart or adapter removal).
    AdapterLost,
    /// A replacement adapter was acquired after a bus restart.
    AdapterAvailable(Arc<Adapter>),
}

/// Re-acquires the Bluetooth session and adapter after a bluetoothd restart.
///
/// [FR-023] Used by the supervisor's capped-backoff loop, which keeps the
/// recovery inside NFR-004's 60-second bound.
async fn reacquire_adapter(name: &str) -> Result<Arc<Adapter>> {
    let (_, adapter) = open_adapter(name).await?;
    Ok(Arc::new(adapter))
}

/// Opens a Bluetooth session and powers the named adapter on.
async fn open_adapter(name: &str) -> Result<(bluer::Session, Adapter)> {
    let session = bluer::Session::new()
        .await
        .context("open a Bluetooth session")?;
    let adapter = session
        .adapter(name)
        .with_context(|| format!("resolve Bluetooth adapter {name}"))?;
    adapter
        .set_powered(true)
        .await
        .context("power the Bluetooth adapter on")?;
    Ok((session, adapter))
}

/// Acquires the Bluetooth session and adapter at startup, waiting for BlueZ.
///
/// [FR-003] A unit that starts before bluetoothd retries the session, adapter
/// resolution, and power-on with the supervisor's capped backoff (1 s doubling
/// to 60 s) instead of exiting on the first failure. The loop stays inside
/// NFR-004's 60-second bound and then returns the last error so the unit's
/// `Restart=on-failure` continues the wait.
async fn acquire_startup_adapter(name: &str) -> Result<(bluer::Session, Adapter)> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut delay = Duration::from_secs(1);
    loop {
        match open_adapter(name).await {
            Ok(adapter) => return Ok(adapter),
            Err(error) => {
                if Instant::now() >= deadline {
                    error!("Bluetooth adapter {name} did not become available within 60 s");
                    return Err(error.context(format!(
                        "Bluetooth adapter {name} did not become available within 60 s"
                    )));
                }
                warn!("Bluetooth is not ready yet ({error:#}); retrying in {delay:?}");
            }
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(60));
    }
}

/// Watches logind `PrepareForSleep` and the adapter `Powered` property.
///
/// [FR-009] A failed logind or adapter watch degrades with a warning instead of
/// stopping the daemon.
fn start_lifecycle_supervisor(
    adapter_name: String,
    adapter: Arc<Adapter>,
) -> mpsc::Receiver<LifecycleEvent> {
    let (tx, rx) = mpsc::channel(8);

    // logind: PrepareForSleep(true) precedes suspend, (false) follows resume.
    let sleep_tx = tx.clone();
    tokio::spawn(async move {
        let connection = match zbus::Connection::system().await {
            Ok(connection) => connection,
            Err(error) => {
                warn!("logind is unavailable; suspend teardown is disabled: {error}");
                return;
            }
        };
        let rule = match zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.login1.Manager")
            .and_then(|builder| builder.member("PrepareForSleep"))
        {
            Ok(builder) => builder.build(),
            Err(error) => {
                warn!("Could not build the logind sleep match rule: {error}");
                return;
            }
        };
        let mut stream = match zbus::MessageStream::for_match_rule(rule, &connection, Some(8)).await
        {
            Ok(stream) => stream,
            Err(error) => {
                warn!("Could not watch logind PrepareForSleep: {error}");
                return;
            }
        };
        while let Some(message) = stream.next().await {
            let start = match message.and_then(|message| message.body().deserialize::<(bool,)>()) {
                Ok((start,)) => start,
                Err(error) => {
                    warn!("Ignoring a malformed logind sleep signal: {error}");
                    continue;
                }
            };
            let event = if start {
                LifecycleEvent::Suspend
            } else {
                LifecycleEvent::Resume
            };
            if sleep_tx.send(event).await.is_err() {
                return;
            }
        }
    });

    // Adapter power and bus watcher.
    tokio::spawn(async move {
        let mut current = adapter;
        loop {
            match current.events().await {
                Ok(mut events) => {
                    while let Some(event) = events.next().await {
                        if let bluer::AdapterEvent::PropertyChanged(
                            bluer::AdapterProperty::Powered(powered),
                        ) = event
                        {
                            let lifecycle = if powered {
                                LifecycleEvent::PoweredOn
                            } else {
                                LifecycleEvent::PoweredOff
                            };
                            if tx.send(lifecycle).await.is_err() {
                                return;
                            }
                        }
                    }
                    warn!("Adapter event stream ended; re-acquiring the Bluetooth session");
                }
                Err(error) => warn!("Could not watch the adapter power state: {error}"),
            }

            if tx.send(LifecycleEvent::AdapterLost).await.is_err() {
                return;
            }

            let mut delay = Duration::from_secs(1);
            loop {
                tokio::time::sleep(delay).await;
                match reacquire_adapter(&adapter_name).await {
                    Ok(adapter) => {
                        info!("Bluetooth session re-acquired");
                        if tx
                            .send(LifecycleEvent::AdapterAvailable(adapter.clone()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                        current = adapter;
                        break;
                    }
                    Err(error) => {
                        warn!("Bluetooth re-acquisition failed ({error:#}); retrying in {delay:?}");
                        delay = (delay * 2).min(Duration::from_secs(60));
                    }
                }
            }
        }
    });

    rx
}

/// Supervised transport sessions: scan, advertiser, and ownership watch.
///
/// [FR-009] Each start bumps the epoch and first tears down any leftover
/// session, so repeated sleep/wake cycles converge to exactly one of each.
struct TransportSessions {
    adapter: Arc<Adapter>,
    ble_tx: mpsc::Sender<ble::BleAdvEvent>,
    fingerprint: Option<Vec<u8>>,
    peer_limit: usize,
    buds_address: Option<[u8; 6]>,
    channels: CommandChannels,
    channel_tasks: ChannelTasks,
    buds_obs_tx: mpsc::Sender<BudsObservation>,
    advertiser_exit_tx: mpsc::Sender<(u64, ble::AdvertiserExit)>,
    epoch: u64,
    scan: Option<JoinHandle<()>>,
    advertiser: Option<(JoinHandle<()>, mpsc::Sender<ble::AdvUpdate>)>,
    advertiser_status: ble::SharedAdvertiserSnapshot,
    ownership: Option<JoinHandle<()>>,
}

impl TransportSessions {
    #[allow(clippy::too_many_arguments)]
    fn new(
        adapter: Arc<Adapter>,
        ble_tx: mpsc::Sender<ble::BleAdvEvent>,
        fingerprint: Option<Vec<u8>>,
        peer_limit: usize,
        buds_address: Option<[u8; 6]>,
        channels: CommandChannels,
        channel_tasks: ChannelTasks,
        buds_obs_tx: mpsc::Sender<BudsObservation>,
        advertiser_exit_tx: mpsc::Sender<(u64, ble::AdvertiserExit)>,
    ) -> Self {
        Self {
            adapter,
            ble_tx,
            fingerprint,
            peer_limit,
            buds_address,
            channels,
            channel_tasks,
            buds_obs_tx,
            advertiser_exit_tx,
            epoch: 0,
            scan: None,
            advertiser: None,
            advertiser_status: Arc::new(std::sync::Mutex::new(ble::AdvertiserSnapshot::default())),
            ownership: None,
        }
    }

    /// Sender for audio and Buds advertisement updates, when advertising runs.
    fn advertiser_sender(&self) -> Option<mpsc::Sender<ble::AdvUpdate>> {
        self.advertiser.as_ref().map(|(_, sender)| sender.clone())
    }

    /// Latest advertiser runtime snapshot for diagnostics.
    fn advertiser_snapshot(&self) -> ble::AdvertiserSnapshot {
        self.advertiser_status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Replaces the adapter after a Bluetooth session re-acquisition.
    fn replace_adapter(&mut self, adapter: Arc<Adapter>) {
        self.adapter = adapter;
    }

    /// Starts exactly one scan, advertiser, and ownership watcher.
    async fn start(&mut self) -> Result<()> {
        self.stop().await;
        self.epoch = self.epoch.wrapping_add(1);
        let keys = ble::scanning_keys(self.fingerprint.as_deref());
        self.scan = Some(
            ble::start_ble_scan(
                self.adapter.clone(),
                self.ble_tx.clone(),
                keys,
                self.peer_limit,
            )
            .await?,
        );
        self.advertiser = self.spawn_advertiser();
        self.ownership = self.spawn_ownership();
        info!(epoch = self.epoch, "Transport sessions started");
        Ok(())
    }

    /// Registers the MCF advertisement for the enrolled account.
    fn spawn_advertiser(&self) -> Option<(JoinHandle<()>, mpsc::Sender<ble::AdvUpdate>)> {
        let Some(fingerprint) = self.fingerprint.clone() else {
            warn!("No account fingerprint available; BLE advertisement is disabled");
            return None;
        };
        let key_derivation = auth::ble_keys::BleKeyDerivation::new(fingerprint);
        let (tx, rx) = mpsc::channel::<ble::AdvUpdate>(8);
        let adapter = self.adapter.clone();
        let epoch = self.epoch;
        let exit_tx = self.advertiser_exit_tx.clone();
        let advertiser_status = self.advertiser_status.clone();
        let task = tokio::spawn(async move {
            let backend = ble::BlueZAdvertisementBackend::new(adapter);
            if let Err(exit) = ble::advertiser_task_with_status(
                backend,
                key_derivation,
                rx,
                Some(advertiser_status),
            )
            .await
            {
                error!(epoch, %exit, "BLE advertiser stopped");
                if exit_tx.send((epoch, exit)).await.is_err() {
                    debug!(epoch, "BLE advertiser exit observer dropped");
                }
            }
        });
        Some((task, tx))
    }

    /// Reports Buds ownership observations to the coordinator.
    fn spawn_ownership(&self) -> Option<JoinHandle<()>> {
        let buds_address = self.buds_address?;
        let tx = self.buds_obs_tx.clone();
        let adapter = self.adapter.clone();
        let epoch = self.epoch;
        let buds_string = format!(
            "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            buds_address[0],
            buds_address[1],
            buds_address[2],
            buds_address[3],
            buds_address[4],
            buds_address[5]
        );
        Some(tokio::spawn(async move {
            let Ok(buds_device) = buds_string.parse() else {
                warn!(
                    %buds_string,
                    epoch,
                    "Could not parse the Buds address for ownership tracking"
                );
                return;
            };
            watch_buds_ownership(
                adapter,
                buds_device,
                ble::coc_session::advertisement_id(buds_address),
                tx,
            )
            .await;
        }))
    }

    /// Tears down every session and command channel.
    async fn stop(&mut self) {
        if let Some(task) = self.scan.take() {
            task.abort();
            let _ = task.await;
        }
        if let Some((task, _)) = self.advertiser.take() {
            // Abort-and-join drops the advertisement handle, which unregisters
            // the advertisement before a restart.
            task.abort();
            let _ = task.await;
        }
        if let Some(task) = self.ownership.take() {
            task.abort();
            let _ = task.await;
        }
        // The aborted scan task dropped its discovery stream, which stops the
        // BlueZ discovery session before a restart re-applies the filter.

        let tasks: Vec<JoinHandle<()>> = lock_or_recover(&self.channel_tasks)
            .drain()
            .map(|(_, task)| task)
            .collect();
        lock_or_recover(&self.channels).clear();
        for task in tasks {
            task.abort();
            let _ = task.await;
        }
    }
}

/// Restarts the transport sessions with capped backoff for up to 60 seconds.
///
/// [FR-009] Keeps the recovery inside NFR-004's bound after a wake or a
/// bluetoothd restart even when the first restart attempt races BlueZ.
async fn restart_transport_with_backoff(transport: &mut TransportSessions) -> bool {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut delay = Duration::from_secs(1);
    loop {
        match transport.start().await {
            Ok(()) => return true,
            Err(error) => {
                warn!("Could not start the transport sessions ({error:#}); retrying in {delay:?}");
            }
        }
        if Instant::now() >= deadline {
            error!("Transport sessions did not restart within 60 s");
            return false;
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(60));
    }
}

/// Executes coordinator effects in order and reports results back.
///
/// [FR-031] Effects are transport rendering and reporting work; the coordinator
/// decides every subsequent transfer step from the reported results.
async fn run_effects(
    effects: Vec<CoordinatorEffect>,
    ctx: &EffectContext,
    coordinator: &mut HandoffCoordinator,
) {
    let mut queue: VecDeque<CoordinatorEffect> = effects.into();
    while let Some(effect) = queue.pop_front() {
        match effect {
            CoordinatorEffect::AdvertiseAudio(state) => {
                // Track playback even while advertising is torn down.
                ctx.local_playback
                    .store(matches!(state, AudioState::Streaming), Ordering::Relaxed);
                if let Some(tx) = &ctx.advertiser
                    && tx.send(ble::AdvUpdate::Audio(state)).await.is_err()
                {
                    warn!(
                        ?state,
                        "BLE advertiser is not running; audio state not rendered"
                    );
                }
            }
            CoordinatorEffect::AdvertiseBuds(record) => {
                if let Some(tx) = &ctx.advertiser
                    && tx.send(ble::AdvUpdate::Buds(record)).await.is_err()
                {
                    warn!(
                        owned = record.is_some(),
                        "BLE advertiser is not running; Buds ownership record not rendered"
                    );
                }
            }
            CoordinatorEffect::StateAction(action) => {
                let yield_to_phone = action == HandoffAction::YieldToPhone;
                handle_action(
                    action,
                    &ctx.dry_run,
                    &ctx.spp_tx,
                    ctx.adapter.as_ref(),
                    ctx.buds_address,
                )
                .await;
                if yield_to_phone && !ctx.dry_run {
                    let _ = refresh_profile_ownership(
                        ctx.adapter.as_ref(),
                        ctx.buds_address,
                        coordinator,
                        "yield-to-phone",
                    )
                    .await;
                    coordinator.observe_route_readiness(false, "yield-to-phone");
                }
            }
            CoordinatorEffect::SendSwitchRequest {
                exchange_id,
                adv_id,
                address,
                reason,
            } => {
                let delivered = dispatch_switch_request(
                    ctx.adapter.as_ref(),
                    ctx.command_channels.clone(),
                    adv_id,
                    address,
                    reason,
                )
                .await;
                coordinator.report_switch_request_delivery(exchange_id, delivered);
            }
            CoordinatorEffect::PullA2dp => {
                let success = match (ctx.buds_address, ctx.adapter.as_ref()) {
                    (Some(address), Some(adapter)) => pull_a2dp(adapter, address).await,
                    (None, _) => {
                        warn!("No Buds address is configured; the A2DP pull cannot run");
                        false
                    }
                    (_, None) => {
                        warn!("No Bluetooth adapter is available; the A2DP pull cannot run");
                        false
                    }
                };
                let route_ready = route_ready_after_pull(ctx, coordinator, success).await;
                coordinator.report_a2dp_pull_result_with_route(success, route_ready);
            }
            CoordinatorEffect::BeginRelease { release_id, .. } => {
                let paused = pause_media_verified().await;
                for next in coordinator.report_release_pause(release_id, paused) {
                    queue.push_back(next);
                }
                let torn_down = match (ctx.buds_address, ctx.adapter.as_ref()) {
                    (Some(address), Some(adapter)) => {
                        teardown_buds_profiles(adapter, address).await
                    }
                    (None, _) => {
                        warn!(
                            "No Buds address is configured; cannot release the local audio links"
                        );
                        false
                    }
                    (_, None) => {
                        warn!("No Bluetooth adapter is available; cannot release the Buds links");
                        false
                    }
                };
                refresh_after_teardown(ctx, coordinator, torn_down).await;
                coordinator.observe_route_readiness(
                    false,
                    if torn_down {
                        "profiles-torn-down"
                    } else {
                        "profiles-teardown-incomplete"
                    },
                );
                for next in coordinator.report_release_teardown(release_id, torn_down) {
                    queue.push_back(next);
                }
            }
            CoordinatorEffect::SendSwitchResponse {
                result,
                adv_id,
                address,
            } => {
                let response = ble::coc_session::CommandRequest::SwitchResponse {
                    result,
                    adv_id,
                    address,
                };
                let sender = ctx
                    .response_peer
                    .as_ref()
                    .and_then(|peer| lock_or_recover(&ctx.command_channels).get(peer).cloned());
                match sender {
                    Some(sender) => {
                        if sender.send(response).await.is_err() {
                            warn!("Command channel closed while acknowledging the handoff");
                        }
                    }
                    None => warn!("No phone command channel is open to acknowledge the handoff"),
                }
            }
            CoordinatorEffect::PauseLocalPlayback => {
                if ctx.local_playback.swap(false, Ordering::Relaxed) {
                    info!("Buds left Linux; pausing local media to reset the playback edge");
                    if let Err(error) = media::MprisController::pause_all().await {
                        warn!("Could not pause MPRIS players after the Buds left: {error}");
                    }
                }
            }
        }
    }
}

async fn route_ready_after_pull(
    ctx: &EffectContext,
    coordinator: &mut HandoffCoordinator,
    success: bool,
) -> bool {
    if !success {
        return false;
    }
    let ready = refresh_profile_ownership(
        ctx.adapter.as_ref(),
        ctx.buds_address,
        coordinator,
        "a2dp-pull",
    )
    .await
    .linux_holds_audio_profile();
    if ready && let Some(address) = ctx.buds_address {
        let record = ble::BudsAdRecord {
            adv_id: ble::coc_session::advertisement_id(address),
            flags: ble::BUDS_AD_FLAGS_CONNECTED,
        };
        let effects = coordinator.advertise_buds_record(record, "a2dp-pull");
        send_buds_advertisement(ctx, effects).await;
    }
    ready
}

async fn send_buds_advertisement(ctx: &EffectContext, effects: Vec<CoordinatorEffect>) {
    for effect in effects {
        if let CoordinatorEffect::AdvertiseBuds(record) = effect
            && let Some(tx) = &ctx.advertiser
            && tx.send(ble::AdvUpdate::Buds(record)).await.is_err()
        {
            warn!(
                owned = record.is_some(),
                "BLE advertiser is not running; Buds ownership record not rendered"
            );
        }
    }
}

async fn refresh_after_teardown(
    ctx: &EffectContext,
    coordinator: &mut HandoffCoordinator,
    torn_down: bool,
) {
    if torn_down {
        let ownership = refresh_profile_ownership(
            ctx.adapter.as_ref(),
            ctx.buds_address,
            coordinator,
            "profiles-torn-down",
        )
        .await;
        if !ownership.linux_holds_audio_profile() {
            let effects = coordinator.clear_advertised_buds("profiles-torn-down");
            send_buds_advertisement(ctx, effects).await;
        }
    }
}

async fn handle_action(
    action: HandoffAction,
    dry_run: &bool,
    spp: &mpsc::Sender<rfcomm::SppCommand>,
    adapter: Option<&Arc<Adapter>>,
    buds_address: Option<[u8; 6]>,
) {
    if *dry_run {
        info!("[DRY RUN] Would execute action: {:?}", action);
        return;
    }

    match action {
        HandoffAction::YieldToPhone => {
            info!("=== HANDOFF: Yielding to Phone ===");
            // [FR-019] Verify the pause and complete the Buds profile teardown
            // before the phone is told the Buds are free.
            let paused = pause_media_verified().await;
            if !paused {
                warn!("Local playback did not pause cleanly; releasing the Buds anyway");
            }
            match (adapter, buds_address) {
                (Some(adapter), Some(address)) => {
                    if teardown_buds_profiles(adapter, address).await {
                        debug!("Buds A2DP and HFP links released");
                    } else {
                        warn!("Buds profile teardown was incomplete");
                    }
                }
                (None, _) => {
                    warn!("No Bluetooth adapter is available; cannot release the Buds links")
                }
                (_, None) => {
                    warn!("No Buds address is configured; cannot release the local audio links")
                }
            }
            // [FR-013] The yield path delivers SET_SEAMLESS_CONNECTION over SPP.
            send_seamless(spp, true).await;
            info!("Phone should now connect to Buds");
        }
        HandoffAction::ClaimBuds => {
            info!("=== HANDOFF: Linux requested the Buds ===");
            debug!("The phone's BudsSwitchResponse triggers the A2DP pull to Linux");
        }
        HandoffAction::PhoneReady => {
            info!("Phone is ready for Linux to take over");
            // Connect A2DP
        }
        HandoffAction::SetSeamless(enable) => {
            info!("Setting seamless connection on Buds: {}", enable);
            send_seamless(spp, enable).await;
        }
        HandoffAction::SendHandoffCommand(data) => {
            // [FR-013] Phone-directed commands stay on the BLE CoC; SPP carries
            // Buds opcodes only, so this payload is not written to the Buds.
            debug!(
                bytes = data.len(),
                "Phone-directed handoff command stays on the BLE CoC"
            );
        }
    }
}

/// Sends one SET_SEAMLESS_CONNECTION opcode to the Buds over SPP.
async fn send_seamless(spp: &mpsc::Sender<rfcomm::SppCommand>, enable: bool) {
    if spp
        .send(rfcomm::SppCommand::SetSeamlessConnection { enable })
        .await
        .is_err()
    {
        warn!("The Buds SPP session is not running; SET_SEAMLESS_CONNECTION was dropped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_attempt_is_allowed() {
        assert!(dial_allowed(None, Instant::now()));
    }

    #[test]
    fn attempt_before_the_backoff_is_rejected() {
        let now = Instant::now();
        let start = Duration::from_secs(1);
        let cap = Duration::from_secs(60);
        let attempt = DialAttempt {
            failures: 1,
            next_allowed: Some(now + dial_backoff(1, start, cap)),
        };
        assert!(!dial_allowed(Some(&attempt), now));
    }

    #[test]
    fn attempt_after_the_backoff_is_allowed() {
        let now = Instant::now();
        let attempt = DialAttempt {
            failures: 1,
            next_allowed: Some(now - Duration::from_millis(1)),
        };
        assert!(dial_allowed(Some(&attempt), now));
    }

    #[test]
    fn backoff_doubles_from_one_second_to_the_cap() {
        let start = Duration::from_secs(1);
        let cap = Duration::from_secs(60);
        assert_eq!(dial_backoff(0, start, cap), Duration::from_secs(1));
        assert_eq!(dial_backoff(1, start, cap), Duration::from_secs(2));
        assert_eq!(dial_backoff(2, start, cap), Duration::from_secs(4));
        assert_eq!(dial_backoff(3, start, cap), Duration::from_secs(8));
        assert_eq!(dial_backoff(10, start, cap), Duration::from_secs(60));
        assert_eq!(dial_backoff(100, start, cap), Duration::from_secs(60));
    }

    #[test]
    fn dwell_suppresses_requests_inside_the_window() {
        let now = Instant::now();
        let dwell = Duration::from_secs(10);
        let state = handoff::SwitchState {
            last_request: Some(now - Duration::from_secs(5)),
            call: handoff::CallGuard::default(),
        };
        assert!(!state.dwell_elapsed(now, dwell));
        assert!(!state.may_request(now, dwell, handoff::SwitchReason::Media));
    }

    #[test]
    fn dwell_allows_requests_at_or_past_the_window() {
        let now = Instant::now();
        let dwell = Duration::from_secs(10);
        let state = handoff::SwitchState {
            last_request: Some(now - dwell),
            call: handoff::CallGuard::default(),
        };
        assert!(state.dwell_elapsed(now, dwell));
        assert!(state.may_request(now, dwell, handoff::SwitchReason::Media));
    }

    #[test]
    fn an_hfp_call_blocks_media_requests_but_not_call_requests() {
        let now = Instant::now();
        let dwell = Duration::from_secs(10);
        let mut state = handoff::SwitchState {
            last_request: Some(now - dwell),
            call: handoff::CallGuard::default(),
        };
        state.call.call_started();
        assert!(!state.may_request(now, dwell, handoff::SwitchReason::Media));
        assert!(state.may_request(now, dwell, handoff::SwitchReason::Call));
    }

    #[test]
    fn a_media_response_does_not_clear_a_call_guard() {
        let now = Instant::now();
        let mut state = handoff::SwitchState {
            last_request: Some(now - Duration::from_secs(10)),
            call: handoff::CallGuard::default(),
        };
        state.call.call_started();
        state
            .call
            .expect_call_response(0x1234, [1, 2, 3, 4, 5, 6], now);
        assert_eq!(
            state.call.on_response(0x5678, [1, 2, 3, 4, 5, 6], now),
            handoff::SwitchReason::Media
        );
        assert!(!state.may_request(now, Duration::from_secs(10), handoff::SwitchReason::Media));
    }

    fn test_coordinator() -> HandoffCoordinator {
        HandoffCoordinator::new(
            HandoffConfig {
                phone_address: "AA:BB:CC:DD:EE:01".to_string(),
                buds_address: "11:22:33:44:55:66".to_string(),
                auto_switch_enabled: true,
                priority: DevicePriority::FirstComeFirstServed,
            },
            Duration::from_secs(10),
        )
    }

    fn test_adv_event(
        address: &str,
        device_type: protocol::DeviceType,
        audio_state: AudioState,
        context: Option<protocol::DeviceContext>,
    ) -> ble::BleAdvEvent {
        ble::BleAdvEvent {
            address: address.to_string(),
            address_type: bluer::AddressType::LePublic,
            rssi: -60,
            header: protocol::BleHeader {
                version: protocol::BleHeader::EXPECTED_VERSION,
                subtype: protocol::BleHeader::EXPECTED_SUBTYPE,
                flags: protocol::BleHeader::FLAG_EXTENDED_ADV,
            },
            device_type,
            context,
            audio_state,
            coc_psm: None,
            raw_data: Vec::new(),
        }
    }

    fn test_effect_context() -> (
        EffectContext,
        mpsc::Receiver<ble::AdvUpdate>,
        mpsc::Receiver<rfcomm::SppCommand>,
    ) {
        let (spp_tx, spp_rx) = mpsc::channel(4);
        let (adv_tx, adv_rx) = mpsc::channel(8);
        (
            EffectContext {
                adapter: None,
                buds_address: None,
                spp_tx,
                command_channels: Arc::new(std::sync::Mutex::new(HashMap::new())),
                advertiser: Some(adv_tx),
                local_playback: Arc::new(AtomicBool::new(false)),
                dry_run: true,
                response_peer: None,
            },
            adv_rx,
            spp_rx,
        )
    }

    #[test]
    fn formatting_media_and_iw_helpers_match_expected_values() {
        assert_eq!(
            format_address([0x00, 0x01, 0xAB, 0xCD, 0x9D, 0xFF]),
            "00:01:AB:CD:9D:FF"
        );
        let started = media::MediaEvent::AudioStarted {
            stream_name: "game".to_string(),
        };
        let stopped = media::MediaEvent::AudioStopped {
            stream_name: "game".to_string(),
        };
        let playing = media::MediaEvent::PlayerStateChanged {
            player_name: "player".to_string(),
            playing: true,
        };
        assert!(is_playback_start(&started));
        assert!(!is_playback_start(&stopped));
        assert!(!is_playback_start(&playing));
        assert_eq!(media_observation(&started), MediaObservation::AudioStarted);
        assert_eq!(media_observation(&stopped), MediaObservation::AudioStopped);
        assert_eq!(
            media_observation(&playing),
            MediaObservation::PlayerPlaying(true)
        );
        let iw_output = "phy#0\nInterface wlan0\n\tConnected to AA:BB:CC:DD:EE:FF (on wlan0)\n";
        assert_eq!(
            parse_iw_connected_bssid(iw_output),
            Some([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF])
        );
        assert_eq!(parse_iw_connected_bssid("Interface wlan0\n"), None);
    }

    #[test]
    fn peer_network_observation_compares_transmitted_and_bssid_aps() {
        let context = protocol::DeviceContext {
            coc: 0x0080,
            device_state: 0,
            notification_state: 0x04,
            features: 0,
            audio_playback: Some(0x5A),
        };
        let event = test_adv_event(
            "AA:BB:CC:DD:EE:01",
            protocol::DeviceType::Phone,
            AudioState::Disconnected,
            Some(context),
        );
        let observation = peer_network_observation(&event, None).expect("peer metadata");
        assert_eq!(observation.network_status, 0x04);
        assert!(observation.wifi_associated);
        assert_eq!(observation.access_point, Some(0x5A));
        assert_eq!(observation.same_access_point, None);

        let matching = [0x5A, 0, 0, 0, 0, 0];
        assert_eq!(
            peer_network_observation(&event, Some(matching))
                .and_then(|observation| observation.same_access_point),
            Some(true)
        );
        let differing = [0, 0, 0, 0, 0, 1];
        assert_eq!(
            peer_network_observation(&event, Some(differing))
                .and_then(|observation| observation.same_access_point),
            Some(false)
        );
        let earbud = test_adv_event(
            "11:22:33:44:55:66",
            protocol::DeviceType::Buds,
            AudioState::Idle,
            None,
        );
        assert!(peer_network_observation(&earbud, None).is_none());
    }

    #[test]
    fn hfp_call_state_transition_emits_only_on_changes() {
        let mut previous = None;
        assert_eq!(next_hfp_call_observation(&mut previous, false), None);
        assert_eq!(previous, Some(false));
        assert_eq!(next_hfp_call_observation(&mut previous, false), None);
        assert_eq!(
            next_hfp_call_observation(&mut previous, true),
            Some(CallStateObservation::Active)
        );
        assert_eq!(next_hfp_call_observation(&mut previous, true), None);
        assert_eq!(
            next_hfp_call_observation(&mut previous, false),
            Some(CallStateObservation::Inactive)
        );
        let mut first_active = None;
        assert_eq!(
            next_hfp_call_observation(&mut first_active, true),
            Some(CallStateObservation::Active)
        );
    }

    #[test]
    fn coordinator_wiring_helpers_handle_reports_and_observations() {
        let now = Instant::now();
        let mut coordinator = test_coordinator();
        let closed = ChannelReport::Closed {
            address: "AA:BB:CC:DD:EE:01".to_string(),
        };
        assert!(apply_channel_report(&mut coordinator, &closed, false, now).is_empty());
        let connected = ChannelReport::Connected {
            address: "AA:BB:CC:DD:EE:01".to_string(),
        };
        assert!(apply_channel_report(&mut coordinator, &connected, false, now).is_empty());
        let effects = apply_channel_report(&mut coordinator, &connected, true, now);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, CoordinatorEffect::SendSwitchRequest { .. }))
        );
        assert!(coordinator.pending_exchange().is_some());
        let _ = apply_channel_report(&mut coordinator, &closed, false, now);
        assert!(coordinator.pending_exchange().is_none());

        let request = ble::coc_session::IncomingCommand::BudsSwitchRequest {
            adv_id: 0x1234,
            address: [1, 2, 3, 4, 5, 6],
            reason: ble::coc_session::REASON_MEDIA,
        };
        let effects = apply_incoming_command(&mut coordinator, "peer", request, now);
        assert!(matches!(
            effects.as_slice(),
            [CoordinatorEffect::BeginRelease { .. }]
        ));
        let response = ble::coc_session::IncomingCommand::BudsSwitchResponse {
            result: 1,
            adv_id: 0x1234,
            address: [1, 2, 3, 4, 5, 6],
        };
        assert!(apply_incoming_command(&mut coordinator, "peer", response, now).is_empty());

        let observation = BudsObservation {
            connected: false,
            record: None,
            profile: ProfileOwnershipObservation::linux_a2dp(),
            reason: "test",
        };
        let effects = apply_buds_observation(&mut coordinator, observation, now);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, CoordinatorEffect::PauseLocalPlayback))
        );
        assert_eq!(
            coordinator.last_ownership_record(),
            Some("profile-ownership owner=linux reason=test")
        );
    }

    #[tokio::test]
    async fn dispatch_and_cleanup_helpers_report_results() {
        let channels: CommandChannels = Arc::new(std::sync::Mutex::new(HashMap::new()));
        assert!(
            !dispatch_switch_request(
                None,
                channels.clone(),
                1,
                [1, 2, 3, 4, 5, 6],
                ble::coc_session::REASON_MEDIA,
            )
            .await
        );
        let (tx, _rx) = mpsc::channel(1);
        lock_or_recover(&channels).insert("peer".to_string(), tx);
        assert!(
            !dispatch_switch_request(
                None,
                channels,
                2,
                [1, 2, 3, 4, 5, 6],
                ble::coc_session::REASON_CALL,
            )
            .await
        );

        let (spp_tx, _spp_rx) = mpsc::channel(1);
        handle_action(
            HandoffAction::YieldToPhone,
            &true,
            &spp_tx,
            None,
            Some([1, 2, 3, 4, 5, 6]),
        )
        .await;

        let map_channels: CommandChannels = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let (sender, _receiver) = mpsc::channel(1);
        lock_or_recover(&map_channels).insert("peer".to_string(), sender);
        let tasks: ChannelTasks = Arc::new(std::sync::Mutex::new(HashMap::new()));
        lock_or_recover(&tasks).insert("peer".to_string(), tokio::spawn(async {}));
        let (reports_tx, mut reports_rx) = mpsc::unbounded_channel();
        drop(ChannelEntryGuard {
            address: "peer".to_string(),
            channels: map_channels.clone(),
            tasks: tasks.clone(),
            reports: reports_tx,
        });
        assert!(lock_or_recover(&map_channels).is_empty());
        assert!(lock_or_recover(&tasks).is_empty());
        assert!(matches!(
            reports_rx.try_recv(),
            Ok(ChannelReport::Closed { .. })
        ));

        let inflight: Arc<std::sync::Mutex<HashSet<String>>> =
            Arc::new(std::sync::Mutex::new(HashSet::new()));
        lock_or_recover(&inflight).insert("peer".to_string());
        drop(InflightGuard {
            address: "peer".to_string(),
            inflight,
        });
    }

    #[tokio::test]
    async fn run_effects_renders_and_reports_without_hardware() {
        let now = Instant::now();
        let mut coordinator = test_coordinator();
        let release = coordinator.on_phone_switch_request(
            0x1234,
            [1, 2, 3, 4, 5, 6],
            ble::coc_session::REASON_MEDIA,
            now,
        );
        let release_id = match release.as_slice() {
            [CoordinatorEffect::BeginRelease { release_id, .. }] => *release_id,
            other => panic!("expected BeginRelease, got {other:?}"),
        };

        let (mut ctx, mut adv_rx, _spp_rx) = test_effect_context();
        let (response_tx, mut response_rx) = mpsc::channel(4);
        lock_or_recover(&ctx.command_channels).insert("peer".to_string(), response_tx);
        ctx.response_peer = Some("peer".to_string());

        let effects = vec![
            CoordinatorEffect::PauseLocalPlayback,
            CoordinatorEffect::AdvertiseAudio(AudioState::Streaming),
            CoordinatorEffect::AdvertiseBuds(Some(ble::BudsAdRecord {
                adv_id: 0x1234,
                flags: ble::BUDS_AD_FLAGS_CONNECTED,
            })),
            CoordinatorEffect::StateAction(HandoffAction::ClaimBuds),
            CoordinatorEffect::SendSwitchRequest {
                exchange_id: 1,
                adv_id: 2,
                address: [1, 2, 3, 4, 5, 6],
                reason: ble::coc_session::REASON_MEDIA,
            },
            CoordinatorEffect::PullA2dp,
            CoordinatorEffect::BeginRelease {
                release_id,
                adv_id: 0x1234,
                address: [1, 2, 3, 4, 5, 6],
            },
            CoordinatorEffect::SendSwitchResponse {
                result: 1,
                adv_id: 0x1234,
                address: [1, 2, 3, 4, 5, 6],
            },
        ];
        run_effects(effects, &ctx, &mut coordinator).await;

        assert!(ctx.local_playback.load(Ordering::Relaxed));
        assert_eq!(
            adv_rx.try_recv(),
            Ok(ble::AdvUpdate::Audio(AudioState::Streaming))
        );
        assert!(matches!(
            adv_rx.try_recv(),
            Ok(ble::AdvUpdate::Buds(Some(_)))
        ));
        assert!(matches!(
            response_rx.try_recv(),
            Ok(ble::coc_session::CommandRequest::SwitchResponse { .. })
        ));

        let (no_adv_ctx, _adv_rx, _spp_rx) = test_effect_context();
        let mut no_adv_ctx = no_adv_ctx;
        no_adv_ctx.advertiser = None;
        run_effects(
            vec![
                CoordinatorEffect::AdvertiseAudio(AudioState::Idle),
                CoordinatorEffect::AdvertiseBuds(None),
            ],
            &no_adv_ctx,
            &mut coordinator,
        )
        .await;
    }

    fn test_wiring(local_playback: bool) -> (EventWiring, mpsc::Receiver<rfcomm::SppCommand>) {
        let (spp_tx, spp_rx) = mpsc::channel(4);
        let wiring = EventWiring {
            adapter: None,
            buds_address: Some([1, 2, 3, 4, 5, 6]),
            spp_tx,
            command_channels: Arc::new(std::sync::Mutex::new(HashMap::new())),
            local_playback: Arc::new(AtomicBool::new(local_playback)),
            dry_run: true,
        };
        (wiring, spp_rx)
    }

    fn test_l2cap_channel(state: ble::l2cap::L2capChannelState) -> ble::l2cap::L2capChannel {
        use std::os::fd::IntoRawFd;
        let (first, _second) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        first.set_nonblocking(true).expect("nonblocking stream");
        let raw_fd = first.into_raw_fd();
        // SAFETY: raw_fd is a live, non-blocking socket descriptor and ownership
        // transfers to Stream, which closes it on drop.
        let stream = unsafe { bluer::l2cap::Stream::from_raw_fd(raw_fd) }.expect("wrap raw fd");
        ble::l2cap::L2capChannel {
            stream,
            psm: 0x80,
            address: "11:22:33:44:55:66".parse().expect("valid address"),
            state,
        }
    }

    #[tokio::test]
    async fn watcher_handlers_route_observations_through_coordinator() {
        let now = Instant::now();
        let mut coordinator = test_coordinator();
        let (wiring, _spp_rx) = test_wiring(false);
        let (adv_tx, mut adv_rx) = mpsc::channel(16);

        let peer_context = protocol::DeviceContext {
            coc: 0x0080,
            device_state: 0,
            notification_state: 0x04,
            features: 0,
            audio_playback: Some(0x5A),
        };
        let peer_event = test_adv_event(
            "AA:BB:CC:DD:EE:01",
            protocol::DeviceType::Phone,
            AudioState::Disconnected,
            Some(peer_context),
        );
        handle_ble_event(&mut coordinator, &peer_event, &wiring, Some(adv_tx.clone())).await;

        let rfcomm = rfcomm::RfcommEvent::Received {
            address: "AA:BB:CC:DD:EE:01".to_string(),
            data: vec![1, 10, 3, 0],
        };
        handle_rfcomm_event(&mut coordinator, &rfcomm, &wiring, Some(adv_tx.clone())).await;

        let incoming = ble::coc_session::IncomingCommand::BudsSwitchResponse {
            result: 0,
            adv_id: 1,
            address: [1, 2, 3, 4, 5, 6],
        };
        handle_incoming_phone_command(
            &mut coordinator,
            "peer",
            incoming,
            &wiring,
            Some(adv_tx.clone()),
            now,
        )
        .await;
        let request = ble::coc_session::IncomingCommand::BudsSwitchRequest {
            adv_id: 1,
            address: [1, 2, 3, 4, 5, 6],
            reason: ble::coc_session::REASON_MEDIA,
        };
        handle_incoming_phone_command(
            &mut coordinator,
            "peer",
            request,
            &wiring,
            Some(adv_tx.clone()),
            now,
        )
        .await;

        let mut previous = None;
        apply_hfp_call_transition(&mut coordinator, &mut previous, false);
        apply_hfp_call_transition(&mut coordinator, &mut previous, true);
        apply_hfp_call_transition(&mut coordinator, &mut previous, true);
        apply_hfp_call_transition(&mut coordinator, &mut previous, false);

        for event in [
            media::MediaEvent::AudioStarted {
                stream_name: "game".to_string(),
            },
            media::MediaEvent::PlayerStateChanged {
                player_name: "player".to_string(),
                playing: true,
            },
            media::MediaEvent::AudioStopped {
                stream_name: "game".to_string(),
            },
        ] {
            handle_media_event(&mut coordinator, &event, &wiring, Some(adv_tx.clone()), now).await;
        }
        assert!(adv_rx.try_recv().is_ok());

        let observation = BudsObservation {
            connected: false,
            record: None,
            profile: ProfileOwnershipObservation::none(),
            reason: "test",
        };
        handle_buds_observation(
            &mut coordinator,
            observation,
            &wiring,
            Some(adv_tx.clone()),
            now,
        )
        .await;

        let (playing_wiring, _spp_rx2) = test_wiring(true);
        let report = ChannelReport::Connected {
            address: "AA:BB:CC:DD:EE:01".to_string(),
        };
        handle_channel_report(
            &mut coordinator,
            &report,
            &playing_wiring,
            Some(adv_tx),
            now,
        )
        .await;
    }

    #[tokio::test]
    async fn effect_helpers_cover_failure_and_manual_paths() {
        let mut coordinator = test_coordinator();
        let now = Instant::now();
        let (mut ctx, _adv_rx, _spp_rx) = test_effect_context();
        ctx.dry_run = false;
        ctx.buds_address = Some([1, 2, 3, 4, 5, 6]);
        ctx.local_playback.store(true, Ordering::Relaxed);

        let (closed_tx, closed_rx) = mpsc::channel(1);
        drop(closed_rx);
        ctx.advertiser = Some(closed_tx);
        let (spp_tx, spp_rx) = mpsc::channel(1);
        drop(spp_rx);
        ctx.spp_tx = spp_tx;
        lock_or_recover(&ctx.command_channels).insert("peer".to_string(), {
            let (tx, rx) = mpsc::channel(1);
            drop(rx);
            tx
        });
        ctx.response_peer = Some("peer".to_string());

        let release = coordinator.on_phone_switch_request(
            0x1234,
            [1, 2, 3, 4, 5, 6],
            ble::coc_session::REASON_MEDIA,
            now,
        );
        let release_id = match release.as_slice() {
            [CoordinatorEffect::BeginRelease { release_id, .. }] => *release_id,
            other => panic!("expected BeginRelease, got {other:?}"),
        };
        run_effects(
            vec![
                CoordinatorEffect::AdvertiseAudio(AudioState::Idle),
                CoordinatorEffect::AdvertiseBuds(None),
                CoordinatorEffect::StateAction(HandoffAction::YieldToPhone),
                CoordinatorEffect::PullA2dp,
                CoordinatorEffect::BeginRelease {
                    release_id,
                    adv_id: 0x1234,
                    address: [1, 2, 3, 4, 5, 6],
                },
                CoordinatorEffect::SendSwitchResponse {
                    result: 1,
                    adv_id: 0x1234,
                    address: [1, 2, 3, 4, 5, 6],
                },
                CoordinatorEffect::PauseLocalPlayback,
            ],
            &ctx,
            &mut coordinator,
        )
        .await;

        ctx.response_peer = None;
        ctx.local_playback.store(false, Ordering::Relaxed);
        run_effects(
            vec![CoordinatorEffect::SendSwitchResponse {
                result: 0,
                adv_id: 1,
                address: [1, 2, 3, 4, 5, 6],
            }],
            &ctx,
            &mut coordinator,
        )
        .await;

        let _ = route_ready_after_pull(&ctx, &mut coordinator, true).await;
        let _ = route_ready_after_pull(&ctx, &mut coordinator, false).await;
        refresh_after_teardown(&ctx, &mut coordinator, true).await;
        refresh_after_teardown(&ctx, &mut coordinator, false).await;

        let mut state_senders = Vec::new();
        let (live_tx, mut live_rx) = mpsc::channel(4);
        let (dead_tx, dead_rx) = mpsc::channel(1);
        drop(dead_rx);
        state_senders.push(dead_tx);
        state_senders.push(live_tx);
        let request = ble::coc_session::CommandRequest::BudsSwitch {
            adv_id: 1,
            address: [1, 2, 3, 4, 5, 6],
            reason: ble::coc_session::REASON_CALL,
        };
        assert!(
            send_switch_request_to_senders(
                &state_senders,
                request.clone(),
                "11:22:33:44:55:66",
                ble::coc_session::REASON_CALL,
            )
            .await
        );
        assert_eq!(live_rx.recv().await, Some(request.clone()));
        let (live_tx2, mut live_rx2) = mpsc::channel(2);
        assert!(
            send_switch_request_to_senders(
                &[live_tx2],
                request.clone(),
                "11:22:33:44:55:66",
                ble::coc_session::REASON_MEDIA,
            )
            .await
        );
        assert_eq!(live_rx2.recv().await, Some(request));
    }

    #[tokio::test]
    async fn readiness_and_adapter_helpers_report_safely() {
        let ready_channel = test_l2cap_channel(ble::l2cap::L2capChannelState::from_observations(
            true,
            Some(bluer::l2cap::SecurityLevel::High),
        ));
        assert!(channel_ready_for_handshake(
            &ready_channel,
            "AA:BB:CC:DD:EE:01",
            0x80
        ));
        let unsecured =
            test_l2cap_channel(ble::l2cap::L2capChannelState::from_observations(true, None));
        assert!(!channel_ready_for_handshake(
            &unsecured,
            "AA:BB:CC:DD:EE:01",
            0x80
        ));
        let disconnected = test_l2cap_channel(ble::l2cap::L2capChannelState::from_observations(
            false, None,
        ));
        assert!(!channel_ready_for_handshake(
            &disconnected,
            "AA:BB:CC:DD:EE:01",
            0x80
        ));

        let (reports_tx, mut reports_rx) = mpsc::unbounded_channel();
        notify_channel_connected(&reports_tx, "peer".to_string());
        assert!(matches!(
            reports_rx.try_recv(),
            Ok(ChannelReport::Connected { .. })
        ));
        drop(reports_rx);
        notify_channel_connected(&reports_tx, "peer".to_string());

        let addr: bluer::Address = "11:22:33:44:55:66".parse().expect("address");
        let state = BluezAudioProfileState {
            linux_a2dp: true,
            linux_hfp: false,
            hfp_call_active: true,
        };
        let ownership = profile_ownership_from_read(addr, Ok(state));
        assert!(ownership.linux_a2dp);
        let failed = profile_ownership_from_read(addr, Err("unavailable".to_string()));
        assert!(!failed.linux_holds_audio_profile());

        let mut coordinator = test_coordinator();
        let (tx, _rx) = mpsc::channel(2);
        assert!(report_buds_observation(None, addr, 1, false, &tx).await);
        assert!(report_buds_observation(None, addr, 1, true, &tx).await);
        assert!(!read_buds_hfp_call_active(None, [1, 2, 3, 4, 5, 6]).await);
        let observed =
            refresh_profile_ownership(None, Some([1, 2, 3, 4, 5, 6]), &mut coordinator, "none")
                .await;
        assert!(!observed.linux_holds_audio_profile());
        let observed = read_buds_profile_ownership(None, addr).await;
        assert!(!observed.linux_holds_audio_profile());
        let _ = read_adapter_address("hci0").await;
        let _ = read_adapter_address("nonexistent-adapter").await;
        let _ = handshake_credentials();
        let _ = read_local_wifi_bssid().await;
    }

    #[tokio::test]
    async fn adapter_backed_readiness_helpers_are_exercised_when_available() {
        let Ok(session) = bluer::Session::new().await else {
            return;
        };
        let Ok(adapter) = session.adapter("hci0") else {
            return;
        };
        let adapter = Arc::new(adapter);
        let fake_addr: bluer::Address = "00:11:22:33:44:55".parse().expect("address");
        let _ = read_bluez_audio_profiles("00:11:22:33:44:55").await;
        let _ = read_buds_profile_ownership(Some(&adapter), fake_addr).await;
        let _ = read_buds_hfp_call_active(Some(&adapter), [0, 0x11, 0x22, 0x33, 0x44, 0x55]).await;
        let mut coordinator = test_coordinator();
        let _ = refresh_profile_ownership(
            Some(&adapter),
            Some([0, 0x11, 0x22, 0x33, 0x44, 0x55]),
            &mut coordinator,
            "adapter-test",
        )
        .await;
        let (tx, _rx) = mpsc::channel(2);
        let _ = report_buds_observation(Some(&adapter), fake_addr, 1, false, &tx).await;
        let _ = report_buds_observation(Some(&adapter), fake_addr, 1, true, &tx).await;

        let event = test_adv_event(
            "00:11:22:33:44:55",
            protocol::DeviceType::Phone,
            AudioState::Disconnected,
            None,
        );
        let channels: CommandChannels = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let (sender, _receiver) = mpsc::channel(1);
        lock_or_recover(&channels).insert(event.address.clone(), sender);
        let (incoming, _incoming_rx) = mpsc::channel(1);
        let (reports, _reports_rx) = mpsc::unbounded_channel();
        let dial = DialContext {
            channels: channels.clone(),
            channel_tasks: Arc::new(std::sync::Mutex::new(HashMap::new())),
            inflight: Arc::new(std::sync::Mutex::new(HashSet::new())),
            attempts: Arc::new(std::sync::Mutex::new(HashMap::new())),
            incoming,
            reports,
            timeouts: ble::coc_session::ChannelTimeouts::default(),
            peer_limit: 8,
            backoff_start: Duration::from_millis(1),
            backoff_cap: Duration::from_secs(1),
            handshake_failures: Arc::new(AtomicU32::new(0)),
        };
        maybe_connect_coc(adapter.clone(), &event, 0x80, &dial).await;
        lock_or_recover(&channels).clear();
        let (inflight_tx, _inflight_rx) = mpsc::channel(1);
        lock_or_recover(&channels).insert(event.address.clone(), inflight_tx);
        lock_or_recover(&dial.inflight).insert(event.address.clone());
        maybe_connect_coc(adapter.clone(), &event, 0x80, &dial).await;
        lock_or_recover(&channels).clear();
        lock_or_recover(&dial.inflight).clear();
        lock_or_recover(&dial.attempts).insert(
            event.address.clone(),
            DialAttempt {
                failures: 1,
                next_allowed: Some(Instant::now() + Duration::from_secs(60)),
            },
        );
        maybe_connect_coc(adapter, &event, 0x80, &dial).await;
    }

    #[tokio::test]
    async fn actions_and_seamless_delivery_emit_without_hardware() {
        let (spp_tx, mut spp_rx) = mpsc::channel(8);
        handle_action(
            HandoffAction::ClaimBuds,
            &false,
            &spp_tx,
            None,
            Some([1, 2, 3, 4, 5, 6]),
        )
        .await;
        handle_action(
            HandoffAction::PhoneReady,
            &false,
            &spp_tx,
            None,
            Some([1, 2, 3, 4, 5, 6]),
        )
        .await;
        handle_action(
            HandoffAction::SetSeamless(true),
            &false,
            &spp_tx,
            None,
            None,
        )
        .await;
        handle_action(
            HandoffAction::SendHandoffCommand(vec![1, 2, 3]),
            &false,
            &spp_tx,
            None,
            None,
        )
        .await;
        assert_eq!(
            spp_rx.recv().await,
            Some(rfcomm::SppCommand::SetSeamlessConnection { enable: true })
        );
        let (closed_tx, closed_rx) = mpsc::channel(1);
        drop(closed_rx);
        send_seamless(&closed_tx, false).await;
    }

    #[tokio::test]
    async fn environment_and_process_helpers_are_bounded_and_safe() {
        let now = unix_now();
        assert!(now > 0);
        assert!(token_needs_refresh(now + 60, now));
        assert!(!token_needs_refresh(now + 600, now));
        assert!(!token_needs_refresh(0, now));

        let keys = ble::scanning_keys(None);
        let event = test_adv_event(
            "AA:BB:CC:DD:EE:01",
            protocol::DeviceType::Phone,
            AudioState::Disconnected,
            None,
        );
        assert!(!dial_authentic(&event, "AA:BB:CC:DD:EE:01", &keys));

        let text_value: zbus::zvariant::OwnedValue = zbus::zvariant::Value::from("hello")
            .try_into()
            .expect("text value");
        assert_eq!(
            owned_value_as_string(&text_value),
            Some("hello".to_string())
        );
        let number_value: zbus::zvariant::OwnedValue = zbus::zvariant::Value::from(7u32)
            .try_into()
            .expect("number value");
        assert_eq!(owned_value_as_string(&number_value), None);
        let object_path = zbus::zvariant::ObjectPath::try_from("/seuil/test")
            .expect("object path")
            .to_owned();
        let path_value: zbus::zvariant::OwnedValue = object_path.into();
        assert_eq!(
            owned_value_as_string(&path_value),
            Some("/seuil/test".to_string())
        );

        let _ = read_local_wifi_bssid().await;
    }

    const OWNERSHIP_BUDS: bluer::Address =
        bluer::Address::new([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
    const OWNERSHIP_RECORD: ble::BudsAdRecord = ble::BudsAdRecord {
        adv_id: 0x1234,
        flags: ble::BUDS_AD_FLAGS_CONNECTED,
    };

    #[tokio::test]
    async fn ownership_is_published_once_per_change() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut last = None;

        for connected in [true, true, false, false] {
            assert!(
                publish_buds_observation(connected, &mut last, None, OWNERSHIP_BUDS, 0x1234, &tx,)
                    .await
            );
        }
        drop(tx);

        let connected = rx.recv().await.expect("connected observation");
        assert!(connected.connected);
        assert_eq!(connected.record, Some(OWNERSHIP_RECORD));
        assert_eq!(connected.profile, ProfileOwnershipObservation::none());
        let disconnected = rx.recv().await.expect("disconnected observation");
        assert!(!disconnected.connected);
        assert_eq!(disconnected.record, None);
        assert_eq!(disconnected.profile, ProfileOwnershipObservation::none());
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn losing_buds_starts_dwell_and_requests_pause() {
        let now = Instant::now();
        let mut coordinator = test_coordinator();
        coordinator.observe_buds_connection(
            true,
            Some(OWNERSHIP_RECORD),
            "bluez-bredr-bearer",
            now,
        );
        let effects = coordinator.observe_buds_connection(false, None, "bluez-bredr-bearer", now);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, CoordinatorEffect::PauseLocalPlayback))
        );
        assert!(!coordinator.may_request(now, handoff::SwitchReason::Media));
    }

    #[tokio::test]
    async fn a_closed_observation_channel_stops_the_watcher() {
        let (tx, rx) = mpsc::channel(8);
        drop(rx);
        let mut last = None;

        assert!(
            !publish_buds_observation(true, &mut last, None, OWNERSHIP_BUDS, 0x1234, &tx).await
        );
    }

    #[test]
    fn bredr_bearer_path_uses_the_bluez_device_object() {
        assert_eq!(
            bredr_bearer_path("hci0", OWNERSHIP_BUDS),
            "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF"
        );
    }

    #[tokio::test]
    async fn missing_bredr_bearer_proxy_falls_back_to_none() {
        if let Ok(bus) = zbus::Connection::system().await {
            let path = bredr_bearer_path("hci0", OWNERSHIP_BUDS);
            assert!(bredr_bearer_proxy(&bus, &path).await.is_none());
        }
    }
}
