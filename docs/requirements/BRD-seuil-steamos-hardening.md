# Seuil SteamOS Hardening Sprint: Business Requirements Document

**Version:** 1.2
**Date:** 2026-12-27
**Author:** [Author]
**Status:** DRAFT

---

### 1. Introduction

**Purpose:** This document states why the seuil hardening sprint exists: the daemon works in the happy path but faults, malformed traffic, service restarts, and the Steam Deck environment break it in ways users cannot diagnose or recover from.

**Project overview:** A four-audit hardening sprint over the seuil daemon (Samsung Continuity / Galaxy Buds Auto Switch for Linux): a `seuil doctor` diagnostic, SteamOS-safe install and service survival, transport and handoff hardening, audio false-positive filtering, and credential and configuration resilience, verified by the cargo gates.

### 2. Stakeholders

| Role | Name/Group | Interest | Influence |
|------|-----------|----------|-----------|
| Repository owner | Maintainer | A daemon that survives real-world fault events and a growing Deck user base | High |
| Desktop user | Linux user with a Samsung phone and Galaxy Buds | Handoffs that happen when real audio plays and never flip back and forth | High |
| Steam Deck user | Deck owner in Gaming Mode or Desktop Mode | Install without a toolchain, service that survives mode switches and suspend | High |
| Packager | Release and CI maintainer | A portable artifact that runs on SteamOS glibc without OpenSSL | Medium |

### 3. Business requirements

| ID | Requirement | Priority | Success criteria |
|----|-------------|----------|-----------------|
| BR-001 | To keep Galaxy Buds auto switch trustworthy on Linux, the business must deliver a daemon that survives suspend/resume, Bluetooth power toggles, service restarts, and malformed BLE traffic without panicking or wedging. | Must | No panic path reachable from malformed input (malformed-frame tests pass); recovery within bounded backoff after restarts |
| BR-002 | To grow the user base onto the Steam Deck, the business must support installing and running seuil on stock SteamOS without disabling the immutable rootfs or installing a compiler toolchain. | Must | Prebuilt install path works from $HOME; the service survives Gaming Mode round trips |
| BR-003 | To make faults diagnosable without log archaeology, the business must ship a one-command diagnostic with stable exit codes and a blocking/advisory split. | Must | `seuil doctor` contract implemented and tested |
| BR-004 | To protect user trust in Samsung account security, the business must preserve credential integrity across writes, restarts, and refresh cycles and never expose key material. | Must | No silent key regeneration; no key material on stdout or in logs |
| BR-005 | To make handoffs deterministic, the business must prevent ping-pong switching and mid-game audio hijacks driven by silent or spurious streams. | Must | 10 s dwell and capped backoff enforced; silent-stream false positives eliminated by the peak-window rule |
| BR-010 | To remove the terminal barrier for Steam Deck users, the business must deliver a Desktop Mode GUI or one-click launcher that installs and sets up seuil under `$HOME` (except the explicitly consented existing flag-gated `/etc` drop-in path) with no terminal typing, no rootfs change, and no package manager. | Must | From Desktop Mode the user opens the release bootstrap or GUI and completes install plus setup with no terminal typing; files stay under `$HOME` except the explicitly consented `/etc` drop-in; the GUI renders doctor results from the hermetic check-set tests; the live doctor pass is deferred to the pre-merge or live SteamOS gate |

### 4. Scope

#### In scope

- Doctor command with the settled exit contract: gives users and support one command that names the broken component.
- SteamOS-safe install: prebuilt path, user-unit survival across session modes, non-fatal optional dependencies.
- Transport hardening: malformed-frame safety, teardown and re-init on suspend and power toggles, dial safety, SPP wiring.
- Handoff timing: configurable dwell and connect backoff.
- Audio filtering: peak-window active-audio rule with capture and communication exclusion.
- Credential, configuration, and setup resilience per the auth audit.
- Desktop Mode GUI and one-click launcher for install and setup under `$HOME`, including the release-published bootstrap desktop entry and `install.sh` beside the tarball, a non-interactive JSON CLI contract for setup and doctor, GUI doctor results, and the existing flag-gated BlueZ guidance.
- Tests and the four cargo verification gates.

#### Out of scope

| Excluded item | Reason | Deferred to |
|---------------|--------|-------------|
| Executing the live phone acceptance gate | No phone or Buds attached during this sprint; decision 001 keeps it the pre-merge criterion | Pre-merge live gate |
| OAuth sign-in automation inside Gaming Mode | Samsung sign-in needs a desktop browser; settled as a Desktop Mode activity | Never (by design) |
| AdvertisementMonitor1-based scanning | Current code needs no experimental BlueZ interfaces; a monitor-based scanner is a rework | Future scanner rework |
| musl static release target | Settled on a gnu build with an old glibc baseline | Deferred |
| docs/PROTOCOL_SPEC.md quality overhaul (normative ids, marker vocabulary, remaining internal contradictions) | Recorded as intake findings; the user adopted only the transport-split and audio-anchor corrections this sprint | Separate documentation pass |
| Phone-side protocol changes | The protocol is Samsung's; only the Linux peer changes | Never |
| Decky Loader plugin in build scope | Decky requires root installation and a system service, conflicting with the no-root `$HOME`-only rule; any plugin stays optional and never required | Deferred, out of build scope |
| Interactive setup or Samsung sign-in in Gaming Mode | Interactive setup and sign-in need a desktop browser and stay in Desktop Mode | Never (by design) |
| Physical Steam Deck hardware verification and live doctor pass | No phone, Buds, physical Steam Deck, or SteamOS VM is used during this sprint; live SteamOS checks and the live doctor pass stay recorded as unverified | Pre-merge or pending live SteamOS gate |

### 5. Constraints

- Samsung's protocol is proprietary and fixed; the Linux peer adapts to it (docs/decisions/001-samsung-continuity-implementation.md).
- SteamOS ships an immutable rootfs: nothing may require `steamos-readonly disable` or a pacman toolchain on the target.
- The install layout stays as documented: `~/.local/bin` is the portable default binary path, config and credentials live in `~/.config/seuil/`, and the user unit lives in `~/.config/systemd/user/`. Setup supports packaged executable paths such as `/usr/bin/seuil` by writing the running executable path into unit ExecStart, systemd-quoted as one argument with embedded quotes and backslashes escaped and percent doubled.
- Since SteamOS 3.6, `/etc` survives updates only via its migration allowlist; any suggested `/etc` change must carry that caveat.
- The Desktop Mode GUI and one-click launcher install and run everything under `$HOME` except the explicitly consented existing flag-gated `/etc` drop-in path, with no rootfs change, no `steamos-readonly disable`, and no package manager; scratch and cache paths resolve under `$HOME` (falling back to `$HOME/.cache` when `XDG_CACHE_HOME` is unset or points outside `$HOME`).
- The release publishes the bootstrap desktop entry `seuil-setup-bootstrap.desktop` and `install.sh` beside the prebuilt tarball and `.sha256`; the bootstrap installs the release and starts `seuil gui`, which owns the repeat-launch entry `~/.local/share/applications/seuil-setup.desktop`.
- Interactive setup and Samsung sign-in stay in Desktop Mode; `seuil gui` and the browser sign-in path refuse their own interactive setup and sign-in phases outside a graphical desktop session, while terminal `seuil setup` behavior stays unchanged.
- Decky Loader is optional and never required; its absence never blocks install, setup, or doctor.
- The BlueZ experimental drop-in reuses the existing flag-gated opt-in policy with explicit user consent and no new elevation mechanism (no pkexec or polkit path); default writes nothing under `/etc`.
- The GUI-to-CLI contract is the research-recommended non-interactive JSON surface recorded in the spec for approval before build; existing interactive `seuil setup` and plain `seuil doctor` stay unchanged.

### 6. Assumptions

- Target SteamOS 3.x with a BlueZ at or above 5.83 and PipeWire running as a user service (audit web citations).
- The user can reach Desktop Mode once for interactive setup and credential enrollment.
- The phone advertises the CoC PSM per advertisement (docs/PROTOCOL_SPEC.md section 1); 128 is this daemon's default constant, not a protocol requirement.
- Stock Desktop Mode provides a graphical session and either `kdialog` or `zenity`; current SteamOS image tool presence is pending a live check (docs/research/steamdeck-setup-research.md section 2).
- A fresh Deck may need one GUI browser install before the download bootstrap; the GUI keeps the pasted callback URL fallback.

### 7. Success criteria

| ID | Criterion | Measurement | Target |
|----|-----------|-------------|--------|
| SC-001 | All four cargo gates pass | cargo check, clippy with warnings denied, cargo test, release build | Zero warnings, all exit 0 |
| SC-002 | Doctor contract holds | Exit-code and check-set tests | 0 all pass, 1 blocking failure, 2 internal error |
| SC-003 | No panic on malformed input | Malformed-frame test set (LTV, L2CAP, SPP, both format-byte readings) | All pass, no panic |
| SC-004 | Handoff timing honored | Boundary tests for dwell and backoff | 10 s dwell, 1 s doubling to 60 s cap |
| SC-005 | Deck install stays inside $HOME | Path inventory plus install.sh behavior | Every writable path under $HOME; no toolchain use on the prebuilt path |
| SC-006 | Desktop Mode GUI or release bootstrap completes install and setup with no terminal typing | Hermetic GUI, JSON contract, bootstrap, launcher validation, and doctor check-set tests | No terminal typing; files under `$HOME`; the GUI renders doctor pass, info, warn, and fail lines from the hermetic check-set tests; live doctor pass and the Deck walkthrough are deferred to the pre-merge or live SteamOS gate; no write under `/etc` by default |
| SC-007 | Research unverified items stay marked pending | Research report section 9 plus acceptance records | Live SteamOS and physical Deck checks recorded unverified until run |

### 8. Glossary

| Term | Definition |
|------|-----------|
| seuil | This Rust daemon; the name means threshold |
| CoC | L2CAP Connection-Oriented Channel; here the BLE credit-based channel to the phone |
| PSM | Protocol/Service Multiplexer; the CoC's port number, advertised by the phone |
| LTV | Type-length-value record format inside Samsung BLE manufacturer data |
| SPP | Serial Port Profile over RFCOMM; carries Buds opcodes |
| MPRIS | Desktop media-player control interface |
| HFP / A2DP | Bluetooth call profile / audio streaming profile |
| PrepareForSleep | logind D-Bus signal fired around system suspend and resume |
| Gaming Mode / Desktop Mode | SteamOS game session (gamescope) / full desktop session |
| A/B update | SteamOS atomic rootfs update; only /home and allowlisted /etc persist |
| doctor | The `seuil doctor` diagnostic subcommand |
| Desktop Mode GUI | The `seuil gui` dialog flow (kdialog with zenity fallback) that runs setup, doctor, and optional BlueZ guidance after install |
| Bootstrap desktop entry | The release asset `seuil-setup-bootstrap.desktop` that downloads pinned `install.sh`, runs `install.sh --from-release` under `$HOME`, and starts `seuil gui` |
| Repeat-launch launcher | The `~/.local/share/applications/seuil-setup.desktop` entry written by `seuil gui` for later Desktop Mode launches |
| JSON CLI contract | The non-interactive `--json` modes of `seuil setup` and `seuil doctor` consumed by the GUI |
| Decky Loader | Steam Deck Gaming Mode plugin loader; optional, never required, out of build scope |

### 9. Revision history

| Version | Date | Author | Changes |
|---------|------|--------|---------|
| 1.0 | 2026-11-18 | [Author] | Initial draft from the four audit reports and the settled planning decisions |
| 1.1 | 2026-12-18 | [Author] | Amended install-layout constraint for packaged executable paths and systemd quoting (delta `BRD-seuil-open-issues.md`) |
| 1.2 | 2026-12-27 | [Author] | Added BR-010, SC-006, and SC-007 for the Desktop Mode GUI and one-click launcher under `$HOME`, release bootstrap asset, JSON CLI contract, Decky optionality, and unverified hardware checks; rework 1 scopes the live doctor pass to the live gate, names the bootstrap and repeat-launch desktop files, and scopes session refusal to the GUI (research `docs/research/steamdeck-setup-research.md`; DECISIONS.md 2026-12-27) |
