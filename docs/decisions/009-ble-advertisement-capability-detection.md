# Decision 009: Accessible Bluetoothd Version Probing and GetAll Optional-Property Presence

## Status
Accepted (2026-12-23)

## Context
Follow-up to the capability-aware BLE advertisement change in
`007-ble-advertisement-budget.md` and `008-ble-advertisement-capability-fallback.md`.
Revision 1.2 confirmation required the running bluetoothd version at or above
5.83, BlueZ experimental mode enabled, and BlueZ-reported adapter capabilities
showing the carrier, but the version probe assumed `/proc/<pid>/exe` was
readable and the optional-property rule mentioned only `UnknownProperty` and
absence from `GetAll`. Two follow-up gaps remained:

- A `/proc/<pid>/exe` readlink target can be absent, unreadable, or point at a
  wrapper, so a single-path version probe can fail even when bluetoothd is
  installed and predictable paths or `PATH` can resolve it.
- BlueZ can return `org.freedesktop.DBus.Error.InvalidArgs` as well as
  `org.freedesktop.DBus.Error.UnknownProperty` for optional
  `SupportedSecondaryChannels`; a successful property read must not be
  discarded because `GetAll` omits the key, and an error on a present key or an
  unrelated error must fail the capability query instead of being treated as
  an absent optional property.

Requirements revision 1.3 is the source of truth for this decision:
`docs/requirements/BRD-seuil-ble-advertisement.md` (BR-009),
`docs/requirements/URD-seuil-ble-advertisement.md` (UR-013), and
`docs/requirements/FR-NFR-seuil-ble-advertisement.md` (FR-042 to FR-046,
NFR-011). The settled 2026-12-23 decisions are recorded in `DECISIONS.md`.

## Decision
Amend version probing and optional-property handling as follows:

- Resolve the running bluetoothd PID through
  `org.freedesktop.DBus.GetConnectionUnixProcessID` on `/org/freedesktop/DBus`
  for the `org.bluez` bus name.
- Probe candidate executables in this order with `--version`: the
  `/proc/<pid>/exe` readlink target; `/proc/<pid>/cmdline` argv[0] when that
  path is absolute; the known bluetoothd paths
  `/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, and
  `/usr/sbin/bluetoothd`; then the directories in the process environment's
  `PATH` in order.
- Skip both `/proc/<pid>` candidates when the PID lookup fails and continue
  with the known paths and `PATH`. Skip any candidate that is inaccessible,
  fails, times out, or yields unparseable `--version` output.
- A PID lookup failure also leaves BlueZ experimental mode unconfirmed, because
  experimental mode comes from that bluetoothd process's `-E` or
  `--experimental` arguments and a config file value alone is not runtime
  confirmation. Experimental carriers stay unconfirmed and the 22-byte base
  fallback applies even when a known-path or `PATH` candidate yields a version
  at or above 5.83.
- Use the first candidate whose `--version` stdout yields a parseable numeric
  major.minor version, compare components numerically against 5.83, and accept
  the exact 5.83 threshold. Numeric comparison makes 5.100 greater than 5.83.
- Only after every candidate fails, log a redacted version-unavailable reason
  and treat the running bluetoothd version as unknown, keeping experimental
  carriers unconfirmed.
- Query `GetAll` on `org.bluez.LEAdvertisingManager1` to determine whether
  `SupportedSecondaryChannels` is present. A successful property read returns
  its value even when `GetAll` omits the key.
- Treat `UnknownProperty` or `InvalidArgs` on the `SupportedSecondaryChannels`
  read as absent only when `GetAll` lacks the key, using an empty list and
  logging the redacted optional-property notice without payload, account, or
  credential data, while keeping the capability query successful and evaluating
  scan response independently.
- Fail the capability query with the error name only when that property read
  returned `UnknownProperty` or `InvalidArgs` and `GetAll` contains the key,
  when that read returned another error name, when `GetAll` fails with a named
  error, or when a separate property read on another property fails with its
  error name, including `org.freedesktop.DBus.Error.Failed`.
- Never parse D-Bus error message text to infer property presence or error
  cause.
- Keep all revision 1.2 semantics unchanged: required
  `SupportedCapabilities` field failure, carrier confirmation evidence,
  experimental-mode gating, carrier byte budgets, fallback triggers, redacted
  logging, and unchanged type-1 and type-3 parsing.

## Rationale
- `/proc/<pid>/exe` alone can be unreadable or point at a wrapper; ordered
  accessible candidates reuse the PID when available and fall back to known
  paths and `PATH` without claiming support when nothing resolves.
- Without a PID there is no bluetoothd process argument source for
  experimental mode, and a config file value alone is not runtime confirmation,
  so a known-path or `PATH` version at or above 5.83 cannot confirm an
  experimental carrier; the base fallback stays valid.
- Treating total version-probe failure as unknown rather than throwing or
  confirming keeps experimental carriers unconfirmed and preserves the valid
  base fallback.
- `GetAll` key presence separates a genuinely absent optional property from a
  present property whose read fails, and a successful read value is stronger
  evidence than a `GetAll` omission.
- Failing on present-key `UnknownProperty`/`InvalidArgs`, other error names,
  named `GetAll` failures, and separate property read failures prevents silent
  capability misclassification while never depending on D-Bus message text.
- Numeric major.minor comparison handles multi-digit minors correctly.

## Alternatives Considered
- Keep a single `/proc/<pid>/exe --version` probe. Rejected: fails when that
  path is unreadable or points at a wrapper despite an accessible bluetoothd
  executable.
- Parse D-Bus error message text or treat any `GetAll` omission as absence.
  Rejected: message text is not a stable contract, and a successful property
  read or present key must be honored.
- Treat only `UnknownProperty` as an absent optional property. Rejected: BlueZ
  can return `InvalidArgs` as well.
- Treat any error from `SupportedSecondaryChannels` as an absent optional
  property. Rejected: errors on a present key, unrelated error names, and
  failures on another property must fail the capability query.
- Treat every version-probe failure as a daemon startup error. Rejected: the
  base 22-byte fallback stays valid without a resolved version; unknown
  version keeps experimental carriers unconfirmed.

## Consequences
- Positive: version confirmation survives unreadable or wrapper `/proc/<pid>`
  paths and unparseable candidate output, while PID lookup failure continues
  known-path and `PATH` probing for the version and still leaves experimental
  mode unconfirmed so experimental carriers stay unconfirmed and the base
  fallback applies even when a known-path or `PATH` candidate yields a version
  at or above 5.83; optional
  property presence distinguishes absent keys from failing reads and preserves
  successful values even when `GetAll` omits the key; observability gains a
  redacted optional-property notice with property name, error name, and `GetAll`
  key-presence result, and a redacted version-unavailable notice emitted only
  after every candidate fails.
- Implemented: the revision 1.3 probing order, `GetAll` presence contract,
  redacted logging, probe timeouts and executable hardening, and their tests
  are implemented in `daemon/src/ble/advertisement.rs` and
  `daemon/tests/ble_advertisement_test.rs`, and passed the Pre-Test, Security,
  Testing, and Code Review gates; no hardware verification is claimed by this
  decision.
- Negative: when every bluetoothd candidate fails, or the PID lookup fails so
  experimental mode is unconfirmed, experimental carriers stay unconfirmed and
  the 22-byte base payload is registered with a warning.
- Neutral: revision 1.2 byte budgets, carrier order, error classification,
  redacted logging, and type-1 and type-3 parsing stay unchanged; no new
  hardware verification is claimed by this decision; README, setup, and doctor
  guidance land in a later documentation step.

## References
- Protocol notes: `docs/PROTOCOL_SPEC.md` section 2.12
- Specification: `specs/spec-ble-advertisement.md` (revision 1.3)
- Requirements: `docs/requirements/BRD-seuil-ble-advertisement.md` (BR-009),
  `docs/requirements/URD-seuil-ble-advertisement.md` (UR-013),
  `docs/requirements/FR-NFR-seuil-ble-advertisement.md` (FR-042 to FR-046,
  NFR-011)
- Decision log entries: `DECISIONS.md` (2026-12-23: Accessible bluetoothd
  version probe fallback; Optional property presence verified with GetAll)

## Related Decisions
- `008-ble-advertisement-capability-fallback.md` (runtime BlueZ capability
  fallback for BLE advertisement)
- `007-ble-advertisement-budget.md` (capability-aware BLE advertisement budget
  and fallback)
- `001-samsung-continuity-implementation.md` (advertisement and BLE transport)
- `006-galaxy-a54-peer-ns-ap-mapping.md` (protocol-notes numbering and parser
  compatibility)
