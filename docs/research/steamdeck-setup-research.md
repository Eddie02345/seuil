# Steam Deck No-Terminal Install and Setup Research

Recommendation: add a `seuil gui` subcommand to the existing prebuilt Rust binary, render dialogs with `kdialog` (reported present on stock SteamOS, with a live-image check still pending) and a `zenity` fallback, add a small non-interactive JSON contract to `seuil setup` and `seuil doctor`, and publish a `seuil-setup.desktop` bootstrap asset in the GitHub release. The GUI runs only in Desktop Mode, writes only under `$HOME`, reuses the existing flagged BlueZ drop-in path, and keeps Decky Loader out of build scope.

No physical Steam Deck was used for this research. SteamOS behavior below comes from documented release notes, repository code, and published community reports. Items marked unverified need a live Deck or SteamOS virtual machine check before acceptance.

## Answer in one pass

- Stock SteamOS is a read-only, A/B image where `/home` persists and `/etc` is an overlay whose changes survive updates only through an allowlist mechanism added in SteamOS 3.6 (`README.md:285-287`; SteamOS 3.6.19 notes; Igalia blog).
- Desktop Mode is KDE Plasma: Plasma 6.2.5 on 3.7, 6.4.3 on 3.8, and Wayland by default on 3.8 (SteamOS release notes). It provides Dolphin, Konsole, Discover, Bluetooth settings, and standard `.desktop` launching from `~/.local/share/applications`.
- Community reports and an older package snapshot indicate `kdialog`, `zenity`, `xdg-utils`, and `desktop-file-utils` are present on stock SteamOS; current SteamOS 3.7 to 3.9 image contents were not verified here and need a live check. A Rust GUI can invoke `kdialog` as a subprocess with no new shared-library dependency, preserving the Debian 11 glibc baseline and the release workflow's strict `ldd` allowlist (`.github/workflows/release.yml:64`).
- `install.sh --from-release` already installs a checksum-verified prebuilt binary at `~/.local/bin/seuil` with no compiler or package manager (`install.sh:26-103`). Its scratch directory is created by `mktemp -d` under the system temp directory (`install.sh:39`), so a strict "only `$HOME`" claim needs `TMPDIR` or a cache-directory change.
- A browser is not in the SteamOS image; Firefox is a Flatpak installed through Discover from a panel icon (Steam Deck news, 2022-08-02; Steam support FAQ).
- Decky Loader installs with `sudo`, writes `/etc/systemd/system/plugin_loader.service`, runs a root service, and targets the Gaming Mode Quick Access Menu (Decky installer script; Decky service unit; Deckbrew wiki). It conflicts with the settled no-root, `$HOME`-only rule, so it stays optional and deferred.

## 1. SteamOS and Desktop Mode constraints

### Read-only root and what persists

SteamOS keeps `/` read-only and replaces the image on each update; user installs live under `$HOME` (`README.md:285-287`, `docs/decisions/003-steamos-deck-support.md:17-22`). SteamOS uses A/B system images, and `/home` is a separate persistent partition (Collabora, SteamOS 3.6 atomic updates). The existing user unit deliberately avoids `PartOf=graphical-session.target` and system-unit ordering so it survives Gaming Mode and Desktop Mode switches (`docs/decisions/003-steamos-deck-support.md:43-54`, `README.md:329-331`).

`/etc` is a writable overlay on top of the immutable image (Igalia blog). SteamOS 3.6.19 added allowlist-based migration: "Modified files in /etc are now migrated to new OS versions based on a whitelist" and "Additional whitelist entries can be added via config fragments ... See /etc/atomic-update.conf.d/example-additional-keep-list.conf" (SteamOS 3.6.19 release notes). The repository already prints this caveat for the optional BlueZ drop-in and names `/etc/atomic-update.conf.d/` (`README.md:333-340`, `daemon/src/setup.rs:87-95`). Whether the default keep list already covers `bluetooth.service.d/override.conf` is unverified on device; community notes disagree on pattern coverage, so the GUI keeps the existing guidance unchanged.

### Launcher entries under `$HOME`

User desktop entries belong in `~/.local/share/applications`, require at least `Type=Application`, `Name=`, and `Exec=`, and are indexed by the KDE launcher (ArchWiki Desktop entries; KDE desktop file documentation). The repository already writes a temporary hidden desktop entry in that directory for the `ms-app://` sign-in handler, quotes the executable path, sets `Terminal=false`, and calls `update-desktop-database` when available (`daemon/src/auth/browser.rs:164-182`, `daemon/src/auth/browser.rs:185-194`, `daemon/src/auth/browser.rs:256-270`). The same directory and refresh path fit the Seuil Setup launcher.

### Existing `install.sh --from-release` behavior

`install.sh` targets `${HOME}/.local/bin/seuil` (`install.sh:8-9`). With `--from-release` it downloads `seuil-x86_64-unknown-linux-gnu.tar.gz` and its `.sha256` over HTTPS, verifies with `sha256sum -c`, extracts only the `seuil` member, installs through `${BIN}.new`, and renames into place (`install.sh:26-89`). Failure paths remove temporary files and refuse to leave a partial executable (`install.sh:40-67`, `install.sh:80-83`). It requires only `curl`, `tar`, `sha256sum`, `install`, and `mktemp`; it runs no compiler or package manager (`install.sh:92-103`). After install it prints `seuil setup` and `seuil doctor` as next steps (`install.sh:87-89`), which is the natural place to point at the GUI or install the launcher entry.

Scratch behavior to note: the download temp directory comes from `mktemp -d` (`install.sh:39`) and the staging directory sits under `~/.local/bin` (`install.sh:70`). `/tmp` is not persistent install state, but the bootstrap and installer should set `TMPDIR` to `${XDG_CACHE_HOME:-$HOME/.cache}` or use an explicit cache directory so every written path stays under `$HOME`.

### Setup and doctor behavior the GUI must wrap

`seuil setup` (`daemon/src/main.rs:101-109`, `daemon/src/main.rs:438-443`) runs interactive enrollment when credentials are absent or `--reauth` is passed, lists paired BlueZ devices, reads two list numbers from stdin, writes `config.toml` with mode 0600 in a 0700 directory through atomic rename, reloads and enables the user unit, restarts it, reports optional-tool warnings, and prints the BlueZ drop-in guidance (`daemon/src/setup.rs:166-237`, `daemon/src/setup.rs:220-233`, `daemon/src/setup.rs:315-337`, `daemon/src/setup.rs:340-350`, `daemon/src/setup.rs:483-560`). Interactive prompts are plain English text on stdout with stdin reads (`daemon/src/setup.rs:201-213`, `daemon/src/setup.rs:315-336`).

Sign-in opens the browser through `xdg-open`, registers a temporary `ms-app://` handler in `~/.local/share/applications`, listens on a Unix socket, and accepts either the browser callback or a pasted URL line on stdin (`daemon/src/auth/mod.rs:732-780`, `daemon/src/auth/browser.rs:79-108`). The paste path exists because browsers may cache protocol handlers or fail to hand off `ms-app://`; the README documents the DevTools console copy step (`README.md:240-266`). Setup already states that Desktop Mode is required because sign-in opens a browser (`daemon/src/setup.rs:173-176`, `README.md:314-321`).

BlueZ drop-in behavior: setup resolves `bluetoothd`, writes its content copy to `~/.config/seuil/bluetooth-override.conf`, and prints the exact `sudo install -Dm644 ... /etc/systemd/system/bluetooth.service.d/override.conf`, `sudo systemctl daemon-reload`, and `sudo systemctl restart bluetooth` commands with the allowlist caveat (`daemon/src/setup.rs:63-107`, `daemon/src/setup.rs:428-446`). Only `--install-bluez-dropin` executes those commands through `sudo` (`daemon/src/setup.rs:448-478`). Doctor is read-only, prints one line per check, and returns 0, 1, or 2 (`daemon/src/doctor.rs:95-151`; `README.md:342-359`; `docs/requirements/FR-NFR-seuil-steamos-hardening.md:26-32`).

## 2. Stock Desktop Mode runtimes and available tools

| Runtime or tool | Stock evidence | Confidence and caveats |
|---|---|---|
| `kdialog` | Listed in a community SteamOS package snapshot (`randombk/steamos-teardown` `packages.md:285`); KDE Plasma tool; Decky-era KDE presets depend on it | High for KDE SteamOS 3.x. Present on stock KDE images and described as installed out of the box in SteamOS issue #1039. |
| `zenity` | `zenity-gtk3` 3.44.2-2 reported installed on SteamOS 3.6.24 (NonSteamLaunchers issue #639); `zenity-light` in the package snapshot (`packages.md:988`) | Present, but SteamOS 3.6 reporting includes option and keyboard-input quirks (issues #639, #1039). Use as fallback only when `kdialog` is absent. |
| GTK 3 / GTKmm | `gtk3` (`packages.md:209`), `gtkmm3` (`packages.md:210`) | Present. Linking a new Rust GUI to GTK would add runtime shared libraries outside the current release `ldd` allowlist (`.github/workflows/release.yml:64`). |
| Qt / Plasma | Snapshot shows Plasma 5 era (`qt5-base` at `packages.md:814`, `plasma-desktop` at `packages.md:734`); current releases ship Plasma 6.2.5 on 3.7 and 6.4.3 on 3.8 (SteamOS release notes) | Present. Version drift makes a compiled Qt GUI a moving target across updates. |
| Python 3 | `python` (`packages.md:771`), `python-gobject` (`packages.md:787`), `tcl` (`packages.md:901`), `tk` (`packages.md:905`) in the older community snapshot | The snapshot is Plasma 5 era and current 3.6 to 3.9 image contents were not directly verified here. Arch packages Python without requiring `tk` by default, so Tkinter availability depends on the image layout. Avoid making the GUI depend on Python or Tkinter. |
| `xdg-utils` | `xdg-utils` in snapshot (`packages.md:961`) | Used by existing sign-in code; the code already degrades with a warning and fallback when `xdg-mime` is missing (`daemon/src/auth/browser.rs:217-223`). |
| `desktop-file-utils` | `desktop-file-utils` (`packages.md:110`) | Provides `update-desktop-database`; existing code treats its absence as non-fatal. |
| Dolphin, Konsole, Discover, Bluetooth settings | `dolphin` (`packages.md:121`), `konsole` (`packages.md:319`), `discover` (`packages.md:116`), `bluedevil` (`packages.md:62`) | Present for file management, terminal handoff for sudo prompts, Flatpak app install, and GUI pairing. |
| Browser | Firefox is not in the OS image; the panel icon prompts installation of the Flatpak through Discover (Steam Deck news, 2022-08-02; Steam support FAQ) | A fresh Deck needs one GUI Flatpak install before downloading a release asset. Flatpak browser interaction with the custom `ms-app://` handler is unverified; keep the existing paste-URL path. |

Package-list caveat: the `steamos-teardown` list reflects an older SteamOS 3 snapshot (Qt 5 and Plasma 5 packages). Treat specific Python/Tk presence as version-dependent, and rely on `kdialog`/`zenity` plus the existing Rust binary, which are corroborated by later issue reports and KDE packaging.

## 3. Runtime and packaging options evaluated

| Option | Downloads needed | Fit with settled rules | Decision |
|---|---|---|---|
| Rust `seuil gui` using `kdialog`, `zenity` fallback | None beyond the existing binary | Adds no shared-library dependency to the release artifact, keeps glibc 2.31 baseline and current linkage gate (`.github/workflows/release.yml:59-67`), works in Desktop Mode, no root, no package manager | Chosen |
| New compiled GTK or Qt GUI | None, but links system GTK/Qt | Requires expanding the release `ldd` allowlist and matching library ABIs across Plasma 5 to 6 updates | Rejected |
| AppImage bundle | One extra artifact | SteamOS reports missing `libfuse.so.2` for many AppImages and SteamOS issue #2391 proposes dropping FUSE 2; type-2-runtime AppImages can avoid FUSE per AppImage docs | Rejected as unnecessary; the tarball already handles delivery |
| Python with PyGObject or Tkinter | Depends on image packages; current presence unverified | Ties the GUI to Python ABI and optional Tk/GI modules, adds credential-adjacent runtime code, and duplicates the Rust tool's process model | Rejected |
| Flatpak GUI | Uses Discover/Flatpak | Flatpak is a package manager path, and the settled rule excludes package-manager installs for Seuil | Rejected |
| Shell script only wrapping `zenity`/`kdialog` | None | Simpler, but parsing CLI prompts and handling JSON in shell increases injection and test burden; a Rust subcommand reuses existing parsing and tests | Rejected in favor of Rust subcommand |

Using `kdialog` as a subprocess has a concrete benefit: the release job's direct `NEEDED` allowlist stays exactly glibc, libgcc, and libdbus (`.github/workflows/release.yml:64`), so the existing artifact still loads on SteamOS without new libraries.

## 4. No-terminal bootstrap options and trust

### Option A: release `.desktop` bootstrap downloaded from the release page

This follows the Decky installer pattern: the user opens a browser, downloads `seuil-setup.desktop`, double-clicks it in Dolphin, and KDE asks to execute it (Deckbrew install guide; Decky installer desktop file). For Seuil the desktop entry can run `bash -c` with `Terminal=false`, download a pinned-tag `install.sh`, run `install.sh --from-release`, and exec `~/.local/bin/seuil gui`. Failure text can be shown with `kdialog --error` because `kdialog` is present.

Risks and evidence:

- Browsers rename downloads: Deckbrew documents Firefox saving `decky_installer.desktop.download` and requiring a rename before running. Our instructions must include the rename step, which is a GUI file-manager action rather than terminal typing.
- KDE shows an Execute confirmation for untrusted desktop files; Decky users press Execute/Continue (GamingOnLinux Decky guide). This is the expected trust prompt.
- `.desktop` `Exec` quoting is fragile. Decky's desktop file drew `desktop-file-validate` errors about reserved characters in unquoted form (decky-installer issue #34). Our design must keep the Exec command short, quote it per the desktop entry spec, and validate it in CI with `desktop-file-validate` (from `desktop-file-utils`, present at `packages.md:110`). Use `mktemp -d` under `$HOME/.cache`, never a predictable `/tmp` filename.
- Trust anchor: the downloaded `.desktop` executes GitHub-hosted script and artifact over HTTPS, pins a release tag through `SEUIL_VERSION`, and relies on the release `.sha256` sidecar. The checksum detects corrupted or truncated downloads; it does not protect against a compromised release account because both artifact and checksum come from the same GitHub release. The release currently publishes no GPG or minisign signature (`install.sh:26-89`, `.github/workflows/release.yml:70-96`). State this plainly in user docs rather than implying checksum means trusted authorship.

### Option B: single copy-paste command into Konsole

`mkdir -p "$HOME/.cache" && curl -fsSL <pinned install.sh URL> -o "$HOME/.cache/seuil-install.sh" && TMPDIR="$HOME/.cache" bash "$HOME/.cache/seuil-install.sh" --from-release && "$HOME/.local/bin/seuil" gui` is one paste into Konsole and keeps its script, package extraction, and staging under `$HOME`. It still uses a terminal window, but it satisfies "no terminal typing" as understood in the prompt's bootstrap allowance and serves as fallback when the desktop entry is blocked or malformed.

### Option C: direct release asset tar.gz download in browser

The user can download the `.tar.gz` from GitHub in Firefox and extract it with Dolphin or Ark into `~/.local/bin`, then double-click `seuil gui` if executable bits survive extraction. This depends on Dolphin archive handling, loses the checksum verification step, and sets executable permissions unreliably. Keep it documented only as manual recovery, not the primary path.

### Bootstrap prerequisite: a browser may need one GUI install

The SteamOS image carries a Firefox panel icon that opens Discover and installs the Flatpak (`Steam Deck news, 2022-08-02`). That is a GUI click, not terminal typing. A fresh Deck with no browser needs this first, or the user can use another installed browser. The bootstrap instructions should name this step so users are not stranded.

## 5. Decky Loader evaluation and deferral

Decky Loader is a Steam Deck plugin loader that lives in the Gaming Mode Quick Access Menu; plugins use a React/TypeScript UI and Python backend over the loader's bridge, and the loader injects into Steam through CEF remote debugging (decky-loader GitHub README; Deckbrew installation wiki).

Its install footprint conflicts with the settled Seuil rules:

- The CLI installer requires root with `[ "$UID" -eq 0 ] || exec sudo "$0" -s -- "$@"` and checks for `jq` (decky-installer `cli/install.sh:5`, `:18-22`).
- It creates `~/homebrew` and touches `~/.steam/steam/.cef-enable-remote-debugging` (`install.sh:46-52`), then copies a system unit to `/etc/systemd/system/plugin_loader.service` and runs `systemctl daemon-reload/start/enable` as root (`install.sh:190-222`).
- The installed systemd service runs `User=root` and executes `${HOMEBREW_FOLDER}/services/PluginLoader` (decky-loader `dist/plugin_loader-release.service`). The installer also repairs ownership with `chown` (`cli/install.sh:224-227`).
- The GUI installer is a `.desktop` that launches a script with `Terminal=true` and prompts for the admin password, or temporarily sets one to `Decky!` (decky-installer desktop file; Deckbrew install page).
- It only operates in Gaming Mode for its plugin UI (Deckbrew wiki), while Seuil's interactive setup and Samsung sign-in require Desktop Mode and a browser (`README.md:320`, `daemon/src/setup.rs:173-176`).

Recommendation: defer Decky Loader and keep it out of the build scope. A Seuil plugin there would require root installation of Decky itself, contradicting the no-root and `$HOME`-only rules. Even if a user already runs Decky, a plugin should be limited to install/status/service control and config edits that need no browser sign-in; interactive setup and sign-in stay in Desktop Mode. Do not add a Decky dependency to install or docs as a required path.

## 6. GUI-to-CLI contract comparison

| Contract | How it works | Strengths | Weaknesses | Verdict |
|---|---|---|---|---|
| (a) GUI drives interactive `seuil setup` through a pseudo-terminal | Spawn `seuil setup` under a PTY, match English prompts, send list numbers and pasted URLs | No CLI changes; reuses current flow | Couples the GUI to exact prompt text and terminal behavior (`daemon/src/setup.rs:201-213`, `:315-336`; `daemon/src/auth/mod.rs:741-751`). Prompt wording changes break the GUI; detecting "waiting for callback" competes with logs and ANSI output; hard to test deterministically | Reject |
| (b) Add non-interactive JSON commands to `seuil` | `seuil setup` gains machine-readable modes; `seuil doctor --json`; GUI spawns `seuil` with `Command::new` and no shell | One implementation of credentials, atomic writes, permissions, systemd, and redaction; stable schema for tests; no prompt parsing; uses existing argv/stdin channels; `serde_json` is already a dependency (`daemon/Cargo.toml`) | Requires explicit CLI design and schema stability tests; adds a few subcommand flags | Chosen |
| (c) GUI reimplements setup | GUI writes config, credentials, unit, and calls systemd itself | No CLI changes | Duplicates credential envelope handling, atomic write rules, systemd quoting, drop-in resolution, and redaction; two code paths drift and widen security surface | Reject |

### Chosen contract (for spec approval before build)

The GUI calls the same binary through `std::process::Command` with argument vectors, never a shell. Proposed surface:

1. `seuil setup --devices --json` (read-only). Prints one JSON object: `{"adapter":"hci0","devices":[{"address":"AA:BB:CC:DD:EE:FF","name":"...","role":"phone|buds|device"}]}`. Reuses the paired-device listing and `Role` classification in `daemon/src/setup.rs:123-163` and `:278-311`. Empty list returns exit 0 with an empty array and a GUI instruction to pair devices; BlueZ failure returns non-zero with a redacted message on stderr.
2. `seuil setup --enroll [--reauth] --json`. Runs the existing Samsung enrollment flow (`daemon/src/setup.rs:240-267`) and emits newline-delimited JSON events on stdout: `{"event":"browser_started"}`, `{"event":"waiting_callback"}`, `{"event":"enrolled"}`. The callback URL arrives from the existing `seuil auth-callback <URL>` socket path or as one line on stdin (`daemon/src/auth/browser.rs:48-72`, `daemon/src/auth/mod.rs:732-780`). Tokens, account keys, and secrets never appear in events (`docs/requirements/FR-NFR-seuil-steamos-hardening.md:46`).
3. `seuil setup --apply --phone <MAC> --buds <MAC> [--adapter <name>] [--install-bluez-dropin] --json`. Requires existing valid credentials, validates that both MAC addresses parse and differ (same check as `daemon/src/setup.rs:214-216`), writes `config.toml` atomically with mode 0600 in a 0700 directory, writes the user unit using the running executable path, runs `systemctl --user daemon-reload`, `enable`, and `restart` (`daemon/src/setup.rs:220-233`, `:340-357`), and prints a JSON result containing the config path, unit path, service status, drop-in copy path, guidance text, and the exact privileged command. Without `--install-bluez-dropin` it never invokes `sudo`. With the flag it calls the existing function and `sudo` path unchanged (`daemon/src/setup.rs:428-480`).
4. `seuil doctor --json`. Prints a JSON array of `{"blocking":bool,"name":string,"status":"pass|info|warn|fail","detail":string}` built from the existing `CheckLine` values (`daemon/src/doctor.rs:38-47`, `:95-129`), preserving exit codes 0, 1, and 2. Internal errors exit 2 as today.
5. `seuil gui`. Desktop Mode dialog wizard. It also ensures `~/.local/share/applications/seuil-setup.desktop` exists for repeat launches (under `$HOME`), using atomic write and `update-desktop-database` when available.

`seuil setup` without these flags stays interactive and unchanged. `seuil doctor` without `--json` keeps its current one-line text output.

## 7. Recommended design

### Files and paths

| Path | Owner | Contents |
|---|---|---|
| `~/.local/bin/seuil` | Existing installer | Existing binary, now with `gui` subcommand and JSON modes |
| `~/.local/share/applications/seuil-setup.desktop` | `seuil gui` self-install or bootstrap | Launcher entry: `Type=Application`, `Name=Seuil Setup`, absolute quoted `Exec=<exe> gui`, `Terminal=false`, `Icon=bluetooth`, `Categories=Utility;Settings;` |
| `~/.config/seuil/config.toml` | `setup --apply` via existing code | Phone and Buds addresses, mode 0600 |
| `~/.config/seuil/credentials.json`, `credentials.key` | Existing enrollment | Encrypted Samsung enrollment |
| `~/.config/seuil/bluetooth-override.conf` | Existing setup | Printed drop-in content |
| `~/.config/systemd/user/seuil.service` | Existing setup | User unit, unchanged behavior |
| `${XDG_CACHE_HOME:-$HOME/.cache}/seuil/` | Bootstrap and GUI | Temporary download and dialog text files, cleaned on exit; no `/tmp` fixed names |
| `~/.local/share/applications/seuil-auth.desktop` | Existing sign-in registration | Temporary `ms-app://` handler, removed after enrollment (`daemon/src/auth/browser.rs:66-72`) |

Runtime sockets stay where the existing code puts them: `$XDG_RUNTIME_DIR/seuil-auth.sock` when set, otherwise the config directory (`daemon/src/auth/browser.rs:37-45`).

### Install flow with no terminal typing

1. User switches to Desktop Mode (`README.md:291`).
2. If no browser is installed, click the Firefox icon and install the Flatpak through Discover (Steam Deck news, 2022-08-02). This is a GUI install outside Seuil.
3. Open the pinned GitHub release page and download `seuil-setup.desktop`. Rename `seuil-setup.desktop.download` back to `seuil-setup.desktop` in Dolphin if the browser appended `.download`.
4. Double-click the file in Dolphin and confirm Execute. The desktop entry uses a quoted `sh -c` command with `Terminal=false`: create a `mktemp -d` directory under `$HOME/.cache`, download the matching `install.sh` over HTTPS with failure handling, run `install.sh --from-release` with `TMPDIR` set under `$HOME/.cache`, and on success execute `$HOME/.local/bin/seuil gui`. On failure run `kdialog --error` with the captured error and exit non-zero.
5. `install.sh` verifies the artifact checksum and atomically installs `~/.local/bin/seuil` (`install.sh:52-89`). The GUI starts immediately, opens a `kdialog` main menu, and writes the launcher entry.
6. Fallback: paste the single command from section 4 Option B into Konsole.

The release workflow needs to publish `install.sh` and `seuil-setup.desktop` beside the existing tarball and `.sha256`, or the desktop entry must point at the pinned raw `install.sh` URL for the same tag. Pin the tag in the asset URL; avoid `master` for the desktop asset.

### GUI flow and sign-in handoff

Use `kdialog` carefully: pass texts through temporary files under the cache directory for `--textbox` where possible, and always invoke with argv-only `Command::new("kdialog")`; never interpolate device names, error messages, or URLs into a shell command. Device names are already stripped of control characters (`daemon/src/setup.rs:269-275`), and callback input is normalized by `normalize_callback_input` (`daemon/src/auth/mod.rs:1187-1205`).

1. Main menu: "Set up Seuil", "Run doctor", "Re-authorize Samsung account", "Optional BlueZ mode", "Quit".
2. Enrollment when credentials are missing or re-auth was requested: spawn `seuil setup --enroll --json`, read event lines, and on `browser_started` show a dialog explaining the browser window. When `waiting_callback` arrives, open a `kdialog --inputbox` dialog that gives the existing instructions: choose Open if the browser asks for "Seuil Auth Callback", otherwise open the browser console (`Ctrl+Shift+K` in Firefox, `Ctrl+Shift+J` in Chrome/Chromium), copy the `ms-app://` URL or whole console line, paste it, and press OK. Write the pasted line to the child's stdin. The existing `normalize_callback_input` strips quotes and extracts the URL (`daemon/src/auth/mod.rs:1187-1205`). Do not log or persist the pasted URL. The input box shows the text while editing, matching terminal paste behavior; document that the browser automatic handoff is preferred. If the child reports timeout or cancellation, show an error with Retry or Cancel. A Flatpak browser may fail to deliver custom schemes to the host handler; the paste path covers that unverified case, and the README already documents why (`README.md:268-271`).
3. Device selection: call `seuil setup --devices --json`. If the list is empty, show `kdialog --msgbox` telling the user to pair both devices in KDE Plasma's Bluetooth settings (or with `bluetoothctl`, which remains documented at `README.md:280`), then offer Refresh. Otherwise show two `kdialog --menu` dialogs with role-labelled devices, preselecting the first `phone` and first `buds` entries. Reject the same address for both and re-prompt, matching `daemon/src/setup.rs:214-216`. The GUI treats device names as untrusted display data only.
4. Apply: call `seuil setup --apply --phone ... --buds ... --json`. On success show the returned paths and service state. On failure show the redacted error text and offer Retry, Run doctor, or Cancel.
5. Doctor: call `seuil doctor --json`, render one line per check in a scrollable `kdialog --textbox` with pass, warn, and fail markers, and show the exit status interpretation from the existing contract (0 pass, 1 blocking failure, 2 internal error; `README.md:348-359`). Offer Run doctor again and Back. This satisfies running doctor from the GUI and showing whether it passes.

### BlueZ drop-in consent and no new elevation

After apply, show the exact guidance text returned by `--apply --json`, including drop-in content, the three `sudo` commands, and the SteamOS allowlist caveat (`daemon/src/setup.rs:63-107`). Default action writes nothing under `/etc`, matching `docs/requirements/FR-NFR-seuil-steamos-hardening.md:30`, `:161-177` and `specs/spec-steamos-deck-support.md:95-116`.

For users who want the optional carrier modes, present a confirmation dialog that names `/etc/systemd/system/bluetooth.service.d/override.conf` and explains that `sudo` will ask for the admin password and restart Bluetooth. On explicit confirmation, open Konsole (`konsole -e`) running the existing flag path, for example `~/.local/bin/seuil setup --apply --phone ... --buds ... --install-bluez-dropin`. Reusing the existing flag preserves the settled policy and `sudo` call at `daemon/src/setup.rs:448-478`; opening Konsole gives `sudo` a TTY for its password prompt without adding pkexec, polkit rules, or a password-capturing helper. The GUI itself must not read or store an admin password. A second option shows the exact command text for manual execution. After return, rerun doctor and display the advisory experimental line.

### Failure handling

| Failure | Required GUI and bootstrap behavior |
|---|---|
| Browser or asset download unavailable | Bootstrap shows `kdialog --error` with the failed URL stage and exits non-zero; no `~/.local/bin/seuil` partial file is left (`install.sh:40-67`, `:80-83`) |
| Checksum mismatch | `install.sh` prints the clear error and exits non-zero; bootstrap surfaces the message with `kdialog --error` |
| Missing bootstrap tools | `install.sh` reports missing `curl`, `tar`, `sha256sum`, `install`, or `mktemp` (`install.sh:92-101`); GUI bootstrap shows that list |
| `kdialog` missing | Fall back to `zenity`; if both missing, print the error to stderr and exit non-zero. Both ship on stock SteamOS, so this is a broken-image path |
| No paired devices | Show pairing guidance and Refresh; no config write |
| Same device selected twice | Re-prompt; no write |
| Enrollment timeout or cancellation | Terminate the child, remove the temporary handler and socket through existing cleanup (`daemon/src/auth/browser.rs:66-72`, `:132-160`), and show Retry or Cancel |
| `systemctl --user` failure | Surface the exact failing command and exit code (`daemon/src/setup.rs:562-571`); previous config files stay intact because writes are atomic |
| Drop-in write or sudo failure | Show the existing error naming the failed command and state that nothing was written under `/etc` (`daemon/src/setup.rs:448-477`); doctor remains available |
| Doctor blocking failure | Show the failing lines with their printed next actions; exit status 1; offer re-run |
| User cancels | Close remaining dialogs, leave completed atomic writes in place, report what was completed; do not start more commands |

### Security rules for the GUI layer

- No shell interpolation for GUI actions: all subprocess calls use `Command::new` with argument arrays (`kdialog`, `zenity`, `seuil`, `konsole`, `xdg-open` via existing code).
- Write dialog text and temporary files under the cache directory with owner-only or 0600 permissions; clean them on drop and on error.
- No secrets in dialogs, JSON events, or logs: reuse existing redaction and never print credentials, tokens, account keys, or callback URLs through tracing; keep FR-021 (`docs/requirements/FR-NFR-seuil-steamos-hardening.md:46`).
- No writes outside `$HOME` except the explicitly consented, existing privileged drop-in path. No package manager, no `steamos-readonly` change, no root service.
- Enforce gateway mode: the GUI refuses interactive setup and sign-in phases when not in a graphical desktop session (for example no `DISPLAY`/`WAYLAND_DISPLAY`), matching settled Desktop Mode scope, and does not add any Gaming Mode or Decky feature.

## 8. Test strategy

- CLI contract tests as black-box process tests like existing `daemon/tests/install_test.rs` and `daemon/tests/doctor_test.rs`: run built `seuil` with isolated `HOME` and `XDG_CONFIG_HOME` (config honors `XDG_CONFIG_HOME` at `daemon/src/config.rs:191-203`).
  - `setup --devices --json` schema and empty-list behavior; unit tests for role classification and JSON serialization from constructed `PairedDevice` values.
  - `setup --apply --json` with fake `systemctl` and `sudo` scripts on `PATH` in a temporary directory: assert config mode 0600, directory mode 0700, unit path and ExecStart quoting, exact systemctl arguments, absence of `sudo` calls without `--install-bluez-dropin`, and exact `sudo install` ordering with the flag. Assert stderr and stdout contain no credential material.
  - Rejection tests for malformed MACs, identical phone and Buds addresses, missing credentials, and missing paired devices, each asserting no files were modified.
  - `setup --enroll --json` event stream tests with a fake browser opener and a synthetic stdin callback line; assert quote stripping, console-line extraction, no secret fields, timeout, and cancellation cleanup. Keep tests hermetic; no live Samsung sign-in.
  - `doctor --json` schema and exit-code tests extending existing doctor tests; assert all-pass, blocking-failure, and internal-error serialization paths preserve 0, 1, and 2.
- GUI logic tests: separate the state machine from dialog execution behind a dialog-backend trait (or function returning dialog requests). Drive scripted responses for enrollment events, paste prompt, device pick and duplicate rejection, apply error, doctor pass/fail, drop-in default no-write, and explicit consent handoff. Assert the command builder passes arguments without shell parsing and that hostile device names or downloaded text never become extra command options.
- Desktop entry and bootstrap validation: run `desktop-file-validate` on `seuil-setup.desktop` in CI (tool from `desktop-file-utils`), `bash -n` on any bootstrap shell script, and a hermetic bootstrap test with fake `curl`/`bash` on a temporary `PATH` verifying `TMPDIR` and scratch paths stay under the fake `$HOME` and failures exit non-zero. Reuse the existing `install.sh --from-release` failure test (`daemon/tests/install_test.rs:37-65`).
- Manual SteamOS gate, unverified here: fresh Deck Desktop Mode walkthrough from browser download to `seuil doctor` exit 0, including renaming the downloaded desktop file, browser console paste, KDE sudo prompt in Konsole for the optional drop-in, and a Gaming Mode to Desktop Mode round trip. Record as pending until run on hardware or a SteamOS VM.

## 9. Assumptions and unverified items

- Current SteamOS 3.7 to 3.9 images were not inspected directly. `kdialog`, `zenity`, `xdg-utils`, and `desktop-file-utils` presence is inferred from a community package snapshot plus newer Decky/SteamOS issue reports, not from a live image of the current release.
- Flatpak Firefox handing a custom `ms-app://` URI to a host desktop entry is unverified. The GUI must keep the console paste path regardless.
- Whether the default SteamOS `/etc` keep list already covers `systemd/system/bluetooth.service.d/override.conf` is unverified. Keep the current allowlist instruction in the GUI text and do not promise persistence without the `/etc/atomic-update.conf.d/` entry.
- `kdialog --inputbox` echoes pasted text while editing. That matches terminal paste but leaves the callback URL visible on screen briefly; automatic browser handoff remains the preferred path.
- KDE Bluetooth settings pairing for a Samsung phone and Galaxy Buds is the GUI pairing route, but this research did not test it on SteamOS. Keep `bluetoothctl` documented as the fallback.
- Release signing is absent today. HTTPS GitHub delivery plus checksum protects transfer integrity, not account compromise.
- No timing, latency, or hardware behavior was tested. Physical Steam Deck verification remains pending.

## Sources

Repository evidence:
- `README.md:283-360`, `README.md:240-280`, `README.md:449-458`
- `install.sh:8-103`, `install.sh:125-167`
- `daemon/src/setup.rs:25-107`, `:123-163`, `:166-237`, `:240-357`, `:428-571`
- `daemon/src/main.rs:98-120`, `:438-447`
- `daemon/src/auth/mod.rs:732-780`, `:1187-1205`
- `daemon/src/auth/browser.rs:22-45`, `:48-108`, `:132-194`, `:256-270`
- `daemon/src/doctor.rs:1-9`, `:38-47`, `:95-151`
- `daemon/src/config.rs:191-203`
- `docs/decisions/003-steamos-deck-support.md:17-112`, `:118-148`
- `DECISIONS.md:119-127`
- `specs/spec-steamos-deck-support.md:41-116`
- `docs/requirements/FR-NFR-seuil-steamos-hardening.md:26-32`, `:46`, `:161-177`
- `.github/workflows/release.yml:20-22`, `:48-77`, `:96`
- `daemon/Cargo.toml` (serde_json dependency)

External sources:
- SteamOS 3.6.19 Stable Release notes: https://steamcommunity.com/games/1675200/announcements/detail/4676514574283544995
- SteamOS 3.7.0 Preview release notes (Plasma 6.2.5): https://steamcommunity.com/games/1675200/announcements/detail/529841158837240757
- SteamOS 3.8 Steam News (Plasma 6.4.3, Wayland default): https://store.steampowered.com/news/app/1675200/view/697641379212298072
- Igalia, "Keeping your system-wide configuration files intact after updating SteamOS": https://blogs.igalia.com/berto/2025/02/05/keeping-your-system-wide-configuration-files-intact-after-updating-steamos
- Collabora, "SteamOS 3.6: How the Steam Deck atomic updates are improving": https://www.collabora.com/news-and-blog/news-and-events/steamos-3-6-how-the-steam-deck-atomic-updates-are-improving.html
- Steam Support, "Steam Deck and Steam Machine Desktop: FAQ": https://help.steampowered.com/en/faqs/view/671A-4453-E8D2-323C
- Steam Deck news, 2022-08-02 (Firefox as Flatpak via Discover): https://www.steamdeck.com/en/news?p=145&s=03
- SteamOS package snapshot (community): https://github.com/randombk/steamos-teardown/blob/master/docs/packages.md
- ValveSoftware/SteamOS issue #1039 (zenity and kdialog installed; kdialog accepts keyboard input): https://github.com/ValveSoftware/SteamOS/issues/1039
- NonSteamLaunchers issue #639 (zenity-gtk3 3.44.2-2 on SteamOS 3.6.24): https://github.com/moraroy/NonSteamLaunchers-On-Steam-Deck/issues/639
- ArchWiki Desktop entries: https://wiki.archlinux.org/title/Desktop_entries
- KDE desktop file documentation: https://develop.kde.org/docs/features/additional-features/desktop-file
- KDE kdialog scripting documentation: https://develop.kde.org/docs/administration/kdialog
- Decky Loader repository and service unit: https://github.com/SteamDeckHomebrew/decky-loader and https://raw.githubusercontent.com/SteamDeckHomebrew/decky-loader/main/dist/plugin_loader-release.service
- Decky installer scripts: https://github.com/SteamDeckHomebrew/decky-installer (gui/decky_installer.desktop, cli/install.sh)
- Deckbrew installation wiki: https://wiki.deckbrew.xyz/en/user-guide/install
- decky-installer issue #34 (desktop file Exec validation errors): https://github.com/SteamDeckHomebrew/decky-installer/issues/34
- GamingOnLinux Decky Loader guide: https://www.gamingonlinux.com/guides/view/how-to-set-up-decky-loader-on-steam-deck-steamos-for-easy-plugins
- ValveSoftware/steam-runtime issue #723 (AppImage libfuse.so.2 failure and extract-and-run workaround): https://github.com/ValveSoftware/steam-runtime/issues/723
- ValveSoftware/SteamOS issue #2391 (FUSE 2 removal discussion): https://github.com/ValveSoftware/SteamOS/issues/2391
- AppImage FUSE troubleshooting documentation: https://docs.appimage.org/user-guide/troubleshooting/fuse.html
- GamingOnLinux SteamOS software install guide (Flatpak/Flathub): https://www.gamingonlinux.com/guides/view/how-to-install-extra-software-apps-and-games-on-steamos-and-steam-deck
