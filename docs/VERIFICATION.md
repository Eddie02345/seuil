# Verification

**Last updated:** 2026-12-27
**Scope:** Open issue set #10, #11, #12, #13, and #18 (`specs/spec-open-issues-fixes.md`), issue #23 documentation review (`specs/spec-ble-advertisement.md`, revision 1.3), and the SteamOS Desktop Mode GUI and bootstrap delta (`specs/spec-steamos-deck-support.md`, revision 1.2)
**Related sources:** `docs/requirements/FR-NFR-seuil-open-issues.md` (`FR-039`, `FR-040`, `NFR-010`), `DECISIONS.md` (2026-12-18 entries); issue #23: `docs/requirements/FR-NFR-seuil-ble-advertisement.md` (`FR-042` to `FR-046`, `NFR-011`), `docs/decisions/008-ble-advertisement-capability-fallback.md`, `docs/decisions/009-ble-advertisement-capability-detection.md`, `docs/task-plans/task-plan-ble-advertisement-capability-detection-20261223-2335.md`; SteamOS GUI delta: `docs/requirements/FR-NFR-seuil-steamos-hardening.md`, `docs/decisions/010-steamos-desktop-gui.md`, `docs/task-plans/task-plan-steamdeck-gui-setup-20261227-1302.md`

## Current status

A partial physical hardware run was recorded on 2026-12-27 on a Steam Deck
(SteamOS, BlueZ 5.87, experimental mode), an X1C7 Linux laptop (BlueZ 5.88,
experimental mode off), a Galaxy A57 phone, and Galaxy Buds3 FE. It verified
media handoff in both directions and the scan-response advertisement path;
details are in "Live hardware run record (2026-12-27)" below. Call-priority
hardware behavior (HW-02), route/handoff latency measurement (HW-03), and the
full Desktop Mode GUI/SteamOS checklist remain **UNVERIFIED** as marked.

No hardware verification is claimed for the revision 1.3 capability detection
follow-up beyond the items recorded in that live run. The reporter's 2026-12-23
follow-up records only an experimental-OFF observation. No physical Steam Deck
or SteamOS hardware verification is claimed for the Desktop Mode GUI and
bootstrap delta; those live SteamOS checks remain **UNVERIFIED**. The design
decisions for the GUI, install layout, drop-in policy, and portable build target
are recorded in `docs/decisions/010-steamos-desktop-gui.md`.

## Hardware verification checklist (FR-040)

Status values: **UNVERIFIED** means the check has not run on physical hardware.
Use **VERIFIED** only after a hardware run with recorded evidence.

| ID | Check | Expected result | Status |
|---|---|---|---|
| HW-01 | Physical both-direction Galaxy Buds handoff (phone to PC and PC to phone) | Seuil moves the Buds to the Linux PC for local playback and returns them to the phone on a phone request, with A2DP/HFP and audio routing working in both directions | **VERIFIED (media handoff, Deck↔phone, 2026-12-27)**; HFP/call routing remains covered by HW-02 |
| HW-02 | Call-priority hardware behavior | An active HFP call keeps the Buds with the call: media-reason handoff stays blocked while call-reason switching remains allowed | **UNVERIFIED** (not run on hardware) |
| HW-03 | Route/handoff latency measurement | Record trigger, route-ready, and audible handoff times for start, stop, and release; compare media-monitor transitions against NFR-008 limits | **UNVERIFIED** (not measured on hardware) |

### HW-01: Physical both-direction transfer

Run both directions on physical hardware:

- **Phone to PC (PC takes the Buds):** With the Buds connected to the phone, start media on the Linux PC. Expected: Seuil sends the switch request, the phone grants it, Linux pulls the A2DP link, and the Buds play PC audio.
- **PC to phone (Buds return to the phone):** With the Buds owned by the Linux PC, start media on the phone. Expected: the phone requests the Buds back, Seuil pauses local playback, tears down A2DP/HFP, and answers the phone; the Buds return to the phone and play phone audio.

Status: **VERIFIED for media handoff between the Steam Deck and the Galaxy A57
on 2026-12-27** (see live run record below). Laptop host-initiated pull was
also observed. Call/HFP behavior is tracked separately under HW-02.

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

## Live hardware run record (2026-12-27)

- **Hosts:** Steam Deck (`steamdeck`, SteamOS, BlueZ 5.87, bluetoothd with
  `--experimental`), X1C7 laptop (BlueZ 5.88, experimental mode off), Galaxy A57
  phone (One UI, Samsung MCFDS), Galaxy Buds3 FE.
- **Build:** `feat/steamdeck-gui-setup` development build after `v1.0.2-rc.5`
  with scan-response preference, owner-only advertising, runtime status, and
  game-held stream detection.
- **Host-initiated phone to PC:** Deck logs show `Requesting Buds handoff from
  the phone ... reason="media"`, `Phone answered ... result=1`, then `Pulled
  the Buds A2DP link ... attempt=1` (e.g. 15:24:13–15:24:16 UTC on the test
  build). Laptop logs show the same sequence for laptop pulls.
- **Phone-initiated PC to phone:** With both laptop and Deck services active
  and the laptop advertisement cleared, Deck selected
  `carrier=scan_response ... full_payload=true` and received
  `Phone requested a Buds handoff ... reason=1` at 14:47:18, 14:49:25, and
  14:54:12 UTC; the user confirmed the Buds switched to the phone. Earlier
  `carrier=extended` runs failed until the phone's Bluetooth was toggled.
- **Multi-host:** owner Deck advertised `scan_response` with
  `buds=Some(BudsAdRecord { adv_id: 38376, flags: 108 })`; non-owner laptop
  reported `advertiser: cleared` in `seuil status`. The laptop restart bug that
  re-enabled a non-owner advertisement was reproduced in logs before the fix
  and not observed after.
- **Game-held silent stream:** a silent 10 s WAV played on Deck with
  `PULSE_PROP_media.role=Game` produced `local audio: streaming`, requested and
  pulled the Buds, and advertised `carrier=scan_response` with the Buds record;
  after the stream ended, status returned to `idle` while retaining ownership.
  This verifies PipeWire `Game`-role hold behavior on real hardware, not an
  actual SteamOS Gaming Mode session.
- **Runtime diagnostics:** `seuil status` reported the live snapshot on both
  hosts; `seuil doctor` reported the user unit active with a runtime summary.
- **Still unverified:** actual Gamescope/X11 focus atoms in SteamOS Gaming
  Mode, silent menu/loading transitions under a real game, Gamescope focus
  acquisition, `get-device-state` reply semantics, call-priority behavior,
  latency measurements, and the Desktop Mode GUI/SteamOS bootstrap checklist.

## SteamOS Desktop Mode GUI and bootstrap checks

No physical Steam Deck or SteamOS hardware verification is claimed here. The
design decisions, including the `$HOME` install layout, the flag-gated BlueZ
drop-in policy with the SteamOS `/etc` allowlist caveat, the portable build
target, and the Desktop Mode GUI, launcher, and JSON contracts, are recorded in
`docs/decisions/010-steamos-desktop-gui.md`.

The checks below remain **UNVERIFIED** until a live SteamOS image or physical
Deck run records evidence. Hermetic tests and static validation do not verify
any live SteamOS behavior. Use **VERIFIED** only after a live run with recorded
evidence.

| ID | Check | Expected result | Status |
|---|---|---|---|
| STEAMOS-01 | Current SteamOS image tool presence | `kdialog`, `zenity`, `xdg-utils`, and `desktop-file-utils` are present on the current SteamOS image (or the realized fallback or degradation path is recorded); `kdialog` is preferred and `zenity` is the fallback when `kdialog` is absent | **UNVERIFIED** (not checked on a current image) |
| STEAMOS-02 | Flatpak browser `ms-app://` handoff | A browser installed as a Flatpak hands the `ms-app://` callback to the host desktop entry, or the GUI paste prompt path succeeds when the handoff fails | **UNVERIFIED** (not run on hardware) |
| STEAMOS-03 | SteamOS `/etc` allowlist coverage | `/etc/atomic-update.conf.d/` entry covers `systemd/system/bluetooth.service.d/override.conf` so the optional consented drop-in survives an OS update; record whether the default keep list already covers it | **UNVERIFIED** (not tested across an OS update) |
| STEAMOS-04 | Physical Deck Desktop Mode walkthrough | From a browser download and `.download` rename of `seuil-setup-bootstrap.desktop`, execute the entry in Desktop Mode, complete GUI setup (browser sign-in or paste, device selection, apply), handle BlueZ consent or decline, and finish doctor; no terminal typing except the documented single paste fallback | **UNVERIFIED** (not run on hardware) |
| STEAMOS-05 | Live doctor pass with phone and Buds | Plain `seuil doctor` and `seuil doctor --json` report a passing blocking status with a paired Samsung phone and Galaxy Buds on the Deck | **UNVERIFIED** (not run on hardware) |

To clear these checks, record the SteamOS version, the four tool versions,
whether a Flatpak browser delivered `ms-app://`, the allowlist file and whether
the drop-in survived an update, the Desktop Mode walkthrough steps, and the
diagnostics in the "Hardware run record" section.

### Hermetic verification results (2026-12-27)

These results come from hermetic tests and static checks, not physical Steam
Deck or SteamOS hardware. This table records the final hermetic run after the
rework, including the auth, dialog-error, result-file, cache-root, and sibling
`.stderr` containment tests.

| Check | Result | Evidence |
|---|---|---|
| `cargo test --manifest-path daemon/Cargo.toml --quiet` | Passed: 1151 passed, 21 ignored, 0 failed across 17 binaries | final hermetic test run |
| New-code line coverage | 75.99% (2048/2695 lines) | coverage report from the final hermetic test run |
| `bash -n install.sh` | Passed | static syntax check |
| `desktop-file-validate seuil-setup-bootstrap.desktop` | Passed | static validation |
| `cargo clippy --all-targets -- -D warnings` | Passed | clippy run |
| `cargo fmt --check` | Blocked by formatting diffs in five untouched test files and by pre-existing formatting diffs on pre-existing lines in `open_issues_acceptance_test.rs` (which was touched in this change to add module shims); no new-code formatting issue is claimed as cleared | formatter output |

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

**Review date:** 2026-12-23
**Scope:** Protocol, README, and setup/doctor documentation of the revision 1.2
capability-aware BLE advertisement strategy, runtime BlueZ carrier
confirmation, byte budgets, unified fallback triggers, and base-payload
fallback warning, plus the revision 1.3 accessible bluetoothd version-probing
fallback and `GetAll` optional-property presence rules.

| Item | Review result | Evidence |
|---|---|---|
| Protocol documentation | **COMPLETE** | `docs/PROTOCOL_SPEC.md` section 2.12 records the outgoing 22-byte base and 26-byte full MCF composition; the 31-byte legacy total and 24-byte legacy manufacturer payload with Flags AD present; the 33-byte extended packet (3-byte Flags AD, 4-byte manufacturer AD header, 26-byte payload) fitting within `MaxAdvLen` with exact 33 accepted and 32 unavailable; scan response Flags AD omission and 30-byte manufacturer AD entry within 31 bytes; the capability query requiring `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) with missing, empty, or wrong-type field failure for both carriers; optional `SupportedSecondaryChannels` missing or `UnknownProperty`/`InvalidArgs` as an empty list with a redacted log when `GetAll` lacks the key, with a successful read keeping its value even when `GetAll` omits the key, and failure with the error name for a present key, other error names, named `GetAll` failure, or separate property read failure; experimental carrier confirmation from running bluetoothd version at or above 5.83 (from the `org.bluez` bus-name PID), BlueZ experimental mode enabled (`-E` or `--experimental`), and BlueZ-reported adapter capabilities (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response, non-empty `SupportedSecondaryChannels` for extended advertising), with no server-side D-Bus property confirming client-side support and no probe of `org.bluez.LEAdvertisement1`; missing `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files as inconclusive evidence; carrier-scoped missing-input handling only after a successful capability query for carrier-specific optional evidence; the extended, scan response, and base-payload carrier order; unified fallback triggers (scan response unsupported, support unconfirmed, capability query fails, or registration rejected after carrier-order advancement); base fallback only when no confirmed carrier can carry the full 26-byte payload; the fallback warning; and `[INFERRED]` / `[NEEDS VALIDATION]` confidence notes. Revision 1.3 records the ordered accessible bluetoothd version probing from the `org.bluez` PID (`GetConnectionUnixProcessID` on `/org/freedesktop/DBus`), `/proc/<pid>/exe` readlink target then absolute `/proc/<pid>/cmdline` argv[0] then known paths then `PATH`, candidate skip rules, numeric major.minor comparison, redacted version-unavailable reason only after every candidate fails, and PID lookup failure skipping `/proc/<pid>` candidates while leaving experimental mode unconfirmed. |
| README documentation | **COMPLETE** | `README.md` advertisement notes and troubleshooting rows describe the required and optional capability query handling, `GetAll` presence resolution on `org.bluez.LEAdvertisingManager1` (successful value kept when `GetAll` omits the key; `UnknownProperty`/`InvalidArgs` absent with an empty list and redacted notice only when `GetAll` lacks the key; failure with the error name for a present key, other error names, named `GetAll` failure, or separate property read failure; no message-text parsing), runtime BlueZ carrier confirmation from version, experimental mode, and adapter capabilities, missing XML files as inconclusive, carrier-scoped missing-input handling, the ordered accessible bluetoothd version-probe fallback and PID lookup failure behavior, the legacy, extended, and scan response budgets, the carrier order, the unified fallback triggers, base fallback only when no confirmed carrier can carry the full 26-byte payload, the redacted `advertisement.capability`, `advertisement.optional_property`, `advertisement.version_probe`, `advertisement.carrier.selected`, `advertisement.fallback`, and `advertisement.registration` logs, the base-payload fallback warning, the `Ctx={lost}` condition, and that the 22-byte base payload remains valid without experimental mode. |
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

### Reporter follow-up field evidence (2026-12-23)

The 2026-12-23 follow-up report on Fedora 45 with BlueZ 5.88, QCA9377, Galaxy
S23 Ultra, and Galaxy Buds3 Pro, after PR #25 (`9ce34a3`), records the
observations below. They are reporter field observations from issue #23. No
hardware run captured a log or reporter confirmation in this repository, so
they do not verify the hardware checklist items or claim experimental-ON or
Auto Switch verification.

| Observation | Reporter evidence | Evidence status |
|---|---|---|
| Unprivileged bluetoothd version probe | Unprivileged `seuil` could not execute `/proc/<pid>/exe --version` (Permission denied), so `bluetoothd_version` was `None`; `/usr/libexec/bluetooth/bluetoothd --version` returned `5.88` | **REPORTED** (field observation, not independently reproduced) |
| Optional `SupportedSecondaryChannels` presence | The property appears in introspection but is absent from `GetAll`; its direct read returned `org.freedesktop.DBus.Error.InvalidArgs` with message text `No such property 'SupportedSecondaryChannels'` | **REPORTED** (field observation, not independently reproduced) |
| BlueZ experimental mode and advertisement result (OFF run) | Experimental mode was off; the advertiser selected `carrier=base_fallback reason=capability_query_failed` | **REPORTED** (field observation, not independently reproduced) |
| Experimental-ON and end-to-end Auto Switch | The reporter has not completed the experimental-ON or end-to-end Auto Switch run | **NOT REPORTED** (unverified) |

Under revision 1.3, an unprivileged `/proc/<pid>/exe` permission failure skips
that candidate and continues probing; the known path
`/usr/libexec/bluetooth/bluetoothd` (or a `PATH` candidate) is expected to
resolve version 5.88, and an `InvalidArgs` read of `SupportedSecondaryChannels`
with `GetAll` lacking the key is treated as an empty list with the redacted
`advertisement.optional_property` notice while keeping the capability query
successful. With experimental mode off, both experimental carriers remain
unconfirmed, so the 22-byte base payload fallback applies with the fallback
warning. These are expected behavior statements under revision 1.3; the
reporter's next run, experimental-ON behavior, end-to-end Auto Switch behavior,
and all hardware checks remain unverified.

### Issue #23 hardware and BlueZ experimental property checks

These checks remain **UNVERIFIED** and **`[NEEDS VALIDATION]`** until a physical
hardware run records full end-to-end evidence. The reporter field evidence
above, the documentation review, and the automated tests do not verify hardware
behavior and do not change any hardware status. No repository hardware run is
recorded.

| ID | Check | Expected result | Status |
|---|---|---|---|
| HW-23-01 | BlueZ 5.83 experimental `ScanResponseManufacturerData` and `SecondaryChannel` property availability and enforcement | Experimental carriers are confirmed only from running bluetoothd version at or above 5.83 probed through ordered accessible candidate executables (`/proc/<pid>/exe` readlink target, absolute `/proc/<pid>/cmdline` argv[0], known paths, `PATH` directories, skipping inaccessible, failing, timed-out, or unparseable candidates, first parseable numeric major.minor wins, unknown with redacted version-unavailable reason only after every candidate fails; PID lookup failure skips `/proc/<pid>` candidates and leaves experimental mode unconfirmed), BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response, non-empty `SupportedSecondaryChannels` for extended advertising); `GetAll` on `org.bluez.LEAdvertisingManager1` resolves optional-property absence, a successful read keeps its value even when `GetAll` omits the key, `UnknownProperty` or `InvalidArgs` is absent with an empty list and redacted notice only when `GetAll` lacks the key, and a present key, other error name, named `GetAll` failure, or separate property-read failure fails the query with the error name without parsing D-Bus message text; missing installed XML files stay inconclusive; unconfirmed or rejected carriers advance in carrier order and fall back to the 22-byte base payload without a retry loop | **UNVERIFIED** (`[NEEDS VALIDATION]`) |
| HW-23-02 | Physical advertisement registration and phone behavior across adapters with extended advertising, scan response, or neither capability | The full 26-byte payload is carried through the selected carrier when confirmed; otherwise the 22-byte base payload registers within legacy limits with the fallback warning, and the phone maps and switches the Buds as expected | **UNVERIFIED** (not run on hardware) |

Follow-up checks needed before either item can become **VERIFIED**:

- Run a full end-to-end check on physical hardware for each carrier profile
  (extended advertising, scan response, and base fallback) with Galaxy Buds and
  a Samsung phone, confirming the phone maps PSM owner to Buds and switches
  audio.
- Re-run on the Fedora 45 / BlueZ 5.88 / QCA9377 profile with BlueZ
  experimental mode off and on, and record the `advertisement.capability`,
  `advertisement.optional_property`, `advertisement.version_probe`,
  `advertisement.carrier.selected`, and `advertisement.fallback` log records
  plus `seuil doctor` output. Experimental-ON and end-to-end Auto Switch
  remain unverified until that run is recorded.
- Confirm unprivileged `seuil` version probing skips an inaccessible
  `/proc/<pid>/exe` candidate, resolves `5.88` from a known path or `PATH`
  candidate, and logs `advertisement.version_probe` only after every candidate
  fails, with a PID lookup failure leaving experimental mode unconfirmed.
- Confirm an `InvalidArgs` or `UnknownProperty` `SupportedSecondaryChannels`
  read with `GetAll` lacking the key logs the redacted
  `advertisement.optional_property` notice, keeps the capability query
  successful, and leaves scan response evaluated independently, while a present
  key or other named error fails the query.
- Confirm the running bluetoothd version and `-E`/`--experimental` state are
  read from the `org.bluez` bus-name PID, and that missing
  `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and
  `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files do
  not change carrier selection.
- Record a hardware run entry with the fields listed under "Hardware run
  record".
