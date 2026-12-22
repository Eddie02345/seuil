# Seuil BLE Advertisement Budget Delta: Business Requirements Document

**Version:** 1.0
**Date:** 2026-12-21
**Author:** [Author]
**Status:** DRAFT

---

### 1. Introduction

**Purpose:** This delta states the business need behind GitHub issue #23: Seuil's Samsung MCF manufacturer-data advertisement exceeds the 31-byte legacy advertising limit once the connected Buds type-3 record is included, causing BlueZ registration failures and retry loops. The business needs advertisement registration that adapts to adapter capabilities and preserves advertisement availability.

**Relationship to baseline:** This document extends `BRD-seuil-steamos-hardening.md` and `BRD-seuil-open-issues.md`. Baseline requirements stay in force. The planned FR-015 amendment and affected transport-spec wording land in a later documentation/spec step, as recorded in `FR-NFR-seuil-ble-advertisement.md`.

### 2. Stakeholders

| Role | Name/Group | Interest | Influence |
|------|-----------|----------|-----------|
| Repository owner | Maintainer | Advertisement registration succeeds across adapter capability profiles without retry loops | High |
| Desktop user | Linux user with a Samsung phone and Galaxy Buds | The Buds advertisement stays available and reachable from the phone | High |
| Support reader | User or contributor reviewing logs and documentation | Clear warning on fallback and accurate limits in docs | Medium |

### 3. Business requirements

| ID | Requirement | Priority | Success criteria |
|----|-------------|----------|-----------------|
| BR-009 | To preserve Buds advertisement availability on adapters with a 31-byte legacy advertising limit, the business must make advertisement registration capability-aware so a 26-byte MCF payload never causes BlueZ registration failures or retry loops, while keeping type-1 and type-3 parsing unchanged and documenting the limits. | Must | Legacy advertising data stays at most 31 bytes total including Flags AD and manufacturer AD overhead; a legacy manufacturer payload stays at most 24 bytes with Flags present; scan response omits Flags AD and its full manufacturer AD entry stays at most 31 bytes (26-byte payload plus 4-byte manufacturer AD header equals 30 bytes); full payload uses extended advertising or scan response when supported and falls back to the 22-byte base payload with a warning; retries occur only for transient registration collisions; parser tests unchanged |

### 4. Scope

#### In scope

- Querying adapter advertising capabilities before registration and never submitting an oversize legacy payload.
- Selecting extended advertising, BlueZ scan response, or the 22-byte base payload fallback with a warning.
- Keeping backoff retries only for transient registration collisions.
- Preserving existing type-1 and type-3 manufacturer-data parsing.
- Documenting the capability-aware strategy, byte limits, and fallback warning in README and protocol documentation in a later step.

#### Out of scope

| Excluded item | Reason | Deferred to |
|---------------|--------|-------------|
| Claiming hardware verification for issue #23 or the merged open-issues fixes | No live hardware verification run is part of this scope | Hardware verification checklist run |
| Physical verification of unverified hardware checklist items | Hardware-only checks remain explicit unverified checklist items | Hardware verification checklist run |
| Phone-side protocol changes | Samsung's protocol is fixed; only the Linux peer adapts | Never |
| README and protocol documentation edits during this requirements step | This step writes delta requirements only | Later plan steps |

**Delivery process note (not a product requirement):** Issues #18, #13, #12, and #10 close with tailored comments; issue #11 stays open. Existing open-issues requirement statuses stay unchanged.

### 5. Constraints

- Legacy advertising data stays at most 31 bytes total including Flags AD and manufacturer AD overhead.
- A single legacy manufacturer payload stays at most 24 bytes when Flags AD is present.
- A scan response omits Flags AD; its full manufacturer AD entry is 26 payload bytes plus a 4-byte manufacturer AD header, 30 bytes total, within the 31-byte limit.
- The base Samsung MCF payload is 22 bytes; the full payload with the connected Buds type-3 record is 26 bytes.
- BlueZ 5.83 remains the minimum supported runtime version.
- Existing type-1 and type-3 parsing stays unchanged.
- Existing open-issues requirement statuses stay unchanged.
- Hardware verification is not claimed for merged open-issues fixes.

### 6. Assumptions

- Adapters differ in support for extended advertising and BlueZ scan response.
- BlueZ rejects a legacy registration when the advertising data exceeds the adapter's legacy limit.
- The scan response can carry manufacturer data while the advertising data carries a valid base advertisement.
- Scan response data omits Flags AD, so the 26-byte payload plus 4-byte manufacturer AD header fits the 31-byte limit.

### 7. Success criteria

| ID | Criterion | Measurement | Target |
|----|-----------|-------------|--------|
| SC-108 | Capability-aware registration avoids oversize legacy submissions | Capability and payload-budget tests | No legacy submission above 31 bytes total or 24-byte manufacturer payload with Flags present; scan response omits Flags AD and its full manufacturer AD entry stays at most 31 bytes (30 bytes with the 26-byte payload) |
| SC-109 | Advertisement strategy selects the best available carrier | Strategy tests for extended, scan response, and fallback profiles | Extended used when available; scan response keeps a valid base advertisement; base fallback emits a warning |
| SC-110 | Retry loops stop for non-transient rejections | Retry policy tests | Backoff retries only for transient registration collisions |
| SC-111 | Parsing remains compatible | Existing type-1 and type-3 parser tests | No change in parse results |

### 8. Glossary

| Term | Definition |
|------|-----------|
| base payload | The 22-byte Samsung MCF manufacturer-data advertisement |
| full MCF payload | The 26-byte payload produced when the connected Buds type-3 record is added to the base payload |
| legacy advertising data | Advertising data constrained to 31 bytes total including Flags AD and manufacturer AD overhead |
| scan response | BlueZ response data omitting Flags AD, carrying the full MCF payload in a manufacturer AD entry within 31 bytes (26-byte payload plus 4-byte manufacturer AD header equals 30 bytes) while the advertising packet carries a valid base advertisement |
| extended advertising | Adapter capability carrying the full MCF payload without the legacy 31-byte limit |
| fallback | Registration of the 22-byte base payload with a warning when scan response is unsupported or rejected |

### 9. Revision history

| Version | Date | Author | Changes |
|---------|------|--------|---------|
| 1.0 | 2026-12-21 | [Author] | Initial delta for GitHub issue #23 |
