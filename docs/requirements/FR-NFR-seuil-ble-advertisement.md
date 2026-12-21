# Seuil BLE Advertisement Budget Delta: Functional and Non-Functional Requirements

**Version:** 1.0
**Date:** 2026-12-21
**Author:** [Author]
**Status:** DRAFT

---

### 1. Introduction

**Purpose:** This delta specifies the behaviors and quality attributes for GitHub issue #23 with acceptance criteria, and records the planned baseline amendment where the issue changes the retry behavior.

**Relationship to URD:** This document derives from `URD-seuil-ble-advertisement.md`. Every functional requirement traces to at least one user requirement.

**Relationship to baseline:** Baseline IDs keep their meaning. Delta IDs start at BR-009, UR-013, FR-042, and NFR-011. The planned amendment to baseline FR-015 and affected transport-spec wording land in a later documentation/spec step; section 5 records the intended change and does not claim the baseline documents are already amended.

**Binding language:** `SHALL`/`MUST` = mandatory, `SHOULD` = recommended, `MAY` = optional (RFC 2119).

**Evidence base:** GitHub issue #23; the settled answer recorded in `DECISIONS.md` for 2026-12-21; the baseline requirement documents. Issue facts: the 22-byte Samsung MCF manufacturer-data advertisement registers successfully, while adding the connected Buds type-3 record makes the manufacturer payload 26 bytes and the legacy advertising packet 33 bytes with Flags AD and manufacturer AD overhead, exceeding the 31-byte legacy limit and causing BlueZ registration failures and retry loops.

### 2. Functional requirements

| ID | Requirement | Traces to | Priority | Acceptance criteria |
|----|-------------|-----------|----------|---------------------|
| FR-042 | The advertiser SHALL query the adapter's advertising capabilities before registration and SHALL never submit an oversize legacy payload, keeping legacy advertising data at most 31 bytes total including Flags AD and manufacturer AD overhead and a single legacy manufacturer payload at most 24 bytes when Flags AD is present; scan response data SHALL omit Flags AD and its full manufacturer AD entry SHALL stay at most 31 bytes (26-byte payload plus 4-byte manufacturer AD header equals 30 bytes). | UR-013 | Must | See 2.1 |
| FR-043 | The advertiser SHALL select the advertisement strategy in this order: extended advertising carrying the full 26-byte MCF payload when the adapter supports it; otherwise a valid legacy base advertisement with the full MCF payload in a BlueZ scan response; otherwise the 22-byte base payload with a warning when scan response is unsupported or rejected. | UR-013 | Must | See 2.2 |
| FR-044 | The advertiser SHALL retry registration with backoff only for transient registration collisions and SHALL NOT retry payload-size or capability rejections in a loop. | UR-013 | Must | See 2.3 |
| FR-045 | The manufacturer-data parser SHALL keep existing type-1 and type-3 parsing unchanged. | UR-013 | Must | See 2.4 |
| FR-046 | README and protocol documentation SHALL describe the capability-aware advertising strategy, the 31-byte legacy advertising limit, the 24-byte legacy manufacturer payload limit with Flags present, the scan response budget (omits Flags AD; 26-byte payload plus 4-byte manufacturer AD header equals 30 bytes, within 31 bytes), and the base-payload fallback warning. | UR-013 | Must | See 2.5 |

#### 2.1 FR-042: Capability query and legacy size enforcement

**Statement:** The advertiser SHALL query the adapter's advertising capabilities before registration and SHALL never submit an oversize legacy payload, keeping legacy advertising data at most 31 bytes total including Flags AD and manufacturer AD overhead and a single legacy manufacturer payload at most 24 bytes when Flags AD is present; scan response data SHALL omit Flags AD and its full manufacturer AD entry SHALL stay at most 31 bytes (26-byte payload plus 4-byte manufacturer AD header equals 30 bytes).

**Traces to:** UR-013
**Priority:** Must

##### Scenario: Capability query precedes registration

- **GIVEN** the advertiser has not yet queried adapter advertising capabilities
- **WHEN** the advertiser begins registration
- **THEN** it queries adapter capabilities before the first registration attempt

##### Scenario: 22-byte base payload fits legacy advertising

- **GIVEN** the 22-byte Samsung MCF base payload and an adapter with a 31-byte legacy limit
- **WHEN** the advertiser builds the legacy payload
- **THEN** the total legacy advertising data stays at most 31 bytes including Flags AD and manufacturer AD overhead
- **AND** the manufacturer payload stays at most 24 bytes with Flags AD present
- **AND** registration proceeds

##### Scenario: Oversize legacy payload is not submitted

- **GIVEN** the 26-byte MCF payload and an adapter with a 31-byte legacy limit
- **WHEN** the legacy manufacturer payload would exceed 24 bytes with Flags AD present
- **THEN** the advertiser does not submit the oversize legacy payload to BlueZ
- **AND** it selects a supported carrier or fallback instead

##### Scenario: Exact legacy boundary accepted

- **GIVEN** legacy advertising data of exactly 31 bytes total including Flags AD and manufacturer AD overhead, and a manufacturer payload of exactly 24 bytes with Flags AD present
- **WHEN** the capability check evaluates the payload
- **THEN** the payload is treated as within the legacy limit

##### Scenario: Scan response omits Flags AD and fits its 31-byte entry

- **GIVEN** the full 26-byte MCF payload delivered through a BlueZ scan response
- **WHEN** the advertiser builds the scan response data
- **THEN** the scan response omits Flags AD
- **AND** its full manufacturer AD entry is 30 bytes (26-byte payload plus 4-byte manufacturer AD header)
- **AND** the scan response entry stays within the 31-byte limit

#### 2.2 FR-043: Advertisement strategy and fallback

**Statement:** The advertiser SHALL select the advertisement strategy in this order: extended advertising carrying the full 26-byte MCF payload when the adapter supports it; otherwise a valid legacy base advertisement with the full MCF payload in a BlueZ scan response; otherwise the 22-byte base payload with a warning when scan response is unsupported or rejected.

**Traces to:** UR-013
**Priority:** Must

##### Scenario: Extended advertising used when available

- **GIVEN** the adapter supports extended advertising and the full MCF payload is 26 bytes
- **WHEN** the advertiser registers the advertisement
- **THEN** the full 26-byte MCF payload is carried in extended advertising
- **AND** the advertiser does not depend on scan response

##### Scenario: Scan response carries full payload with valid base advertisement

- **GIVEN** the adapter does not support extended advertising, supports scan response, and legacy advertising cannot fit the full 26-byte payload
- **WHEN** the advertiser registers the advertisement
- **THEN** the advertising data carries a valid base advertisement within the legacy limits
- **AND** the full 26-byte MCF payload is placed in the BlueZ scan response
- **AND** the scan response omits Flags AD and its full manufacturer AD entry stays within 31 bytes (30 bytes including the 4-byte header)

##### Scenario: Scan response unsupported falls back to base payload

- **GIVEN** the adapter supports neither extended advertising nor scan response and the full payload cannot fit legacy advertising
- **WHEN** the advertiser cannot place the full payload
- **THEN** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

##### Scenario: Scan response rejected falls back to base payload

- **GIVEN** the advertiser attempts scan response delivery with the full payload
- **WHEN** BlueZ rejects the scan response registration
- **THEN** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

#### 2.3 FR-044: Retry scope for registration failures

**Statement:** The advertiser SHALL retry registration with backoff only for transient registration collisions and SHALL NOT retry payload-size or capability rejections in a loop.

**Traces to:** UR-013
**Priority:** Must

##### Scenario: Transient collision retries with backoff

- **GIVEN** BlueZ rejects registration with a transient registration collision
- **WHEN** the advertiser processes the failure
- **THEN** it retries registration with backoff under the existing retry policy

##### Scenario: Payload-size rejection does not loop

- **GIVEN** a registration is rejected for payload size
- **WHEN** the advertiser processes the rejection
- **THEN** it does not enter a backoff retry loop
- **AND** it advances to the next supported carrier in FR-043 order, ending at the base-payload fallback

##### Scenario: Scan response capability rejection advances to fallback

- **GIVEN** the advertiser attempts scan response delivery with the full payload
- **WHEN** BlueZ rejects the scan response registration because scan response is unsupported
- **THEN** it does not enter a backoff retry loop
- **AND** it advances to the base-payload fallback in FR-043 order with a warning

#### 2.4 FR-045: Existing type-1 and type-3 parsing unchanged

**Statement:** The manufacturer-data parser SHALL keep existing type-1 and type-3 parsing unchanged.

**Traces to:** UR-013
**Priority:** Must

##### Scenario: Type-1 parsing unchanged

- **GIVEN** a type-1 manufacturer-data advertisement
- **WHEN** the parser processes it
- **THEN** the parsed result matches the pre-change type-1 behavior

##### Scenario: Type-3 parsing unchanged

- **GIVEN** a type-3 manufacturer-data advertisement
- **WHEN** the parser processes it
- **THEN** the parsed result matches the pre-change type-3 behavior

##### Scenario: Parsing unaffected by advertisement carrier

- **GIVEN** the full MCF payload delivered through extended advertising or a scan response
- **WHEN** the parser processes the payload
- **THEN** type-1 and type-3 record semantics remain unchanged

#### 2.5 FR-046: Documentation of strategy and limits

**Statement:** README and protocol documentation SHALL describe the capability-aware advertising strategy, the 31-byte legacy advertising limit, the 24-byte legacy manufacturer payload limit with Flags present, the scan response budget (omits Flags AD; 26-byte payload plus 4-byte manufacturer AD header equals 30 bytes, within 31 bytes), and the base-payload fallback warning.

**Traces to:** UR-013
**Priority:** Must

##### Scenario: Protocol documentation records strategy and limits

- **GIVEN** a contributor reads the protocol documentation
- **WHEN** they inspect the BLE advertisement section
- **THEN** it states the 31-byte legacy advertising limit, the 24-byte legacy manufacturer payload limit with Flags present, the scan response Flags AD omission and 30-byte manufacturer AD entry within 31 bytes, and the extended, scan response, and base-payload fallback order

##### Scenario: README explains fallback warning

- **GIVEN** a user reads the README troubleshooting or advertisement notes
- **WHEN** they encounter the base-payload fallback warning
- **THEN** the README explains that the 22-byte base payload is registered because the full payload could not be carried

### 3. Non-functional requirements

#### 3.1 Compatibility

| ID | Requirement | Traces to | Metric |
|----|-------------|-----------|--------|
| NFR-011 | The capability-aware advertiser SHALL operate across BlueZ 5.83 or newer adapter capability profiles, including adapters with neither extended advertising nor scan response support, keeping a valid base advertisement within legacy limits in every profile. | UR-013, BR-009 | Adapter capability profile test matrix |

### 4. Scope

#### In scope (system behaviors)

- Adapter capability query before registration and legacy size enforcement, including the scan response omits-Flags-AD and 31-byte entry budget.
- Extended advertising, BlueZ scan response, and 22-byte base-payload fallback selection with warning.
- Retry scope limited to transient registration collisions.
- Unchanged type-1 and type-3 parser behavior.
- Documentation of strategy and byte limits in later steps.

#### Out of scope (system exclusions)

| Excluded item | Reason | Deferred to |
|---------------|--------|-------------|
| Claiming hardware verification for issue #23 or merged open-issues fixes | No hardware verification run is in scope | Hardware verification run |
| Executing physical adapter capability verification | Hardware-only verification remains unverified until run on hardware | Hardware verification run |
| Phone-side protocol behavior | Samsung's protocol is fixed | Never |
| README and protocol doc edits in this requirements step | This step writes delta requirements only | Later plan steps |

### 5. Planned baseline requirement amendments

These baseline requirements are extended by the delta. The baseline FR-015 amendment and affected transport-spec wording land in a later documentation/spec step; this table records the intended change only and does not claim the baseline documents or transport spec are already amended.

| Baseline ID | Planned amendment (lands in a later documentation/spec step) |
|-------------|-----------|
| FR-015 | Advertiser registration retry with backoff applies only to transient registration collisions; payload-size and capability rejections advance to the next carrier in FR-043 order instead of retrying.

### 6. Traceability matrix

| BR | UR | FR | NFR | Status |
|----|----|----|-----|--------|
| BR-009 | UR-013 | FR-042, FR-043, FR-044, FR-045, FR-046 | NFR-011 | Draft |

Orphans: none. Dead ends: none.

### 7. Glossary

| Term | Definition |
|------|-----------|
| legacy advertising data | Advertising data limited to 31 bytes total including Flags AD and manufacturer AD overhead |
| legacy manufacturer payload | Single manufacturer-data payload limited to 24 bytes when Flags AD is present |
| base payload | The 22-byte Samsung MCF manufacturer-data payload |
| full MCF payload | The 26-byte payload including the connected Buds type-3 record |
| scan response | BlueZ response data omitting Flags AD and carrying the full MCF payload in a manufacturer AD entry within 31 bytes (30 bytes including the 4-byte manufacturer AD header) while a valid base advertisement stays in advertising data |
| extended advertising | Adapter capability carrying the full MCF payload without the legacy limit |
| base-payload fallback | Registration of the 22-byte base payload with a warning when scan response is unsupported or rejected |

### 8. Revision history

| Version | Date | Author | Changes |
|---------|------|--------|---------|
| 1.0 | 2026-12-21 | [Author] | Initial delta functional and non-functional requirements for GitHub issue #23 |
