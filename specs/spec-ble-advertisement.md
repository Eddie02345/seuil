# spec-ble-advertisement

## Metadata

| Field | Value |
|---|---|
| **Feature** | Capability-aware BLE advertisement budget, carrier selection, and base-payload fallback |
| **Parent feature** | spec-transport-lifecycle-hardening.md |
| **Sub-features** | None |
| **Requirement refs** | BR-009, UR-013, FR-042, FR-043, FR-044, FR-045, FR-046, NFR-011 |
| **Feature type** | Architecture |
| **Status** | Draft |

Status values: Draft, Review, Approved, Implemented.

## Description

This specification covers GitHub issue #23: the 22-byte Samsung MCF base
manufacturer-data payload registers on adapters with a legacy advertising
limit, while adding the connected Buds type-3 record makes the manufacturer
payload 26 bytes and the legacy advertising packet 33 bytes with Flags AD and
manufacturer AD overhead, exceeding the 31-byte legacy limit and causing BlueZ
registration failures and retry loops. The advertiser becomes capability-aware:
it queries adapter advertising capabilities before registration, enforces the
legacy and scan response byte budgets, selects extended advertising, BlueZ scan
response, or the 22-byte base-payload fallback in FR-043 order, retries with
backoff only transient registration collisions, keeps existing type-1 and
type-3 parsing unchanged, and emits credential-free, payload-free warnings.
Requirement sources: `docs/requirements/BRD-seuil-ble-advertisement.md`,
`docs/requirements/URD-seuil-ble-advertisement.md`, and
`docs/requirements/FR-NFR-seuil-ble-advertisement.md` (BR-009, UR-013, FR-042
to FR-046, NFR-011). Decision record:
`docs/decisions/007-ble-advertisement-budget.md`.

This step updates `docs/PROTOCOL_SPEC.md` section 2.12 and adds the numbered
decision record. The README update lands in a later documentation step. The
planned baseline FR-015 amendment and affected transport-spec wording also land
in a later documentation/spec step; this spec records the intended change and
does not claim those baseline documents are already amended.

BlueZ 5.83 experimental interface assumption `[NEEDS VALIDATION]`: the external
BlueZ LEAdvertisement D-Bus interface documentation describes
`org.bluez.LEAdvertisement1` properties `ScanResponseManufacturerData` and
`SecondaryChannel`, but their availability and behavior on BlueZ 5.83 are not
verified by any repository capture. The repository note at
`daemon/src/ble/mod.rs:1596-1597` records that BlueZ's D-Bus advertisement
object has no scan-response field and that callers that split an extended
payload publish it through their own transport.

The advertiser uses an explicit support-confirmation predicate before selecting
an experimental carrier: the capability probe must confirm from the installed
BlueZ interface/version check that the property is supported and enforced, and
the predicate result is recorded in the capability profile. D-Bus acceptance
of a property on a client-provided `org.bluez.LEAdvertisement1` object is not
treated as confirmation because BlueZ can ignore an unknown property silently.
There is no post-registration detection of silent ignoring. If the predicate
cannot confirm support, the experimental carrier is unavailable and carrier
selection continues in FR-043 order, ending at the 22-byte base-payload
fallback with warning. Because BlueZ 5.83 availability is `[NEEDS VALIDATION]`,
an unverified stack defaults to the 22-byte base fallback (SCN-033).

## Components

| Component | Responsibility | Owns data | Technology |
|---|---|---|---|
| Advertiser | Owns advertisement registration lifecycle, queries capabilities before the first registration attempt, builds outgoing frames, orders carrier attempts, and fails or falls back without an oversize legacy submission | Adapter capability profile, selected carrier, active registration | Rust, `bluer` Advertisement for base legacy registration and `zbus` 5 custom `org.bluez.LEAdvertisement1` D-Bus object for experimental `ScanResponseManufacturerData` and `SecondaryChannel` properties |
| Capability probe | Reads `org.bluez.LEAdvertisingManager1` on the adapter object `/org/bluez/hciN` before registration: `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) and `SupportedSecondaryChannels`. Extended advertising is treated as available when `MaxAdvLen` reports capacity above the 31-byte legacy limit, `SupportedSecondaryChannels` is non-empty, and the support-confirmation predicate confirms experimental `SecondaryChannel` support; scan response is treated as available when `MaxScnRspLen` is at least 30 bytes and the support-confirmation predicate confirms experimental `ScanResponseManufacturerData` support. The predicate runs before registration and is recorded in the capability profile; `RegisterAdvertisement` acceptance alone is not confirmation. BlueZ 5.83 availability and behavior of the experimental properties are an unverified assumption `[NEEDS VALIDATION]` from external BlueZ LEAdvertisement D-Bus interface documentation, so unconfirmed support selects the 22-byte base fallback. Re-reads after adapter reset or power-on. | Cached capability profile (extended advertising, scan response support, predicate results) | BlueZ D-Bus `org.bluez.LEAdvertisingManager1` on `/org/bluez/hciN` (`zbus` 5 / `bluer`) |
| Payload budget validator | Computes Flags AD and manufacturer AD overhead, enforces the 31-byte legacy total, 24-byte legacy manufacturer payload with Flags present, and 31-byte scan response manufacturer AD entry without Flags AD | Byte budget result for each candidate payload | Rust |
| Carrier selector | Chooses extended advertising, BlueZ scan response, or the 22-byte base-payload fallback in FR-043 order and advances on payload-size or capability rejection | Selected carrier and fallback reason | Rust |
| Manufacturer-data parser | Keeps existing type-1 device-context and type-3 advertisement-descriptor parsing unchanged regardless of carrier | Parsed device context and advertisement descriptor | Rust, existing parser |
| Warning and error observer | Emits fallback warnings and registration errors naming carrier, budget, and reason while excluding credentials, account secrets, and raw payload bytes | Redacted warning and error records | Rust tracing/log |

## Component boundaries

| Boundary | What crosses it | Protocol | Auth |
|---|---|---|---|
| Advertiser to BlueZ adapter | Capability read of `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) and `SupportedSecondaryChannels`, plus registration calls `RegisterAdvertisement` and `UnregisterAdvertisement` | D-Bus `org.bluez.LEAdvertisingManager1` on adapter object `/org/bluez/hciN` | Local system D-Bus |
| Carrier selector to payload budget validator | Candidate payload framing and byte budget result | In-process call | None |
| Advertiser to BlueZ scan response | Custom `org.bluez.LEAdvertisement1` object exposing `ManufacturerData` for the base advertisement and experimental `ScanResponseManufacturerData` for the full payload, registered through `org.bluez.LEAdvertisingManager1.RegisterAdvertisement`; extended advertising uses experimental `SecondaryChannel` from `SupportedSecondaryChannels`. BlueZ 5.83 property availability is an unverified assumption `[NEEDS VALIDATION]` from external BlueZ LEAdvertisement D-Bus interface documentation; `daemon/src/ble/mod.rs:1596-1597` records no scan-response field on the current BlueZ D-Bus advertisement path. The carrier is selected only when the support-confirmation predicate confirms support; if support is unconfirmed or registration is rejected, the advertiser classifies capability rejection or unavailability and falls back (SCN-033 default path). | D-Bus `org.bluez.LEAdvertisement1` via `org.bluez.LEAdvertisingManager1` | Local system D-Bus |
| Advertiser to manufacturer-data parser | Incoming manufacturer data for unchanged type-1 and type-3 parsing | In-process call | None |
| Warning and error observer to logs and diagnostics | Redacted fallback and rejection records | Log and diagnostics output | None |

## Data flow

The start-to-end flow below covers capability query and the support-confirmation
predicate, legacy and scan response byte-budget validation, carrier selection
in FR-043 order, registration result classification including adapter-not-ready,
transient-collision backoff, carrier advancement, and the base-payload fallback
with warning.

```mermaid
flowchart TD
  START(["Registration requested"]) --> CAP["Query org.bluez.LEAdvertisingManager1 on /org/bluez/hciN: SupportedCapabilities MaxAdvLen MaxScnRspLen and SupportedSecondaryChannels"]
  CAP --> CAPOK{"Capability query succeeded?"}
  CAPOK -->|no| CONSERV["Conservative profile: extended advertising unavailable, scan response unavailable; log capability warning"]
  CAPOK -->|yes| PAYLOAD{"Full 26-byte MCF payload present?"}
  PAYLOAD -->|no: 22-byte base| BG1{"Base guard: 3 Flags + 4 header + 22 = 29 <= 31, payload 22 <= 24"}
  BG1 -->|pass| LEGACY["Submit valid legacy base advertisement"]
  BG1 -->|fail| LOCALREJ["Reject locally; never submit oversize legacy payload"]
  PAYLOAD -->|yes| EXT{"Extended confirmed: MaxAdvLen above 31, SupportedSecondaryChannels non-empty, and support-confirmation predicate true?"}
  EXT -->|yes| SUBEXT["Register extended advertising with full 26-byte MCF payload via LEAdvertisement1 SecondaryChannel"]
  EXT -->|no| SR{"Scan response confirmed: MaxScnRspLen >= 30 and support-confirmation predicate true?"}
  SR -->|yes| SRGUARD{"Scan guard: base 29 <= 31 and scan response entry 30 <= 31, no Flags AD"}
  SRGUARD -->|pass| SUBSR["Register base advertisement and scan response with full 26-byte payload via LEAdvertisement1 ScanResponseManufacturerData"]
  SRGUARD -->|fail| BG2
  SR -->|no| BG2{"Base fallback guard: 3 Flags + 4 header + 22 = 29 <= 31, payload 22 <= 24"}
  CONSERV --> BG2
  BG2 -->|pass| FALLBACK["Register 22-byte base payload within legacy limits; emit fallback warning"]
  BG2 -->|fail| LOCALREJ
  SUBEXT --> RESULT{"BlueZ registration result"}
  SUBSR --> RESULT
  LEGACY --> RESULT
  FALLBACK --> RESULT
  RESULT -->|accepted| ACTIVE(["Advertisement active"])
  RESULT -->|AlreadyExists or InProgress: transient collision| BACKOFF["Retry with backoff under existing retry policy"]
  BACKOFF --> RESULT
  RESULT -->|NotReady: adapter not ready| NOTREADY(["Report adapter-not-ready failure without advancing carrier or backoff retry; lifecycle re-registers after power-on"])
  RESULT -->|payload-size, capability, or unknown rejection| ADVANCE{"Next untried carrier in FR-043 order?"}
  ADVANCE -->|just rejected extended; scan response untried and confirmed| SRGUARD
  ADVANCE -->|scan response unconfirmed or just rejected; base fallback untried| BG2
  ADVANCE -->|no untried carrier remains| FAILED(["Report registration failure naming rejected carrier and class; no retry loop"])
  LOCALREJ --> FAILED
```

### Requirement: Capability query and legacy size enforcement

The advertiser SHALL query the adapter's advertising capabilities from the BlueZ `org.bluez.LEAdvertisingManager1` interface on the adapter object (`/org/bluez/hciN`), reading `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`), `SupportedSecondaryChannels`, and the recorded support-confirmation predicate results for the experimental `ScanResponseManufacturerData` and `SecondaryChannel` properties, before registration and enforce the legacy byte budgets before every submission: at most 31 bytes total legacy advertising data including Flags AD and manufacturer AD overhead, at most 24 bytes for a single legacy manufacturer payload when Flags AD is present, and scan response data that omits Flags AD with its full manufacturer AD entry at most 31 bytes (26 payload bytes plus the 4-byte manufacturer AD header equals 30 bytes).

#### Scenario SCN-001: Capability query precedes registration

- **GIVEN** the advertiser has not yet queried adapter advertising capabilities
- **WHEN** the advertiser begins registration
- **THEN** it queries `org.bluez.LEAdvertisingManager1` on the adapter object `/org/bluez/hciN` for `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) and `SupportedSecondaryChannels` and records the support-confirmation predicate result before the first registration attempt

#### Scenario SCN-002: 22-byte base payload fits legacy advertising

- **GIVEN** the 22-byte Samsung MCF base payload and an adapter with a 31-byte legacy limit
- **WHEN** the advertiser builds the legacy payload
- **THEN** the total legacy advertising data is 29 bytes (3 Flags AD + 4 manufacturer AD header + 22 payload) and stays at most 31 bytes
- **AND** the manufacturer payload is 22 bytes and stays at most 24 bytes with Flags AD present
- **AND** registration proceeds

#### Scenario SCN-003: Full 26-byte payload is never submitted as legacy

- **GIVEN** the 26-byte MCF payload and an adapter with a 31-byte legacy limit
- **WHEN** the legacy manufacturer payload would be 26 bytes, exceeding the 24-byte limit with Flags AD present (33 bytes total legacy advertising data)
- **THEN** the advertiser does not submit the oversize legacy payload to BlueZ
- **AND** it selects a supported carrier or the base-payload fallback instead

#### Scenario SCN-004: Exact legacy boundary accepted

- **GIVEN** legacy advertising data of exactly 31 bytes total including Flags AD and manufacturer AD overhead and a manufacturer payload of exactly 24 bytes with Flags AD present
- **WHEN** the capability and budget check evaluates the payload
- **THEN** the payload is treated as within the legacy limit

#### Scenario SCN-005: Legacy boundary exceeded is rejected before submission

- **GIVEN** legacy advertising data of 32 bytes total including Flags AD and manufacturer AD overhead or a 25-byte manufacturer payload with Flags AD present
- **WHEN** the capability and budget check evaluates the payload
- **THEN** the payload is rejected as oversize
- **AND** no legacy registration attempt is submitted to BlueZ

#### Scenario SCN-006: Scan response omits Flags AD and fits its 31-byte entry

- **GIVEN** the full 26-byte MCF payload delivered through a BlueZ scan response
- **WHEN** the advertiser builds the scan response data
- **THEN** the scan response omits Flags AD
- **AND** its full manufacturer AD entry is 30 bytes (26-byte payload plus 4-byte manufacturer AD header)
- **AND** the scan response entry stays within the 31-byte limit

#### Scenario SCN-007: Scan response exact boundary accepted

- **GIVEN** a scan response manufacturer AD entry of exactly 31 bytes (27-byte payload plus 4-byte manufacturer AD header) and no Flags AD
- **WHEN** the budget check evaluates the scan response data
- **THEN** the entry is treated as within the 31-byte limit

#### Scenario SCN-008: Scan response entry over limit is rejected

- **GIVEN** a scan response manufacturer AD entry of 32 bytes (28-byte payload plus 4-byte manufacturer AD header)
- **WHEN** the budget check evaluates the scan response data
- **THEN** the entry is rejected as oversize
- **AND** the advertiser does not submit the oversize scan response entry to BlueZ

### Requirement: Advertisement carrier selection and fallback

The carrier selector SHALL choose the advertisement strategy in this order: extended advertising carrying the full 26-byte MCF payload when the adapter supports it, registered through `org.bluez.LEAdvertisement1` with the experimental `SecondaryChannel` property only when the support-confirmation predicate confirms support; otherwise a valid legacy base advertisement within legacy limits with the full 26-byte payload placed in a BlueZ scan response via the experimental `ScanResponseManufacturerData` property only when scan response is supported and the support-confirmation predicate confirms support; otherwise the 22-byte base payload registered within legacy limits with a warning naming the fallback when scan response is unsupported, support is unconfirmed, or registration is rejected.

#### Scenario SCN-009: Extended advertising used when available

- **GIVEN** the adapter supports extended advertising (`MaxAdvLen` reports capacity above 31 bytes and `SupportedSecondaryChannels` is non-empty) and the full MCF payload is 26 bytes
- **WHEN** the advertiser registers the advertisement
- **THEN** the full 26-byte MCF payload is carried in extended advertising through `org.bluez.LEAdvertisement1` with `SecondaryChannel` from `SupportedSecondaryChannels` when the support-confirmation predicate confirms the BlueZ 5.83 experimental property (`[NEEDS VALIDATION]`; unconfirmed or rejected falls back per SCN-033 or base-payload fallback)
- **AND** the advertiser does not depend on scan response

#### Scenario SCN-010: Extended advertising preferred when both carriers are available

- **GIVEN** the adapter supports both extended advertising and scan response and the full MCF payload is 26 bytes
- **WHEN** the carrier selector chooses a strategy
- **THEN** extended advertising is selected
- **AND** no scan response registration is attempted

#### Scenario SCN-011: Scan response carries full payload with valid base advertisement

- **GIVEN** the adapter does not support extended advertising, supports scan response (`MaxScnRspLen >= 30` and experimental `ScanResponseManufacturerData` accepted), and legacy advertising cannot fit the full 26-byte payload
- **WHEN** the advertiser registers the advertisement
- **THEN** the advertising data carries a valid base advertisement within the legacy limits through `ManufacturerData`
- **AND** the full 26-byte MCF payload is placed in the BlueZ scan response through `org.bluez.LEAdvertisement1` property `ScanResponseManufacturerData` registered by `org.bluez.LEAdvertisingManager1.RegisterAdvertisement` only when the support-confirmation predicate confirms experimental property support (`[NEEDS VALIDATION]` for BlueZ 5.83 availability; SCN-033 fallback is the default when unconfirmed or rejected)
- **AND** the scan response omits Flags AD and its full manufacturer AD entry stays within 31 bytes (30 bytes including the 4-byte header)

#### Scenario SCN-012: Scan response unsupported falls back to base payload

- **GIVEN** the adapter supports neither extended advertising nor scan response (`MaxScnRspLen` below 30 or the support-confirmation predicate cannot confirm experimental `ScanResponseManufacturerData` support) and the full payload cannot fit legacy advertising
- **WHEN** the advertiser cannot place the full payload
- **THEN** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

#### Scenario SCN-013: Scan response rejected falls back to base payload

- **GIVEN** the advertiser attempts scan response delivery with the full payload
- **WHEN** BlueZ rejects the scan response registration
- **THEN** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

#### Scenario SCN-014: Base-payload fallback stays within legacy limits

- **GIVEN** the advertiser selects the 22-byte base-payload fallback
- **WHEN** it registers the legacy advertisement
- **THEN** the legacy advertising data is 29 bytes total including Flags AD and manufacturer AD overhead
- **AND** the manufacturer payload is 22 bytes with Flags AD present
- **AND** both stay within the 31-byte total and 24-byte manufacturer payload limits

#### Scenario SCN-033: Experimental scan response support unconfirmed or rejected falls back to base payload

- **GIVEN** the adapter reports `MaxScnRspLen` at least 30 bytes, but the support-confirmation predicate cannot confirm experimental `ScanResponseManufacturerData` support on the installed BlueZ (`[NEEDS VALIDATION]` for BlueZ 5.83 availability from external BlueZ LEAdvertisement D-Bus interface documentation), or a confirmed property is rejected by `org.bluez.LEAdvertisingManager1.RegisterAdvertisement`
- **WHEN** the advertiser selects the carrier with the full payload
- **THEN** unconfirmed support treats scan response as unavailable without attempting the custom property, and a rejected confirmed property is classified as capability rejection
- **AND** it does not enter a backoff retry loop
- **AND** it registers the 22-byte base payload within legacy limits and emits a warning naming the fallback
- **AND** this fallback is the default path for the custom-object scan response carrier because D-Bus acceptance alone cannot confirm support

### Requirement: Retry scope for registration failures

The advertiser SHALL retry registration with backoff only for transient registration collisions (`org.bluez.Error.AlreadyExists` or `org.bluez.Error.InProgress`), advance to the next untried carrier in FR-043 order without a backoff retry loop for payload-size or capability rejections, with unknown errors (including `org.bluez.Error.Failed`) classified as `unknown`, and report adapter-not-ready (`org.bluez.Error.NotReady`) failure without advancing carriers, ending at the 22-byte base-payload fallback.

Registration outcomes map BlueZ and D-Bus conditions as follows. The current `register_with_backoff` loop at `daemon/src/ble/mod.rs:1336-1340` retries every error; it is classification-aware under this contract:

| Outcome class | BlueZ or D-Bus condition | Handling |
|---|---|---|
| transient registration collision | `org.bluez.Error.AlreadyExists` (advertisement object already registered) or `org.bluez.Error.InProgress` | Retry with backoff under the existing retry policy |
| payload-size rejection (local) | Candidate exceeds 31-byte legacy total, 24-byte legacy manufacturer payload with Flags present, or 31-byte scan response manufacturer AD entry | Do not submit to BlueZ; advance to next untried carrier |
| payload-size rejection (BlueZ) | `org.bluez.Error.InvalidArguments` on registration of a legacy advertisement candidate without experimental `ScanResponseManufacturerData` or `SecondaryChannel` properties | Do not retry; advance to next untried carrier |
| capability rejection | `org.bluez.Error.NotSupported`, `org.bluez.Error.NotPermitted`, or `org.bluez.Error.InvalidArguments`/`org.freedesktop.DBus.Error.InvalidArgs` for a registration that includes experimental `ScanResponseManufacturerData` or `SecondaryChannel` property, or adapter capability (`MaxAdvLen`, `MaxScnRspLen`, `SupportedSecondaryChannels`) insufficient | Do not retry; advance to next untried carrier in FR-043 order |
| adapter not ready | `org.bluez.Error.NotReady` | Do not backoff retry and do not advance carriers; report failure naming the carrier and adapter-not-ready class; lifecycle re-registers after power-on |
| unknown | any other D-Bus error, including `org.bluez.Error.Failed` | Do not backoff retry; record as `unknown`, advance once to next untried carrier, report failure naming final carrier and `unknown` when none remains |

Error classification uses the D-Bus error name and property/registration context only and never matches error message text or inspects or logs raw payload bytes. `[INFERRED]` for error-name mapping.

#### Scenario SCN-015: Transient collision retries with backoff

- **GIVEN** BlueZ rejects registration with a transient registration collision
- **WHEN** the advertiser processes the failure
- **THEN** it retries registration with backoff under the existing retry policy

#### Scenario SCN-016: Payload-size rejection does not loop

- **GIVEN** a registration is rejected for payload size
- **WHEN** the advertiser processes the rejection
- **THEN** it does not enter a backoff retry loop
- **AND** it advances to the next supported carrier in FR-043 order
- **AND** the order ends at the 22-byte base-payload fallback

#### Scenario SCN-017: Scan response capability rejection advances to fallback

- **GIVEN** the advertiser attempts scan response delivery with the full payload
- **WHEN** BlueZ rejects the scan response registration because scan response is unsupported (`org.bluez.Error.NotSupported`, `org.bluez.Error.NotPermitted`, or `ScanResponseManufacturerData` property rejection)
- **THEN** the advertiser does not enter a backoff retry loop
- **AND** it advances to the base-payload fallback in FR-043 order with a warning

#### Scenario SCN-018: Extended capability rejection advances in carrier order

- **GIVEN** the advertiser attempts extended advertising with the full payload
- **WHEN** BlueZ rejects the extended registration for a capability or payload-size reason, including an unavailable or rejected experimental `SecondaryChannel` property
- **THEN** the advertiser does not enter a backoff retry loop
- **AND** it advances to scan response when supported, otherwise to the base-payload fallback with a warning

#### Scenario SCN-019: All carriers rejected reports failure without a retry loop

- **GIVEN** extended advertising and scan response are unavailable or rejected and the base-payload fallback is rejected
- **WHEN** the advertiser exhausts the carrier order
- **THEN** it reports registration failure naming the final carrier and rejection class
- **AND** it does not submit an oversize legacy payload or start a backoff retry loop

#### Scenario SCN-034: BlueZ registration errors map to outcome classes

- **GIVEN** BlueZ returns a D-Bus registration error
- **WHEN** the advertiser classifies the result before retry
- **THEN** `org.bluez.Error.AlreadyExists` and `org.bluez.Error.InProgress` map to transient registration collision
- **AND** `org.bluez.Error.InvalidArguments` on a legacy candidate without experimental properties maps to payload-size rejection
- **AND** `org.bluez.Error.NotSupported`, `org.bluez.Error.NotPermitted`, and `org.bluez.Error.InvalidArguments` on a registration with experimental `ScanResponseManufacturerData` or `SecondaryChannel` property map to capability rejection
- **AND** `org.bluez.Error.Failed` maps to `unknown`
- **AND** `org.bluez.Error.NotReady` maps to adapter-not-ready failure without a backoff retry and without advancing carriers

#### Scenario SCN-035: Unknown registration error does not enter backoff loop

- **GIVEN** BlueZ returns an unrecognized D-Bus error or `org.bluez.Error.Failed`
- **WHEN** the advertiser processes the rejection
- **THEN** it records the outcome class as `unknown` and does not enter a backoff retry loop
- **AND** it advances at most once to the next untried carrier in FR-043 order
- **AND** it reports registration failure naming the final carrier and `unknown` class when no untried carrier remains

### Requirement: Manufacturer-data parsing compatibility

The manufacturer-data parser SHALL keep existing type-1 and type-3 parsing unchanged regardless of which supported carrier delivered the payload.

#### Scenario SCN-020: Type-1 parsing unchanged

- **GIVEN** a type-1 manufacturer-data advertisement
- **WHEN** the parser processes it
- **THEN** the parsed result matches the pre-change type-1 behavior

#### Scenario SCN-021: Type-3 parsing unchanged

- **GIVEN** a type-3 manufacturer-data advertisement
- **WHEN** the parser processes it
- **THEN** the parsed result matches the pre-change type-3 behavior

#### Scenario SCN-022: Parsing unaffected by advertisement carrier

- **GIVEN** the full 26-byte MCF payload delivered through extended advertising or a BlueZ scan response
- **WHEN** the parser processes the payload
- **THEN** type-1 and type-3 record semantics remain unchanged
- **AND** existing verified parser mappings in `docs/PROTOCOL_SPEC.md` remain in force

### Requirement: Documentation of strategy, budgets, and fallback warning

The documentation SHALL record the capability-aware advertising strategy, the 31-byte legacy advertising limit, the 24-byte legacy manufacturer payload limit with Flags AD present, the scan response budget (Flags AD omitted; 26-byte payload plus 4-byte manufacturer AD header equals 30 bytes, within 31 bytes), outgoing advertisement composition, and the base-payload fallback warning, with the protocol notes updated in this step and the README explanation landing in a later documentation step.

#### Scenario SCN-023: Protocol documentation records strategy, composition, and limits

- **GIVEN** a contributor reads `docs/PROTOCOL_SPEC.md` section 2.12
- **WHEN** they inspect the BLE advertisement section
- **THEN** it states outgoing advertisement composition, the 31-byte legacy advertising limit, the 24-byte legacy manufacturer payload limit with Flags AD present, the scan response Flags AD omission and 30-byte manufacturer AD entry within 31 bytes
- **AND** it states the extended, scan response, and base-payload fallback order and the fallback warning

#### Scenario SCN-024: README explains fallback warning

- **GIVEN** a user reads the README troubleshooting or advertisement notes in the later documentation step
- **WHEN** they encounter the base-payload fallback warning
- **THEN** the README explains that the 22-byte base payload is registered because the full payload could not be carried
- **AND** this step records the README update as deferred

### Requirement: Adapter capability profile compatibility

The capability-aware advertiser SHALL operate across BlueZ 5.83 or newer adapter capability profiles, including adapters with neither extended advertising nor scan response support, keeping a valid base advertisement within legacy limits in every profile.

#### Scenario SCN-025: Extended-capable profile uses preferred carrier

- **GIVEN** a BlueZ 5.83 or newer adapter profile that confirms extended advertising (`SupportedCapabilities.MaxAdvLen` above 31 bytes, non-empty `SupportedSecondaryChannels`, and support-confirmation predicate true for experimental `SecondaryChannel`; `[NEEDS VALIDATION]` for BlueZ 5.83 availability)
- **WHEN** the advertiser registers the full 26-byte payload
- **THEN** the full payload is carried in extended advertising through `org.bluez.LEAdvertisement1` with `SecondaryChannel`
- **AND** the advertisement registers without depending on scan response

#### Scenario SCN-026: Scan-response-only profile keeps a valid base advertisement

- **GIVEN** a BlueZ 5.83 or newer adapter profile with scan response but no extended advertising (`SupportedCapabilities.MaxScnRspLen >= 30`, `SupportedSecondaryChannels` empty, and support-confirmation predicate true for experimental `ScanResponseManufacturerData`; `[NEEDS VALIDATION]` for BlueZ 5.83 availability)
- **WHEN** the advertiser registers the full 26-byte payload
- **THEN** the base advertisement stays valid within legacy limits
- **AND** the scan response carries the full payload through `ScanResponseManufacturerData` within its 31-byte entry when the support-confirmation predicate is true; otherwise SCN-033 base-payload fallback applies

#### Scenario SCN-027: Profile with neither capability registers valid base advertisement with warning

- **GIVEN** a BlueZ 5.83 or newer adapter profile with neither extended advertising nor scan response support
- **WHEN** the advertiser registers the advertisement
- **THEN** the 22-byte base payload is registered within legacy limits
- **AND** a fallback warning is emitted

#### Scenario SCN-028: Capability query failure uses conservative profile

- **GIVEN** the advertiser cannot read adapter advertising capabilities before registration
- **WHEN** it begins registration
- **THEN** it treats extended advertising and scan response as unavailable
- **AND** it registers the 22-byte base payload within legacy limits with a warning
- **AND** it does not submit an oversize legacy payload

#### Scenario SCN-029: BlueZ 5.83 minimum runtime compatibility

- **GIVEN** BlueZ 5.83 adapter capability responses from `org.bluez.LEAdvertisingManager1` on `/org/bluez/hciN` with `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`), `SupportedSecondaryChannels`, and support-confirmation predicate results for experimental `ScanResponseManufacturerData`/`SecondaryChannel`
- **WHEN** the capability probe reads advertising capabilities
- **THEN** the advertiser interprets the profile without relying on APIs newer than BlueZ 5.83
- **AND** experimental `ScanResponseManufacturerData` and `SecondaryChannel` support is `[NEEDS VALIDATION]`; when the support-confirmation predicate cannot confirm support, the advertiser does not select the experimental carrier and SCN-033 base-payload fallback applies
- **AND** selects a supported carrier or the base-payload fallback

### Requirement: Fallback warning and error observability

The advertiser SHALL emit an observable warning naming the base-payload fallback and its reason when scan response is unsupported or rejected or the capability query fails, with warning and registration-error records that name carrier and rejection class and exclude account credentials, tokens, certificates, and raw payload bytes.

#### Scenario SCN-030: Fallback warning names reason and carrier

- **GIVEN** the advertiser selects the base-payload fallback because scan response is unsupported, rejected, or the capability query failed
- **WHEN** the fallback is registered
- **THEN** an observable warning names the base-payload fallback, the reason, and the carrier

#### Scenario SCN-031: Warnings and errors exclude credentials and payload bytes

- **GIVEN** account credentials and a full 26-byte MCF payload are present while the advertiser logs fallback warnings or registration errors
- **WHEN** the warning or error output is inspected
- **THEN** no account key, token, certificate, account secret, or raw payload byte dump appears
- **AND** the record contains only carrier, byte budget, and rejection or fallback reason

#### Scenario SCN-032: Registration rejection error identifies carrier and class

- **GIVEN** a payload-size or capability rejection ends at the base-payload fallback or exhausts the carrier order
- **WHEN** the advertiser emits the error
- **THEN** the error names the final carrier and rejection class
- **AND** no backoff retry loop is started

## Topology

```mermaid
sequenceDiagram
  participant Life as Lifecycle supervisor
  participant Adv as Advertiser
  participant Cap as Capability probe
  participant Val as Payload budget validator
  participant Sel as Carrier selector
  participant Obj as Custom org.bluez.LEAdvertisement1 object (zbus 5)
  participant BlueZ as org.bluez.LEAdvertisingManager1 on /org/bluez/hciN
  participant Log as Warning and error observer
  Life->>Adv: registration requested
  Adv->>Cap: query adapter advertising capabilities
  Cap->>BlueZ: read SupportedCapabilities MaxAdvLen MaxScnRspLen and SupportedSecondaryChannels
  BlueZ-->>Cap: capability profile
  Cap->>Cap: evaluate support-confirmation predicate for experimental properties
  Cap-->>Adv: capability profile with predicate results
  Adv->>Val: validate candidate payloads against legacy and scan response budgets
  Val-->>Adv: budget pass or fail for each candidate
  Adv->>Sel: select carrier in FR-043 order
  Sel-->>Adv: carrier and fallback reason
  alt extended support confirmed
    Adv->>Obj: expose ManufacturerData full 26-byte payload and SecondaryChannel
    Adv->>BlueZ: RegisterAdvertisement object path
  else scan response support confirmed
    Adv->>Obj: expose base ManufacturerData and ScanResponseManufacturerData full 26-byte payload
    Adv->>BlueZ: RegisterAdvertisement object path
    Note over BlueZ: Scan response omits Flags AD; 30-byte manufacturer AD entry
  else extended or scan response support unconfirmed or rejected, or capability query failed
    Adv->>Obj: expose base 22-byte ManufacturerData
    Adv->>BlueZ: RegisterAdvertisement object path
    Adv->>Log: emit base-payload fallback warning
  end
  BlueZ-->>Adv: registration result
  alt accepted
    Adv-->>Life: advertisement active
  else AlreadyExists or InProgress
    Adv->>Adv: retry with backoff under existing policy
  else NotReady
    Adv->>Log: report adapter-not-ready failure without advancing carrier or backoff retry
  else payload-size, capability, or unknown rejection
    Adv->>Sel: advance to next untried carrier without backoff loop
  end
```

## Cloud boundaries

Not applicable: the system runs on one Linux host with a local BlueZ adapter.

## Failure modes

| Failure | Impact | Detection | Mitigation |
|---|---|---|---|
| 26-byte MCF payload submitted as legacy data (33 bytes total) | BlueZ registration failure and retry loop | Legacy budget check | Reject before submission; select extended, scan response, or base fallback |
| Capability query fails | Carrier support unknown | Capability probe result from `org.bluez.LEAdvertisingManager1` | Conservative profile, 22-byte base fallback with warning, no oversize submission |
| Experimental `ScanResponseManufacturerData` or `SecondaryChannel` support unconfirmed or rejected | Scan response or extended path cannot register | Support-confirmation predicate or `RegisterAdvertisement` error | Treat carrier as unavailable or capability rejection; advance to next untried carrier or base fallback with warning |
| Silent ignoring of an unknown experimental property | BlueZ accepts registration without carrying scan response | Prevented by support-confirmation predicate; no post-registration detection | Unconfirmed support never selects the experimental carrier and uses the 22-byte base fallback |
| Scan response unsupported | Full payload cannot ride scan response | `MaxScnRspLen` below 30 or support-confirmation predicate false | Register 22-byte base payload within legacy limits with warning |
| Scan response rejected | Registration failure loop risk | BlueZ registration result classification | Advance to base fallback without backoff retry |
| Extended advertising rejected | Full payload path unavailable | BlueZ registration result classification | Advance to scan response or base fallback without backoff retry |
| Unknown D-Bus registration error | Ambiguous retry behavior or retry loop | Error classification table | Record `unknown`, advance once to next untried carrier, never backoff retry |
| Adapter not ready (`org.bluez.Error.NotReady`) | Registration cannot proceed | Error classification table | Report adapter-not-ready failure without advancing carriers or backoff retry; lifecycle re-registers after power-on |
| 24-byte legacy manufacturer payload or 24-byte boundary miscomputed | Oversize legacy submission or valid payload rejected | Budget boundary tests | 31-byte total, 24-byte payload with Flags present, 30-byte scan response entry (31-byte boundary accepted) |
| Warning or error leaks credentials or payload bytes | Account or payload exposure in logs | Observability tests and log review | Records name carrier, budget, and reason only; exclude credentials and raw payload bytes |
| Type-1 or type-3 parser changed | Regression in device context or advertisement descriptor parsing | Existing parser tests | Parser untouched across carriers |

## Non-functional requirements addressed

| NFR | Target | How this architecture achieves it |
|---|---|---|
| NFR-011 | Operate across BlueZ 5.83 or newer adapter capability profiles, including neither extended advertising nor scan response, keeping a valid base advertisement within legacy limits in every profile | Capability query before registration, ordered carrier selection, conservative fallback on query failure, and the 22-byte base payload (29 bytes total, within 31 bytes) in every profile |

## Design decisions

| Decision | Options considered | Chosen | Rationale |
|---|---|---|---|
| Carrier order | Base fallback always; extended only; scan response only; extended then scan response then base fallback | Extended advertising, then BlueZ scan response, then 22-byte base payload fallback with warning | Delivers the full 26-byte payload where the adapter supports it and keeps a valid advertisement everywhere (docs/decisions/007-ble-advertisement-budget.md) |
| Legacy size enforcement | Submit and retry on BlueZ failure; pre-submit capability and budget check | Query capabilities before registration and never submit an oversize legacy payload | A 26-byte payload with Flags AD and manufacturer AD overhead is 33 bytes, over the 31-byte limit |
| Scan response composition | Include Flags AD; include full payload and let BlueZ decide | Omit Flags AD; 26-byte payload plus 4-byte header equals 30 bytes within 31 bytes; base advertisement stays valid | Scan response data omits Flags AD and fits the 31-byte entry while the base advertisement remains valid |
| Retry scope | Backoff for all registration failures; backoff only for transient collisions | Backoff retries only for transient registration collisions (`AlreadyExists`, `InProgress`); payload-size, capability, and unknown errors advance untried carriers or report failure, while adapter-not-ready reports failure without advancing carriers | Payload-size and capability rejections are deterministic and must advance carriers instead of looping; unknown errors never loop; advancing carriers cannot clear adapter-not-ready |
| BlueZ capability and scan response path | Assume `LEAdvertisingManager1` properties or bluer fields carry everything; probe `SupportedCapabilities`/`SupportedSecondaryChannels` and register custom `LEAdvertisement1` | Read `MaxAdvLen`, `MaxScnRspLen`, `SupportedSecondaryChannels`; require the support-confirmation predicate before attempting `ScanResponseManufacturerData` or `SecondaryChannel` through a `zbus` 5 custom `org.bluez.LEAdvertisement1` object; unconfirmed support selects the SCN-033 base fallback | External BlueZ LEAdvertisement D-Bus interface documentation lists these experimental properties, but BlueZ 5.83 availability and behavior are `[NEEDS VALIDATION]`; `RegisterAdvertisement` acceptance cannot confirm support because BlueZ can silently ignore an unknown property; repository note `daemon/src/ble/mod.rs:1596-1597` records no scan-response field on the BlueZ D-Bus advertisement path |
| Parser behavior | Update parser for new carriers; leave parser unchanged | Leave type-1 and type-3 parsing unchanged | Preserves existing verified parser mappings in `docs/PROTOCOL_SPEC.md` sections 2.5, 2.6, 2.9, and 2.11 |
| Observability | Log payload details; log redacted carrier and budget records | Emit fallback warnings and rejection errors with carrier, budget, and reason only | Operators see the fallback without credential or payload leakage |
| Baseline amendment | Amend baseline FR-015 and transport spec now; record planned change | Record the planned FR-015 amendment and transport-spec wording as landing in a later documentation/spec step | This step does not edit baseline requirement wording or the transport spec |

## Sub-feature breakdown

| Sub-feature | Spec file | Description |
|---|---|---|
| None | None | This spec is a delta under spec-transport-lifecycle-hardening.md |

## Error handling

| Error condition | Handling strategy | Outcome |
|---|---|---|
| Capability query fails before registration | Use conservative profile (no extended advertising, no scan response) and emit capability warning | 22-byte base payload registers within legacy limits; no oversize submission |
| Candidate legacy payload exceeds 31 bytes total or 24-byte manufacturer payload with Flags present | Reject before BlueZ submission and select next carrier in FR-043 order | No oversize legacy registration attempt |
| Candidate scan response manufacturer AD entry exceeds 31 bytes | Reject before BlueZ submission | No oversize scan response attempt |
| Scan response unsupported, support unconfirmed, or rejected | Advance to 22-byte base-payload fallback with warning | Valid legacy advertisement stays active; warning names reason |
| Extended advertising unsupported, support unconfirmed, or rejected | Advance to scan response when confirmed, otherwise base-payload fallback | Full payload delivered when scan response works; warning on fallback |
| Transient registration collision (`org.bluez.Error.AlreadyExists`, `org.bluez.Error.InProgress`) | Retry with backoff under the existing retry policy | Transient race recovers without changing carrier |
| Payload-size or capability rejection | Do not enter a backoff retry loop; advance to the next untried carrier in FR-043 order | Ends at base-payload fallback or final failure |
| Adapter not ready (`org.bluez.Error.NotReady`) | Do not backoff retry and do not advance carriers; report adapter-not-ready failure | Lifecycle re-registers after power-on |
| Unknown D-Bus registration error (including `org.bluez.Error.Failed`) | Classify `unknown`, advance once to next untried carrier, never backoff retry | Ends at base-payload fallback or final failure naming `unknown` |
| All carriers rejected | Report registration failure naming final carrier and rejection class | No oversize legacy submission and no retry loop |
| Warning or error record content | Emit carrier, byte budget, and reason only | No credentials, account secrets, certificates, tokens, or raw payload bytes |

## Events emitted

| Event name | Payload | Consumer(s) | When emitted |
|---|---|---|---|
| advertisement.capability | Capability profile flags from `org.bluez.LEAdvertisingManager1` (`MaxAdvLen`, `MaxScnRspLen`, `SupportedSecondaryChannels`) and experimental property availability | Advertiser state, logs | After capability query or capability query failure |
| advertisement.carrier.selected | Selected carrier (extended, scan_response, base_fallback) and reason | Logs, diagnostics | After carrier selection before registration |
| advertisement.fallback | Fallback reason (capability query failure, scan response unsupported, experimental `ScanResponseManufacturerData` unavailable, scan response rejected) and payload size in bytes | Logs, diagnostics | When the 22-byte base-payload fallback is selected |
| advertisement.registration | Carrier, outcome (accepted, transient_collision, payload_size_rejected, capability_rejected, adapter_not_ready, unknown), D-Bus error name, budget status | Logs, diagnostics | Each registration attempt result; no payload bytes or credentials |

## Events consumed

| Event name | Producer | Payload used | Handling |
|---|---|---|---|
| adapter.powered | Lifecycle supervisor | Adapter power state | Re-query capabilities after power-on or reset; tear down on power-off |
| advertisement.payload.updated | Advertiser payload builder | 22-byte base payload or 26-byte full MCF payload | Validate budget and select carrier; reject oversize legacy submission |
| registration.result | BlueZ `org.bluez.LEAdvertisingManager1` | D-Bus result or error name classified as accepted, transient collision (`AlreadyExists`, `InProgress`), payload-size rejection, capability rejection, adapter not ready, or unknown | Retry with backoff only for transient collision; advance untried carrier for size, capability, or unknown rejection; report adapter-not-ready without advancing carrier or backoff retry |

## Test criteria

### Implementation test criteria

| TC ID | Covers scenarios | Test |
|---|---|---|
| TC-001 | SCN-001 | Capability query ordering and interface path: reads `org.bluez.LEAdvertisingManager1` on `/org/bluez/hciN` for `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) and `SupportedSecondaryChannels` before the first registration attempt |
| TC-002 | SCN-002, SCN-003, SCN-004, SCN-005 | Legacy budget unit tests: 22-byte payload yields 29 bytes total and fits; 26-byte payload yields 33 bytes total and is rejected; 31-byte total and 24-byte payload boundary accepted; 32-byte total and 25-byte payload rejected before submission |
| TC-003 | SCN-006, SCN-007, SCN-008 | Scan response budget unit tests: Flags AD omitted; 26-byte payload entry is 30 bytes; 31-byte entry accepted at boundary; 32-byte entry rejected before submission |
| TC-004 | SCN-009 to SCN-014, SCN-033 | Carrier selection integration tests across capability profiles and BlueZ outcomes: extended preference through `SecondaryChannel` when support-confirmed, scan response via custom `org.bluez.LEAdvertisement1` `ScanResponseManufacturerData` when support-confirmed, support-unconfirmed and property-rejected fallback, unsupported scan response, rejected scan response, fallback within legacy limits |
| TC-005 | SCN-015 to SCN-019, SCN-034, SCN-035 | Retry scope and error classification tests: `AlreadyExists`/`InProgress` use backoff; payload-size, capability, and unknown rejections advance untried carriers without a retry loop; unknown errors stop after one advance; adapter-not-ready reports failure without advancing carriers or backoff retry; exhaustion reports failure |
| TC-006 | SCN-020, SCN-021, SCN-022 | Existing type-1 and type-3 parser test suite passes unchanged; carrier-independent parse results |
| TC-007 | SCN-023, SCN-024 | Documentation review: `docs/PROTOCOL_SPEC.md` section 2.12 contains composition, budgets, carrier order, BlueZ D-Bus paths, and fallback warning; README explanation checked when the later README step lands |
| TC-008 | SCN-025 to SCN-029 | Capability profile matrix tests on BlueZ 5.83 or newer profiles, including neither capability and capability query failure |
| TC-009 | SCN-030, SCN-031, SCN-032 | Observability tests: fallback warning names reason and carrier; error output contains no credentials, secrets, or payload bytes |

### Black-box acceptance test criteria

These tests exercise the advertiser through its registration interface and inspect BlueZ submissions, adapter capability responses, and emitted warnings.

| BT ID | Scenarios | Setup and observable result | Traces |
|---|---|---|---|
| BT-001 | SCN-001, SCN-002, SCN-004 | Capability query happens before first registration; 22-byte base payload yields legacy data of 29 bytes; exact 31-byte total and 24-byte manufacturer payload boundary is accepted | FR-042, SC-108 |
| BT-002 | SCN-003, SCN-005 | 26-byte payload is never submitted as legacy data; 32-byte total and 25-byte payload are rejected before BlueZ submission | FR-042, SC-108 |
| BT-003 | SCN-006, SCN-007, SCN-008 | Scan response data omits Flags AD; 26-byte payload entry is 30 bytes; 31-byte entry accepted and 32-byte entry rejected | FR-042, SC-108 |
| BT-004 | SCN-009, SCN-010 | Extended-capable adapter receives the full 26-byte MCF payload in extended advertising through `org.bluez.LEAdvertisement1` with `SecondaryChannel`, no scan response dependency | FR-043, SC-109 |
| BT-005 | SCN-011, SCN-012, SCN-013, SCN-014, SCN-033 | Scan-response-only adapter keeps a valid base advertisement and attempts full payload through `ScanResponseManufacturerData` only when support-confirmed; unsupported scan response, unconfirmed or rejected experimental support, or rejected scan response registers the 22-byte base payload (29 bytes total) with warning | FR-043, SC-109 |
| BT-006 | SCN-015 to SCN-019, SCN-034, SCN-035 | `AlreadyExists`/`InProgress` retries with backoff; payload-size, capability, or unknown rejection advances untried carrier without a backoff loop; unknown errors stop after one advance; adapter-not-ready reports failure without advancing carriers or backoff retry; final failure reported | FR-044, SC-110 |
| BT-007 | SCN-020, SCN-021, SCN-022 | Type-1 and type-3 parse results match the pre-change baseline, including payloads delivered through extended advertising or scan response | FR-045, SC-111 |
| BT-008 | SCN-023, SCN-024 | Protocol documentation contains outgoing composition, 31-byte total, 24-byte manufacturer payload with Flags present, 30-byte scan response entry, carrier order, and fallback warning; README check is deferred to the later documentation step | FR-046 |
| BT-009 | SCN-025 to SCN-029 | All BlueZ 5.83 or newer capability profiles, including neither extended nor scan response and capability query failure, keep a valid base advertisement within legacy limits | NFR-011, SC-108, SC-109 |
| BT-010 | SCN-030, SCN-031, SCN-032 | Fallback warnings and registration errors name carrier, budget, and reason without credentials, tokens, certificates, or payload bytes | UR-013, SC-109 |

## Traceability

| Requirement | Spec section | Verified by |
|---|---|---|
| FR-042 | Requirement: Capability query and legacy size enforcement | Implementation tests TC-001 to TC-003; black-box acceptance BT-001 to BT-003 (SCN-001 to SCN-008) |
| FR-043 | Requirement: Advertisement carrier selection and fallback | Implementation tests TC-004, TC-008; black-box acceptance BT-004, BT-005, BT-009 (SCN-009 to SCN-014, SCN-033, SCN-025 to SCN-029) |
| FR-044 | Requirement: Retry scope for registration failures | Implementation test TC-005; black-box acceptance BT-006 (SCN-015 to SCN-019, SCN-034, SCN-035) |
| FR-045 | Requirement: Manufacturer-data parsing compatibility | Implementation test TC-006; black-box acceptance BT-007 (SCN-020 to SCN-022) |
| FR-046 | Requirement: Documentation of strategy, budgets, and fallback warning | Implementation test TC-007; black-box acceptance BT-008 (SCN-023, SCN-024) |
| NFR-011 | Requirement: Adapter capability profile compatibility | Implementation test TC-008; black-box acceptance BT-009 (SCN-025 to SCN-029) |
| BR-009, UR-013 | Requirements for capability-aware advertisement budget and fallback (FR-042 to FR-046, NFR-011) | Acceptance review SC-108 to SC-111 and BT-001 to BT-010 |
