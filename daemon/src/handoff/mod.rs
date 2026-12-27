//! Auto Switch state machine and handoff coordinator
//! Manages the handoff logic between Linux and Samsung phone.
//!
//! [FR-031] One coordinator owns transfer decisions. Watchers deliver
//! observations, the advertiser renders the coordinator's latest desired state,
//! and transport tasks report results; none of them decides a transfer.

#![allow(dead_code)] // State machine scaffolding for call and multi-device handoff.
use std::time::{Duration, Instant};

use tracing::{info, warn};

use crate::ble::coc_session::{REASON_CALL, REASON_MEDIA, advertisement_id, parse_address};
use crate::ble::{BleAdvEvent, BudsAdRecord};
use crate::protocol::AudioState;
use crate::rfcomm::RfcommEvent;

/// Bound on a call-reason response the daemon still expects. [FR-017]
const CALL_RESPONSE_TIMEOUT: Duration = Duration::from_secs(60);

/// Why a Buds switch is requested. [FR-017]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchReason {
    Media,
    Call,
}

impl SwitchReason {
    /// Maps the protocol reason byte; only the call reason is not media.
    /// [FR-017]
    pub fn from_byte(reason: u8) -> Self {
        if reason == REASON_CALL {
            Self::Call
        } else {
            Self::Media
        }
    }

    /// Protocol reason byte for a switch request.
    pub fn to_byte(self) -> u8 {
        match self {
            Self::Media => REASON_MEDIA,
            Self::Call => REASON_CALL,
        }
    }
}

/// Explicit call-state observation consumed by call policy. [FR-036]
///
/// Call policy never infers call state from peer NS or audio-state bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallStateObservation {
    Active,
    Inactive,
}

/// A call-reason response the daemon still expects. [FR-017]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingCallResponse {
    adv_id: u16,
    address: [u8; 6],
    since: Instant,
}

/// Call policy for handoff requests.
///
/// [FR-017] An active HFP call blocks media-reason requests, while call-reason
/// requests always proceed. Call state is entered on a call-reason request from
/// the phone and left when an explicit inactive call-state observation arrives,
/// so a lost response cannot lock media behind a blanket timer. A response is
/// classified as call-reason only when it matches the pending call-reason
/// exchange; a media-reason response never clears the guard.
#[derive(Debug)]
pub struct CallGuard {
    call_active: bool,
    pending: Option<PendingCallResponse>,
    response_timeout: Duration,
}

impl Default for CallGuard {
    fn default() -> Self {
        Self {
            call_active: false,
            pending: None,
            response_timeout: CALL_RESPONSE_TIMEOUT,
        }
    }
}

impl CallGuard {
    /// True while an HFP call owns the Buds.
    pub fn call_active(&self) -> bool {
        self.call_active
    }

    /// Marks a call active on a call-reason request from the phone.
    pub fn call_started(&mut self) {
        self.call_active = true;
    }

    /// Clears the call state on an explicit inactive call-state observation.
    pub fn call_ended(&mut self) {
        self.call_active = false;
        self.pending = None;
    }

    /// Applies an explicit call-state observation. [FR-036]
    pub fn observe_call_state(&mut self, active: bool) {
        if active {
            self.call_started();
        } else {
            self.call_ended();
        }
    }

    /// Records that the daemon asked for the Buds for a call.
    pub fn expect_call_response(&mut self, adv_id: u16, address: [u8; 6], now: Instant) {
        self.pending = Some(PendingCallResponse {
            adv_id,
            address,
            since: now,
        });
    }

    /// Classifies a response and clears a matching call exchange.
    ///
    /// Returns [`SwitchReason::Call`] only for the response to a call-reason
    /// request; every other response is media, so it cannot clear the call
    /// guard. [FR-017]
    pub fn on_response(&mut self, adv_id: u16, address: [u8; 6], now: Instant) -> SwitchReason {
        let Some(pending) = self.pending else {
            return SwitchReason::Media;
        };
        if pending.adv_id == adv_id && pending.address == address {
            self.pending = None;
            return SwitchReason::Call;
        }
        if now.duration_since(pending.since) >= self.response_timeout {
            self.pending = None;
        }
        SwitchReason::Media
    }

    /// True when a media-reason request must be suppressed.
    pub fn blocks_media(&self) -> bool {
        self.call_active
    }
}

/// Current handoff state
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffState {
    /// Linux is the active audio source
    LinuxActive,
    /// Phone is the active audio source
    PhoneActive,
    /// Handoff in progress (Linux -> Phone)
    HandingOffToPhone,
    /// Handoff in progress (Phone -> Linux)
    HandingOffToLinux,
    /// Idle, no active connection
    Idle,
}

/// Configuration for the handoff state machine
#[derive(Debug, Clone)]
pub struct HandoffConfig {
    pub phone_address: String,
    pub buds_address: String,
    pub auto_switch_enabled: bool,
    pub priority: DevicePriority,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevicePriority {
    PhoneWins,
    LinuxWins,
    FirstComeFirstServed,
}

/// Auto Switch state machine
pub struct HandoffStateMachine {
    state: HandoffState,
    config: HandoffConfig,
    local_media_playing: bool,
    phone_handoff_request: bool,
}

impl HandoffStateMachine {
    pub fn new(config: HandoffConfig) -> Self {
        Self {
            state: HandoffState::Idle,
            config,
            local_media_playing: false,
            phone_handoff_request: false,
        }
    }

    /// Current handoff state. [FR-031]
    pub fn state(&self) -> HandoffState {
        self.state
    }

    /// Configuration this state machine was created with.
    pub fn config(&self) -> &HandoffConfig {
        &self.config
    }

    pub fn on_ble_event(&mut self, event: &BleAdvEvent) -> Option<HandoffAction> {
        if event.address != self.config.phone_address && event.address != self.config.buds_address {
            return None;
        }

        // [FR-035] Peer device-context NS/AP is network metadata only; phone
        // events never drive audio state, phone ownership, or yielding.
        if event.address == self.config.phone_address {
            return None;
        }

        if event.address == self.config.buds_address
            && matches!(event.audio_state, AudioState::Disconnected)
        {
            self.state = HandoffState::Idle;
        }
        None
    }

    pub fn on_rfcomm_event(&mut self, event: &RfcommEvent) -> Option<HandoffAction> {
        match event {
            RfcommEvent::Received { address: _, data } => {
                if data.len() >= 4 {
                    let app_id = data[0];
                    let app_seq = data[1];
                    let cmd_type = data[2];

                    if cmd_type == 1 && app_id == 1 {
                        self.phone_handoff_request = true;
                        return Some(HandoffAction::YieldToPhone);
                    }

                    if cmd_type == 3 && app_seq == 10 {
                        return Some(HandoffAction::PhoneReady);
                    }
                }
                None
            }
            RfcommEvent::Connected { .. } => {
                info!("RFCOMM connected, handoff channel active");
                self.state = HandoffState::Idle;
                None
            }
            RfcommEvent::Disconnected { .. } => {
                warn!("RFCOMM disconnected");
                self.phone_handoff_request = false;
                None
            }
        }
    }

    pub fn on_local_media_start(&mut self) -> Option<HandoffAction> {
        self.local_media_playing = true;

        if self.config.auto_switch_enabled {
            self.state = HandoffState::HandingOffToLinux;
            return Some(HandoffAction::ClaimBuds);
        }

        None
    }

    pub fn on_local_media_stop(&mut self) -> Option<HandoffAction> {
        self.local_media_playing = false;

        if self.state == HandoffState::LinuxActive {
            self.state = HandoffState::Idle;
        }

        None
    }

    pub fn on_handoff_complete(&mut self, to_linux: bool) {
        if to_linux {
            self.state = HandoffState::LinuxActive;
            info!("Handoff complete: Linux is now active");
        } else {
            self.state = HandoffState::PhoneActive;
            info!("Handoff complete: Phone is now active");
        }
    }
}

/// Actions the daemon should take during a handoff
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffAction {
    YieldToPhone,
    ClaimBuds,
    PhoneReady,
    SetSeamless(bool),
    SendHandoffCommand(Vec<u8>),
}

/// Shared dwell and call policy state for handoff requests.
#[derive(Debug, Default)]
pub struct SwitchState {
    /// When a handoff was last requested, for the dwell gate.
    pub last_request: Option<Instant>,
    /// Call policy: HFP calls block media-reason requests only. [FR-017]
    pub call: CallGuard,
}

impl SwitchState {
    /// True when the dwell since the last handoff request has elapsed.
    ///
    /// [FR-010] A request inside the dwell is suppressed and logged as
    /// dwell-blocked; one at or past the dwell proceeds.
    pub fn dwell_elapsed(&self, now: Instant, dwell: Duration) -> bool {
        self.last_request
            .is_none_or(|requested| now.duration_since(requested) >= dwell)
    }

    /// Whether a handoff request of `reason` may proceed now.
    ///
    /// [FR-017] A media-reason request is suppressed during an HFP call; a
    /// call-reason request always proceeds during a call.
    pub fn may_request(&self, now: Instant, dwell: Duration, reason: SwitchReason) -> bool {
        if reason == SwitchReason::Media && self.call.blocks_media() {
            info!("Ignoring local playback start: an HFP call owns the Buds");
            return false;
        }
        if !self.dwell_elapsed(now, dwell) {
            info!(
                dwell = ?dwell,
                "Ignoring local playback start: the handoff dwell has not elapsed (dwell-blocked)"
            );
            return false;
        }
        true
    }
}

/// Observed ownership of the Buds audio profiles on Linux. [FR-032]
///
/// A residual generic BlueZ connection (`generic_connection` true with both
/// audio profiles false) does not represent audio-profile ownership, so it
/// still allows acquisition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProfileOwnershipObservation {
    /// A generic BlueZ ACL connection exists without Linux audio ownership.
    pub generic_connection: bool,
    /// Linux holds the Buds A2DP audio profile.
    pub linux_a2dp: bool,
    /// Linux holds the Buds HFP audio profile.
    pub linux_hfp: bool,
}

impl ProfileOwnershipObservation {
    /// No connection and no Linux audio profile.
    pub fn none() -> Self {
        Self::default()
    }

    /// Residual generic BlueZ connection without Linux audio profile ownership.
    pub fn residual_generic() -> Self {
        Self {
            generic_connection: true,
            linux_a2dp: false,
            linux_hfp: false,
        }
    }

    /// Linux owns the Buds A2DP profile.
    pub fn linux_a2dp() -> Self {
        Self {
            generic_connection: true,
            linux_a2dp: true,
            linux_hfp: false,
        }
    }

    /// Linux owns the Buds HFP profile.
    pub fn linux_hfp() -> Self {
        Self {
            generic_connection: true,
            linux_a2dp: false,
            linux_hfp: true,
        }
    }

    /// Linux owns both audio profiles.
    pub fn linux_both() -> Self {
        Self {
            generic_connection: true,
            linux_a2dp: true,
            linux_hfp: true,
        }
    }

    /// Builds from raw BlueZ observations.
    pub fn from_observations(generic_connection: bool, linux_a2dp: bool, linux_hfp: bool) -> Self {
        Self {
            generic_connection,
            linux_a2dp,
            linux_hfp,
        }
    }

    /// True while Linux holds the Buds A2DP or HFP audio profile.
    pub fn linux_holds_audio_profile(&self) -> bool {
        self.linux_a2dp || self.linux_hfp
    }

    /// Human-readable owner label for instrumentation.
    pub fn owner_label(&self) -> &'static str {
        if self.linux_holds_audio_profile() {
            "linux"
        } else if self.generic_connection {
            "residual-generic"
        } else {
            "none"
        }
    }
}

/// Bounds instrumentation labels so records stay small and single-line.
fn bounded_label(value: &str) -> String {
    value
        .chars()
        .filter(|character| !character.is_control())
        .take(64)
        .collect()
}

/// Human-readable profile-ownership instrumentation record. [FR-039][NFR-010]
pub fn profile_ownership_record(owner: &str, reason: &str) -> String {
    format!(
        "profile-ownership owner={} reason={}",
        bounded_label(owner),
        bounded_label(reason)
    )
}

/// Human-readable route-readiness instrumentation record. [FR-039][NFR-010]
pub fn route_readiness_record(ready: bool, reason: &str) -> String {
    format!(
        "route-readiness ready={ready} reason={}",
        bounded_label(reason)
    )
}

/// Observation delivered by the media monitor to the coordinator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaObservation {
    AudioStarted,
    AudioStopped,
    PlayerPlaying(bool),
}

/// Identity of the one current pending phone handoff exchange. [FR-031][FR-033]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingExchange {
    /// Monotonic identity of this exchange.
    pub id: u64,
    /// Channel generation in which the exchange was created.
    pub generation: u64,
    /// Advertisement id used in the request body.
    pub adv_id: u16,
    /// Buds address used in the request body.
    pub address: [u8; 6],
    /// Why the exchange was requested.
    pub reason: SwitchReason,
}

/// Release bookkeeping: the reply waits for both pause and teardown reports.
#[derive(Debug, Clone, Copy)]
struct PendingRelease {
    id: u64,
    adv_id: u16,
    address: [u8; 6],
    reply_to_phone: bool,
    pause: Option<bool>,
    teardown: Option<bool>,
}

/// Latest desired advertising state rendered by the advertiser. [FR-031]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesiredAdvertising {
    pub audio: AudioState,
    pub buds: Option<BudsAdRecord>,
}

/// Effects emitted by the handoff coordinator for transport/rendering tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinatorEffect {
    /// Render the desired local audio state into the advertisement.
    AdvertiseAudio(AudioState),
    /// Render the desired Buds type-3 record into the advertisement.
    AdvertiseBuds(Option<BudsAdRecord>),
    /// Execute a preserved legacy state-machine action.
    StateAction(HandoffAction),
    /// Ask the phone for the Buds; the pending exchange was created.
    SendSwitchRequest {
        exchange_id: u64,
        adv_id: u16,
        address: [u8; 6],
        reason: u8,
    },
    /// The only effect that may pull A2DP, emitted after the current exchange
    /// completed and cleared atomically.
    PullA2dp,
    /// Begin a release: pause/teardown must complete before reporting results.
    BeginRelease {
        release_id: u64,
        adv_id: u16,
        address: [u8; 6],
    },
    /// Answer a phone release request after pause and teardown were reported.
    SendSwitchResponse {
        result: u8,
        adv_id: u16,
        address: [u8; 6],
    },
    /// The Buds left Linux; pause local playback and reset the playback edge.
    PauseLocalPlayback,
}

/// Single handoff coordinator: sole transfer decision authority. [FR-031]
pub struct HandoffCoordinator {
    state_machine: HandoffStateMachine,
    switch: SwitchState,
    dwell: Duration,
    pending: Option<PendingExchange>,
    next_exchange_id: u64,
    channel_generation: u64,
    pending_release: Option<PendingRelease>,
    next_release_id: u64,
    ownership: ProfileOwnershipObservation,
    last_ownership_record: Option<String>,
    last_route_ready: Option<bool>,
    last_route_record: Option<String>,
    desired_audio: Option<AudioState>,
    desired_buds: Option<BudsAdRecord>,
    last_buds_connected: Option<bool>,
    last_acquisition_skip: Option<String>,
}

impl HandoffCoordinator {
    /// Creates the coordinator with the given handoff configuration and dwell.
    pub fn new(config: HandoffConfig, dwell: Duration) -> Self {
        Self {
            state_machine: HandoffStateMachine::new(config),
            switch: SwitchState::default(),
            dwell,
            pending: None,
            next_exchange_id: 0,
            channel_generation: 0,
            pending_release: None,
            next_release_id: 0,
            ownership: ProfileOwnershipObservation::default(),
            last_ownership_record: None,
            last_route_ready: None,
            last_route_record: None,
            desired_audio: None,
            desired_buds: None,
            last_buds_connected: None,
            last_acquisition_skip: None,
        }
    }

    /// Current handoff state.
    pub fn state(&self) -> HandoffState {
        self.state_machine.state()
    }

    /// Current call policy guard.
    pub fn call_active(&self) -> bool {
        self.switch.call.call_active()
    }

    /// The one current pending exchange, when present.
    pub fn pending_exchange(&self) -> Option<PendingExchange> {
        self.pending
    }

    /// Latest desired advertising state for the advertiser.
    pub fn desired_advertising(&self) -> DesiredAdvertising {
        DesiredAdvertising {
            audio: self.desired_audio.unwrap_or(AudioState::Idle),
            buds: self.desired_buds,
        }
    }

    /// Latest observed profile ownership.
    pub fn ownership(&self) -> ProfileOwnershipObservation {
        self.ownership
    }

    /// Latest profile-ownership instrumentation record.
    pub fn last_ownership_record(&self) -> Option<&str> {
        self.last_ownership_record.as_deref()
    }

    /// Latest route-readiness instrumentation record.
    pub fn last_route_record(&self) -> Option<&str> {
        self.last_route_record.as_deref()
    }

    /// Why the most recent acquisition trigger was skipped, when it was.
    pub fn last_acquisition_skip(&self) -> Option<&str> {
        self.last_acquisition_skip.as_deref()
    }

    /// True when the dwell since the last handoff request has elapsed.
    pub fn dwell_elapsed(&self, now: Instant) -> bool {
        self.switch.dwell_elapsed(now, self.dwell)
    }

    /// Whether a request of `reason` may proceed under dwell and call policy.
    pub fn may_request(&self, now: Instant, reason: SwitchReason) -> bool {
        self.switch.may_request(now, self.dwell, reason)
    }

    /// Applies an explicit call-state observation. [FR-036]
    pub fn observe_call_state(&mut self, observation: CallStateObservation) {
        match observation {
            CallStateObservation::Active => {
                self.switch.call.observe_call_state(true);
                info!("Explicit call-state observation: active");
            }
            CallStateObservation::Inactive => {
                self.switch.call.observe_call_state(false);
                info!(
                    "Explicit call-state observation: inactive; media-reason handoffs are allowed again"
                );
            }
        }
    }

    /// Applies a media watcher observation. [FR-031]
    pub fn observe_media(
        &mut self,
        observation: MediaObservation,
        now: Instant,
    ) -> Vec<CoordinatorEffect> {
        let mut effects = Vec::new();
        let desired = match observation {
            MediaObservation::AudioStarted | MediaObservation::PlayerPlaying(true) => {
                Some(AudioState::Streaming)
            }
            MediaObservation::AudioStopped | MediaObservation::PlayerPlaying(false) => {
                Some(AudioState::Idle)
            }
        };
        if let Some(state) = desired
            && self.desired_audio != Some(state)
        {
            self.desired_audio = Some(state);
            effects.push(CoordinatorEffect::AdvertiseAudio(state));
        }

        match observation {
            MediaObservation::AudioStarted => {
                if let Some(action) = self.state_machine.on_local_media_start() {
                    effects.push(CoordinatorEffect::StateAction(action));
                }
                effects.extend(self.request_acquisition(SwitchReason::Media, now));
            }
            MediaObservation::AudioStopped => {
                if let Some(action) = self.state_machine.on_local_media_stop() {
                    effects.push(CoordinatorEffect::StateAction(action));
                }
            }
            MediaObservation::PlayerPlaying(true) => {}
            MediaObservation::PlayerPlaying(false) => {
                if let Some(action) = self.state_machine.on_local_media_stop() {
                    effects.push(CoordinatorEffect::StateAction(action));
                }
            }
        }
        effects
    }

    /// Applies a BLE advertisement observation. [FR-031]
    ///
    /// Peer metadata never drives call policy; call state changes only through
    /// [`Self::observe_call_state`] or a call-reason phone request.
    pub fn observe_ble_event(&mut self, event: &BleAdvEvent) -> Vec<CoordinatorEffect> {
        self.state_machine
            .on_ble_event(event)
            .map(|action| vec![CoordinatorEffect::StateAction(action)])
            .unwrap_or_default()
    }

    /// Applies an RFCOMM observation. [FR-031]
    pub fn observe_rfcomm_event(&mut self, event: &RfcommEvent) -> Vec<CoordinatorEffect> {
        self.state_machine
            .on_rfcomm_event(event)
            .map(|action| vec![CoordinatorEffect::StateAction(action)])
            .unwrap_or_default()
    }

    /// Applies a Buds connection observation from the ownership watcher.
    pub fn observe_buds_connection(
        &mut self,
        connected: bool,
        record: Option<BudsAdRecord>,
        reason: &str,
        now: Instant,
    ) -> Vec<CoordinatorEffect> {
        let mut effects = Vec::new();
        if self.last_buds_connected != Some(connected) {
            let returned = connected && self.last_buds_connected == Some(false);
            self.last_buds_connected = Some(connected);
            info!(connected, reason, "Buds connection observation changed");
            if !connected {
                // [FR-010] The yield folds into the dwell timestamp instead of a
                // separate cooldown constant.
                self.switch.last_request = Some(now);
                effects.push(CoordinatorEffect::PauseLocalPlayback);
            }
            if returned && self.switch.call.call_active() {
                // [FR-036] Defined buds-returned call-end observation: a call
                // that owned the Buds on the phone ends when they return here.
                self.switch.call.observe_call_state(false);
                info!("Buds returned to Linux; clearing the stale call state");
            }
        }
        if self.desired_buds != record {
            self.desired_buds = record;
            effects.push(CoordinatorEffect::AdvertiseBuds(record));
        }
        effects
    }

    /// Clears the advertised type-3 Buds record without changing the physical
    /// connection observation. Used when teardown leaves only a residual ACL.
    pub fn clear_advertised_buds(&mut self, reason: &str) -> Vec<CoordinatorEffect> {
        if self.desired_buds.take().is_some() {
            info!(reason, "Clearing advertised Buds ownership record");
            vec![CoordinatorEffect::AdvertiseBuds(None)]
        } else {
            Vec::new()
        }
    }

    /// Restores the advertised type-3 Buds record after a successful pull.
    pub fn advertise_buds_record(
        &mut self,
        record: BudsAdRecord,
        reason: &str,
    ) -> Vec<CoordinatorEffect> {
        if self.desired_buds != Some(record) {
            self.desired_buds = Some(record);
            info!(reason, "Advertising Buds ownership record");
            vec![CoordinatorEffect::AdvertiseBuds(Some(record))]
        } else {
            Vec::new()
        }
    }

    /// Applies a profile-ownership observation and records ownership changes.
    pub fn observe_profile_ownership(
        &mut self,
        observation: ProfileOwnershipObservation,
        reason: &str,
    ) {
        let changed = observation != self.ownership || self.last_ownership_record.is_none();
        self.ownership = observation;
        if changed {
            let record = profile_ownership_record(observation.owner_label(), reason);
            info!(record = %record, "Buds profile ownership changed");
            self.last_ownership_record = Some(record);
        }
    }

    /// Records an audio route readiness transition. [FR-039]
    pub fn observe_route_readiness(&mut self, ready: bool, reason: &str) {
        if self.last_route_ready == Some(ready) {
            return;
        }
        self.last_route_ready = Some(ready);
        let record = route_readiness_record(ready, reason);
        info!(record = %record, "Audio route readiness changed");
        self.last_route_record = Some(record);
    }

    /// Acquisition trigger: asks the phone for the Buds when policy allows.
    ///
    /// [FR-032] Skips while Linux holds the Buds audio profile and records the
    /// skip reason; a residual generic BlueZ connection still allows it.
    /// [FR-033] Keeps one current pending exchange.
    pub fn request_acquisition(
        &mut self,
        reason: SwitchReason,
        now: Instant,
    ) -> Vec<CoordinatorEffect> {
        let mut effects = Vec::new();
        if !self.state_machine.config().auto_switch_enabled {
            self.last_acquisition_skip = Some("auto-switch-disabled".to_string());
            info!("Skipping acquisition: auto-switch is disabled (monitor-only)");
            return effects;
        }
        if self.pending.is_some() {
            self.last_acquisition_skip = Some("pending-exchange".to_string());
            info!("Skipping acquisition: a pending phone exchange is already current");
            return effects;
        }
        if self.ownership.linux_holds_audio_profile() {
            self.last_acquisition_skip = Some("linux-holds-audio-profile".to_string());
            info!(
                owner = self.ownership.owner_label(),
                "Skipping acquisition: Linux holds the Buds audio profile"
            );
            return effects;
        }
        if !self.switch.may_request(now, self.dwell, reason) {
            return effects;
        }
        let buds_address = match parse_address(self.state_machine.config().buds_address.trim()) {
            Ok(address) => address,
            Err(error) => {
                warn!("Cannot request a Buds handoff: {error}");
                self.last_acquisition_skip = Some("invalid-buds-address".to_string());
                return effects;
            }
        };
        let adv_id = advertisement_id(buds_address);
        let exchange_id = self.next_exchange_id.saturating_add(1);
        self.next_exchange_id = exchange_id;
        self.pending = Some(PendingExchange {
            id: exchange_id,
            generation: self.channel_generation,
            adv_id,
            address: buds_address,
            reason,
        });
        // [FR-010] Record the request timestamp so the dwell applies to the
        // next trigger.
        self.switch.last_request = Some(now);
        self.last_acquisition_skip = None;
        effects.push(CoordinatorEffect::SendSwitchRequest {
            exchange_id,
            adv_id,
            address: buds_address,
            reason: reason.to_byte(),
        });
        effects
    }

    /// Reports whether a dispatched switch request reached a phone channel.
    pub fn report_switch_request_delivery(&mut self, exchange_id: u64, delivered: bool) {
        if !delivered
            && self
                .pending
                .is_some_and(|exchange| exchange.id == exchange_id)
        {
            info!(exchange_id, "Clearing the undelivered pending exchange");
            self.pending = None;
        }
    }

    /// Applies the phone's answer to the current pending exchange. [FR-033]
    ///
    /// Only the current exchange can trigger an A2DP pull. A successful reply
    /// completes and clears the exchange before the pull is dispatched; a
    /// duplicate reply is ignored because no exchange is current. A rejection
    /// clears the exchange and pulls nothing.
    pub fn on_phone_switch_response(
        &mut self,
        result: u8,
        adv_id: u16,
        address: [u8; 6],
        now: Instant,
    ) -> Vec<CoordinatorEffect> {
        // [FR-017] Keep call-response classification scoped to its exchange.
        let _call_reason = self.switch.call.on_response(adv_id, address, now);

        let is_current = self.pending.is_some_and(|exchange| {
            exchange.generation == self.channel_generation
                && exchange.adv_id == adv_id
                && exchange.address == address
        });
        if !is_current {
            info!(
                adv_id,
                result, "Ignoring a switch response with no current pending exchange"
            );
            return Vec::new();
        }
        // Completing and clearing the exchange happens atomically before the
        // pull is dispatched, so a duplicate success reply cannot pull again.
        let exchange = self
            .pending
            .take()
            .expect("the current pending exchange was just checked");
        if result != 1 {
            warn!(
                result,
                exchange_id = exchange.id,
                "Phone rejected the Buds handoff request"
            );
            return Vec::new();
        }
        // [FR-019] A call-reason grant leaves the media links alone.
        if exchange.reason == SwitchReason::Call {
            info!("Call-reason switch granted; not pulling A2DP to Linux");
            return Vec::new();
        }
        info!(
            exchange_id = exchange.id,
            "Phone granted the media handoff; exchange cleared before the A2DP pull"
        );
        // [FR-031] Complete the LinuxActive transition through the coordinator
        // path so on_ble_event's yield decision is reachable.
        self.state_machine.on_handoff_complete(true);
        vec![CoordinatorEffect::PullA2dp]
    }

    /// Reports the result of the A2DP pull decided from the current exchange.
    pub fn report_a2dp_pull_result(&mut self, success: bool) -> Vec<CoordinatorEffect> {
        self.report_a2dp_pull_result_with_route(success, success)
    }

    /// Reports the A2DP pull result and the route readiness observed from the
    /// actual audio profile state. [FR-032][FR-039]
    pub fn report_a2dp_pull_result_with_route(
        &mut self,
        success: bool,
        route_ready: bool,
    ) -> Vec<CoordinatorEffect> {
        if success {
            self.state_machine.on_handoff_complete(true);
        }
        let ready = success && route_ready;
        let reason = if !success {
            "a2dp-pull-failed"
        } else if route_ready {
            "a2dp-profile"
        } else {
            "a2dp-profile-not-owned"
        };
        self.observe_route_readiness(ready, reason);
        Vec::new()
    }

    /// Applies a phone release request: pause and teardown must be reported
    /// before the release reply is emitted. [FR-034]
    pub fn on_phone_switch_request(
        &mut self,
        adv_id: u16,
        address: [u8; 6],
        reason: u8,
        now: Instant,
    ) -> Vec<CoordinatorEffect> {
        self.switch.last_request = Some(now);
        let reason_kind = SwitchReason::from_byte(reason);
        if reason_kind == SwitchReason::Call {
            // [FR-017] Enter the call state on the phone's call-reason request.
            self.switch.call.observe_call_state(true);
            info!(
                "Phone call owns the Buds; media-reason handoffs are suppressed until an \
                 explicit inactive call-state observation"
            );
        } else if self.switch.call.call_active() {
            // [FR-036] Defined phone-side call-end signal: a non-call switch
            // request proves the phone's call state has ended.
            self.switch.call.observe_call_state(false);
            info!("Non-call phone switch request; clearing the call guard");
        }
        // [FR-033] Overlapping local playback and phone requests serialize:
        // invalidate any pending acquisition so a late grant cannot pull A2DP.
        if let Some(exchange) = self.pending.take() {
            self.channel_generation = self.channel_generation.wrapping_add(1);
            info!(
                exchange_id = exchange.id,
                "Phone requested a release; invalidating the pending acquisition exchange"
            );
        }
        let release_id = self.next_release_id.saturating_add(1);
        self.next_release_id = release_id;
        self.pending_release = Some(PendingRelease {
            id: release_id,
            adv_id,
            address,
            reply_to_phone: true,
            pause: None,
            teardown: None,
        });
        vec![CoordinatorEffect::BeginRelease {
            release_id,
            adv_id,
            address,
        }]
    }

    /// Yields the Buds when another Seuil host starts local audio playback.
    ///
    /// The phone does not coordinate two Seuil peers. When this host owns the
    /// Buds while idle and another host advertises Streaming, release the
    /// local audio links without sending a phone response so the other host's
    /// A2DP pull can succeed.
    pub fn on_peer_host_streaming(&mut self, now: Instant) -> Vec<CoordinatorEffect> {
        if !self.state_machine.config().auto_switch_enabled
            || self.pending_release.is_some()
            || self.pending.is_some()
            || self.last_buds_connected != Some(true)
            || self.desired_audio == Some(AudioState::Streaming)
        {
            return Vec::new();
        }
        self.switch.last_request = Some(now);
        let release_id = self.next_release_id.saturating_add(1);
        self.next_release_id = release_id;
        info!("Another Seuil host started streaming; yielding the Buds");
        self.pending_release = Some(PendingRelease {
            id: release_id,
            adv_id: 0,
            address: [0; 6],
            reply_to_phone: false,
            pause: None,
            teardown: None,
        });
        vec![CoordinatorEffect::BeginRelease {
            release_id,
            adv_id: 0,
            address: [0; 6],
        }]
    }

    /// Reports pause verification for a pending release. [FR-034]
    pub fn report_release_pause(
        &mut self,
        release_id: u64,
        verified: bool,
    ) -> Vec<CoordinatorEffect> {
        if let Some(release) = self.pending_release.as_mut()
            && release.id == release_id
        {
            release.pause = Some(verified);
        } else {
            warn!(release_id, "Ignoring a pause report for a stale release");
        }
        self.maybe_complete_release()
    }

    /// Reports profile teardown completion for a pending release. [FR-034]
    pub fn report_release_teardown(
        &mut self,
        release_id: u64,
        complete: bool,
    ) -> Vec<CoordinatorEffect> {
        if let Some(release) = self.pending_release.as_mut()
            && release.id == release_id
        {
            release.teardown = Some(complete);
        } else {
            warn!(release_id, "Ignoring a teardown report for a stale release");
        }
        self.maybe_complete_release()
    }

    fn maybe_complete_release(&mut self) -> Vec<CoordinatorEffect> {
        let Some(release) = self.pending_release else {
            return Vec::new();
        };
        let (Some(paused), Some(torn_down)) = (release.pause, release.teardown) else {
            return Vec::new();
        };
        self.pending_release = None;
        if !paused {
            if release.reply_to_phone {
                warn!("Local playback did not pause; answering the phone with a failure result");
            } else {
                warn!("Local playback did not pause while yielding to another Seuil host");
            }
        }
        if !torn_down {
            if release.reply_to_phone {
                warn!(
                    "Buds profile teardown was incomplete; answering the phone with a failure result"
                );
            } else {
                warn!("Buds profile teardown was incomplete while yielding to another Seuil host");
            }
        }
        if !release.reply_to_phone {
            return Vec::new();
        }
        let result = u8::from(paused && torn_down);
        if result == 1 {
            self.state_machine.on_handoff_complete(false);
        }
        vec![CoordinatorEffect::SendSwitchResponse {
            result,
            adv_id: release.adv_id,
            address: release.address,
        }]
    }

    /// Invalidates the pending exchange when the phone channel closes.
    /// [FR-033]
    pub fn on_channel_closed(&mut self) {
        self.invalidate_channel_exchange("channel-closed");
    }

    /// Invalidates an old exchange when the phone channel (re)connects.
    /// [FR-033]
    pub fn on_channel_reconnected(&mut self) {
        self.invalidate_channel_exchange("channel-reconnected");
    }

    fn invalidate_channel_exchange(&mut self, reason: &str) {
        self.channel_generation = self.channel_generation.wrapping_add(1);
        if let Some(exchange) = self.pending.take() {
            info!(
                exchange_id = exchange.id,
                reason, "Invalidating the pending exchange"
            );
        }
        self.pending_release = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDS: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];

    #[test]
    fn an_active_call_blocks_media_reason_only() {
        let mut guard = CallGuard::default();
        guard.call_started();
        assert!(guard.blocks_media());
        assert_eq!(
            guard.on_response(1, BUDS, Instant::now()),
            SwitchReason::Media
        );
        assert!(guard.blocks_media());
    }

    #[test]
    fn a_media_response_does_not_clear_the_guard() {
        let now = Instant::now();
        let mut guard = CallGuard::default();
        guard.call_started();
        guard.expect_call_response(0x1234, BUDS, now);
        assert_eq!(guard.on_response(0x9999, BUDS, now), SwitchReason::Media);
        assert!(guard.blocks_media());
    }

    #[test]
    fn a_call_response_is_scoped_to_its_exchange() {
        let now = Instant::now();
        let mut guard = CallGuard::default();
        guard.expect_call_response(0x1234, BUDS, now);
        assert_eq!(guard.on_response(0x1234, BUDS, now), SwitchReason::Call);
        assert_eq!(
            guard.on_response(0x1234, BUDS, now),
            SwitchReason::Media,
            "the pending call exchange is consumed by its response"
        );
    }

    #[test]
    fn a_lost_call_response_does_not_lock_media() {
        let now = Instant::now();
        let mut guard = CallGuard::default();
        guard.expect_call_response(7, BUDS, now);
        assert!(!guard.blocks_media());
    }

    #[test]
    fn the_call_ends_on_the_phone_signal() {
        let mut guard = CallGuard::default();
        guard.call_started();
        guard.call_ended();
        assert!(!guard.blocks_media());
    }

    #[test]
    fn explicit_call_state_observation_drives_the_guard() {
        let mut guard = CallGuard::default();
        guard.observe_call_state(true);
        assert!(guard.blocks_media());
        guard.observe_call_state(false);
        assert!(!guard.blocks_media());
    }

    fn coordinator() -> HandoffCoordinator {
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

    fn begin_media_request(
        coordinator: &mut HandoffCoordinator,
        now: Instant,
    ) -> (u64, u16, [u8; 6]) {
        let effects = coordinator.observe_media(MediaObservation::AudioStarted, now);
        effects
            .into_iter()
            .find_map(|effect| match effect {
                CoordinatorEffect::SendSwitchRequest {
                    exchange_id,
                    adv_id,
                    address,
                    ..
                } => Some((exchange_id, adv_id, address)),
                _ => None,
            })
            .expect("a media start requests the Buds when policy allows")
    }

    #[test]
    fn delayed_success_reply_pulls_once_and_clears_before_pull() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        let (_exchange_id, adv_id, address) = begin_media_request(&mut coordinator, now);
        assert!(coordinator.pending_exchange().is_some());
        let effects = coordinator.on_phone_switch_response(
            1,
            adv_id,
            address,
            now + Duration::from_millis(150),
        );
        assert_eq!(effects, vec![CoordinatorEffect::PullA2dp]);
        assert!(
            coordinator.pending_exchange().is_none(),
            "the exchange is cleared atomically before the pull dispatch"
        );
    }

    #[test]
    fn duplicate_success_reply_never_pulls_again() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        let (_exchange_id, adv_id, address) = begin_media_request(&mut coordinator, now);
        let first = coordinator.on_phone_switch_response(1, adv_id, address, now);
        assert_eq!(first, vec![CoordinatorEffect::PullA2dp]);
        let duplicate = coordinator.on_phone_switch_response(1, adv_id, address, now);
        assert!(duplicate.is_empty(), "a duplicate reply must not pull A2DP");
    }

    #[test]
    fn rejected_reply_clears_the_exchange_and_never_pulls() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        let (_exchange_id, adv_id, address) = begin_media_request(&mut coordinator, now);
        let effects = coordinator.on_phone_switch_response(0, adv_id, address, now);
        assert!(effects.is_empty());
        assert!(coordinator.pending_exchange().is_none());
    }

    #[test]
    fn reconnect_invalidates_the_old_exchange_reply() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        let (_exchange_id, adv_id, address) = begin_media_request(&mut coordinator, now);
        coordinator.on_channel_reconnected();
        assert!(coordinator.pending_exchange().is_none());
        let stale = coordinator.on_phone_switch_response(1, adv_id, address, now);
        assert!(stale.is_empty(), "only a current exchange may pull A2DP");
        coordinator.on_channel_closed();
        assert!(
            coordinator
                .on_phone_switch_response(1, adv_id, address, now)
                .is_empty()
        );
    }

    #[test]
    fn overlapping_local_playback_keeps_one_pending_exchange() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        let (first_id, _, _) = begin_media_request(&mut coordinator, now);
        let overlap = coordinator.observe_media(MediaObservation::AudioStarted, now);
        assert!(
            !overlap
                .iter()
                .any(|effect| matches!(effect, CoordinatorEffect::SendSwitchRequest { .. }))
        );
        assert_eq!(
            coordinator.pending_exchange().map(|exchange| exchange.id),
            Some(first_id)
        );
        assert_eq!(
            coordinator.last_acquisition_skip(),
            Some("pending-exchange")
        );
    }

    #[test]
    fn acquisition_skips_while_linux_holds_audio_profile() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        coordinator.observe_profile_ownership(ProfileOwnershipObservation::linux_a2dp(), "test");
        let effects = coordinator.request_acquisition(SwitchReason::Media, now);
        assert!(effects.is_empty());
        assert_eq!(
            coordinator.last_acquisition_skip(),
            Some("linux-holds-audio-profile")
        );
        coordinator.observe_profile_ownership(ProfileOwnershipObservation::linux_hfp(), "test");
        assert!(
            coordinator
                .request_acquisition(SwitchReason::Media, now)
                .is_empty()
        );
    }

    #[test]
    fn residual_generic_connection_still_allows_acquisition() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        coordinator
            .observe_profile_ownership(ProfileOwnershipObservation::residual_generic(), "test");
        let effects = coordinator.request_acquisition(SwitchReason::Media, now);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, CoordinatorEffect::SendSwitchRequest { .. }))
        );
    }

    #[test]
    fn monitor_only_mode_skips_acquisition_and_records_the_reason() {
        let now = Instant::now();
        let mut coordinator = HandoffCoordinator::new(
            HandoffConfig {
                phone_address: "AA:BB:CC:DD:EE:01".to_string(),
                buds_address: "11:22:33:44:55:66".to_string(),
                auto_switch_enabled: false,
                priority: DevicePriority::FirstComeFirstServed,
            },
            Duration::from_secs(10),
        );
        let effects = coordinator.request_acquisition(SwitchReason::Media, now);
        assert!(effects.is_empty());
        assert_eq!(
            coordinator.last_acquisition_skip(),
            Some("auto-switch-disabled")
        );
        assert!(coordinator.pending_exchange().is_none());
    }

    #[test]
    fn peer_host_streaming_yields_buds_without_phone_response() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        coordinator.observe_buds_connection(
            true,
            Some(BudsAdRecord {
                adv_id: 0x1234,
                flags: 0x6C,
            }),
            "test",
            now,
        );

        let effects = coordinator.on_peer_host_streaming(now);
        let release_id = match effects.as_slice() {
            [CoordinatorEffect::BeginRelease { release_id, .. }] => *release_id,
            other => panic!("expected BeginRelease, got {other:?}"),
        };
        assert!(
            coordinator
                .report_release_pause(release_id, true)
                .is_empty()
        );
        assert!(
            coordinator
                .report_release_teardown(release_id, true)
                .is_empty(),
            "peer yield must not send a phone switch response"
        );
        assert!(coordinator.pending_exchange().is_none());
    }

    #[test]
    fn peer_host_streaming_does_not_interrupt_local_streaming() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        coordinator.observe_buds_connection(
            true,
            Some(BudsAdRecord {
                adv_id: 0x1234,
                flags: 0x6C,
            }),
            "test",
            now,
        );
        let effects = coordinator.observe_media(MediaObservation::AudioStarted, now);
        let exchange_id = effects
            .iter()
            .find_map(|effect| match effect {
                CoordinatorEffect::SendSwitchRequest { exchange_id, .. } => Some(*exchange_id),
                _ => None,
            })
            .expect("local streaming requests the Buds");
        coordinator.report_switch_request_delivery(exchange_id, false);
        assert!(coordinator.on_peer_host_streaming(now).is_empty());
    }

    #[test]
    fn release_reply_waits_for_pause_and_teardown_reports() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        let effects = coordinator.on_phone_switch_request(0x1234, BUDS, REASON_MEDIA, now);
        let release_id = match effects.as_slice() {
            [CoordinatorEffect::BeginRelease { release_id, .. }] => *release_id,
            other => panic!("expected BeginRelease, got {other:?}"),
        };
        assert!(
            coordinator
                .report_release_pause(release_id, true)
                .is_empty()
        );
        let reply = coordinator.report_release_teardown(release_id, true);
        assert_eq!(
            reply,
            vec![CoordinatorEffect::SendSwitchResponse {
                result: 1,
                adv_id: 0x1234,
                address: BUDS,
            }]
        );
        assert_eq!(coordinator.state(), HandoffState::PhoneActive);
    }

    #[test]
    fn failed_pause_or_teardown_reports_a_failed_release_reply() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        let effects = coordinator.on_phone_switch_request(0x1234, BUDS, REASON_MEDIA, now);
        let release_id = match effects.as_slice() {
            [CoordinatorEffect::BeginRelease { release_id, .. }] => *release_id,
            other => panic!("expected BeginRelease, got {other:?}"),
        };
        assert!(
            coordinator
                .report_release_pause(release_id, false)
                .is_empty()
        );
        let reply = coordinator.report_release_teardown(release_id, true);
        assert_eq!(
            reply,
            vec![CoordinatorEffect::SendSwitchResponse {
                result: 0,
                adv_id: 0x1234,
                address: BUDS,
            }]
        );
    }

    #[test]
    fn non_call_phone_request_clears_the_call_guard() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        coordinator.on_phone_switch_request(0x1234, BUDS, REASON_CALL, now);
        assert!(coordinator.call_active());
        coordinator.on_phone_switch_request(0x1234, BUDS, REASON_MEDIA, now);
        assert!(
            !coordinator.call_active(),
            "a non-call phone request ends the phone-owned call state"
        );
        let effects =
            coordinator.request_acquisition(SwitchReason::Media, now + Duration::from_secs(11));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, CoordinatorEffect::SendSwitchRequest { .. }))
        );
    }

    #[test]
    fn buds_returned_observation_clears_the_call_guard() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        coordinator.observe_call_state(CallStateObservation::Active);
        coordinator.observe_buds_connection(false, None, "test", now);
        assert!(coordinator.call_active());
        coordinator.observe_buds_connection(
            true,
            Some(BudsAdRecord {
                adv_id: 0x1234,
                flags: crate::ble::BUDS_AD_FLAGS_CONNECTED,
            }),
            "test",
            now,
        );
        assert!(
            !coordinator.call_active(),
            "the Buds returning ends the phone-owned call state"
        );
    }

    #[test]
    fn linux_active_transition_completes_and_peer_ble_audio_is_ignored() {
        let now = Instant::now();
        let mut first_coordinator = coordinator();
        let (_exchange_id, adv_id, address) = begin_media_request(&mut first_coordinator, now);
        assert_eq!(
            first_coordinator.on_phone_switch_response(1, adv_id, address, now),
            vec![CoordinatorEffect::PullA2dp]
        );
        assert_eq!(first_coordinator.state(), HandoffState::LinuxActive);
        let event = BleAdvEvent {
            address: "AA:BB:CC:DD:EE:01".to_string(),
            address_type: bluer::AddressType::LePublic,
            rssi: -60,
            header: crate::protocol::BleHeader {
                version: crate::protocol::BleHeader::EXPECTED_VERSION,
                subtype: crate::protocol::BleHeader::EXPECTED_SUBTYPE,
                flags: crate::protocol::BleHeader::FLAG_EXTENDED_ADV,
            },
            device_type: crate::protocol::DeviceType::Phone,
            context: None,
            audio_state: AudioState::Streaming,
            coc_psm: None,
            raw_data: Vec::new(),
        };
        assert!(
            first_coordinator.observe_ble_event(&event).is_empty(),
            "peer BLE audio state must not trigger a yield or phone ownership"
        );
        assert_eq!(first_coordinator.state(), HandoffState::LinuxActive);

        // Peer metadata also never blocks local-media acquisition.
        let mut fresh = coordinator();
        fresh.observe_ble_event(&event);
        let effects = fresh.request_acquisition(SwitchReason::Media, now);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, CoordinatorEffect::SendSwitchRequest { .. }))
        );
    }

    #[test]
    fn peer_metadata_does_not_drive_call_policy() {
        let now = Instant::now();
        let mut coordinator = coordinator();
        coordinator.observe_call_state(CallStateObservation::Active);
        let idle = BleAdvEvent {
            address: "AA:BB:CC:DD:EE:01".to_string(),
            address_type: bluer::AddressType::LePublic,
            rssi: -60,
            header: crate::protocol::BleHeader {
                version: crate::protocol::BleHeader::EXPECTED_VERSION,
                subtype: crate::protocol::BleHeader::EXPECTED_SUBTYPE,
                flags: crate::protocol::BleHeader::FLAG_EXTENDED_ADV,
            },
            device_type: crate::protocol::DeviceType::Phone,
            context: None,
            audio_state: AudioState::Idle,
            coc_psm: None,
            raw_data: Vec::new(),
        };
        coordinator.observe_ble_event(&idle);
        assert!(
            coordinator.call_active(),
            "BLE audio bytes must not clear call state"
        );
        let blocked = coordinator.request_acquisition(SwitchReason::Media, now);
        assert!(blocked.is_empty());
        coordinator.observe_call_state(CallStateObservation::Inactive);
        let allowed = coordinator.request_acquisition(SwitchReason::Media, now);
        assert!(
            allowed
                .iter()
                .any(|effect| matches!(effect, CoordinatorEffect::SendSwitchRequest { .. }))
        );
    }

    #[test]
    fn ownership_and_route_records_are_observable_and_credential_free() {
        let mut coordinator = coordinator();
        coordinator.observe_profile_ownership(ProfileOwnershipObservation::linux_a2dp(), "bluez");
        let ownership = coordinator
            .last_ownership_record()
            .expect("ownership record is emitted")
            .to_string();
        assert!(ownership.contains("owner=linux"));
        assert!(ownership.contains("reason=bluez"));
        coordinator.observe_route_readiness(true, "a2dp-pull");
        assert_eq!(
            coordinator.last_route_record(),
            Some("route-readiness ready=true reason=a2dp-pull")
        );
        coordinator.observe_route_readiness(true, "duplicate");
        assert_eq!(
            coordinator.last_route_record(),
            Some("route-readiness ready=true reason=a2dp-pull"),
            "only transitions emit records"
        );
        coordinator.observe_route_readiness(false, "profiles-torn-down");
        assert_eq!(
            coordinator.last_route_record(),
            Some("route-readiness ready=false reason=profiles-torn-down")
        );
        for record in [
            ownership,
            coordinator.last_route_record().unwrap().to_string(),
        ] {
            let lower = record.to_ascii_lowercase();
            assert!(!lower.contains("key"));
            assert!(!lower.contains("token"));
            assert!(!lower.contains("certificate"));
        }
    }
}
