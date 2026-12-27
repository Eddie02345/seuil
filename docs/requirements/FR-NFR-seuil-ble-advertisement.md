# Seuil BLE Advertisement Budget Delta: Functional and Non-Functional Requirements

**Version:** 1.4
**Date:** 2026-12-26
**Author:** [Author]
**Status:** DRAFT

---

### 1. Introduction

**Purpose:** This delta specifies the behaviors and quality attributes for GitHub issue #23 with acceptance criteria, records the planned baseline amendment where the issue changes the retry behavior, and reflects the follow-up field report on Fedora 45, BlueZ 5.88, QCA9377, Galaxy S23 Ultra, and Galaxy Buds3 Pro. Revision 1.3 adds settled rules for accessible bluetoothd version probing (PID from `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name, then ordered candidates from the `/proc/<pid>/exe` readlink target, absolute `/proc/<pid>/cmdline` argv[0], known bluetoothd paths, and process environment `PATH` directories, skipping inaccessible, failing, timed-out, or unparseable `--version` candidates and logging a redacted version-unavailable reason with an unknown version and unconfirmed experimental carriers only after every candidate fails; numeric major.minor parsing and comparison from `--version` stdout) and optional-property presence checks (`GetAll` on `org.bluez.LEAdvertisingManager1` resolves absence; a successful `SupportedSecondaryChannels` read returns its value even when `GetAll` omits the key; `UnknownProperty` or `InvalidArgs` is absent only when `GetAll` lacks the key; the query fails with the error name only when that property read returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains the key, when that read returned another error name, when `GetAll` fails with a named error, or when a separate property read on another property fails with its error name, never parsing D-Bus message text).

**Relationship to URD:** This document derives from `URD-seuil-ble-advertisement.md`. Every functional requirement traces to at least one user requirement.

**Relationship to baseline:** Baseline IDs keep their meaning. Delta IDs start at BR-009, UR-013, FR-042, and NFR-011. The planned amendment to baseline FR-015 and affected transport-spec wording land in a later documentation/spec step; section 5 records the intended change and does not claim the baseline documents are already amended. Revision 1.3 adds accessible bluetoothd version probing and `GetAll`-based optional-property presence checks to FR-042, FR-043, FR-046, NFR-011, scope, scenarios, and glossary; the BLE advertisement spec, protocol notes, decision records, and a new revision 1.3 task plan land in later steps, and issue #23 complete-envelope scan-response design is hardware-verified (empty primary ManufacturerData map; complete 26-byte MCF payload in scan response as one 30-byte AD entry, with no fragmentation or receiver-side reassembly) only on the documented Fedora 45/BlueZ 5.88/QCA9377 and S23 Ultra/Android 17/MCFDS 4.6.12.16/Buds3 Pro configuration; raw Android callback bytes were not independently captured.

**Binding language:** `SHALL`/`MUST` = mandatory, `SHOULD` = recommended, `MAY` = optional (RFC 2119).

**Evidence base:** GitHub issue #23; the settled answers recorded in `DECISIONS.md` for 2026-12-21, 2026-12-22, and 2026-12-23 (including the carrier-confirmation, accessible version-probing, and `GetAll` presence decisions); the baseline requirement documents. Issue facts: the 22-byte Samsung MCF manufacturer-data advertisement registers successfully, while adding the connected Buds type-3 record makes the manufacturer payload 26 bytes and the legacy advertising packet 33 bytes with Flags AD and manufacturer AD overhead, exceeding the 31-byte legacy limit and causing BlueZ registration failures and retry loops. Follow-up field report facts: on Fedora 45 with BlueZ 5.88, QCA9377, Galaxy S23 Ultra, and Galaxy Buds3 Pro, the reporter observed `carrier=base_fallback reason=capability_query_failed full_payload=true` because querying `SupportedSecondaryChannels` returns `org.freedesktop.DBus.Error.UnknownProperty` and the property is absent from `GetAll`, even though `SupportedCapabilities` reports `MaxAdvLen=31` and `MaxScnRspLen=31`; BlueZ `org.bluez.LEAdvertisement1.xml` files are absent from both `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` and experimental mode is not enabled.

### 2. Functional requirements

| ID | Requirement | Traces to | Priority | Acceptance criteria |
|----|-------------|-----------|----------|---------------------|
| FR-042 | The advertiser SHALL query the adapter's advertising capabilities before registration, requiring `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`); it SHALL fail the capability query when `SupportedCapabilities` is absent, unreadable, or lacks `MaxAdvLen` or `MaxScnRspLen` because the field is missing, the entry is empty, or the value has the wrong type; it SHALL read optional `SupportedSecondaryChannels` and query `GetAll` on `org.bluez.LEAdvertisingManager1` to resolve absence; a successful `SupportedSecondaryChannels` property read SHALL return its value even when `GetAll` omits that key; it SHALL treat `UnknownProperty` or `InvalidArgs` on that property read as absent only when `GetAll` lacks that key, logging the redacted optional-property notice without payload, account, or credential data and using an empty list while keeping the capability query successful and evaluating scan response support independently; it SHALL fail the capability query with the error name only when that property read returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains that key, when that property read returned another error name, when `GetAll` fails with a named error, or when a separate property read on another property fails with its error name, and SHALL never parse D-Bus message text. It SHALL resolve the running bluetoothd PID through `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name, then probe candidate executables in order: the `/proc/<pid>/exe` readlink target, `/proc/<pid>/cmdline` argv[0] when absolute, the known bluetoothd paths (`/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, `/usr/sbin/bluetoothd`), then the directories in the process environment's `PATH` in order; when the PID lookup fails it SHALL skip both `/proc/<pid>` candidates and continue with the known paths and `PATH`; it SHALL run `--version` on each candidate and skip any candidate that is inaccessible, fails, times out, or yields unparseable output, using the first candidate whose stdout yields a parseable version and, only after every candidate fails, logging a redacted version-unavailable reason and treating the version as unknown so experimental carriers stay unconfirmed. It SHALL confirm experimental `ScanResponseManufacturerData` and `SecondaryChannel` support only when the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising), because BlueZ exposes no server-side D-Bus property that confirms client-side `ScanResponseManufacturerData` or `SecondaryChannel` support; it SHALL treat missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files as inconclusive evidence, treat experimental properties as unavailable when BlueZ experimental mode is off; after a successful capability query, leave only the carrier whose own carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) is absent unconfirmed while a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the capability query and leaves both carriers unavailable, and select the 22-byte base fallback only when no confirmed carrier can carry the full payload. It SHALL never submit an oversize legacy payload, keeping legacy advertising data at most 31 bytes total including Flags AD and manufacturer AD overhead and a single legacy manufacturer payload at most 24 bytes when Flags AD is present; scan response data SHALL omit Flags AD, use an empty primary ManufacturerData map, and carry the complete 26-byte payload in one manufacturer AD entry; including 4-byte manufacturer AD overhead, its entry is 30 bytes and requires MaxScnRspLen >= 30. No split or receiver-side reassembly is used. | UR-013 | Must | See 2.1 |
| FR-043 | The advertiser SHALL select the advertisement strategy in this order: extended advertising carrying the full 26-byte MCF payload when the extended packet (3-byte Flags AD plus 4-byte manufacturer AD header plus 26-byte payload, 33 bytes total) fits within `MaxAdvLen` and the extended carrier is confirmed (the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show non-empty `SupportedSecondaryChannels`); otherwise a scan-response carrier with an empty primary ManufacturerData map and the complete 26-byte payload in one 30-byte manufacturer AD entry when the scan-response carrier is confirmed (the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show `SupportedCapabilities.MaxScnRspLen >= 30`); otherwise the 22-byte base payload with a warning when scan response is unsupported, support is unconfirmed, the capability query fails, or registration is rejected after carrier-order advancement (a rejected extended advertising attempt advances to scan response when available, and a rejected scan response attempt advances to the base-payload fallback). After a successful capability query, an absent carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) SHALL leave only that carrier unconfirmed, experimental mode off SHALL leave both experimental carriers unconfirmed, and the 22-byte base-payload fallback SHALL apply only when no confirmed carrier can carry the full payload (for example, when extended advertising is confirmed but `MaxAdvLen` is below 33 bytes and scan response is unsupported or unconfirmed). Setup and doctor guidance SHALL mention enabling BlueZ experimental mode for extended and scan-response carriers while keeping the base fallback valid. | UR-013 | Must | See 2.2 |
| FR-044 | The advertiser SHALL retry registration with backoff only for transient registration collisions and SHALL NOT retry payload-size or capability rejections in a loop. | UR-013 | Must | See 2.3 |
| FR-045 | The manufacturer-data parser SHALL keep existing type-1 and type-3 parsing unchanged. | UR-013 | Must | See 2.4 |
| FR-046 | README and protocol documentation, plus setup and doctor guidance, SHALL describe the capability-aware advertising strategy, experimental carrier confirmation (running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing `SupportedCapabilities.MaxScnRspLen >= 30` for scan response or non-empty `SupportedSecondaryChannels` for extended advertising, with no server-side D-Bus property confirming client-side support and missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files inconclusive), capability query handling of required `SupportedCapabilities` and optional `SupportedSecondaryChannels` (`GetAll` on `org.bluez.LEAdvertisingManager1` resolves absence; a successful property read returns its value even when `GetAll` omits the key; `UnknownProperty` or `InvalidArgs` on that property read is absent only when `GetAll` lacks the key with the redacted optional-property notice and an empty list; fail with the error name only when that read returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains the key, when that read returned another error name, when `GetAll` fails with a named error, or when a separate property read on another property fails with its error name; never parse D-Bus message text), accessible bluetoothd version probing (PID from `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name, then probe order of `/proc/<pid>/exe` readlink target, absolute `/proc/<pid>/cmdline` argv[0], known bluetoothd paths, and process environment `PATH` directories, with PID lookup failure skipping the `/proc/<pid>` candidates and each candidate skipped unless its `--version` stdout yields a parseable numeric version, redacted version-unavailable reason with unknown version and unconfirmed experimental carriers only after every candidate fails; numeric major.minor comparison to 5.83), the 31-byte legacy advertising limit, the 24-byte legacy manufacturer payload limit with Flags present, the extended advertising budget (includes Flags AD; 3-byte Flags AD plus 4-byte manufacturer AD header plus 26-byte payload equals 33 bytes, fitting within `MaxAdvLen`), the scan response budget (omits Flags AD; complete 26-byte payload plus 4-byte manufacturer AD overhead equals 30 bytes), the fallback triggers (scan response unsupported, support unconfirmed, capability query fails, or registration rejected after carrier-order advancement reaches the base-payload fallback), and the base-payload fallback warning. Revision 1.3 documentation edits extend to the BLE advertisement spec, protocol notes, decision records, and a new revision 1.3 task plan in later steps. | UR-013 | Must | See 2.5 |

#### 2.1 FR-042: Capability query, experimental carrier confirmation, and legacy size enforcement

**Statement:** The advertiser SHALL query the adapter's advertising capabilities before registration, requiring `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`); it SHALL fail the capability query when `SupportedCapabilities` is absent, unreadable, or lacks `MaxAdvLen` or `MaxScnRspLen` because the field is missing, the entry is empty, or the value has the wrong type; it SHALL read optional `SupportedSecondaryChannels` and query `GetAll` on `org.bluez.LEAdvertisingManager1` to resolve absence; a successful `SupportedSecondaryChannels` property read SHALL return its value even when `GetAll` omits that key; it SHALL treat `UnknownProperty` or `InvalidArgs` on that property read as absent only when `GetAll` lacks that key, logging the redacted optional-property notice without payload, account, or credential data and using an empty list while keeping the capability query successful and evaluating scan response support independently; it SHALL fail the capability query with the error name only when that property read returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains that key, when that property read returned another error name, when `GetAll` fails with a named error, or when a separate property read on another property fails with its error name, and SHALL never parse D-Bus message text. It SHALL resolve the running bluetoothd PID through `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name, then probe candidate executables in order: the `/proc/<pid>/exe` readlink target, `/proc/<pid>/cmdline` argv[0] when absolute, the known bluetoothd paths (`/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, `/usr/sbin/bluetoothd`), then the directories in the process environment's `PATH` in order; when the PID lookup fails it SHALL skip both `/proc/<pid>` candidates and continue with the known paths and `PATH`; it SHALL run `--version` on each candidate and skip any candidate that is inaccessible, fails, times out, or yields unparseable output, using the first candidate whose stdout yields a parseable version and, only after every candidate fails, logging a redacted version-unavailable reason and treating the version as unknown so experimental carriers stay unconfirmed. It SHALL confirm experimental `ScanResponseManufacturerData` and `SecondaryChannel` support only when the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising), because BlueZ exposes no server-side D-Bus property that confirms client-side `ScanResponseManufacturerData` or `SecondaryChannel` support; it SHALL treat missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files as inconclusive evidence, treat experimental properties as unavailable when BlueZ experimental mode is off; after a successful capability query, leave only the carrier whose own carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) is absent unconfirmed while a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the capability query and leaves both carriers unavailable, and select the 22-byte base fallback only when no confirmed carrier can carry the full payload. It SHALL never submit an oversize legacy payload, keeping legacy advertising data at most 31 bytes total including Flags AD and manufacturer AD overhead and a single legacy manufacturer payload at most 24 bytes when Flags AD is present; scan response data SHALL omit Flags AD, use an empty primary ManufacturerData map, and carry the complete 26-byte payload in one manufacturer AD entry; including 4-byte manufacturer AD overhead, its entry is 30 bytes and requires MaxScnRspLen >= 30. No split or receiver-side reassembly is used.

**Traces to:** UR-013
**Priority:** Must

##### Scenario: Capability query precedes registration

- **GIVEN** the advertiser has not yet queried adapter advertising capabilities
- **WHEN** the advertiser begins registration
- **THEN** it queries adapter advertising capabilities, requiring `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`), reading optional `SupportedSecondaryChannels` and resolving absence from `GetAll` while a successful property read returns its value even when `GetAll` omits the key, and probing the running bluetoothd version through ordered executable candidates using the `org.bluez` PID and skipping inaccessible, failing, timed-out, or unparseable candidates, before the first registration attempt

##### Scenario: Missing or UnknownProperty SupportedSecondaryChannels is an empty list

- **GIVEN** `SupportedCapabilities` reports `MaxAdvLen` and `MaxScnRspLen` and `SupportedSecondaryChannels` is missing or returns `org.freedesktop.DBus.Error.UnknownProperty` or `org.freedesktop.DBus.Error.InvalidArgs` and `GetAll` on `org.bluez.LEAdvertisingManager1` lacks that key
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query succeeds
- **AND** `SupportedSecondaryChannels` is treated as an empty list
- **AND** the optional-property notice is logged without payload, account, or credential data
- **AND** scan response support is evaluated independently

##### Scenario: Optional property presence is decided by GetAll

- **GIVEN** the advertiser queries adapter advertising capabilities
- **WHEN** it reads the optional `SupportedSecondaryChannels` property
- **THEN** it queries `GetAll` on `org.bluez.LEAdvertisingManager1` to resolve an absent `SupportedSecondaryChannels` property
- **AND** it never parses D-Bus error message text to infer presence

##### Scenario: Successful optional property read returns its value when GetAll omits the key

- **GIVEN** `SupportedCapabilities` is present with valid `MaxAdvLen` and `MaxScnRspLen`, the property read of `SupportedSecondaryChannels` on `org.bluez.LEAdvertisingManager1` succeeds and returns a non-empty value, and `GetAll` lacks the `SupportedSecondaryChannels` key
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query succeeds
- **AND** `SupportedSecondaryChannels` keeps the value returned by the successful property read instead of an empty list
- **AND** extended advertising support is evaluated from that returned value

##### Scenario: Property read error with key present fails capability query

- **GIVEN** the property read of `SupportedSecondaryChannels` returned `UnknownProperty` or `InvalidArgs` and `GetAll` on `org.bluez.LEAdvertisingManager1` contains the `SupportedSecondaryChannels` key
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query fails with the error name
- **AND** extended advertising and scan response are treated as unavailable
- **AND** the advertiser selects the 22-byte base-payload fallback with a warning

##### Scenario: Other property read error names fail capability query

- **GIVEN** the property read of `SupportedSecondaryChannels` returns `org.freedesktop.DBus.Error.Failed`, an error name other than `UnknownProperty` or `InvalidArgs`
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query fails with the error name `org.freedesktop.DBus.Error.Failed`
- **AND** extended advertising and scan response are treated as unavailable
- **AND** the advertiser selects the 22-byte base-payload fallback with a warning
- **AND** D-Bus message text is not parsed

##### Scenario: Separate property read on another property fails capability query

- **GIVEN** a separate property read on another `org.bluez.LEAdvertisingManager1` property returns `org.freedesktop.DBus.Error.Failed`
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query fails with the error name `org.freedesktop.DBus.Error.Failed`
- **AND** extended advertising and scan response are treated as unavailable
- **AND** the advertiser selects the 22-byte base-payload fallback with a warning
- **AND** D-Bus message text is not parsed

##### Scenario: Unrelated GetAll failure fails capability query

- **GIVEN** `GetAll` on `org.bluez.LEAdvertisingManager1` fails with `org.freedesktop.DBus.Error.Failed`
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query fails with the error name `org.freedesktop.DBus.Error.Failed`
- **AND** extended advertising and scan response are treated as unavailable
- **AND** the advertiser selects the 22-byte base-payload fallback with a warning
- **AND** D-Bus message text is not parsed

##### Scenario: Bluetoothd version resolved from accessible executable candidates

- **GIVEN** `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` returns the running `org.bluez` bus-name PID and more than one executable candidate exists
- **WHEN** the advertiser probes the bluetoothd version
- **THEN** it probes in this order: the `/proc/<pid>/exe` readlink target, `/proc/<pid>/cmdline` argv[0] when that path is absolute, the known paths `/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, and `/usr/sbin/bluetoothd`, then the directories in the process environment's `PATH` in order
- **AND** it runs `--version` on each candidate, skipping any candidate that is inaccessible, fails, times out, or yields unparseable output
- **AND** it uses the first candidate whose stdout yields a parseable version

##### Scenario: PID lookup failure skips proc candidates and continues

- **GIVEN** `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name fails
- **WHEN** the advertiser probes the bluetoothd version
- **THEN** it skips both the `/proc/<pid>/exe` and `/proc/<pid>/cmdline` candidates
- **AND** it continues with the known bluetoothd paths `/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, and `/usr/sbin/bluetoothd`, then the process environment `PATH` directories in order
- **AND** it uses the first candidate whose `--version` stdout yields a parseable version

##### Scenario: No accessible bluetoothd executable leaves version unknown

- **GIVEN** every bluetoothd executable candidate is inaccessible, or its `--version` fails, times out, or yields unparseable output
- **WHEN** the advertiser probes the bluetoothd version
- **THEN** it logs a redacted version-unavailable reason without payload, account, or credential data only after every candidate fails
- **AND** it treats the running bluetoothd version as unknown
- **AND** experimental carriers stay unconfirmed

##### Scenario: Bluetoothd version exact 5.83 threshold accepted

- **GIVEN** the first candidate whose `--version` stdout parses to numeric major 5 and minor 83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier
- **WHEN** the support-confirmation predicate evaluates the experimental carrier
- **THEN** the version is compared numerically as equal to the 5.83 threshold
- **AND** the experimental carrier is confirmed

##### Scenario: Bluetoothd version below 5.83 threshold leaves carrier unconfirmed

- **GIVEN** the first candidate whose `--version` stdout parses to numeric major 5 and minor 82, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier
- **WHEN** the support-confirmation predicate evaluates experimental carrier support
- **THEN** the numeric version comparison places 5.82 below the 5.83 threshold
- **AND** the experimental carrier stays unconfirmed
- **AND** the 22-byte base-payload fallback is selected with a warning

##### Scenario: Bluetoothd multi-digit minor version compared numerically

- **GIVEN** the first candidate whose `--version` stdout parses to numeric major 5 and minor 100, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier
- **WHEN** the support-confirmation predicate evaluates the experimental carrier
- **THEN** numeric comparison treats 5.100 as greater than 5.83 rather than comparing the text `"100"` and `"83"`
- **AND** the experimental carrier is confirmed

##### Scenario: Unparseable bluetoothd version output skips candidate

- **GIVEN** a candidate executable is accessible but its `--version` stdout does not yield numeric major and minor version components, and a later candidate yields a parseable version at or above 5.83
- **WHEN** the advertiser probes the bluetoothd version
- **THEN** it treats the unparseable output as a failed candidate and skips to the next candidate
- **AND** it uses the later candidate's parseable version

##### Scenario: Missing optional property does not disable scan response

- **GIVEN** `SupportedSecondaryChannels` is missing or returns `UnknownProperty` or `InvalidArgs` with `GetAll` lacking the key, the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show `SupportedCapabilities.MaxScnRspLen >= 30`
- **WHEN** the capability query completes
- **THEN** extended advertising is unavailable
- **AND** scan response is evaluated independently as available

##### Scenario: Experimental carriers confirmed from BlueZ version, experimental mode, and adapter capabilities

- **GIVEN** the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show `SupportedCapabilities.MaxScnRspLen >= 30` and non-empty `SupportedSecondaryChannels`
- **WHEN** the support-confirmation predicate evaluates the experimental carriers
- **THEN** experimental `ScanResponseManufacturerData` and `SecondaryChannel` carriers are confirmed, because BlueZ exposes no server-side D-Bus property that confirms client-side support

##### Scenario: Missing BlueZ XML files are inconclusive evidence

- **GIVEN** the installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files are absent, and the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier
- **WHEN** the support-confirmation predicate evaluates experimental support
- **THEN** the missing XML files are treated as inconclusive evidence, not proof that the properties are absent
- **AND** support confirmation uses the running bluetoothd version, BlueZ experimental mode, and BlueZ-reported adapter capabilities

##### Scenario: Experimental mode off makes experimental properties unavailable

- **GIVEN** BlueZ experimental mode is off
- **WHEN** the support-confirmation predicate evaluates experimental `ScanResponseManufacturerData` and `SecondaryChannel` support
- **THEN** both experimental properties are treated as unavailable
- **AND** the 22-byte base-payload fallback is selected

##### Scenario: Absent confirmation input leaves only the affected carrier unconfirmed

- **GIVEN** the capability query has succeeded, an optional carrier-specific confirmation input for one experimental carrier (such as `SupportedSecondaryChannels` for extended advertising) is absent, and the other carrier's confirmation inputs are present and satisfied
- **WHEN** the support-confirmation predicate evaluates the experimental carriers
- **THEN** only the carrier whose own carrier-specific optional confirmation input is absent is unconfirmed
- **AND** the carrier whose confirmation inputs are present and satisfied remains confirmed
- **AND** a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the capability query for both carriers instead of applying this rule
- **AND** the 22-byte base-payload fallback applies only when no confirmed carrier can carry the full payload, with a warning when selected

##### Scenario: Capability query failure selects base fallback

- **GIVEN** the capability query cannot read `SupportedCapabilities` and fails
- **WHEN** the advertiser begins registration
- **THEN** it treats extended advertising and scan response as unavailable
- **AND** it selects the 22-byte base-payload fallback with a warning

##### Scenario: Missing or invalid required SupportedCapabilities field fails query

- **GIVEN** `SupportedCapabilities` is present but lacks `MaxAdvLen` or `MaxScnRspLen` because the field is missing, the entry is empty, or the value has the wrong type
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query fails
- **AND** extended advertising and scan response are treated as unavailable
- **AND** the advertiser selects the 22-byte base-payload fallback with a warning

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

- **GIVEN** the complete 26-byte MCF payload in scan response, with an empty primary ManufacturerData map
- **WHEN** the advertiser builds the scan response data
- **THEN** the scan response omits Flags AD
- **AND** its manufacturer AD entry is 30 bytes (complete 26-byte payload plus 4-byte manufacturer AD header)

#### 2.2 FR-043: Advertisement strategy and fallback

**Statement:** The advertiser SHALL select the advertisement strategy in this order: extended advertising carrying the full 26-byte MCF payload when the extended packet (3-byte Flags AD plus 4-byte manufacturer AD header plus 26-byte payload, 33 bytes total) fits within `MaxAdvLen` and the extended carrier is confirmed (the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show non-empty `SupportedSecondaryChannels`); otherwise a scan-response carrier with an empty primary ManufacturerData map and the complete 26-byte payload in one 30-byte manufacturer AD entry when the scan-response carrier is confirmed (the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show `SupportedCapabilities.MaxScnRspLen >= 30`); otherwise the 22-byte base payload with a warning when scan response is unsupported, support is unconfirmed, the capability query fails, or registration is rejected after carrier-order advancement (a rejected extended advertising attempt advances to scan response when available, and a rejected scan response attempt advances to the base-payload fallback). After a successful capability query, an absent carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) SHALL leave only that carrier unconfirmed, experimental mode off SHALL leave both experimental carriers unconfirmed, and the 22-byte base-payload fallback SHALL apply only when no confirmed carrier can carry the full payload (for example, when extended advertising is confirmed but `MaxAdvLen` is below 33 bytes and scan response is unsupported or unconfirmed). Setup and doctor guidance SHALL mention enabling BlueZ experimental mode for extended and scan-response carriers while keeping the base fallback valid.

**Traces to:** UR-013
**Priority:** Must

##### Scenario: Extended advertising used when available

- **GIVEN** the adapter supports extended advertising (`MaxAdvLen` at least 33 bytes for the 3-byte Flags AD plus 4-byte manufacturer AD header plus 26-byte payload, and `SupportedSecondaryChannels` non-empty), the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and the full MCF payload is 26 bytes
- **WHEN** the advertiser registers the advertisement
- **THEN** the full 26-byte MCF payload is carried in extended advertising
- **AND** the advertiser does not depend on scan response

##### Scenario: Extended advertising exact MaxAdvLen boundary accepted

- **GIVEN** the built extended advertising data carries Flags AD, the 4-byte manufacturer AD header, and the full 26-byte MCF payload (33 bytes total), `MaxAdvLen` is exactly 33 bytes, the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and `SupportedSecondaryChannels` is non-empty
- **WHEN** the capability check evaluates extended advertising fit
- **THEN** the 33-byte extended packet is treated as fitting within `MaxAdvLen`
- **AND** extended advertising is treated as available

##### Scenario: Extended advertising below MaxAdvLen boundary advances to next carrier

- **GIVEN** the built extended advertising data is 33 bytes total and `MaxAdvLen` is 32 bytes
- **WHEN** the capability check evaluates extended advertising fit
- **THEN** extended advertising is treated as unavailable
- **AND** the advertiser advances to the next carrier in FR-043 order
- **AND** the 22-byte base-payload fallback applies when scan response is unsupported or unconfirmed even though the extended carrier's version, experimental mode, and `SupportedSecondaryChannels` confirmation inputs are present

##### Scenario: Experimental mode off selects base-payload fallback

- **GIVEN** BlueZ experimental mode is off and the full MCF payload is 26 bytes
- **WHEN** the advertiser selects the advertisement strategy
- **THEN** experimental `SecondaryChannel` and `ScanResponseManufacturerData` properties are treated as unavailable
- **AND** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

##### Scenario: Scan response carries the complete encoded envelope

- **GIVEN** the adapter does not support extended advertising, the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, BlueZ-reported adapter capabilities show `SupportedCapabilities.MaxScnRspLen >= 30`, and legacy advertising cannot fit the full 26-byte payload
- **WHEN** the advertiser registers the advertisement
- **THEN** the advertising data carries primary ManufacturerData is an empty map and scan response carries the complete 26-byte MCF payload in one entry; no split or reassembly is used
- **AND** the scan response omits Flags AD and its scan-response entry is 30 bytes including the 4-byte manufacturer AD overhead

##### Scenario: Scan response unsupported falls back to base payload

- **GIVEN** `SupportedCapabilities.MaxScnRspLen` is below 30 bytes, and either `MaxAdvLen` is below 33 bytes or `SupportedSecondaryChannels` is empty, so the adapter supports neither extended advertising nor scan response, and the full payload cannot fit legacy advertising
- **WHEN** the advertiser cannot place the full payload
- **THEN** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

##### Scenario: Support unconfirmed falls back to base payload

- **GIVEN** `MaxScnRspLen >= 30`, but the running bluetoothd version is below 5.83 or BlueZ experimental mode is off, leaving the experimental `ScanResponseManufacturerData` carrier unconfirmed
- **WHEN** the advertiser selects the advertisement strategy
- **THEN** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

##### Scenario: Unresolvable bluetoothd version keeps experimental carriers unconfirmed

- **GIVEN** every bluetoothd executable candidate is inaccessible, or its `--version` fails, times out, or yields unparseable output (including after a PID lookup failure), so the version probing logs a redacted version-unavailable reason and treats the version as unknown
- **WHEN** the advertiser selects the advertisement strategy with the full 26-byte MCF payload
- **THEN** experimental `SecondaryChannel` and `ScanResponseManufacturerData` carriers stay unconfirmed
- **AND** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

##### Scenario: Capability query fails falls back to base payload

- **GIVEN** the capability query fails
- **WHEN** the advertiser selects the advertisement strategy
- **THEN** extended advertising and scan response are treated as unavailable
- **AND** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

##### Scenario: Extended advertising rejected advances to scan response

- **GIVEN** the advertiser attempts extended advertising delivery with the full 26-byte payload, the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show `SupportedCapabilities.MaxScnRspLen >= 30`
- **WHEN** BlueZ rejects the extended advertising registration
- **THEN** the advertiser does not retry the rejected extended carrier in a loop
- **AND** it advances to scan response delivery with the full payload in FR-043 order
- **AND** it does not fall back directly to the 22-byte base payload

##### Scenario: Extended advertising rejected with scan response unavailable falls back to base payload

- **GIVEN** the advertiser attempts extended advertising delivery with the full 26-byte payload and scan response is unsupported or unconfirmed
- **WHEN** BlueZ rejects the extended advertising registration
- **THEN** the advertiser does not retry the rejected extended carrier in a loop
- **AND** it advances through FR-043 order to the 22-byte base-payload fallback within legacy limits
- **AND** it emits a warning naming the base-payload fallback

##### Scenario: Scan response rejected falls back to base payload

- **GIVEN** the advertiser attempts scan response delivery with the full payload after any rejected extended advertising attempt has advanced to it
- **WHEN** BlueZ rejects the scan response registration
- **THEN** the advertiser does not retry the rejected scan response carrier in a loop
- **AND** the advertiser registers the 22-byte base payload within legacy limits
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

- **GIVEN** the complete 26-byte MCF payload delivered through extended advertising or one scan-response entry with empty primary ManufacturerData
- **WHEN** the parser processes the payload
- **THEN** type-1 and type-3 record semantics remain unchanged

#### 2.5 FR-046: Documentation of strategy, evidence, and limits

**Statement:** README and protocol documentation, plus setup and doctor guidance, SHALL describe the capability-aware advertising strategy, experimental carrier confirmation (running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing `SupportedCapabilities.MaxScnRspLen >= 30` for scan response or non-empty `SupportedSecondaryChannels` for extended advertising, with no server-side D-Bus property confirming client-side support and missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files inconclusive), capability query handling of required `SupportedCapabilities` and optional `SupportedSecondaryChannels` (`GetAll` on `org.bluez.LEAdvertisingManager1` resolves absence; a successful property read returns its value even when `GetAll` omits the key; `UnknownProperty` or `InvalidArgs` on that property read is absent only when `GetAll` lacks the key with the redacted optional-property notice and an empty list; fail with the error name only when that read returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains the key, when that read returned another error name, when `GetAll` fails with a named error, or when a separate property read on another property fails with its error name; never parse D-Bus message text), accessible bluetoothd version probing (PID from `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name, then probe order of `/proc/<pid>/exe` readlink target, absolute `/proc/<pid>/cmdline` argv[0], known bluetoothd paths, and process environment `PATH` directories, with PID lookup failure skipping the `/proc/<pid>` candidates and each candidate skipped unless its `--version` stdout yields a parseable numeric version, redacted version-unavailable reason with unknown version and unconfirmed experimental carriers only after every candidate fails; numeric major.minor comparison to 5.83), the 31-byte legacy advertising limit, the 24-byte legacy manufacturer payload limit with Flags present, the extended advertising budget (includes Flags AD; 3-byte Flags AD plus 4-byte manufacturer AD header plus 26-byte payload equals 33 bytes, fitting within `MaxAdvLen`), the scan response budget (omits Flags AD; complete 26-byte payload plus 4-byte manufacturer AD overhead equals 30 bytes), the fallback triggers (scan response unsupported, support unconfirmed, capability query fails, or registration rejected after carrier-order advancement reaches the base-payload fallback), and the base-payload fallback warning. Revision 1.3 documentation edits extend to the BLE advertisement spec, protocol notes, decision records, and a new revision 1.3 task plan in later steps.

**Traces to:** UR-013
**Priority:** Must

##### Scenario: Protocol documentation records strategy and limits

- **GIVEN** a contributor reads the protocol documentation
- **WHEN** they inspect the BLE advertisement section
- **THEN** it states the experimental carrier confirmation rule (running bluetoothd version parsed as numeric major and minor components from `--version` stdout and compared numerically, at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing `SupportedCapabilities.MaxScnRspLen >= 30` for scan response or non-empty `SupportedSecondaryChannels` for extended advertising, with no server-side D-Bus property confirming client-side support and missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files inconclusive), accessible bluetoothd version probing (`/proc/<pid>/exe` readlink target, absolute `/proc/<pid>/cmdline` argv[0], known bluetoothd paths, and process environment `PATH` directories in order after a PID lookup through `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name, skipping inaccessible, failing, timed-out, or unparseable `--version` candidates and using the first parseable numeric version, and a redacted version-unavailable reason with unknown version and unconfirmed experimental carriers only after every candidate fails), the required `SupportedCapabilities` query and optional `SupportedSecondaryChannels` presence handling via `GetAll` on `org.bluez.LEAdvertisingManager1` (including a successful property read returning its value even when `GetAll` omits the key, `UnknownProperty` or `InvalidArgs` absent only when `GetAll` lacks the key, failure with the error name only when that read returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains the key, when that read returned another error name, when `GetAll` fails with a named error, or when a separate property read on another property fails with its error name, and no D-Bus message text parsing), the 31-byte legacy advertising limit, the 24-byte legacy manufacturer payload limit with Flags present, the extended advertising Flags AD inclusion and 33-byte packet fit within `MaxAdvLen`, the scan response Flags AD omission and 30-byte manufacturer AD entry containing the complete 26-byte payload with empty primary ManufacturerData, the fallback triggers (scan response unsupported, support unconfirmed, capability query fails, or registration rejected after carrier-order advancement reaches the base-payload fallback), and the extended, scan response, and base-payload fallback order

##### Scenario: README explains fallback warning

- **GIVEN** a user reads the README troubleshooting or advertisement notes
- **WHEN** they encounter the base-payload fallback warning
- **THEN** the README explains that the 22-byte base payload is registered when scan response is unsupported, support is unconfirmed, the capability query fails, or registration is rejected after carrier-order advancement reaches the base-payload fallback

##### Scenario: Setup and doctor guidance mentions experimental mode

- **GIVEN** BlueZ experimental mode is off
- **WHEN** the user reads setup or doctor guidance
- **THEN** the guidance mentions enabling BlueZ experimental mode for extended and scan-response carriers
- **AND** it states the 22-byte base fallback remains valid without experimental mode

### 3. Non-functional requirements

#### 3.1 Compatibility

| ID | Requirement | Traces to | Metric |
|----|-------------|-----------|--------|
| NFR-011 | The capability-aware advertiser SHALL operate across BlueZ 5.83 or newer adapter capability profiles, including BlueZ 5.88 QCA9377 profiles with a missing or `UnknownProperty`/`InvalidArgs` `SupportedSecondaryChannels` absent from `GetAll`, successful optional `SupportedSecondaryChannels` reads whose values are kept even when `GetAll` omits the key, profiles where the PID lookup fails or no bluetoothd executable candidate is accessible or yields a parseable `--version` output, experimental mode off, adapters with neither extended advertising nor scan response support, and malformed or multi-digit-minor `--version` outputs, keeping a valid base advertisement within legacy limits in every profile. | UR-013, BR-009 | Adapter capability profile test matrix including BlueZ 5.88, absent `GetAll` key, PID lookup failure, unresolvable bluetoothd executable, malformed or multi-digit-minor version output, and experimental mode off |

### 4. Scope

#### In scope (system behaviors)

- Adapter capability query before registration requiring `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`), reading optional `SupportedSecondaryChannels` and resolving absence from `GetAll` on `org.bluez.LEAdvertisingManager1`, with a successful property read returning its value even when `GetAll` omits the key, `UnknownProperty` or `InvalidArgs` on that property read treated as absent only when `GetAll` lacks that key with the redacted optional-property notice and an empty list while keeping the query successful, failing the query with the error name only when that property read returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains that key, when that read returned another error name, when `GetAll` fails with a named error, or when a separate property read on another property fails with its error name, never parsing D-Bus message text, and evaluating scan response independently.
- Accessible bluetoothd version probing with the PID from `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name, then probing the `/proc/<pid>/exe` readlink target, absolute `/proc/<pid>/cmdline` argv[0], the known bluetoothd paths (`/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, `/usr/sbin/bluetoothd`), and the process environment `PATH` directories in order; a PID lookup failure skips both `/proc/<pid>` candidates, candidates that are inaccessible, fail, time out, or yield unparseable `--version` output are skipped, the first candidate with a parseable numeric version is used, and a redacted version-unavailable reason with an unknown version and unconfirmed experimental carriers is logged only after every candidate fails.
- Confirmation of experimental `ScanResponseManufacturerData` and `SecondaryChannel` support only when the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising), since BlueZ exposes no server-side D-Bus property that confirms client-side support, treating missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files as inconclusive evidence, after a successful capability query, leaving only the carrier whose own carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) is absent unconfirmed while a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the query and leaves both carriers unavailable, and selecting the 22-byte base fallback only when no confirmed carrier can carry the full payload.
- Treating experimental properties as unavailable when BlueZ experimental mode is off, with setup and doctor guidance to enable experimental mode for extended and scan-response carriers while keeping the base fallback valid.
- Legacy size enforcement, including the scan response omits-Flags-AD and 31-byte entry budget, and extended advertising fit check (includes Flags AD; 33-byte packet within `MaxAdvLen`).
- Extended advertising, BlueZ scan response, and 22-byte base-payload fallback selection with a warning when scan response is unsupported, support is unconfirmed, the capability query fails, or registration is rejected after carrier-order advancement reaches the base-payload fallback.
- Retry scope limited to transient registration collisions.
- Unchanged type-1 and type-3 parser behavior.
- Documentation of strategy, evidence, experimental mode, version probing, optional-property presence checks, and byte limits in later steps, including the revision 1.3 BLE advertisement spec, protocol notes, decision records, and a new task plan.

#### Out of scope (system exclusions)

| Excluded item | Reason | Deferred to |
|---------------|--------|-------------|
| Generalizing issue #23 hardware verification beyond the tested configuration | Hardware verification is limited to the documented issue #23 configuration; raw Android scan callback bytes were not independently captured | Hardware verification run |
| Executing physical adapter capability verification | Hardware-only verification remains unverified until run on hardware | Hardware verification run |
| Phone-side protocol behavior | Samsung's protocol is fixed | Never |
| Setup, doctor, README, protocol doc, BLE advertisement spec, decision-record, and task-plan edits in this requirements step | This step writes delta requirements only | Later plan steps (revision 1.3 spec, protocol notes, decision records, and task plan) |

### 5. Planned baseline requirement amendments

These baseline requirements are extended by the delta. The baseline FR-015 amendment and affected transport-spec wording land in a later documentation/spec step; this table records the intended change only and does not claim the baseline documents or transport spec are already amended.

| Baseline ID | Planned amendment (lands in a later documentation/spec step) |
|-------------|-----------|
| FR-015 | Advertiser registration retry with backoff applies only to transient registration collisions; payload-size and capability rejections advance to the next carrier in FR-043 order instead of retrying, ending at the base-payload fallback with a warning.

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
| scan response | BlueZ response data omitting Flags AD and carrying only the complete 26-byte payload of the encoded 26-byte envelope, with an empty primary ManufacturerData map; the 30-byte response entry includes 4-byte AD overhead and requires `MaxScnRspLen >= 30`, the running bluetoothd version, parsed numerically from `--version` stdout, at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing `SupportedCapabilities.MaxScnRspLen >= 30` |
| extended advertising | Adapter capability carrying the full MCF payload without the legacy limit; its extended advertising data includes Flags AD, and the built packet (3-byte Flags AD plus 4-byte manufacturer AD header plus 26-byte MCF payload, 33 bytes total) SHALL fit within `MaxAdvLen` (at least 33 bytes) with non-empty `SupportedSecondaryChannels`; requires the running bluetoothd version, parsed numerically from `--version` stdout, at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing non-empty `SupportedSecondaryChannels` |
| base-payload fallback | Registration of the 22-byte base payload within legacy limits with a warning when scan response is unsupported, support is unconfirmed, the capability query fails, or registration is rejected after carrier-order advancement exhausts the earlier carriers (extended advertising and scan response) |
| capability query | BlueZ `org.bluez.LEAdvertisingManager1` read of `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) and optional `SupportedSecondaryChannels`; `GetAll` on the interface resolves absence, a successful `SupportedSecondaryChannels` property read returns its value even when `GetAll` omits the key, `UnknownProperty` or `InvalidArgs` on that property read is treated as absent only when `GetAll` lacks that key with the redacted optional-property notice and an empty list, the query stays successful, and it fails with the error name only when that property read returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains the key, when that read returned another error name, when `GetAll` fails with a named error, or when a separate property read on another property fails with its error name, without parsing D-Bus message text |
| version probing | Resolving the running bluetoothd PID through `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name, then probing the `/proc/<pid>/exe` readlink target, `/proc/<pid>/cmdline` argv[0] when absolute, `/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, and `/usr/sbin/bluetoothd`, then the process environment `PATH` directories in order; a PID lookup failure skips both `/proc/<pid>` candidates, candidates that are inaccessible, fail, time out, or yield unparseable `--version` output are skipped, the first candidate whose stdout yields a parseable numeric version is used, and a redacted version-unavailable reason with an unknown version and unconfirmed experimental carriers is logged only after every candidate fails |
| experimental carrier confirmation | Running bluetoothd version parsed as numeric major and minor components from `--version` stdout and compared numerically, at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising); BlueZ exposes no server-side D-Bus property that confirms client-side `ScanResponseManufacturerData` or `SecondaryChannel` support; missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files are inconclusive, not proof properties are absent; after a successful capability query, an absent carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) leaves only that carrier unconfirmed while a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the query for both carriers, experimental mode off leaves both experimental carriers unconfirmed, and the 22-byte base fallback applies only when no confirmed carrier can carry the full payload |
| experimental mode | BlueZ experimental interface mode; when off, experimental properties are unavailable and the 22-byte base-payload fallback is selected |

### 8. Revision history

| Version | Date | Author | Changes |
|---------|------|--------|---------|
| 1.0 | 2026-12-21 | [Author] | Initial delta functional and non-functional requirements for GitHub issue #23 |
| 1.1 | 2026-12-22 | [Author] | Amend FR-042, FR-043, FR-046, and NFR-011 for optional `SupportedSecondaryChannels` handling, runtime BlueZ support evidence, experimental mode gating, unified fallback triggers, and setup/doctor guidance; legacy byte budgets and type-1/type-3 parsing unchanged |
| 1.2 | 2026-12-22 | [Author] | Replace runtime BlueZ introspection/property-presence confirmation with experimental carrier confirmation from running bluetoothd version at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising); name both installed XML interface paths as inconclusive when missing; limit the only-affected-carrier rule to carrier-specific optional confirmation input such as `SupportedSecondaryChannels` after a successful capability query while missing or invalid required `SupportedCapabilities` fields (`MaxAdvLen` or `MaxScnRspLen`) fail the query for both carriers; apply the 22-byte base fallback only when no confirmed carrier can carry the full payload; add the `MaxAdvLen >= 33` extended packet fit check and the extended-unavailable condition to the fallback scenarios; all other revision 1.1 content unchanged |
| 1.3 | 2026-12-23 | [Author] | Add accessible bluetoothd version probing and `GetAll`-based optional-property presence checks to FR-042, FR-043, FR-046, NFR-011, scope, scenarios, and glossary; add scenarios for executable-candidate resolution, PID lookup failure, all-candidates-failed version unknown, `GetAll` presence decision including successful property reads keeping their value when `GetAll` omits the key, `UnknownProperty`/`InvalidArgs` with key present only, other error names, a separate property read on another property failing, and unrelated named `GetAll` failures, no D-Bus message text parsing, exact 5.83 threshold, below-threshold, multi-digit-minor numeric comparison, unparseable-output skip, and unresolvable-version fallback; record that revision 1.3 spec, protocol notes, decision records, and task plan land in later steps; deferred FR-015 and transport-spec wording, byte budgets, parsing, and hardware-verification scope unchanged |
| 1.4 | 2026-12-26 | [Author] | Superseded historical design: split encoded 26-byte envelope at byte 22 for scan response (22-byte LTV-10 primary prefix plus complete 26-byte payload; 30-byte complete AD entry and `MaxScnRspLen >= 30`); retain separate standalone 22-byte LTV-6 fallback; record issue #23 hardware evidence and raw-callback limitation |
