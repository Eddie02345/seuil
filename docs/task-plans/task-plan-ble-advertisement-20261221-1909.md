# Task Plan: capability-aware BLE advertisement budget and fallback

**Target Language:** Rust
**Target Framework:** tokio + bluer 0.17 + zbus 5 (async Linux daemon)
**Generated:** 2026-12-21 19:09

---

## Specification Summary

- **Spec ID:** `specs/spec-ble-advertisement.md` (parent: `specs/spec-transport-lifecycle-hardening.md`)
- **Linked Requirements:** BR-009, UR-013, FR-042, FR-043, FR-044, FR-045, FR-046, NFR-011
- **Delta sources:** `docs/requirements/FR-NFR-seuil-ble-advertisement.md`, `docs/requirements/URD-seuil-ble-advertisement.md`, `docs/requirements/BRD-seuil-ble-advertisement.md`
- **Decision record:** `docs/decisions/007-ble-advertisement-budget.md`; settled answers in `DECISIONS.md` (2026-12-21)
- **Protocol notes:** `docs/PROTOCOL_SPEC.md` section 2.12 is already recorded in an earlier step; this plan verifies it and updates README and verification docs only.
- **BlueZ assumption:** availability and behavior of experimental `ScanResponseManufacturerData` and `SecondaryChannel` on BlueZ 5.83 are `[NEEDS VALIDATION]`; unconfirmed support selects the 22-byte base fallback (SCN-033).

Code-skill reference names below match those already used in `docs/task-plans/task-plan-open-issues-20261218-1452.md`; the code skill directory is outside this session's read scope, so existence is taken from that plan rather than re-globbed.

Crate: `daemon/` (package `seuil`, binary-only; integration tests include source modules via `#[path = "../src/..."] mod ...;` as in `daemon/tests/open_issues_acceptance_test.rs:36-61`).

---

## Acceptance Criteria

The settled boundaries every step traces to; full scenarios live in the spec and the FR-NFR delta.

| Scenario | GIVEN | WHEN | THEN |
|---|---|---|---|
| SCN-001 | capabilities not yet queried | registration begins | capabilities and support-confirmation predicate run before first registration attempt |
| SCN-002, SCN-014 | 22-byte base payload, 31-byte legacy adapter | legacy payload built | 29 bytes total (3 Flags AD + 4 header + 22), payload 22 <= 24; registers |
| SCN-003 | 26-byte full payload, 31-byte legacy adapter | registration requested | oversize legacy payload never submitted; supported carrier or base fallback selected |
| SCN-004, SCN-005 | exact 31-byte total / 24-byte payload vs 32 bytes / 25-byte payload | budget check runs | boundary accepted; over-limit rejected before submission |
| SCN-006, SCN-007, SCN-008 | 26-byte, 27-byte, 28-byte scan response payloads | scan response budget check runs | Flags AD omitted; 30-byte entry fits; 31 bytes accepted; 32-byte entry rejected before submission |
| SCN-009, SCN-010 | extended advertising confirmed, optionally with scan response | carrier selector chooses | extended advertising through `SecondaryChannel`, no scan response dependency |
| SCN-011, SCN-012, SCN-013 | extended unavailable; scan response confirmed, unsupported, or rejected | registration runs | base advertisement valid; full payload in `ScanResponseManufacturerData` when confirmed; base fallback with warning otherwise |
| SCN-015, SCN-016, SCN-017, SCN-018, SCN-019 | BlueZ registration outcomes | failure processed | `AlreadyExists`/`InProgress` retry with backoff; payload-size, capability, unknown advance untried carriers without loop; exhaustion reports failure |
| SCN-020, SCN-021, SCN-022 | type-1 and type-3 payloads via any carrier | parser runs | parsed results match pre-change behavior |
| SCN-023, SCN-024 | reader inspects protocol notes and README | documentation reviewed | strategy, limits, and base-payload fallback warning recorded; README explains fallback |
| SCN-025, SCN-026, SCN-027, SCN-028, SCN-029 | BlueZ 5.83 capability profiles, neither capability, query failure | registration runs | valid base advertisement within legacy limits; conservative profile on query failure |
| SCN-030, SCN-031, SCN-032 | fallback or rejection emitted | records inspected | warning/error names carrier, budget, reason; no credentials, secrets, or payload bytes |
| SCN-033 | `MaxScnRspLen >= 30` but predicate unconfirmed or property rejected | carrier selected | no experimental attempt when unconfirmed; capability rejection when rejected; base fallback with warning, no backoff loop |
| SCN-034, SCN-035 | D-Bus registration errors | class classified | error-name mapping per table; unknown maps to `unknown`, advances at most once |

---

## Implementation Steps

### Step 1: Advertisement budget validator and capability model

- **Files:** `daemon/src/ble/advertisement.rs` (create), `daemon/src/ble/mod.rs` (modify, declare submodule)
- **Satisfies:** [SPEC-ble-advertisement -> FR-042 -> UR-013 -> SCN-001, SCN-002, SCN-003, SCN-004, SCN-005, SCN-006, SCN-007, SCN-008], [TC-002], [TC-003], [BT-001], [BT-002], [BT-003]
- **Code references:** `languages/rust.md`, `error-handling-standards.md`
- **Notes:** Add pure Rust types and functions for the byte budgets and capability profile: legacy advertising data at most 31 bytes total including the 3-byte Flags AD and 4-byte manufacturer AD overhead, single legacy manufacturer payload at most 24 bytes when Flags AD is present, and scan response data omits Flags AD with its full manufacturer AD entry at most 31 bytes (26-byte payload plus 4-byte header equals 30 bytes). Exact boundaries 31-byte total, 24-byte legacy payload, and 31-byte scan response entry are accepted; 32-byte total, 25-byte payload, and 32-byte scan response entry are rejected before any submission. Define the capability profile fields (`MaxAdvLen`, `MaxScnRspLen`, `SupportedSecondaryChannels`, experimental `ScanResponseManufacturerData` and `SecondaryChannel` predicate results, extended/scan-response availability) and a conservative default profile. Keep the existing 22-byte base and 26-byte full payload builders (`build_mcf_advertisement_with_account` at `daemon/src/ble/mod.rs:1480`) unchanged in bytes; add a base-only builder/view for the fallback if the current builder always appends the type-3 record when `buds` is present.

### Step 2: Capability probe over `org.bluez.LEAdvertisingManager1` and backend seam

- **Files:** `daemon/src/ble/advertisement.rs` (modify), `daemon/src/ble/mod.rs` (modify)
- **Satisfies:** [FR-042 -> UR-013 -> SCN-001], [NFR-011 -> UR-013, BR-009 -> SCN-025, SCN-026, SCN-027, SCN-028, SCN-029], [TC-001], [TC-008], [BT-009]
- **Code references:** `languages/rust.md`, `error-handling-standards.md`, `logging-standards.md`
- **Notes:** Define one async trait in `advertisement.rs` (`AdvertisementBackend`) that owns the BlueZ boundary: query capabilities for the adapter object `/org/bluez/hciN` (returning `SupportedCapabilities` `MaxAdvLen`/`MaxScnRspLen`, `SupportedSecondaryChannels`, and the BlueZ version/interface data the support-confirmation predicate reads), register a candidate advertisement (base legacy, extended with `SecondaryChannel`, or base plus `ScanResponseManufacturerData`), and unregister it. Implement it in production with a `zbus` 5 backend against `org.bluez.LEAdvertisingManager1` and `bluer` 0.17; `advertiser_task` and the carrier selector take a generic `B: AdvertisementBackend` (or trait object) so tests inject a scripted test double instead of live BlueZ. Evaluate the explicit support-confirmation predicate from the installed BlueZ interface/version check reported through the backend (not from `RegisterAdvertisement` acceptance) and record its result in the capability profile. Extended advertising is available only when `MaxAdvLen` exceeds the 31-byte legacy limit, `SupportedSecondaryChannels` is non-empty, and the `SecondaryChannel` predicate is true; scan response is available only when `MaxScnRspLen >= 30` and the `ScanResponseManufacturerData` predicate is true. On query failure use the conservative profile (both carriers unavailable), log a capability warning, and continue to base fallback. The query runs inside `advertiser_task` before its first registration attempt; do not add a separate main.rs power hook because the lifecycle already aborts the advertiser in `stop()` (`daemon/src/main.rs:2567-2571`) and respawns it through `start()` on `Resume`/`PoweredOn`/adapter re-acquisition (`daemon/src/main.rs:703-710`, `:2493-2510`), so each restart re-queries capabilities.

### Step 3: Custom `org.bluez.LEAdvertisement1` object and carrier selector

- **Files:** `daemon/src/ble/advertisement.rs` (modify), `daemon/src/ble/mod.rs` (modify)
- **Satisfies:** [FR-043 -> UR-013 -> SCN-009, SCN-010, SCN-011, SCN-012, SCN-013, SCN-014, SCN-033], [TC-004], [BT-004], [BT-005]
- **Code references:** `languages/rust.md`, `error-handling-standards.md`, `patterns/rust/background-job.md`
- **Notes:** Implement carrier selection in FR-043 order through `AdvertisementBackend`: extended advertising carrying the full 26-byte MCF payload through a `zbus` 5 custom `org.bluez.LEAdvertisement1` object with experimental `SecondaryChannel` chosen from `SupportedSecondaryChannels` when support-confirmed; otherwise a valid legacy base advertisement within limits (22-byte base payload, 29 bytes total) with the full 26-byte payload in `ScanResponseManufacturerData` on the custom object when scan response is supported and support-confirmed; otherwise the 22-byte base payload registered within legacy limits with a fallback warning. The production backend registers the custom object through `org.bluez.LEAdvertisingManager1.RegisterAdvertisement` and keeps `bluer` `Advertisement` for plain legacy base registration; unregister goes through the same backend trait. Select a custom property only when the predicate from Step 2 is true; unconfirmed support treats the carrier as unavailable without attempting the property (SCN-033 default path). Validate every candidate through the Step 1 budget guard before submission and reject locally on oversize. Keep `daemon/src/ble/mod.rs:1596-1597` accurate or updated only if behavior changes; do not touch the manufacturer-data parser (type-1/type-3 unchanged, FR-045).

### Step 4: Registration error classification, retry scope, and redacted observability

- **Files:** `daemon/src/ble/mod.rs` (modify), `daemon/src/ble/advertisement.rs` (modify), `daemon/src/main.rs` (modify, advertiser exit propagation)
- **Satisfies:** [FR-044 -> UR-013 -> SCN-015, SCN-016, SCN-017, SCN-018, SCN-019, SCN-034, SCN-035], [FR-043 -> UR-013 -> SCN-012, SCN-013, SCN-030, SCN-031, SCN-032], [TC-005], [TC-009], [BT-006], [BT-010]
- **Code references:** `languages/rust.md`, `error-handling-standards.md`, `logging-standards.md`
- **Notes:** Replace the retry-everything loop in `register_with_backoff` (`daemon/src/ble/mod.rs:1317-1343`) with classification-aware registration over the `AdvertisementBackend` trait: backoff retries only for `org.bluez.Error.AlreadyExists` and `org.bluez.Error.InProgress`; `org.bluez.Error.InvalidArguments` on a legacy candidate without experimental properties maps to payload-size rejection; `org.bluez.Error.NotSupported`, `org.bluez.Error.NotPermitted`, and `org.bluez.Error.InvalidArguments`/`org.freedesktop.DBus.Error.InvalidArgs` with experimental `ScanResponseManufacturerData` or `SecondaryChannel` map to capability rejection; `org.bluez.Error.NotReady` reports adapter-not-ready failure without advancing carriers or backoff; any other error including `org.bluez.Error.Failed` maps to `unknown`. Classification uses only the D-Bus error name and property/registration context, never message text. Payload-size, capability, and unknown rejections advance to the next untried carrier without a backoff loop; unknown advances at most once; exhaustion reports failure naming the final carrier and class. Wire `advertiser_task` (`daemon/src/ble/mod.rs:1232`) to the capability-aware path and emit fallback warnings and registration errors naming carrier, byte budget, and reason only, excluding credentials, tokens, certificates, and raw payload bytes. Propagate adapter-not-ready out of `advertiser_task` as a typed `AdvertiserExit` error instead of looping, and make the no-respawn decision a pure state machine in `daemon/src/ble/advertisement.rs` (e.g. `AdvertiserSupervisor` with `on_advertiser_exit(AdvertiserExit)` and `on_power_event(Resume | PoweredOn | Reacquired)` returning `Restart`, `WaitForPowerOn`, or `None`). In `main.rs`, `spawn_advertiser` (`daemon/src/main.rs:2513-2525`) sends the `AdvertiserExit` over a new `mpsc` channel to the lifecycle loop; the loop feeds the supervisor. On `adapter_not_ready` exit the supervisor returns `WaitForPowerOn` (no immediate respawn); the next `Resume`/`PoweredOn` or adapter re-acquisition returns `Restart` and the lifecycle calls `start()` to respawn the advertiser. The pure supervisor lives in the included `ble` module so Step 5 can test its transitions hermetically.

### Step 5: Acceptance tests (owner: developer-tester)

- **Files:** `daemon/tests/ble_advertisement_test.rs` (create), `daemon/tests/parser_test.rs` (run unchanged; modify only if a carrier-independent wrapper assertion is added)
- **Satisfies:** test coverage for [FR-042 -> SCN-001 to SCN-008], [FR-043 -> SCN-009 to SCN-014, SCN-033], [FR-044 -> SCN-015 to SCN-019, SCN-034, SCN-035], [FR-045 -> SCN-020 to SCN-022], [NFR-011 -> SCN-025 to SCN-029], [FR-043/FR-044 -> SCN-030 to SCN-032]; [TC-001], [TC-002], [TC-003], [TC-004], [TC-005], [TC-006], [TC-008], [TC-009], [BT-001], [BT-002], [BT-003], [BT-004], [BT-005], [BT-006], [BT-007], [BT-009], [BT-010]
- **Code references:** `languages/rust.md`, `logging-standards.md`
- **Notes:** Test paths only; the developer never writes test files. Use the existing crate-include pattern in `daemon/tests/open_issues_acceptance_test.rs:36-61` and drive the advertiser through the Step 2 `AdvertisementBackend` trait with a scripted test double (mock capability responses, BlueZ version/interface predicate input, and per-registration accept or D-Bus error outcomes); do not require live BlueZ. Cover: capability query ordering and `/org/bluez/hciN` path; legacy budgets at 22/26/24/25/31/32 bytes; scan response Flags AD omission and 30/31/32-byte entries; carrier order across extended/scan-response/base profiles; support-confirmation predicate unconfirmed and property rejected paths; BlueZ error-name mapping for every class in the spec table; unknown advance-once behavior; adapter-not-ready without advance or backoff; the pure `AdvertiserSupervisor` transitions (`WaitForPowerOn` on adapter-not-ready exit, `Restart` only on the next `Resume`/`PoweredOn`/adapter re-acquisition); exhaustion failure; capability probe failure conservative profile; redacted warnings with no credentials or payload bytes; existing type-1/type-3 parser results unchanged and carrier-independent. No test claims live hardware verification.

### Step 6: Documentation of strategy, budgets, and fallback warning

- **Files:** `README.md` (modify), `docs/VERIFICATION.md` (modify)
- **Satisfies:** [FR-046 -> UR-013 -> SCN-023, SCN-024], [TC-007], [BT-008]
- **Code references:** none (documentation only)
- **Notes:** Separate task from daemon code and tests. Confirm `docs/PROTOCOL_SPEC.md` section 2.12 already states outgoing composition, the 31-byte legacy total, 24-byte legacy manufacturer payload with Flags present, scan response Flags AD omission and 30-byte entry within 31 bytes, carrier order, and fallback warning; edit only if a required item is missing. Update `README.md` troubleshooting or advertisement notes to explain the base-payload fallback warning: the 22-byte base payload is registered because the full 26-byte payload could not be carried; update the `Ctx={lost}` row at `README.md:315` that assumes a 26-byte advertised payload so it matches the capability-aware strategy. Record in `docs/VERIFICATION.md` that protocol/README documentation review is complete and that BlueZ 5.83 experimental property availability and any hardware advertisement behavior remain `[NEEDS VALIDATION]` / unverified until a physical run, without marking hardware checks passed.

---

## Verification Commands

Run from `daemon/` after each code step, and before handing off:

- `cargo fmt --check`
- `cargo clippy --all-targets -- -D warnings`
- `cargo test`
- `cargo build --release`

---

## Out-of-scope and exclusions

- GitHub issue comments and closures are handled by step 1b; not part of this plan.
- Baseline requirement and specification wording changes (planned FR-015 amendment and affected transport-spec wording) are deferred to a later documentation/spec step.
- Protocol documentation section 2.12 was written in an earlier step; only verify it here.
- No live hardware verification is claimed; BlueZ 5.83 experimental property availability remains `[NEEDS VALIDATION]`.
- No changes to type-1 or type-3 manufacturer-data parsing behavior.
