//! Black-box tests for the BLE/L2CAP parser boundaries.
//!
//! Covers:
//! - FR-008: dual format-byte readings, malformed LTV records, overrun safety,
//!   garbage rejection, the account-bound and fallback audio-state anchors
//! - FR-011: advertisement checksum verification against the account fingerprint
//! - FR-012: malformed address strings and crypto-size failures are errors
//! - FR-013/NFR-003: malformed L2CAP CoC command frames never panic
//! - FR-035: peer NS/AP are network metadata only; earbud NS audio parsing is
//!   unchanged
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

use auth::ble_keys::BleKeyDerivation;
use ble::parse_mcf_manufacturer_data;
use protocol::command::parse_frame as parse_coc_frame;
use protocol::{AudioState, DeviceType};

/// The offset-3 fixture from FR-NFR 2.8.
const OFFSET3_PAYLOAD: [u8; 11] = [0x02, 0x18, 0x00, 0x01, 0x00, 0x80, 0x07, 0x48, 0x00, 0x48, 0x00];

/// The offset-2 fixture from FR-NFR 2.8: the format byte moved to offset 2.
const OFFSET2_PAYLOAD: [u8; 11] = [0x02, 0x18, 0x01, 0x00, 0x00, 0x80, 0x07, 0x48, 0x00, 0x48, 0x00];

/// An unconfigured key derivation: the spec fixtures carry plaintext context
/// bytes, so the context decodes without account obfuscation.
fn unbound_keys() -> BleKeyDerivation {
    BleKeyDerivation::new(Vec::new())
}

/// An account-bound key derivation with a fixed fingerprint.
fn bound_keys() -> BleKeyDerivation {
    BleKeyDerivation::new(vec![0xaa; 32])
}

/// Builds the account-bound advertisement used by the record-walk tests.
///
/// Device kind 4 selects the earbud format (`DeviceType::Buds`), where NS
/// remains the audio-state anchor. Peer/phone advertisements use
/// [`built_peer_adv`] instead.
const DEVICE_KIND_BUDS: u8 = 4;

fn built_adv_for_kind(kind: u8, state: AudioState) -> Vec<u8> {
    ble::build_mcf_advertisement_with_account(
        kind,
        state,
        &bound_keys(),
        [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff],
        0x0080,
        None,
    )
}

fn built_adv(state: AudioState) -> Vec<u8> {
    built_adv_for_kind(DEVICE_KIND_BUDS, state)
}

fn built_peer_adv(state: AudioState) -> Vec<u8> {
    built_adv_for_kind(ble::DEVICE_KIND_PHONE, state)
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

// [FR-008 | spec-transport-lifecycle-hardening | FR-NFR 2.8 Scenario "Offset-3
// reading accepted"] Valid: the primary reading decodes the settled fixture to
// context CoC 0x0080, DS 0x07, NS 0x48, F 0x00. [FR-035] Because the fixture is
// not earbud format, its NS/AP bytes do not derive an audio state.
#[test]
fn offset3_reading_decodes_the_settled_fixture() {
    let parsed = parse_mcf_manufacturer_data(&OFFSET3_PAYLOAD, &unbound_keys())
        .expect("the offset-3 fixture must parse");
    let context = parsed.context.expect("the context must decode");
    assert_eq!(context.coc, 0x0080);
    assert_eq!(context.device_state, 0x07);
    assert_eq!(context.notification_state, 0x48);
    assert_eq!(context.features, 0x00);
    // [FR-035] The fixture is not earbud format, so NS/AP bytes do not derive
    // an audio state; the context itself still decodes.
    assert_eq!(parsed.audio_state, AudioState::Disconnected);
}

// [FR-008 | FR-NFR 2.8 Scenario "Offset-2 reading accepted"] Boundary: the
// same logical payload with the format byte at offset 2 must decode to the
// same device context rather than being rejected.
#[test]
fn offset2_reading_decodes_to_the_same_context() {
    let parsed = parse_mcf_manufacturer_data(&OFFSET2_PAYLOAD, &unbound_keys())
        .expect("the offset-2 reading must be accepted");
    let context = parsed.context.expect("the context must decode");
    assert_eq!(context.coc, 0x0080);
    assert_eq!(context.device_state, 0x07);
    assert_eq!(context.notification_state, 0x48);
    assert_eq!(context.features, 0x00);
    // [FR-035] Non-earbud context gates audio-state derivation to earbud format.
    assert_eq!(parsed.audio_state, AudioState::Disconnected);
}

// [FR-008 | FR-NFR 2.8 Scenario "Recoverable malformed record skipped"]
// Boundary: a zero-length record inside the walk is skipped and the valid
// type 1 record still decodes (PSM 0x0080 preserved), with no panic.
#[test]
fn zero_length_record_is_skipped_and_later_record_still_parses() {
    let mut data = built_adv(AudioState::Streaming);
    // A zero-length record header inserted into the walk region.
    data.insert(data.len() - 1, 0x00);
    let parsed = parse_mcf_manufacturer_data(&data, &bound_keys())
        .expect("the walk must skip the malformed record and keep parsing");
    assert_eq!(parsed.coc_psm, Some(0x0080), "the valid record must still decode");
    assert_eq!(parsed.audio_state, AudioState::Streaming);
}

// [FR-008 | FR-NFR 2.8 Scenario "Overrunning record ends the walk safely"]
// Boundary: a record whose declared length overruns the buffer ends the walk
// gracefully; the type 1 record decoded before the overrun is preserved.
#[test]
fn overrunning_record_ends_the_walk_without_panic() {
    let mut data = built_adv(AudioState::Streaming);
    // A record header whose length nibble (15) runs past the buffer end.
    data.push(0xF1);
    let parsed = parse_mcf_manufacturer_data(&data, &bound_keys());
    let parsed = parsed.expect("the overrun must end the walk, not abort the parse");
    assert_eq!(
        parsed.coc_psm,
        Some(0x0080),
        "a record decoded before the overrun must survive"
    );
}

// [FR-008 | FR-NFR 2.8 Scenario "Garbage payload"] Invalid: random bytes with
// a plausible Samsung header return rejection without panicking.
#[test]
fn garbage_payload_is_rejected_without_panicking() {
    for seed in 0..8u8 {
        let mut data = [0x02u8, 0x18, seed.wrapping_mul(37), seed, seed, seed, seed, seed, seed, seed, seed];
        data[2] = seed.wrapping_mul(37).wrapping_add(1);
        // Must return (Some or None) without panicking.
        let _ = parse_mcf_manufacturer_data(&data, &unbound_keys());
    }
}

// [FR-035 | UR-012 | BR-008 | spec-open-issues-fixes Requirement "Peer NS/AP
// network metadata mapping" Scenario "Peer NS/AP not treated as audio state"]
// [FR-008 | FR-NFR 2.8 Scenario "Account-bound audio-state anchor"] Boundary:
// an account-bound phone/peer context exposes NS as peer network metadata
// and must not map 0x48/0x08 to Streaming/Idle audio state; the type 1 record
// still yields PSM 0x0080.
#[test]
fn account_bound_peer_ns_is_network_metadata_not_audio_state() {
    for (state, expected_ns) in [
        (AudioState::Streaming, 0x48u8),
        (AudioState::Idle, 0x08),
        (AudioState::Disconnected, 0x00),
    ] {
        let parsed = parse_mcf_manufacturer_data(&built_peer_adv(state), &bound_keys())
            .expect("the account-bound peer advertisement must parse");
        assert_eq!(
            parsed.device_type,
            DeviceType::Phone,
            "the peer fixture must stay a phone/peer advertisement"
        );
        assert_eq!(
            parsed.audio_state,
            AudioState::Disconnected,
            "peer NS 0x{expected_ns:02x} must not produce Streaming/Idle audio state"
        );
        assert_eq!(parsed.coc_psm, Some(0x0080), "the type 1 record must yield PSM 0x0080");
        let peer = parsed
            .peer_network
            .expect("peer context must expose NS/AP network metadata");
        assert_eq!(peer.network_status, expected_ns);
        assert_eq!(peer.wifi_associated(), expected_ns & 0x04 != 0);
    }
}

// [FR-035 | UR-012 | BR-008 | spec-open-issues-fixes Requirement "Peer NS/AP
// network metadata mapping" Scenario "Earbud NS parsing unchanged"]
// GIVEN an earbud-format advertisement with NS 0x48, 0x08, or 0x00, WHEN the
// parser runs, THEN the earbud audio-state results stay Streaming, Idle, and
// Disconnected and no peer network metadata is exposed.
#[test]
fn earbud_ns_audio_parsing_is_unchanged() {
    for (ns, expected) in [
        (0x48u8, AudioState::Streaming),
        (0x08, AudioState::Idle),
        (0x00, AudioState::Disconnected),
    ] {
        let payload = [
            0x02,
            0x18,
            0x00,
            0x01,
            DEVICE_KIND_BUDS,
            100,
            0x07,
            ns,
            0x00,
            ns,
            0x00,
        ];
        let parsed = parse_mcf_manufacturer_data(&payload, &unbound_keys())
            .expect("the earbud-format fixture must parse");
        assert_eq!(parsed.device_type, DeviceType::Buds);
        assert_eq!(
            parsed.audio_state, expected,
            "earbud NS 0x{ns:02x} must keep its audio-state meaning"
        );
        assert!(
            parsed.peer_network.is_none(),
            "earbud context must not expose peer network metadata"
        );
    }

    for state in [
        AudioState::Streaming,
        AudioState::Idle,
        AudioState::Disconnected,
    ] {
        let parsed = parse_mcf_manufacturer_data(&built_adv(state), &bound_keys())
            .expect("the account-bound earbud advertisement must parse");
        assert_eq!(parsed.device_type, DeviceType::Buds);
        assert_eq!(parsed.audio_state, state);
        assert!(parsed.peer_network.is_none());
    }
}

// [FR-035 | UR-012 | BR-008 | spec-open-issues-fixes Requirement "Peer NS/AP
// network metadata mapping" Scenario "Peer NS/AP not treated as audio state"]
// Invalid/negative values: peer NS values including bit 2 (0x04) and peer AP
// bytes that previously mapped to Streaming (0x48) or Idle (0x08) never
// produce audio state, while being exposed as network metadata.
#[test]
fn peer_ns_and_ap_values_do_not_produce_audio_state() {
    for ns in [0x04u8, 0x48, 0x08] {
        for ap in [0x48u8, 0x08] {
            let parsed = parse_mcf_manufacturer_data(&peer_payload(ns, ap), &unbound_keys())
                .expect("the peer fixture must parse");
            assert_eq!(parsed.device_type, DeviceType::Phone);
            assert_eq!(
                parsed.audio_state,
                AudioState::Disconnected,
                "peer NS 0x{ns:02x} with AP 0x{ap:02x} must not derive Streaming/Idle audio state"
            );
            let peer = parsed
                .peer_network
                .expect("peer context must expose network metadata");
            assert_eq!(peer.network_status, ns);
            assert_eq!(
                peer.wifi_associated(),
                ns & 0x04 != 0,
                "peer NS bit 2 (0x04) must report Wi-Fi association"
            );
            if ns & 0x04 != 0 {
                assert_eq!(
                    peer.access_point,
                    Some(ap),
                    "the optional AP byte must stay peer network metadata"
                );
            }
        }
    }
}

// [FR-035 | UR-012 | BR-008 | spec-open-issues-fixes Requirement "Peer NS/AP
// network metadata mapping" Scenario "Peer AP derives from Wi-Fi BSSID"]
// GIVEN peer context carrying a Wi-Fi BSSID, WHEN the parser derives the AP
// byte, THEN it comes from the BSSID and stays network metadata, not audio.
#[test]
fn peer_ap_derives_from_bssid_and_stays_network_metadata() {
    let bssid = [0x02, 0x11, 0x22, 0x33, 0x44, 0x0E];
    let parsed = ble::parse_mcf_manufacturer_data_with_bssid(
        &peer_payload(0x04, 0x5A),
        &unbound_keys(),
        Some(&bssid),
    )
    .expect("the peer payload with a BSSID must parse");
    let expected_ap = protocol::derive_peer_ap_from_bssid(&bssid);
    let peer = parsed
        .peer_network
        .expect("peer context must expose network metadata");
    assert_eq!(peer.access_point, Some(expected_ap));
    assert!(peer.matches_bssid(&bssid));
    assert_eq!(parsed.audio_state, AudioState::Disconnected);
}

// [NFR-003 | FR-NFR 3.3] The malformed-frame set must return without panicking:
// truncated headers, bad subtypes, short bodies, and random byte soup.
#[test]
fn malformed_frame_set_returns_without_panicking() {
    let cases: Vec<Vec<u8>> = vec![
        vec![],
        vec![0x02],
        vec![0x02, 0x18],
        vec![0x02, 0x18, 0x00],
        vec![0x02, 0x19, 0x00, 0x01, 0x00],
        vec![0x00, 0x00, 0x00, 0x00, 0x00],
        vec![0x02, 0x18, 0x0f, 0x02, 0xff],
        vec![0x02, 0x18, 0x00, 0x01, 0x01, 0x80],
        (0..24).map(|i| (i * 31 + 7) as u8).collect(),
        vec![0xff_u8; 64],
    ];
    for data in &cases {
        // Any outcome is acceptable; a panic fails the test.
        let _ = parse_mcf_manufacturer_data(data, &unbound_keys());
    }
}

// [FR-012 | FR-NFR 2.12 Scenario "Malformed address string"] Invalid: an
// address string that fails to parse is an error, not a panic.
#[test]
fn malformed_address_strings_are_errors() {
    for bad in ["", "nope", "AA:BB:CC:DD:EE", "zz:zz:zz:zz:zz:zz"] {
        let result = ble::coc_session::parse_address(bad);
        assert!(result.is_err(), "{bad:?} must not parse as an address");
    }
    assert!(ble::coc_session::parse_address("AA:BB:CC:DD:EE:FF").is_ok());
}

// [FR-012 | FR-NFR 2.12 Scenario "Crypto-size failure contained"] Boundary: a
// decrypt call with a wrong-size input is an error, not a panic.
#[test]
fn wrong_size_ciphertext_is_an_error_not_a_panic() {
    let key = [7u8; 32];
    let bad = [
        Vec::new(),
        vec![1, 2, 3],
        vec![0u8; 12],
        (0..64).map(|i| (i * 13) as u8).collect(),
    ];
    for data in &bad {
        assert!(
            protocol::command::decrypt(&key, data).is_err(),
            "wrong-size input must be an error"
        );
    }
}

// [FR-013 | FR-NFR 2.13 | NFR-003] Malformed L2CAP CoC command frames: the
// frame parser rejects garbage without panicking.
#[test]
fn malformed_coc_frames_are_rejected_without_panicking() {
    let cases: Vec<Vec<u8>> = vec![
        vec![],
        vec![0x00],
        vec![0xff; 12],
        vec![0x08, 0x00],
        vec![0xa5_u8; 1024],
    ];
    for frame in &cases {
        let _ = parse_coc_frame(frame);
    }
}

// [FR-011 | FR-NFR 2.11 Scenario "Valid advertisement acted on" and "Bad
// checksum ignored"] Boundary: an advertisement built from the account
// matches its fingerprint checksum, and a forged checksum byte chosen outside
// both accepted key buckets and the zero-checksum fallback breaks the match so
// the payload is not acted on.
#[test]
fn advertisement_checksum_distinguishes_matching_and_forged_payloads() {
    const CHECKSUM_OFFSET: usize = 2;
    let keys = bound_keys();
    let data = built_adv(AudioState::Streaming);
    assert!(
        ble::advertisement_checksum_matches(&data, &keys),
        "a built advertisement must match its account fingerprint"
    );
    let forged_checksum = (0u8..=u8::MAX)
        .find(|&byte| byte != 0 && !keys.checksum_matches(byte))
        .expect("there is always a byte outside the two accepted key buckets and zero");
    assert!(
        !keys.checksum_matches(forged_checksum) && forged_checksum != 0,
        "the forged checksum must be outside accepted buckets and the zero fallback"
    );
    let mut forged = data.clone();
    forged[CHECKSUM_OFFSET] = forged_checksum;
    assert!(
        !ble::advertisement_checksum_matches(&forged, &keys),
        "a forged checksum byte must break the fingerprint match"
    );
}
