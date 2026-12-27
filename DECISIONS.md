# Decisions

Append-only decision log for /do plans. Architecture decisions for the codebase itself also get a numbered record under `docs/decisions/`.

## 2026-11-18: Doctor command contract

Decision: `seuil doctor` reports the PSM observed in the advertisement Ctx record and keeps 128 as the default constant; it fails only when the CoC connect fails. Exit 0 all pass, 1 any blocking failure, 2 internal error; one line per check. Blocking: BlueZ reachable on D-Bus, adapter powered, PipeWire socket present, credentials present, CoC PSM observed. Advisory: bluetoothd experimental interfaces, user unit enabled, SteamOS/Deck detected.
Plan: .agent/main-plan/plan-seuil-steamos-hardening-20261118-2109.md

## 2026-11-18: Protocol model for hardening

Decision: Phone-directed auto switch commands travel over the BLE CoC; Buds opcodes (SET_SEAMLESS_CONNECTION and acknowledgements) travel over SPP. The hardened parser accepts both the offset-2 and offset-3 format-byte readings and rejects only when both fail. The daemon's implemented NS anchoring formula is authoritative for audio state. docs/PROTOCOL_SPEC.md section 1 wording and the section 8 diagram are corrected to match.
Plan: .agent/main-plan/plan-seuil-steamos-hardening-20261118-2109.md

## 2026-11-18: Handoff timing defaults

Decision: A 10 second minimum dwell between handoff requests and an L2CAP CoC connect backoff of 1 second doubling to a 60 second cap, both keys in config.toml with those defaults, plus one boundary test each.
Plan: .agent/main-plan/plan-seuil-steamos-hardening-20261118-2109.md

## 2026-11-18: Active audio rule

Decision: A stream counts as active when PipeWire reports it RUNNING and its peak stays above -60 dBFS over a 200 ms window. Capture-side and communication-class streams are excluded. Thresholds are configurable. An active HFP call blocks media-reason handoffs while call-reason switching stays allowed during HFP.
Plan: .agent/main-plan/plan-seuil-steamos-hardening-20261118-2109.md

## 2026-11-18: SteamOS install layout and packaging

Decision: Existing paths are kept: binary in ~/.local/bin, config and credentials in ~/.config/seuil/, user unit in ~/.config/systemd/user/. install.sh gains a --from-release prebuilt path that skips toolchain checks. The portable release target is x86_64-unknown-linux-gnu built inside a Debian 11 container on the glibc 2.31 baseline, keeping rustls so no OpenSSL links, verified with ldd. Interactive setup stays a Desktop Mode activity; doctor reports missing credentials in Gaming Mode.
Plan: .agent/main-plan/plan-seuil-steamos-hardening-20261118-2109.md

## 2026-11-18: BlueZ drop-in policy

Decision: Setup prints the bluetooth.service.d override.conf content and the exact sudo install command. /etc is written only behind an explicit setup flag. Doctor only reports whether bluetoothd runs with experimental interfaces.
Plan: .agent/main-plan/plan-seuil-steamos-hardening-20261118-2109.md

## 2026-11-18: Sprint definition of done

Decision: cargo check, cargo clippy --all-targets -- -D warnings, cargo test, and cargo build --release must pass with zero warnings. The live phone acceptance gate from docs/decisions/001 stays a separate pre-merge criterion, reported pending when no hardware is attached.
Plan: .agent/main-plan/plan-seuil-steamos-hardening-20261118-2109.md

## 2026-11-18: Credential hardening joins the transport milestone

Decision: Task-plan step 14 (credential and config integrity) is implemented inside build step 8, adding daemon/src/auth/** to that step's writes; one developer pass owns main.rs, the session lifecycle, and the credential lifecycle together.
Plan: .agent/main-plan/plan-seuil-steamos-hardening-20261118-2109.md

## 2026-11-18: Hybrid review gates under the dispatch ceiling

Decision: Planning-gate reviewer passes and build milestones dispatch when the per-message dispatch ceiling allows (reset by the user's messages); code review gates run inline in the orchestrator with file:line findings recorded per gate, keeping the producing agent separate from the reviewer.
Plan: .agent/main-plan/plan-seuil-steamos-hardening-20261118-2109.md

## 2026-12-18: Peer NS and AP are network metadata

Decision: In peer device context, NS carries a network-status bitset whose bit 2 indicates Wi-Fi association, and the optional AP byte derives from the Wi-Fi BSSID for Continuity access-point comparison. Earbud-format NS audio-state parsing stays unchanged. This narrows the earlier NS audio-state decision for peer context only.
Plan: .agent/main-plan/plan-open-issues-20261218-1452.md

## 2026-12-18: Packaged executable path support in setup

Decision: Keep ~/.local/bin as the documented portable default and add packaged-path support so setup writes the running executable path into ExecStart, including /usr/bin/seuil. The ExecStart argument is systemd-quoted as one name with embedded quote and backslash escaping and percent doubled as %%.
Plan: .agent/main-plan/plan-open-issues-20261218-1452.md

## 2026-12-18: Media stop hold and pactl state parsing

Decision: Add configurable stop_hold_ms defaulting to 800 ms and apply it only to stop transitions so bursty Bluetooth samples do not flap activity. Absent pactl State defaults to running, explicit State is honored, Corked: yes is paused, and explicit non-RUNNING states are inactive. Run pactl with LC_ALL=C. Doctor reports coc-psm pass with an active-channel note when the daemon channel is active and fails only when no channel exists and connect fails.
Plan: .agent/main-plan/plan-open-issues-20261218-1452.md

## 2026-12-18: Single handoff coordinator authority

Decision: One coordinator owns transfer decisions; watchers deliver observations, the advertiser renders the latest desired state, transport tasks report results, and only the current pending exchange can trigger an A2DP pull. Skip acquisition while Linux holds the Buds audio profile, allow acquisition on a residual generic BlueZ connection, preserve dwell/call handling and pause/profile teardown before a successful release reply, and cover delayed replies, rejection, reconnect, and overlapping requests. A new spec and decision record define the contract.
Plan: .agent/main-plan/plan-open-issues-20261218-1452.md

## 2026-12-18: CoC readiness and route ownership instrumentation

Decision: Verify socket connectivity and negotiated security before starting the Samsung handshake, force LC_ALL=C for pactl, unify the media stop hold, and add instrumentation for profile ownership and route readiness. Hardware-only transfer, call-priority, and latency checks remain unverified checklist items until run on hardware.
Plan: .agent/main-plan/plan-open-issues-20261218-1452.md

## 2026-12-18: Setup browser launch and README troubleshooting notes

Decision: Setup spawns xdg-open detached and does not wait for its exit. README Troubleshooting documents Galaxy Buds4 Pro separate LE and Classic addresses and turning off PC audio on the phone.
Plan: .agent/main-plan/plan-open-issues-20261218-1452.md

## 2026-12-18: BlueZ minimum version

Decision: BlueZ 5.83 is the minimum supported version; correct the stale dependency table in the SteamOS deck spec.
Plan: .agent/main-plan/plan-open-issues-20261218-1452.md

## 2026-12-21: Capability-aware BLE advertisement budget and fallback

Decision: Query BlueZ advertising capabilities before registration and never submit a legacy payload above the adapter's limit. Prefer extended advertising for the full 26-byte MCF payload, then BlueZ scan response manufacturer data, and fall back to the 22-byte base payload with a warning when scan response is unsupported or rejected. Keep type-1/type-3 parsing unchanged and retain backoff retries only for transient registration collisions.
Plan: .agent/main-plan/plan-seuil-ble-advertisement-20261221-1909.md

## 2026-12-22: Optional capability property and runtime experimental support evidence

Decision: Require `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`) in the BlueZ capability query, treat a missing or `UnknownProperty` `SupportedSecondaryChannels` as an empty list with a redacted log while keeping the query successful, and evaluate scan response independently. Confirm experimental `ScanResponseManufacturerData` and `SecondaryChannel` support from runtime BlueZ evidence (bluetoothd version plus D-Bus introspection or property presence) rather than installed XML files, require BlueZ experimental mode enabled for experimental carriers, unify fallback triggers on unsupported, unconfirmed, capability query failure, or registration rejected, and keep the 22-byte base fallback valid.
Plan: .agent/main-plan/plan-issue-23-capability-fallback-20261222-1250.md

## 2026-12-22: Experimental carrier confirmation via BlueZ version and runtime state

Decision: BlueZ exposes no server-side D-Bus property that confirms client-side `ScanResponseManufacturerData` or `SecondaryChannel` support. Confirm experimental carriers when the running bluetoothd version is at or above 5.83, BlueZ experimental mode is enabled, and BlueZ-reported adapter capabilities show the carrier: `SupportedCapabilities.MaxScnRspLen >= 30` for scan response and non-empty `SupportedSecondaryChannels` for extended advertising. Missing installed XML interface files remain inconclusive, and any absent input or experimental mode off selects the base fallback.
Plan: .agent/main-plan/plan-issue-23-capability-fallback-20261222-1250.md

## 2026-12-22: Carrier-scoped missing-input and fit-check clarification

Decision: Clarifies the earlier experimental carrier confirmation entry. Carrier-scoped missing-input handling applies only after a successful capability query and only to carrier-specific optional evidence such as `SupportedSecondaryChannels`; a missing or invalid required `SupportedCapabilities` field (`MaxAdvLen`, `MaxScnRspLen`) fails the capability query for both carriers. The base fallback applies only when no confirmed carrier can carry the full 26-byte payload, so an extended carrier that is confirmed but cannot fit the 33-byte packet within `MaxAdvLen` does not block base fallback.
Plan: .agent/main-plan/plan-issue-23-capability-fallback-20261222-1250.md

## 2026-12-23: Accessible bluetoothd version probe fallback

Decision: Resolve the running bluetoothd executable from `/proc/<pid>/exe` readlink target, then `/proc/<pid>/cmdline` argv[0], then known bluetoothd paths (`/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, `/usr/sbin/bluetoothd`) and PATH. Run `--version` on the first accessible executable; if every candidate fails, log a redacted reason and treat the bluetoothd version as unknown so experimental carriers stay unconfirmed and the base fallback remains selected.
Plan: .agent/main-plan/plan-issue-23-capability-detection-20261223-2335.md

## 2026-12-23: Optional property presence verified with GetAll

Decision: Query `GetAll` on `org.bluez.LEAdvertisingManager1` to determine whether `SupportedSecondaryChannels` is present. Treat `UnknownProperty` or `InvalidArgs` on that property read as an absent optional property only when `GetAll` lacks that key, with the redacted optional-property notice and an empty list. Fail the capability query when the key is present, when another property errors, when the error name is unrelated, or when `GetAll` fails; never parse D-Bus message text.
Plan: .agent/main-plan/plan-issue-23-capability-detection-20261223-2335.md

## 2026-12-24: Version probe skips failing candidates and PID failure leaves experimental mode unconfirmed

Decision: Clarifies the 2026-12-23 version-probe entry. A candidate whose `--version` run cannot spawn, fails, times out, or yields no parseable numeric major.minor version is skipped, and probing continues in resolution order to the next candidate; the first candidate with a parseable version wins, and the version is unknown only when every candidate fails. Plan: .agent/main-plan/plan-issue-23-capability-detection-20261223-2335.md

## 2026-12-27: Desktop Mode GUI and one-click launcher for Steam Deck setup

Decision: Make Steam Deck install and setup easier with a Desktop Mode GUI or one-click launcher that completes install and setup with no terminal typing, installing and running everything under `$HOME` with no rootfs change or package manager. Research Steam Deck setup options first and save the report at `docs/research/steamdeck-setup-research.md`; interactive setup and Samsung sign-in stay in Desktop Mode; Decky Loader is optional, evaluated in research only, and out of build scope. The GUI-to-CLI contract is chosen by research and recorded in the spec for approval before any build step.
Plan: .agent/main-plan/plan-steamdeck-gui-setup-20261227-1302.md

## 2026-12-27: BlueZ drop-in handling in the Steam Deck GUI

Decision: The Desktop Mode GUI reuses the existing flag-gated opt-in BlueZ experimental drop-in policy, shows the exact command and guidance, and writes `/etc` only with explicit user consent; it adds no new elevation mechanism.
Plan: .agent/main-plan/plan-steamdeck-gui-setup-20261227-1302.md
