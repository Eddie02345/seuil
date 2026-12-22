# Verification

**Last updated:** 2026-12-22
**Scope:** Open issue set #10, #11, #12, #13, and #18 (`specs/spec-open-issues-fixes.md`), plus issue #23 documentation review (`specs/spec-ble-advertisement.md`, revision 1.2)
**Related sources:** `docs/requirements/FR-NFR-seuil-open-issues.md` (`FR-039`, `FR-040`, `NFR-010`), `DECISIONS.md` (2026-12-18 entries); issue #23: `docs/requirements/FR-NFR-seuil-ble-advertisement.md` (`FR-042` to `FR-046`, `NFR-011`), `docs/decisions/008-ble-advertisement-capability-fallback.md`

## Current status

No physical hardware run has been recorded for this issue set. All items under
"Hardware verification checklist" remain **UNVERIFIED** until a user runs them on
a physical Samsung phone with Galaxy Buds and a Linux host and records the
evidence. Do not report any item passed before that run.

## Hardware verification checklist (FR-040)

Status values: **UNVERIFIED** means the check has not run on physical hardware.
Use **VERIFIED** only after a hardware run with recorded evidence.

| ID | Check | Expected result | Status |
|---|---|---|---|
| HW-01 | Physical both-direction Galaxy Buds handoff (phone to PC and PC to phone) | Seuil moves the Buds to the Linux PC for local playback and returns them to the phone on a phone request, with A2DP/HFP and audio routing working in both directions | **UNVERIFIED** (not run on hardware) |
| HW-02 | Call-priority hardware behavior | An active HFP call keeps the Buds with the call: media-reason handoff stays blocked while call-reason switching remains allowed | **UNVERIFIED** (not run on hardware) |
| HW-03 | Route/handoff latency measurement | Record trigger, route-ready, and audible handoff times for start, stop, and release; compare media-monitor transitions against NFR-008 limits | **UNVERIFIED** (not measured on hardware) |

### HW-01: Physical both-direction transfer

Run both directions on physical hardware:

- **Phone to PC (PC takes the Buds):** With the Buds connected to the phone, start media on the Linux PC. Expected: Seuil sends the switch request, the phone grants it, Linux pulls the A2DP link, and the Buds play PC audio.
- **PC to phone (Buds return to the phone):** With the Buds owned by the Linux PC, start media on the phone. Expected: the phone requests the Buds back, Seuil pauses local playback, tears down A2DP/HFP, and answers the phone; the Buds return to the phone and play phone audio.

Status: **UNVERIFIED** (not run on hardware).

### HW-02: Call-priority hardware behavior

With an active HFP call on the Buds, trigger local playback on the Linux PC.
Expected: the media-reason handoff remains blocked and the call stays on the
Buds; a call-reason switch remains allowed under policy. Repeat with the phone
reclaiming the Buds during a call to confirm the call audio stays with the
phone.

Status: **UNVERIFIED** (not run on hardware).

### HW-03: Route and handoff latency measurement

Measure and record timestamps for:

- start trigger (local media starts) to route-ready record and audible Buds playback;
- stop trigger to route-not-ready record;
- phone request to release reply and audible Buds return to the phone.

Expected reference limits from NFR-008 for the media monitor at default
settings: start transitions settle within 1 s of the underlying stream change,
and stop transitions settle no later than `stop_hold_ms` (800 ms default) plus
one poll interval after the underlying stop. No physical handoff latency
measurement has been recorded.

Status: **UNVERIFIED** (not measured on hardware).

## Hardware run record

When running the checklist, record:

- phone model and One UI version;
- Buds model and firmware;
- Linux distribution, kernel, and BlueZ version (5.83 or newer);
- Seuil version;
- `journalctl --user -u seuil.service -f` timestamps for the route-readiness and ownership records, and `seuil doctor` output.

This section currently has no hardware run record.

## Instrumentation review (FR-039, NFR-010)

**Review date:** 2026-12-19
**Method:** source inspection of the profile-ownership and route-readiness
instrumentation and its unit assertions. This is a log/diagnostic review note;
it does not claim a hardware run or change any hardware checklist status.

| NFR-010 property | Review result | Evidence |
|---|---|---|
| Credential-free | Instrumentation records contain only owner labels, a readiness boolean, and fixed reason labels. No account keys, tokens, certificates, checksum payload bytes, `ex_hash`, or LTV bytes are logged. | `daemon/src/handoff/mod.rs:424-448`, `daemon/src/handoff/mod.rs:733-757`; advertisement logging keeps payload fields out (`daemon/src/ble/mod.rs:1403-1408`, `daemon/src/ble/mod.rs:1517-1519`); the ownership watcher logs only the Buds address, connected flag, and fixed text (`daemon/src/main.rs:1953`), and profile read failures log only address and error text (`daemon/src/main.rs:1993`). Account fingerprints are not logged (`daemon/src/main.rs:1211`). |
| Bounded length and count | `bounded_label` removes control characters and truncates each label to 64 characters, so each record is one line with bounded length. Ownership records emit once for the initial observation when no prior record exists, then on ownership changes; route readiness records emit on transitions. Duplicate observations emit no new record, and the coordinator keeps only the latest ownership record and latest route record. | `daemon/src/handoff/mod.rs:424-431`, `daemon/src/handoff/mod.rs:433-448`, `daemon/src/handoff/mod.rs:596-604`, `daemon/src/handoff/mod.rs:733-757` |
| Human-readable | Records use single-line key=value text: `profile-ownership owner=<owner> reason=<reason>` and `route-readiness ready=<true\|false> reason=<reason>`; the coordinator exposes the latest record for diagnostics. | `daemon/src/handoff/mod.rs:433-448`, `daemon/src/handoff/mod.rs:596-604`; unit assertions at `daemon/src/handoff/mod.rs:1450-1485` and `daemon/src/main.rs:3087-3090` |

Review conclusion: the instrumentation satisfies NFR-010 by source review for
credential-free fields, bounded per-record length and retained record count, and
human-readable single-line records. A live hardware log capture remains part of
the unverified hardware run above.

## Issue #23 documentation review (FR-046)

**Review date:** 2026-12-22
**Scope:** Protocol, README, and setup/doctor documentation of the revision 1.2
capability-aware BLE advertisement strategy, runtime BlueZ carrier
confirmation, byte budgets, unified fallback triggers, and base-payload
fallback warning.

| Item | Review result | Evidence |
|---|---|---|
| Protocol documentation | **COMPLETE** | `docs/PROTOCOL_SPEC.md` section 2.12 records the outgoing 22-byte base and 26-byte full MCF composition; the 31-byte legacy total and 24-byte legacy manufacturer payload with Flags AD present; the 33-byte extended packet (3-byte Flags AD, 4-byte manufacturer AD header, 26-byte payload) fitting within `MaxAdvLen` with exact 33 accepted and 32 unavailable; scan response Flags AD omission and 30-byte manufacturer AD entry within 31 bytes; the capability query requiring `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) with missing, empty, or wrong-type field failure for both carriers; optional `SupportedSecondaryChannels` missing or `UnknownProperty` as an empty list with a redacted log, successful query, and independent scan response evaluation; experimental carrier confirmation from running bluetoothd version at or above 5.83 (from the `org.bluez` bus-name PID), BlueZ experimental mode enabled (`-E` or `--experimental`), and BlueZ-reported adapter capabilities (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response, non-empty `SupportedSecondaryChannels` for extended advertising), with no server-side D-Bus property confirming client-side support and no probe of `org.bluez.LEAdvertisement1`; missing `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files as inconclusive evidence; carrier-scoped missing-input handling only after a successful capability query for carrier-specific optional evidence; the extended, scan response, and base-payload carrier order; unified fallback triggers (scan response unsupported, support unconfirmed, capability query fails, or registration rejected after carrier-order advancement); base fallback only when no confirmed carrier can carry the full 26-byte payload; the fallback warning; and `[INFERRED]` / `[NEEDS VALIDATION]` confidence notes. |
| README documentation | **COMPLETE** | `README.md` advertisement notes and troubleshooting rows describe the required and optional capability query handling, runtime BlueZ carrier confirmation from version, experimental mode, and adapter capabilities, missing XML files as inconclusive, carrier-scoped missing-input handling, the legacy, extended, and scan response budgets, the carrier order, the unified fallback triggers, base fallback only when no confirmed carrier can carry the full 26-byte payload, the redacted logs, the base-payload fallback warning, the `Ctx={lost}` condition, and that the 22-byte base payload remains valid without experimental mode. |
| Setup and doctor guidance | **COMPLETE** | `README.md` setup and doctor sections, `setup::bluez_dropin_guidance_text` (`daemon/src/setup.rs:63-107`), and the doctor `experimental` check (`daemon/src/doctor.rs:491-519`) state that BlueZ experimental mode (`-E` or `--experimental`) is required for the extended advertising and scan-response carriers and that the 22-byte base-payload fallback remains valid without it. |

### Reporter field evidence (issue #23 follow-up)

The follow-up field report on Fedora 45 with BlueZ 5.88, QCA9377, Galaxy S23
Ultra, and Galaxy Buds3 Pro records the observations below. They are reporter
field observations from the issue report. No hardware run captured a log or
reporter confirmation in this repository, so they do not verify the hardware
checklist items.

| Observation | Reporter evidence | Evidence status |
|---|---|---|
| Adapter capability profile | `SupportedCapabilities` reported `MaxAdvLen=31` and `MaxScnRspLen=31` | **REPORTED** (field observation, not independently reproduced) |
| Optional secondary channels | Querying `SupportedSecondaryChannels` returned `org.freedesktop.DBus.Error.UnknownProperty` and the property was absent from `GetAll` | **REPORTED** (field observation, not independently reproduced) |
| Installed BlueZ interface XML | `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` were absent | **REPORTED** (field observation, not independently reproduced) |
| BlueZ experimental mode | Not enabled | **REPORTED** (field observation, not independently reproduced) |
| Advertisement result | Observed `carrier=base_fallback reason=capability_query_failed full_payload=true`; the 22-byte base advertisement registered within legacy limits | **REPORTED** (field observation, not independently reproduced) |

Under revision 1.2, a missing or `UnknownProperty` `SupportedSecondaryChannels`
is an empty list and the capability query succeeds, while experimental mode off
keeps both experimental carriers unconfirmed, so this profile is expected to
keep a valid base advertisement within legacy limits with the fallback warning.

### Issue #23 hardware and BlueZ experimental property checks

These checks remain **UNVERIFIED** and **`[NEEDS VALIDATION]`** until a physical
hardware run records full end-to-end evidence. The reporter field evidence
above, the documentation review, and the automated tests do not verify hardware
behavior and do not change any hardware status. No repository hardware run is
recorded.

| ID | Check | Expected result | Status |
|---|---|---|---|
| HW-23-01 | BlueZ 5.83 experimental `ScanResponseManufacturerData` and `SecondaryChannel` property availability and enforcement | Experimental carriers are confirmed only from running bluetoothd version at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response, non-empty `SupportedSecondaryChannels` for extended advertising); missing installed XML files stay inconclusive; unconfirmed or rejected carriers advance in carrier order and fall back to the 22-byte base payload without a retry loop | **UNVERIFIED** (`[NEEDS VALIDATION]`) |
| HW-23-02 | Physical advertisement registration and phone behavior across adapters with extended advertising, scan response, or neither capability | The full 26-byte payload is carried through the selected carrier when confirmed; otherwise the 22-byte base payload registers within legacy limits with the fallback warning, and the phone maps and switches the Buds as expected | **UNVERIFIED** (not run on hardware) |

Follow-up checks needed before either item can become **VERIFIED**:

- Run a full end-to-end check on physical hardware for each carrier profile
  (extended advertising, scan response, and base fallback) with Galaxy Buds and
  a Samsung phone, confirming the phone maps PSM owner to Buds and switches
  audio.
- Re-run on the Fedora 45 / BlueZ 5.88 / QCA9377 profile with BlueZ
  experimental mode off and on, and record the `advertisement.capability`,
  `advertisement.optional_property`, `advertisement.carrier.selected`, and
  `advertisement.fallback` log records plus `seuil doctor` output.
- Confirm the running bluetoothd version and `-E`/`--experimental` state are
  read from the `org.bluez` bus-name PID, and that missing
  `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and
  `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files do
  not change carrier selection.
- Record a hardware run entry with the fields listed under "Hardware run
  record".
