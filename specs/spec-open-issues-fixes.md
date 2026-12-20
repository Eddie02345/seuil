# spec-open-issues-fixes

## Metadata

| Field | Value |
|---|---|
| **Feature** | Open issues fixes: PipeWire state mapping, setup safety, handoff coordinator authority, peer NS/AP metadata, and CoC readiness |
| **Parent feature** | spec-transport-lifecycle-hardening.md |
| **Sub-features** | None |
| **Requirement refs** | BR-006, BR-007, BR-008, UR-008, UR-009, UR-010, UR-011, UR-012, FR-026, FR-027, FR-028, FR-029, FR-030, FR-031, FR-032, FR-033, FR-034, FR-035, FR-036, FR-037, FR-038, FR-039, FR-040, FR-041, NFR-008, NFR-009, NFR-010 |
| **Feature type** | Architecture |
| **Status** | Draft |

Status values: Draft, Review, Approved, Implemented.

## Description

This spec is the handoff coordinator specification and the issue-set deliverable for open issues #10, #11, #12, #13, and #18 (FR-041, SC-107). Its core is a single coordinator that owns every transfer decision while watchers deliver observations, the advertiser renders the latest desired state, and transport tasks report results. Around that core the issue set fixes PipeWire `pactl` state parsing and stop flapping, makes setup non-blocking and systemd-quote safe, treats peer NS/AP as network metadata with the verified Galaxy A54 mapping, and verifies CoC readiness before the Samsung handshake. Delta requirement sources: `docs/requirements/FR-NFR-seuil-open-issues.md`; decisions: `docs/decisions/005-handoff-coordinator-authority.md` and `docs/decisions/006-galaxy-a54-peer-ns-ap-mapping.md`.

## Components

| Component | Responsibility | Owns data | Technology |
|---|---|---|---|
| Handoff coordinator | Sole authority over acquisition, release, and A2DP pull decisions; owns the pending exchange table | Pending exchange identity, dwell timestamp, acquisition-gate state | Rust, tokio |
| Media monitor state mapper | Parses `pactl` sink-input State and Corked fields with `LC_ALL=C`; applies `stop_hold_ms` to stop transitions | Per-stream state, stop-hold timer, start window | pactl subprocess, PipeWire |
| Setup unit writer | Writes the user unit ExecStart with the running executable path, systemd-quoted as one argument; spawns `xdg-open` detached | Unit text, detected executable path | systemd user units |
| Readiness gate | Verifies CoC socket connectivity and negotiated security before the Samsung handshake | Socket state, security state | bluer l2cap |
| Peer context parser | Treats peer NS as a network-status bitset and derives AP from the Wi-Fi BSSID; never feeds peer bytes into audio-state parsing | Peer NS, peer AP | Manufacturer-data parser |
| Instrumentation recorder | Emits profile-ownership and route-readiness records, bounded and credential-free | Ownership state, route readiness state | Log and diagnostics |

## Component boundaries

| Boundary | What crosses it | Protocol | Auth |
|---|---|---|---|
| Watchers to coordinator | Observations only; no transfer decisions | In-process messages | None |
| Coordinator to advertiser | Latest desired advertising state | In-process render command | None |
| Transport tasks to coordinator | Results of completed requests | In-process completion reports | None |
| Media monitor to coordinator | Media activity observation after state mapping and hold | In-process observation | None |
| Peer context parser to coordinator | Network metadata (peer NS bitset, AP byte) and explicit call-state observation | In-process parse result | None |
| Readiness gate to handshake | Go or no-go with the failed check named | In-process check result | None |

## Data flow

### Requirement: Single handoff coordinator authority

The handoff coordinator alone SHALL decide transfers: watchers SHALL deliver observations, the advertiser SHALL render the latest desired state, transport tasks SHALL report results, and none of them SHALL initiate or decide a transfer itself.

#### Scenario: Watcher observation routed to coordinator

- **GIVEN** a media or connection watcher observes a state change
- **WHEN** it reports the observation
- **THEN** the observation reaches the coordinator and the watcher does not initiate a transfer

#### Scenario: Advertiser renders desired state

- **GIVEN** the coordinator changes the desired advertising state
- **WHEN** the advertiser applies the latest state
- **THEN** the advertised state matches the coordinator's desired state

#### Scenario: Transport task reports result

- **GIVEN** a transport task completes a request or fails
- **WHEN** it reports the result
- **THEN** only the coordinator decides the next transfer step

#### Scenario: Competing inputs serialized

- **GIVEN** overlapping local playback and phone request inputs
- **WHEN** both arrive close together
- **THEN** the coordinator serializes the decisions and no watcher or transport task issues a competing transfer decision

### Requirement: Acquisition gating and bearer compatibility

The coordinator SHALL skip acquisition while Linux holds the Buds audio profile, SHALL allow acquisition on a residual generic BlueZ connection, and SHALL keep ownership direction consistent with the existing BR/EDR bearer model.

#### Scenario: Skip acquisition while Linux holds audio profile

- **GIVEN** Linux owns the Buds A2DP or HFP audio profile
- **WHEN** an acquisition trigger fires
- **THEN** the coordinator skips acquisition and records the skip reason

#### Scenario: Allow acquisition on residual generic connection

- **GIVEN** a residual generic BlueZ connection exists without Linux holding the Buds audio profile
- **WHEN** an acquisition trigger fires
- **THEN** the coordinator allows acquisition

#### Scenario: BR/EDR bearer ownership direction preserved

- **GIVEN** BR/EDR bearer ownership is tracked by the handoff path
- **WHEN** acquisition or release runs
- **THEN** ownership direction stays consistent with the existing BR/EDR bearer model
- **AND** the coordinator adds no second, competing record of bearer ownership (the merged PR #20 BR/EDR bearer direction feeds the ownership observation)

### Requirement: Pending exchange lifecycle

The coordinator SHALL trigger the A2DP pull only from the current pending exchange, exactly once, completing and clearing that exchange atomically on its successful reply before the pull dispatch, so no second reply for the same exchange can pull again; a stale, rejected, or post-reconnect exchange never pulls A2DP.

#### Scenario: Delayed reply for current exchange

- **GIVEN** a pending exchange is current and its reply is delayed
- **WHEN** the successful reply arrives
- **THEN** the exchange triggers the A2DP pull exactly once
- **AND** the successful reply atomically completes and clears the pending exchange before the pull dispatch

#### Scenario: Duplicate success reply after completion

- **GIVEN** a pending exchange completed and cleared after its successful reply triggered the A2DP pull
- **WHEN** a duplicate success reply for the same exchange arrives
- **THEN** no second A2DP pull occurs because the exchange is no longer current

#### Scenario: Rejected reply

- **GIVEN** a pending exchange receives a rejection
- **WHEN** the coordinator processes the rejection
- **THEN** no A2DP pull occurs and the pending exchange is cleared

#### Scenario: Reconnect invalidates old exchange

- **GIVEN** a pending exchange exists and the phone channel reconnects
- **WHEN** the old exchange's reply arrives after the reconnect
- **THEN** the old reply is ignored and only a current exchange can trigger an A2DP pull

#### Scenario: Overlapping local playback and phone request

- **GIVEN** local playback starts while a phone request is pending
- **WHEN** the events overlap
- **THEN** the coordinator keeps one current pending exchange, applies policy, and no duplicate A2DP pull occurs

### Requirement: Preserved handoff policies

The coordinator SHALL preserve the 10 s dwell, call handling, and verified pause plus profile teardown before a release reply to the phone.

#### Scenario: Dwell suppresses rapid transfer

- **GIVEN** a handoff request was sent less than 10 s ago
- **WHEN** a new trigger reaches the coordinator
- **THEN** the request is suppressed and logged as dwell-blocked

#### Scenario: Call handling preserved

- **GIVEN** an active HFP call
- **WHEN** local media triggers
- **THEN** media-reason handoff stays blocked and call-reason switching remains allowed

#### Scenario: Release reply after teardown

- **GIVEN** a release request with media playing and audio profiles up
- **WHEN** the coordinator answers the phone
- **THEN** pause success is verified and profile teardown completes or its failure is reported before the release reply

### Requirement: PipeWire state mapping and stop hold

The media monitor SHALL map `pactl` sink-input state with an absent `State:` line treated as running, an explicit State honored, `Corked: yes` treated as paused, and other explicit non-RUNNING states inactive; it SHALL hold stop transitions for a configurable `stop_hold_ms` defaulting to 800 ms while keeping the 200 ms start window.

#### Scenario: Absent State line defaults to running

- **GIVEN** a Debian 13 `pactl list sink-inputs` block with no `State:` line
- **WHEN** the media monitor parses the block
- **THEN** the stream state is treated as running

#### Scenario: Explicit State honored

- **GIVEN** a sink-input block with `State: SUSPENDED` or another explicit non-RUNNING state
- **WHEN** the monitor parses the block
- **THEN** the stream is inactive

#### Scenario: Corked is paused

- **GIVEN** a sink-input block with `Corked: yes`
- **WHEN** the monitor parses the block
- **THEN** the stream is paused and does not count as active media

#### Scenario: Bursty stop held for stop_hold_ms

- **GIVEN** active media and `stop_hold_ms` at its 800 ms default
- **WHEN** a stop sample arrives and activity resumes before the hold expires
- **THEN** no stop edge is emitted
- **AND** when activity stays stopped past the hold, one stop edge is emitted

#### Scenario: Start window unchanged

- **GIVEN** an idle media state
- **WHEN** a stream becomes RUNNING with peak above -60 dBFS across the 200 ms window
- **THEN** the start edge fires under the baseline 200 ms window

#### Scenario: stop_hold_ms configurable

- **GIVEN** `config.toml` sets a different `stop_hold_ms`
- **WHEN** a stop transition occurs
- **THEN** the configured hold is used

### Requirement: Locale-independent pactl invocation

Every `pactl` invocation SHALL force `LC_ALL=C` so state parsing does not depend on the user locale.

#### Scenario: Non-C user locale

- **GIVEN** the user environment has a non-C locale
- **WHEN** the media monitor invokes `pactl`
- **THEN** the subprocess runs with `LC_ALL=C` and parses the C-locale output

#### Scenario: Localized pactl output

- **GIVEN** a desktop environment whose locale would translate `pactl` field names
- **WHEN** the monitor parses the output
- **THEN** parsing succeeds because the output is C-locale

### Requirement: CoC readiness gate before the Samsung handshake

The daemon SHALL verify CoC socket connectivity and negotiated security before starting the Samsung handshake and SHALL NOT start the handshake when either check fails.

#### Scenario: Ready channel starts handshake

- **GIVEN** a CoC socket that is connected and has negotiated security
- **WHEN** the daemon is ready to begin the Samsung handshake
- **THEN** the handshake starts

#### Scenario: Socket not connected

- **GIVEN** a CoC socket that is not connected
- **WHEN** the readiness check runs
- **THEN** the daemon does not start the Samsung handshake and logs the connectivity failure

#### Scenario: Negotiated security missing

- **GIVEN** a CoC socket that is connected but has no negotiated security
- **WHEN** the readiness check runs
- **THEN** the daemon does not start the Samsung handshake and logs the security failure

### Requirement: Peer NS/AP network metadata mapping

The peer context parser SHALL treat peer NS as a network-status bitset whose bit 2 (`0x04`) indicates Wi-Fi association, SHALL derive the AP byte from the Wi-Fi BSSID for Continuity access-point comparison, and SHALL keep peer NS/AP out of audio-state parsing; the verified Galaxy A54 mapping SHALL be recorded in `docs/PROTOCOL_SPEC.md` and decision `006-galaxy-a54-peer-ns-ap-mapping.md`.

#### Scenario: Peer NS bit 2 reports Wi-Fi association

- **GIVEN** a peer device context advertisement from the verified Galaxy A54 peer
- **WHEN** the parser evaluates peer NS
- **THEN** bit 2 (`0x04`) indicates Wi-Fi association and NS is exposed as network metadata

#### Scenario: Peer AP derives from Wi-Fi BSSID

- **GIVEN** peer context carrying Wi-Fi BSSID information
- **WHEN** the parser derives the AP byte
- **THEN** the AP byte comes from the Wi-Fi BSSID and is used for Continuity access-point comparison

#### Scenario: Peer NS/AP not treated as audio state

- **GIVEN** a peer advertisement with peer NS and AP bytes
- **WHEN** audio state is evaluated
- **THEN** peer NS/AP do not change audio-state parsing or handoff audio state

#### Scenario: Earbud NS parsing unchanged

- **GIVEN** an earbud-format advertisement with NS 0x48, 0x08, or 0x00
- **WHEN** the parser runs
- **THEN** the earbud audio-state results stay Streaming, Idle, and Disconnected as before

#### Scenario: Verified mapping recorded

- **GIVEN** the protocol notes
- **WHEN** a contributor reads the peer NS/AP section
- **THEN** the verified A54 mapping records NS bit 2 as Wi-Fi association and AP derivation from the Wi-Fi BSSID

### Requirement: Explicit call-state observation

Call policy SHALL consume an explicit call-state observation rather than inferring call state from peer NS or audio-state bytes.

#### Scenario: Explicit active call state

- **GIVEN** the explicit call-state observation reports an active call
- **WHEN** local media triggers
- **THEN** media-reason handoff is blocked

#### Scenario: Explicit inactive call state

- **GIVEN** the explicit call-state observation reports no active call
- **WHEN** local media triggers
- **THEN** media-reason handoff may proceed under the other handoff policies

#### Scenario: Peer metadata does not drive call policy

- **GIVEN** peer NS or audio-state bytes change without an explicit call-state observation
- **WHEN** call policy evaluates
- **THEN** the call decision is unchanged from the explicit call-state observation

### Requirement: Profile ownership and route readiness instrumentation

The daemon SHALL emit instrumentation for Buds profile ownership and audio route readiness, observable in logs or diagnostics, bounded, human-readable, and free of credentials.

#### Scenario: Profile ownership change observed

- **GIVEN** Linux acquires or releases the Buds audio profile
- **WHEN** ownership changes
- **THEN** an observable record states the new owner and reason

#### Scenario: Route readiness change observed

- **GIVEN** the audio route transitions between ready and not ready
- **WHEN** the transition occurs
- **THEN** an observable record states the readiness state

#### Scenario: No credential exposure

- **GIVEN** instrumentation logs run
- **WHEN** the output is inspected
- **THEN** no account key, token, or certificate appears

### Requirement: Setup browser launch detached and unit path safe

Setup SHALL spawn `xdg-open` detached without waiting for its exit, SHALL write the running executable path into the user unit ExecStart supporting packaged `/usr/bin/seuil` and portable `~/.local/bin/seuil`, and SHALL render the path as one systemd-quoted argument with embedded quotes and backslashes escaped and each percent doubled.

#### Scenario: Slow or hung browser does not block setup

- **GIVEN** `xdg-open` spawns a browser that stays open or hangs
- **WHEN** setup launches the browser for sign-in
- **THEN** setup continues and prints its next instruction without waiting for the browser to exit

#### Scenario: Spawn failure surfaced

- **GIVEN** `xdg-open` cannot be spawned
- **WHEN** setup attempts the launch
- **THEN** setup reports the launch failure with the URL the user can open manually and continues

#### Scenario: Portable executable path

- **GIVEN** setup runs from `~/.local/bin/seuil`
- **WHEN** setup writes the user unit
- **THEN** ExecStart uses the `~/.local/bin/seuil` path and `~/.local/bin` remains the documented default install path

#### Scenario: Packaged executable path

- **GIVEN** setup runs from `/usr/bin/seuil` installed by a package
- **WHEN** setup writes the user unit
- **THEN** ExecStart uses `/usr/bin/seuil`

#### Scenario: Path with spaces quoted as one argument

- **GIVEN** the running executable path contains spaces
- **WHEN** setup writes ExecStart
- **THEN** the path is systemd-quoted as one argument and the unit starts that executable

#### Scenario: Quotes and backslashes escaped

- **GIVEN** the running executable path contains embedded double quotes or backslashes
- **WHEN** setup writes ExecStart
- **THEN** those characters are escaped per systemd unit quoting rules

#### Scenario: Percent doubled for specifier safety

- **GIVEN** the running executable path contains `%`
- **WHEN** setup writes ExecStart
- **THEN** each `%` is written as `%%` so systemd does not expand a specifier

### Requirement: Documentation deliverables and unverified hardware checklist

The README Troubleshooting section SHALL document Galaxy Buds4 Pro separate LE and Classic addresses and turning off audio for the PC on the phone; the verification documentation SHALL list physical both-direction transfer, call-priority, and latency checks as explicit unverified hardware checklist items and SHALL NOT report them passed before they run on hardware; and the coordinator specification with the numbered decision records SHALL exist as this file plus `docs/decisions/005-handoff-coordinator-authority.md` and `docs/decisions/006-galaxy-a54-peer-ns-ap-mapping.md`.

#### Scenario: Buds4 Pro dual addresses documented

- **GIVEN** the README Troubleshooting section
- **WHEN** a user with Galaxy Buds4 Pro reads it
- **THEN** it explains that the Buds expose separate LE and Classic addresses and how each is used

#### Scenario: Phone audio note documented

- **GIVEN** the README Troubleshooting section
- **WHEN** a user sees the phone keep taking audio
- **THEN** it explains turning off audio for the PC on the phone

#### Scenario: Checklist covers three physical checks

- **GIVEN** the verification documentation
- **WHEN** the reader inspects the hardware checklist
- **THEN** physical both-direction transfer, call-priority, and latency checks appear as explicit items marked unverified

#### Scenario: Hardware item not marked passed without hardware

- **GIVEN** no physical hardware run has occurred
- **WHEN** a status report is produced
- **THEN** those checklist items stay marked unverified and are not reported passed

#### Scenario: Doctor coc-psm active-channel behavior

- **GIVEN** the PSM is observed and the daemon reports its channel active
- **WHEN** the user runs `seuil doctor`
- **THEN** the coc-psm line reports pass with a note that the daemon channel is active
- **AND** doctor skips the second connect probe and exits 0 when no blocking check fails

#### Scenario: Missing artifact fails acceptance

- **GIVEN** the coordinator specification or a numbered decision record is absent or does not define both coordinator authority and the pending-exchange lifecycle
- **WHEN** the deliverables are checked
- **THEN** FR-041 fails acceptance naming the missing or incomplete artifact

## Topology

```mermaid
flowchart TD
  subgraph Observation sources
    MEDIA[Media monitor: pactl with LC_ALL=C, State mapping, stop_hold_ms 800]
    WATCH[Connection watchers]
    CALL[Explicit call-state observation]
  end
  MEDIA -->|media activity observation| COORD[Handoff coordinator: sole transfer authority]
  WATCH -->|connection observations| COORD
  CALL -->|call state| COORD
  COORD -->|latest desired advertising state| ADV[Advertiser renders desired state]
  COORD -->|acquisition decision| GATE{Linux holds Buds audio profile?}
  GATE -->|yes, skip and record reason| SKIP[Acquisition skipped]
  GATE -->|no, residual generic BlueZ allowed| READY{CoC socket connected and security negotiated?}
  READY -->|yes| HS[Samsung handshake starts]
  READY -->|no| NOHS[No handshake, log failure]
  COORD -->|only current pending exchange| PULL[A2DP pull once]
  OWN[Profile ownership and route readiness instrumentation] -.->|credential-free records| LOG[Observable logs and diagnostics]
```

## Pending exchange sequence

```mermaid
sequenceDiagram
  participant P as Phone
  participant C as Handoff coordinator
  participant T as Transport task
  participant A as A2DP pull
  P->>C: handoff request (pending exchange created)
  C->>T: exchange dispatched
  alt successful reply for current exchange
    T->>C: successful reply (delayed, exchange still current)
    C->>C: complete and clear the exchange (atomic, before pull dispatch)
    C->>A: pull A2DP exactly once
  else duplicate success reply
    T->>C: second success reply for the cleared exchange
    C-->>A: ignored, no second pull
  else rejected reply
    T->>C: rejection
    C-->>A: no pull; pending exchange cleared
  else reconnect before reply
    Note over C: reconnect invalidates the old exchange
    T->>C: stale reply after reconnect
    C-->>A: ignored; only a current exchange may pull
  end
```

## Cloud boundaries

Not applicable: the system runs on one Linux host.

## Failure modes

| Failure | Impact | Detection | Mitigation |
|---|---|---|---|
| `pactl` emits no `State:` line | Stream misread as stopped | State mapping tests | Absent State defaults to running |
| Bursty Bluetooth stop samples | Activity flapping | Stop-hold timer | 800 ms default hold on stop transitions only |
| Non-C locale `pactl` output | Field parse failure | Locale test | `LC_ALL=C` forced on every invocation |
| Delayed, rejected, or stale phone reply | Duplicate or wrong-direction A2DP pull | Pending exchange identity check | Only the current pending exchange pulls; stale replies ignored |
| Unconnected or unsecured CoC socket | Handshake on a dead channel | Readiness gate | Handshake blocked and the failing check logged |
| Watcher or transport task races the coordinator | Competing transfer decisions | Coordination tests | Components report; the coordinator alone decides |
| `xdg-open` hangs or cannot spawn | Setup stalls or loses the sign-in flow | Spawn result | Detached spawn; failure reported with the manual URL and setup continues |
| ExecStart path with spaces, quotes, backslashes, or `%` | Unit fails to start or expands a specifier | Quoting tests | One-argument quoting, escaped quotes and backslashes, `%%` |

## Non-functional requirements addressed

| NFR | Target | How this architecture achieves it |
|---|---|---|
| NFR-008 | Start transitions settle within 1 s; stop transitions within `stop_hold_ms` (800 ms default) plus one poll interval | 200 ms start window preserved; stop hold bounded and configurable |
| NFR-009 | BlueZ 5.83 or newer is the minimum runtime version | Baseline dependency tables state 5.83 minimum |
| NFR-010 | Instrumentation bounded, human-readable, credential-free | Instrumentation recorder with bounded records and redaction review |

## Design decisions

| Decision | Options considered | Chosen | Rationale |
|---|---|---|---|
| Transfer authority | Distributed decisions across watchers, advertiser, transports; single coordinator | Single coordinator owns transfer decisions | Concurrent phone and local events race otherwise; watchers and transports report, the coordinator decides (docs/decisions/005-handoff-coordinator-authority.md) |
| Peer NS/AP meaning | Audio-state reuse; network metadata | Network-status bitset with AP from Wi-Fi BSSID | Verified on Galaxy A54; earbud NS parsing unchanged (docs/decisions/006-galaxy-a54-peer-ns-ap-mapping.md) |
| Stop transitions | Immediate stop edge; hold window | `stop_hold_ms` default 800 ms on stops only | Suppresses bursty Bluetooth flapping without delaying starts |
| ExecStart path | Hardcoded `~/.local/bin`; running executable path | Running executable path, systemd-quoted | Supports packaged `/usr/bin/seuil` and portable installs with spaces and specifiers |
| Handshake start | Start on dial success; readiness gate | Verify connectivity and negotiated security first | A handshake on a dead or unsecured channel fails opaquely later |

## Sub-feature breakdown

| Sub-feature | Spec file | Description |
|---|---|---|
| Media activity filtering (stop hold, LC_ALL=C) | spec-media-activity-filtering.md | Baseline media spec carrying the state-mapping and hold deltas |
| Doctor diagnostics (coc-psm active channel) | spec-seuil-doctor.md | Baseline doctor spec carrying the active-channel delta |
| SteamOS install support (ExecStart, BlueZ 5.83) | spec-steamos-deck-support.md | Baseline install spec carrying the unit-path and dependency deltas |
| Transport lifecycle (readiness gate, roles) | spec-transport-lifecycle-hardening.md | Parent transport spec carrying the readiness and role deltas |

## Error handling

| Error condition | Handling strategy | Outcome |
|---|---|---|
| Readiness check fails | Block handshake, log which check failed | No opaque handshake failure later |
| Stale or rejected exchange | Clear or ignore the exchange | No A2DP pull from it |
| Acquisition trigger while Linux holds the profile | Skip and record the reason | Operator sees why acquisition did not run |
| `xdg-open` spawn failure | Report with manual URL, continue | Setup completes |
| Doctor with active daemon channel | Pass with active-channel note, skip second probe | No false blocking failure |

## Events emitted

| Event name | Payload | Consumer(s) | When emitted |
|---|---|---|---|
| profile.ownership | New owner and reason | Logs, diagnostics | Linux acquires or releases the Buds audio profile |
| route.readiness | Readiness state | Logs, diagnostics | The audio route transitions between ready and not ready |
| handoff.exchange | Exchange identity and state (pending, completed, rejected, invalidated) | Coordinator state | Pending exchange lifecycle transitions |

## Events consumed

| Event name | Producer | Payload used | Handling |
|---|---|---|---|
| media.active / media.idle | Media monitor | Activity observation after state mapping and hold | Coordinator input, never a direct transfer trigger |
| channel.closed | CoC channel manager | Peer address, reason | Invalidates the current pending exchange |
| advertisement.parsed | Scan supervisor | Peer NS, peer AP, call-state observation | Parsed as network metadata and call policy input |

## Traceability

| Requirement | Spec section | Verified by |
|---|---|---|
| FR-026 | Requirement: PipeWire state mapping and stop hold | State-mapping and stop-hold tests |
| FR-027 | Requirement: Setup browser launch detached and unit path safe | Setup spawn test |
| FR-028 | Requirement: Documentation deliverables and unverified hardware checklist | README review |
| FR-029 | Requirement: Documentation deliverables and unverified hardware checklist | Doctor active-channel test (also in spec-seuil-doctor.md) |
| FR-030 | Requirement: Setup browser launch detached and unit path safe | ExecStart quoting tests |
| FR-031 | Requirement: Single handoff coordinator authority | Coordinator authority tests |
| FR-032 | Requirement: Acquisition gating and bearer compatibility | Acquisition-gate tests |
| FR-033 | Requirement: Pending exchange lifecycle | Exchange lifecycle tests |
| FR-034 | Requirement: Preserved handoff policies | Dwell, call, and release-ordering tests |
| FR-035 | Requirement: Peer NS/AP network metadata mapping | Parser tests plus protocol-notes review |
| FR-036 | Requirement: Explicit call-state observation | Call-policy tests |
| FR-037 | Requirement: CoC readiness gate before the Samsung handshake | Readiness-gate tests |
| FR-038 | Requirement: Locale-independent pactl invocation | Locale test |
| FR-039 | Requirement: Profile ownership and route readiness instrumentation | Log observation tests |
| FR-040 | Requirement: Documentation deliverables and unverified hardware checklist | Checklist review |
| FR-041 | Requirement: Documentation deliverables and unverified hardware checklist | Artifact review of this file plus the decision records |
| NFR-008 | Non-functional requirements addressed | Latency test covering start, stop hold, and poll interval |
| NFR-009 | Non-functional requirements addressed | Dependency table review (BlueZ 5.83) |
| NFR-010 | Non-functional requirements addressed | Log review plus credential-output test |
| BR-006, UR-010 | Coordinator requirements FR-031 to FR-034, FR-037, FR-039, FR-041 | SC-103, SC-105, SC-107 acceptance review |
| BR-007, UR-008, UR-009, UR-011 | FR-026, FR-027, FR-029, FR-030, FR-038 | SC-101, SC-102 acceptance review |
| BR-008, UR-012 | FR-028, FR-035, FR-036, FR-040 | SC-104, SC-106 acceptance review |
