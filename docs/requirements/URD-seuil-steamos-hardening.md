# Seuil SteamOS Hardening Sprint: User Requirements Document

**Version:** 1.2
**Date:** 2026-12-27
**Author:** [Author]
**Status:** DRAFT

---

### 1. Introduction

**Purpose:** This document captures what each user of seuil needs from the hardening sprint, derived from the four audits and the settled planning decisions.

**Relationship to BRD:** This document derives from BRD-seuil-steamos-hardening.md. Every user requirement traces to at least one business requirement.

### 2. Stakeholder map

| Stakeholder | Role | Goals | Pain points | Priority |
|-------------|------|-------|-------------|----------|
| Steam Deck user | Installs and runs seuil on SteamOS | Prebuilt install inside $HOME; service alive across mode switches and suspend; one command to diagnose | No toolchain on Deck; unit stops after a Gaming Mode round trip; sdptool missing kills startup | High |
| Desktop user | Day-to-day handoffs between phone and Linux | Buds arrive when real audio starts and never ping-pong | Silent tabs and notification blips steal the Buds; probe failures flap the state | High |
| Gamer in an active session | Mid-game audio continuity | The Buds stay put during gameplay; voice chat is treated as a call, not media | Any RUNNING stream triggers a switch today | High |
| Maintainer | Runs the verification suite and reads reports | Green gates with zero warnings; tests that encode the settled boundaries | Manual verification only; live gate needs hardware | Medium |

### 3. User requirements

| ID | Requirement | Stakeholder | Traces to | Priority |
|----|-------------|-------------|-----------|----------|
| UR-001 | The Steam Deck user shall be able to install seuil from a prebuilt release artifact into their home directory without a compiler toolchain and have the service start and stay started across Gaming Mode and Desktop Mode switches. The portable `~/.local/bin` path stays the documented default, and setup also supports packaged executable paths such as `/usr/bin/seuil` by writing the running executable path into the unit. | Deck user, packaged-install user | BR-002 | Must |
| UR-002 | The user shall be able to run one diagnostic command that reports each runtime dependency and service state, separates blocking from advisory problems, and states what to do next, including that first-run setup belongs in Desktop Mode. | Deck user, desktop user | BR-003 | Must |
| UR-003 | The desktop user shall experience handoffs that do not flip rapidly between the phone and Linux and never lose the media link mid-handoff. | Desktop user | BR-001, BR-005 | Must |
| UR-004 | The gamer shall have the Buds stay with the current host unless real, audible media or game audio is playing; silent tabs, muted players, UI sounds, and voice-chat streams shall not trigger a media handoff, and an active call shall be honored as a call. | Gamer, desktop user | BR-005 | Must |
| UR-005 | The user shall have a daemon that recovers by itself after suspend/resume, Bluetooth power toggles, and bluetoothd or PipeWire restarts, without a wedged or half-dead state. | Desktop user, deck user | BR-001 | Must |
| UR-006 | The user shall trust that Samsung account credentials never appear in terminal output or logs and are never silently replaced after a partial failure. | All users | BR-004 | Must |
| UR-007 | The maintainer shall be able to run the full verification suite and receive a definitive pass or fail with zero warnings, plus tests that encode the settled timing and parsing boundaries. | Maintainer | BR-003 | Must |
| UR-014 | The Steam Deck user shall be able to open a Desktop Mode GUI or one-click launcher entry under `$HOME`, installed by the release bootstrap `seuil-setup-bootstrap.desktop` or relaunched from `~/.local/share/applications/seuil-setup.desktop`, that installs the published prebuilt release and completes setup with no terminal typing, keeping scratch and cache paths under `$HOME` and refusing the GUI-driven interactive setup and Samsung sign-in phases outside a graphical desktop session while terminal `seuil setup` stays unchanged. | Deck user | BR-010 | Must |
| UR-015 | The user shall see doctor results in the GUI with pass, info, warn, and fail lines plus next actions, see the exact BlueZ experimental drop-in command and SteamOS allowlist caveat with `/etc` written only after explicit consent, and complete install, setup, and doctor without Decky Loader installed. | Deck user, desktop user | BR-010 | Must |

### 4. Use case summaries

#### UC-001: Install seuil on a fresh Steam Deck

- **Primary actor:** Deck user
- **Precondition:** SteamOS 3.x, Desktop Mode available, network access
- **Success guarantee:** Binary at `~/.local/bin/seuil` (portable default) or a packaged path such as `/usr/bin/seuil`, user unit enabled with the running executable path, doctor exits 0 after Desktop Mode setup
- **Main scenario:** Download via the prebuilt install path; run setup once in Desktop Mode; verify with doctor; reboot into Gaming Mode and confirm the service is active
- **Key extensions:** sdptool absent (startup continues, doctor reports the degradation); credentials absent (doctor fails with the Desktop Mode setup instruction)

#### UC-002: Diagnose a broken setup

- **Primary actor:** Any user
- **Precondition:** seuil installed or partially installed
- **Success guarantee:** One command names the failing component and the next action
- **Main scenario:** Run `seuil doctor`; read one line per check; fix the blocking item; rerun until exit 0
- **Key extensions:** Internal error (exit 2, names the failing subsystem); advisory-only failures (exit 0 with warnings)

#### UC-003: Keep the Buds during an active game

- **Primary actor:** Gamer
- **Precondition:** Buds connected to the Deck, game audio playing
- **Success guarantee:** No handoff request fires for silent or system sounds; a real game-audio handoff completes; an HFP voice call is honored as a call
- **Main scenario:** Launch a game; audio crosses the peak threshold; the Buds switch exactly once; suspend and resume; the Buds reconnect without duplicates
- **Key extensions:** Voice chat active (call handling, not media); transient probe failure (state held, no flap)

#### UC-004: Survive a suspend/resume cycle

- **Primary actor:** Deck or desktop user
- **Precondition:** Daemon running with an active CoC and advertisement
- **Success guarantee:** After wake, exactly one advertisement and one scan session exist, the channel map is consistent, and a redial happens within backoff bounds
- **Main scenario:** Close the lid; open it; observe teardown then clean re-init in the logs; confirm the phone sees the advertisement again
- **Key extensions:** Rapid sleep/wake flapping (state converges, no duplicates); adapter powered off and on (same outcome)

#### UC-005: Install and set up seuil from Desktop Mode without a terminal

- **Primary actor:** Deck user
- **Precondition:** SteamOS 3.x with Desktop Mode and a graphical desktop session, network access
- **Success guarantee:** Release bootstrap `seuil-setup-bootstrap.desktop` or the repeat launcher `~/.local/share/applications/seuil-setup.desktop` starts the flow and completes prebuilt install plus setup with no terminal typing; binary under `~/.local/bin`, config at `~/.config/seuil/config.toml` with 0600 in a 0700 directory, user unit under `~/.config/systemd/user/`, nothing written outside `$HOME` except a consensually confirmed optional drop-in, and the GUI renders doctor pass, info, warn, and fail lines from the hermetic check-set tests; the live doctor pass and Deck walkthrough are deferred to the pre-merge or live SteamOS gate
- **Main scenario:** Download and execute `seuil-setup-bootstrap.desktop`; it downloads the pinned `install.sh` under `$HOME`, runs `install.sh --from-release` with `$HOME` scratch, and starts `~/.local/bin/seuil gui`; the GUI writes the repeat launcher; enrollment opens the browser and accepts the callback or a pasted URL; user selects paired phone and Buds; GUI applies config and unit, shows BlueZ guidance, and runs doctor showing pass, info, warn, and fail lines
- **Key extensions:** No graphical session (GUI-driven setup/sign-in refused; terminal `seuil setup` unchanged); checksum mismatch (no partial binary); same device selected twice or an address absent from the paired list (re-prompt or reject, no write); browser callback unavailable (pasted URL fallback); Decky Loader absent (no effect); optional drop-in declined (nothing written under `/etc`)

### 5. Scope

#### In scope (user-facing capabilities)

- One-command diagnostics with stable exit codes, plus GUI doctor results with pass, info, warn, and fail lines and next actions.
- Prebuilt installation for SteamOS and any Linux with glibc 2.31 or newer, including the release-published `seuil-setup-bootstrap.desktop` and `install.sh`, a repeat launcher under `~/.local/share/applications`, and a Desktop Mode GUI that completes install and setup with no terminal typing and no writes outside `$HOME` by default.
- Optional BlueZ experimental drop-in guidance with the exact command, SteamOS allowlist caveat, and explicit consent only.
- Deterministic, audio-triggered handoffs with call awareness.
- Self-recovery after suspend, power toggles, and service restarts.

#### Out of scope (user-facing exclusions)

| Excluded item | Reason | Deferred to |
|---------------|--------|-------------|
| Interactive Samsung sign-in inside Gaming Mode | The OAuth callback needs a desktop browser and MIME registration (decision 002) | Never (by design) |
| Building from source on the Deck | The immutable rootfs has no toolchain and wipes pacman installs on update | Prebuilt path covers it |
| Decky Loader plugin or Gaming Mode GUI | Decky requires root installation and a system service, and interactive setup and sign-in need Desktop Mode | Deferred, out of build scope |
| Physical Steam Deck hardware verification and live doctor pass | No phone, Buds, physical Steam Deck, or SteamOS VM is used in this sprint; live checks and the live doctor pass stay listed as unverified | Pre-merge or pending live SteamOS gate |

### 6. Assumptions

- Users can reach Desktop Mode once for setup and enrollment, and it provides a graphical session with `kdialog` or `zenity` (stock image presence pending a live check).
- The phone runs the Samsung Continuity service and advertises the CoC PSM.
- SteamOS keeps `/home` across A/B updates and runs PipeWire as a user service.
- A fresh Deck may need one GUI browser install before the download bootstrap; the pasted callback URL path remains available.

### 7. Open questions

- None. The planning rounds settled every open point; the decisions are recorded in `DECISIONS.md` at the repository root.

### 8. Glossary

| Term | Definition |
|------|-----------|
| doctor | The `seuil doctor` diagnostic subcommand |
| dwell | Minimum time between handoff requests; settled at 10 s, configurable |
| backoff | CoC connect retry delay doubling from 1 s to a 60 s cap |
| peak-window rule | A stream is active when RUNNING and its peak stays above -60 dBFS over 200 ms |
| blocking check | A doctor check whose failure exits 1 |
| advisory check | A doctor check whose failure is reported but does not block |
| Desktop Mode GUI | The `seuil gui` dialog flow that runs setup, doctor, and optional BlueZ guidance after install |
| Bootstrap desktop entry | The release asset `seuil-setup-bootstrap.desktop` that downloads `install.sh`, runs `install.sh --from-release` under `$HOME`, and starts `seuil gui` |
| Repeat-launch launcher | The `~/.local/share/applications/seuil-setup.desktop` entry written by `seuil gui` for later Desktop Mode launches |
| JSON CLI contract | Non-interactive `--json` modes of `seuil setup` and `seuil doctor` consumed by the GUI |
| Decky Loader | Optional Gaming Mode plugin loader; never required and out of build scope |

### 9. Revision history

| Version | Date | Author | Changes |
|---------|------|--------|---------|
| 1.0 | 2026-11-18 | [Author] | Initial draft |
| 1.1 | 2026-12-18 | [Author] | Extended UR-001 and UC-001 for packaged executable path support while retaining `~/.local/bin` as the documented default (delta `URD-seuil-open-issues.md`) |
| 1.2 | 2026-12-27 | [Author] | Added UR-014, UR-015, and UC-005 for the Desktop Mode GUI and one-click launcher, GUI doctor results, BlueZ consent guidance, Decky optionality, and unverified hardware checks; rework 1 adds the release bootstrap asset and repeat launcher distinction, the info doctor marker, GUI-scoped session refusal, and the deferred live doctor pass (research `docs/research/steamdeck-setup-research.md`) |
