# Seuil Open Issues Delta: Business Requirements Document

**Version:** 1.0
**Date:** 2026-12-18
**Author:** [Author]
**Status:** DRAFT

---

### 1. Introduction

**Purpose:** This delta states the business needs behind open issues #10, #11, #12, #13, and #18, which extend the settled SteamOS hardening baseline with real-world PipeWire parsing, packaged install paths, a single handoff authority, peer network metadata semantics, and CoC readiness checks.

**Relationship to baseline:** This document amends `BRD-seuil-steamos-hardening.md` only where a baseline statement is contradicted or extended. The baseline requirements stay in force.

### 2. Stakeholders

| Role | Name/Group | Interest | Influence |
|------|-----------|----------|-----------|
| Repository owner | Maintainer | Trustworthy handoffs across Debian, PipeWire, packaged installs, and concurrent phone events | High |
| Desktop user | Linux user with a Samsung phone and Galaxy Buds | No flapping, no setup hangs, correct handoff ownership, accurate diagnostics | High |
| Packaged-install user | User running a distro package such as `/usr/bin/seuil` | Setup writes a unit that launches the installed executable | Medium |
| Steam Deck user | Deck owner using the portable `~/.local/bin` path | Portable path remains the documented default | High |
| Support reader | User reading README troubleshooting and protocol notes | Clear guidance for Buds4 Pro dual addresses, phone audio, and network metadata | Medium |

### 3. Business requirements

| ID | Requirement | Priority | Success criteria |
|----|-------------|----------|-----------------|
| BR-006 | To keep handoffs deterministic under concurrent local and phone events, the business must give one handoff coordinator authority over acquisition, release, and A2DP pull decisions, with CoC readiness verified before the Samsung handshake and observable ownership and route state. | Must | Coordinator scenarios pass for delayed reply, rejection, reconnect, and overlapping requests; readiness checks precede handshake; ownership and route instrumentation visible |
| BR-007 | To make seuil reliable on Debian 13, PipeWire, and packaged installs, the business must parse pactl state output without locale dependence, hold stop transitions against bursty samples, prevent setup browser launches from hanging setup, and quote the running executable path safely in the systemd unit. | Must | PipeWire state mapping tests pass; `stop_hold_ms` default 800 ms honored; setup returns without waiting for `xdg-open`; unit ExecStart quotes spaces, quotes, backslashes, and percent signs |
| BR-008 | To keep protocol behavior and user guidance accurate, the business must treat peer NS/AP bytes as network metadata, keep earbud-format NS audio-state parsing unchanged, expose explicit call-state observation for call policy, and document verified mappings plus known hardware-only checks. | Must | Peer NS/AP mapping recorded in protocol notes; earbud NS tests unchanged; call policy uses explicit call state; hardware-only checks listed as unverified checklist items |

### 4. Scope

#### In scope

- Debian 13 / PipeWire `pactl` sink-input parsing and configurable stop hold (issues #10, #18).
- Setup browser launch without waiting, README troubleshooting notes, and doctor active-channel coc-psm behavior (#10).
- Setup ExecStart using the running executable path with systemd quoting (#11).
- Single handoff coordinator authority, acquisition gating, pending exchange lifecycle, preserved handoff policies, and the new coordinator spec plus numbered decision record (#12).
- Peer NS/AP network-metadata mapping, explicit call-state observation, and protocol notes update (#13).
- CoC connectivity and security readiness checks, `LC_ALL=C` for pactl, unified stop hold, and profile/route instrumentation (#18).
- Explicit unverified hardware checklist items for physical transfer, call priority, and latency.

#### Out of scope

| Excluded item | Reason | Deferred to |
|---------------|--------|-------------|
| Executing physical both-direction transfer, call-priority, and latency checks | No live Buds/phone hardware in this documentation step; requirements require them to remain explicitly unverified | Hardware verification checklist run |
| Phone-side protocol changes | Samsung's protocol is fixed; only the Linux peer adapts | Never |
| Unrelated protocol-spec overhaul beyond the verified peer NS/AP mapping | The settled scope covers only the A54 mapping and affected notes | Separate documentation pass |

### 5. Constraints

- BlueZ 5.83 is the minimum supported runtime version.
- The portable install default stays `~/.local/bin/seuil`; packaged paths such as `/usr/bin/seuil` are supported by reading the running executable path.
- Peer NS/AP mapping applies to peer device context only and supersedes the earlier NS audio-state decision (`DECISIONS.md:12`) for peer context; earbud-format NS audio-state parsing stays unchanged.
- `stop_hold_ms` defaults to 800 ms and replaces the earlier fork behavior of 600 ms.
- The handoff coordinator contract must remain compatible with the BR/EDR bearer ownership direction.

### 6. Assumptions

- PipeWire on Debian 13 may emit sink input blocks without a `State:` line.
- The Galaxy A54 peer advertisement is the verified source for the NS network-status bitset and AP Wi-Fi BSSID derivation.
- The daemon may already hold an active CoC channel when `seuil doctor` runs.

### 7. Success criteria

| ID | Criterion | Measurement | Target |
|----|-----------|-------------|--------|
| SC-101 | PipeWire parsing and stop hold verified | State mapping and stop-hold tests | Absent State running; Corked paused; explicit non-RUNNING inactive; 800 ms default hold |
| SC-102 | Setup and unit path safe | Setup tests for `xdg-open` spawn and ExecStart quoting | Setup does not wait; quoted one-argument ExecStart with escaped quotes/backslashes and doubled percent |
| SC-103 | Handoff coordinator is sole authority | Coordinator scenario tests and review | Watchers, advertiser, transports report; only coordinator decides; only current pending exchange triggers A2DP pull |
| SC-104 | Peer NS/AP mapping documented | Protocol notes and parser tests | Bit 2 Wi-Fi association, AP from BSSID, earbud NS parsing unchanged |
| SC-105 | CoC readiness and instrumentation | Readiness tests plus log/state inspection | Socket connectivity and security checked before handshake; ownership and route readiness observable |
| SC-106 | Hardware checks stay marked unverified | Checklist review | Three physical check classes listed as unverified until hardware run |
| SC-107 | Coordinator spec and decision record delivered | Artifact review of the new spec and numbered decision record | Both define coordinator authority and the pending-exchange lifecycle |

### 8. Glossary

| Term | Definition |
|------|-----------|
| stop hold | Configurable `stop_hold_ms` delay, default 800 ms, applied only to stop transitions |
| handoff coordinator | Single authority that owns transfer decisions and pending exchange state |
| pending exchange | The current phone handoff exchange whose result may trigger an A2DP pull |
| residual generic BlueZ connection | A generic BlueZ connection that does not represent Linux audio profile ownership |
| peer NS | Network-status bitset in peer context; bit 2 indicates Wi-Fi association |
| peer AP | Access-point byte derived from the Wi-Fi BSSID for Continuity comparison |
| BR/EDR bearer ownership | Direction in which a classic Bluetooth bearer is owned by the phone or Linux peer |

### 9. Revision history

| Version | Date | Author | Changes |
|---------|------|--------|---------|
| 1.0 | 2026-12-18 | [Author] | Initial delta for open issues #10, #11, #12, #13, and #18 |
