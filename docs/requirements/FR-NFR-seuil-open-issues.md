# Seuil Open Issues Delta: Functional and Non-Functional Requirements

**Version:** 1.1
**Date:** 2026-12-21
**Author:** [Author]
**Status:** DRAFT

---

### 1. Introduction

**Purpose:** This delta specifies the behaviors and quality attributes for open issues #10, #11, #12, #13, and #18 with acceptance criteria, and records baseline amendments where those issues contradict or extend baseline requirements.

**Relationship to URD:** This document derives from `URD-seuil-open-issues.md`. Every functional requirement traces to at least one user requirement.

**Relationship to baseline:** Baseline IDs keep their meaning. Delta IDs start at FR-026 and NFR-008. Amended baseline requirements are listed in section 5.

**Binding language:** `SHALL`/`MUST` = mandatory, `SHOULD` = recommended, `MAY` = optional (RFC 2119).

**Evidence base:** open issues #10, #11, #12, #13, and #18; settled answers recorded in `DECISIONS.md`; baseline requirement and spec documents. Peer NS/AP network-metadata semantics supersede the earlier NS audio-state decision (`DECISIONS.md:12`) for peer context only; earbud-format NS audio-state parsing is unchanged.

### 2. Functional requirements

| ID | Requirement | Traces to | Priority | Acceptance criteria |
|----|-------------|-----------|----------|---------------------|
| FR-026 | The media monitor SHALL parse `pactl` sink-input state so an absent `State:` line defaults to running, a present explicit State is honored, `Corked: yes` is paused, and other explicit non-RUNNING states are inactive; it SHALL add a configurable `stop_hold_ms` defaulting to 800 ms applied only to stop transitions while keeping the 200 ms start window. | UR-008 | Must | See 2.1 |
| FR-027 | Setup SHALL spawn `xdg-open` detached and SHALL NOT wait for its exit before continuing. | UR-011 | Must | See 2.2 |
| FR-028 | The README Troubleshooting section SHALL document Galaxy Buds4 Pro separate LE and Classic addresses and turning off audio for the PC on the phone. | UR-011 | Must | See 2.3 |
| FR-029 | Doctor SHALL report the coc-psm check as pass with an active-channel note when the PSM is observed and the daemon channel is active, SHALL skip the second connect probe in that case, and SHALL fail only when no active channel exists and the connect probe fails. | UR-011 | Must | See 2.4 |
| FR-030 | Setup SHALL write the running executable path into the user unit ExecStart, supporting packaged `/usr/bin/seuil` and portable `~/.local/bin/seuil`, and SHALL render the path as one systemd-quoted argument with embedded quotes and backslashes escaped and percent doubled. | UR-009 | Must | See 2.5 |
| FR-031 | The daemon SHALL give one handoff coordinator authority over transfer decisions: watchers SHALL deliver observations, the advertiser SHALL render the latest desired state, transport tasks SHALL report results, and the coordinator alone SHALL decide transfers. | UR-010 | Must | See 2.6 |
| FR-032 | The handoff coordinator SHALL skip acquisition while Linux holds the Buds audio profile and SHALL allow acquisition on a residual generic BlueZ connection, remaining compatible with the BR/EDR bearer ownership direction. | UR-010 | Must | See 2.7 |
| FR-033 | Only the current pending handoff exchange SHALL trigger an A2DP pull; delayed replies, rejection, reconnect, and overlapping local playback and phone requests SHALL be handled without a stale or rejected exchange pulling A2DP. | UR-010 | Must | See 2.8 |
| FR-034 | The handoff coordinator SHALL preserve 10 s dwell, call handling, and verified pause plus profile teardown before a release reply to the phone. | UR-010 | Must | See 2.9 |
| FR-035 | Peer device context SHALL treat NS as a network-status bitset whose bit 2 indicates Wi-Fi association and SHALL derive AP from the Wi-Fi BSSID for Continuity access-point comparison; peer NS/AP SHALL remain network metadata, earbud-format NS audio-state parsing SHALL stay unchanged, and protocol notes SHALL record the verified A54 mapping. | UR-012 | Must | See 2.10 |
| FR-036 | Call policy SHALL consume an explicit call-state observation rather than inferring call state from peer NS or audio-state bytes. | UR-012 | Must | See 2.11 |
| FR-037 | The daemon SHALL verify CoC socket connectivity and negotiated security before starting the Samsung handshake and SHALL not start the handshake when either check fails. | UR-010 | Must | See 2.12 |
| FR-038 | Every `pactl` invocation SHALL force `LC_ALL=C` so parsing does not depend on the user locale. | UR-008 | Must | See 2.13 |
| FR-039 | The daemon SHALL emit instrumentation for Buds profile ownership and audio route readiness, observable in logs or diagnostics without exposing credentials. | UR-012 | Must | See 2.14 |
| FR-040 | Documentation SHALL list physical both-direction transfer, call-priority, and latency checks as explicit unverified hardware checklist items and SHALL NOT report them passed before they run on hardware. | UR-012 | Must | See 2.15 |
| FR-041 | The issue-set deliverables SHALL include a new handoff coordinator specification and a numbered decision record under `docs/decisions/` that define coordinator authority and the pending-exchange lifecycle. | UR-010 | Must | See 2.16 |

#### 2.1 FR-026: PipeWire state parsing and stop hold

**Statement:** The media monitor SHALL parse `pactl` sink-input state so an absent `State:` line defaults to running, a present explicit State is honored, `Corked: yes` is paused, and other explicit non-RUNNING states are inactive; it SHALL add a configurable `stop_hold_ms` defaulting to 800 ms applied only to stop transitions while keeping the 200 ms start window.

**Traces to:** UR-008
**Priority:** Must

##### Scenario: Absent State line defaults to running

- **GIVEN** a Debian 13 `pactl list sink-inputs` block with no `State:` line
- **WHEN** the media monitor parses the block
- **THEN** the stream state is treated as running

##### Scenario: Explicit State honored

- **GIVEN** a sink-input block with `State: SUSPENDED` or another explicit non-RUNNING state
- **WHEN** the monitor parses the block
- **THEN** the stream is inactive

##### Scenario: Corked is paused

- **GIVEN** a sink-input block with `Corked: yes`
- **WHEN** the monitor parses the block
- **THEN** the stream is paused and does not count as active media

##### Scenario: Bursty stop held for stop_hold_ms

- **GIVEN** active media and `stop_hold_ms` at its 800 ms default
- **WHEN** a stop sample arrives and activity resumes before the hold expires
- **THEN** no stop edge is emitted
- **AND** when activity stays stopped past the hold, one stop edge is emitted

##### Scenario: Start window unchanged

- **GIVEN** an idle media state
- **WHEN** a stream becomes RUNNING with peak above -60 dBFS across the 200 ms window
- **THEN** the start edge fires under the baseline 200 ms window

##### Scenario: stop_hold_ms configurable

- **GIVEN** `config.toml` sets a different `stop_hold_ms`
- **WHEN** a stop transition occurs
- **THEN** the configured hold is used

#### 2.2 FR-027: Setup browser launch

**Statement:** Setup SHALL spawn `xdg-open` detached and SHALL NOT wait for its exit before continuing.

**Traces to:** UR-011
**Priority:** Must

##### Scenario: Slow or hung browser does not block setup

- **GIVEN** `xdg-open` spawns a browser that stays open or hangs
- **WHEN** setup launches the browser for sign-in
- **THEN** setup continues and prints its next instruction without waiting for the browser to exit

##### Scenario: Spawn failure surfaced

- **GIVEN** `xdg-open` cannot be spawned
- **WHEN** setup attempts the launch
- **THEN** setup reports the launch failure with the URL the user can open manually and continues

#### 2.3 FR-028: README troubleshooting notes

**Statement:** The README Troubleshooting section SHALL document Galaxy Buds4 Pro separate LE and Classic addresses and turning off audio for the PC on the phone.

**Traces to:** UR-011
**Priority:** Must

##### Scenario: Buds4 Pro dual addresses documented

- **GIVEN** the README Troubleshooting section
- **WHEN** a user with Galaxy Buds4 Pro reads it
- **THEN** it explains that the Buds expose separate LE and Classic addresses and how each is used

##### Scenario: Phone audio note documented

- **GIVEN** the README Troubleshooting section
- **WHEN** a user sees the phone keep taking audio
- **THEN** it explains turning off audio for the PC on the phone

#### 2.4 FR-029: Doctor coc-psm active-channel behavior

**Statement:** Doctor SHALL report the coc-psm check as pass with an active-channel note when the PSM is observed and the daemon channel is active, SHALL skip the second connect probe in that case, and SHALL fail only when no active channel exists and the connect probe fails.

**Traces to:** UR-011
**Priority:** Must

##### Scenario: Observed PSM with active daemon channel

- **GIVEN** the PSM is observed and the daemon reports its channel active
- **WHEN** the user runs `seuil doctor`
- **THEN** the coc-psm line reports pass with a note that the daemon channel is active
- **AND** doctor does not open a second connect probe
- **AND** the exit code is 0 when no blocking check fails

##### Scenario: No active channel and connect succeeds

- **GIVEN** no daemon channel is active and the PSM connect probe succeeds
- **WHEN** the user runs `seuil doctor`
- **THEN** the coc-psm line reports pass

##### Scenario: No active channel and connect fails

- **GIVEN** no daemon channel is active and the observed PSM connect probe fails
- **WHEN** the user runs `seuil doctor`
- **THEN** the coc-psm line reports a blocking failure naming the connect failure
- **AND** the exit code is 1

#### 2.5 FR-030: ExecStart running executable path and systemd quoting

**Statement:** Setup SHALL write the running executable path into the user unit ExecStart, supporting packaged `/usr/bin/seuil` and portable `~/.local/bin/seuil`, and SHALL render the path as one systemd-quoted argument with embedded quotes and backslashes escaped and percent doubled.

**Traces to:** UR-009
**Priority:** Must

##### Scenario: Portable executable path

- **GIVEN** setup runs from `~/.local/bin/seuil`
- **WHEN** setup writes the user unit
- **THEN** ExecStart uses the `~/.local/bin/seuil` path
- **AND** `~/.local/bin` remains the documented default install path

##### Scenario: Packaged executable path

- **GIVEN** setup runs from `/usr/bin/seuil` installed by a package
- **WHEN** setup writes the user unit
- **THEN** ExecStart uses `/usr/bin/seuil`

##### Scenario: Path with spaces

- **GIVEN** the running executable path contains spaces
- **WHEN** setup writes ExecStart
- **THEN** the path is systemd-quoted as one argument and the unit starts that executable

##### Scenario: Quotes and backslashes escaped

- **GIVEN** the running executable path contains embedded double quotes or backslashes
- **WHEN** setup writes ExecStart
- **THEN** those characters are escaped per systemd unit quoting rules

##### Scenario: Percent doubled for specifier safety

- **GIVEN** the running executable path contains `%`
- **WHEN** setup writes ExecStart
- **THEN** each `%` is written as `%%` so systemd does not expand a specifier

#### 2.6 FR-031: Single handoff coordinator authority

**Statement:** The daemon SHALL give one handoff coordinator authority over transfer decisions: watchers SHALL deliver observations, the advertiser SHALL render the latest desired state, transport tasks SHALL report results, and the coordinator alone SHALL decide transfers.

**Traces to:** UR-010
**Priority:** Must

##### Scenario: Watcher observation routed to coordinator

- **GIVEN** a media or connection watcher observes a state change
- **WHEN** it reports the observation
- **THEN** the observation goes to the coordinator and the watcher does not initiate a transfer itself

##### Scenario: Advertiser renders desired state

- **GIVEN** the coordinator changes the desired advertising state
- **WHEN** the advertiser applies the latest state
- **THEN** the advertised state matches the coordinator's desired state

##### Scenario: Transport task reports result

- **GIVEN** a transport task completes a request or fails
- **WHEN** it reports the result
- **THEN** only the coordinator decides the next transfer step

##### Scenario: Competing inputs do not race

- **GIVEN** overlapping local playback and phone request inputs
- **WHEN** both arrive close together
- **THEN** the coordinator serializes the decisions and no watcher or transport task issues a competing transfer decision

#### 2.7 FR-032: Acquisition gating and bearer compatibility

**Statement:** The handoff coordinator SHALL skip acquisition while Linux holds the Buds audio profile and SHALL allow acquisition on a residual generic BlueZ connection, remaining compatible with the BR/EDR bearer ownership direction.

**Traces to:** UR-010
**Priority:** Must

##### Scenario: Skip acquisition while Linux holds audio profile

- **GIVEN** Linux owns the Buds A2DP or HFP audio profile
- **WHEN** an acquisition trigger fires
- **THEN** the coordinator skips acquisition and records the skip reason

##### Scenario: Allow acquisition on residual generic connection

- **GIVEN** a residual generic BlueZ connection exists without Linux holding the Buds audio profile
- **WHEN** an acquisition trigger fires
- **THEN** the coordinator allows acquisition

##### Scenario: BR/EDR bearer ownership direction preserved

- **GIVEN** BR/EDR bearer ownership is tracked by the handoff path
- **WHEN** acquisition or release runs
- **THEN** ownership direction remains consistent with the existing BR/EDR bearer model

#### 2.8 FR-033: Pending exchange lifecycle

**Statement:** Only the current pending handoff exchange SHALL trigger an A2DP pull; delayed replies, rejection, reconnect, and overlapping local playback and phone requests SHALL be handled without a stale or rejected exchange pulling A2DP.

**Traces to:** UR-010
**Priority:** Must

##### Scenario: Delayed reply for current exchange

- **GIVEN** a pending exchange is current and its reply is delayed
- **WHEN** the successful reply arrives
- **THEN** the exchange triggers the A2DP pull once

##### Scenario: Rejected reply

- **GIVEN** a pending exchange receives a rejection
- **WHEN** the coordinator processes the rejection
- **THEN** no A2DP pull occurs and the pending exchange is cleared

##### Scenario: Reconnect invalidates old exchange

- **GIVEN** a pending exchange exists and the phone channel reconnects
- **WHEN** the old exchange's reply arrives after reconnect
- **THEN** the old reply is ignored and only a current exchange can trigger an A2DP pull

##### Scenario: Overlapping local playback and phone request

- **GIVEN** local playback starts while a phone request is pending
- **WHEN** the events overlap
- **THEN** the coordinator keeps one current pending exchange, applies policy, and no duplicate A2DP pull occurs

#### 2.9 FR-034: Preserved handoff policies

**Statement:** The handoff coordinator SHALL preserve 10 s dwell, call handling, and verified pause plus profile teardown before a release reply to the phone.

**Traces to:** UR-010
**Priority:** Must

##### Scenario: Dwell suppresses rapid transfer

- **GIVEN** a handoff request was sent less than 10 s ago
- **WHEN** a new trigger reaches the coordinator
- **THEN** the request is suppressed and logged as dwell-blocked

##### Scenario: Call handling preserved

- **GIVEN** an active HFP call
- **WHEN** local media triggers
- **THEN** media-reason handoff stays blocked and call-reason switching remains allowed

##### Scenario: Release reply after teardown

- **GIVEN** a release request with media playing and audio profiles up
- **WHEN** the coordinator answers the phone
- **THEN** pause success is verified and profile teardown completes or its failure is reported before the release reply

#### 2.10 FR-035: Peer NS/AP network metadata mapping

**Statement:** Peer device context SHALL treat NS as a network-status bitset whose bit 2 indicates Wi-Fi association and SHALL derive AP from the Wi-Fi BSSID for Continuity access-point comparison; peer NS/AP SHALL remain network metadata, earbud-format NS audio-state parsing SHALL stay unchanged, and protocol notes SHALL record the verified A54 mapping.

**Traces to:** UR-012
**Priority:** Must

##### Scenario: Peer NS bit 2 reports Wi-Fi association

- **GIVEN** a peer device context advertisement from the verified Galaxy A54 peer
- **WHEN** the parser evaluates peer NS
- **THEN** bit 2 (`0x04`) indicates Wi-Fi association and NS is exposed as network metadata

##### Scenario: Peer AP derives from Wi-Fi BSSID

- **GIVEN** peer context carrying Wi-Fi BSSID information
- **WHEN** the parser derives the AP byte
- **THEN** the AP byte comes from the Wi-Fi BSSID and is used for Continuity access-point comparison

##### Scenario: Peer NS/AP not treated as audio state

- **GIVEN** a peer advertisement with peer NS and AP bytes
- **WHEN** audio state is evaluated
- **THEN** peer NS/AP do not change audio-state parsing or handoff audio state

##### Scenario: Earbud NS parsing unchanged

- **GIVEN** an earbud-format advertisement with NS 0x48, 0x08, or 0x00
- **WHEN** the parser runs
- **THEN** the earbud audio-state results stay Streaming, Idle, and Disconnected as before

##### Scenario: Verified mapping recorded

- **GIVEN** the protocol notes
- **WHEN** a contributor reads the peer NS/AP section
- **THEN** the verified A54 mapping records NS bit 2 as Wi-Fi association and AP derivation from the Wi-Fi BSSID

#### 2.11 FR-036: Explicit call-state observation

**Statement:** Call policy SHALL consume an explicit call-state observation rather than inferring call state from peer NS or audio-state bytes.

**Traces to:** UR-012
**Priority:** Must

##### Scenario: Explicit active call state

- **GIVEN** the explicit call-state observation reports an active call
- **WHEN** local media triggers
- **THEN** media-reason handoff is blocked

##### Scenario: Explicit inactive call state

- **GIVEN** the explicit call-state observation reports no active call
- **WHEN** local media triggers
- **THEN** media-reason handoff may proceed under the other handoff policies

##### Scenario: Peer metadata does not drive call policy

- **GIVEN** peer NS or audio-state bytes change without an explicit call-state observation
- **WHEN** call policy evaluates
- **THEN** the call decision is unchanged from the explicit call-state observation

#### 2.12 FR-037: CoC readiness before Samsung handshake

**Statement:** The daemon SHALL verify CoC socket connectivity and negotiated security before starting the Samsung handshake and SHALL not start the handshake when either check fails.

**Traces to:** UR-010
**Priority:** Must

##### Scenario: Ready channel starts handshake

- **GIVEN** a CoC socket that is connected and has negotiated security
- **WHEN** the daemon is ready to begin the Samsung handshake
- **THEN** the handshake starts

##### Scenario: Socket not connected

- **GIVEN** a CoC socket that is not connected
- **WHEN** the readiness check runs
- **THEN** the daemon does not start the Samsung handshake and logs the connectivity failure

##### Scenario: Negotiated security missing

- **GIVEN** a CoC socket that is connected but has no negotiated security
- **WHEN** the readiness check runs
- **THEN** the daemon does not start the Samsung handshake and logs the security failure

#### 2.13 FR-038: Locale-independent pactl

**Statement:** Every `pactl` invocation SHALL force `LC_ALL=C` so parsing does not depend on the user locale.

**Traces to:** UR-008
**Priority:** Must

##### Scenario: Non-C user locale

- **GIVEN** the user environment has a non-C locale
- **WHEN** the media monitor invokes `pactl`
- **THEN** the subprocess runs with `LC_ALL=C` and parses the C-locale output

#### 2.14 FR-039: Profile ownership and route readiness instrumentation

**Statement:** The daemon SHALL emit instrumentation for Buds profile ownership and audio route readiness, observable in logs or diagnostics without exposing credentials.

**Traces to:** UR-012
**Priority:** Must

##### Scenario: Profile ownership change observed

- **GIVEN** Linux acquires or releases the Buds audio profile
- **WHEN** ownership changes
- **THEN** an observable record states the new owner and reason

##### Scenario: Route readiness change observed

- **GIVEN** the audio route transitions between ready and not ready
- **WHEN** the transition occurs
- **THEN** an observable record states the readiness state

##### Scenario: No credential exposure

- **GIVEN** instrumentation logs run
- **WHEN** the output is inspected
- **THEN** no account key, token, or certificate appears

#### 2.15 FR-040: Unverified hardware checklist

**Statement:** Documentation SHALL list physical both-direction transfer, call-priority, and latency checks as explicit unverified hardware checklist items and SHALL NOT report them passed before they run on hardware.

**Traces to:** UR-012
**Priority:** Must

##### Scenario: Checklist covers three physical checks

- **GIVEN** the verification documentation
- **WHEN** the reader inspects the hardware checklist
- **THEN** physical both-direction transfer, call-priority, and latency checks appear as explicit items marked unverified

##### Scenario: Hardware item not marked passed without hardware

- **GIVEN** no physical hardware run has occurred
- **WHEN** a status report is produced
- **THEN** those checklist items stay marked unverified and are not reported passed

#### 2.16 FR-041: Coordinator specification and decision record deliverables

**Statement:** The issue-set deliverables SHALL include a new handoff coordinator specification and a numbered decision record under `docs/decisions/` that define coordinator authority and the pending-exchange lifecycle.

**Traces to:** UR-010
**Priority:** Must

##### Scenario: Coordinator specification defines both contracts

- **GIVEN** the issue-set changes land
- **WHEN** a contributor opens the new handoff coordinator specification
- **THEN** it defines that one coordinator owns transfer decisions and that only the current pending exchange can trigger an A2DP pull
- **AND** it describes the pending-exchange lifecycle for delayed replies, rejection, and reconnect

##### Scenario: Decision record defines both contracts

- **GIVEN** the issue-set changes land
- **WHEN** a contributor opens the numbered decision record under `docs/decisions/`
- **THEN** it records the coordinator authority and pending-exchange lifecycle choices with their rationale

##### Scenario: Missing artifact fails acceptance

- **GIVEN** the new handoff coordinator specification or the numbered decision record is absent or does not define both coordinator authority and the pending-exchange lifecycle
- **WHEN** the deliverables are checked
- **THEN** FR-041 fails acceptance naming the missing or incomplete artifact

### 3. Non-functional requirements

#### 3.1 Performance

| ID | Requirement | Traces to | Metric |
|----|-------------|-----------|--------|
| NFR-008 | Baseline NFR-001 SHALL apply to start transitions: the media monitor SHALL settle an idle-to-active change within 1 s of the underlying stream change at default settings; stop transitions SHALL settle no later than `stop_hold_ms` (default 800 ms) plus one poll interval after the underlying stop at default settings. | FR-026, baseline FR-016 | Latency test covering start, stop hold, and poll interval |

#### 3.2 Compatibility

| ID | Requirement | Traces to | Metric |
|----|-------------|-----------|--------|
| NFR-009 | The daemon SHALL support BlueZ 5.83 or newer as its minimum runtime version. | UR-012 | Runtime compatibility note and dependency tables state 5.83 minimum |

#### 3.3 Observability

| ID | Requirement | Traces to | Metric |
|----|-------------|-----------|--------|
| NFR-010 | Profile ownership and route readiness instrumentation SHALL be bounded, human-readable, and credential-free. | FR-039 | Log/diagnostic review plus credential-output test |

### 4. Scope

#### In scope (system behaviors)

- PipeWire state parsing, `LC_ALL=C`, stop hold, and start-window preservation.
- Setup detached browser launch, README troubleshooting notes, and doctor active-channel coc-psm behavior.
- Running-executable ExecStart path and systemd quoting.
- Handoff coordinator authority, acquisition gating, pending exchange lifecycle, and preserved handoff policies.
- Peer NS/AP network metadata mapping, explicit call-state observation, protocol notes recording.
- CoC readiness checks, profile/route instrumentation, and unverified hardware checklist.

#### Out of scope (system exclusions)

| Excluded item | Reason | Deferred to |
|---------------|--------|-------------|
| Executing physical transfer, call-priority, and latency checks | Hardware-only checks remain explicit unverified checklist items | Hardware verification run |
| Phone-side protocol behavior | Samsung's protocol is fixed | Never |
| Full protocol-spec overhaul | Settled scope records only the verified A54 NS/AP mapping and affected notes | Separate documentation pass |

### 5. Baseline requirement amendments

These baseline requirements are contradicted or extended by the delta and are amended in the baseline documents:

| Baseline ID | Amendment |
|-------------|-----------|
| BRD constraint on install layout | `~/.local/bin` stays the documented portable default; setup uses the running executable path in unit ExecStart, supporting packaged paths such as `/usr/bin/seuil`. |
| UR-001 | Adds packaged-path support while retaining `~/.local/bin` as the documented default. |
| FR-001 and its PSM connect scenario | Doctor coc-psm passes with an active-channel note when PSM is observed and the daemon channel is active; the connect failure scenario applies only when no active channel exists. |
| FR-016 | Adds `pactl` State parsing rules (`State:` absent running, explicit honored, `Corked: yes` paused, explicit non-RUNNING inactive) and configurable `stop_hold_ms` default 800 ms for stop transitions only. |
| NFR-001 | Scoped to start transitions; stop transitions measured including `stop_hold_ms` and poll interval. |
| NFR-006 | Adds packaged-path support through the running executable while keeping `~/.local/bin` as the documented default. |

### 6. Traceability matrix

| BR | UR | FR | NFR | Status |
|----|----|----|-----|--------|
| BR-006 | UR-010, UR-012 | FR-031, FR-032, FR-033, FR-034, FR-037, FR-039, FR-040, FR-041 | NFR-008, NFR-010 | Draft |
| BR-007 | UR-008, UR-009, UR-011 | FR-026, FR-027, FR-029, FR-030, FR-038 | NFR-008 | Draft |
| BR-008 | UR-011, UR-012 | FR-027, FR-028, FR-029, FR-035, FR-036, FR-040 | NFR-009 | Draft |

Orphans: none. Dead ends: none.

BR-008 correction note: this note explains only the addition of FR-027 and FR-029 to the BR-008 row because both trace to UR-011, which reaches both BR-007 and BR-008. Other pre-existing row placements remain unchanged, including FR-040 appearing under both BR-006 and BR-008 through UR-012. `requirements-seuil-open-issues.json` retains direct trace entries and does not list BR-008 for FR-027 or FR-029.

### 7. Glossary

| Term | Definition |
|------|-----------|
| stop hold | `stop_hold_ms`, default 800 ms, applied only to stop transitions |
| handoff coordinator | Single authority for transfer decisions and pending exchange state |
| pending exchange | Current phone handoff exchange whose result may trigger an A2DP pull |
| residual generic BlueZ connection | Generic BlueZ connection that is not Linux audio profile ownership |
| peer NS | Network-status bitset; bit 2 indicates Wi-Fi association |
| peer AP | Access-point byte derived from the Wi-Fi BSSID |
| call-state observation | Explicit observed call state consumed by call policy |

### 8. Revision history

| Version | Date | Author | Changes |
|---------|------|--------|---------|
| 1.1 | 2026-12-21 | [Author] | Corrected BR-008 traceability row to include FR-027 and FR-029 under UR-011 and documented the BR-008 correction relative to the JSON trace entries |
| 1.0 | 2026-12-18 | [Author] | Initial delta functional and non-functional requirements for open issues #10, #11, #12, #13, and #18 |
