# Decision 008: Runtime BlueZ Capability Fallback for BLE Advertisement

## Status
Accepted (2026-12-22)

## Context
Follow-up to the issue #23 capability-aware BLE advertisement change recorded
in `007-ble-advertisement-budget.md`. A field report on Fedora 45, BlueZ 5.88,
QCA9377, Galaxy S23 Ultra, and Galaxy Buds3 Pro observed
`carrier=base_fallback reason=capability_query_failed full_payload=true` even
though `SupportedCapabilities` reported `MaxAdvLen=31` and `MaxScnRspLen=31`.
Querying `SupportedSecondaryChannels` returned
`org.freedesktop.DBus.Error.UnknownProperty` and the property was absent from
`GetAll`. BlueZ `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml`
and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files
were absent, and BlueZ experimental mode was not enabled.

Requirements revision 1.2 is the source of truth for this decision, amended by
revision 1.3 for accessible bluetoothd version probing and `GetAll`-based
optional-property presence:
`docs/requirements/BRD-seuil-ble-advertisement.md` (BR-009),
`docs/requirements/URD-seuil-ble-advertisement.md` (UR-013), and
`docs/requirements/FR-NFR-seuil-ble-advertisement.md` (FR-042 to FR-046,
NFR-011). Revision 1.2 and the settled 2026-12-22 carrier-confirmation
decision replace runtime D-Bus introspection with confirmation from running
bluetoothd version at or above 5.83, BlueZ experimental mode enabled, and
BlueZ-reported adapter capabilities, because BlueZ exposes no server-side
D-Bus property that confirms client-side `ScanResponseManufacturerData` or
`SecondaryChannel` support. Revision 1.3 replaces `UnknownProperty`-only
optional-property wording with the `GetAll` presence contract and defines the
accessible version-probe resolution order recorded in
`docs/decisions/009-ble-advertisement-capability-detection.md`.

## Decision
Amend the capability query, experimental support confirmation, carrier
selection, and documentation as follows:

- Require `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) in the
  capability query and fail the query when it is absent, unreadable, or lacks
  `MaxAdvLen` or `MaxScnRspLen` because the field is missing, the entry is
  empty, or the value has the wrong type.
- Treat a missing or `UnknownProperty`/`InvalidArgs` `SupportedSecondaryChannels`
  as an empty list only when `GetAll` on `org.bluez.LEAdvertisingManager1` lacks
  the key, while a successful property read returns its value even when `GetAll`
  omits the key; log the redacted optional-property notice without payload,
  account, or credential data, keep the capability query successful, and
  evaluate scan response support independently of `SupportedSecondaryChannels`.
  Fail the capability query with the error name only when that read returned
  `UnknownProperty` or `InvalidArgs` and `GetAll` contains the key, when that
  read returned another error name, when `GetAll` fails with a named error, or
  when a separate property read on another property fails with its error name;
  never parse D-Bus message text.
- Confirm experimental `ScanResponseManufacturerData` and `SecondaryChannel`
  carriers only when the running bluetoothd version (resolved through the
  accessible candidate probe order in
  `docs/decisions/009-ble-advertisement-capability-detection.md` and compared
  numerically from `--version` stdout) is at or above 5.83, BlueZ
  experimental mode is enabled, and BlueZ-reported adapter capabilities show
  the carrier (`SupportedCapabilities.MaxScnRspLen >= 30` for scan response;
  non-empty `SupportedSecondaryChannels` for extended advertising), because
  BlueZ exposes no server-side D-Bus property that confirms client-side
  `ScanResponseManufacturerData` or `SecondaryChannel` support. Missing
  installed `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and
  `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files are
  inconclusive evidence, not proof that the properties are absent.
- Require BlueZ experimental mode to be enabled for the experimental carriers,
  determined from bluetoothd `-E` or `--experimental` process arguments. When
  experimental mode is off, treat the experimental properties as unavailable so
  scan response and extended advertising are unconfirmed and the 22-byte base
  fallback remains valid. If the PID lookup fails, experimental mode is
  unconfirmed because a config file value alone is not runtime confirmation, so
  experimental carriers stay unconfirmed and the base fallback applies even
  when a known-path or `PATH` candidate yields a version at or above 5.83.
  Record the requirement in the protocol notes in this step; README, setup,
  and doctor guidance will mention enabling BlueZ experimental mode for
  extended and scan-response carriers while keeping the base fallback valid and
  land in a later documentation step.
- Apply carrier-scoped missing-input handling only after a successful
  capability query and only to carrier-specific optional confirmation evidence
  such as `SupportedSecondaryChannels` for extended advertising: an absent
  optional input leaves only that carrier unconfirmed. A missing or invalid
  required `SupportedCapabilities` field (`MaxAdvLen` or `MaxScnRspLen`) fails
  the capability query for both carriers instead.
- Use one fallback trigger list everywhere: scan response unsupported, support
  unconfirmed, capability query fails, or registration is rejected after
  carrier-order advancement exhausts earlier carriers. Apply the 22-byte base
  fallback only when no confirmed carrier can carry the full 26-byte payload
  (for example, extended advertising confirmed but `MaxAdvLen` below 33 bytes
  with scan response unsupported or unconfirmed). A rejected extended
  advertising attempt advances to scan response when available before base
  fallback; a rejected scan response attempt advances to the base fallback.
- Extended advertising carries Flags AD and must fit the full packet within
  `MaxAdvLen`: 3-byte Flags AD plus 4-byte manufacturer AD header plus 26-byte
  payload equals 33 bytes. Accept `MaxAdvLen` of exactly 33 bytes and treat
  32 bytes as unavailable. Keep the exact boundary scenarios consistent with
  these values.
- Keep existing legacy byte budgets (31 bytes total legacy advertising data
  including Flags AD and manufacturer AD overhead; 24-byte legacy manufacturer
  payload with Flags AD present), scan response budget (Flags AD omitted; 26-byte
  payload plus 4-byte header equals 30 bytes, within 31 bytes), carrier order,
  error classification, redacted logging, and type-1 and type-3 parsing
  semantics unchanged.

## Rationale
- `SupportedCapabilities` carries the fields panel selection needs; a missing
  `MaxAdvLen`, `MaxScnRspLen`, empty entry, or wrong-type value leaves carrier
  fit unknown and must fail the query conservatively.
- `SupportedSecondaryChannels` is optional on BlueZ 5.88 QCA9377. Failing the
  whole capability query on its absence or `UnknownProperty`/`InvalidArgs`
  response discards usable `SupportedCapabilities` data and can disable scan
  response even when scan response support is independent; `GetAll` key
  presence distinguishes an absent optional property from a present property
  whose read fails.
- BlueZ exposes no server-side D-Bus property that confirms client-side
  `ScanResponseManufacturerData` or `SecondaryChannel` support, so confirmation
  uses the running bluetoothd version at or above 5.83, BlueZ experimental mode
  enabled, and BlueZ-reported adapter capabilities (`SupportedCapabilities.MaxScnRspLen >= 30`
  for scan response; non-empty `SupportedSecondaryChannels` for extended
  advertising). Missing installed
  `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and
  `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files only
  show those files are absent, so they are inconclusive rather than proof the
  properties are absent.
- Carrier-scoped missing-input handling preserves usable evidence for the
  unaffected carrier after a successful query, while required
  `SupportedCapabilities` fields leave carrier fit unknown and must fail the
  query for both carriers.
- Experimental interfaces are inert when BlueZ experimental mode is off, so
  treating the properties as unavailable prevents selecting an unconfirmed
  carrier while preserving the valid base fallback.
- One fallback trigger list keeps protocol notes, warnings, and strategy
  aligned, applying the base fallback only when no confirmed carrier can carry
  the full payload, and advancing extended advertising rejections to scan
  response preserves full payload delivery before base fallback.
- Counting Flags AD in the extended packet fit matches the built advertising
  data and avoids an off-by-two-byte error at the `MaxAdvLen` boundary.

## Alternatives Considered
- Keep treating missing or `UnknownProperty`/`InvalidArgs` `SupportedSecondaryChannels`
  as a capability query failure. Rejected: discards valid `SupportedCapabilities`
  data and disables independently usable scan response when `GetAll` shows the
  key is absent.
- Treat missing `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml`
  and `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files
  as proof the experimental properties are absent. Rejected: missing installed
  files only show the files are absent; support confirmation uses the
  running bluetoothd version at or above 5.83, BlueZ experimental mode, and
  BlueZ-reported adapter capabilities.
- Ignore BlueZ experimental mode and rely on the predicate alone. Rejected:
  experimental properties are unavailable when experimental mode is off, and
  attempting them would select an unconfirmed carrier.
- Keep separate fallback trigger lists per carrier. Rejected: gaps between
  lists caused inconsistent behavior and documentation.
- Treat any absent carrier confirmation input as a query failure for both
  carriers. Rejected: after a successful query only carrier-specific optional
  evidence such as `SupportedSecondaryChannels` is carrier-scoped; required
  `SupportedCapabilities` fields fail the query for both carriers.
- Remove BlueZ experimental mode gating because the confirmation predicate
  already checks version and adapter capabilities. Rejected: experimental
  properties are inert when experimental mode is off.
- Count only the manufacturer payload against `MaxAdvLen` for extended
  advertising. Rejected: the built packet includes Flags AD, so the fit check
  is 33 bytes, not 31.
- Select the base fallback whenever extended advertising is confirmed even if
  it cannot carry the 33-byte packet. Rejected: the base fallback applies only
  when no confirmed carrier can carry the full 26-byte payload; a confirmed
  extended carrier whose `MaxAdvLen` is below 33 bytes still advances to scan
  response or base fallback as available.

## Consequences
- Positive: BlueZ 5.88 QCA9377 profiles with a missing or
  `UnknownProperty`/`InvalidArgs` `SupportedSecondaryChannels` absent from
  `GetAll` keep a successful capability query, keep a successful property read
  value even when `GetAll` omits the key, and evaluate scan response
  independently; carrier availability is confirmed from running
  bluetoothd version at or above 5.83 (resolved through the accessible
  version-probe order in decision 009), BlueZ experimental mode, and
  BlueZ-reported adapter capabilities; carrier-scoped missing-input handling
  leaves only the affected carrier unconfirmed; the base fallback applies only
  when no confirmed carrier can carry the full payload; experimental mode off
  keeps the base fallback valid; fallback triggers and extended `MaxAdvLen`
  boundary behavior are consistent across the specification and protocol notes.
- Pending: implementation alignment in `daemon/src/ble/advertisement.rs`
  remains pending. The current implementation still treats extended
  advertising as available above 31 bytes rather than at 33 bytes
  (`daemon/src/ble/advertisement.rs:141-147`), requires installed interface
  XML and omits experimental mode (`daemon/src/ble/advertisement.rs:173-185`),
  and fails the query when `SupportedSecondaryChannels` is absent
  (`daemon/src/ble/advertisement.rs:1274-1277`).
- Negative: without BlueZ experimental mode, extended and scan-response
  carriers stay unavailable and the 22-byte base payload is registered with a
  warning.
- Neutral: legacy byte budgets, carrier order, error classification, redacted
  logging, and type-1 and type-3 parsing stay unchanged; hardware verification
  is not claimed by this decision; README, setup, and doctor guidance land in a
  later documentation step.

## References
- Protocol notes: `docs/PROTOCOL_SPEC.md` section 2.12
- Specification: `specs/spec-ble-advertisement.md`
- Requirements: `docs/requirements/BRD-seuil-ble-advertisement.md` (BR-009),
  `docs/requirements/URD-seuil-ble-advertisement.md` (UR-013),
  `docs/requirements/FR-NFR-seuil-ble-advertisement.md` (FR-042 to FR-046,
  NFR-011)
- Acceptance: SC-108, SC-109, SC-110, SC-111
- Decision log entries: `DECISIONS.md` (2026-12-22: Experimental carrier
  confirmation via BlueZ version and runtime state; Carrier-scoped missing-input
  and fit-check clarification; 2026-12-23: Accessible bluetoothd version probe
  fallback; Optional property presence verified with GetAll)
- Amendment record: `009-ble-advertisement-capability-detection.md` (revision
  1.3 accessible version probing and `GetAll` optional-property contract)

## Related Decisions
- `007-ble-advertisement-budget.md` (capability-aware BLE advertisement budget
  and fallback)
- `001-samsung-continuity-implementation.md` (advertisement and BLE transport)
- `006-galaxy-a54-peer-ns-ap-mapping.md` (protocol-notes numbering and parser
  compatibility)
