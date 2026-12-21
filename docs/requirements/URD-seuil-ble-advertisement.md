# Seuil BLE Advertisement Budget Delta: User Requirements Document

**Version:** 1.0
**Date:** 2026-12-21
**Author:** [Author]
**Status:** DRAFT

---

### 1. Introduction

**Purpose:** This delta captures user needs for GitHub issue #23: advertisement registration must remain available on adapters whose legacy advertising limit cannot carry the full MCF payload.

**Relationship to BRD:** This document derives from `BRD-seuil-ble-advertisement.md`. Every user requirement traces to at least one delta business requirement.

### 2. Stakeholder map

| Stakeholder | Role | Goals | Pain points | Priority |
|-------------|------|-------|-------------|----------|
| Desktop user | Linux user with a Samsung phone and Galaxy Buds | The Buds advertisement stays available and the daemon registers it without retry loops | Registration failures and retry loops when the full 26-byte payload exceeds the legacy limit | High |
| Maintainer | Maintains advertisement registration and protocol docs | Capability-aware behavior, accurate limits, stable parsing, clear fallback warning | Oversize legacy payload submitted blindly; backoff retries applied to non-transient rejections | High |
| Support reader | Reads logs and documentation | Understand the fallback warning and documented limits | Unclear warning or missing byte-limit guidance | Medium |

### 3. User requirements

| ID | Requirement | Stakeholder | Traces to | Priority |
|----|-------------|-------------|-----------|----------|
| UR-013 | The desktop user shall have the Buds advertisement stay available across adapter capability profiles, with the full MCF payload delivered through extended advertising or scan response when supported, a valid base advertisement kept otherwise, and the 22-byte base payload registered with a warning when scan response is unsupported or rejected; registration retries shall occur only for transient collisions, existing type-1 and type-3 parsing shall stay unchanged, and README and protocol documentation shall record the strategy and byte limits. | Desktop user, maintainer | BR-009 | Must |

### 4. Use case summaries

#### UC-104: Advertisement registration across adapter capability profiles

- **Primary actor:** Desktop user
- **Precondition:** Seuil daemon runs with a Samsung MCF advertisement payload of 22 bytes for the base advertisement and up to 26 bytes with the connected Buds type-3 record
- **Success guarantee:** The adapter registers an advertisement within its capability limits, the full payload is carried by extended advertising or scan response when supported, the base payload is registered with a warning on fallback, retries occur only for transient collisions, parsing stays unchanged, and documentation records the strategy and byte limits
- **Main scenario:** Advertiser queries adapter capabilities; selects extended advertising when available; otherwise keeps a valid legacy base advertisement and places the full payload in scan response within the 31-byte scan response entry; when scan response is unsupported or rejected, registers the 22-byte base payload and emits a warning; transient registration collisions alone use backoff retries; README and protocol docs describe the strategy and limits

### 5. Scope

#### In scope (user-facing capabilities)

- Advertisement availability on adapters with a 31-byte legacy limit.
- Full payload delivery through extended advertising or scan response when supported.
- Scan response delivery that omits Flags AD and stays within 31 bytes for its full manufacturer AD entry.
- Visible fallback warning when the 22-byte base payload is used.
- Retry scope limited to transient registration collisions.
- Unchanged type-1 and type-3 parsing behavior.
- Documented byte limits and strategy in README and protocol documentation in a later step.

#### Out of scope (user-facing exclusions)

| Excluded item | Reason | Deferred to |
|---------------|--------|-------------|
| Claiming hardware verification for issue #23 or merged open-issues fixes | No hardware verification run is in scope | Hardware verification checklist run |
| Phone-side behavior changes | Samsung's protocol is fixed | Never (by design) |

### 6. Assumptions

- The user's adapter may support extended advertising, scan response, or neither.
- BlueZ 5.83 or newer is available.
- Scan response data omits Flags AD; the 26-byte payload plus 4-byte manufacturer AD header is 30 bytes, within the 31-byte limit.
- Existing type-1 and type-3 advertisements continue to be parsed by the same parser behavior.

### 7. Open questions

- None. The settled answers for GitHub issue #23 are recorded in `DECISIONS.md` under 2026-12-21.

### 8. Glossary

| Term | Definition |
|------|-----------|
| legacy limit | 31 bytes total advertising data including Flags AD and manufacturer AD overhead |
| manufacturer payload limit | 24 bytes for a single legacy manufacturer payload when Flags AD is present |
| scan response | Response data omitting Flags AD and carrying the full MCF payload in a manufacturer AD entry within 31 bytes (30 bytes including the 4-byte manufacturer AD header) while a valid base advertisement is kept |
| extended advertising | Adapter capability that carries the full MCF payload without the legacy limit |
| base payload fallback | Registration of the 22-byte payload with a warning when scan response is unsupported or rejected |

### 9. Revision history

| Version | Date | Author | Changes |
|---------|------|--------|---------|
| 1.0 | 2026-12-21 | [Author] | Initial delta user requirements for GitHub issue #23 |
