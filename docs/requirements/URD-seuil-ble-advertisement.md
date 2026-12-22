# Seuil BLE Advertisement Budget Delta: User Requirements Document

**Version:** 1.2
**Date:** 2026-12-22
**Author:** [Author]
**Status:** DRAFT

---

### 1. Introduction

**Purpose:** This delta captures user needs for GitHub issue #23: advertisement registration must remain available on adapters whose legacy advertising limit cannot carry the full MCF payload. Revision 1.1 incorporates the follow-up field report on Fedora 45, BlueZ 5.88, QCA9377, Galaxy S23 Ultra, and Galaxy Buds3 Pro, where `SupportedSecondaryChannels` returned `org.freedesktop.DBus.Error.UnknownProperty` and was absent from `GetAll` while `SupportedCapabilities` reported `MaxAdvLen=31` and `MaxScnRspLen=31`, experimental mode was off, and BlueZ `org.bluez.LEAdvertisement1.xml` files were absent from both `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml`. Revision 1.2 records the settled carrier-confirmation rule: BlueZ exposes no server-side D-Bus property that confirms client-side `ScanResponseManufacturerData` or `SecondaryChannel` support, so experimental carriers are confirmed only when the running bluetoothd version is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising), with missing installed XML files inconclusive; after a successful capability query, an absent carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) leaves only that carrier unconfirmed while a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the query for both carriers; experimental mode off leaves both experimental carriers unconfirmed; and the 22-byte base fallback applies only when no confirmed carrier can carry the full payload.

**Relationship to BRD:** This document derives from `BRD-seuil-ble-advertisement.md`. Every user requirement traces to at least one delta business requirement.

### 2. Stakeholder map

| Stakeholder | Role | Goals | Pain points | Priority |
|-------------|------|-------|-------------|----------|
| Desktop user | Linux user with a Samsung phone and Galaxy Buds | The Buds advertisement stays available and the daemon registers it without retry loops | Registration failures and retry loops when the full 26-byte payload exceeds the legacy limit; optional BlueZ properties reported missing or `UnknownProperty` | High |
| Maintainer | Maintains advertisement registration, setup/doctor guidance, and protocol docs | Capability-aware behavior, experimental carrier confirmation, experimental mode guidance, accurate limits, stable parsing, clear fallback warning | Oversize legacy payload submitted blindly; missing XML files mistaken for absent support; backoff retries applied to non-transient rejections | High |
| Support reader | Reads logs and documentation | Understand the fallback warning, redacted optional-property logging, experimental mode guidance, and documented limits | Unclear warning or missing byte-limit or experimental-mode guidance | Medium |

### 3. User requirements

| ID | Requirement | Stakeholder | Traces to | Priority |
|----|-------------|-------------|-----------|----------|
| UR-013 | The desktop user shall have the Buds advertisement stay available across adapter capability profiles, with the full MCF payload delivered through extended advertising or scan response only when the running bluetoothd version is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising), a valid base advertisement kept otherwise, and the 22-byte base payload registered with a warning when scan response is unsupported, support is unconfirmed, the capability query fails, or registration is rejected after carrier-order advancement reaches the base-payload fallback; the advertiser shall require `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`), treat a missing or `UnknownProperty` `SupportedSecondaryChannels` as an empty list with a redacted log while keeping the query successful and evaluating scan response independently, treat missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files as inconclusive evidence, treat experimental properties as unavailable when BlueZ experimental mode is off; after a successful capability query, leave only the carrier whose own carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) is absent unconfirmed while a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the query for both carriers, select the 22-byte base fallback only when no confirmed carrier can carry the full payload, and setup and doctor guidance shall mention enabling experimental mode for extended and scan-response carriers while keeping the base fallback valid; registration retries shall occur only for transient collisions, existing type-1 and type-3 parsing shall stay unchanged, and README and protocol documentation shall record the strategy and byte limits. | Desktop user, maintainer | BR-009 | Must |

### 4. Use case summaries

#### UC-104: Advertisement registration across adapter capability profiles

- **Primary actor:** Desktop user
- **Precondition:** Seuil daemon runs with a Samsung MCF advertisement payload of 22 bytes for the base advertisement and up to 26 bytes with the connected Buds type-3 record
- **Success guarantee:** The advertiser queries adapter capabilities requiring `SupportedCapabilities`, treats missing or `UnknownProperty` `SupportedSecondaryChannels` as an empty list with a redacted log while the query stays successful and scan response is evaluated independently, confirms experimental carriers only when the running bluetoothd version is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising), treats missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files as inconclusive, treats experimental properties as unavailable when experimental mode is off; after a successful capability query, leaves only the carrier whose own carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) is absent unconfirmed while a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the query for both carriers, selects the 22-byte base fallback only when no confirmed carrier can carry the full payload, registers an advertisement within its capability limits, carries the full payload through extended advertising or scan response when confirmed and enabled, registers the base payload with a warning on fallback triggers, retries only transient collisions, keeps parsing unchanged, and documents the strategy and byte limits
- **Main scenario:** Advertiser queries adapter capabilities, requiring `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) and treating a missing or `UnknownProperty` `SupportedSecondaryChannels` as an empty list logged without payload, account, or credential data; confirms experimental `SecondaryChannel` and `ScanResponseManufacturerData` carriers only when the running bluetoothd version is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising), with missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files treated as inconclusive; treats experimental properties as unavailable when BlueZ experimental mode is off; selects extended advertising when the extended carrier is confirmed with experimental mode enabled and the 33-byte extended packet (3-byte Flags AD plus 4-byte manufacturer AD header plus 26-byte payload) fits within `MaxAdvLen` (at least 33 bytes); otherwise keeps a valid legacy base advertisement and places the full payload in scan response when the scan-response carrier is confirmed with experimental mode enabled, within the 31-byte scan response entry; when scan response is unsupported, support is unconfirmed, the capability query fails, or registration is rejected after carrier-order advancement reaches the base-payload fallback, registers the 22-byte base payload with a warning; transient registration collisions alone use backoff retries; setup and doctor guidance mentions enabling experimental mode for extended and scan-response carriers while keeping the base fallback valid; README and protocol docs describe the strategy and limits

### 5. Scope

#### In scope (user-facing capabilities)

- Advertisement availability on adapters with a 31-byte legacy limit.
- Full payload delivery through extended advertising or scan response only when the running bluetoothd version is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising).
- Optional `SupportedSecondaryChannels` missing or `UnknownProperty` treated as an empty list with a redacted log while the capability query succeeds and scan response is evaluated independently.
- Missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files treated as inconclusive evidence, not proof experimental properties are absent; after a successful capability query, an absent carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) leaves only that carrier unconfirmed while a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the query for both carriers, experimental mode off leaves both experimental carriers unconfirmed, and the 22-byte base fallback applies only when no confirmed carrier can carry the full payload.
- Scan response delivery that omits Flags AD and stays within 31 bytes for its full manufacturer AD entry.
- Visible fallback warning when the 22-byte base payload is used because scan response is unsupported, support is unconfirmed, the capability query fails, or registration is rejected after carrier-order advancement reaches the base-payload fallback.
- Setup and doctor guidance to enable BlueZ experimental mode for extended and scan-response carriers while keeping the base fallback valid.
- Retry scope limited to transient registration collisions.
- Unchanged type-1 and type-3 parsing behavior.
- Documented byte limits, experimental carrier confirmation, and strategy in README and protocol documentation in a later step.

#### Out of scope (user-facing exclusions)

| Excluded item | Reason | Deferred to |
|---------------|--------|-------------|
| Claiming hardware verification for issue #23 or merged open-issues fixes | No hardware verification run is in scope | Hardware verification checklist run |
| Phone-side behavior changes | Samsung's protocol is fixed | Never (by design) |
| Setup, doctor, README, and protocol documentation edits during this requirements step | This step writes delta requirements only | Later plan steps |

### 6. Assumptions

- The user's adapter may support extended advertising, scan response, or neither.
- BlueZ 5.83 or newer is available.
- Scan response data omits Flags AD; the 26-byte payload plus 4-byte manufacturer AD header is 30 bytes, within the 31-byte limit.
- Existing type-1 and type-3 advertisements continue to be parsed by the same parser behavior.
- BlueZ 5.88 on QCA9377 can report `SupportedCapabilities` with `MaxAdvLen=31` and `MaxScnRspLen=31` while returning `UnknownProperty` for optional `SupportedSecondaryChannels` and omitting it from `GetAll`.
- Experimental carrier confirmation uses the running bluetoothd version at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising) even when the installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files are absent; experimental properties are unavailable when BlueZ experimental mode is off; after a successful capability query, an absent carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) leaves only that carrier unconfirmed while a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the query for both carriers; experimental mode off leaves both experimental carriers unconfirmed; and the 22-byte base fallback applies only when no confirmed carrier can carry the full payload.

### 7. Open questions

- None. The settled answers for GitHub issue #23 are recorded in `DECISIONS.md` under 2026-12-21 and 2026-12-22.

### 8. Glossary

| Term | Definition |
|------|-----------|
| legacy limit | 31 bytes total advertising data including Flags AD and manufacturer AD overhead |
| manufacturer payload limit | 24 bytes for a single legacy manufacturer payload when Flags AD is present |
| scan response | Response data omitting Flags AD and carrying the full MCF payload in a manufacturer AD entry within 31 bytes (30 bytes including the 4-byte manufacturer AD header) while a valid base advertisement is kept; requires the running bluetoothd version at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing `SupportedCapabilities.MaxScnRspLen >= 30` |
| extended advertising | Adapter capability that carries the full MCF payload without the legacy limit; requires the running bluetoothd version at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing non-empty `SupportedSecondaryChannels` and `MaxAdvLen` of at least 33 bytes so the 33-byte extended packet (3-byte Flags AD plus 4-byte manufacturer AD header plus 26-byte payload) fits within `MaxAdvLen` |
| base payload fallback | Registration of the 22-byte payload with a warning when scan response is unsupported, support is unconfirmed, the capability query fails, or registration is rejected after carrier-order advancement exhausts the earlier carriers (extended advertising and scan response) |
| capability query | BlueZ `org.bluez.LEAdvertisingManager1` read of `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) and optional `SupportedSecondaryChannels` |
| experimental carrier confirmation | Running bluetoothd version at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising); BlueZ exposes no server-side D-Bus property that confirms client-side `ScanResponseManufacturerData` or `SecondaryChannel` support; missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files are inconclusive, not proof properties are absent; after a successful capability query, an absent carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) leaves only that carrier unconfirmed while a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the query for both carriers, experimental mode off leaves both experimental carriers unconfirmed, and the 22-byte base fallback applies only when no confirmed carrier can carry the full payload |
| experimental mode | BlueZ experimental interface mode; when off, experimental properties are unavailable and the 22-byte base-payload fallback is selected |

### 9. Revision history

| Version | Date | Author | Changes |
|---------|------|--------|---------|
| 1.0 | 2026-12-21 | [Author] | Initial delta user requirements for GitHub issue #23 |
| 1.1 | 2026-12-22 | [Author] | Amend UR-013, UC-104, scope, assumptions, and glossary for optional `SupportedSecondaryChannels` handling, runtime BlueZ support evidence, experimental mode gating, unified fallback triggers, and setup/doctor guidance; byte budgets and parsing unchanged |
| 1.2 | 2026-12-22 | [Author] | Replace runtime BlueZ introspection/property-presence confirmation with experimental carrier confirmation from running bluetoothd version at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising); name both installed XML interface paths as inconclusive when missing; limit the only-affected-carrier rule to carrier-specific optional confirmation input such as `SupportedSecondaryChannels` after a successful capability query while missing or invalid required `SupportedCapabilities` fields (`MaxAdvLen` or `MaxScnRspLen`) fail the query for both carriers; apply the 22-byte base fallback only when no confirmed carrier can carry the full payload; add the `MaxAdvLen >= 33` extended packet fit check to UC-104 and the extended advertising glossary; all other revision 1.1 content unchanged |
