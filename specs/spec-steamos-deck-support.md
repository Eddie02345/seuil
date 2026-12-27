# spec-steamos-deck-support

## Metadata

| Field | Value |
|---|---|
| **Feature** | SteamOS / Steam Deck install and service support |
| **Parent feature** | None |
| **Sub-features** | None |
| **Requirement refs** | BR-002, BR-003, BR-010, UR-001, UR-002, UR-009, UR-014, UR-015, FR-001, FR-002, FR-003, FR-004, FR-005, FR-006, FR-007, FR-030, FR-047, FR-048, FR-049, FR-050, FR-051, FR-052, FR-053, FR-054, FR-055, NFR-006, NFR-009, NFR-012, NFR-013 |
| **Feature type** | General (Infrastructure and Tooling) |
| **Status** | Review |

Status values: Draft, Review, Approved, Implemented.

## Description

Everything seuil needs to install and run on a stock Steam Deck without touching the immutable rootfs: a prebuilt install path, a user unit that survives Gaming Mode round trips, optional-dependency degradation instead of startup aborts, the printed BlueZ experimental drop-in with a flag-gated write, the portable release artifact, and the documentation that ties it together. Spec revision 1.2 (2026-12-27) adds the Desktop Mode GUI and one-click launcher delta: `seuil gui`, the release bootstrap `seuil-setup-bootstrap.desktop`, the repeat launcher `~/.local/share/applications/seuil-setup.desktop`, and the non-interactive JSON contract for `seuil setup` and `seuil doctor`.

## Triggered by

| Trigger type | Source | Condition |
|---|---|---|
| Manual process | User runs `install.sh --from-release` | Installing on a Deck or any machine without a toolchain |
| Deployment | User manager starts `seuil.service` | Login on SteamOS in either session mode |
| Deployment | Release workflow publishes a tag | Producing the portable artifact |
| Configuration change | User runs `seuil setup` | Installing the unit and printing the optional drop-in |
| User action | User executes `seuil-setup-bootstrap.desktop` in Desktop Mode | First no-terminal install from a pinned release |
| User action | User opens `~/.local/share/applications/seuil-setup.desktop` or runs `seuil gui` | Repeat Desktop Mode setup, doctor, or BlueZ guidance |
| User action | User grants or declines BlueZ drop-in consent in the GUI | Optional `/etc` drop-in only through the existing flag-gated path |

## Required data

| Data | Source | Type | Notes |
|---|---|---|---|
| Release artifact URL | GitHub releases for the current version | tar.gz download | x86_64-unknown-linux-gnu build from the baseline container |
| Install target | `$HOME/.local/bin` | Directory | Created when missing; never outside `$HOME` |
| Unit text | setup source | systemd unit | No `PartOf=graphical-session.target`; user-scope ordering only |
| Optional tools | PATH probes | sdptool, pactl, playerctl | Absence degrades, never aborts |
| BlueZ drop-in content | setup source | override.conf text | Printed with the exact sudo install command and the `/etc` allowlist caveat |
| Paired device list | BlueZ paired devices through `seuil setup --devices --json` | JSON object | `adapter` plus `devices` array of `address`, `name`, `role`; empty list exits 0 |
| Enrollment event stream | `seuil setup --enroll [--reauth] --json` | NDJSON on stdout | `browser_started`, `waiting_callback`, `enrolled`, terminal `failed` event with code and redacted message |
| Apply JSON result | `seuil setup --apply ... --json` | JSON object on stdout | Config path, unit path, service status, drop-in copy path, guidance text, exact privileged command |
| Doctor JSON lines | `seuil doctor --json` | JSON array on stdout | `blocking`, `name`, `status` (`pass`, `info`, `warn`, `fail`), `detail`; exit 0, 1, or 2 |
| Cache and scratch directory | Resolved `XDG_CACHE_HOME` inside `$HOME`, else `$HOME/.cache` | Directory | Owner-only scratch under `$HOME`; `TMPDIR` set under `$HOME` for bootstrap and GUI children |

## Behavior

### Requirement: Prebuilt install path

The installer SHALL provide `--from-release`, which downloads the release artifact into `~/.local/bin` and runs no compiler or package manager.

#### Scenario: Fresh Deck

- **GIVEN** stock SteamOS with network access and no Rust toolchain
- **WHEN** the user runs the prebuilt path
- **THEN** the binary lands executable at `~/.local/bin/seuil` and nothing outside `$HOME` changed

#### Scenario: Download or verification failure

- **GIVEN** the artifact is unreachable or fails verification
- **WHEN** the install runs
- **THEN** the installer exits non-zero with a clear message and leaves no partial executable

### Requirement: Unit survives session-mode changes

The user unit SHALL keep the daemon started across a Gaming Mode to Desktop Mode switch, start on a pure Gaming Mode boot, and wait for Bluetooth readiness with backoff instead of exiting when BlueZ is not yet up.

#### Scenario: Mode round trip

- **GIVEN** the unit active in Gaming Mode
- **WHEN** the session switches to Desktop Mode and back
- **THEN** the unit stays active and the daemon is functional after the switch

#### Scenario: Bluetooth not ready at login

- **GIVEN** the unit starts before bluetoothd is ready
- **WHEN** the adapter is not yet powered
- **THEN** the daemon waits with backoff and proceeds once BlueZ is reachable

### Requirement: Optional dependencies degrade, never abort

A missing optional tool SHALL produce a persistent warning and disable only the matching feature, with a failing invocation of a present tool distinguished from a missing service record.

#### Scenario: sdptool missing on SteamOS

- **GIVEN** SteamOS bluez-utils without sdptool
- **WHEN** the daemon starts
- **THEN** startup completes with a warning naming sdptool, and doctor reports the degraded SDP path

#### Scenario: sdptool exits non-zero

- **GIVEN** sdptool present but the local SDP query fails for a missing compatibility flag
- **WHEN** the SDP step runs
- **THEN** the warning names the compatibility requirement, not a missing service record

#### Scenario: pactl or playerctl missing

- **GIVEN** either probe tool absent
- **WHEN** the daemon runs and doctor is invoked
- **THEN** both name the degraded audio detection source

### Requirement: BlueZ drop-in printed, written only behind a flag

Setup SHALL print the optional `bluetooth.service.d` override content and the exact privileged install command, write `/etc` only behind an explicit flag, and include the SteamOS `/etc` allowlist caveat.

#### Scenario: Default setup run

- **GIVEN** setup without the flag
- **WHEN** the BlueZ step executes
- **THEN** the override content and sudo command print, nothing is written under `/etc`, and the allowlist caveat appears

#### Scenario: Flag run

- **GIVEN** the explicit flag passed
- **WHEN** setup runs
- **THEN** the printed privileged command executes and doctor then reports the experimental flag state

#### Scenario: Privileged write fails

- **GIVEN** the explicit flag passed and the privileged command fails, for example sudo denied
- **WHEN** setup handles the failure
- **THEN** the error names the failed command and nothing was written under `/etc`
- **AND** doctor reports the drop-in as absent

### Requirement: Portable release artifact

The release pipeline SHALL produce an x86_64 gnu artifact verified against the glibc 2.31 baseline with no OpenSSL linkage.

#### Scenario: Verification passes

- **GIVEN** the artifact built in the baseline container
- **WHEN** the linkage check runs
- **THEN** only basic system libraries compatible with 2.31 are listed and the job succeeds

#### Scenario: Verification fails

- **GIVEN** a dependency pulls a newer library
- **WHEN** the linkage check runs
- **THEN** the release job fails instead of shipping

### Requirement: Documentation and decision record

The README and a numbered decision record under `docs/decisions/` SHALL document the Steam Deck path and the SteamOS install architecture.

#### Scenario: Reader follows the README

- **GIVEN** a fresh Deck and the README
- **WHEN** the reader follows the Steam Deck section
- **THEN** they reach a doctor-verified service without leaving `$HOME` and know setup belongs in Desktop Mode

#### Scenario: Decision record content

- **GIVEN** the sprint complete
- **WHEN** a reader opens the numbered decision record under `docs/decisions/`
- **THEN** it states the settled install layout, the drop-in policy with the flag-gated write, and the portable build-target choice, each with its rationale

#### Scenario: Documentation missing

- **GIVEN** the sprint's changes landed
- **WHEN** the README's Steam Deck section or the numbered decision record under `docs/decisions/` is absent
- **THEN** the requirement fails acceptance with the missing artifact named

## Algorithmic steps

1. Build the portable artifact in the baseline container and verify linkage.
2. Install via the prebuilt path or the existing source path.
3. Run setup once in Desktop Mode: config, unit, `systemctl --user daemon-reload`, `enable`, and `restart` (restart starts the unit when it is inactive), and the printed drop-in.
4. Verify with `seuil doctor`; fix blocking items; note advisory ones.

## Output / Outcome

| Output | Type | Description |
|---|---|---|
| Installed binary | File under `$HOME` | Executable at `~/.local/bin/seuil` |
| User unit | `~/.config/systemd/user/seuil.service` | Survives mode switches |
| Printed drop-in instructions | Text | Exact sudo command plus allowlist caveat |
| README section and decision record | Documentation | The Deck path and its rationale |
| Release bootstrap entry | File downloaded under `$HOME` | `seuil-setup-bootstrap.desktop` with `Terminal=false` and a fixed desktop-entry double-quoted `sh -c` `Exec=` script; creates scratch and sets `TMPDIR` under `$HOME`, downloads tag-pinned `install.sh`, runs `install.sh --from-release`, starts `~/.local/bin/seuil gui`, and on failure uses `kdialog --error`, then `zenity --error`, then the documented cache error log |
| Repeat launcher | File under `$HOME` | `~/.local/share/applications/seuil-setup.desktop`, written atomically by `seuil gui` with `Terminal=false` and an absolute desktop-entry-quoted `Exec=` path |
| JSON contract stdout | JSON or NDJSON | Devices object, enrollment events including terminal `failed`, apply result, and doctor check array |
| GUI-rendered dialog | User-visible text | One line per doctor check with pass/info/warn/fail markers and next actions, plus BlueZ guidance and redacted errors |

## Error handling

| Error condition | Handling strategy | Outcome |
|---|---|---|
| Artifact download fails | Abort with a clear message | No partial binary |
| Unit enable or start fails | Surface the systemctl output | User sees the failing command |
| Optional tool missing | Warn and degrade the feature | Daemon runs; doctor reports it |
| `seuil gui` or its GUI-driven child phases outside a graphical session | Refuse naming Desktop Mode; leave direct terminal `seuil setup` unchanged | Non-zero exit; no config, credential, or unit write |
| Missing `kdialog` and `zenity` | Error naming the missing dialog backend to stderr | Non-zero exit |
| Bootstrap download, checksum, or missing-tool failure | Show a failure dialog naming the failing stage through `kdialog --error`, then `zenity --error`, then the documented cache error log when neither exists; remove partial artifacts and scratch | Non-zero exit; no partial executable under `~/.local/bin` |
| Enrollment timeout, cancel, error, or closed input | GUI user cancel closes child stdin; child emits terminal `failed` NDJSON event with code (`timeout`, `cancel` for cancel or closed input, `error`) and redacted message; GUI reads the terminal event and waits for child exit before existing cleanup | Non-zero exit; GUI shows Retry or Cancel; handler and socket removed |
| Same device, absent paired address, malformed MAC, or missing credentials on apply | Reject with redacted error; re-prompt | No config write; previous files intact |
| BlueZ drop-in declined or privileged command fails | Write nothing under `/etc` when declined; name failed command on failure | Setup remains intact and doctor stays available |
| Doctor blocking failure or internal error | Exit 1 with fail lines and next actions; exit 2 with empty stdout and one redacted stderr line | GUI shows blocking failure or internal error, never pass |

## Events emitted

| Event | Producer | Consumer | Contract |
|---|---|---|---|
| Enrollment NDJSON events | `seuil setup --enroll [--reauth] --json` | `seuil gui` dialog flow | Newline-delimited JSON on stdout: `browser_started`, `waiting_callback`, `enrolled`; failures end with `{"event":"failed","code":"timeout|cancel|error","message":"<redacted>"}` and non-zero exit; no tokens, account keys, secrets, or callback URLs |
| Devices JSON object | `seuil setup --devices --json` | `seuil gui` device picker | One JSON object `{"adapter":string,"devices":[{"address","name","role"}]}` with `role` in `phone`, `buds`, `device`; empty list exits 0 |
| Apply JSON result | `seuil setup --apply ... --json` | `seuil gui` apply and BlueZ guidance screens | One JSON object with `config_path`, `unit_path`, `service_status`, `dropin_copy_path`, `guidance_text`, and `privileged_command` (one string containing the exact privileged commands in execution order separated by newlines, or an empty string when no bluetoothd executable resolved); non-zero exit with redacted error on failure |
| Doctor JSON lines | `seuil doctor --json` | `seuil gui` doctor screen and scripts | JSON array of `{"blocking":bool,"name":string,"status":"pass|info|warn|fail","detail":string}`; exit 0, 1, or 2; exit 2 leaves stdout empty and writes one redacted internal-error line to stderr |

Existing interactive `seuil setup` and plain `seuil doctor` outputs remain plain text and unchanged.

## Events consumed

| Event | Consumer | Producer | Contract |
|---|---|---|---|
| `seuil setup --enroll` NDJSON events | `seuil gui` | Setup enrollment child process | GUI reads event lines, shows browser explanation on `browser_started`, prompts for pasted callback URL on `waiting_callback`, writes the pasted line to child stdin, and treats `failed` or non-zero exit without a terminal event as requiring Retry or Cancel |
| `seuil setup --devices --json` output | `seuil gui` | Setup device listing child process | GUI shows role and address, preselects first phone and first Buds, and on empty list shows pairing guidance with Refresh |
| `seuil setup --apply ... --json` output | `seuil gui` | Setup apply child process | GUI shows returned paths, service status, guidance, and the `privileged_command` string; redacted errors offer Retry, Run doctor, or Cancel |
| `seuil doctor --json` output and exit code | `seuil gui` | Doctor child process | GUI renders one line per check with pass/info/warn/fail markers and the printed next action; interprets 0 pass, 1 blocking failure, and 2 internal error from the stderr line |
| Callback URL line on stdin or existing callback socket | `seuil setup --enroll` child | `seuil gui` paste prompt or existing `seuil auth-callback` handler | Existing callback normalization strips quotes and extracts the `ms-app://` URL; pasted URL is not logged or persisted |

## Dependencies

| Dependency | Type | Required | Notes |
|---|---|---|---|
| systemd user manager | Runtime | yes | Present on SteamOS for the deck user |
| BlueZ 5.83 or newer | Runtime | yes | LEAdvertisingManager1 stable; no `-E` needed for current paths; corrected minimum per NFR-009 (was a stale 5.48 entry) |
| PipeWire user service | Runtime | yes | Socket under `$XDG_RUNTIME_DIR` |
| sdptool (bluez-deprecated-tools) | Runtime | no | Degrades with a warning; see FR-004 |
| pactl, playerctl | Runtime | no | Audio detection degrades without them |
| Debian 11 container image | Build-time | yes | glibc 2.31 baseline for the portable artifact |
| rustls | Build-time | yes | No OpenSSL linkage in the artifact |
| `kdialog` or `zenity` | Runtime | yes (one of them) | Dialog backend for `seuil gui` in a graphical Desktop Mode session; `kdialog` preferred, `zenity` fallback; current-image presence pending live check |
| `xdg-utils` | Runtime | no | Existing browser open and desktop database integration; absence degrades with a warning where existing code allows |
| `desktop-file-utils` | Runtime | no | `update-desktop-database` refresh after launcher write; absence is non-fatal |
| `curl`, `tar`, `sha256sum`, `install`, `mktemp` | Runtime | yes for bootstrap | Used by `install.sh --from-release`; missing tool named with non-zero exit |
| `konsole` | Runtime | no | Alternative TTY host for the existing `sudo` prompt after explicit drop-in consent; no new elevation mechanism |
| Decky Loader | Runtime | no | Optional and never required; absence never blocks install, setup, or doctor; out of build scope |

## Traceability

| Requirement | Spec section | Verified by |
|---|---|---|
| FR-001 | Requirement: Doctor JSON contract and exit-2 stderr; Requirement: GUI doctor results | Doctor exit contract tests plus GUI rendering tests |
| FR-002 | Requirement: Prebuilt install path | Install path test plus path inventory |
| FR-003 | Requirement: Unit survives session-mode changes | Unit text review plus mode-switch behavior |
| FR-004 | Requirement: Optional dependencies degrade, never abort | Dependency-degradation tests |
| FR-005 | Requirement: BlueZ drop-in printed, written only behind a flag | Setup output review plus flag-gate test |
| FR-006 | Requirement: Portable release artifact | Release workflow linkage check |
| FR-007 | Requirement: Documentation and decision record; Requirement: No-terminal bootstrap documentation and pending live verification | README review plus decision record existence plus pending live checklist |
| UR-001 | All requirements | Acceptance walkthrough on SteamOS |
| BR-002 | All requirements | Path inventory: every writable path under `$HOME` |
| BR-003 | Requirement: Doctor JSON contract and exit-2 stderr; Requirement: GUI doctor results | Doctor exit contract tests plus GUI rendering tests |
| NFR-006 | Dependencies and Requirement: Portable release artifact | Path inventory plus CI linkage check |
| NFR-009 | Dependencies: BlueZ 5.83 minimum | Dependency table review |
| FR-030 | Requirement: ExecStart uses the running executable path, systemd-quoted | ExecStart quoting tests |
| FR-047 | Requirement: Desktop Mode GUI subcommand and session gate | GUI state-machine tests plus launcher tests |
| FR-048 | Requirement: Bootstrap one-click prebuilt install under $HOME | Bootstrap hermetic tests plus install.sh failure tests |
| FR-049 | Requirement: GUI setup flow | GUI flow tests plus JSON apply tests |
| FR-050 | Requirement: Setup JSON CLI contract; Requirement: Doctor JSON contract and exit-2 stderr | Black-box JSON contract tests |
| FR-051 | Requirement: GUI doctor results | GUI doctor rendering tests |
| FR-052 | Requirement: BlueZ drop-in guidance and explicit consent | Consent flow tests plus no-write assertions |
| FR-053 | Requirement: Decky Loader optional and never required | Optionality review plus flow tests without Decky |
| FR-054 | Requirement: Hermetic test strategy and unverified live checks | Test-suite review plus unverified checklist |
| FR-055 | Requirement: Release bootstrap assets and launcher ownership | Release asset validation plus desktop-file-validate |
| UR-002 | Requirement: Doctor JSON contract and exit-2 stderr; Requirement: GUI doctor results | Doctor exit contract tests plus GUI rendering tests |
| UR-009 | Requirement: ExecStart uses the running executable path, systemd-quoted; Requirement: GUI setup flow | ExecStart quoting tests plus apply unit-path test |
| UR-014 | Requirements FR-047 to FR-049, FR-053, FR-055 | Desktop Mode GUI and bootstrap acceptance |
| UR-015 | Requirements FR-050 to FR-054 | GUI doctor, JSON contract, and consent acceptance |
| BR-010 | Requirements FR-047 to FR-055 | SC-006 acceptance with deferred live gate |
| NFR-012 | Requirement: Containment, argv-only subprocesses, and no secrets in GUI output | Path inventory, injection tests, secret-output inspection, elevation review |
| NFR-013 | Requirement: Testable GUI backend seam and honest verification status | Scripted GUI tests plus unverified checklist review |

## Change log

### 2026-12-18: Open issues #11 and #18 deltas (ExecStart path safety and BlueZ minimum)

**ADDED**

#### Requirement: ExecStart uses the running executable path, systemd-quoted

Setup SHALL write the running executable path into the user unit ExecStart, supporting packaged `/usr/bin/seuil` and portable `~/.local/bin/seuil`, and SHALL render the path as one systemd-quoted argument with embedded quotes and backslashes escaped and each percent doubled; `~/.local/bin` remains the documented default install path.

##### Scenario: Portable executable path

- **GIVEN** setup runs from `~/.local/bin/seuil`
- **WHEN** setup writes the user unit
- **THEN** ExecStart uses the `~/.local/bin/seuil` path
- **AND** `~/.local/bin` remains the documented default install path

##### Scenario: Packaged executable path

- **GIVEN** setup runs from `/usr/bin/seuil` installed by a package
- **WHEN** setup writes the user unit
- **THEN** ExecStart uses `/usr/bin/seuil`

##### Scenario: Path with spaces quoted as one argument

- **GIVEN** the running executable path contains spaces
- **WHEN** setup writes ExecStart
- **THEN** the path is systemd-quoted as one argument and the unit starts that executable

##### Scenario: Quotes and backslashes escaped

- **GIVEN** the running executable path contains embedded double quotes or backslashes
- **WHEN** setup writes ExecStart
- **THEN** those characters are escaped per systemd unit quoting rules

##### Scenario: Percent doubled for specifier safety

- **GIVEN** the running executable path contains `%`
- **WHEN** setup writes ExecStart
- **THEN** each `%` is written as `%%` so systemd does not expand a specifier

**MODIFIED**

- Dependencies: the BlueZ runtime row now states BlueZ 5.83 or newer as the minimum supported version (NFR-009); the previous 5.48 entry was stale and is corrected.
- Traceability adds: FR-030 to the new ExecStart requirement (ExecStart quoting tests), NFR-009 to the Dependencies table (dependency table review), and UR-009 to the new ExecStart requirement (packaged-path acceptance walkthrough).

### 2026-12-27: Desktop Mode GUI and one-click launcher delta (FR-047 to FR-055, NFR-012, NFR-013)

**ADDED**

#### Architecture and components

| Component | Responsibility | Owns data | Technology |
|---|---|---|---|
| GUI flow controller (`seuil gui`) | Owns the Desktop Mode state machine, graphical-session gate, repeat-launcher self-install, dialog backend selection, and argv-only child process calls | Transient UI state and pasted callback handoff only; no durable credentials | Rust in the existing `seuil` binary |
| Dialog backend seam | Renders dialog requests through `kdialog` with `zenity` fallback, passes text as argument vectors or owner-only temporary files, and returns the user's action or text | Temporary dialog text files under the cache directory, removed on exit and error | `kdialog`, `zenity` subprocesses behind a testable seam |
| Setup JSON CLI | Serves `seuil setup --devices --json`, `--enroll [--reauth] --json`, and `--apply ... --json` using the existing enrollment, device listing, atomic config and unit writers, systemd commands, and BlueZ drop-in path | Paired device list, enrollment events, apply result JSON | Rust, `serde_json` |
| Doctor JSON CLI | Serves `seuil doctor --json` by serializing the existing check set while preserving exit codes 0, 1, and 2 and the redacted exit-2 stderr line | Doctor check lines | Rust, `serde_json` |
| Release bootstrap entry | `seuil-setup-bootstrap.desktop` with `Terminal=false` and one desktop-entry double-quoted `sh -c` `Exec=` script (reserved characters backslash-escaped and every `%` doubled): resolves cache, creates scratch and sets `TMPDIR` under the resolved cache, downloads tag-pinned `install.sh`, runs `install.sh --from-release`, starts `~/.local/bin/seuil gui`, and on failure shows a dialog through `kdialog --error`, then `zenity --error`, then the documented cache error log | Tag-pinned release URLs and scratch under `$HOME` | Published `.desktop` asset, `install.sh`, fixed static `sh -c` script as one desktop-entry double-quoted argument, argv-only dialog helper |
| Repeat-launch launcher | `~/.local/share/applications/seuil-setup.desktop`, written atomically by `seuil gui`, starts the GUI from the KDE launcher on later runs | Launcher entry under `$HOME` | `.desktop` file, desktop-entry-quoted `Exec=`, `update-desktop-database` when available |
| Existing setup core | Enrollment, paired device role listing, atomic config and unit writes, user-systemd reload/enable/restart, and BlueZ drop-in guidance and flag-gated write | Config, credentials, unit, drop-in content copy | Rust, BlueZ, systemd user manager, `sudo` only behind the existing flag |
| Existing doctor checks | Read-only blocking and advisory checks with the settled exit contract | Check result lines | Rust, BlueZ, D-Bus, PipeWire |

Component boundaries:

| Boundary | What crosses it | Protocol | Auth |
|---|---|---|---|
| GUI flow controller to setup or doctor JSON CLI | Argument vectors on spawn, JSON or NDJSON on stdout, redacted errors on stderr, exit code | Child process stdio, no shell | Local user session |
| GUI flow controller to dialog backend | Untrusted device names, guidance text, redacted errors, and returned action or pasted text | Argument vector plus owner-only temporary files under the cache; no shell interpolation | Local user session |
| Setup enrollment child to browser flow | Existing `ms-app://` handler and callback socket, or pasted callback line on stdin | Existing socket and stdin line; existing callback normalization | Existing enrollment flow |
| Release bootstrap to `install.sh` | Tag-pinned HTTPS URL, scratch under `$HOME`, `TMPDIR` under `$HOME`, SHA-256 checksum verification | Fixed static `sh -c` script rendered as one desktop-entry double-quoted argument with reserved characters backslash-escaped and every `%` doubled, no untrusted interpolation, then `install.sh --from-release` executed with no compiler or package manager | HTTPS plus release checksum (integrity only, no release signature) |
| Repeat launcher to GUI | Desktop-entry-quoted absolute executable path plus `gui` argument | Desktop entry `Exec=` with `Terminal=false`; reserved characters escaped and `%` doubled | Local user session |
| Consent flow to BlueZ drop-in write | Explicit consent only; existing `--install-bluez-dropin` flag and existing privileged command path | Existing `sudo` prompt in a terminal host; no new elevation mechanism | User-entered `sudo` password in the existing prompt |

#### File and path inventory under `$HOME`

| Path | Owner | Contents | Mode and notes |
|---|---|---|---|
| `$HOME/.local/bin/seuil` | `install.sh --from-release` | Prebuilt binary with `gui` and JSON modes | Executable 0755; no partial executable after failure |
| `$HOME/.local/share/applications/seuil-setup.desktop` | `seuil gui` self-install | Repeat-launch launcher | Written atomically; `Type=Application`, `Name=Seuil Setup`, `Exec=` holds the absolute running executable path as one desktop-entry-quoted argument with `"`, backtick, `$`, and `\` backslash-escaped and every `%` doubled as `%%`, followed by ` gui`; `Terminal=false`, `Icon=bluetooth`, `Categories=Utility;Settings;` |
| `$HOME/.local/share/applications/seuil-auth.desktop` | Existing sign-in registration | Temporary `ms-app://` handler | Removed after enrollment by existing cleanup |
| `$HOME/.config/seuil/config.toml` | `setup --apply` | Phone and Buds addresses | Written atomically with mode 0600 inside a mode 0700 directory |
| `$HOME/.config/seuil/credentials.json`, `credentials.key` | Existing enrollment | Encrypted Samsung enrollment material | Existing credential integrity and secrecy rules; never printed or logged |
| `$HOME/.config/seuil/bluetooth-override.conf` | Existing setup | Drop-in content copy for the exact privileged install command | Written only under the config directory |
| `$HOME/.config/systemd/user/seuil.service` | Existing setup via apply | User unit with the running executable path in `ExecStart` | Written atomically; existing unit policy |
| `$HOME/.cache/seuil/` or the resolved cache directory under `$HOME` | Bootstrap and GUI | Scratch directories from `mktemp -d` under the cache, temporary dialog text files, and the bootstrap fallback `bootstrap-error.log` | Owner-only directory, dialog text files mode 0600, bootstrap error log mode 0600 with only the redacted failing stage; temporary files cleaned on exit and error, fallback log kept until removed by the user |
| `$XDG_RUNTIME_DIR/seuil-auth.sock` when `XDG_RUNTIME_DIR` is set, otherwise `$HOME/.config/seuil/auth.sock`; the existing `MCFDS_AUTH_SOCKET` environment variable overrides both | Existing sign-in | Callback socket | Existing runtime socket placement and cleanup; socket mode 0600 |
| Browser-delivered `seuil-setup-bootstrap.desktop` under `$HOME` (for example `$HOME/Downloads`, renamed from `.download` by the user in the file manager) | Release asset downloaded by the user's browser | First-run bootstrap desktop entry | Distinct from the repeat launcher; validated by `desktop-file-validate` in CI |

No path outside `$HOME` is written except `/etc/systemd/system/bluetooth.service.d/override.conf` after explicit user consent through the existing flag-gated path.

#### Two distinct desktop entries

| Property | Release bootstrap `seuil-setup-bootstrap.desktop` | Repeat launcher `~/.local/share/applications/seuil-setup.desktop` |
|---|---|---|
| Owner | Release pipeline publishes it beside the tarball, `.sha256`, and `install.sh` | `seuil gui` writes it atomically on start when absent |
| Purpose | First no-terminal install and start of the Desktop Mode GUI | Later Desktop Mode launches of setup, doctor, or BlueZ guidance |
| URLs and pinning | Pins the release tag in the `install.sh` URL and never points at a moving branch | Uses the installed running executable path, no network URL |
| `Exec` | One desktop entry command `Exec=sh -c "<desktop-entry-escaped fixed static script>"` with `Terminal=false`: the fixed script text is rendered as one desktop-entry double-quoted argument with `"`, backtick, `$`, and `\` backslash-escaped and every `%` doubled as `%%`, so the desktop entry parser passes it as exactly one argument to `sh -c`; the script resolves the cache, creates scratch with `mktemp -d`, sets `TMPDIR` under `$HOME`, downloads tag-pinned `install.sh` to scratch over HTTPS, runs `install.sh --from-release` with `TMPDIR` under `$HOME`, then executes `$HOME/.local/bin/seuil gui`; dynamic values pass as positional arguments and no untrusted text is interpolated into shell code | One desktop entry command: the absolute running executable path as one desktop-entry-quoted argument (double-quoted with `"`, backtick, `$`, and `\` backslash-escaped and every `%` doubled as `%%`), followed by `gui` |
| Failure handling | Selects a failure dialog through `kdialog --error`, then `zenity --error` when `kdialog` is absent, naming the failing stage; when neither dialog tool exists, appends a redacted failing-stage line to `$HOME/.cache/seuil/bootstrap-error.log` with mode 0600 and exits non-zero; removes scratch and partial artifacts | Missing backend or refused session reports on stderr and exits non-zero |
| Validation | `desktop-file-validate` in CI on the bootstrap entry, including a bootstrap `Exec=` whose fixed script contains spaces, double quotes, backticks, dollar signs, backslashes, and `%` with reserved characters backslash-escaped and every `%` doubled; the argument unquoted to confirm exactly one `sh -c` script argument, checked with `sh -n`, and inspected for zero untrusted interpolation; download rename guidance for browser `.download` suffix | `desktop-file-validate` in CI on the rendered entry, including a path containing spaces, quotes, backslashes, dollar signs, backticks, and `%`; `update-desktop-database` refresh when available, non-fatal when absent |
| Trust note | HTTPS plus the release `.sha256` detects corruption or truncation; it does not prove authorship because no release signature exists today | Local user-owned file under `$HOME` |

#### Data flow

```mermaid
flowchart TD
    U["User in SteamOS Desktop Mode"] --> B["Download seuil-setup-bootstrap.desktop, rename .download suffix in file manager if needed"]
    B --> R["Execute release bootstrap entry (Terminal=false, fixed desktop-entry double-quoted sh -c script, no untrusted interpolation)"]
    R --> C["Resolve cache under HOME, mktemp scratch under cache, set TMPDIR under HOME"]
    C --> D["Download tag-pinned install.sh over HTTPS"]
    D -->|download fails| E["Failure dialog: kdialog --error then zenity --error, else append redacted stage to HOME/.cache/seuil/bootstrap-error.log mode 0600, clean scratch, exit non-zero, no partial binary"]
    D --> I["Run install.sh --from-release"]
    I --> V{"SHA-256 and archive verification pass?"}
    V -->|no| E
    V -->|yes| X["Atomic install to HOME/.local/bin/seuil, no compiler, package manager, rootfs write, or steamos-readonly change"]
    X --> G["Start HOME/.local/bin/seuil gui"]
    G --> S{"Graphical session: DISPLAY or WAYLAND_DISPLAY set?"}
    S -->|no| Q["Refuse naming Desktop Mode, exit non-zero, write no config, credential, or unit"]
    S -->|yes| BE{"Dialog backend available?"}
    BE -->|kdialog| KD["Use kdialog"]
    BE -->|only zenity| ZD["Use zenity fallback"]
    BE -->|neither| MB["Error naming missing dialog backend on stderr, exit non-zero"]
    KD --> L["Write repeat launcher atomically under HOME, refresh desktop database when available"]
    ZD --> L
    L --> M["Main menu: Set up Seuil, Run doctor, Re-authorize, Optional BlueZ mode, Quit"]
    M --> EN{"Credentials present and no reauthorization requested?"}
    EN -->|no| ENR["seuil setup --enroll [--reauth] --json NDJSON events"]
    ENR --> BR["browser_started: explain browser window"]
    BR --> WC["waiting_callback: browser handoff or paste callback URL line on stdin"]
    WC --> CB{"Callback delivered, pasted line normalized, or failed?"}
    CB -->|timeout, cancel, error| EF["Terminal failed event with code and redacted message, redacted stderr, non-zero exit, terminate child, existing cleanup, Retry or Cancel"]
    CB -->|enrolled| DEV
    EN -->|yes| DEV["seuil setup --devices --json"]
    DEV --> DL{"Paired devices empty?"}
    DL -->|yes| PG["Pairing guidance for KDE Bluetooth settings or bluetoothctl, Refresh, no config write"]
    DL -->|no| SEL["Select phone and Buds by role and address, first phone and first Buds preselected"]
    SEL --> VAL{"Addresses parse, are distinct, and appear in paired list?"}
    VAL -->|no| RP["Reject selection, re-prompt, no config write"]
    VAL -->|yes| APP["seuil setup --apply --phone MAC --buds MAC [--adapter name] [--install-bluez-dropin] --json"]
    APP -->|error| RE["Show redacted error, Retry, Run doctor, or Cancel, previous files intact"]
    APP -->|success| RES["Show config path, unit path, service status, drop-in copy path, guidance text, exact privileged command"]
    RES --> GZ["Show BlueZ drop-in guidance with override content, exact commands, allowlist caveat"]
    GZ --> CONS{"Explicit user consent to drop-in?"}
    CONS -->|declined| DOC["Write nothing under /etc, no sudo"]
    CONS -->|consented| DROP["Run existing --install-bluez-dropin path via existing sudo prompt, no pkexec, polkit, or password capture"]
    DROP --> DOC2
    DOC --> DOC2["Run seuil doctor --json"]
    M --> DOC2
    DOC2 --> EC{"Doctor exit code"}
    EC -->|0| OK["Render pass, info, and warn lines, status pass, Run doctor again or Back"]
    EC -->|1| BF["Render fail lines with next actions, status blocking failure"]
    EC -->|2| IE["Render exit-2 stderr line as internal error naming subsystem, never pass"]
```

#### GUI state machine

```mermaid
stateDiagram-v2
    [*] --> SessionGate
    SessionGate --> Refused: no DISPLAY or WAYLAND_DISPLAY
    SessionGate --> BackendSelect: graphical session
    BackendSelect --> Refused: no kdialog or zenity
    BackendSelect --> LauncherEnsure: backend chosen
    LauncherEnsure --> MainMenu
    MainMenu --> Enrollment: setup with missing credentials or reauth
    MainMenu --> DeviceList: setup with valid credentials
    MainMenu --> Doctor: run doctor
    MainMenu --> BlueZGuidance: optional BlueZ mode
    MainMenu --> [*]: quit
    Enrollment --> WaitingCallback: browser_started then waiting_callback
    WaitingCallback --> DeviceList: enrolled
    WaitingCallback --> EnrollmentFailed: failed timeout, cancel, error, or stream failure
    EnrollmentFailed --> Enrollment: retry
    EnrollmentFailed --> MainMenu: cancel
    DeviceList --> PairingGuidance: empty list
    PairingGuidance --> DeviceList: refresh
    PairingGuidance --> MainMenu: back
    DeviceList --> DeviceSelect: non-empty list
    DeviceSelect --> DeviceSelect: invalid, duplicate, or absent selection
    DeviceSelect --> Apply: valid selection
    Apply --> ApplyFailed: non-zero exit
    ApplyFailed --> Apply: retry
    ApplyFailed --> Doctor: run doctor
    ApplyFailed --> MainMenu: cancel
    Apply --> BlueZGuidance: success
    BlueZGuidance --> Doctor: drop-in declined
    BlueZGuidance --> DropInExistingPath: explicit consent
    DropInExistingPath --> Doctor: success or failure
    Doctor --> DoctorResult
    DoctorResult --> Doctor: run doctor again
    DoctorResult --> MainMenu: back
```

The state machine is rendered through the dialog backend seam, so tests drive scripted responses without a display. `Refused` writes no config, credential, or unit file and exits non-zero. `DoctorResult` status comes from the doctor exit code and stderr contract, never from dialog text alone.

#### Enrollment event contract

`seuil setup --enroll [--reauth] --json` writes newline-delimited JSON to stdout in order: `{"event":"browser_started"}`, `{"event":"waiting_callback"}`, `{"event":"enrolled"}`. The browser opens through the existing sign-in flow. When the callback is not handed off automatically, the GUI prompts for one line and writes it to child stdin; the existing callback normalization strips quotes and extracts the `ms-app://` URL or console line. The existing callback socket path also remains available, and the pasted URL is not logged or persisted.

On failure, timeout, user cancel, or closed input the child ends stdout with `{"event":"failed","code":"timeout|cancel|error","message":"<redacted>"}`, writes the same redacted message to stderr, and exits non-zero. `timeout` distinguishes a wait timeout, `error` other failures, and `cancel` covers user cancellation or closed input. The GUI signals user cancel by closing the child's stdin while it is waiting; the child maps closed input awaiting callback to terminal `failed` with code `cancel`, and the GUI treats closed input after that as the same cancel code. Event and termination order: the GUI closes stdin, keeps reading stdout for the terminal `failed` event and reading the child exit status, waits a bounded exit grace for the child to exit after its cleanup, and only terminates a still-running child after that grace; the GUI handles the terminal event with its redacted message before offering Retry or Cancel and before running its own existing handler and socket cleanup. A non-zero exit without a terminal event is a stream failure that the GUI presents with Retry or Cancel. The GUI terminates a still-running child after the bounded grace and removes the temporary handler and socket through existing cleanup. Tokens, account keys, secrets, and callback URLs never appear in events, stderr, dialogs, or logs.

#### Device listing, selection, and apply validation

`seuil setup --devices --json` prints one JSON object: `{"adapter":"hci0","devices":[{"address":"AA:BB:CC:DD:EE:FF","name":"...","role":"phone|buds|device"}]}`. With no paired devices it exits 0 with an empty `devices` array and the GUI shows pairing guidance for KDE Bluetooth settings or `bluetoothctl` plus Refresh without writing config. A BlueZ failure exits non-zero with a redacted stderr message and no secret fields.

The GUI shows each device with its role and address, offers the first `phone` and first `buds` entries by default, and treats device names and errors as untrusted display data. Before apply it rejects the same address selected for both roles and any selected address absent from the paired device list, re-prompts, and writes no config file.

`seuil setup --apply --phone <MAC> --buds <MAC> [--adapter <name>] [--install-bluez-dropin] --json` validates malformed MACs, identical phone and Buds addresses, missing credentials, and either address absent from the paired device list; each rejection exits non-zero with a redacted error and modifies no files. On success it writes `~/.config/seuil/config.toml` atomically with mode 0600 in a mode 0700 directory, writes the user unit atomically through the existing user-systemd path using the running executable path, and runs `systemctl --user daemon-reload`, `enable`, and `restart` in the existing order; no separate `start` step is used because `restart` starts the unit when it is inactive. Stdout is one JSON object with `config_path`, `unit_path`, `service_status`, `dropin_copy_path`, `guidance_text`, and `privileged_command`; `privileged_command` is a single string containing the exact privileged commands in execution order separated by newlines, or an empty string when no bluetoothd executable was resolved and the guidance explains manual installation. Without `--install-bluez-dropin` no `sudo` command runs and nothing is written under `/etc`.

#### Doctor JSON schema and exit-2 stderr contract

`seuil doctor --json` prints a JSON array of objects `{"blocking":bool,"name":string,"status":"pass|info|warn|fail","detail":string}` built from the existing check set. Exit 0 means every blocking check passed, exit 1 means at least one blocking check failed, and exit 2 means the check runner failed internally. On exit 2 stdout is empty and stderr carries one redacted internal-error line naming the failing subsystem. The GUI renders one line per check with pass, info, warn, or fail markers and the printed next action, renders `info` lines as informational without a failure status, and interprets exit codes 0, 1, and 2 as pass, blocking failure, and internal error. Plain `seuil doctor` line output and exit codes stay unchanged.

#### BlueZ drop-in guidance and consent flow

The GUI displays the existing BlueZ experimental drop-in guidance returned by setup: the override content, the exact privileged commands, and the SteamOS 3.6 and newer `/etc` allowlist caveat. By default nothing is written under `/etc`, no `sudo` runs, and no new elevation mechanism exists.

An explicit consent dialog names `/etc/systemd/system/bluetooth.service.d/override.conf` and explains that `sudo` asks for the admin password and restarts Bluetooth. On confirmation the GUI runs the existing `--install-bluez-dropin` path unchanged, providing a terminal host such as Konsole for the existing `sudo` prompt when needed; the GUI never captures or stores the admin password, and adds no `pkexec` or polkit rule. On decline nothing is written under `/etc` and completed setup remains intact. On failure the GUI shows the existing error naming the failed command and states that nothing was written under `/etc`, and doctor remains available.

#### Cache and TMPDIR containment

The cache directory resolves to `XDG_CACHE_HOME` only when it is set and resolves under `$HOME`; otherwise it is `$HOME/.cache`. Bootstrap and GUI scratch directories are created with `mktemp -d` under the resolved cache path, never from a predictable `/tmp` name. The bootstrap sets `TMPDIR` under `$HOME` for `install.sh --from-release`, and the GUI sets `TMPDIR` under `$HOME` for child `seuil` processes. Temporary dialog text files live under the cache directory with mode 0600. The bootstrap failure fallback log `$HOME/.cache/seuil/bootstrap-error.log` is written with mode 0600 containing only the redacted failing stage and is kept until removed by the user; the README documents its path. Scratch directories and temporary text files are removed on exit and on failure; `install.sh` keeps its existing failure cleanup so no partial executable remains in `~/.local/bin`.

#### Error handling

| Error condition | Handling strategy | Outcome |
|---|---|---|
| No graphical desktop session for `seuil gui` or its GUI-driven child phases | Refuse with a clear message naming Desktop Mode; direct terminal `seuil setup` keeps its existing behavior outside a graphical session | Non-zero exit; no config, credential, or unit write |
| `kdialog` absent | Fall back to `zenity` | Same dialog flow through `zenity` |
| `kdialog` and `zenity` both absent | Print error naming the missing dialog backend to stderr | Non-zero exit; no file writes |
| Bootstrap download fails or checksum mismatches | Show a failure dialog naming the failed stage through `kdialog --error`, then `zenity --error`, then append a redacted failing-stage line to `$HOME/.cache/seuil/bootstrap-error.log` mode 0600 when neither dialog tool exists; remove temporary files | Non-zero exit; no partial executable; README documents the fallback log path |
| Bootstrap required tool missing | Name the missing tool in the same failure dialog selection or cache error log | Non-zero exit; nothing changed outside `$HOME` |
| `XDG_CACHE_HOME` unset or outside `$HOME` | Fall back to `$HOME/.cache` | Scratch and cache stay under `$HOME` |
| Enrollment times out, user cancels, input closes, or errors | User cancel closes child stdin; child emits terminal `failed` event (`timeout`, `cancel` for cancel or closed input, `error`), redacted stderr, non-zero exit; GUI handles the terminal event and waits for child exit before existing cleanup | GUI offers Retry or Cancel; handler and socket removed; child is terminated only if still running after a bounded exit grace |
| Enrollment exit non-zero without terminal event | Treat as stream failure | GUI offers Retry or Cancel |
| BlueZ unreachable for devices JSON | Non-zero exit with redacted stderr | No secret fields; GUI can retry or show pairing guidance |
| Empty paired device list | Exit 0 with empty array | GUI shows pairing guidance and Refresh; no config write |
| Same device selected twice, address absent from paired list, malformed MAC, or missing credentials on apply | Reject with redacted error | Non-zero exit; re-prompt; no config write or file modification |
| `systemctl --user` failure or user cancels mid-flow | Surface the failing command and exit code; stop starting new commands; leave completed atomic writes in place | Previous config and credential files remain intact; GUI offers Retry, Run doctor, or Cancel |
| Drop-in consent declined | Close consent dialog | Nothing written under `/etc`; setup remains intact |
| Drop-in privileged command fails | Show existing error naming the failed command and state nothing was written under `/etc` when the install command fails | Doctor remains available and reports the drop-in state |
| Doctor blocking failure | Exit 1 with fail lines and printed next actions | GUI shows blocking failure |
| Doctor internal error | Exit 2 with empty stdout and one redacted stderr line naming the subsystem | GUI shows internal error; never pass |
| No browser installed on a fresh Deck | Document the GUI browser install step; keep pasted callback fallback | User can continue through the pasted callback path |

#### Observability and redaction

The JSON contracts carry structured results and redacted error messages only. No account key, token, credential, secret, or callback URL appears in dialogs, JSON events, apply results, doctor details, stdout, stderr, the bootstrap fallback error log, or logs; pasted callback URLs are not logged or persisted. Error text names the failing action, command, or stage without secret material. Dialog text and temporary files use owner-only cache paths and mode 0600 and are cleaned on exit and error; the bootstrap fallback error log stays at `$HOME/.cache/seuil/bootstrap-error.log` with mode 0600 until removed. Pending live SteamOS checks are recorded as unverified in acceptance records and the README; no report or test claims physical Steam Deck hardware verification.

#### Test strategy

| Layer | Hermetic coverage | Deferred live SteamOS checks (unverified) |
|---|---|---|
| JSON CLI contract | Black-box process tests with isolated `HOME`, `XDG_CONFIG_HOME`, `XDG_CACHE_HOME`, and `XDG_RUNTIME_DIR` and fake `PATH` scripts: devices schema, empty list, BlueZ failure; enrollment event stream, pasted callback normalization, terminal `failed` codes `timeout`, `cancel` (user cancel by stdin close and closed-input mapping), `error`, non-zero exit, close-stdin then read-event then wait-exit-then-terminate ordering, cleanup; apply schema, `privileged_command` single newline-separated command string or empty string, malformed and duplicate MACs, missing credentials, absent paired-list addresses, config mode 0600 in a 0700 directory, unit ExecStart running path and quoting, exact `systemctl --user` daemon-reload, enable, restart arguments and order, no `start`, no `sudo` without the drop-in flag, exact `sudo` ordering with the flag, no secrets on output; doctor schema, status markers `pass`, `info`, `warn`, `fail`, exit codes 0, 1, 2, exit-2 empty stdout and one redacted stderr line; plain doctor and interactive setup unchanged | Live doctor pass with phone and Buds |
| GUI state machine | Scripted dialog-backend tests with no display: enrollment events and paste fallback, timeout and cancel retry, device roles and defaults, duplicate and absent-address rejection, empty-list refresh, apply success and error with intact previous files, doctor pass, info, warn, fail and internal error, BlueZ guidance default no-write, consent decline and failure, backend selection and missing backend, session-gate refusal, hostile device names and error text as argument-vector data | Physical Deck Desktop Mode walkthrough from browser download and rename through GUI setup, consent, and doctor |
| Desktop entries and bootstrap | `desktop-file-validate` on `seuil-setup-bootstrap.desktop` and the generated repeat launcher, including a running executable path containing spaces, double quotes, backslashes, dollars, backticks, and `%` with desktop-entry `Exec=` escaping and `%%` doubling, and a bootstrap `Exec=` whose fixed script contains those characters and is double-quoted with reserved characters backslash-escaped and every `%` doubled; unquoting the bootstrap `Exec=` yields exactly one `sh -c` script argument; tag-pinned URL check; extracted static bootstrap script checked with `sh -n` plus inspection for zero untrusted interpolation; `bash -n install.sh`; bootstrap failure dialog selects `kdialog --error`, then `zenity --error`, then appends the redacted stage to `$HOME/.cache/seuil/bootstrap-error.log` mode 0600; hermetic bootstrap with fake `HOME`, recording `TMPDIR`, `XDG_CACHE_HOME` outside `HOME`, fake tools; scratch stays under `HOME` with no predictable `/tmp` path; exits non-zero, cleans scratch, leaves no partial binary; distinct bootstrap and repeat launcher names | Current-image `kdialog` and `zenity` presence; Flatpak browser custom-scheme handoff; `/etc` allowlist coverage for `systemd/system/bluetooth.service.d/override.conf` |
| Containment and secrecy | Path inventory assertions on default and consented flows; injection test with shell metacharacters in device name and error text; secret-output inspection across GUI, bootstrap, JSON, dialogs, bootstrap error log, and logs; elevation review confirming no `pkexec` or polkit rule; static bootstrap script check that it interpolates only trusted environment and positional values | None; elevation and containment are testable locally |

Live SteamOS checks listed in the deferred column stay recorded as pending and unverified until executed on hardware or a SteamOS VM; the sprint never claims physical Steam Deck hardware verification.

#### Requirement: Desktop Mode GUI subcommand and session gate

**Requirement refs:** FR-047, UR-014, BR-010

The `seuil gui` subcommand SHALL drive the Desktop Mode setup flow with no terminal typing, write files only under `$HOME` except the explicitly consented existing flag-gated `/etc` BlueZ drop-in path, render the repeat launcher `Exec=` as one desktop-entry-quoted argument with reserved characters escaped and `%` doubled, and refuse `seuil gui` and its GUI-driven setup, enrollment, and sign-in child phases outside a graphical desktop session while leaving direct terminal `seuil setup` behavior unchanged.

**Acceptance criteria:** The repeat launcher opens the GUI in Desktop Mode with no terminal typing, `seuil gui` self-writes the repeat launcher atomically under `$HOME` with desktop-entry `Exec=` escaping and `%` doubling that passes `desktop-file-validate` for paths containing spaces, quotes, backslashes, dollars, backticks, and `%`, a missing graphical session refuses `seuil gui` and its GUI-driven child phases with a non-zero exit and no config, credential, or unit write while direct terminal `seuil setup` is unchanged, a missing dialog backend reports on stderr and exits non-zero, and the only exception to `$HOME` containment is the explicitly consented existing drop-in path.

##### Scenario: Repeat launcher starts the GUI

- **GIVEN** stock SteamOS Desktop Mode with seuil installed under `$HOME` and the repeat-launch entry present
- **WHEN** the user opens the Seuil Setup repeat launcher
- **THEN** the GUI opens at setup and `~/.local/share/applications/seuil-setup.desktop` carries `Type=Application`, `Name=`, a desktop-entry-quoted absolute `Exec=` path, and `Terminal=false`
- **AND** the user types no commands in a terminal

##### Scenario: Repeat launcher Exec escapes path characters

- **GIVEN** the running executable path contains spaces, double quotes, backticks, dollar signs, backslashes, or `%`
- **WHEN** `seuil gui` writes `~/.local/share/applications/seuil-setup.desktop`
- **THEN** `Exec=` carries the absolute path as one double-quoted desktop-entry argument with `"`, backtick, `$`, and `\` backslash-escaped and every `%` doubled as `%%`, followed by the separate `gui` argument
- **AND** `desktop-file-validate` accepts the rendered launcher

##### Scenario: Repeat launcher self-install under $HOME

- **GIVEN** seuil runs from the prebuilt binary in Desktop Mode and the repeat-launch entry is absent
- **WHEN** `seuil gui` starts
- **THEN** it writes `~/.local/share/applications/seuil-setup.desktop` atomically under `$HOME` and refreshes the desktop database when `update-desktop-database` is available
- **AND** the repeat-launch entry is distinct from the release bootstrap asset `seuil-setup-bootstrap.desktop`

##### Scenario: Outside a graphical desktop session

- **GIVEN** no `DISPLAY` or `WAYLAND_DISPLAY` graphical session is available
- **WHEN** `seuil gui` or its GUI-driven setup, enrollment, or sign-in child phase is invoked
- **THEN** the GUI or GUI-driven child phase refuses with a clear message naming Desktop Mode and exits non-zero
- **AND** it writes no config, credential, or unit file
- **AND** direct terminal `seuil setup` keeps its existing behavior unchanged outside a graphical session, including its existing browser-open behavior

##### Scenario: Consented drop-in exception

- **GIVEN** the user explicitly consents to the BlueZ drop-in through the GUI flow
- **WHEN** the existing `--install-bluez-dropin` path writes `/etc/systemd/system/bluetooth.service.d/override.conf`
- **THEN** that explicitly consented write is the only write outside `$HOME` and uses no new elevation mechanism

##### Scenario: Missing dialog backend

- **GIVEN** neither `kdialog` nor `zenity` is available in a graphical session
- **WHEN** the GUI starts
- **THEN** it prints an error naming the missing dialog backend to stderr and exits non-zero

##### Scenario: Dialog backend selection order

- **GIVEN** a graphical desktop session and `kdialog` availability states
- **WHEN** the GUI resolves its dialog backend
- **THEN** it uses `kdialog` when present and falls back to `zenity` when `kdialog` is absent
- **AND** selecting the backend writes no file

#### Requirement: Bootstrap one-click prebuilt install under $HOME

**Requirement refs:** FR-048, UR-014, UR-001, BR-010

The release bootstrap desktop entry SHALL install the published prebuilt release artifact under `$HOME` through `install.sh --from-release` with SHA-256 checksum verification, remove partial artifacts on failure, invoke no compiler, package manager, or rootfs write, and keep scratch and cache paths resolving under `$HOME` (`$HOME/.cache` when `XDG_CACHE_HOME` is unset or outside `$HOME`).

**Acceptance criteria:** A fresh Desktop Mode bootstrap run executes the fixed static `sh -c` entry whose script is one desktop-entry double-quoted argument with reserved characters backslash-escaped and every `%` doubled, installs `~/.local/bin/seuil` checksum-verified, and starts `seuil gui`; checksum or download failure leaves no partial executable and shows the failing stage through `kdialog --error`, then `zenity --error`, then the documented cache error log when neither exists; missing bootstrap tools are named with a non-zero exit; and every scratch path stays under the fake or real `$HOME` even when `XDG_CACHE_HOME` points outside it.

##### Scenario: Fresh Desktop Mode install

- **GIVEN** no seuil binary under `~/.local/bin` and network access
- **WHEN** the user executes the release bootstrap asset `seuil-setup-bootstrap.desktop` from Desktop Mode
- **THEN** the entry runs its fixed `sh -c` script as one desktop-entry double-quoted argument with `Terminal=false`, creates scratch under a cache path resolving under `$HOME`, sets `TMPDIR` under `$HOME`, downloads the tag-pinned `install.sh`, and runs `install.sh --from-release`
- **AND** the published release artifact is checksum-verified and installed as an executable at `~/.local/bin/seuil`
- **AND** no compiler, package manager, `steamos-readonly` change, or rootfs write runs
- **AND** on success the bootstrap starts `~/.local/bin/seuil gui`

##### Scenario: Bootstrap Exec escapes special characters

- **GIVEN** the fixed bootstrap script text contains spaces, double quotes, backticks, dollar signs, backslashes, or `%`
- **WHEN** the release bootstrap desktop entry is rendered and validated
- **THEN** `Exec=` encodes the whole script as one desktop-entry double-quoted argument with `"`, backtick, `$`, and `\` backslash-escaped and every `%` doubled as `%%`, and desktop-entry unquoting yields exactly one script argument after `sh -c`
- **AND** the unquoted script passes `sh -n` as that single argument and `desktop-file-validate` accepts the entry

##### Scenario: Cache outside $HOME falls back

- **GIVEN** `XDG_CACHE_HOME` is unset or points outside `$HOME`
- **WHEN** the bootstrap or GUI resolves its cache directory
- **THEN** it uses `$HOME/.cache` and writes no path outside `$HOME`

##### Scenario: Checksum mismatch or download failure

- **GIVEN** the release URL is unreachable or the SHA-256 checksum does not match
- **WHEN** the bootstrap runs
- **THEN** it shows the failure in a dialog and exits non-zero
- **AND** no partial executable remains in `~/.local/bin` and temporary files are removed

##### Scenario: Missing bootstrap tool

- **GIVEN** one of `curl`, `tar`, `sha256sum`, `install`, or `mktemp` is absent
- **WHEN** the bootstrap runs
- **THEN** it names the missing tool and exits non-zero without changing anything outside `$HOME`

##### Scenario: Scratch stays under $HOME

- **GIVEN** a hermetic bootstrap run with fake `HOME`, a recording `TMPDIR`, and an `XDG_CACHE_HOME` set outside the fake `$HOME`
- **WHEN** the bootstrap creates its download and staging directories
- **THEN** every created path lies under the fake `$HOME` and no predictable `/tmp` path is used

##### Scenario: Bootstrap failure surfaces the failing stage

- **GIVEN** a bootstrap stage fails during download, checksum verification, tool check, extraction, or install
- **WHEN** the bootstrap handles the failure
- **THEN** it shows a dialog naming the failing stage, removes temporary and partial artifacts, and exits non-zero

##### Scenario: Bootstrap failure dialog backend selection

- **GIVEN** a bootstrap failure occurs with varying availability of `kdialog` and `zenity`
- **WHEN** the bootstrap selects a failure dialog backend
- **THEN** it uses `kdialog --error` when `kdialog` is present, falls back to `zenity --error` when `kdialog` is absent, and when neither exists appends one redacted failing-stage line to `$HOME/.cache/seuil/bootstrap-error.log` with mode 0600 before exiting non-zero

#### Requirement: GUI setup flow

**Requirement refs:** FR-049, UR-014, UR-006, BR-010, BR-004

The GUI setup flow SHALL drive account enrollment and sign-in handoff with browser open and pasted callback fallback, list paired phone and Buds devices for selection with distinct addresses that appear in the paired device list, write config.toml atomically with mode 0600 in a 0700 directory, install, reload, enable, and restart the user unit through the existing user-systemd path using the running executable path, and show redacted errors.

**Acceptance criteria:** Enrollment proceeds by browser handoff or pasted callback line, timeout or cancel ends cleanly with Retry or Cancel, device selection rejects duplicates and unlisted addresses without writing config, apply writes mode 0600 config in a 0700 directory and runs the existing user-systemd daemon-reload, enable, and restart sequence (restart starts the unit when inactive, with no separate start step) using the running executable path, and errors expose no secret material while previous files stay intact.

##### Scenario: Enrollment with browser handoff

- **GIVEN** no valid credentials exist
- **WHEN** the GUI starts enrollment
- **THEN** the browser opens for Samsung sign-in and the GUI explains the browser window
- **AND** when the browser asks to open "Seuil Auth Callback" the callback continues automatically over the existing socket

##### Scenario: Pasted callback URL fallback

- **GIVEN** enrollment is waiting for the callback and the browser does not hand off the custom scheme
- **WHEN** the GUI prompts for the callback URL and the user pastes the console URL or line
- **THEN** the existing normalization strips quotes and extracts the `ms-app://` URL
- **AND** the pasted URL is not logged or persisted and the flow continues to enrollment

##### Scenario: Enrollment timeout or cancellation

- **GIVEN** enrollment times out, the user clicks cancel, or closed input reaches the child while waiting
- **WHEN** the GUI closes the child's stdin to signal cancel, reads the child's terminal `failed` event with code `timeout`, `cancel` (including closed input), or `error`, and observes the non-zero exit
- **THEN** the GUI handles the terminal event before cleanup and waits a bounded exit grace for the child to finish existing cleanup, terminating the child only if it is still running after that grace
- **AND** the temporary handler and socket are removed through existing cleanup
- **AND** the GUI offers Retry or Cancel

##### Scenario: Paired device selection with roles

- **GIVEN** paired devices include a phone and Buds with distinct addresses
- **WHEN** the GUI lists them for selection
- **THEN** each device is shown with its role and address, the first phone and first Buds are offered, and both addresses appear in the paired device list before apply

##### Scenario: Same device selected twice

- **GIVEN** the user selects the same address for both phone and Buds
- **WHEN** the GUI validates the selection
- **THEN** it rejects the selection, re-prompts, and writes no config file

##### Scenario: Address absent from the paired device list

- **GIVEN** a selected phone or Buds address does not appear in the paired device list
- **WHEN** the GUI pre-checks the selection before apply
- **THEN** it rejects the selection, re-prompts, and writes no config file

##### Scenario: No paired devices

- **GIVEN** the paired device list is empty
- **WHEN** the GUI requests devices
- **THEN** it shows pairing guidance for KDE Bluetooth settings or `bluetoothctl` and offers Refresh without writing config

##### Scenario: Apply writes config and starts the unit

- **GIVEN** valid credentials and distinct phone and Buds addresses
- **WHEN** the user applies setup
- **THEN** `~/.config/seuil/config.toml` is written atomically with mode 0600 inside a mode 0700 directory
- **AND** `~/.config/systemd/user/seuil.service` is written through the existing user-systemd path using the running executable path
- **AND** `systemctl --user` daemon-reload, enable, and restart run in the existing order with no separate `start` step, and restart starts the unit when it is inactive
- **AND** the result shows the config path, unit path, service status, drop-in copy path, and guidance text

##### Scenario: Redacted errors and intact previous files

- **GIVEN** enrollment or apply fails, for example `systemctl --user` returns non-zero
- **WHEN** the GUI displays the error
- **THEN** the message names the failing action or command without account keys, tokens, secrets, or callback URLs
- **AND** previous config and credential files remain intact because writes are atomic

#### Requirement: Setup JSON CLI contract

**Requirement refs:** FR-050, UR-014, UR-006, BR-010

`seuil setup` SHALL provide the non-interactive JSON modes `--devices --json`, `--enroll [--reauth] --json`, and `--apply --phone <MAC> --buds <MAC> [--adapter <name>] [--install-bluez-dropin] --json` with the stable documented schema and defined failure contract, while existing interactive `seuil setup` remains unchanged.

**Acceptance criteria:** Each mode emits its documented JSON or NDJSON schema with no secret fields, enrollment failures end with the defined `failed` event code and non-zero exit (`cancel` covers user cancel by stdin close and closed input, with the GUI reading the event and waiting for child exit before terminating after a grace), apply returns `privileged_command` as one newline-separated string of exact privileged commands or an empty string when none are resolvable, apply rejects invalid or unlisted selections without modifying files, no `sudo` runs without `--install-bluez-dropin`, and interactive `seuil setup` behavior is unchanged.

##### Scenario: Devices JSON object

- **GIVEN** paired BlueZ devices exist
- **WHEN** the GUI or a caller runs `seuil setup --devices --json`
- **THEN** stdout is one JSON object with `adapter` and a `devices` array of `address`, `name`, and `role` (`phone`, `buds`, or `device`)

##### Scenario: Empty device list

- **GIVEN** no paired devices exist
- **WHEN** the caller runs `seuil setup --devices --json`
- **THEN** the command exits 0 with an empty `devices` array and the GUI shows pairing guidance

##### Scenario: BlueZ failure in devices JSON

- **GIVEN** BlueZ is unreachable
- **WHEN** the caller runs `seuil setup --devices --json`
- **THEN** the command exits non-zero with a redacted message on stderr and no secret fields

##### Scenario: Enrollment event stream

- **GIVEN** credentials are absent or `--reauth` is passed
- **WHEN** the caller runs `seuil setup --enroll [--reauth] --json`
- **THEN** stdout carries newline-delimited JSON events `browser_started`, `waiting_callback`, and `enrolled`
- **AND** a callback URL supplied as one line on stdin follows the existing callback normalization
- **AND** tokens, account keys, secrets, and callback URLs never appear in events

##### Scenario: Enrollment failure, timeout, or cancel contract

- **GIVEN** enrollment fails, times out, the user cancels, or the input stream closes
- **WHEN** the GUI signals user cancel by closing child stdin or the caller runs `seuil setup --enroll [--reauth] --json`
- **THEN** stdout ends with a newline-delimited JSON event `{"event":"failed","code":"timeout|cancel|error","message":"<redacted>"}` where `timeout` is a wait timeout, `cancel` is user cancellation or closed input awaiting callback, and `error` is another failure
- **AND** stderr carries the same redacted message with no secret fields and the command exits non-zero
- **AND** the GUI reads the terminal event and waits a bounded exit grace for the child to finish existing cleanup, terminates the child only if still running after that grace, and treats a non-zero exit without a terminal event as a stream failure requiring Retry or Cancel

##### Scenario: Apply JSON result and validation

- **GIVEN** valid credentials and two distinct parsed MAC addresses
- **WHEN** the caller runs `seuil setup --apply --phone <MAC> --buds <MAC> [--adapter <name>] --json`
- **THEN** stdout is a JSON object with `config_path`, `unit_path`, `service_status`, `dropin_copy_path`, `guidance_text`, and `privileged_command`, where `privileged_command` is one string containing the exact privileged commands in execution order separated by newlines, or an empty string when no bluetoothd executable resolved
- **AND** malformed MACs, identical phone and Buds addresses, missing credentials, or either address absent from the paired device list exit non-zero with a redacted error and modify no files

##### Scenario: Drop-in flag gate in apply JSON

- **GIVEN** `--apply --json` runs without `--install-bluez-dropin`
- **WHEN** the apply executes
- **THEN** no `sudo` command is invoked and nothing is written under `/etc`
- **AND** with `--install-bluez-dropin` the existing flag-gated privileged path runs unchanged

##### Scenario: Existing CLI behavior unchanged

- **GIVEN** `seuil setup` runs without the new JSON flags, including headlessly with credentials present, or `seuil doctor` runs without `--json`
- **WHEN** each command runs
- **THEN** interactive setup prompts, the headless terminal `seuil setup` path, and plain doctor one-line output remain unchanged

#### Requirement: Doctor JSON contract and exit-2 stderr

**Requirement refs:** FR-050, FR-001, UR-015, UR-002, BR-003

`seuil doctor --json` SHALL print one JSON array of check objects carrying `blocking`, `name`, `status` (`pass`, `info`, `warn`, or `fail`), and `detail`, preserving exit codes 0 (every blocking check passes), 1 (a blocking check fails), and 2 (internal error with empty stdout and one redacted stderr line naming the failing subsystem).

**Acceptance criteria:** The JSON schema matches the documented fields, status values use only the four markers, exit codes 0, 1, and 2 match the existing contract, exit 2 writes nothing to stdout and exactly one redacted internal-error line to stderr, and plain doctor output is unchanged.

##### Scenario: Doctor JSON and exit codes

- **GIVEN** doctor checks in all-pass, blocking-failure, and internal-error states
- **WHEN** the caller runs `seuil doctor --json`
- **THEN** for exit 0 and 1 stdout is a JSON array of objects with `blocking`, `name`, `status` (`pass`, `info`, `warn`, or `fail`), and `detail`, and the exit code matches the existing contract
- **AND** for an internal error stdout is empty, stderr carries one redacted internal-error line naming the failing subsystem, and the exit code is 2

##### Scenario: Doctor JSON status markers

- **GIVEN** doctor results contain pass, info, warn, and fail lines
- **WHEN** the caller runs `seuil doctor --json`
- **THEN** each object's `status` is exactly `pass`, `info`, `warn`, or `fail`
- **AND** `info` lines carry `blocking: false` and no secret material appears in `detail`

##### Scenario: Exit-2 stderr contract

- **GIVEN** the doctor check runner fails internally
- **WHEN** the caller runs `seuil doctor --json`
- **THEN** stdout is empty, stderr is one redacted internal-error line naming the failing subsystem, and the exit code is 2

##### Scenario: Plain doctor unchanged

- **GIVEN** `seuil doctor` runs without `--json`
- **WHEN** the command runs
- **THEN** the existing one-line-per-check text output and exit codes stay unchanged

#### Requirement: GUI doctor results

**Requirement refs:** FR-051, UR-015, UR-002, BR-003

The GUI SHALL run `seuil doctor --json` and display one line per check with pass, info, warn, and fail markers plus the printed next action, treating `info` lines as informational without a failure status and interpreting exit codes 0 as pass, 1 as blocking failure, and 2 as internal error using the defined exit-2 stderr line.

**Acceptance criteria:** The GUI renders all four markers with next actions, `info` lines never count as failures, exit 0 and 1 map to pass and blocking failure, and exit 2 renders the stderr internal-error line and never reports pass.

##### Scenario: Doctor passes in the GUI

- **GIVEN** `seuil doctor --json` returns 0 with pass and info checks only
- **WHEN** the user chooses Run doctor
- **THEN** a scrollable dialog shows one line per check with pass and info markers and a pass status
- **AND** the GUI offers Run doctor again and Back

##### Scenario: Info lines rendered

- **GIVEN** doctor returns `info` status lines such as the advisory `experimental` or `steamos` lines
- **WHEN** the GUI renders the result
- **THEN** each info line shows an info marker and its detail without a failure status and does not change the pass interpretation

##### Scenario: Blocking failure in the GUI

- **GIVEN** doctor has at least one blocking failure and exits 1
- **WHEN** the GUI renders the result
- **THEN** failing lines show fail markers with their printed next actions and the status is blocking failure

##### Scenario: Internal error in the GUI

- **GIVEN** `seuil doctor --json` exits 2 with empty stdout and one redacted internal-error line on stderr
- **WHEN** the GUI renders the result
- **THEN** it shows the stderr internal-error line naming the failing subsystem as an internal error and never reports pass

#### Requirement: BlueZ drop-in guidance and explicit consent

**Requirement refs:** FR-052, UR-015, UR-001, BR-010

The GUI SHALL show the existing BlueZ experimental drop-in guidance including the override content, exact privileged commands, and the SteamOS `/etc` allowlist caveat, writing `/etc` only after explicit user consent through the existing flag-gated `--install-bluez-dropin` path with no new elevation mechanism and writing nothing under `/etc` by default.

**Acceptance criteria:** Default guidance writes nothing under `/etc` and invokes no `sudo`, explicit consent runs only the existing flag-gated path through the existing `sudo` prompt with no `pkexec`, polkit rule, or password capture, decline writes nothing, and failure names the failed command while doctor stays available.

##### Scenario: Default shows guidance and writes nothing

- **GIVEN** the user completes GUI setup without opting in to the drop-in
- **WHEN** the GUI shows the returned BlueZ guidance
- **THEN** it displays the override content, the exact privileged commands, and the SteamOS `/etc` allowlist caveat
- **AND** nothing is written under `/etc`, no `sudo` runs, and no new elevation mechanism is used

##### Scenario: Explicit consent runs the existing flag path

- **GIVEN** the user confirms a dialog naming `/etc/systemd/system/bluetooth.service.d/override.conf` and explaining that `sudo` asks for the admin password and restarts Bluetooth
- **WHEN** consent is given
- **THEN** the existing `--install-bluez-dropin` flag path runs unchanged through the existing `sudo` prompt with no `pkexec`, polkit rule, or GUI password capture
- **AND** a later doctor run displays the advisory experimental line

##### Scenario: Consent declined

- **GIVEN** the user declines the drop-in dialog
- **WHEN** the dialog closes
- **THEN** nothing is written under `/etc` and the completed setup remains intact

##### Scenario: Privileged write fails

- **GIVEN** consent is given and the privileged command fails, for example `sudo` denied
- **WHEN** the GUI handles the failure
- **THEN** it shows the existing error naming the failed command and states that nothing was written under `/etc` when the install command failed
- **AND** doctor remains available

##### Scenario: No GUI password capture or new elevation

- **GIVEN** the consent flow runs through the existing flag-gated path
- **WHEN** the privilege prompt executes
- **THEN** the GUI captures no admin password and adds no `pkexec` or polkit rule

#### Requirement: Decky Loader optional and never required

**Requirement refs:** FR-053, UR-014, UR-001, BR-010

Install, setup, and doctor SHALL run without Decky Loader, leaving any Decky Loader plugin optional and out of build scope.

**Acceptance criteria:** Install, GUI setup, and doctor complete with Decky Loader absent, and no release asset, install path, or documentation presents Decky as required.

##### Scenario: Decky absent

- **GIVEN** Decky Loader is not installed on the Deck
- **WHEN** the user installs, runs GUI setup, and runs doctor from Desktop Mode with the hermetic doctor check set
- **THEN** every step completes with no Decky requirement and the GUI renders the hermetic doctor check-set results without Decky
- **AND** the live doctor pass with phone and Buds stays deferred to the pre-merge or live SteamOS gate

##### Scenario: No required Decky path

- **GIVEN** the release assets, install path, and documentation
- **WHEN** they are inspected
- **THEN** no Decky installation or root Decky dependency appears as a required path
- **AND** any Decky plugin is described only as optional and out of build scope, limited to install, service status and control, and config edits that need no browser sign-in

#### Requirement: Hermetic test strategy and unverified live checks

**Requirement refs:** FR-054, UR-015, UR-007, BR-010

The test suite SHALL cover the JSON CLI contract, GUI state machine, launcher entries, and bootstrap scratch behavior hermetically while recording pending live SteamOS checks as unverified and never claiming physical Steam Deck hardware verification.

**Acceptance criteria:** Automated tests cover devices, enroll, apply, and doctor JSON schemas, enrollment `failed` events, exit-2 stderr, info status, config and directory modes, paired-list validation, drop-in sudo gating, doctor exit codes, scripted GUI flows without a display, desktop-file validation on both entries including desktop-entry special characters in the repeat launcher path and bootstrap `Exec=`, `sh -n` on the extracted bootstrap script after desktop-entry unquoting, `bash -n install.sh`, and bootstrap `$HOME` scratch containment; pending live checks are listed unverified; no report claims hardware verification.

##### Scenario: Contract and GUI tests exist

- **GIVEN** the implementation complete
- **WHEN** the test suite runs
- **THEN** it covers devices, enroll, apply, and doctor JSON schemas including the enrollment `failed` event, exit-2 stderr line, and `info` status, config mode 0600 in a 0700 directory, paired-list validation, no `sudo` without the drop-in flag, doctor exit codes 0, 1, and 2, scripted GUI state-machine responses, `desktop-file-validate` on both `seuil-setup-bootstrap.desktop` and the repeat launcher, and hermetic bootstrap failure and `$HOME` scratch paths

##### Scenario: Pending live checks recorded unverified

- **GIVEN** no physical Steam Deck or SteamOS VM run in this sprint
- **WHEN** acceptance records, the README, or reports are read
- **THEN** current-image `kdialog`/`zenity` presence, Flatpak browser custom-scheme handoff, `/etc` allowlist coverage, the physical Deck Desktop Mode walkthrough, and the live doctor pass with phone and Buds are listed as unverified pending live checks deferred to the pre-merge or live SteamOS gate
- **AND** no document or report claims physical Steam Deck hardware verification

##### Scenario: Missing coverage

- **GIVEN** a JSON contract or GUI state boundary with no citing test
- **WHEN** the coverage review runs
- **THEN** acceptance fails naming the uncovered boundary

##### Scenario: Desktop entries and script validate in CI

- **GIVEN** the release bootstrap entry, generated repeat launcher, and `install.sh`
- **WHEN** the validation checks run
- **THEN** `desktop-file-validate` passes on both desktop entries, including the repeat launcher rendered from a running executable path containing desktop-entry special characters and the bootstrap entry rendered with a special-character fixed script as one desktop-entry double-quoted argument whose unquoted form yields exactly one `sh -c` script argument, `sh -n` passes on the extracted fixed static bootstrap script, and `bash -n` passes on `install.sh`

#### Requirement: Release bootstrap assets and launcher ownership

**Requirement refs:** FR-055, UR-014, UR-001, BR-010

The release pipeline SHALL publish the bootstrap desktop entry `seuil-setup-bootstrap.desktop` and `install.sh` beside the prebuilt tarball and `.sha256` sidecar pinned to the release tag, with the bootstrap entry downloading tag-pinned `install.sh`, running `install.sh --from-release` under `$HOME`, and starting `~/.local/bin/seuil gui`, while `seuil gui` owns the repeat-launch `~/.local/share/applications/seuil-setup.desktop` entry.

**Acceptance criteria:** Tagged release assets include the tarball, `.sha256`, `install.sh`, and `seuil-setup-bootstrap.desktop`; the bootstrap entry pins the tag and passes `desktop-file-validate`; `install.sh` passes `bash -n`; a fresh Deck bootstrap installs and starts `seuil gui`; and bootstrap and repeat launcher names and owners stay distinct.

##### Scenario: Release publishes bootstrap assets

- **GIVEN** a tagged release
- **WHEN** the release assets are inspected and validated
- **THEN** the tarball, `.sha256` sidecar, `install.sh`, and `seuil-setup-bootstrap.desktop` are published together
- **AND** the bootstrap entry pins the release tag rather than a moving branch and passes `desktop-file-validate`
- **AND** `install.sh` passes `bash -n`

##### Scenario: Fresh Deck bootstrap flow

- **GIVEN** a fresh Deck with no seuil binary under `~/.local/bin`
- **WHEN** the user downloads `seuil-setup-bootstrap.desktop` and executes it in Desktop Mode
- **THEN** it creates scratch under a cache path resolving under `$HOME`, downloads the tag-pinned `install.sh`, runs `install.sh --from-release` with `TMPDIR` under `$HOME`, and on success executes `~/.local/bin/seuil gui`
- **AND** on failure it shows a dialog with the failing stage and exits non-zero with no partial binary

##### Scenario: Bootstrap and repeat launcher names are distinct

- **GIVEN** the release bootstrap asset and an installed repeat launcher
- **WHEN** their names and paths are compared
- **THEN** the bootstrap asset is `seuil-setup-bootstrap.desktop` and the repeat launcher is `~/.local/share/applications/seuil-setup.desktop` written by `seuil gui`

##### Scenario: Browser download rename guidance

- **GIVEN** a browser saves the downloaded asset as `seuil-setup-bootstrap.desktop.download`
- **WHEN** the user follows the no-terminal bootstrap instructions
- **THEN** the rename back to `seuil-setup-bootstrap.desktop` is a documented file-manager action requiring no terminal typing

#### Requirement: Containment, argv-only subprocesses, and no secrets in GUI output

**Requirement refs:** NFR-012, BR-010, BR-004, FR-050, FR-052

The GUI and bootstrap SHALL write only under `$HOME` except the explicitly consented existing flag-gated `/etc` drop-in path, resolve cache and scratch paths under `$HOME` (falling back to `$HOME/.cache` when `XDG_CACHE_HOME` is unset or outside `$HOME`), use no elevation mechanism (no `pkexec` or polkit rule), invoke dialog and tool subprocesses with argument vectors and no shell interpolation for dynamic or untrusted values (allowing only the release bootstrap entry's fixed desktop-entry double-quoted `sh -c` script that interpolates no untrusted input), and keep account keys, tokens, callback URLs, and credentials out of dialogs, JSON events, and logs.

**Acceptance criteria:** Default flows inventory every written path under `$HOME` with `XDG_CACHE_HOME` unset or outside `$HOME`, hostile device names or error text cannot inject commands or options, the static bootstrap `sh -c` script passes inspection for zero untrusted interpolation, full-flow outputs contain no secret material, and no `pkexec`, polkit rule, package manager, rootfs write, or `steamos-readonly disable` is used.

##### Scenario: Default writes stay under $HOME

- **GIVEN** a default GUI install and setup run with no drop-in consent, including `XDG_CACHE_HOME` unset or pointing outside `$HOME`
- **WHEN** the written path set is inventoried
- **THEN** every written path is under `$HOME`, with cache falling back to `$HOME/.cache`
- **AND** no rootfs write, `steamos-readonly disable`, package manager command, `pkexec`, or polkit rule is used

##### Scenario: Hostile device name cannot inject commands

- **GIVEN** a paired device name or error text containing shell metacharacters
- **WHEN** the GUI invokes `kdialog`, `zenity`, or `seuil`
- **THEN** the text is passed as argument-vector data with no shell parsing and cannot add options or commands

##### Scenario: No secret material in GUI outputs

- **GIVEN** enrollment, apply, doctor JSON, dialogs, and logs from a full GUI flow
- **WHEN** their output is inspected
- **THEN** no account key, token, credential, or callback URL appears

##### Scenario: No shell interpolation in subprocess calls

- **GIVEN** dialog text, device names, callback lines, error messages, or bootstrap dynamic values containing spaces, quotes, or shell operators
- **WHEN** the GUI invokes dialog or tool subprocesses, or the release bootstrap entry runs its fixed static `sh -c` script
- **THEN** each GUI or tool child receives an argument vector or a mode 0600 temporary file under the cache with no shell interpolation
- **AND** the only shell invocation is the release bootstrap entry's fixed desktop-entry double-quoted `sh -c` script, which contains no untrusted interpolation and passes dynamic values only as positional arguments
- **AND** temporary text files are removed on exit and error

##### Scenario: No elevation mechanism beyond existing consent path

- **GIVEN** any GUI or bootstrap flow without drop-in consent
- **WHEN** its subprocess set is inspected
- **THEN** no `pkexec`, polkit rule, password-capturing helper, package manager, or root service is used
- **AND** only explicit consent invokes the existing `sudo` drop-in path

#### Requirement: Testable GUI backend seam and honest verification status

**Requirement refs:** NFR-013, BR-010, FR-054

The GUI state machine SHALL be separable from dialog execution behind a testable backend seam, with scripted GUI tests asserting each flow without a display and pending live SteamOS checks recorded as unverified until executed on hardware or a SteamOS VM.

**Acceptance criteria:** Scripted backend tests drive enrollment events, pasted callback fallback, duplicate device rejection, apply error, doctor pass and fail, and drop-in consent without a display; no document or acceptance record claims physical Steam Deck verification; pending live checks remain listed.

##### Scenario: GUI logic testable without a display

- **GIVEN** a stubbed dialog backend with scripted responses
- **WHEN** tests drive enrollment events, paste fallback, duplicate device rejection, apply error, doctor pass and fail, and drop-in consent
- **THEN** each path is asserted deterministically without a real display or physical hardware

##### Scenario: No false hardware verification claim

- **GIVEN** no physical Steam Deck or SteamOS VM run
- **WHEN** a report or acceptance record claims SteamOS hardware verification
- **THEN** acceptance fails citing the missing live hardware evidence

#### Requirement: No-terminal bootstrap documentation and pending live verification

**Requirement refs:** FR-007, FR-054, UR-001, UR-002, BR-002

The README SHALL document the no-terminal bootstrap path (download and rename `seuil-setup-bootstrap.desktop`, execute it in Desktop Mode, or paste the single fallback command), the documented bootstrap failure log path `$HOME/.cache/seuil/bootstrap-error.log` used when neither `kdialog` nor `zenity` exists, and record live SteamOS verification as pending.

**Acceptance criteria:** The README names the bootstrap desktop asset and rename step, the Desktop Mode execution path, the single paste fallback, and the bootstrap failure log path used when no dialog tool exists, and lists live SteamOS checks as pending until run on hardware or a SteamOS VM.

##### Scenario: Reader follows the no-terminal bootstrap instructions

- **GIVEN** a fresh Deck and the README
- **WHEN** the reader follows the Steam Deck section
- **THEN** the README instructs them to download and rename `seuil-setup-bootstrap.desktop` if needed, execute it in Desktop Mode, and follow the GUI through install and setup without leaving `$HOME`, with the single paste fallback documented
- **AND** the README documents `$HOME/.cache/seuil/bootstrap-error.log` as the bootstrap failure fallback when neither `kdialog` nor `zenity` exists
- **AND** the README notes that a fresh Deck may need one GUI browser install before the download bootstrap

##### Scenario: Live SteamOS checks recorded pending

- **GIVEN** no physical Steam Deck or SteamOS VM run in this sprint
- **WHEN** the README and acceptance records are read
- **THEN** live SteamOS verification, current-image dialog tool presence, browser custom-scheme handoff, `/etc` allowlist coverage, the Deck Desktop Mode walkthrough, and the live doctor pass are recorded as pending unverified checks
- **AND** no document claims physical Steam Deck hardware verification

**MODIFIED**

- Metadata Requirement refs adds FR-001, BR-003, BR-010, UR-014, UR-015, FR-047 to FR-055, NFR-012, and NFR-013.
- Description records spec revision 1.2 (2026-12-27) for the Desktop Mode GUI, launcher, and JSON contract delta.
- Triggered by adds rows for bootstrap execution, GUI launch, and BlueZ drop-in consent.
- Required data adds the paired device list, enrollment event stream, apply JSON result, doctor JSON lines, and cache and scratch directory.
- Output / Outcome adds the release bootstrap entry, repeat launcher, JSON contract stdout, and GUI-rendered dialog outputs.
- Error handling adds GUI, bootstrap, JSON contract, and doctor failure rows.
- Events emitted and Events consumed replace the "Not applicable" statements with the setup JSON, enrollment NDJSON, apply result, doctor JSON, and callback contracts.
- Dependencies adds `kdialog` or `zenity`, `xdg-utils`, `desktop-file-utils`, bootstrap tools, `konsole`, and optional Decky Loader.
- Traceability adds FR-001, FR-007, FR-030, FR-047 to FR-055, UR-002, UR-009, UR-014, UR-015, BR-003, BR-010, NFR-009, NFR-012, and NFR-013 rows.
- Repeat launcher `Exec=` defines desktop-entry quoting and `%` doubling for the running executable path; bootstrap `Exec=` uses a fixed static script rendered as one desktop-entry double-quoted argument with reserved characters backslash-escaped and `%` doubled, with `kdialog` then `zenity` failure dialogs and a documented cache error log fallback; enrollment cancel maps to stdin close, terminal `cancel`, and event-before-termination ordering; apply uses restart (starting an inactive unit) and sets `privileged_command` to one newline-separated command string or an empty string.
- Path inventory corrects the fallback callback socket to `$HOME/.config/seuil/auth.sock` and records the existing `MCFDS_AUTH_SOCKET` override (`daemon/src/auth/browser.rs:30-38`; `docs/decisions/010-steamos-desktop-gui.md:38`).
- Existing requirements and the 2026-12-18 delta remain unchanged.

**REMOVED**

- The "Not applicable" statement in Events emitted and Events consumed, replaced by the defined JSON and event contracts.
