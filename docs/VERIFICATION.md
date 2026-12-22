# Verification

**Last updated:** 2026-12-21
**Scope:** Open issue set #10, #11, #12, #13, and #18 (`specs/spec-open-issues-fixes.md`), plus issue #23 documentation review (`specs/spec-ble-advertisement.md`)
**Related sources:** `docs/requirements/FR-NFR-seuil-open-issues.md` (`FR-039`, `FR-040`, `NFR-010`), `DECISIONS.md` (2026-12-18 entries); issue #23: `docs/requirements/FR-NFR-seuil-ble-advertisement.md` (`FR-046`)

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

**Review date:** 2026-12-21
**Scope:** Protocol and README documentation of the capability-aware BLE
advertisement strategy, byte budgets, and base-payload fallback warning.

| Item | Review result | Evidence |
|---|---|---|
| Protocol documentation | **COMPLETE** | `docs/PROTOCOL_SPEC.md` section 2.12 records the outgoing 22-byte base and 26-byte full MCF composition, the 31-byte legacy advertising limit, the 24-byte legacy manufacturer payload limit with Flags AD present, scan response Flags AD omission and 30-byte manufacturer AD entry within 31 bytes, the capability query, the extended, scan response, and base-payload carrier order, the fallback warning, and `[INFERRED]` / `[NEEDS VALIDATION]` confidence notes. |
| README documentation | **COMPLETE** | `README.md` advertisement notes and troubleshooting rows describe the capability-aware strategy, the legacy and scan response budgets, the `Ctx={lost}` condition, and that the base-payload fallback warning means the 22-byte base payload was registered because the full 26-byte payload could not be carried. |

### Issue #23 hardware and BlueZ experimental property checks

These checks remain **UNVERIFIED** and **`[NEEDS VALIDATION]`** until a physical
hardware run records evidence. Documentation review does not verify hardware
behavior and does not change any hardware status above.

| ID | Check | Expected result | Status |
|---|---|---|---|
| HW-23-01 | BlueZ 5.83 experimental `ScanResponseManufacturerData` and `SecondaryChannel` property availability and enforcement | The support-confirmation predicate detects actual support; unconfirmed or rejected properties fall back to the 22-byte base payload without a retry loop | **UNVERIFIED** (`[NEEDS VALIDATION]`) |
| HW-23-02 | Physical advertisement registration and phone behavior across adapters with extended advertising, scan response, or neither capability | The full 26-byte payload is carried through the selected carrier when confirmed; otherwise the 22-byte base payload registers within legacy limits with the fallback warning, and the phone maps and switches the Buds as expected | **UNVERIFIED** (not run on hardware) |
