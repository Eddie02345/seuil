# Decision 007: Capability-Aware BLE Advertisement Budget and Fallback

## Status
Accepted (2026-12-21)

## Context
Issue #23: the 22-byte Samsung MCF base payload registers on adapters with a
31-byte legacy advertising limit. Adding the connected Buds type-3 record makes
the manufacturer payload 26 bytes and the legacy advertising packet 33 bytes
with Flags AD and manufacturer AD overhead, exceeding the 31-byte limit and
causing BlueZ registration failures and retry loops on adapters that cannot
carry the full payload through legacy advertising alone. Requirements delta:
`docs/requirements/BRD-seuil-ble-advertisement.md` (BR-009),
`docs/requirements/URD-seuil-ble-advertisement.md` (UR-013), and
`docs/requirements/FR-NFR-seuil-ble-advertisement.md` (FR-042 to FR-046,
NFR-011).

## Decision
The advertiser becomes capability-aware:

- Query adapter advertising capabilities before the first registration attempt
  through `org.bluez.LEAdvertisingManager1` on `/org/bluez/hciN`:
  `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`),
  `SupportedSecondaryChannels`, and the support-confirmation predicate for
  experimental properties. Return to the 22-byte base payload with a warning
  if the capability query fails or experimental support cannot be confirmed.
- Enforce legacy budgets before any submission: legacy advertising data at most
  31 bytes total including Flags AD and manufacturer AD overhead; a single
  legacy manufacturer payload at most 24 bytes when Flags AD is present.
- Build scan response data without Flags AD; the full 26-byte manufacturer
  payload plus the 4-byte manufacturer AD header is 30 bytes, within the
  31-byte entry limit.
- Select the carrier in this order: extended advertising carrying the full
  26-byte MCF payload when the adapter supports it, registered through a
  custom `org.bluez.LEAdvertisement1` object with experimental
  `SecondaryChannel` only when the support-confirmation predicate confirms
  support; otherwise a valid legacy base advertisement within legacy limits
  with the full 26-byte payload placed in a BlueZ scan response through
  experimental `ScanResponseManufacturerData` only when scan response is
  supported and support is confirmed; otherwise the 22-byte base payload within
  legacy limits with a warning when scan response is unsupported, support is
  unconfirmed or rejected, or registration is rejected. Availability and
  behavior of these experimental properties on BlueZ 5.83 are an unverified
  assumption `[NEEDS VALIDATION]` from external BlueZ LEAdvertisement D-Bus
  interface documentation. The repository note at
  `daemon/src/ble/mod.rs:1596-1597` records that BlueZ's D-Bus advertisement
  object has no scan-response field and that callers publish split payloads
  through their own transport, so the custom object is registered over `zbus` 5
  through `org.bluez.LEAdvertisingManager1.RegisterAdvertisement` only when
  the predicate is true. D-Bus acceptance alone is not confirmation because
  BlueZ can silently ignore an unknown property; there is no post-registration
  detection of silent ignoring, and the SCN-033 22-byte base-payload fallback
  is the default path for unconfirmed support.
- Treat a capability query failure conservatively (no extended advertising, no
  scan response), selecting the 22-byte base payload with a warning and never
  submitting an oversize legacy payload.
- Retry registration with backoff only for transient registration collisions
  (`org.bluez.Error.AlreadyExists` or `org.bluez.Error.InProgress`).
  Classification uses the D-Bus error name and property/registration context
  only and never matches error message text. Payload-size rejections
  (`org.bluez.Error.InvalidArguments` on a legacy candidate without
  experimental properties), capability rejections (`org.bluez.Error.NotSupported`,
  `org.bluez.Error.NotPermitted`, or `org.bluez.Error.InvalidArguments` with
  experimental `ScanResponseManufacturerData` or `SecondaryChannel`), and
  unknown errors (including `org.bluez.Error.Failed`) advance to the next
  untried carrier in the stated order without a backoff retry loop; unknown
  errors advance at most once and are recorded as `unknown`. Adapter-not-ready
  (`org.bluez.Error.NotReady`) reports failure without advancing carriers or
  entering a backoff retry loop; the lifecycle re-registers after power-on.
- Keep existing type-1 and type-3 manufacturer-data parsing unchanged.
- Emit fallback warnings and registration errors that name the carrier, byte
  budget, and reason and exclude account credentials, tokens, certificates, and
  raw payload bytes.
- Document the outgoing composition, budgets, carrier order, and fallback
  warning in `docs/PROTOCOL_SPEC.md` section 2.12. The README update lands in a
  later documentation step.
- Record that the baseline FR-015 amendment and affected transport-spec wording
  land in a later documentation/spec step; this decision does not claim the
  baseline documents are already amended.

## Rationale
- The 26-byte payload plus 3 bytes of Flags AD and 4 bytes of manufacturer AD
  overhead is 33 bytes, over the 31-byte legacy limit. The 22-byte base payload
  is 29 bytes and fits.
- Scan response data omits Flags AD, so the full 26-byte payload in a
  manufacturer AD entry is 30 bytes including the 4-byte header and fits within
  31 bytes. Scan-response-only adapters can carry the full payload while the
  base advertisement stays valid.
- Querying capabilities before registration prevents blind submission of an
  oversize legacy payload and avoids retry loops.
- Extended advertising carries the full payload without the legacy limit when
  available.
- Restricting backoff to transient collisions preserves recovery from transient
  races without looping on deterministic payload-size or capability rejections.
- Leaving type-1 and type-3 parsing untouched preserves the verified parser
  mappings in `docs/PROTOCOL_SPEC.md` sections 2.5, 2.6, 2.9, and 2.11.
- Redacted warning and error records keep the fallback observable without
  leaking account material or payload bytes.

## Alternatives Considered
- Drop or truncate the type-3 record for all adapters. Rejected: loses the Buds
  advertisement id and state flags the phone uses to map PSM owner to Buds for
  handoff.
- Submit the 26-byte payload as legacy data and retry on failure. Rejected:
  exceeds the 31-byte legacy limit at 33 bytes total and causes registration
  failures and retry loops.
- Always register the 22-byte base payload. Rejected: discards full payload
  delivery on adapters that support extended advertising or scan response.
- Retry payload-size and capability rejections with backoff. Rejected:
  deterministic rejections cannot clear by retry and form a loop.

## Consequences
- Positive: advertisement registration succeeds across capability profiles; the
  full payload is carried where supported; no oversize legacy submission occurs;
  no retry loop follows size or capability rejections; parser behavior stays
  stable.
- Negative: on adapters with neither extended advertising nor scan response
  support, the advertisement carries the 22-byte base payload without the type-3
  Buds record, with a warning.
- Neutral: README documentation and the baseline FR-015 amendment land in later
  steps; no hardware verification is claimed by this decision. Availability and
  behavior of the experimental BlueZ 5.83 `ScanResponseManufacturerData` and
  `SecondaryChannel` properties remain `[NEEDS VALIDATION]`; the support
  confirmation predicate defaults to the SCN-033 22-byte base-payload fallback
  when support cannot be confirmed.

## References
- Protocol notes: `docs/PROTOCOL_SPEC.md` section 2.12
- Specification: `specs/spec-ble-advertisement.md`
- Requirements: `docs/requirements/BRD-seuil-ble-advertisement.md` (BR-009),
  `docs/requirements/URD-seuil-ble-advertisement.md` (UR-013),
  `docs/requirements/FR-NFR-seuil-ble-advertisement.md` (FR-042 to FR-046,
  NFR-011)
- Acceptance: SC-108, SC-109, SC-110, SC-111
- Decision log entry: `DECISIONS.md` (2026-12-21: Capability-aware BLE
  advertisement budget and fallback)

## Related Decisions
- `001-samsung-continuity-implementation.md` (advertisement and BLE transport)
- `006-galaxy-a54-peer-ns-ap-mapping.md` (protocol-notes numbering and parser
  compatibility)
