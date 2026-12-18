# Seuil Open Issues Delta: User Requirements Document

**Version:** 1.0
**Date:** 2026-12-18
**Author:** [Author]
**Status:** DRAFT

---

### 1. Introduction

**Purpose:** This delta captures user needs for open issues #10, #11, #12, #13, and #18 that extend the SteamOS hardening baseline.

**Relationship to BRD:** This document derives from `BRD-seuil-open-issues.md`. Every user requirement traces to at least one delta business requirement.

### 2. Stakeholder map

| Stakeholder | Role | Goals | Pain points | Priority |
|-------------|------|-------|-------------|----------|
| Desktop user | Debian/PipeWire daily driver | Correct audio activity detection, no flapping, diagnostic accuracy | Missing `State:` line, bursty Bluetooth samples, doctor false failure during active daemon channel | High |
| Packaged-install user | Runs `/usr/bin/seuil` or a path with spaces | Setup produces a working systemd unit | Unit points at wrong path or breaks on quoting/specifiers | Medium |
| User with concurrent phone activity | Receives phone requests during local playback | Deterministic handoffs and release | Duplicate A2DP pulls, premature acquisition, dropped release ordering | High |
| Support reader | Troubleshoots Buds4 Pro and phone audio issues | Clear README and protocol notes | Dual LE/Classic addresses confuse pairing; phone keeps hijacking audio | Medium |
| Maintainer | Maintains parser and verification docs | Accurate protocol metadata, explicit call state, unverified hardware checklist | Peer NS mistaken for audio state; hardware checks reported as passed | Medium |

### 3. User requirements

| ID | Requirement | Stakeholder | Traces to | Priority |
|----|-------------|-------------|-----------|----------|
| UR-008 | The desktop user shall have media activity detected correctly from Debian 13 PipeWire output, with bursty stop samples held for a configurable interval so handoffs do not flap. | Desktop user | BR-007 | Must |
| UR-009 | The packaged-install user shall be able to run setup from a packaged or portable executable path, including paths with spaces or systemd special characters, and receive a unit that launches that executable. | Packaged-install user, Deck user | BR-007 | Must |
| UR-010 | The user shall experience deterministic handoffs when local playback and phone requests overlap, with one coordinator deciding acquisition, release, and A2DP pull, only the current pending exchange triggering a pull, and the daemon verifying CoC socket connectivity and negotiated security before starting the Samsung handshake. | User with concurrent phone activity | BR-006 | Must |
| UR-011 | The user shall have setup avoid hanging while opening the browser, doctor report coc-psm accurately while the daemon channel is active, and README troubleshooting explain Buds4 Pro dual addresses and turning off PC audio on the phone. | Desktop user, support reader | BR-007, BR-008 | Must |
| UR-012 | The maintainer and user shall have peer NS/AP bytes treated as network metadata with the verified A54 mapping recorded in protocol notes, call policy driven by explicit call-state observation, and hardware-only checks listed as unverified checklist items. | Maintainer, support reader | BR-008, BR-006 | Must |

### 4. Use case summaries

#### UC-101: Use seuil on Debian 13 with PipeWire

- **Primary actor:** Desktop user
- **Precondition:** seuil daemon running on Debian 13 with PipeWire
- **Success guarantee:** Active media is detected, stop transitions are held for `stop_hold_ms` (default 800 ms), and the monitor does not flap on bursty Bluetooth samples
- **Main scenario:** Play media; start is confirmed with the 200 ms window; pause; stop holds for 800 ms before emitting idle; no rapid start/stop cycle reaches the handoff coordinator

#### UC-102: Install from a packaged executable

- **Primary actor:** Packaged-install user
- **Precondition:** `seuil` executable exists at `/usr/bin/seuil`, `~/.local/bin/seuil`, or a path with spaces/special characters
- **Success guarantee:** Setup writes an ExecStart using the running executable path, systemd-quoted as one argument, with quotes and backslashes escaped and percent doubled
- **Main scenario:** Run setup; inspect the unit; start the service; ExecStart launches the same executable without systemd expanding specifiers

#### UC-103: Overlapping phone and local handoff

- **Primary actor:** User with concurrent phone activity
- **Precondition:** Local playback running and a phone handoff request arrives
- **Success guarantee:** Coordinator applies dwell and call policy, verifies CoC socket connectivity and negotiated security before the Samsung handshake, skips acquisition while Linux holds the Buds profile, preserves pause and teardown before release reply, and only the current pending exchange triggers A2DP pull
- **Main scenario:** Phone sends request while local media plays; coordinator tracks pending exchange; delayed reply arrives; only the current exchange pulls A2DP; stale or rejected exchange does not pull

### 5. Scope

#### In scope (user-facing capabilities)

- Correct PipeWire state parsing, stop hold, and locale-independent pactl execution.
- Non-blocking setup browser launch and accurate coc-psm doctor result with active channel.
- Packaged executable path support and safe systemd quoting.
- Deterministic handoff coordination and preserved dwell, call, pause, and teardown behavior.
- Peer network metadata mapping, explicit call-state observation, profile/route instrumentation, and hardware checklist clarity.

#### Out of scope (user-facing exclusions)

| Excluded item | Reason | Deferred to |
|---------------|--------|-------------|
| Running physical transfer, call-priority, and latency verification | Hardware checks stay explicit unverified checklist items until run on hardware | Hardware verification checklist run |
| Phone-side behavior changes | Samsung's protocol is fixed | Never (by design) |

### 6. Assumptions

- The user can run `seuil setup` from the installed executable path.
- The daemon may hold an active channel while doctor runs.
- BlueZ 5.83 or newer is available.

### 7. Open questions

- None. The settled answers for issues #10, #11, #12, #13, and #18 are recorded in `DECISIONS.md`.

### 8. Glossary

| Term | Definition |
|------|-----------|
| stop hold | `stop_hold_ms`, default 800 ms, applied only to stop transitions |
| handoff coordinator | Single decision authority for handoff and pending exchanges |
| peer NS/AP | Network-status bitset and access-point byte in peer context |
| call-state observation | Explicit observed call state consumed by call policy |
| unverified hardware checklist | Documented physical checks marked unverified until run on hardware |

### 9. Revision history

| Version | Date | Author | Changes |
|---------|------|--------|---------|
| 1.0 | 2026-12-18 | [Author] | Initial delta user requirements for open issues #10, #11, #12, #13, and #18 |
