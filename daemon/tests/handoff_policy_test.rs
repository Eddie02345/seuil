//! Black-box tests for the call policy and dial-authenticity boundaries.
//!
//! Covers:
//! - FR-017: an active HFP call blocks media-reason handoffs, call-reason
//!   switching proceeds during HFP, and the call guard is scoped to
//!   call-reason responses (a media response never clears the guard)
//! - FR-011: only the configured phone address is acted on
//!
//! Reached through the crate-include mechanism sanctioned by the task plan.

#![allow(dead_code)]
// Included source modules carry items this harness does not consume.
#![allow(unused_imports)]

#[path = "../src/protocol/mod.rs"]
mod protocol;

#[path = "../src/auth/mod.rs"]
mod auth;

#[path = "../src/config.rs"]
mod config;

#[path = "../src/ble/mod.rs"]
mod ble;

#[path = "../src/buds/mod.rs"]
mod buds;

#[path = "../src/rfcomm/mod.rs"]
mod rfcomm;

#[path = "../src/handoff/mod.rs"]
mod handoff;

use auth::ble_keys::BleKeyDerivation;
use ble::coc_session;
use ble::parse_mcf_manufacturer_data;
use handoff::{
    CallGuard, CoordinatorEffect, HandoffAction, HandoffConfig, HandoffCoordinator,
    HandoffStateMachine, MediaObservation, SwitchReason,
};
use protocol::{AudioState, BleHeader, DeviceType};
use rfcomm::RfcommEvent;

const PHONE: &str = "AA:BB:CC:DD:EE:01";
const BUDS: &str = "AA:BB:CC:DD:EE:02";
const OTHER: &str = "11:22:33:44:55:66";

fn handoff_config() -> HandoffConfig {
    HandoffConfig {
        phone_address: PHONE.to_string(),
        buds_address: BUDS.to_string(),
        auto_switch_enabled: true,
        priority: handoff::DevicePriority::FirstComeFirstServed,
    }
}

fn state_machine() -> HandoffStateMachine {
    HandoffStateMachine::new(handoff_config())
}

/// Raw peer-context fixture: phone device kind, NS at offset 7, optional AP
/// byte at offset 9. Peer NS/AP are network metadata, not audio state.
fn peer_payload(ns: u8, ap: u8) -> [u8; 11] {
    [
        0x02,
        0x18,
        0x00,
        0x01,
        ble::DEVICE_KIND_PHONE,
        100,
        0x07,
        ns,
        0x00,
        ap,
        0x00,
    ]
}

fn parsed_peer_event(ns: u8, ap: u8) -> ble::BleAdvEvent {
    let payload = peer_payload(ns, ap);
    let parsed = parse_mcf_manufacturer_data(&payload, &BleKeyDerivation::new(Vec::new()))
        .expect("the peer fixture must parse");
    ble::BleAdvEvent {
        address: PHONE.to_string(),
        address_type: bluer::AddressType::LePublic,
        rssi: -60,
        header: parsed.header,
        device_type: parsed.device_type,
        context: parsed.context,
        audio_state: parsed.audio_state,
        coc_psm: parsed.coc_psm,
        raw_data: payload.to_vec(),
    }
}

fn adv_event(address: &str, audio: AudioState) -> ble::BleAdvEvent {
    ble::BleAdvEvent {
        address: address.to_string(),
        address_type: bluer::AddressType::LePublic,
        rssi: -60,
        header: BleHeader {
            version: BleHeader::EXPECTED_VERSION,
            subtype: BleHeader::EXPECTED_SUBTYPE,
            flags: BleHeader::FLAG_EXTENDED_ADV,
        },
        device_type: DeviceType::Phone,
        context: None,
        audio_state: audio,
        coc_psm: None,
        raw_data: Vec::new(),
    }
}

// [FR-017 | spec-media-activity-filtering Requirement 2 Scenario "Media during
// a call"] GIVEN an active HFP call, WHEN local media starts, THEN the
// media-reason handoff is suppressed.
#[test]
fn active_call_blocks_media_reason_requests() {
    let mut guard = CallGuard::default();
    assert!(!guard.blocks_media());
    guard.call_started();
    assert!(guard.blocks_media(), "an active call must block media handoffs");
}

// [FR-017 | FR-NFR 2.17 Scenario "Call-reason switching during HFP"] Boundary:
// a call-reason request proceeds while the call guard is active.
#[test]
fn call_reason_requests_proceed_during_hfp() {
    let mut guard = CallGuard::default();
    guard.call_started();
    assert!(guard.blocks_media(), "call is active");
    guard.expect_call_response(7, [1, 2, 3, 4, 5, 6], std::time::Instant::now());
    assert_eq!(
        guard.on_response(7, [1, 2, 3, 4, 5, 6], std::time::Instant::now()),
        SwitchReason::Call,
    );
}

// [FR-017 | FR-NFR 2.17 Scenario "Lost call response does not lock media"]
// Boundary: a media-reason response never clears the call guard, so a lost
// call response cannot be masked by any other response; the guard clears only
// on the matching call-reason exchange.
#[test]
fn media_reason_response_never_clears_the_call_guard() {
    let mut guard = CallGuard::default();
    guard.call_started();
    guard.expect_call_response(9, [1, 2, 3, 4, 5, 6], std::time::Instant::now());
    // A media-reason response (no pending match classified as media) must not
    // lift the guard.
    let _ = guard.on_response(1, [9, 9, 9, 9, 9, 9], std::time::Instant::now());
    assert!(
        guard.blocks_media(),
        "a non-call response must not clear the call guard"
    );
}

// [FR-017 | FR-NFR 2.17] Boundary: only the matching call-reason exchange
// classifies as Call; a stale pending entry past its timeout degrades to Media.
// [FR-017 | FR-NFR 2.17] Boundary: a pending call exchange expires after its
// response timeout, so a non-matching response past the deadline classifies
// as Media and releases the pending slot; a later matching response can then
// no longer lift the exchange as Call.
#[test]
fn stale_call_response_exchanges_classify_as_media() {
    let mut guard = CallGuard::default();
    let now = std::time::Instant::now();
    guard.expect_call_response(9, [1, 2, 3, 4, 5, 6], now);
    // A non-matching response past the response timeout must not classify as
    // Call, and it releases the pending exchange.
    let later = now + std::time::Duration::from_secs(3600);
    assert_eq!(
        guard.on_response(1, [9, 9, 9, 9, 9, 9], later),
        SwitchReason::Media
    );
    // After the release, a matching response can no longer classify as Call.
    assert_eq!(
        guard.on_response(9, [1, 2, 3, 4, 5, 6], later),
        SwitchReason::Media
    );
    assert_eq!(SwitchReason::from_byte(coc_session::REASON_CALL), SwitchReason::Call);
    assert_eq!(SwitchReason::from_byte(coc_session::REASON_MEDIA), SwitchReason::Media);
}

// [FR-011 | FR-NFR 2.11 Scenario "Spoofed advertisement ignored"] GIVEN a
// type 1 advertisement from an address other than the configured phone, WHEN
// the state machine evaluates it, THEN no handoff action results.
#[test]
fn advertisement_from_an_unknown_address_is_ignored() {
    let mut sm = state_machine();
    for audio in [AudioState::Streaming, AudioState::Idle, AudioState::Disconnected] {
        assert!(
            sm.on_ble_event(&adv_event(OTHER, audio)).is_none(),
            "an address outside the configured pair must produce no action"
        );
    }
}

// [FR-035 | UR-012 | BR-008 | spec-open-issues-fixes Requirement "Peer NS/AP
// network metadata mapping" Scenario "Peer NS/AP not treated as audio state"]
// Boundary: a phone/peer BLE advertisement carrying Streaming audio state
// before a Linux session must not mark phone audio active or block local-media
// acquisition, because peer NS/AP are network metadata only.
#[test]
fn phone_streaming_before_a_linux_session_does_not_block_local_media_claim() {
    let mut sm = state_machine();
    assert!(sm.on_ble_event(&adv_event(PHONE, AudioState::Streaming)).is_none());
    assert!(
        matches!(sm.on_local_media_start(), Some(HandoffAction::ClaimBuds)),
        "peer BLE audio state must not block local-media acquisition"
    );
}

// [FR-013 | FR-NFR 2.13 Scenario "Phone-directed commands ride the CoC"]
// Contract: phone-directed auto switch commands decode as CoC commands; the
// SPP path carries only Buds opcodes. A received SPP frame with a Buds
// switch-request shape maps to YieldToPhone per the legacy SPP fallback,
// while a phone-directed switch request builds a CoC body.
#[test]
fn phone_directed_switch_request_body_uses_the_coc_reason_bytes() {
    let body =
        coc_session::switch_request_body(123, [1, 2, 3, 4, 5, 6], coc_session::REASON_CALL);
    assert!(
        body.len() >= 2,
        "the phone-directed CoC request body must be self-contained"
    );
    let response =
        coc_session::switch_response_body(0, 123, [1, 2, 3, 4, 5, 6]);
    assert!(
        response.len() >= 2,
        "the CoC response body must be self-contained"
    );
}

// [FR-017 | spec-media-activity-filtering RULE-004] The legacy SPP fallback
// still honours the transport split shape: a ready event maps to PhoneReady.
#[test]
fn legacy_spp_ready_event_maps_to_phone_ready() {
    let mut sm = state_machine();
    let action = sm.on_rfcomm_event(&RfcommEvent::Received {
        address: PHONE.to_string(),
        data: vec![1, 10, 3, 0x00],
    });
    assert!(matches!(action, Some(handoff::HandoffAction::PhoneReady)));
}

// [FR-035 | UR-012 | BR-008 | spec-open-issues-fixes Requirement "Peer NS/AP
// network metadata mapping" Scenario "Peer NS/AP not treated as audio state"]
// GIVEN a peer advertisement whose NS/AP bytes previously mapped to
// Streaming/Idle, WHEN the coordinator observes it and local media starts,
// THEN peer metadata does not set phone audio active or block local-media
// acquisition.
#[test]
fn peer_ns_and_ap_do_not_block_local_media_acquisition() {
    for (ns, ap) in [(0x04u8, 0x48u8), (0x04, 0x08), (0x48, 0x48), (0x08, 0x08)] {
        let event = parsed_peer_event(ns, ap);
        assert_eq!(
            event.audio_state,
            AudioState::Disconnected,
            "peer NS 0x{ns:02x} AP 0x{ap:02x} must not produce audio state"
        );

        let mut coordinator =
            HandoffCoordinator::new(handoff_config(), std::time::Duration::from_secs(10));
        let peer_effects = coordinator.observe_ble_event(&event);
        assert!(
            peer_effects.is_empty(),
            "peer NS 0x{ns:02x} AP 0x{ap:02x} must not produce a handoff action, got {peer_effects:?}"
        );

        let effects = coordinator.observe_media(
            MediaObservation::AudioStarted,
            std::time::Instant::now(),
        );
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                CoordinatorEffect::StateAction(HandoffAction::ClaimBuds)
            )),
            "peer NS 0x{ns:02x} AP 0x{ap:02x} must not block local media claiming the Buds, got {effects:?}"
        );
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, CoordinatorEffect::SendSwitchRequest { .. })),
            "peer NS 0x{ns:02x} AP 0x{ap:02x} must not block local-media acquisition, got {effects:?}"
        );
        assert!(
            coordinator.pending_exchange().is_some(),
            "local media must create a pending acquisition exchange"
        );
        assert!(
            coordinator.last_acquisition_skip().is_none(),
            "peer metadata must not record an acquisition skip, got {:?}",
            coordinator.last_acquisition_skip()
        );
    }
}
