# spec-ble-advertisement

## Metadata

| Field | Value |
|---|---|
| **Feature** | Capability-aware BLE advertisement budget, carrier selection, and base-payload fallback |
| **Parent feature** | spec-transport-lifecycle-hardening.md |
| **Sub-features** | None |
| **Requirement refs** | BR-009, UR-013, FR-042, FR-043, FR-044, FR-045, FR-046, NFR-011 |
| **Feature type** | Architecture |
| **Status** | Review |

Status values: Draft, Review, Approved, Implemented.

## Description

This specification covers GitHub issue #23: the 22-byte Samsung MCF base
manufacturer-data payload registers on adapters with a legacy advertising
limit, while adding the connected Buds type-3 record makes the manufacturer
payload 26 bytes and the legacy advertising packet 33 bytes with Flags AD and
manufacturer AD overhead, exceeding the 31-byte legacy limit and causing BlueZ
registration failures and retry loops. Revision 1.1 incorporates the follow-up
field report on Fedora 45, BlueZ 5.88, QCA9377, Galaxy S23 Ultra, and Galaxy
Buds3 Pro: `SupportedSecondaryChannels` returned
`org.freedesktop.DBus.Error.UnknownProperty` and was absent from `GetAll` while
`SupportedCapabilities` reported `MaxAdvLen=31` and `MaxScnRspLen=31`, the
installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and
`/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files were
absent, and experimental mode was not enabled. Revision 1.2 confirms
experimental carriers from the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, at or above 5.83,
BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing
the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response;
non-empty `SupportedSecondaryChannels` for extended advertising), because BlueZ
exposes no server-side D-Bus property that confirms client-side
`ScanResponseManufacturerData` or `SecondaryChannel` support. Revision 1.3
records the accessible bluetoothd version-probe resolution order: the running
bluetoothd PID comes from
`org.freedesktop.DBus.GetConnectionUnixProcessID` on
`/org/freedesktop/DBus` for the `org.bluez` bus name; candidate executables
are probed in order from the `/proc/<pid>/exe` readlink target, an absolute
`/proc/<pid>/cmdline` argv[0], the known bluetoothd paths
(`/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`,
`/usr/sbin/bluetoothd`), then the process environment `PATH` directories;
inaccessible, failing, timed-out, or unparseable `--version` candidates are
skipped; the first parseable numeric major.minor version is compared
numerically against 5.83; and only after every candidate fails is a redacted
version-unavailable reason logged with the version treated as unknown so
experimental carriers stay unconfirmed. Revision 1.3 also records the
optional-property presence contract: `GetAll` on
`org.bluez.LEAdvertisingManager1` resolves absence of
`SupportedSecondaryChannels`; a successful property read returns its value
even when `GetAll` omits the key; `UnknownProperty` or `InvalidArgs` on that
read becomes an empty list with the redacted optional-property notice only
when `GetAll` lacks the key; a present key with `UnknownProperty` or
`InvalidArgs`, another error name, an unrelated named `GetAll` failure, or a
separate property read on another property failing with
`org.freedesktop.DBus.Error.Failed` fails the capability query with the error
name; D-Bus message text is never parsed. The advertiser becomes
capability-aware: it queries adapter advertising capabilities before
registration, requires `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`)
with field validation, resolves absence of `SupportedSecondaryChannels` from
`GetAll` (treating `UnknownProperty` or `InvalidArgs` on that property read as
an empty list with a redacted log only when `GetAll` lacks the key, while
keeping the query successful and evaluating scan response independently),
applies carrier-scoped missing-input handling only after a successful
capability query and only to carrier-specific optional confirmation input,
fails the query for both carriers on a missing or invalid required
`SupportedCapabilities` field, applies the base fallback only when no confirmed
carrier can carry the full 26-byte payload, enforces the legacy, extended, and
scan response byte budgets, selects extended advertising, BlueZ scan response,
or the 22-byte base-payload fallback in FR-043 order, retries with backoff only
transient registration collisions, keeps existing type-1 and type-3 parsing
unchanged, and emits credential-free, payload-free warnings.
Requirement sources: `docs/requirements/BRD-seuil-ble-advertisement.md`,
`docs/requirements/URD-seuil-ble-advertisement.md`, and
`docs/requirements/FR-NFR-seuil-ble-advertisement.md` (BR-009, UR-013, FR-042
to FR-046, NFR-011). Decision records:
`docs/decisions/007-ble-advertisement-budget.md`,
`docs/decisions/008-ble-advertisement-capability-fallback.md`, and
`docs/decisions/009-ble-advertisement-capability-detection.md`.

This step updates `docs/PROTOCOL_SPEC.md` section 2.12, amends decision record
008 where older `UnknownProperty`-only or `/proc`-only wording conflicts with
revision 1.3, and adds decision record 009 for the follow-up fix. The README
update, setup, and doctor guidance land in a later documentation step. The
planned baseline FR-015 amendment and affected transport-spec wording also land
in a later documentation/spec step; this spec records the intended change and
does not claim those baseline documents are already amended. This spec makes no
new hardware verification claim.

Revision 1.4 aligns the carrier composition with the implementation: extended
and scan-response carriers each use the complete 26-byte LTV-10 envelope, and
the legacy fallback uses the complete 22-byte LTV-6 envelope. The retired
22+4 split experiment is historical evidence only; raw Android scanner
callback bytes were not independently captured, and the complete-envelope
The complete-envelope scan-response carrier and Samsung MCFDS behavior are verified on the specific configuration recorded in revision 1.4; raw Android callback bytes were not independently captured.

BlueZ 5.83 experimental interface assumption `[NEEDS VALIDATION]`: the external
BlueZ LEAdvertisement D-Bus interface documentation describes
`org.bluez.LEAdvertisement1` properties `ScanResponseManufacturerData` and
`SecondaryChannel`, but their behavior on BlueZ 5.83 is not verified by any
repository capture. BlueZ exposes no server-side D-Bus property that confirms
client-side `ScanResponseManufacturerData` or `SecondaryChannel` support.
Missing installed
`/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and
`/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files are
inconclusive evidence, not proof that the properties are absent. The
repository note at `daemon/src/ble/mod.rs:1515-1521` records that BlueZ's plain
`bluer` advertisement object exposes no scan-response field; the capability-aware
advertiser publishes the complete envelope of the full payload through a custom
`org.bluez.LEAdvertisement1` object with experimental
`ScanResponseManufacturerData` only when the support-confirmation predicate
confirms the carrier, and otherwise falls back to the 22-byte base payload.

Support confirmation for an experimental carrier SHALL use the running
`bluetoothd` version, from the PID returned by
`org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus`
for the `org.bluez` bus name and resolved through ordered candidate
executables: the `/proc/<pid>/exe` readlink target, an absolute
`/proc/<pid>/cmdline` argv[0], the known paths
`/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, and
`/usr/sbin/bluetoothd`, then the process environment `PATH` directories; a PID
lookup failure skips both `/proc/<pid>` candidates; each candidate runs
`--version` and is skipped when inaccessible, failing, timed out, or
unparseable; the first parseable numeric major.minor version from stdout is
compared numerically and must be at or above 5.83; only after every candidate
fails is a redacted version-unavailable reason logged with the version treated
as unknown so experimental carriers stay unconfirmed. A PID lookup failure also
leaves BlueZ experimental mode unconfirmed, because experimental mode comes
from that bluetoothd process's `-E` or `--experimental` arguments and a config
file value alone is not runtime confirmation; experimental carriers stay
unconfirmed and the base fallback applies even when a known-path or `PATH`
candidate yields a version at or above 5.83. BlueZ experimental mode
enabled, determined from that bluetoothd process's `-E` or `--experimental`
arguments (a config file value alone is not runtime confirmation); and
BlueZ-reported adapter capabilities showing the carrier:
`SupportedCapabilities.MaxScnRspLen >= 30` for scan response and non-empty
`SupportedSecondaryChannels` for extended advertising.
The missing-file rule stated in the assumption paragraph above applies.

The advertiser uses this explicit support-confirmation predicate before
selecting an experimental carrier and records the predicate result in the
capability profile, subject to the BlueZ 5.83 `[NEEDS VALIDATION]` caveat
stated above. After a successful capability query, an absent carrier-specific
optional confirmation input (such as `SupportedSecondaryChannels` for extended
advertising) leaves only that carrier unconfirmed, while a missing or invalid
required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the
capability query for both carriers. The 22-byte base-payload fallback applies
only when no confirmed carrier can carry the full 26-byte payload; carrier
selection continues in FR-043 order, ending at the base fallback with warning
(SCN-033, SCN-052).

## Components

| Component | Responsibility | Owns data | Technology |
|---|---|---|---|
| Advertiser | Owns advertisement registration lifecycle, queries capabilities before the first registration attempt, builds outgoing frames, orders carrier attempts, and fails or falls back without an oversize legacy submission | Adapter capability profile, selected carrier, active registration | Rust, `bluer` Advertisement for base legacy registration and `zbus` 5 custom `org.bluez.LEAdvertisement1` D-Bus object for experimental `ScanResponseManufacturerData` and `SecondaryChannel` properties |
| Capability probe | Reads `org.bluez.LEAdvertisingManager1` on the adapter object `/org/bluez/hciN` before registration: required `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) and optional `SupportedSecondaryChannels`. The capability query fails when `SupportedCapabilities` is absent, unreadable, or lacks `MaxAdvLen` or `MaxScnRspLen` because the field is missing, the entry is empty, or the value has the wrong type, and leaves both carriers unavailable. Presence of `SupportedSecondaryChannels` is resolved with `GetAll` on `org.bluez.LEAdvertisingManager1`. A successful `SupportedSecondaryChannels` property read returns its value even when `GetAll` omits the key. `UnknownProperty` or `InvalidArgs` on that property read becomes an empty list with the redacted optional-property notice only when `GetAll` lacks the key, keeps the capability query successful, and scan response is evaluated independently. The query fails with the error name only when that property read returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains the key, when that read returned another error name, when `GetAll` fails with a named error, or when a separate property read on another property fails with its error name; D-Bus message text is never parsed. Extended advertising is treated as available when the 33-byte extended packet (3-byte Flags AD plus 4-byte manufacturer AD header plus 26-byte payload) fits within `MaxAdvLen`, the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show non-empty `SupportedSecondaryChannels`; scan response is treated as available when `MaxScnRspLen` is at least 30 bytes, the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show `SupportedCapabilities.MaxScnRspLen >= 30`. BlueZ exposes no server-side D-Bus property that confirms client-side experimental property support. After a successful capability query, an absent carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) leaves only that carrier unconfirmed. The running bluetoothd version comes from the PID of the `org.bluez` bus name resolved with `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus`, then probed in order through the `/proc/<pid>/exe` readlink target, an absolute `/proc/<pid>/cmdline` argv[0], the known bluetoothd paths (`/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, `/usr/sbin/bluetoothd`), and the process environment `PATH` directories; a PID lookup failure skips both `/proc/<pid>` candidates and also leaves experimental mode unconfirmed (config alone is not runtime confirmation), so experimental carriers stay unconfirmed and the base fallback applies even when a known-path or `PATH` candidate yields a version at or above 5.83; inaccessible, failing, timed-out, or unparseable `--version` candidates are skipped; the first parseable numeric major.minor version is compared numerically against 5.83; and only after every candidate fails is a redacted version-unavailable reason logged with the version treated as unknown. Experimental mode comes from that process's `-E` or `--experimental` arguments, and the predicate result is recorded in the capability profile; missing `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files are inconclusive evidence, and `RegisterAdvertisement` acceptance alone is not confirmation. BlueZ 5.83 behavior of the experimental properties is an unverified assumption `[NEEDS VALIDATION]` from external BlueZ LEAdvertisement D-Bus interface documentation, so unconfirmed carrier support or experimental mode off makes that carrier unavailable and the 22-byte base fallback applies only when no confirmed carrier can carry the full payload. Re-reads after adapter reset or power-on. | Cached capability profile (extended advertising, scan response support, predicate results, probed bluetoothd candidate and version or version-unavailable reason, missing optional property log state) | BlueZ D-Bus `org.bluez.LEAdvertisingManager1` on `/org/bluez/hciN` (`zbus` 5 / `bluer`) and `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` |
| Payload budget validator | Validates exact payload lengths (26-byte LTV-10 full envelope; 22-byte LTV-6 base envelope) independently of carrier budgets; computes Flags AD and manufacturer AD overhead; enforces the 31-byte legacy total, 24-byte legacy manufacturer payload with Flags present, 33-byte extended packet fit within `MaxAdvLen`, and 31-byte scan-response entry budget (30 bytes for the complete envelope) | Payload-integrity result and byte-budget result for each candidate | Rust |
| Carrier selector | Chooses extended advertising, BlueZ scan response, or the 22-byte base-payload fallback in FR-043 order; a malformed full payload is not submitted through either full-payload carrier and is diagnosed separately from budget rejection, while a rejected extended attempt advances to scan response before the base fallback | Selected carrier and fallback reason | Rust |
| Manufacturer-data parser | Keeps existing type-1 device-context and type-3 advertisement-descriptor parsing unchanged regardless of carrier | Parsed device context and advertisement descriptor | Rust, existing parser |
| Warning and error observer | Emits fallback warnings and registration errors naming carrier, budget, and reason while excluding credentials, account secrets, and raw payload bytes | Redacted warning and error records | Rust tracing/log |

## Component boundaries

| Boundary | What crosses it | Protocol | Auth |
|---|---|---|---|
| Advertiser to BlueZ adapter | Capability read of required `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) and optional `SupportedSecondaryChannels`, `GetAll` on `org.bluez.LEAdvertisingManager1` to resolve optional-property presence, plus runtime BlueZ support-confirmation evidence (bluetoothd PID from `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name, bluetoothd version from ordered accessible candidate probing, experimental mode from the bluetoothd process `-E`/`--experimental` arguments and unconfirmed when the PID lookup fails, and BlueZ-reported adapter capabilities showing the carrier), plus registration calls `RegisterAdvertisement` and `UnregisterAdvertisement` | D-Bus `org.bluez.LEAdvertisingManager1` on adapter object `/org/bluez/hciN` and `org.freedesktop.DBus` on `/org/freedesktop/DBus` | Local system D-Bus |
| Carrier selector to payload validator | Candidate payload, exact-envelope integrity result, and byte-budget result | In-process call | None |
| Advertiser to BlueZ scan response | Custom `org.bluez.LEAdvertisement1` object exposing an empty primary `ManufacturerData` map and experimental `ScanResponseManufacturerData` containing the complete 26-byte envelope in one manufacturer AD structure, registered through `org.bluez.LEAdvertisingManager1.RegisterAdvertisement`; extended advertising uses the complete envelope and experimental `SecondaryChannel` from `SupportedSecondaryChannels`. BlueZ 5.83 property behavior is an unverified assumption `[NEEDS VALIDATION]` from external BlueZ LEAdvertisement D-Bus interface documentation; missing XML files are inconclusive evidence, and support is confirmed by the running bluetoothd version, BlueZ experimental mode, and BlueZ-reported adapter capabilities. BlueZ exposes no server-side D-Bus property that confirms client-side support. Whether the empty primary map results in no Samsung primary AD structure remains `[NEEDS VALIDATION]` pending HCI verification. | D-Bus `org.bluez.LEAdvertisement1` via `org.bluez.LEAdvertisingManager1` | Local system D-Bus |
| Advertiser to manufacturer-data parser | Incoming manufacturer data for unchanged type-1 and type-3 parsing | In-process call | None |
| Warning and error observer to logs and diagnostics | Redacted fallback and rejection records | Log and diagnostics output | None |

## Data flow

The start-to-end flow below covers the required `SupportedCapabilities` query,
optional `SupportedSecondaryChannels` presence handling through `GetAll`
(including successful reads keeping their value even when `GetAll` omits the
key, `UnknownProperty` or `InvalidArgs` becoming an empty list with a redacted
notice only when `GetAll` lacks the key, and failure with the error name on a
present key, another error name, an unrelated named `GetAll` failure, or a
separate property read on another property failing with
`org.freedesktop.DBus.Error.Failed`, without parsing D-Bus message text),
accessible bluetoothd version probing from the `org.bluez` PID through ordered
`/proc/<pid>`/known-path/`PATH` candidates with `--version` skipping, numeric
major.minor comparison against 5.83, and the redacted version-unavailable
reason when every candidate fails; a PID lookup failure skips the
`/proc/<pid>` candidates, continues known-path and `PATH` probing, and leaves
experimental mode unconfirmed because config alone is not runtime confirmation,
so experimental carriers stay unconfirmed and the base fallback applies even
when a known-path or `PATH` candidate yields a version at or above 5.83;
experimental carrier confirmation from
bluetoothd version, BlueZ experimental mode, and BlueZ-reported adapter
capabilities, carrier-scoped missing-input handling, legacy and extended/scan
response byte-budget validation, carrier selection in FR-043 order, base
fallback only when no confirmed carrier can carry the full payload,
exact 26-byte LTV-10 and 22-byte LTV-6 validation independent of carrier
budgets (missing full payload is normal, malformed full payload is
`InvalidPayload` and attempts a validated base fallback, malformed base payload
fails before registration),
registration result classification including adapter-not-ready,
transient-collision backoff, carrier advancement with unknown rejections
stopping after one advance, and the base-payload fallback with warning.

```mermaid
flowchart TD
  START(["Registration requested"]) --> CAP["Query org.bluez.LEAdvertisingManager1 on /org/bluez/hciN: required SupportedCapabilities MaxAdvLen MaxScnRspLen; read optional SupportedSecondaryChannels"]
  CAP --> OPROP["Resolve optional SupportedSecondaryChannels presence: successful read keeps value even when GetAll omits key; UnknownProperty or InvalidArgs with GetAll lacking key gives empty list and redacted notice; key present, other error name, named GetAll failure, or separate property read failure fails query with error name; never parse D-Bus text"]
  OPROP --> VPROBE["Resolve org.bluez PID via org.freedesktop.DBus.GetConnectionUnixProcessID on /org/freedesktop/DBus; probe /proc/pid/exe, absolute /proc/pid/cmdline argv0, /usr/libexec/bluetooth/bluetoothd, /usr/lib/bluetooth/bluetoothd, /usr/sbin/bluetoothd, PATH dirs with --version; skip inaccessible, failing, timed-out, or unparseable; first parseable numeric major.minor compared numerically to 5.83; all failed gives redacted reason and unknown version; PID lookup failure skips /proc candidates, continues known/PATH probes, and leaves experimental mode unconfirmed so experimental carriers stay unconfirmed"]
  VPROBE --> CAPOK{"Capability query succeeded with valid MaxAdvLen and MaxScnRspLen?"}
  CAPOK -->|no: required field missing, empty, wrong type, or named optional-property/GetAll failure| CONSERV["Conservative profile: extended advertising unavailable, scan response unavailable; log capability warning naming error"]
  CAPOK -->|yes: optional property empty-list state or returned value, version found or unknown, experimental mode confirmed/off/unconfirmed, redacted logs| PAYLOAD{"Full payload missing or exactly 26-byte LTV-10?"}
  PAYLOAD -->|missing: full mode not applicable| BASECHECK{"Base LTV-6 payload exactly 22 bytes?"}
  BASECHECK -->|yes| BG1{"Legacy base guard: 3 Flags + 4 header + 22 = 29 <= 31"}
  BASECHECK -->|no| BASEINVALID["Fail construction for InvalidPayload before BlueZ registration"]
  BG1 -->|pass| LEGACY["Submit valid legacy base advertisement"]
  BG1 -->|fail| LOCALREJ["Reject locally; never submit oversize legacy payload"]
  PAYLOAD -->|valid 26-byte envelope| EXT{"Extended confirmed: 3 Flags + 4 header + 26 = 33 <= MaxAdvLen, non-empty SupportedSecondaryChannels, bluetoothd version >= 5.83, experimental mode on?"}
  EXT -->|yes| SUBEXT["Register extended advertising with full 26-byte MCF payload via LEAdvertisement1 SecondaryChannel"]
  EXT -->|no| SR{"Scan response confirmed: MaxScnRspLen >= 30, bluetoothd version >= 5.83, experimental mode on?"}
  SR -->|yes| SRGUARD{"Scan guard: complete 26-byte envelope + 4-byte header = 30 <= 31; no Flags AD"}
  SRGUARD -->|pass| SUBSR["Register empty primary ManufacturerData map and complete 26-byte envelope via ScanResponseManufacturerData"]
  SRGUARD -->|fail| BASEFALLBACKVALID
  SR -->|no| BASEFALLBACKVALID
  CONSERV --> BASEFALLBACKVALID
  BASEFALLBACKVALID{"Fallback LTV-6 payload exactly 22 bytes?"}
  BASEFALLBACKVALID -->|yes| BG2{"Base fallback guard: 3 Flags + 4 header + 22 = 29 <= 31"}
  BASEFALLBACKVALID -->|no| BASEINVALID
  BG2 -->|pass| FALLBACK["Register 22-byte base payload within legacy limits; emit fallback warning"]
  BG2 -->|fail| LOCALREJ
  PAYLOAD -->|present but not 26 bytes| INVALID["Record InvalidPayload; do not use extended or scan-response carrier"]
  INVALID --> BASEFALLBACKVALID
  SUBEXT --> RESULT{"BlueZ registration result"}
  SUBSR --> RESULT
  LEGACY --> RESULT
  FALLBACK --> RESULT
  RESULT -->|accepted| ACTIVE(["Advertisement active"])
  RESULT -->|AlreadyExists or InProgress: transient collision| BACKOFF["Retry with backoff under existing retry policy"]
  BACKOFF --> RESULT
  RESULT -->|NotReady: adapter not ready| NOTREADY(["Report adapter-not-ready failure without advancing carrier or backoff retry; lifecycle re-registers after power-on"])
  RESULT -->|payload-size or capability rejection| ADVANCE{"Next untried carrier in FR-043 order?"}
  RESULT -->|unknown rejection| UNKNOWN{"Unknown advance already used?"}
  UNKNOWN -->|no| ADVANCE
  UNKNOWN -->|yes| FAILED(["Report registration failure naming rejected carrier and class; no retry loop"])
  ADVANCE -->|just rejected extended; scan response untried and available| SRGUARD
  ADVANCE -->|scan response unavailable or just rejected; base fallback untried| BG2
  ADVANCE -->|no untried carrier remains| FAILED
  LOCALREJ --> FAILED
```

### Requirement: Capability query and legacy size enforcement

The advertiser SHALL query the adapter's advertising capabilities from the BlueZ `org.bluez.LEAdvertisingManager1` interface on the adapter object (`/org/bluez/hciN`), requiring `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) and reading optional `SupportedSecondaryChannels` before registration. It SHALL fail the capability query when `SupportedCapabilities` is absent, unreadable, or lacks `MaxAdvLen` or `MaxScnRspLen` because the field is missing, the entry is empty, or the value has the wrong type, leaving both carriers unavailable. It SHALL query `GetAll` on `org.bluez.LEAdvertisingManager1` to determine whether `SupportedSecondaryChannels` is present. A successful `SupportedSecondaryChannels` property read SHALL return its value even when `GetAll` omits the key. It SHALL treat `UnknownProperty` or `InvalidArgs` on that property read as absent only when `GetAll` lacks the key, log the redacted optional-property notice without payload, account, or credential data, use an empty list, keep the capability query successful, and evaluate scan response support independently. It SHALL fail the capability query with the error name only when that property read returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains the key, when that read returned another error name, when `GetAll` fails with a named error, or when a separate property read on another property fails with its error name, and SHALL never parse D-Bus message text. It SHALL resolve the running bluetoothd PID through `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name, then probe candidate executables in order: the `/proc/<pid>/exe` readlink target, `/proc/<pid>/cmdline` argv[0] when absolute, the known bluetoothd paths (`/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, `/usr/sbin/bluetoothd`), then the directories in the process environment `PATH` in order. When the PID lookup fails it SHALL skip both `/proc/<pid>` candidates and continue with the known paths and `PATH`. A PID lookup failure SHALL also leave BlueZ experimental mode unconfirmed because experimental mode is determined from that bluetoothd process's `-E` or `--experimental` arguments and a config file value alone is not runtime confirmation, so experimental carriers stay unconfirmed and the 22-byte base-payload fallback applies even when a known-path or `PATH` candidate yields a parseable version at or above 5.83. It SHALL run `--version` on each candidate and skip any candidate that is inaccessible, fails, times out, or yields unparseable output, using the first candidate whose stdout yields a parseable version and, only after every candidate fails, logging a redacted version-unavailable reason and treating the version as unknown so experimental carriers stay unconfirmed. It SHALL parse the version as numeric major and minor components from `--version` stdout and compare numerically against 5.83. It SHALL confirm experimental `ScanResponseManufacturerData` and `SecondaryChannel` support only when the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled (determined from that bluetoothd process's `-E` or `--experimental` arguments; a config file value alone is not runtime confirmation, and a PID lookup failure leaves the mode unconfirmed), and BlueZ-reported adapter capabilities show the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising), because BlueZ exposes no server-side D-Bus property that confirms client-side property support. It SHALL treat missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files as inconclusive evidence, treat experimental properties as unavailable when BlueZ experimental mode is off, and after a successful capability query leave only the carrier whose own carrier-specific optional confirmation input is absent unconfirmed while a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the capability query for both carriers. It SHALL select the 22-byte base fallback only when no confirmed carrier can carry the full 26-byte payload. It SHALL enforce the legacy byte budgets before every submission: at most 31 bytes total legacy advertising data including Flags AD and manufacturer AD overhead, at most 24 bytes for one legacy manufacturer payload when Flags AD is present, 33 bytes for the extended packet (3-byte Flags AD + 4-byte manufacturer header + 26-byte payload), and at most 31 bytes for a scan-response manufacturer AD entry without Flags AD (4-byte header + payload). The full LTV-10 payload SHALL be exactly 26 bytes and the base LTV-6 payload SHALL be exactly 22 bytes, validated independently of these budgets. `None` SHALL mean no primary Samsung manufacturer entry, `Some(non-empty)` one entry, and `Some(empty)` an invalid payload; in scan-response mode the primary `ManufacturerData` map SHALL be empty and `ScanResponseManufacturerData` SHALL contain the complete 26-byte envelope. A missing full payload SHALL be normal when full-payload advertising is not applicable. A present malformed full payload SHALL produce `InvalidPayload`, not `PayloadSizeRejected`, SHALL NOT be submitted through extended or scan-response advertising, and SHALL fall back to a separately validated base payload. A malformed base payload SHALL fail advertisement construction before BlueZ registration. Integrity errors SHALL NOT be classified or reported as carrier-budget failures.

The primary manufacturer-data representation preserves absence: `None` means no
Samsung entry, `Some(non-empty payload)` means one Samsung entry, and
`Some(empty payload)` is invalid.

#### Scenario SCN-001: Capability query precedes registration

- **GIVEN** the advertiser has not yet queried adapter advertising capabilities
- **WHEN** the advertiser begins registration
- **THEN** it queries `org.bluez.LEAdvertisingManager1` on the adapter object `/org/bluez/hciN`, requiring `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`), reading optional `SupportedSecondaryChannels` and resolving absence from `GetAll` on `org.bluez.LEAdvertisingManager1` while a successful property read returns its value even when `GetAll` omits the key
- **AND** it probes the running bluetoothd version through ordered executable candidates using the `org.bluez` PID from `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus`, skipping inaccessible, failing, timed-out, or unparseable candidates, and records the support-confirmation predicate result (running bluetoothd version, experimental mode, and adapter capabilities) before the first registration attempt

#### Scenario SCN-036: Missing or UnknownProperty/InvalidArgs SupportedSecondaryChannels is an empty list

- **GIVEN** `SupportedCapabilities` reports `MaxAdvLen` and `MaxScnRspLen` and `SupportedSecondaryChannels` is missing or its property read returns `org.freedesktop.DBus.Error.UnknownProperty` or `org.freedesktop.DBus.Error.InvalidArgs` while `GetAll` on `org.bluez.LEAdvertisingManager1` lacks that key
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query succeeds
- **AND** `SupportedSecondaryChannels` is treated as an empty list
- **AND** the optional-property notice is logged without payload, account, or credential data
- **AND** scan response support is evaluated independently

#### Scenario SCN-037: Missing optional property does not disable scan response

- **GIVEN** `SupportedSecondaryChannels` is missing or its property read returns `UnknownProperty` or `InvalidArgs` with `GetAll` lacking the key, the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show `SupportedCapabilities.MaxScnRspLen >= 30`
- **WHEN** the capability query completes
- **THEN** extended advertising is unavailable
- **AND** scan response is evaluated independently as available

#### Scenario SCN-038: Required SupportedCapabilities failure fails query

- **GIVEN** `SupportedCapabilities` is absent, unreadable, or present but lacks `MaxAdvLen` or `MaxScnRspLen` because the field is missing, the entry is empty, or the value has the wrong type
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query fails
- **AND** extended advertising and scan response are treated as unavailable
- **AND** the advertiser selects the 22-byte base-payload fallback with a warning

#### Scenario SCN-039: Experimental carriers confirmed from BlueZ version, experimental mode, and adapter capabilities

- **GIVEN** the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show `SupportedCapabilities.MaxScnRspLen >= 30` and non-empty `SupportedSecondaryChannels`
- **WHEN** the support-confirmation predicate evaluates the experimental carriers
- **THEN** experimental `ScanResponseManufacturerData` and `SecondaryChannel` carriers are confirmed because BlueZ exposes no server-side D-Bus property that confirms client-side support
- **AND** the predicate result is recorded in the capability profile

#### Scenario SCN-040: Missing BlueZ XML files are inconclusive evidence

- **GIVEN** the installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files are absent, the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier
- **WHEN** the support-confirmation predicate evaluates experimental support
- **THEN** the missing files at `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` are treated as inconclusive evidence, not proof that the properties are absent
- **AND** support confirmation uses the running bluetoothd version, BlueZ experimental mode, and BlueZ-reported adapter capabilities

#### Scenario SCN-041: Experimental mode off makes experimental properties unavailable

- **GIVEN** BlueZ experimental mode is off
- **WHEN** the support-confirmation predicate evaluates experimental `ScanResponseManufacturerData` and `SecondaryChannel` support
- **THEN** both experimental properties are treated as unavailable
- **AND** the 22-byte base-payload fallback is selected

#### Scenario SCN-052: Absent confirmation input leaves only the affected carrier unconfirmed

- **GIVEN** the capability query has succeeded, an optional carrier-specific confirmation input for one experimental carrier (such as `SupportedSecondaryChannels` for extended advertising) is absent, and the other carrier's confirmation inputs are present and satisfied
- **WHEN** the support-confirmation predicate evaluates the experimental carriers
- **THEN** only the carrier whose own carrier-specific optional confirmation input is absent is unconfirmed
- **AND** the carrier whose confirmation inputs are present and satisfied remains confirmed
- **AND** a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the capability query for both carriers instead of applying this rule
- **AND** the 22-byte base-payload fallback applies only when no confirmed carrier can carry the full payload, with a warning when selected

#### Scenario SCN-053: Optional property presence is decided by GetAll

- **GIVEN** the advertiser queries adapter advertising capabilities
- **WHEN** it reads the optional `SupportedSecondaryChannels` property
- **THEN** it queries `GetAll` on `org.bluez.LEAdvertisingManager1` to resolve an absent `SupportedSecondaryChannels` property
- **AND** it never parses D-Bus error message text to infer presence

#### Scenario SCN-054: Successful optional property read returns its value when GetAll omits the key

- **GIVEN** `SupportedCapabilities` is present with valid `MaxAdvLen` and `MaxScnRspLen`, the property read of `SupportedSecondaryChannels` on `org.bluez.LEAdvertisingManager1` succeeds and returns a non-empty value, and `GetAll` lacks the `SupportedSecondaryChannels` key
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query succeeds
- **AND** `SupportedSecondaryChannels` keeps the value returned by the successful property read instead of an empty list
- **AND** extended advertising support is evaluated from that returned value

#### Scenario SCN-055: Property read error with key present fails capability query

- **GIVEN** the property read of `SupportedSecondaryChannels` returned `UnknownProperty` or `InvalidArgs` and `GetAll` on `org.bluez.LEAdvertisingManager1` contains the `SupportedSecondaryChannels` key
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query fails with the error name
- **AND** extended advertising and scan response are treated as unavailable
- **AND** the advertiser selects the 22-byte base-payload fallback with a warning

#### Scenario SCN-056: Other property read error names fail capability query

- **GIVEN** the property read of `SupportedSecondaryChannels` returns `org.freedesktop.DBus.Error.Failed`, an error name other than `UnknownProperty` or `InvalidArgs`
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query fails with the error name `org.freedesktop.DBus.Error.Failed`
- **AND** extended advertising and scan response are treated as unavailable
- **AND** the advertiser selects the 22-byte base-payload fallback with a warning
- **AND** D-Bus message text is not parsed

#### Scenario SCN-057: Separate property read on another property fails capability query

- **GIVEN** a separate property read on another `org.bluez.LEAdvertisingManager1` property returns `org.freedesktop.DBus.Error.Failed`
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query fails with the error name `org.freedesktop.DBus.Error.Failed`
- **AND** extended advertising and scan response are treated as unavailable
- **AND** the advertiser selects the 22-byte base-payload fallback with a warning
- **AND** D-Bus message text is not parsed

#### Scenario SCN-058: Unrelated GetAll failure fails capability query

- **GIVEN** `GetAll` on `org.bluez.LEAdvertisingManager1` fails with `org.freedesktop.DBus.Error.Failed`
- **WHEN** the advertiser queries adapter advertising capabilities before registration
- **THEN** the capability query fails with the error name `org.freedesktop.DBus.Error.Failed`
- **AND** extended advertising and scan response are treated as unavailable
- **AND** the advertiser selects the 22-byte base-payload fallback with a warning
- **AND** D-Bus message text is not parsed

#### Scenario SCN-059: Bluetoothd version resolved from accessible executable candidates

- **GIVEN** `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` returns the running `org.bluez` bus-name PID and more than one executable candidate exists
- **WHEN** the advertiser probes the bluetoothd version
- **THEN** it probes in this order: the `/proc/<pid>/exe` readlink target, `/proc/<pid>/cmdline` argv[0] when that path is absolute, the known paths `/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, and `/usr/sbin/bluetoothd`, then the directories in the process environment's `PATH` in order
- **AND** it runs `--version` on each candidate, skipping any candidate that is inaccessible, fails, times out, or yields unparseable output
- **AND** it uses the first candidate whose stdout yields a parseable version

#### Scenario SCN-060: PID lookup failure skips proc candidates, leaves experimental mode unconfirmed, and continues

- **GIVEN** `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name fails
- **WHEN** the advertiser probes the bluetoothd version and evaluates support confirmation
- **THEN** it skips both the `/proc/<pid>/exe` and `/proc/<pid>/cmdline` candidates
- **AND** it continues with the known bluetoothd paths `/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, and `/usr/sbin/bluetoothd`, then the process environment `PATH` directories in order
- **AND** it uses the first candidate whose `--version` stdout yields a parseable version
- **AND** a PID lookup failure leaves BlueZ experimental mode unconfirmed because experimental mode comes from that bluetoothd process's `-E` or `--experimental` arguments and a config file value alone is not runtime confirmation
- **AND** experimental carriers stay unconfirmed and the 22-byte base-payload fallback is selected with a warning even when a known-path or `PATH` candidate yields a parseable version at or above 5.83

#### Scenario SCN-061: No accessible bluetoothd executable leaves version unknown

- **GIVEN** every bluetoothd executable candidate is inaccessible, or its `--version` fails, times out, or yields unparseable output
- **WHEN** the advertiser probes the bluetoothd version
- **THEN** it logs a redacted version-unavailable reason without payload, account, or credential data only after every candidate fails
- **AND** it treats the running bluetoothd version as unknown
- **AND** experimental carriers stay unconfirmed

#### Scenario SCN-062: Bluetoothd version exact 5.83 threshold accepted

- **GIVEN** the first candidate whose `--version` stdout parses to numeric major 5 and minor 83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier
- **WHEN** the support-confirmation predicate evaluates the experimental carrier
- **THEN** the version is compared numerically as equal to the 5.83 threshold
- **AND** the experimental carrier is confirmed

#### Scenario SCN-063: Bluetoothd version below 5.83 threshold leaves carrier unconfirmed

- **GIVEN** the first candidate whose `--version` stdout parses to numeric major 5 and minor 82, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier
- **WHEN** the support-confirmation predicate evaluates experimental carrier support
- **THEN** the numeric version comparison places 5.82 below the 5.83 threshold
- **AND** the experimental carrier stays unconfirmed
- **AND** the 22-byte base-payload fallback is selected with a warning

#### Scenario SCN-064: Bluetoothd multi-digit minor version compared numerically

- **GIVEN** the first candidate whose `--version` stdout parses to numeric major 5 and minor 100, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier
- **WHEN** the support-confirmation predicate evaluates the experimental carrier
- **THEN** numeric comparison treats 5.100 as greater than 5.83 rather than comparing the text "100" and "83"
- **AND** the experimental carrier is confirmed

#### Scenario SCN-065: Unparseable bluetoothd version output skips candidate

- **GIVEN** a candidate executable is accessible but its `--version` stdout does not yield numeric major and minor version components, and a later candidate yields a parseable version at or above 5.83
- **WHEN** the advertiser probes the bluetoothd version
- **THEN** it treats the unparseable output as a failed candidate and skips to the next candidate
- **AND** it uses the later candidate's parseable version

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

#### Scenario SCN-006: Complete envelope fits scan response at its capability threshold

- **GIVEN** `MaxScnRspLen` is 30 bytes and the complete 26-byte LTV-10 envelope is carried by a BlueZ scan response
- **WHEN** the advertiser builds the scan response data
- **THEN** the scan response omits Flags AD
- **AND** its full manufacturer AD entry is 30 bytes (26-byte payload plus 4-byte manufacturer AD header)
- **AND** the scan response entry stays within the 31-byte limit
- **AND** `MaxScnRspLen=29` is insufficient while `MaxScnRspLen=30` is sufficient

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

The carrier selector SHALL choose: (1) scan-response advertising with an empty primary `ManufacturerData` map and the complete 26-byte envelope in one `ScanResponseManufacturerData` entry, when the scan-response carrier is confirmed (`MaxScnRspLen >= 30`); (2) extended advertising with the complete 26-byte LTV-10 envelope in primary `ManufacturerData` and no scan-response manufacturer data, when the 33-byte extended packet fits `MaxAdvLen` and the extended carrier is confirmed; or (3) the complete 22-byte LTV-6 base envelope in primary `ManufacturerData` and no scan response, within legacy limits. The full-payload carriers require the running bluetoothd version at or above 5.83, BlueZ experimental mode enabled, and their BlueZ-reported adapter capability confirmation. No envelope splitting, duplicate Samsung company-ID entry, or receiver-side concatenation or reassembly is part of the current design. The 22-byte fallback applies only when no confirmed carrier can carry the full payload, and a rejected scan-response attempt advances to extended advertising before base fallback. A missing full payload is normal when full-payload mode is not applicable. A present full payload whose length is not exactly 26 bytes SHALL produce a distinct `InvalidPayload` outcome, SHALL NOT be submitted through either full-payload carrier, and SHALL trigger an attempt to use the independently validated base payload; a malformed 22-byte base LTV-6 payload SHALL fail construction before BlueZ registration. Payload integrity validation is independent of byte-budget checks and SHALL NOT be reported as `PayloadSizeRejected`. Setup and doctor guidance is deferred to a later documentation step and SHALL mention enabling BlueZ experimental mode while keeping the base fallback valid.

| Carrier | Primary `ManufacturerData` | `ScanResponseManufacturerData` |
|---|---|---|
| Extended | Complete 26-byte LTV-10 envelope | None |
| Scan response | Empty manufacturer map; no Samsung entry | Complete 26-byte LTV-10 envelope |
| Legacy/base fallback | Complete 22-byte LTV-6 envelope | None |

#### Scenario SCN-009: Extended advertising used when scan response is unavailable

- **GIVEN** the adapter supports extended advertising (`MaxAdvLen` at least 33 bytes for the 3-byte Flags AD plus 4-byte manufacturer AD header plus 26-byte payload, and `SupportedSecondaryChannels` non-empty), scan response is unavailable or unconfirmed, the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and the full MCF payload is 26 bytes
- **WHEN** the advertiser registers the advertisement
- **THEN** the full 26-byte MCF payload is carried in extended advertising through `org.bluez.LEAdvertisement1` with `SecondaryChannel` from `SupportedSecondaryChannels`
- **AND** the extended advertising data includes Flags AD and the 33-byte packet fits within `MaxAdvLen`
- **AND** the advertiser does not depend on scan response

#### Scenario SCN-010: Scan response preferred when both carriers are available

- **GIVEN** the adapter supports both extended advertising and scan response, the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, BlueZ-reported adapter capabilities show `SupportedCapabilities.MaxScnRspLen >= 30` and non-empty `SupportedSecondaryChannels`, and the full MCF payload is 26 bytes
- **WHEN** the carrier selector chooses a strategy
- **THEN** scan response is selected
- **AND** no extended advertising registration is attempted

#### Scenario SCN-011: Scan response carries the complete MCF envelope

- **GIVEN** the adapter does not support extended advertising, the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, BlueZ-reported adapter capabilities show `SupportedCapabilities.MaxScnRspLen >= 30`, and legacy advertising cannot fit the full 26-byte payload
- **WHEN** the advertiser registers the advertisement
- **THEN** primary `ManufacturerData` is an empty manufacturer map with no Samsung entry
- **AND** `ScanResponseManufacturerData` contains the complete 26-byte LTV-10 envelope in one entry
- **AND** the scan response omits Flags AD and its full manufacturer AD entry is 30 bytes (4-byte header plus 26-byte payload)
- **AND** no duplicate Samsung company-ID entry or receiver-side concatenation or reassembly is required
- **AND** HCI verification on the documented setup showed primary advertising data length 0 and scan-response length 30, with the complete 26-byte MCF payload in scan response

#### Scenario SCN-012: Scan response below capability threshold falls back to base payload

- **GIVEN** the adapter supports neither extended advertising nor scan response (`SupportedCapabilities.MaxScnRspLen` below 30, and either `MaxAdvLen` below 33 or `SupportedSecondaryChannels` empty, or experimental confirmation inputs absent) and the full payload cannot fit legacy advertising
- **WHEN** the advertiser cannot place the full payload
- **THEN** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

#### Scenario SCN-013: Scan response rejected falls back to base payload

- **GIVEN** the advertiser attempts scan response delivery with the full payload after any rejected extended advertising attempt has advanced to it
- **WHEN** BlueZ rejects the scan response registration
- **THEN** the advertiser does not retry the rejected scan response carrier in a loop
- **AND** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

#### Scenario SCN-014: Base-payload fallback stays within legacy limits

- **GIVEN** the advertiser selects the 22-byte base-payload fallback
- **WHEN** it registers the legacy advertisement
- **THEN** the legacy advertising data is 29 bytes total including Flags AD and manufacturer AD overhead
- **AND** the manufacturer payload is 22 bytes with Flags AD present
- **AND** both stay within the 31-byte total and 24-byte manufacturer payload limits

#### Scenario SCN-033: Experimental scan response support unconfirmed or rejected falls back to base payload

- **GIVEN** the adapter reports `MaxScnRspLen` at least 30 bytes, and either the running bluetoothd version is below 5.83 or BlueZ experimental mode is off, or the confirmed scan response carrier is rejected by `org.bluez.LEAdvertisingManager1.RegisterAdvertisement` after any confirmed extended advertising carrier was unavailable or already rejected
- **WHEN** the advertiser selects the next carrier with the full payload
- **THEN** unconfirmed scan response support or experimental mode off treats scan response as unavailable without attempting the custom property, and a rejected confirmed `ScanResponseManufacturerData` property is classified as capability rejection
- **AND** it does not enter a backoff retry loop
- **AND** a rejected confirmed extended advertising attempt advances to a confirmed scan response carrier first in FR-043 order when scan response is available (SCN-047); the base-payload fallback applies only when no confirmed carrier can carry the full 26-byte payload
- **AND** it registers the 22-byte base payload within legacy limits and emits a warning naming the fallback
- **AND** this fallback applies when scan response support cannot be confirmed or is rejected

#### Scenario SCN-042: Extended advertising exact MaxAdvLen boundary accepted

- **GIVEN** the built extended advertising data carries Flags AD, the 4-byte manufacturer AD header, and the full 26-byte MCF payload (33 bytes total), `MaxAdvLen` is exactly 33 bytes, the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and `SupportedSecondaryChannels` is non-empty
- **WHEN** the capability check evaluates extended advertising fit
- **THEN** the 33-byte extended packet is treated as fitting within `MaxAdvLen`
- **AND** extended advertising is treated as available

#### Scenario SCN-043: Extended advertising below MaxAdvLen boundary advances to next carrier

- **GIVEN** the built extended advertising data is 33 bytes total and `MaxAdvLen` is 32 bytes
- **WHEN** the capability check evaluates extended advertising fit
- **THEN** extended advertising is treated as unavailable
- **AND** the advertiser advances to the next carrier in FR-043 order
- **AND** the 22-byte base-payload fallback applies when scan response is unsupported or unconfirmed even though the extended carrier's version, experimental mode, and `SupportedSecondaryChannels` confirmation inputs are present

#### Scenario SCN-044: Experimental mode off selects base-payload fallback

- **GIVEN** BlueZ experimental mode is off and the full MCF payload is 26 bytes
- **WHEN** the advertiser selects the advertisement strategy
- **THEN** experimental `SecondaryChannel` and `ScanResponseManufacturerData` properties are treated as unavailable
- **AND** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

#### Scenario SCN-045: Support unconfirmed falls back to base payload

- **GIVEN** `MaxScnRspLen` is at least 30 bytes, but the running bluetoothd version is below 5.83 or unknown or BlueZ experimental mode is off, leaving the experimental `ScanResponseManufacturerData` carrier unconfirmed
- **WHEN** the advertiser selects the advertisement strategy
- **THEN** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

#### Scenario SCN-046: Capability query fails falls back to base payload

- **GIVEN** the capability query fails
- **WHEN** the advertiser selects the advertisement strategy
- **THEN** extended advertising and scan response are treated as unavailable
- **AND** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

#### Scenario SCN-047: Extended advertising rejected advances to scan response

- **GIVEN** the advertiser attempts extended advertising delivery with the full 26-byte payload, the running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show `SupportedCapabilities.MaxScnRspLen >= 30`
- **WHEN** BlueZ rejects the extended advertising registration
- **THEN** the advertiser does not retry the rejected extended carrier in a loop
- **AND** it advances to scan response delivery with the full payload in FR-043 order
- **AND** it does not fall back directly to the 22-byte base payload

#### Scenario SCN-048: Extended advertising rejected with scan response unavailable falls back to base payload

- **GIVEN** the advertiser attempts extended advertising delivery with the full 26-byte payload and scan response is unsupported or unconfirmed
- **WHEN** BlueZ rejects the extended advertising registration
- **THEN** the advertiser does not retry the rejected extended carrier in a loop
- **AND** it advances through FR-043 order to the 22-byte base-payload fallback within legacy limits
- **AND** it emits a warning naming the base-payload fallback

#### Scenario SCN-049: Scan response rejected falls back to base payload after carrier advancement

- **GIVEN** the advertiser attempts scan response delivery with the full payload after any rejected extended advertising attempt has advanced to it
- **WHEN** BlueZ rejects the scan response registration
- **THEN** the advertiser does not retry the rejected scan response carrier in a loop
- **AND** the advertiser registers the 22-byte base payload within legacy limits
- **AND** it emits a warning naming the base-payload fallback

#### Scenario SCN-067: Malformed full payload is distinct from carrier-budget rejection

- **GIVEN** the full LTV-10 payload is missing because full-payload mode is not applicable, or is present with a length other than exactly 26 bytes (including empty, short, and oversized payloads)
- **WHEN** the advertiser builds candidates for the confirmed carriers
- **THEN** a missing full payload is treated as normal and does not create an `InvalidPayload` diagnostic
- **AND** a present malformed payload is recorded as `InvalidPayload`, not `PayloadSizeRejected`, without inconsistent `required_bytes` or `limit_bytes`
- **AND** a malformed full payload is not submitted through extended advertising or scan response
- **AND** the advertiser attempts a separately validated 22-byte LTV-6 base fallback

#### Scenario SCN-068: Malformed base payload stops construction before registration

- **GIVEN** the full payload is unavailable or malformed and the base LTV-6 payload is not exactly 22 bytes, including an empty payload
- **WHEN** the advertiser builds the fallback candidate
- **THEN** candidate construction fails clearly for invalid payload integrity
- **AND** the error is not classified as a carrier-budget rejection
- **AND** no BlueZ registration attempt occurs

### Requirement: Retry scope for registration failures

The advertiser SHALL retry registration with backoff only for transient registration collisions (`org.bluez.Error.AlreadyExists` or `org.bluez.Error.InProgress`), SHALL advance to the next untried carrier in FR-043 order without a backoff retry loop for payload-size or capability rejections, with that carrier-order advancement ending at the 22-byte base-payload fallback, SHALL record unknown errors (including `org.bluez.Error.Failed`) as `unknown` and advance them at most once without a backoff retry loop, and SHALL report adapter-not-ready (`org.bluez.Error.NotReady`) failure without advancing carriers or entering a backoff retry loop.

Registration outcomes map BlueZ and D-Bus conditions as follows. The registration loop becomes classification-aware under this contract:

| Outcome class | BlueZ or D-Bus condition | Handling |
|---|---|---|
| transient registration collision | `org.bluez.Error.AlreadyExists` (advertisement object already registered) or `org.bluez.Error.InProgress` | Retry with backoff under the existing retry policy |
| invalid payload | Full payload is present but not exactly 26 bytes, or base payload is not exactly 22 bytes | Emit `InvalidPayload`; do not report budget fields for malformed data; skip both full-payload carriers and attempt valid base fallback, or stop construction before registration if base is malformed |
| payload-size rejection (local) | A valid candidate exceeds 31-byte legacy total, 24-byte legacy manufacturer payload with Flags present, or 31-byte scan response manufacturer AD entry | Do not submit to BlueZ; advance to next untried carrier |
| payload-size rejection (BlueZ) | `org.bluez.Error.InvalidArguments` on registration of a legacy advertisement candidate without experimental `ScanResponseManufacturerData` or `SecondaryChannel` properties | Do not retry; advance to next untried carrier |
| capability rejection | `org.bluez.Error.NotSupported`, `org.bluez.Error.NotPermitted`, or `org.bluez.Error.InvalidArguments`/`org.freedesktop.DBus.Error.InvalidArgs` for a registration that includes experimental `ScanResponseManufacturerData` or `SecondaryChannel` property, or adapter capability (`MaxAdvLen`, `MaxScnRspLen`, `SupportedSecondaryChannels`) insufficient | Do not retry; advance to next untried carrier in FR-043 order |
| adapter not ready | `org.bluez.Error.NotReady` | Do not backoff retry and do not advance carriers; report failure naming the carrier and adapter-not-ready class; lifecycle re-registers after power-on |
| unknown | any other D-Bus error, including `org.bluez.Error.Failed` | Do not backoff retry; record as `unknown`, advance at most once to the next untried carrier, and report failure naming the final carrier and `unknown` when no untried carrier remains or after that single advance has been used |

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
- **AND** `org.bluez.Error.NotSupported`, `org.bluez.Error.NotPermitted`, and `org.bluez.Error.InvalidArguments`/`org.freedesktop.DBus.Error.InvalidArgs` on a registration with experimental `ScanResponseManufacturerData` or `SecondaryChannel` property map to capability rejection
- **AND** `org.bluez.Error.Failed` maps to `unknown`
- **AND** `org.bluez.Error.NotReady` maps to adapter-not-ready failure without a backoff retry and without advancing carriers

#### Scenario SCN-035: Unknown registration error does not enter backoff loop

- **GIVEN** BlueZ returns an unrecognized D-Bus error or `org.bluez.Error.Failed`
- **WHEN** the advertiser processes the rejection
- **THEN** it records the outcome class as `unknown` and does not enter a backoff retry loop
- **AND** it advances at most once to the next untried carrier in FR-043 order
- **AND** it reports registration failure naming the final carrier and `unknown` class when no untried carrier remains or after its single advance is used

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

The documentation SHALL record the capability-aware advertising strategy, experimental carrier confirmation (running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing `SupportedCapabilities.MaxScnRspLen >= 30` for scan response or non-empty `SupportedSecondaryChannels` for extended advertising, with no server-side D-Bus property confirming client-side support and missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files inconclusive), accessible bluetoothd version probing (PID from `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name, then probe order of the `/proc/<pid>/exe` readlink target, absolute `/proc/<pid>/cmdline` argv[0], known bluetoothd paths, and process environment `PATH` directories, with PID lookup failure skipping the `/proc/<pid>` candidates, continuing known-path and `PATH` probing, and also leaving experimental mode unconfirmed because a config file value alone is not runtime confirmation so experimental carriers stay unconfirmed and the base fallback applies even when a known-path or `PATH` candidate yields a version at or above 5.83, and each candidate skipped unless its `--version` stdout yields a parseable numeric version, redacted version-unavailable reason with unknown version and unconfirmed experimental carriers only after every candidate fails; numeric major.minor comparison to 5.83), the BlueZ experimental mode requirement, capability query handling of required `SupportedCapabilities` and optional `SupportedSecondaryChannels` (`GetAll` on `org.bluez.LEAdvertisingManager1` resolves absence; a successful property read returns its value even when `GetAll` omits the key; `UnknownProperty` or `InvalidArgs` on that property read is absent only when `GetAll` lacks the key with the redacted optional-property notice and an empty list; fail with the error name only when that read returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains the key, when that read returned another error name, when `GetAll` fails with a named error, or when a separate property read on another property fails with its error name; never parse D-Bus message text), carrier-scoped missing-input handling for carrier-specific optional confirmation input after a successful query and required-field query failure for both carriers, treating missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files as inconclusive evidence, the 31-byte legacy advertising limit, the 24-byte legacy manufacturer payload limit with Flags AD present, the extended advertising budget (includes Flags AD; 3-byte Flags AD plus 4-byte manufacturer AD header plus 26-byte payload equals 33 bytes, fitting within `MaxAdvLen`), the scan response budget (Flags AD omitted; 26-byte full payload plus 4-byte manufacturer AD header equals 30 bytes, within 31 bytes), outgoing advertisement composition, the fallback triggers (scan response unsupported, support unconfirmed, capability query fails, or registration rejected after carrier-order advancement reaches the base-payload fallback), the base-payload fallback applying only when no confirmed carrier can carry the full payload, and the base-payload fallback warning, with the protocol notes updated in this step and the README, setup, and doctor guidance landing in a later documentation step.

#### Scenario SCN-023: Protocol documentation records strategy, composition, and limits

- **GIVEN** a contributor reads `docs/PROTOCOL_SPEC.md` section 2.12
- **WHEN** they inspect the BLE advertisement section
- **THEN** it states the experimental carrier confirmation rule (running bluetoothd version parsed as numeric major and minor components from `--version` stdout and compared numerically, at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing `SupportedCapabilities.MaxScnRspLen >= 30` for scan response or non-empty `SupportedSecondaryChannels` for extended advertising, with no server-side D-Bus property confirming client-side support and missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files inconclusive), accessible bluetoothd version probing (`/proc/<pid>/exe` readlink target, absolute `/proc/<pid>/cmdline` argv[0], known bluetoothd paths, and process environment `PATH` directories in order after a PID lookup through `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name, with PID lookup failure skipping the `/proc/<pid>` candidates, continuing known-path and `PATH` probing, and leaving experimental mode unconfirmed because config alone is not runtime confirmation so experimental carriers stay unconfirmed and the base fallback applies even when a known-path or `PATH` candidate yields a version at or above 5.83, skipping inaccessible, failing, timed-out, or unparseable `--version` candidates and using the first parseable numeric version, and a redacted version-unavailable reason with unknown version and unconfirmed experimental carriers only after every candidate fails), the BlueZ experimental mode requirement, the required `SupportedCapabilities` query and optional `SupportedSecondaryChannels` presence handling via `GetAll` on `org.bluez.LEAdvertisingManager1` (including a successful property read returning its value even when `GetAll` omits the key, `UnknownProperty` or `InvalidArgs` absent only when `GetAll` lacks the key, failure with the error name only when that read returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains the key, when that read returned another error name, when `GetAll` fails with a named error, or when a separate property read on another property fails with its error name, and no D-Bus message text parsing), carrier-scoped missing-input handling and required-field query failure for both carriers, missing installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files treated as inconclusive evidence, carrier composition (complete 26-byte LTV-10 envelope in extended primary data or scan response, empty primary map in scan-response mode, and complete 22-byte LTV-6 fallback; no split or reassembly), exact payload lengths and InvalidPayload handling, the 31-byte legacy advertising limit, the 24-byte legacy manufacturer payload limit with Flags AD present, the extended advertising Flags AD inclusion and 33-byte packet fit within `MaxAdvLen`, the scan response Flags AD omission and complete 26-byte envelope in a 30-byte entry within the 31-byte maximum, with 29-byte capability insufficient and 30-byte capability sufficient
- **AND** it states the extended, scan response, and base-payload fallback order, the fallback triggers (scan response unsupported, support unconfirmed, capability query fails, or registration rejected after carrier-order advancement reaches the base-payload fallback), the base-payload fallback applying only when no confirmed carrier can carry the full payload, and the fallback warning

#### Scenario SCN-024: README explains fallback warning

- **GIVEN** a user reads the README troubleshooting or advertisement notes in the later documentation step
- **WHEN** they encounter the base-payload fallback warning
- **THEN** the README explains that the 22-byte base payload is registered when scan response is unsupported, support is unconfirmed, the capability query fails, or registration is rejected after carrier-order advancement reaches the base-payload fallback
- **AND** this step records the README update as deferred

#### Scenario SCN-050: Planned setup and doctor guidance mentions experimental mode

- **GIVEN** a user reads setup or doctor guidance in the later documentation step and BlueZ experimental mode is off
- **WHEN** the user inspects the experimental mode guidance
- **THEN** the guidance mentions enabling BlueZ experimental mode for extended and scan-response carriers
- **AND** it states the 22-byte base fallback remains valid without experimental mode
- **AND** this step records the setup and doctor guidance update as deferred

### Requirement: Adapter capability profile compatibility

The capability-aware advertiser SHALL operate across BlueZ 5.83 or newer adapter capability profiles, including BlueZ 5.88 QCA9377 profiles with a missing or `UnknownProperty`/`InvalidArgs` `SupportedSecondaryChannels` absent from `GetAll`, successful optional `SupportedSecondaryChannels` reads whose values are kept even when `GetAll` omits the key, profiles where the PID lookup fails (leaving experimental mode unconfirmed so experimental carriers stay unconfirmed even when a known-path or `PATH` candidate yields a version at or above 5.83) or no bluetoothd executable candidate is accessible or yields a parseable `--version` output, experimental mode off, and adapters with neither extended advertising nor scan response support, keeping a valid base advertisement within legacy limits in every profile.

#### Scenario SCN-025: Extended-capable profile uses preferred carrier

- **GIVEN** a BlueZ 5.83 or newer adapter profile that confirms extended advertising (`SupportedCapabilities.MaxAdvLen` at least 33 bytes for the 33-byte packet, non-empty `SupportedSecondaryChannels`, running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, at or above 5.83, and BlueZ experimental mode enabled; `[NEEDS VALIDATION]` for BlueZ 5.83 behavior)
- **WHEN** the advertiser registers the full 26-byte payload
- **THEN** the full payload is carried in extended advertising through `org.bluez.LEAdvertisement1` with `SecondaryChannel`
- **AND** the advertisement registers without depending on scan response

#### Scenario SCN-026: Scan-response-only profile registers the complete envelope

- **GIVEN** a BlueZ 5.83 or newer adapter profile with scan response but no extended advertising (`SupportedCapabilities.MaxScnRspLen >= 30`, `SupportedSecondaryChannels` empty, running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, is at or above 5.83, and BlueZ experimental mode enabled; `[NEEDS VALIDATION]` for BlueZ 5.83 behavior)
- **WHEN** the advertiser registers the full 26-byte payload
- **THEN** primary `ManufacturerData` is an empty map with no Samsung entry
- **AND** `ScanResponseManufacturerData` carries the complete 26-byte LTV-10 envelope as one 30-byte manufacturer AD entry
- **AND** HCI verification on the documented setup showed no Samsung primary manufacturer entry and a 30-byte scan-response entry containing the complete 26-byte payload
- **AND** otherwise SCN-033 base-payload fallback applies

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

- **GIVEN** BlueZ 5.83 adapter capability responses from `org.bluez.LEAdvertisingManager1` on `/org/bluez/hciN` with required `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`), optional `SupportedSecondaryChannels` resolved through `GetAll`, probed running bluetoothd version, and experimental mode state
- **WHEN** the capability probe reads advertising capabilities
- **THEN** the advertiser interprets the profile without relying on APIs newer than BlueZ 5.83
- **AND** BlueZ 5.83-specific experimental-property behavior remains `[NEEDS VALIDATION]`; the complete-envelope carrier was hardware-verified on the revision 1.4 configuration; when the carrier is unconfirmed, the bluetoothd version probe failed for every candidate, or experimental mode is off, the advertiser does not select the experimental carrier and SCN-033 base-payload fallback applies
- **AND** selects a supported carrier or the base-payload fallback

#### Scenario SCN-051: BlueZ 5.88 missing optional property profile keeps valid base advertisement

- **GIVEN** a BlueZ 5.88 QCA9377 profile where `SupportedCapabilities` reports `MaxAdvLen=31` and `MaxScnRspLen=31`, `SupportedSecondaryChannels` is missing or its property read returns `UnknownProperty` or `InvalidArgs` with `GetAll` lacking the key, and BlueZ experimental mode is off
- **WHEN** the advertiser queries capabilities and registers the advertisement
- **THEN** the capability query succeeds with `SupportedSecondaryChannels` treated as an empty list and the optional-property notice logged without payload, account, or credential data
- **AND** extended advertising is unavailable and scan response is evaluated independently
- **AND** the advertiser keeps a valid base advertisement within legacy limits

### Requirement: Fallback warning and error observability

The advertiser SHALL emit an observable warning naming the base-payload fallback and its reason when scan response is unsupported, support is unconfirmed, the capability query fails, or registration is rejected after carrier-order advancement reaches the base-payload fallback, with warning and registration-error records that name carrier and rejection class, with an optional-property notice that logs the property name, error name, and `GetAll` key-presence result without payload, account, or credential data, with a version-unavailable notice emitted only after every bluetoothd candidate fails that logs the redacted reason and candidate stages without payload, account, or credential data, and with records that exclude account credentials, tokens, certificates, and raw payload bytes.

#### Scenario SCN-030: Fallback warning names reason and carrier

- **GIVEN** the advertiser selects the base-payload fallback because scan response is unsupported, support is unconfirmed, the capability query fails, or registration is rejected after carrier-order advancement reaches the base-payload fallback
- **WHEN** the fallback is registered
- **THEN** an observable warning names the base-payload fallback, the reason, and the carrier

#### Scenario SCN-031: Warnings and errors exclude credentials and payload bytes

- **GIVEN** account credentials and a full 26-byte MCF payload are present while the advertiser logs fallback warnings, registration errors, the optional `SupportedSecondaryChannels` notice, or the version-unavailable notice
- **WHEN** the warning, error, optional-property, or version-unavailable log output is inspected
- **THEN** no account key, token, certificate, account secret, or raw payload byte dump appears
- **AND** the record contains only carrier, byte budget, and rejection or fallback reason, or the optional-property notice with property name, error name, and `GetAll` key-presence result, or the version-unavailable notice with redacted reason and candidate stages

#### Scenario SCN-066: Version-unavailable log is redacted and emitted only after every candidate fails

- **GIVEN** every bluetoothd executable candidate is inaccessible, or its `--version` fails, times out, or yields unparseable output, and account credentials and a full 26-byte MCF payload are present
- **WHEN** the advertiser finishes probing the bluetoothd version
- **THEN** the version-unavailable log is emitted only after every candidate fails and names the redacted reason without payload, account, or credential data
- **AND** the version is treated as unknown and experimental carriers stay unconfirmed
- **AND** no per-candidate failure log claims the version is unavailable before all candidates are tried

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
  participant DBus as org.freedesktop.DBus on /org/freedesktop/DBus
  participant Log as Warning and error observer
  Life->>Adv: registration requested
  Adv->>Cap: query adapter advertising capabilities
  Cap->>BlueZ: read required SupportedCapabilities MaxAdvLen MaxScnRspLen and optional SupportedSecondaryChannels; query GetAll on org.bluez.LEAdvertisingManager1 to resolve optional-property presence
  BlueZ-->>Cap: optional read value kept even when GetAll omits key, empty list with redacted notice when UnknownProperty/InvalidArgs and GetAll lacks key, or query failure with error name when key present, other error name, named GetAll failure, or separate property read failure
  Cap->>DBus: GetConnectionUnixProcessID on /org/freedesktop/DBus for org.bluez bus name
  DBus-->>Cap: bluetoothd PID or lookup failure (failure skips /proc/pid candidates and leaves experimental mode unconfirmed because config alone is not runtime confirmation)
  Cap->>Cap: probe --version in order /proc/pid/exe readlink target, absolute /proc/pid/cmdline argv0, /usr/libexec/bluetooth/bluetoothd, /usr/lib/bluetooth/bluetoothd, /usr/sbin/bluetoothd, PATH dirs; skip inaccessible, failing, timed-out, or unparseable; compare first parseable numeric major.minor to 5.83; log redacted version-unavailable reason and treat version as unknown only after every candidate fails
  Cap->>Cap: evaluate support-confirmation predicate (bluetoothd version, experimental mode from -E/--experimental arguments and unconfirmed on PID lookup failure, adapter capabilities for the carrier)
  Cap-->>Adv: capability profile with predicate results and redacted log fields
  Adv->>Val: validate exact envelope lengths independently from legacy, extended, and scan response budgets
  Val-->>Adv: payload-integrity result or budget pass/fail for each candidate
  Adv->>Sel: select carrier in FR-043 order
  Sel-->>Adv: carrier and fallback reason
  alt extended support confirmed and experimental mode enabled
    Adv->>Obj: expose ManufacturerData full 26-byte payload and SecondaryChannel (33-byte packet fits MaxAdvLen)
    Adv->>BlueZ: RegisterAdvertisement object path
  else scan response support confirmed and experimental mode enabled
    Adv->>Obj: expose empty primary ManufacturerData map and complete 26-byte ScanResponseManufacturerData envelope
    Adv->>BlueZ: RegisterAdvertisement object path
    Note over BlueZ: Scan response omits Flags AD; 30-byte manufacturer AD entry
  else scan response unsupported, support unconfirmed, capability query failed, or registration rejected after carrier-order advancement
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
  else unknown rejection
    Adv->>Adv: advance at most once to the next untried carrier, otherwise report failure naming the carrier and unknown class
  else payload-size or capability rejection
    Adv->>Sel: advance to next untried carrier without backoff loop (extended rejection advances to scan response before base fallback)
  end
```

## Cloud boundaries

Not applicable: the system runs on one Linux host with a local BlueZ adapter.

## Failure modes

| Failure | Impact | Detection | Mitigation |
|---|---|---|---|
| 26-byte MCF payload submitted as legacy data (33 bytes total) | BlueZ registration failure and retry loop | Legacy budget check | Reject before submission; select extended, scan response, or base fallback |
| Present full LTV-10 payload has a length other than 26 bytes | Malformed data could be mistaken for a carrier-budget rejection or submitted through a full-payload carrier | Independent payload-integrity validation before carrier selection | Record `InvalidPayload`, do not use extended or scan-response carrier, and attempt a valid base fallback |
| Base LTV-6 fallback has a length other than 22 bytes | Malformed fallback could be submitted or misreported as oversize | Independent payload-integrity validation before registration | Fail candidate construction clearly before BlueZ registration; do not report budget bytes |
| Capability query fails or required `SupportedCapabilities` is missing, unreadable, empty, or wrong type | Carrier support unknown | Capability probe result from `org.bluez.LEAdvertisingManager1` | Conservative profile, 22-byte base fallback with warning, no oversize submission |
| Optional `SupportedSecondaryChannels` read returns `UnknownProperty` or `InvalidArgs` | Capability query could be misread as failed and disable scan response, or a present property could be silently treated as absent | `GetAll` on `org.bluez.LEAdvertisingManager1` key presence and property read error name | Treat as empty list with redacted notice only when `GetAll` lacks the key; fail the query with the error name when the key is present; keep the query successful and evaluate scan response independently otherwise |
| Optional property read returns another error name, unrelated `GetAll` fails, or a separate property read fails | Carrier support could be misclassified as absent optional property | D-Bus error name classification without message-text parsing | Fail the capability query with the error name; select 22-byte base-payload fallback with warning |
| Successful `SupportedSecondaryChannels` read while `GetAll` omits the key | A successful value could be discarded as absent | Property read result takes precedence over `GetAll` omission | Keep the returned value and evaluate extended advertising from it |
| PID lookup, bluetoothd executable probing, or `--version` parsing fails for every candidate | Running bluetoothd version unknown; experimental carriers could be falsely confirmed | `GetConnectionUnixProcessID` result, ordered candidate probe stages, parsed numeric major.minor version | Skip `/proc/<pid>` candidates on PID lookup failure; skip inaccessible, failing, timed-out, or unparseable candidates; log redacted version-unavailable reason and keep experimental carriers unconfirmed |
| Bluetoothd PID lookup fails | No bluetoothd process argument source for experimental mode; a known-path or `PATH` candidate could still resolve a version at or above 5.83 | `GetConnectionUnixProcessID` result | Skip `/proc/<pid>` candidates, continue known-path and `PATH` probing for the version, treat experimental mode as unconfirmed because a config file value alone is not runtime confirmation, and keep experimental carriers unconfirmed so the 22-byte base fallback applies with a warning even when the resolved version is at or above 5.83 |
| Experimental `ScanResponseManufacturerData` or `SecondaryChannel` support unconfirmed or rejected | Scan response or extended path cannot register | Support-confirmation predicate (bluetoothd version parsed numerically from `--version` stdout at or above 5.83, experimental mode from `-E`/`--experimental`, BlueZ-reported adapter capabilities for the carrier), or `RegisterAdvertisement` error | Treat carrier as unavailable or capability rejection; advance to next untried carrier or base fallback with warning |
| BlueZ experimental mode off | Experimental carriers unavailable; absence of `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` could be mistaken for absent support | Running bluetoothd `-E`/`--experimental` arguments | Treat experimental properties as unavailable; keep the 22-byte base fallback valid; planned setup and doctor guidance will mention enabling experimental mode in a later documentation step |
| Missing `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files | Absence could be mistaken for absent support | Support-confirmation predicate | Treat missing files at both paths as inconclusive; confirm from running bluetoothd version parsed numerically from `--version` stdout, experimental mode, and BlueZ-reported adapter capabilities |
| Carrier-scoped optional confirmation input absent after successful query | Absence could disable an independently usable carrier or be misread as query failure | Carrier-scoped missing-input handling (e.g. missing or `UnknownProperty`/`InvalidArgs` `SupportedSecondaryChannels` with `GetAll` lacking the key) | Leave only the affected carrier unconfirmed; required `SupportedCapabilities` field failure still fails the query for both carriers |
| Silent ignoring of an unknown experimental property | BlueZ accepts registration without carrying scan response | Prevented by support-confirmation predicate; no post-registration detection | Unconfirmed carrier never selected; base fallback applies only when no confirmed carrier can carry the full payload |
| Scan response unsupported, support unconfirmed, or experimental mode off | Full payload cannot ride scan response | `MaxScnRspLen` below 30, bluetoothd version, parsed numerically from `--version` stdout, below 5.83 or unknown, experimental mode off, or no confirmed carrier can carry the full payload | Register 22-byte base payload within legacy limits with warning |
| Extended advertising rejected | Full payload path unavailable | BlueZ registration result classification | Advance to scan response when available, otherwise base fallback, without backoff retry |
| Scan response rejected | Registration failure loop risk | BlueZ registration result classification | Advance to base fallback without backoff retry |
| Unknown D-Bus registration error | Ambiguous retry behavior or retry loop | Error classification table | Record `unknown`, advance at most once to next untried carrier, never backoff retry |
| Adapter not ready (`org.bluez.Error.NotReady`) | Registration cannot proceed | Error classification table | Report adapter-not-ready failure without advancing carriers or backoff retry; lifecycle re-registers after power-on |
| Legacy, scan-response, or extended budget boundary miscomputed | Oversize submission or valid payload rejected | Budget boundary tests | 31-byte legacy total and 24-byte manufacturer payload; 30-byte complete-envelope scan entry; generic 31-byte scan entry accepted and 32-byte rejected; extended 33-byte packet within `MaxAdvLen` |
| Warning or error leaks credentials or payload bytes | Account or payload exposure in logs | Observability tests and log review | Records name carrier, budget, and reason only; exclude credentials and raw payload bytes |
| Type-1 or type-3 parser changed | Regression in device context or advertisement descriptor parsing | Existing parser tests | Parser untouched across carriers |

## Non-functional requirements addressed

| NFR | Target | How this architecture achieves it |
|---|---|---|
| NFR-011 | Operate across BlueZ 5.83 or newer adapter capability profiles, including BlueZ 5.88 QCA9377 profiles with missing or `UnknownProperty`/`InvalidArgs` `SupportedSecondaryChannels` absent from `GetAll`, successful optional reads whose values are kept even when `GetAll` omits the key, PID lookup failure (leaving experimental mode unconfirmed so experimental carriers stay unconfirmed even when a known-path or `PATH` candidate yields a version at or above 5.83), unresolvable or unparseable bluetoothd version, multi-digit-minor versions, experimental mode off, and adapters with neither extended advertising nor scan response, keeping a valid base advertisement within legacy limits in every profile | Capability query before registration requiring `SupportedCapabilities`, optional `SupportedSecondaryChannels` presence resolved through `GetAll` with successful reads kept and empty-list handling with redacted notice, ordered accessible bluetoothd version probing with numeric major.minor comparison and redacted version-unavailable log, support-confirmation predicate from bluetoothd version, experimental mode, and adapter capabilities, carrier-scoped missing-input handling, ordered carrier selection, conservative fallback on query failure, and the 22-byte base payload (29 bytes total, within 31 bytes) in every profile; redacted notice fields are the property name, D-Bus error name, and `GetAll` key-presence result for optional properties, and redacted reason, candidate stage, PID lookup outcome, and parse outcome for version probing, with no payload bytes or credentials |

## Design decisions

| Decision | Options considered | Chosen | Rationale |
|---|---|---|---|
| Carrier order | Base fallback always; extended only; scan response only; extended then scan response then base fallback | Extended advertising, then BlueZ scan response, then 22-byte base payload fallback with warning; a rejected extended attempt advances to scan response before base fallback | Delivers the full 26-byte payload where the adapter supports it and keeps a valid advertisement everywhere (docs/decisions/007-ble-advertisement-budget.md, docs/decisions/008-ble-advertisement-capability-fallback.md, docs/decisions/009-ble-advertisement-capability-detection.md) |
| Legacy size enforcement | Submit and retry on BlueZ failure; pre-submit capability and budget check | Query capabilities before registration and never submit an oversize legacy payload | A 26-byte payload with Flags AD and manufacturer AD overhead is 33 bytes, over the 31-byte limit |
| Extended advertising budget | Count only the manufacturer payload against `MaxAdvLen`; include Flags AD in the packet fit | The extended packet includes Flags AD; 3-byte Flags AD plus 4-byte manufacturer AD header plus 26-byte payload equals 33 bytes, fitting only when `MaxAdvLen` is at least 33 | The built extended advertising data carries Flags AD, and the 33-byte packet must fit within `MaxAdvLen` |
| Scan response composition | Split the envelope between primary data and scan response; duplicate the company ID; rely on receiver reassembly | Empty primary `ManufacturerData` map and one complete 26-byte envelope in `ScanResponseManufacturerData`; 4-byte header plus 26-byte payload equals a 30-byte entry | Keeps the envelope intact in a single carrier and fits the 31-byte scan-response entry budget; no duplicate entry or reassembly is required |
| Capability query optional property | Treat missing `SupportedSecondaryChannels` as a failed capability query; require the property; parse D-Bus error message text; treat only `UnknownProperty` as absent | Require `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) with field validation; query `GetAll` on `org.bluez.LEAdvertisingManager1` to resolve presence; a successful property read returns its value even when `GetAll` omits the key; `UnknownProperty` or `InvalidArgs` on that read becomes an empty list with a payload/account/credential-free notice only when `GetAll` lacks the key, keeps the query successful, and evaluates scan response independently; fail with the error name only when that read returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains the key, when that read returned another error name, when `GetAll` fails with a named error, or when a separate property read on another property fails with its error name; never parse D-Bus message text | BlueZ 5.88 QCA9377 returns `UnknownProperty` for the optional property while `SupportedCapabilities` is usable; `GetAll` distinguishes absence from a present property whose read fails, successful reads must not be discarded by a `GetAll` omission, and scan response capability is independent of secondary channels |
| Bluetoothd version probing | Single `/proc/<pid>/exe --version` probe; first PATH candidate; parse D-Bus message text; require root-visible `/proc` | Resolve the PID through `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for the `org.bluez` bus name, then probe `/proc/<pid>/exe` readlink target, absolute `/proc/<pid>/cmdline` argv[0], known bluetoothd paths (`/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, `/usr/sbin/bluetoothd`), then process environment `PATH` directories with `--version`; PID lookup failure skips both `/proc/<pid>` candidates, continues known-path and `PATH` probing, and leaves experimental mode unconfirmed because config alone is not runtime confirmation so experimental carriers stay unconfirmed and the base fallback applies even when a known-path or `PATH` candidate yields a version at or above 5.83; skip inaccessible, failing, timed-out, or unparseable candidates; use the first parseable numeric major.minor version and compare numerically against 5.83; log a redacted version-unavailable reason and treat the version as unknown only after every candidate fails | A single `/proc/<pid>/exe` path can be unreadable, absent, or point at a wrapper; ordered accessible candidates keep confirmation working without claiming support when no candidate resolves; numeric major.minor comparison handles multi-digit minors such as 5.100; without a PID there is no bluetoothd process argument source for experimental mode, so version alone never confirms an experimental carrier |
| Experimental support evidence | Installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files as proof of absence; D-Bus acceptance alone; D-Bus introspection or property presence | Confirm `ScanResponseManufacturerData` and `SecondaryChannel` from running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, at or above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities showing the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response; non-empty `SupportedSecondaryChannels` for extended advertising); treat missing files at both paths as inconclusive; BlueZ exposes no server-side D-Bus property that confirms client-side support | BlueZ exposes no server-side D-Bus property for client-side experimental property support, missing files at both paths are not proof the properties are absent, and experimental mode off makes the properties unavailable while the base fallback remains valid |
| Fallback triggers | Separate per-condition lists; one unified trigger list | Base fallback when scan response is unsupported, support is unconfirmed, the capability query fails, or registration is rejected after carrier-order advancement reaches the base-payload fallback; applies only when no confirmed carrier can carry the full payload | One trigger list keeps docs, warnings, and strategy consistent while preserving earlier carrier advancement and carrier-scoped missing-input handling |
| Missing confirmation input scope | Any absent confirmation input fails both carriers; carrier-scoped optional evidence | After a successful capability query, missing carrier-specific optional confirmation input (such as `SupportedSecondaryChannels` for extended advertising) leaves only that carrier unconfirmed; missing or invalid required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails the query for both carriers | Optional carrier evidence is independent per carrier while required capability fields leave fit unknown for both |
| Retry scope | Backoff for all registration failures; backoff only for transient collisions | Backoff retries only for transient registration collisions (`AlreadyExists`, `InProgress`); payload-size and capability rejections advance untried carriers without a retry loop, unknown errors advance at most once, and adapter-not-ready reports failure without advancing carriers | Payload-size and capability rejections are deterministic and must advance carriers instead of looping; unknown errors never loop and advance at most once; advancing carriers cannot clear adapter-not-ready |
| BlueZ capability and scan response path | Assume `LEAdvertisingManager1` properties or bluer fields carry everything; probe `SupportedCapabilities`/`SupportedSecondaryChannels` and register custom `LEAdvertisement1` | Read required `MaxAdvLen` and `MaxScnRspLen` plus optional `SupportedSecondaryChannels` resolved through `GetAll`; check the support-confirmation predicate (bluetoothd version from ordered accessible candidate probing compared numerically at or above 5.83, experimental mode, carrier adapter capabilities) before attempting `ScanResponseManufacturerData` or `SecondaryChannel` through a `zbus` 5 custom `org.bluez.LEAdvertisement1` object; unconfirmed carrier support or experimental mode off selects the SCN-033 base fallback only when no confirmed carrier can carry the full payload | BlueZ exposes no server-side D-Bus property that confirms client-side experimental property support; external BlueZ LEAdvertisement D-Bus interface documentation lists these experimental properties, but BlueZ 5.83 behavior is `[NEEDS VALIDATION]`; repository note `daemon/src/ble/mod.rs:1515-1521` records no scan-response field on the BlueZ D-Bus advertisement path |
| Parser behavior | Update parser for new carriers; leave parser unchanged | Leave type-1 and type-3 parsing unchanged | Preserves existing verified parser mappings in `docs/PROTOCOL_SPEC.md` sections 2.5, 2.6, 2.9, and 2.11 |
| Observability | Log payload details; log redacted carrier and budget records | Emit fallback warnings and rejection errors with carrier, budget, and reason only; optional-property notice names property, error name, and `GetAll` key-presence result; version-unavailable notice names redacted reason, candidate stage, PID lookup outcome, and parse outcome, emitted only after every candidate fails | Operators see the fallback or unknown-version cause without credential or payload leakage |
| Baseline amendment | Amend baseline FR-015 and transport spec now; record planned change | Record the planned FR-015 amendment and transport-spec wording as landing in a later documentation/spec step | This step does not edit baseline requirement wording or the transport spec |

## Sub-feature breakdown

| Sub-feature | Spec file | Description |
|---|---|---|
| None | None | This spec is a delta under spec-transport-lifecycle-hardening.md |

## Error handling

| Error condition | Handling strategy | Outcome |
|---|---|---|
| Capability query fails, including absent or unreadable `SupportedCapabilities` or missing, empty, or wrong-type `MaxAdvLen`/`MaxScnRspLen` | Use conservative profile (no extended advertising, no scan response) and emit capability warning | 22-byte base payload registers within legacy limits; no oversize submission |
| Present full LTV-10 payload is not exactly 26 bytes | Do not submit malformed data through extended or scan-response carrier; emit `InvalidPayload`, not `PayloadSizeRejected` | Attempt only a separately validated base fallback; no inconsistent `required_bytes`/`limit_bytes` |
| Base LTV-6 fallback is not exactly 22 bytes | Stop advertisement construction before BlueZ registration | Clear invalid-payload construction failure, not a budget rejection |
| Missing or `UnknownProperty`/`InvalidArgs` `SupportedSecondaryChannels` with `GetAll` lacking the key | Treat as an empty list, log the optional-property notice without payload, account, or credential data, keep the capability query successful, evaluate scan response independently | Query succeeds; scan response availability does not depend on the optional property |
| `SupportedSecondaryChannels` read returns `UnknownProperty` or `InvalidArgs` while `GetAll` contains the key, another error name, unrelated named `GetAll` failure, or a separate property read on another property fails | Fail the capability query with the error name without parsing D-Bus message text | Conservative profile; 22-byte base-payload fallback with warning |
| Successful `SupportedSecondaryChannels` read with `GetAll` omitting the key | Keep the returned value and evaluate extended advertising from it | Query succeeds with the returned value |
| Bluetoothd PID lookup fails or every executable candidate is inaccessible, fails, times out, or yields unparseable `--version` output | Skip `/proc/<pid>` candidates on PID lookup failure, skip bad candidates, use the first parseable numeric major.minor version, and log the redacted version-unavailable reason only after every candidate fails; a PID lookup failure also leaves experimental mode unconfirmed because config alone is not runtime confirmation | Version unknown and/or experimental mode unconfirmed; experimental carriers stay unconfirmed; base fallback with warning even when a known-path or `PATH` candidate resolves a version at or above 5.83 |
| BlueZ experimental mode off or missing `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files | Treat experimental properties as unavailable when experimental mode is off; treat missing files at both paths as inconclusive and confirm from running bluetoothd version, parsed as numeric major and minor components from `--version` stdout and compared numerically, at or above 5.83, experimental mode, and BlueZ-reported adapter capabilities | Base fallback stays valid; confirmation inputs decide carrier availability |
| Carrier-specific optional confirmation input absent after successful capability query (e.g. `SupportedSecondaryChannels`) | Leave only that carrier unconfirmed; keep the other carrier's evaluation independent; a missing or invalid required `SupportedCapabilities` field fails the query for both carriers | Only the affected carrier is unconfirmed; base fallback applies only when no confirmed carrier can carry the full payload |
| Candidate legacy payload exceeds 31 bytes total or 24-byte manufacturer payload with Flags present | Reject before BlueZ submission and select next carrier in FR-043 order | No oversize legacy registration attempt |
| Candidate extended packet exceeds `MaxAdvLen` (33-byte packet with Flags AD and manufacturer AD header) | Treat extended advertising as unavailable before submission and advance to next carrier | No oversize extended registration attempt |
| Candidate scan response manufacturer AD entry exceeds 31 bytes | Reject before BlueZ submission | No oversize scan response attempt |
| Scan response unsupported, support unconfirmed, capability query fails, or registration rejected after carrier-order advancement | Advance through FR-043 order to the 22-byte base-payload fallback with warning | Valid legacy advertisement stays active; warning names reason |
| Extended advertising unsupported, support unconfirmed, or rejected | Advance to scan response when available, otherwise base-payload fallback | Full payload delivered when scan response works; warning on fallback |
| Transient registration collision (`org.bluez.Error.AlreadyExists`, `org.bluez.Error.InProgress`) | Retry with backoff under the existing retry policy | Transient race recovers without changing carrier |
| Payload-size or capability rejection | Do not enter a backoff retry loop; advance to the next untried carrier in FR-043 order | Ends at base-payload fallback or final failure |
| Adapter not ready (`org.bluez.Error.NotReady`) | Do not backoff retry and do not advance carriers; report adapter-not-ready failure | Lifecycle re-registers after power-on |
| Unknown D-Bus registration error (including `org.bluez.Error.Failed`) | Classify `unknown`, advance at most once to the next untried carrier, never backoff retry | Reports failure naming the carrier and `unknown` after its single advance is used or when no untried carrier remains |
| All carriers rejected | Report registration failure naming final carrier and rejection class | No oversize legacy submission and no retry loop |
| Warning, error, optional-property, or version-unavailable log record content | Emit carrier, byte budget, and reason only; optional-property log names the property, error name, and `GetAll` key-presence result; version-unavailable log names the redacted reason, candidate stage, PID lookup outcome, and parse outcome only after every candidate fails | No credentials, account secrets, certificates, tokens, or raw payload bytes |

## Events emitted

| Event name | Payload | Consumer(s) | When emitted |
|---|---|---|---|
| advertisement.capability | Capability profile flags from `org.bluez.LEAdvertisingManager1` (validated `MaxAdvLen`, `MaxScnRspLen`, `SupportedSecondaryChannels` returned-value or empty-list state and `GetAll` key-presence result), support-confirmation inputs (bluetoothd PID from `org.freedesktop.DBus.GetConnectionUnixProcessID`, probed running bluetoothd version or unknown-version state, experimental mode from bluetoothd `-E`/`--experimental` arguments or unconfirmed when the PID lookup fails (config alone is not runtime confirmation), and BlueZ-reported adapter capabilities showing the carrier), and carrier availability with experimental mode state | Advertiser state, logs | After capability query or capability query failure |
| advertisement.optional_property | Optional `SupportedSecondaryChannels` notice (property name, D-Bus error name, `GetAll` key-presence result) without payload, account, or credential data | Logs, diagnostics | When a successful read returns a value, or when `UnknownProperty`/`InvalidArgs` is treated as absent with `GetAll` lacking the key |
| advertisement.version_probe | Probed bluetoothd version result: candidate stage, PID lookup outcome, parse outcome, numeric major.minor when resolved, or redacted version-unavailable reason only after every candidate fails; no payload, account, or credential data | Logs, diagnostics | After bluetoothd version probing |
| advertisement.carrier.selected | Selected carrier (extended, scan_response, base_fallback) and reason | Logs, diagnostics | After carrier selection before registration |
| advertisement.fallback | Fallback reason (scan response unsupported, support unconfirmed, capability query failure, or registration rejected after carrier-order advancement reaches the base-payload fallback) and payload size in bytes | Logs, diagnostics | When the 22-byte base-payload fallback is selected |
| advertisement.payload.invalid | Candidate role and `InvalidPayload` reason, without raw payload bytes or carrier-budget fields | Logs, diagnostics | Before registration when an envelope length is invalid |
| advertisement.registration | Carrier, outcome (accepted, transient_collision, payload_size_rejected, capability_rejected, adapter_not_ready, unknown), D-Bus error name, budget status | Logs, diagnostics | Each registration attempt result; no payload bytes or credentials |

## Events consumed

| Event name | Producer | Payload used | Handling |
|---|---|---|---|
| adapter.powered | Lifecycle supervisor | Adapter power state | Re-query capabilities after power-on or reset; tear down on power-off |
| advertisement.payload.updated | Advertiser payload builder | 22-byte base payload or 26-byte full MCF payload | Validate budget and select carrier; reject oversize legacy submission |
| registration.result | BlueZ `org.bluez.LEAdvertisingManager1` | D-Bus result or error name classified as accepted, transient collision (`AlreadyExists`, `InProgress`), payload-size rejection, capability rejection, adapter not ready, or unknown | Retry with backoff only for transient collision; advance untried carrier for size or capability rejection, with a rejected extended attempt advancing to scan response before base fallback; advance unknown rejections at most once without a backoff loop; report adapter-not-ready without advancing carrier or backoff retry |

## Test criteria

### Implementation test criteria

| TC ID | Covers scenarios | Test |
|---|---|---|
| TC-001 | SCN-001, SCN-036, SCN-037, SCN-038, SCN-052, SCN-053 to SCN-058 | Capability query ordering and interface path: reads `org.bluez.LEAdvertisingManager1` on `/org/bluez/hciN`, requires `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) with missing/empty/wrong-type field rejection for both carriers, queries `GetAll` to resolve optional `SupportedSecondaryChannels` presence, keeps a successful read value even when `GetAll` omits the key, treats `UnknownProperty` or `InvalidArgs` as an empty list with a redacted notice only when `GetAll` lacks the key while keeping the query successful, fails with the error name when the key is present, another error name occurs, `GetAll` fails with a named error, or a separate property read on another property fails with `org.freedesktop.DBus.Error.Failed`, never parses D-Bus message text, evaluates scan response independently, and leaves only the carrier whose own optional confirmation input is absent unconfirmed |
| TC-002 | SCN-002, SCN-003, SCN-004, SCN-005 | Legacy budget unit tests: 22-byte payload yields 29 bytes total and fits; 26-byte payload yields 33 bytes total and is rejected; 31-byte total and 24-byte payload boundary accepted; 32-byte total and 25-byte payload rejected before submission |
| TC-003 | SCN-006, SCN-007, SCN-008 | Separate capability and entry-budget tests: `MaxScnRspLen=29` is unavailable and 30 is available; the complete 26-byte payload entry is 30 bytes; a generic 31-byte entry is accepted and 32-byte entry rejected; Flags AD omitted |
| TC-004 | SCN-009 to SCN-014, SCN-033, SCN-042 to SCN-049, SCN-052, SCN-067 | Carrier selection integration tests across capability profiles and BlueZ outcomes: extended preference carries the complete 26-byte envelope; scan-response-only mode exposes an empty primary manufacturer map and the complete envelope in scan response; fallback carries the complete 22-byte LTV-6 envelope; malformed full payloads bypass both full-payload carriers and are distinguished from budget rejection; carrier confirmation, order, and rejection handling remain covered |
| TC-005 | SCN-015 to SCN-019, SCN-034, SCN-035 | Retry scope and error classification tests: `AlreadyExists`/`InProgress` use backoff; payload-size, capability, and unknown rejections advance untried carriers without a retry loop; capability classification includes `org.freedesktop.DBus.Error.InvalidArgs` on experimental-property registration; unknown errors stop after one advance; adapter-not-ready reports failure without advancing carriers or backoff retry; exhaustion reports failure |
| TC-006 | SCN-020, SCN-021, SCN-022 | Existing type-1 and type-3 parser test suite passes unchanged; carrier-independent parse results |
| TC-007 | SCN-023, SCN-024, SCN-050 | Documentation review: `docs/PROTOCOL_SPEC.md` section 2.12 contains composition, budgets (including 33-byte extended packet within `MaxAdvLen`), carrier order, experimental carrier confirmation (bluetoothd version parsed numerically from `--version` stdout at or above 5.83, experimental mode from bluetoothd `-E`/`--experimental` arguments and unconfirmed on PID lookup failure because config alone is not runtime confirmation, BlueZ-reported adapter capabilities with no server-side D-Bus property confirming client-side support, missing XML files inconclusive), accessible bluetoothd version probing (PID via `GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for `org.bluez`, ordered `/proc/<pid>`/known-path/`PATH` candidates, skipped candidates, first parseable numeric major.minor, PID lookup failure continuing known-path and `PATH` probing while leaving experimental mode unconfirmed so experimental carriers stay unconfirmed and the base fallback applies even when a known-path or `PATH` candidate yields a version at or above 5.83, redacted version-unavailable reason after every candidate fails), experimental mode requirement, required/optional capability handling (`GetAll` presence contract, successful read keeps value even when `GetAll` omits the key, `UnknownProperty`/`InvalidArgs` absent only when `GetAll` lacks the key, failure cases with error name, no D-Bus message text parsing), carrier-scoped missing-input handling, base fallback only when no confirmed carrier can carry the full payload, and fallback warning; README and setup/doctor explanation checked when the later documentation step lands |
| TC-008 | SCN-025 to SCN-029, SCN-051 | Capability profile matrix tests on BlueZ 5.83 or newer profiles, including BlueZ 5.88 QCA9377 missing optional property absent from `GetAll`, successful optional read kept when `GetAll` omits the key, experimental mode off, neither capability, PID lookup failure leaving experimental mode unconfirmed so experimental carriers stay unconfirmed even when a known-path or `PATH` candidate yields a version at or above 5.83, unresolvable bluetoothd version, malformed or multi-digit-minor `--version` output, and capability query failure |
| TC-009 | SCN-030, SCN-031, SCN-032, SCN-066 | Observability tests: fallback warning names reason and carrier; optional-property log, version-unavailable log, and error output contain no credentials, secrets, or payload bytes; version-unavailable log is emitted only after every candidate fails and names the redacted reason and candidate stages |
| TC-010 | SCN-039, SCN-040, SCN-041, SCN-052, SCN-062 to SCN-065 | Experimental carrier confirmation tests: running bluetoothd version parsed as numeric major and minor components from `--version` stdout and compared numerically at or above 5.83 including exact 5.83 accepted, 5.82 below threshold, and multi-digit minor 5.100 greater than 5.83, experimental mode, and BlueZ-reported adapter capabilities confirm carriers, missing `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files are inconclusive, experimental mode off marks experimental properties unavailable, and absent carrier-specific optional confirmation input leaves only that carrier unconfirmed after a successful query |
| TC-011 | SCN-059, SCN-060, SCN-061, SCN-065 | Accessible bluetoothd version probe tests: `GetConnectionUnixProcessID` on `/org/freedesktop/DBus` for `org.bluez`, ordered probe of `/proc/<pid>/exe` readlink target, absolute `/proc/<pid>/cmdline` argv[0], `/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, `/usr/sbin/bluetoothd`, and `PATH` directories; PID lookup failure skips both `/proc/<pid>` candidates, continues known-path and `PATH` probing, and leaves experimental mode unconfirmed because config alone is not runtime confirmation so experimental carriers stay unconfirmed and the base fallback applies even when a known-path or `PATH` candidate yields a version at or above 5.83; inaccessible, failing, timed-out, or unparseable candidates are skipped; first parseable version wins; all-candidates-failed leaves version unknown with redacted reason and unconfirmed experimental carriers |
| TC-012 | SCN-067, SCN-068 | Payload-integrity tests independent of carrier budgets: missing full payload is normal when inapplicable; present empty, short, 25-byte, 27-byte, or oversized full payload yields `InvalidPayload` and not `PayloadSizeRejected`, then attempts a valid 22-byte base fallback; malformed/empty base payload fails construction before BlueZ registration |

### Black-box acceptance test criteria

These tests exercise the advertiser through its registration interface and inspect BlueZ submissions, adapter capability responses, and emitted warnings.

| BT ID | Scenarios | Setup and observable result | Traces |
|---|---|---|---|
| BT-001 | SCN-001, SCN-002, SCN-004, SCN-036, SCN-038, SCN-052, SCN-053 to SCN-058 | Capability query happens before first registration; missing or invalid required `SupportedCapabilities` fails the query for both carriers; `GetAll` resolves optional `SupportedSecondaryChannels` presence, a successful read keeps its value even when `GetAll` omits the key, `UnknownProperty` or `InvalidArgs` is an empty list with a redacted notice only when `GetAll` lacks the key and the query succeeds, and present-key, other-error, named-`GetAll`-failure, or separate-property-read-failure cases fail the query with the error name without message-text parsing; 22-byte base payload yields legacy data of 29 bytes; exact 31-byte total and 24-byte manufacturer payload boundary is accepted | FR-042, SC-108 |
| BT-002 | SCN-003, SCN-005 | 26-byte payload is never submitted as legacy data; 32-byte total and 25-byte payload are rejected before BlueZ submission | FR-042, SC-108 |
| BT-003 | SCN-006, SCN-007, SCN-008 | Capability threshold is separate from generic entry budget: `MaxScnRspLen=29` is insufficient and 30 is sufficient; scan response omits Flags AD; complete 26-byte envelope entry is 30 bytes; generic 31-byte entry accepted and 32-byte entry rejected | FR-042, SC-108 |
| BT-004 | SCN-009, SCN-010, SCN-042, SCN-043 | Extended-capable adapter receives the full 26-byte MCF payload in extended advertising through `org.bluez.LEAdvertisement1` with `SecondaryChannel`, no scan response dependency; 33-byte packet with Flags AD fits `MaxAdvLen` at the 33-byte boundary and not at 32 bytes | FR-043, SC-109 |
| BT-005 | SCN-011, SCN-012, SCN-013, SCN-014, SCN-033, SCN-037, SCN-044, SCN-045, SCN-046, SCN-047, SCN-048, SCN-049, SCN-067 | Scan-response-only adapter sets primary `ManufacturerData` to an empty map and places the complete 26-byte envelope in one `ScanResponseManufacturerData` entry when confirmed; fallback carries the complete 22-byte LTV-6 envelope when no confirmed full carrier remains; malformed full payload is not submitted through either full carrier and is not called a budget rejection | FR-043, SC-109 |
| BT-006 | SCN-015 to SCN-019, SCN-034, SCN-035 | `AlreadyExists`/`InProgress` retries with backoff; payload-size, capability, or unknown rejection advances untried carrier without a backoff loop; unknown errors stop after one advance; adapter-not-ready reports failure without advancing carriers or backoff retry; final failure reported | FR-044, SC-110 |
| BT-007 | SCN-020, SCN-021, SCN-022 | Type-1 and type-3 parse results match the pre-change baseline, including payloads delivered through extended advertising or scan response | FR-045, SC-111 |
| BT-008 | SCN-023, SCN-024, SCN-050 | Protocol documentation contains outgoing composition, 31-byte total, 24-byte manufacturer payload with Flags present, 30-byte scan response entry, 33-byte extended packet within `MaxAdvLen`, experimental carrier confirmation (running bluetoothd version parsed numerically from `--version` stdout at or above 5.83, experimental mode from `-E`/`--experimental` arguments and unconfirmed on PID lookup failure because config alone is not runtime confirmation, BlueZ-reported adapter capabilities, with no server-side D-Bus property confirming client-side support), accessible bluetoothd version probing order and skip rules, PID lookup failure continuing known-path and `PATH` probing while leaving experimental mode unconfirmed so experimental carriers stay unconfirmed and the base fallback applies even when a known-path or `PATH` candidate yields a version at or above 5.83, redacted version-unavailable reason after every candidate fails, experimental mode requirement, required/optional capability handling (`GetAll` presence contract, successful read keeps value even when `GetAll` omits the key, `UnknownProperty`/`InvalidArgs` absent only when `GetAll` lacks the key, failure cases with error name, no D-Bus message text parsing), carrier-scoped missing-input handling, base fallback only when no confirmed carrier can carry the full payload, carrier order, fallback triggers, and fallback warning; README and setup/doctor checks are deferred to the later documentation step | FR-046 |
| BT-009 | SCN-025 to SCN-029, SCN-051 | All BlueZ 5.83 or newer capability profiles, including BlueZ 5.88 QCA9377 missing optional property absent from `GetAll`, successful optional read kept when `GetAll` omits the key, PID lookup failure leaving experimental mode unconfirmed so experimental carriers stay unconfirmed even when a known-path or `PATH` candidate yields a version at or above 5.83, unresolvable bluetoothd version, malformed or multi-digit-minor `--version` output, experimental mode off, neither extended nor scan response, and capability query failure, keep a valid base advertisement within legacy limits | NFR-011, SC-108, SC-109 |
| BT-010 | SCN-030, SCN-031, SCN-032, SCN-066 | Fallback warnings, optional-property logs, version-unavailable logs, and registration errors name carrier, budget, and reason without credentials, tokens, certificates, or payload bytes; version-unavailable log appears only after every candidate fails | UR-013, SC-109 |
| BT-011 | SCN-039, SCN-040, SCN-041, SCN-052, SCN-062 to SCN-065 | Running bluetoothd version parsed numerically from `--version` stdout at or above 5.83 including exact 5.83, below-threshold 5.82, and multi-digit minor 5.100, BlueZ experimental mode, and BlueZ-reported adapter capabilities confirm experimental carriers, missing `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files are inconclusive, experimental mode off marks experimental properties unavailable, and absent carrier-specific optional confirmation input leaves only that carrier unconfirmed after a successful query | FR-042, SC-108 |
| BT-012 | SCN-059, SCN-060, SCN-061, SCN-065 | Accessible bluetoothd version probe resolves the `org.bluez` PID through `GetConnectionUnixProcessID` on `/org/freedesktop/DBus`, tries `/proc/<pid>/exe`, absolute `/proc/<pid>/cmdline` argv[0], known bluetoothd paths, and `PATH` directories in order, skips the `/proc/<pid>` candidates on PID lookup failure, skips inaccessible, failing, timed-out, or unparseable `--version` candidates, uses the first parseable numeric version, and leaves the version unknown with a redacted reason and unconfirmed experimental carriers only after every candidate fails; a PID lookup failure also leaves experimental mode unconfirmed because config alone is not runtime confirmation, so experimental carriers stay unconfirmed and the base fallback applies with a warning even when a known-path or `PATH` candidate yields a version at or above 5.83 | FR-042, NFR-011, SC-108 |
| BT-013 | SCN-067, SCN-068 | Missing full payload is normal only when full mode is inapplicable; malformed full envelope gets a distinct `InvalidPayload` result, never reaches extended or scan-response registration, and attempts only a valid base envelope; malformed base envelope stops construction before BlueZ registration; integrity failures have no budget-byte classification | FR-042, FR-043, SC-108, SC-109 |

## Change log

### 1.4 (2026-12-24, complete-envelope carrier and payload-integrity alignment)

Aligns carrier composition, payload integrity validation, and byte-budget
traceability with the implementation. Extended advertising and scan response
carry the complete 26-byte LTV-10 envelope; scan-response mode exposes an empty
primary manufacturer map. The legacy fallback carries the complete 22-byte
LTV-6 envelope. The retired 22+4 split experiment remains historical evidence
only; raw Android scanner callback bytes were not independently captured, and
HCI and Samsung MCFDS behavior were verified on Fedora Workstation 45 / BlueZ 5.88 / QCA9377 / Galaxy S23 Ultra SM-S918B (Android 17/API 37, MCFDS 4.6.12.16) / Galaxy Buds3 Pro only: primary HCI length 0; scan response length 30 with complete payload; MCFDS processed Buds record and selected Auto Switch target; authenticated phone command channel and Ready event succeeded; both handoff directions succeeded. Raw Android scan callback bytes were not independently captured.

#### MODIFIED

- Replaced retired split-envelope requirements and scenarios with complete-envelope
  composition and no receiver-side concatenation or reassembly (SCN-006,
  SCN-011, SCN-026).
- Separated the `MaxScnRspLen >= 30` capability threshold from generic
  31-byte-entry acceptance and 32-byte-entry rejection (TC-003, BT-003).
- Added exact 26-byte LTV-10 and 22-byte LTV-6 integrity validation,
  `InvalidPayload` classification, fallback behavior, and pre-registration
  failure for malformed base data (SCN-067, SCN-068, TC-012, BT-013).
- Updated protocol composition, data flow, topology, failure modes, acceptance criteria, and traceability. Recorded December 27, 2026 hardware verification for the specific configuration and evidence listed above; raw Android scan callback bytes were not independently captured.

### 1.3 (2026-12-23, requirements revision 1.3 alignment)

Aligns the specification with requirements revision 1.3 and the settled
accessible version-probe and `GetAll` optional-property decisions. Revision 1.2
semantics stay unchanged: required `SupportedCapabilities` field failure,
carrier confirmation evidence, experimental-mode gating, carrier byte budgets,
fallback triggers, redacted logging, and type-1/type-3 parsing. Hardware verification remains limited to the configuration documented in revision 1.4.

#### ADDED

- Accessible bluetoothd version probing: PID from
  `org.freedesktop.DBus.GetConnectionUnixProcessID` on
  `/org/freedesktop/DBus` for the `org.bluez` bus name, then ordered
  `/proc/<pid>/exe` readlink target, absolute `/proc/<pid>/cmdline` argv[0],
  known bluetoothd paths (`/usr/libexec/bluetooth/bluetoothd`,
  `/usr/lib/bluetooth/bluetoothd`, `/usr/sbin/bluetoothd`), and process
  environment `PATH` directories; PID lookup failure skips both `/proc/<pid>`
  candidates; inaccessible, failing, timed-out, or unparseable `--version`
  candidates are skipped; first parseable numeric major.minor version compared
  numerically against 5.83; redacted version-unavailable reason with unknown
  version and unconfirmed experimental carriers only after every candidate
  fails (SCN-059 to SCN-065, TC-011, BT-012).
- Optional-property presence contract through `GetAll` on
  `org.bluez.LEAdvertisingManager1`: successful property read keeps its value
  even when `GetAll` omits the key; `UnknownProperty` or `InvalidArgs` absent
  only when `GetAll` lacks the key; fail with the error name on present key,
  other error name, unrelated named `GetAll` failure, or separate property
  read on another property failing with `org.freedesktop.DBus.Error.Failed`;
  never parse D-Bus message text (SCN-053 to SCN-058).
- Version-unavailable observability scenario and log fields (SCN-066).

#### MODIFIED

- Scenarios SCN-001, SCN-036, SCN-037, SCN-039, SCN-040, SCN-051, the
  capability query requirement, documentation requirement, data flow, topology,
  failure modes, error handling, events, tests, and traceability now include
  the version-probe resolution order and `GetAll` optional-property contract.
- Added decision record reference
  `docs/decisions/009-ble-advertisement-capability-detection.md`.
- A PID lookup failure also leaves experimental mode unconfirmed because
  experimental mode comes from that bluetoothd process's `-E` or
  `--experimental` arguments and config alone is not runtime confirmation, so
  experimental carriers stay unconfirmed and the base fallback applies even
  when a known-path or `PATH` candidate yields a version at or above 5.83
  (SCN-060, capability requirement, documentation, tests, and observability).
- The scan response boundary row now states that inaccessible, failing,
  timed-out, or unparseable candidates are skipped and the first candidate whose
  stdout yields a parseable numeric major.minor version is used.

### 1.2 (2026-12-22, requirements revision 1.2 alignment)

Aligns the specification with requirements revision 1.2 and the settled
decision that BlueZ exposes no server-side D-Bus property confirming
client-side `ScanResponseManufacturerData` or `SecondaryChannel` support.
Byte budgets, carrier order, error classification, redacted logging, and
type-1/type-3 parsing stay as specified.

#### ADDED

- Experimental carrier confirmation from running bluetoothd version at or
  above 5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter
  capabilities (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response;
  non-empty `SupportedSecondaryChannels` for extended advertising).
- Carrier-scoped missing-input handling after a successful capability query
  for carrier-specific optional confirmation input, with required
  `SupportedCapabilities` field failure still failing the query for both
  carriers (SCN-052).
- Base fallback only when no confirmed carrier can carry the full 26-byte
  payload, including the extended-confirmed but `MaxAdvLen` below 33 case
  advancing to base fallback when scan response is unsupported or unconfirmed
  (SCN-043, SCN-052).

#### MODIFIED

- Capability query requirement confirms carriers from bluetoothd version,
  experimental mode, and BlueZ-reported adapter capabilities instead of D-Bus
  introspection or property presence.
- Scan response availability now requires `MaxScnRspLen` at least 30 bytes with
  the running bluetoothd version at or above 5.83 and experimental mode enabled;
  extended availability requires non-empty `SupportedSecondaryChannels` plus
  the 33-byte packet fit within `MaxAdvLen`.
- Scenarios SCN-001, SCN-009 to SCN-012, SCN-033, SCN-037 to SCN-045, SCN-047,
  SCN-051, documentation, failure modes, error handling, events, tests, and
  traceability updated for the revision 1.2 confirmation rule and
  carrier-scoped missing-input handling.

#### REMOVED

- D-Bus introspection and property presence as experimental property support
  evidence.

### 1.1 (2026-12-22, issue #23 follow-up fix)

Amends the specification for the requirements revision 1.1 delta on the
Fedora 45, BlueZ 5.88, QCA9377 follow-up field report. Byte budgets, carrier
order, error classification, redacted logging, and type-1/type-3 parsing stay
as specified.

#### ADDED

- Required `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) validation
  failure behavior (SCN-038).
- Optional `SupportedSecondaryChannels` empty-list handling, redacted log,
  and independent scan response evaluation (SCN-036 to SCN-038).
- Runtime BlueZ support-confirmation predicate for experimental properties
  (bluetoothd version plus D-Bus introspection or property presence), missing
  `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and
  `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files as
  inconclusive evidence, and experimental mode gating (SCN-039,
  SCN-040, SCN-041).
- Extended advertising 33-byte packet budget with Flags AD and exact
  `MaxAdvLen` boundary scenarios (SCN-042, SCN-043).
- Unified fallback triggers, experimental mode off fallback, support-unconfirmed
  fallback, capability query failure fallback, rejected extended advertising
  advancing to scan response, and rejected scan response fallback scenarios
  (SCN-044 to SCN-049).
- Planned setup and doctor guidance for enabling BlueZ experimental mode
  (SCN-050, deferred to a later documentation step).
- BlueZ 5.88 QCA9377 missing optional property profile (SCN-051).
- Runtime BlueZ support-confirmation tests and black-box acceptance criteria
  (TC-010, BT-011).
- Decision record reference
  `docs/decisions/008-ble-advertisement-capability-fallback.md`.

#### MODIFIED

- Capability query requirement now requires `SupportedCapabilities` and treats
  missing or `UnknownProperty` `SupportedSecondaryChannels` as an empty list
  while keeping the query successful.
- Extended advertising availability now requires the 33-byte packet (Flags AD
  included) to fit within `MaxAdvLen`, `SupportedSecondaryChannels` non-empty,
  experimental mode enabled, and the runtime BlueZ support-confirmation
  predicate confirming `SecondaryChannel`; previous wording used capacity above
  the 31-byte legacy limit.
- Scan response availability now requires `MaxScnRspLen` at least 30 bytes,
  experimental mode enabled, and the runtime BlueZ support-confirmation
  predicate confirming `ScanResponseManufacturerData`, evaluated independently
  of `SupportedSecondaryChannels`.
- Documentation, observability, failure modes, error handling, events, tests,
  and traceability updated for the runtime evidence, experimental mode, unified
  fallback triggers, and optional-property redaction.

#### REMOVED

- Installed BlueZ XML file inspection as support evidence for experimental
  properties.
- Old per-condition fallback wording that omitted capability query failure and
  carrier-order advancement.

## Traceability

| Requirement | Spec section | Verified by |
|---|---|---|
| FR-042 | Requirement: Capability query and legacy size enforcement; Requirement: Fallback warning and error observability | Implementation tests TC-001 to TC-003, TC-009 to TC-012; black-box acceptance BT-001 to BT-003, BT-010 to BT-013 (SCN-001 to SCN-008, SCN-030 to SCN-032, SCN-036 to SCN-041, SCN-052 to SCN-068) |
| FR-043 | Requirement: Advertisement carrier selection and fallback; Requirement: Fallback warning and error observability | Implementation tests TC-004, TC-007, TC-008, TC-009, TC-010, TC-012; black-box acceptance BT-004, BT-005, BT-008, BT-009, BT-010, BT-011, BT-013 (SCN-009 to SCN-014, SCN-030 to SCN-033, SCN-042 to SCN-049, SCN-062 to SCN-068) |
| FR-044 | Requirement: Retry scope for registration failures; Requirement: Fallback warning and error observability | Implementation tests TC-005, TC-009; black-box acceptance BT-006, BT-010 (SCN-015 to SCN-019, SCN-030 to SCN-032, SCN-034, SCN-035) |
| FR-045 | Requirement: Manufacturer-data parsing compatibility | Implementation test TC-006; black-box acceptance BT-007 (SCN-020 to SCN-022) |
| FR-046 | Requirement: Documentation of strategy, budgets, and fallback warning | Implementation test TC-007; black-box acceptance BT-008 (SCN-023, SCN-024, SCN-050) |
| NFR-011 | Requirement: Adapter capability profile compatibility | Implementation tests TC-008, TC-011; black-box acceptance BT-009, BT-012 (SCN-025 to SCN-029, SCN-051, SCN-059 to SCN-061, SCN-065) |
| BR-009, UR-013 | Requirements for capability-aware advertisement budget and fallback (FR-042 to FR-046, NFR-011) | Acceptance review SC-108 to SC-111 and BT-001 to BT-013 |
