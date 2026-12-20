# Task Plan: open issues fixes (coordinator authority, PipeWire parsing, setup safety, peer NS/AP, CoC readiness)

**Target Language:** Rust
**Target Framework:** tokio + bluer + zbus (async Linux daemon)
**Generated:** 2026-12-18 14:52

---

## Specification Summary

- **Spec ID:** `specs/spec-open-issues-fixes.md` (spec-open-issues-fixes; parent: spec-transport-lifecycle-hardening)
- **Linked Requirements:** FR-026 to FR-041, NFR-008 to NFR-010, BR-006 to BR-008, UR-008 to UR-012
- **Delta sources:** `docs/requirements/FR-NFR-seuil-open-issues.md`, `URD-seuil-open-issues.md`, `BRD-seuil-open-issues.md`, `requirements-seuil-open-issues.json`
- **Decision records:** `docs/decisions/005-handoff-coordinator-authority.md`, `docs/decisions/006-galaxy-a54-peer-ns-ap-mapping.md`; settled answers in `DECISIONS.md`
- **Issue set:** #10 (PipeWire parsing, setup browser, README, doctor), #11 (ExecStart path), #12 (handoff coordinator), #13 (peer NS/AP), #18 (readiness, instrumentation, LC_ALL=C, checklist)
- **PR #20 boundary:** the coordinator adds no second BR/EDR bearer-ownership record; the merged PR #20 bearer-aware ownership observation feeds the coordinator (spec line 93)

Code-skill reference names below match those already used in `docs/task-plans/task-plan-seuil-steamos-hardening-20261118-215437.md`; the code skill directory is outside this session's read scope, so existence is taken from that plan rather than re-globbed.

---

## Acceptance Criteria

The settled boundaries every step traces to; full scenarios live in the spec and the FR-NFR delta.

| Scenario | GIVEN | WHEN | THEN |
|---|---|---|---|
| Absent State line defaults to running | a `pactl list sink-inputs` block with no `State:` line | the monitor parses the block | the stream state is treated as running |
| Corked is paused | a block with `Corked: yes` | the monitor parses | the stream is paused, not active media |
| Bursty stop held for stop_hold_ms | active media, hold at the 800 ms default | a stop sample arrives and activity resumes before the hold expires | no stop edge; one stop edge once stopped past the hold |
| Non-C user locale | a non-C user environment | the monitor invokes `pactl` | the subprocess runs with `LC_ALL=C` and parses C-locale output |
| Doctor coc-psm active channel | the PSM is observed and the daemon channel is active | the user runs `seuil doctor` | the coc-psm line passes with an active-channel note, no second connect probe, exit 0 when nothing else fails |
| Slow browser does not block setup | `xdg-open` spawns a browser that stays open or hangs | setup launches the browser | setup continues and prints its next instruction without waiting |
| ExecStart quoting | the running executable path has spaces, quotes, backslashes, or `%` | setup writes ExecStart | one systemd-quoted argument, quotes and backslashes escaped, each `%` doubled to `%%` |
| Skip acquisition while Linux holds audio profile | Linux owns the Buds A2DP or HFP profile | an acquisition trigger fires | acquisition is skipped and the reason recorded |
| Delayed reply for current exchange | the pending exchange is current, the reply delayed | the successful reply arrives | the exchange completes and clears atomically before the pull dispatch; the A2DP pull runs exactly once |
| Duplicate success reply after completion | the exchange completed and cleared | a duplicate success reply arrives | no second pull; the exchange is no longer current |
| Reconnect invalidates old exchange | a pending exchange exists and the channel reconnects | the old reply arrives after the reconnect | the old reply is ignored; only a current exchange may pull |
| Release reply after teardown | a release request with media playing and profiles up | the coordinator answers the phone | verified pause and profile teardown (or a reported failure) precede the release reply |
| Ready channel starts handshake | the CoC socket is connected with negotiated security | the handshake is about to start | the handshake starts |
| Negotiated security missing | the socket is connected but unsecured | the readiness check runs | no handshake; the security failure is logged |
| Peer NS bit 2 reports Wi-Fi association | a peer device context from the verified Galaxy A54 | the parser evaluates peer NS | bit 2 (`0x04`) is Wi-Fi association; NS is network metadata |
| Earbud NS parsing unchanged | an earbud-format advertisement with NS 0x48, 0x08, or 0x00 | the parser runs | Streaming, Idle, Disconnected as before |
| Peer metadata does not drive call policy | peer NS or audio bytes change with no explicit call-state observation | call policy evaluates | the call decision follows the explicit observation only |
| No credential exposure | instrumentation logs run | the output is inspected | no account key, token, or certificate appears |
| Checklist covers three physical checks | the verification documentation | the reader inspects the hardware checklist | both-direction transfer, call-priority, and latency appear as explicit unverified items |
| Hardware item not marked passed without hardware | no physical hardware run has occurred | a status report is produced | those items stay unverified and are never reported passed |

---

## Implementation Steps

### Step 1: PipeWire state mapping, stop hold, and LC_ALL=C pactl

- **Files:** `daemon/src/media/mod.rs` (modify), `daemon/src/config.rs` (modify), `daemon/src/main.rs` (modify, media-monitor wiring)
- **Satisfies:** [FR-026 -> UR-008 -> SC-101], [FR-038 -> UR-008], [NFR-008]
- **Code references:** `languages/rust.md`, `error-handling-standards.md`
- **Notes:** Absent `State:` defaulting to running and explicit-State honoring already exist in `parse_sink_inputs` and `finish_sample` (`daemon/src/media/mod.rs:369`, `:420`); keep them. Make `Corked: yes` resolve to paused so it never counts as active media, and treat other explicit non-RUNNING states as inactive. Force `LC_ALL=C` on every `pactl` invocation by setting it on the `tokio::process::Command` built around `daemon/src/media/mod.rs:330-340` (both the probed path and the plain `pactl` branch). Add a configurable `stop_hold_ms` key in `config.rs` defaulting to 800 ms, applied only to stop transitions while the 200 ms start window stays untouched; wire the value into the monitor path in `main.rs`.

### Step 2: Doctor coc-psm active-channel behavior

- **Files:** `daemon/src/doctor.rs` (modify), `daemon/src/ble/mod.rs` (modify, daemon-channel state query)
- **Satisfies:** [FR-029 -> UR-011 -> SC-102-adjacent acceptance review]
- **Code references:** `languages/rust.md`, `logging-standards.md`
- **Notes:** Extend `probe_psm` (`daemon/src/doctor.rs:313`) so that when the PSM is observed and the daemon reports its channel active, the coc-psm line is a pass with a note that the daemon channel is active, the second `connect_l2cap_coc` probe is skipped, and the exit code stays 0 when no blocking check fails. Keep the failure paths: no active channel plus connect success passes; no active channel plus connect failure is a blocking failure naming the connect failure with exit 1.

### Step 3: Detached browser launch in setup

- **Files:** `daemon/src/auth/mod.rs` (modify), `daemon/src/auth/browser.rs` (modify), `daemon/src/setup.rs` (modify, instruction printing after launch)
- **Satisfies:** [FR-027 -> UR-011]
- **Code references:** `languages/rust.md`, `error-handling-standards.md`
- **Notes:** Change `open_browser` (`daemon/src/auth/mod.rs:1145`) to spawn `xdg-open` detached (stdio to null, no `.await` on child exit) and never wait for the browser process before continuing; setup prints its next instruction immediately. Surface a spawn failure by reporting it with the URL the user can open manually and continue setup.

### Step 4: ExecStart running executable path and systemd quoting

- **Files:** `daemon/src/setup.rs` (modify)
- **Satisfies:** [FR-030 -> UR-009 -> SC-102]
- **Code references:** `languages/rust.md`, `error-handling-standards.md`
- **Notes:** Replace the hard-coded `ExecStart=%h/.local/bin/seuil` in `unit_text` (`daemon/src/setup.rs:311`, asserted at `:513`) with the running executable path (the resolved current executable), supporting packaged `/usr/bin/seuil` and portable `~/.local/bin/seuil`; `~/.local/bin` stays the documented default install path. Render the path as one systemd-quoted argument: wrap in quotes, escape embedded `"` and `\` per systemd unit quoting rules, and double every `%` to `%%` so no specifier expands. Update the existing unit tests in `setup.rs` accordingly.

### Step 5: Handoff coordinator core: authority, pending exchange lifecycle, preserved policies

- **Files:** `daemon/src/handoff/mod.rs` (modify), `daemon/src/main.rs` (modify)
- **Satisfies:** [FR-031 -> UR-010 -> SC-103], [FR-033 -> UR-010 -> SC-103], [FR-034 -> UR-010]
- **Code references:** `languages/rust.md`, `patterns/rust/background-job.md`
- **Notes:** Make the coordinator the sole transfer authority: watchers deliver observations only, the advertiser renders the latest desired state, transport tasks report results, and overlapping inputs are serialized in the coordinator. Introduce a pending-exchange table the coordinator owns: only the current exchange can trigger the A2DP pull (`pull_a2dp`, `daemon/src/main.rs:1222`); a successful reply atomically completes and clears the exchange before the pull dispatch so a duplicate reply cannot pull again; rejection clears the exchange with no pull; a channel reconnect (`channel.closed`) invalidates the current exchange and stale replies are ignored. Preserve the 10 s dwell gate (`dwell_elapsed`, `daemon/src/main.rs:1064`), HFP call handling, and the verified pause plus profile teardown ordering before the release reply to the phone. PR #20's merged BR/EDR bearer-ownership direction feeds the watcher observation: the coordinator adds no second competing record of it and keeps its ownership reads consistent with the existing BR/EDR bearer model.

### Step 6: Acquisition gating and CoC readiness gate

- **Files:** `daemon/src/main.rs` (modify), `daemon/src/ble/coc_session.rs` (modify), `daemon/src/ble/l2cap.rs` (modify)
- **Satisfies:** [FR-032 -> UR-010], [FR-037 -> UR-010 -> SC-105]
- **Code references:** `languages/rust.md`, `patterns/rust/background-job.md`
- **Notes:** Gate acquisition in the coordinator: skip while Linux holds the Buds A2DP or HFP audio profile, record the skip reason, and allow acquisition on a residual generic BlueZ connection that does not represent audio-profile ownership. Add a readiness gate before the Samsung handshake: verify the CoC socket is connected and has negotiated security (`daemon/src/ble/l2cap.rs` sets `SecurityLevel::High` at line 63; track the negotiated state in `coc_session.rs`); on either failure, do not start the handshake and log which check failed.

### Step 7: Profile ownership and route readiness instrumentation

- **Files:** `daemon/src/main.rs` (modify, ownership watch and route state), `daemon/src/ble/mod.rs` (modify, type 3 record state source)
- **Satisfies:** [FR-039 -> UR-012 -> SC-105], [NFR-010]
- **Code references:** `languages/rust.md`, `logging-standards.md`
- **Notes:** Emit observable records when Buds profile ownership changes (new owner and reason; reuse the ownership watch at `daemon/src/main.rs:1688` and `spawn_ownership` at `:2077`) and when the audio route transitions ready/not ready. Records are bounded, human-readable, and credential-free: no account key, token, or certificate in any field.

### Step 8: Peer NS/AP network metadata and explicit call-state observation

- **Files:** `daemon/src/ble/mod.rs` (modify, peer context parsing), `daemon/src/protocol/mod.rs` (modify, `DeviceContext`), `daemon/src/main.rs` (modify, call policy input), `daemon/src/handoff/mod.rs` (modify, call policy)
- **Satisfies:** [FR-035 -> UR-012 -> SC-104], [FR-036 -> UR-012]
- **Code references:** `languages/rust.md`, `error-handling-standards.md`
- **Notes:** In peer device context, expose NS as a network-status bitset with bit 2 (`0x04`) = Wi-Fi association and derive the AP byte from the Wi-Fi BSSID for Continuity access-point comparison (`DeviceContext` at `daemon/src/protocol/mod.rs:92`; peer parsing in `daemon/src/ble/mod.rs`). Peer NS/AP never feed audio-state parsing or handoff audio state. Earbud-format NS audio-state parsing stays byte-identical (`buds_audio_state` at `daemon/src/protocol/mod.rs:127`: 0x08 Idle, 0x48 Streaming, else Disconnected). Call policy consumes an explicit call-state observation delivered to the coordinator rather than anything inferred from peer NS or audio-state bytes; peer metadata changes alone leave the call decision unchanged.

### Step 9: Documentation deliverables, unverified hardware checklist, BlueZ 5.83 note

- **Files:** `README.md` (modify), `docs/VERIFICATION.md` (create), `docs/PROTOCOL_SPEC.md` (modify), `docs/decisions/005-handoff-coordinator-authority.md` (modify, review), `docs/decisions/006-galaxy-a54-peer-ns-ap-mapping.md` (modify, review), `specs/spec-steamos-deck-support.md` (modify, stale dependency table)
- **Satisfies:** [FR-028 -> UR-011], [FR-040 -> UR-012 -> SC-106], [FR-041 -> UR-010 -> SC-107], [FR-035 -> UR-012 -> SC-104 (documented mapping)], [NFR-009]
- **Code references:** none (documentation only)
- **Notes:** README Troubleshooting gains Galaxy Buds4 Pro separate LE and Classic addresses (how each is used) and turning off audio for the PC on the phone. Create the verification documentation with physical both-direction transfer, call-priority, and latency as explicit checklist items marked unverified, and keep them unverified until a hardware run; never report them passed without hardware. Record the verified A54 peer NS/AP mapping (NS bit 2 Wi-Fi association, AP from Wi-Fi BSSID) in the peer NS/AP section of `docs/PROTOCOL_SPEC.md`, consistent with decision 006. Review `docs/decisions/005-handoff-coordinator-authority.md` and `006` so each defines its contract with rationale (coordinator authority plus pending-exchange lifecycle; NS/AP mapping). FR-041 acceptance fails if the coordinator spec (`specs/spec-open-issues-fixes.md`) or a numbered decision record is missing or incomplete. State BlueZ 5.83 as the minimum in the dependency tables and correct the stale table in `specs/spec-steamos-deck-support.md`; additionally write a runtime compatibility note in `README.md` (Requirements or Dependencies section) that states BlueZ 5.83 or newer as the minimum runtime version, matching the corrected tables.

### Step 10: Acceptance tests (owner: developer-tester)

- **Files:** `daemon/tests/media_test.rs` (modify), `daemon/tests/doctor_test.rs` (modify), `daemon/tests/install_test.rs` (modify), `daemon/tests/handoff_policy_test.rs` (modify), `daemon/tests/parser_test.rs` (modify), `daemon/tests/coordinator_test.rs` (create), `daemon/tests/credentials_test.rs` (modify, instrumentation credential-free check)
- **Satisfies:** test coverage for [FR-026], [FR-027], [FR-029], [FR-030], [FR-031], [FR-032], [FR-033], [FR-034], [FR-035], [FR-036], [FR-037], [FR-038], [FR-039], [FR-040], [NFR-008], [NFR-010]
- **Code references:** `languages/rust.md`, `logging-standards.md`
- **Notes:** Test paths only; the developer never writes test files. Cover: absent State, explicit non-RUNNING state, Corked paused, stop hold 800 ms default and configured value, start window unchanged, `LC_ALL=C` on the subprocess; doctor active-channel pass with no second probe and exit codes; detached spawn and spawn-failure reporting; ExecStart quoting for spaces, quotes, backslashes, `%`; coordinator serialization, delayed/duplicate/rejected/stale replies, reconnect invalidation, acquisition skip and residual-connection allow; readiness gate pass/connectivity/security failures; peer NS bit 2, AP from BSSID, earbud NS 0x48/0x08/0x00 unchanged; explicit call-state driving policy; ownership and route records without credentials. NFR-008 latency tests use the measurable limits: start transitions settle within 1 s of the underlying stream change, and stop transitions settle no later than `stop_hold_ms` (800 ms at default settings) plus one poll interval. NFR-010 checks add to the credential-free assertion: the instrumentation record count stays bounded and the output is human-readable, verified by a documented log/diagnostic review recorded in `docs/VERIFICATION.md`. All existing tests in `daemon/tests/` must stay green.

---

## Out-of-scope and exclusions

- Physical execution of both-direction transfer, call-priority, and latency checks stays out of scope; they exist only as unverified checklist items (BRD `docs/requirements/BRD-seuil-open-issues.md`, section 4).
- Phone-side protocol changes: none; only the Linux peer adapts.
- No protocol-spec overhaul beyond the verified A54 NS/AP mapping and affected notes.
- PR #20's merged BR/EDR bearer-ownership direction feeds the coordinator through the ownership observation; the coordinator must not add a competing record (spec line 93).
