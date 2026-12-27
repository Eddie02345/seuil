# Seuil

Pass Galaxy Buds audio between a Samsung phone and a Linux desktop without
touching either device. Seuil speaks Samsung's own Continuity protocol
(`com.samsung.android.mcfds`) over BLE and an L2CAP CoC, so the phone treats the
desktop as a real Continuity peer: the same handshake, the same Auto Switch
messages, the same silent handoff.

One name, one line: a *seuil* is the threshold of a doorway, the line a thing
crosses to change sides.

## How it works

```
        BLE 0x0075 advertisement                 L2CAP CoC (PSM from type-1 record)
phone <---------------------------> seuil <---------------------------------------> phone
        type 1 context + type 3 AD               AES-GCM handshake, then AES-CBC commands
```

1. **Advertisement.** Seuil broadcasts a Samsung manufacturer payload (company
   `0x0075`): header, rotating checksum, the account XOR seed, and an
   obfuscated LTV block. The 22-byte base payload carries the type-1 record
   with the LE CoC PSM. With connected Buds, the type-3 AD record adds the
   Buds' advertisement id and state flags, so the phone can map PSM owner to
   Buds and target a handoff, bringing the MCF payload to 26 bytes.

   Before registering, Seuil queries BlueZ-reported adapter advertising
   capabilities on the BlueZ-owned `org.bluez.LEAdvertisingManager1` interface
   and never submits a legacy payload over the 31-byte legacy advertising limit
   (24 bytes of manufacturer payload with the Flags AD present). The query
   requires `SupportedCapabilities` (`MaxAdvLen`, `MaxScnRspLen`): a missing,
   empty, or wrong-type field fails the query for both carriers and selects the
   base fallback. Optional `SupportedSecondaryChannels` is read separately and
   absence is resolved with `GetAll` on `org.bluez.LEAdvertisingManager1`. A
   successful property read keeps its returned value even when `GetAll` omits
   the key. `org.freedesktop.DBus.Error.UnknownProperty` or
   `org.freedesktop.DBus.Error.InvalidArgs` on that read becomes an empty list
   only when `GetAll` lacks the key; Seuil logs a redacted
   `advertisement.optional_property` warning naming the property, the D-Bus
   error name when present, and the `GetAll` key-presence result, keeps the
   query successful, and evaluates scan response independently. The capability
   query fails with the error name only when that read returned
   `UnknownProperty` or `InvalidArgs` and `GetAll` contains the key, when that
   read returned another error name, when `GetAll` fails with a named error, or
   when a separate property read on another property fails with its error name.
   Seuil never parses D-Bus error message text. After a successful query, an
   absent carrier-specific optional confirmation input such as
   `SupportedSecondaryChannels` leaves only that carrier unconfirmed.

   Extended advertising carries the full 26-byte payload with Flags AD in a
   33-byte packet (3-byte Flags AD, 4-byte manufacturer AD header, 26-byte
   payload) and is available only when that packet fits within `MaxAdvLen`
   (exactly 33 bytes accepted, 32 bytes unavailable), `SupportedSecondaryChannels`
   is non-empty, the running bluetoothd version is at or above 5.83, and BlueZ
   experimental mode is enabled (`-E` or `--experimental` on the bluetoothd
   process). The scan-response carrier has an empty primary `ManufacturerData`
   map and places the complete 26-byte Samsung MCF payload in scan-response
   manufacturer data. The complete AD entry is 30 bytes (4-byte header plus
   26-byte payload), requiring `SupportedCapabilities.MaxScnRspLen >= 30`,
   bluetoothd 5.83 or later, and BlueZ experimental mode. HCI and Samsung MCFDS
   behavior were verified only on Fedora Workstation 45 / BlueZ 5.88 / QCA9377 /
   Galaxy S23 Ultra SM-S918B (Android 17/API 37, MCFDS 4.6.12.16) / Galaxy
   Buds3 Pro. Raw Android scan callback bytes were not independently captured.

   Seuil resolves the running bluetoothd version from the `org.bluez` bus-name
   PID returned by `org.freedesktop.DBus.GetConnectionUnixProcessID` on
   `/org/freedesktop/DBus`, then probes candidate executables with `--version`
   in order: the `/proc/<pid>/exe` readlink target, an absolute
   `/proc/<pid>/cmdline` argv[0], the known paths
   `/usr/libexec/bluetooth/bluetoothd`, `/usr/lib/bluetooth/bluetoothd`, and
   `/usr/sbin/bluetoothd`, then the directories in the process environment
   `PATH`. It parses numeric major and minor components from `--version` stdout
   and compares them numerically against 5.83. Candidates that are
   inaccessible, fail, time out, or yield unparseable output are skipped, and
   the first candidate with a parseable version wins. Only after every
   candidate fails does Seuil log a redacted `advertisement.version_probe`
   warning with the reason, PID lookup outcome, attempted candidate stages, and
   parse outcome, and treats the version as unknown so experimental carriers
   stay unconfirmed. When the PID lookup fails, Seuil skips both `/proc/<pid>`
   candidates, continues with the known-path and `PATH` candidates, and leaves
   BlueZ experimental mode unconfirmed because a config file value alone is not
   runtime confirmation; experimental carriers stay unconfirmed and the base
   fallback applies even when a known-path or `PATH` candidate yields a version
   at or above 5.83.

   BlueZ exposes no server-side D-Bus property that confirms client-side
   `ScanResponseManufacturerData` or `SecondaryChannel` support, Seuil does not
   probe `org.bluez.LEAdvertisement1`, and BlueZ 5.83 behavior of those
   experimental properties remains unverified. Missing
   `/usr/share/dbus-1/interfaces/org.bluez.LEAdvertisement1.xml` and
   `/usr/share/dbus-1/interfaces/bluez/org.bluez.LEAdvertisement1.xml` files
   are inconclusive evidence, not proof the properties are absent.

   Seuil tries carriers in order: BlueZ scan response, extended advertising,
   then the 22-byte base payload within legacy limits (29 bytes total) with a
   base-payload fallback warning. Scan response is preferred because the
   complete 26-byte envelope in a scan response is the path verified against
   Samsung MCFDS and a phone; extended advertising remains the next confirmed
   carrier, and the base fallback is reached when no confirmed carrier can carry
   the full 26-byte payload (including BlueZ experimental mode off or unknown
   bluetoothd version, capability query failure, or registration rejection
   after carrier-order advancement). The 22-byte base payload remains valid
   without experimental mode. Logs use the `advertisement.capability`,
   `advertisement.optional_property`, `advertisement.version_probe`,
   `advertisement.carrier.selected`, `advertisement.fallback`, and
   `advertisement.registration` records. Fields include `query_succeeded`,
   `error_name`, `max_adv_len`, `max_scn_rsp_len`, `optional_property_missing`,
   `optional_property_error_name`, `optional_property_get_all_key_present`,
   `property`, `get_all_key_present`, `bluetoothd_pid`, `bluetoothd_version`,
   `bluetoothd_candidate`, `candidate_stage`, `version_unavailable_reason`,
   `reason`, `pid_lookup`, `parse_outcome`, `attempted_stages`,
   `experimental_mode`, `carrier`, `full_payload`, `payload_bytes`,
   `required_bytes`, `limit_bytes`, and `budget`. Records carry no payload
   bytes, account data, or credentials. The byte budgets and carrier order are
   in [`docs/PROTOCOL_SPEC.md`](docs/PROTOCOL_SPEC.md) section 2.12.
2. **Channel.** The phone's `mcfds` app opens an LE Credit-Based CoC on that
   PSM. Seuil authenticates with the 3-message Samsung account handshake
   (AES-256-GCM AUTH_INITIATE / AUTH_INITIATE_REPLY / AUTH_REPLY, P-256 ECDH
   session key), then sends the Auto Switch ready event (`H=1, C=10, T=3`) and
   keeps the channel alive with a 15 s get-device-state query.
3. **Commands.** Auto Switch traffic uses handler 1: `BUDS_SWITCH` request
   (`C=1, T=1`) with the Buds address, advertisement id, and a reason byte
   (media or call); the phone answers `T=2` with a result. Seuil asks for the
   Buds when local playback starts, and releases them when the phone asks.
4. **Audio.** PipeWire stream activity (peak above the threshold across the
   200 ms window) drives the triggers; MPRIS playback status is a secondary
   signal and never triggers a handoff on its own. Notification/alert roles and
   the permanent `speech-dispatcher-dummy` stream are ignored. On a positive
   answer Seuil pulls the A2DP Sink profile through BlueZ; on a release it
   pauses MPRIS, drops A2DP/HFP, and answers the phone.

   In SteamOS Gaming Mode, a running Steam game's held playback stream stays
   active through silent menus, loading screens, and quiet moments instead of
   flapping to idle; a newly focused Gamescope game also re-asserts local
   activity. Game detection uses the PipeWire `Game` role, Steam game cgroups
   and `reaper SteamLaunch` process ancestry, and Gamescope focus atoms when
   the Gaming Mode session is present. The phone still arbitrates final
   ownership; a phone handoff request always releases the Buds.

   With several Seuil hosts on the same Samsung account, only the host that
   currently owns the Buds advertises to the phone. Non-owners stay silent so
   the phone sees one effective Auto Switch peer instead of competing
   advertisements. Advertisement state is replayed from the coordinator after a
   transport or advertiser restart, and a failed advertiser is retried with a
   bounded delay rather than silently disappearing.

The wire format, message ids, and field layouts are documented in
[`docs/PROTOCOL_SPEC.md`](docs/PROTOCOL_SPEC.md).

## Supported hardware

- **Phone:** any Samsung device running One UI with the Continuity / Auto Switch
  service (`com.samsung.android.mcfds`), signed into a Samsung account.
- **Buds:** any Auto-Switch-capable Galaxy Buds: Buds+, Buds Live, Buds Pro,
  Buds2, Buds2 Pro, Buds FE, Buds Core (SM-R410), Buds3, Buds3 Pro, Buds4 Pro.
- **Desktop:** Linux with BlueZ, PipeWire/PulseAudio, and a Bluetooth adapter
  that supports LE and A2DP.

## Requirements

| Distribution | Runtime packages | Build packages |
|---|---|---|
| Arch | `bluez bluez-utils dbus pipewire pipewire-pulse libpulse` | `base-devel rust` |
| Debian / Ubuntu | `bluez pipewire pipewire-bin pipewire-pulse playerctl libdbus-1-3` | `build-essential pkg-config libdbus-1-dev libssl-dev` |
| Fedora | `bluez bluez-deprecated pipewire pipewire-utils pipewire-pulseaudio playerctl dbus-libs` | `gcc pkg-config dbus-devel openssl-devel rust cargo` |

Runtime packages are enough for the prebuilt binaries. Source builds also need
the build packages; the per-distribution commands below include both.

BlueZ 5.83 or newer is the minimum runtime version.

`sdptool` is optional. It queries the phone's SDP records; without it, the
daemon skips that check and warns at startup. It ships in
`bluez-deprecated-tools` on Arch, `bluez` on Debian/Ubuntu, and
`bluez-deprecated` on Fedora. SteamOS bluez-utils ships no `sdptool`, and the
daemon runs without it. `pactl` and `parec` drive audio activity detection:
without them it degrades, and `seuil doctor` names the degraded source. They
ship together in `libpulse` on Arch and in `pulseaudio-utils` on Debian/Ubuntu
and Fedora. `playerctl` is optional for MPRIS control.

Seuil also needs the `bluer` crate's BlueZ backend, which is built from source
by Cargo.

## Installation

### Arch Linux

The Arch packaging lives in the AUR, community-maintained:
[seuil-git](https://aur.archlinux.org/packages/seuil-git) builds from this
repository's master branch.

```sh
paru -S seuil-git        # or: yay -S seuil-git
seuil setup
```

The portable prebuilt artifact also works on Arch without a package manager:
download the installer and run `bash install.sh --from-release`, which
installs into `~/.local/bin` (see the Steam Deck section for the full path).

### Debian / Ubuntu

Run these commands on recent Debian or Ubuntu (22.04+).

#### Prebuilt binary (no Rust toolchain)

```sh
sudo apt update && sudo apt install -y bluez pipewire pipewire-bin pipewire-pulse playerctl libdbus-1-3
mkdir -p ~/.local/bin
curl -fL https://github.com/Eddie02345/seuil/releases/latest/download/seuil-x86_64-unknown-linux-gnu.tar.gz | tar -xz -C ~/.local/bin
~/.local/bin/seuil setup
```

The same artifact is built on Debian 11 for glibc 2.31 and loads on current
distributions. `install.sh --from-release` automates the download, checksum
verification, and install; see the Steam Deck section for the full path.

#### Build from source via `./install.sh`

```sh
sudo apt update && sudo apt install -y build-essential pkg-config libdbus-1-dev libssl-dev bluez pipewire pipewire-bin pipewire-pulse playerctl curl
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
git clone https://github.com/Eddie02345/seuil.git
cd seuil
./install.sh
```

Installing Rust with `rustup` is recommended on Debian/Ubuntu: the distro
`cargo` package is often too old for current crates.

### Fedora

#### Prebuilt binary (no Rust toolchain)

```sh
sudo dnf install -y bluez bluez-deprecated pipewire pipewire-utils pipewire-pulseaudio playerctl dbus-libs
mkdir -p ~/.local/bin
curl -fL https://github.com/Eddie02345/seuil/releases/latest/download/seuil-x86_64-unknown-linux-gnu.tar.gz | tar -xz -C ~/.local/bin
~/.local/bin/seuil setup
```

#### Build from source via `./install.sh`

```sh
sudo dnf install -y gcc pkg-config dbus-devel openssl-devel rust cargo bluez bluez-deprecated pipewire pipewire-utils pipewire-pulseaudio playerctl
git clone https://github.com/Eddie02345/seuil.git
cd seuil
./install.sh
```

### First-run setup

The wizard (`seuil setup`, `seuil setup --reauth`):

1. enrolls the Samsung account (browser PKCE login and cloud certificate
   enrollment) when no credentials exist or `--reauth` is passed;
2. registers a temporary `ms-app://` handler, opens the sign-in page, and
   waits for the browser callback or a URL pasted into the terminal;
3. lists paired BlueZ devices with a likely role (phone or Buds) and asks for
   two list numbers. Press Enter to accept the default shown in brackets;
4. writes `~/.config/seuil/config.toml`, installs
   `~/.config/systemd/user/seuil.service`, reloads systemd, and enables and
   starts the service.

Setup accepts `--bt-address`, `--adapter`, and `--auth-server` before or after
the subcommand. `--debug` and `RUST_LOG` also apply to setup.

### Completing the Samsung Account sign-in on Linux

`seuil setup` registers Seuil as a temporary handler for Samsung's
`ms-app://` callback and opens the sign-in page in your default browser. After
you sign in:

- If the browser asks to open **Seuil Auth Callback**, choose **Open**. Seuil
  receives the callback over a local Unix socket and continues automatically.

If the browser stays on a loading spinner, or logs
`Prevented navigation to "ms-app://..." due to an unknown protocol`, it blocked
the redirect. The URL is still in the DevTools console:

1. Open the Console: `Ctrl + Shift + K` in Firefox or Zen,
   `Ctrl + Shift + J` in Chrome, Chromium, or Brave.
2. Find the `ms-app://s-1-15-2-...` entry. Copy the full URL or the whole
   console line.
3. Paste it into the terminal running `seuil setup` and press Enter.
   Surrounding quotes are fine. Do not paste it into the browser address bar.
4. If the code expired, restart `seuil setup --reauth` to generate a new one.

The temporary handler and socket are removed when sign-in finishes, fails, or
you press `Ctrl+C`. A browser that was already running can cache protocol
handlers, so the console paste path works even when the automatic handoff does
not.

If setup reports `could not read the address of hci0`, pass the adapter MAC
explicitly. The flag works before or after the subcommand:

```sh
seuil setup --bt-address XX:XX:XX:XX:XX:XX
```

Both devices must be paired in `bluetoothctl` first, and you need a Samsung
account.

## Steam Deck (SteamOS)

SteamOS keeps `/` read-only and replaces it on every OS update, so do not build
Seuil on the Deck. Install the prebuilt artifact into `$HOME`, run setup in
Desktop Mode, and verify with `seuil doctor`.

The default path uses the release bootstrap entry and the Desktop Mode GUI and
needs no terminal typing. Every default write stays under `$HOME`; the optional
BlueZ drop-in is the only possible write outside `$HOME`, after explicit
consent.

### Install and set up without a terminal (Desktop Mode)

A fresh Deck has no browser in the image and needs one GUI browser install
first: click the Firefox panel icon or open Discover and install Firefox
(Flatpak) from there. This is a GUI step outside Seuil.

1. Switch to Desktop Mode: Steam button > Power > Switch to Desktop.
2. Open the browser and download `seuil-setup-bootstrap.desktop` from the
   GitHub release page. Browsers may save it as
   `seuil-setup-bootstrap.desktop.download`; in Dolphin, rename it back to
   `seuil-setup-bootstrap.desktop`.
3. Double-click `seuil-setup-bootstrap.desktop` in Dolphin and choose Execute
   in the KDE prompt. The entry runs a fixed script with no terminal window: it
   creates scratch under `$HOME/.cache` (or `XDG_CACHE_HOME` when it is set
   inside `$HOME`), downloads the same tag's `install.sh`, runs
   `install.sh --from-release` with `TMPDIR` under `$HOME`, verifies the
   artifact checksum, installs `$HOME/.local/bin/seuil`, and starts
   `seuil gui`.
4. Follow the dialogs. `seuil gui` uses `kdialog` and falls back to `zenity`
   when `kdialog` is absent:
   - **Enrollment:** sign in to the Samsung account in the browser. If the
     browser does not hand the `ms-app://` callback back automatically, copy
     the URL or console line and paste it into the dialog; surrounding quotes
     are fine. Flatpak browsers are unverified for the `ms-app://` handoff, so
     the paste path covers that case.
   - **Device selection:** pick the paired phone and Buds from the BlueZ list.
     Pair both devices first in KDE Bluetooth settings or with `bluetoothctl`.
     An empty list shows pairing guidance and a Refresh action.
   - **Apply:** write the config and user unit and run `systemctl --user
     daemon-reload`, `enable`, and `restart`.
   - **BlueZ guidance and consent:** see the drop-in section below.
   - **Doctor:** run the checks and show the results in the dialog.

The default install writes only under `$HOME`:

| Path | Contents |
|---|---|
| `~/.local/bin/seuil` | prebuilt binary with GUI and JSON modes |
| `~/.config/seuil/config.toml` | phone and Buds addresses, mode 0600 |
| `~/.config/seuil/credentials.json`, `credentials.key` | encrypted Samsung account enrollment |
| `~/.config/seuil/bluetooth-override.conf` | drop-in content copy for the privileged command |
| `~/.config/systemd/user/seuil.service` | user unit, enabled and restarted |
| `~/.local/share/applications/seuil-setup.desktop` | repeat launcher, written by `seuil gui` |
| `$HOME/.cache/seuil/` (or resolved cache) | scratch, dialog text, result files, and bootstrap error log |

The unit has no `graphical-session` dependency and orders only against user
targets, so it stays active when you switch between Gaming Mode and Desktop
Mode, and it starts on a pure Gaming Mode boot.

On the first GUI start, `seuil gui` writes the repeat launcher
`~/.local/share/applications/seuil-setup.desktop` (Seuil Setup in the KDE
application launcher). Use it to open the same GUI later; it is a separate
file from the downloaded `seuil-setup-bootstrap.desktop`.

If the bootstrap cannot download, verify, or install the release, it shows a
`kdialog --error` dialog naming the failing stage and exits non-zero with no
partial binary. When `kdialog` is absent it tries `zenity --error`. When
neither `kdialog` nor `zenity` exists, it appends one redacted line naming the
failing stage to `$HOME/.cache/seuil/bootstrap-error.log` (mode 0600) instead.

### Single paste fallback

If the desktop entry is blocked or will not run, open Konsole and paste this
one command. It keeps the script, scratch, and install under `$HOME` and
starts the GUI; replace `v1.0.1` with the release tag you want:

```sh
mkdir -p "$HOME/.cache" && curl -fL https://github.com/Eddie02345/seuil/releases/download/v1.0.1/install.sh -o "$HOME/.cache/seuil-install.sh" && TMPDIR="$HOME/.cache" SEUIL_VERSION=v1.0.1 bash "$HOME/.cache/seuil-install.sh" --from-release && "$HOME/.local/bin/seuil" gui
```

### Alternative: install and set up from a terminal

1. Switch to Desktop Mode: Steam button > Power > Switch to Desktop.
2. Download the installer and the current release artifact:

   ```sh
   curl -fLO https://raw.githubusercontent.com/Eddie02345/seuil/master/install.sh
   bash install.sh --from-release
   ```

   The script downloads `seuil-x86_64-unknown-linux-gnu.tar.gz`, verifies its
   published SHA-256 checksum, and installs it at `~/.local/bin/seuil`. It runs
   no compiler and no package manager. Pin a tag with
   `SEUIL_VERSION=v1.0.1 bash install.sh --from-release`.

   The artifact is built on Debian 11 (glibc 2.31) with rustls, so it links no
   OpenSSL and runs on SteamOS and current desktop distributions.

3. Add `~/.local/bin` to `PATH` if your shell does not already include it.

Nothing outside `$HOME` changes. `sdptool` is absent from SteamOS; the daemon
skips the phone SDP check with a warning and still runs. `pactl` and
`playerctl` may be absent too; audio detection degrades and doctor names the
source. Do not disable the read-only root to install them: updates wipe it.

### Run setup in Desktop Mode

```sh
~/.local/bin/seuil setup
```

Setup belongs in Desktop Mode because sign-in opens a browser and the daemon
needs your user session. It writes the same config, credentials, and user unit
listed above.

Setup prints an optional BlueZ experimental drop-in and copies its content to
`~/.config/seuil/bluetooth-override.conf`, but writes nothing under `/etc` and
runs no `sudo` unless you pass `--install-bluez-dropin`. BlueZ experimental
mode (`-E` or `--experimental`) is required for the extended advertising and
scan-response carriers; without it the 22-byte base-payload fallback remains
valid.

In the GUI, the BlueZ guidance screen shows the override content and the exact
privileged commands. Choosing to install it opens a consent dialog that names
`/etc/systemd/system/bluetooth.service.d/override.conf` and explains that
`sudo` asks for the admin password and restarts Bluetooth. On confirmation the
GUI runs the existing `seuil setup --apply ... --install-bluez-dropin` path in
a terminal window so `sudo` has its prompt; the GUI does not capture or store
the password. Declining writes nothing under `/etc`. On failure the dialog
names the failed command, and doctor remains available.

SteamOS 3.6 and newer keep `/etc` files only when they are in its migration
allowlist, so add an entry such as
`systemd/system/bluetooth.service.d/override.conf` to
`/etc/atomic-update.conf.d/` (for example
`/etc/atomic-update.conf.d/seuil-bluez.conf`) or the override is dropped on the
next OS update. Whether the default keep list already covers this path is
unverified on current images.

### Verify with doctor

```sh
~/.local/bin/seuil doctor
```

One line per check. Exit 0 means every blocking check passed, 1 means a
blocking check failed (the line names the next action), and 2 means doctor
itself failed. Blocking checks are BlueZ reachability, adapter power, the
PipeWire socket, credentials, and an observed CoC PSM. The bluetoothd
experimental flag, the user unit state, and SteamOS detection are advisory and
never change the exit code. The `experimental` line reports whether bluetoothd
runs with `-E` or `--experimental`, which is required for the extended
advertising and scan-response carriers; without experimental mode the 22-byte
base-payload fallback remains valid and keeps the base advertisement within
legacy limits. When the daemon's CoC channel is active, the `coc-psm` check
reports pass with an active-channel note and skips the second connect probe; it
fails only when no channel is active and the connect probe fails.

The user-unit line checks both enabled and active state and, while the daemon
is live, appends a short runtime summary (audio, Buds owner, advertiser carrier,
phone channels). For full live state, run:

```sh
seuil status
seuil status --json
```

`seuil status` reads a small runtime snapshot written by the running daemon and
reports the advertised audio state, Buds ownership, advertisement registration
and carrier, open phone command channels, call state, and the last ownership/
route record. It exits 1 when no live daemon snapshot is present. For
`--debug` logging as well, set `RUST_LOG=seuil=debug` in a user drop-in or run
`seuil --debug` in a terminal.

The GUI doctor runs the same checks through `seuil doctor --json` and displays
pass, info, warn, and fail lines with the next action, keeping exit codes 0, 1,
and 2 (exit 2 means doctor failed internally and leaves stdout empty with one
redacted stderr line).

### CLI and JSON surfaces

- `seuil gui`: Desktop Mode dialog wizard. Refuses to run without a graphical
  session and writes `~/.local/share/applications/seuil-setup.desktop` on
  first start.
- `seuil status [--json]`: current daemon state snapshot for debugging (owner,
  audio, advertiser carrier, phone channels, call state).
- `seuil setup --devices --json`: paired BlueZ devices for phone and Buds
  selection.
- `seuil setup --enroll [--reauth] --json`: newline-delimited enrollment events
  on stdout.
- `seuil setup --apply --phone <MAC> --buds <MAC> [--adapter <name>] [--install-bluez-dropin] --json`:
  validates before writing, writes config and unit, restarts the user unit, and
  returns the paths and BlueZ guidance.
- `seuil doctor --json`: JSON array of checks with status and detail.

Plain `seuil setup` and `seuil doctor` keep their existing terminal behavior
and output.

Decky Loader is optional and not required for install, setup, or doctor. Seuil
does not depend on it and ships no Decky plugin.

No physical Steam Deck hardware verification is claimed for this path. The
pending live checks on a current SteamOS image are listed in
[`docs/VERIFICATION.md`](docs/VERIFICATION.md).

## Usage

```
seuil                 # run the daemon (systemd does this at login)
seuil gui             # Desktop Mode dialog setup wizard
seuil setup           # interactive setup
seuil setup --reauth  # re-enroll the Samsung account
seuil setup --bt-address XX:XX:XX:XX:XX:XX   # override adapter MAC detection
seuil setup --install-bluez-dropin   # also install the optional /etc drop-in
seuil doctor          # check dependencies and state; exit 0/1/2
seuil doctor --json   # same checks as a JSON array
seuil --phone AA:BB:CC:DD:EE:FF --buds 11:22:33:44:55:66   # flags override config
seuil --auth-login    # enroll or re-enroll the account
seuil --debug         # verbose logs
RUST_LOG=debug seuil  # verbose logs via the environment
```

`--debug` forces debug logging. `RUST_LOG` sets a custom filter when `--debug`
is not passed. Both apply to `seuil setup`.

Configuration lives in `~/.config/seuil/config.toml`:

```toml
phone_mac = "AA:BB:CC:DD:EE:FF"
buds_mac = "11:22:33:44:55:66"
# adapter = "hci0"
# device_name = "My PC"  # override the hostname shown on the phone
# discover = true   # fill missing MACs from the account device list / BlueZ
# stop_hold_ms = 800  # hold stop transitions in ms; default 800
```

`stop_hold_ms` delays a stop edge by that many milliseconds so bursty
Bluetooth samples do not flap media activity. It defaults to 800 ms and
applies only to stop transitions; the 200 ms start window is unchanged.

Credentials live beside it as `credentials.json` and `credentials.key` and are
AES-256-GCM encrypted with a local key.

## Troubleshooting

| Symptom | Check |
|---|---|
| Unsure why the service does not start | `seuil doctor`; blocking lines name the next action and the exit code is 1 |
| Need to see what the daemon is doing now | `seuil status` (or `seuil doctor`, whose user-unit line includes a runtime summary); no status means the daemon is stopped |
| Service exits immediately | `journalctl --user -u seuil.service -n 50`; missing phone/Buds MACs point at `config.toml` |
| Phone-initiated switching stopped after pairing a second PC | Only the PC that owns the Buds advertises now; check `seuil status` on the owner for `advertiser=registered` and carrier `scan_response` or `extended`, and make sure non-owners show cleared. On the phone, toggle Bluetooth once after pairing changes, then retest |
| Gaming Mode audio state flickers or yields during quiet menus | Update to the build with game-held stream detection; `seuil status` should show `audio=streaming` for the game session while its stream stays RUNNING and uncorked |
| SDP warning at startup | `sdptool` is missing; optional, the daemon continues. Install `bluez-deprecated-tools` on Arch, `bluez` on Debian/Ubuntu, or `bluez-deprecated` on Fedora to restore the check |
| `could not read the address of hci0` | Pass the adapter MAC: `seuil setup --bt-address XX:XX:XX:XX:XX:XX` |
| `userKeyDecrypt fail` on the phone | Re-enroll: `seuil setup --reauth` (the account key no longer matches) |
| `base-payload fallback` warning in daemon log | The full 26-byte MCF payload with the connected Buds type-3 record could not be carried, so Seuil registered the 22-byte base payload within legacy limits. The fallback is reached when scan response is unsupported, support is unconfirmed (running bluetoothd version unknown or below 5.83, BlueZ experimental mode off or unconfirmed because the `org.bluez` PID lookup failed, or a missing adapter capability), the capability query fails (for example missing, empty, or wrong-type `SupportedCapabilities`, a present-key optional-property error, another property read error name, or a named `GetAll` failure), or registration is rejected after carrier-order advancement reaches the base-payload fallback. The fallback is a standalone 22-byte envelope with LTV length 6 and a type-1 PSM record. It remains valid without experimental mode. Check BlueZ is 5.83 or newer, enable BlueZ experimental mode (`-E` or `--experimental`) for the extended and scan-response carriers, and review `advertisement.capability`, `advertisement.optional_property`, `advertisement.version_probe`, and `advertisement.fallback` in the log |
| `advertisement.version_probe` warning or `bluetoothd_version` is `None` | Seuil could not resolve a parseable numeric bluetoothd version from any accessible candidate: `/proc/<pid>/exe`, absolute `/proc/<pid>/cmdline`, the known bluetoothd paths, or `PATH`. An unprivileged process may get Permission denied on `/proc/<pid>/exe --version`; Seuil skips that candidate and continues, and logs the redacted reason, PID lookup outcome, attempted candidate stages, and parse outcome only after every candidate fails. Check `/usr/libexec/bluetooth/bluetoothd --version` or `bluetoothd --version` reports 5.83 or newer and that the `org.bluez` PID lookup succeeds. A PID lookup failure also leaves experimental mode unconfirmed, so experimental carriers stay unconfirmed and the base fallback applies even when a known-path or `PATH` candidate yields 5.83 or newer |
| `advertisement.optional_property` warning or `SupportedSecondaryChannels` read fails | Optional `SupportedSecondaryChannels` was treated as absent because the direct read returned `org.freedesktop.DBus.Error.UnknownProperty` or `org.freedesktop.DBus.Error.InvalidArgs` and `GetAll` on `org.bluez.LEAdvertisingManager1` lacked the key. Seuil logs the redacted notice with property name, D-Bus error name, and `GetAll` key-presence result, uses an empty list, keeps the capability query successful, and evaluates scan response independently. If `GetAll` contains the key, the read returns another error name, `GetAll` fails with a named error, or another property read fails, the capability query fails with that error name and the base fallback applies. Seuil never parses D-Bus error message text |
| `Ctx={lost}` in phone logs | The advertisement type-1/type-3 records are malformed or the phone has not scanned yet; confirm the daemon registered the full 26-byte payload. If the log shows the base-payload fallback warning, the 22-byte base payload was registered because no confirmed carrier could carry the full payload, so the phone has no type-3 Buds record |
| `os error 107` / `104` on the CoC | The phone closed the app-side socket; check the phone's `mcfds` logcat, then the keepalive and reconnect ticks in the daemon log |
| `CONTINUITY_MSG_SPP NOT found on phone` | The phone is not exposing the Continuity SPP service yet; see the phone checklist below |
| Buds never move | BlueZ must see the Buds as paired; the phone must be unlocked once after boot for Auto Switch |
| No playback trigger | Check `seuil status` and that a PipeWire playback stream is RUNNING above the peak threshold (default -60 dBFS) across the 200 ms window (or is a held Steam game stream). `playerctl -a status` is supplementary and never triggers a handoff alone; `seuil --debug` logs the probe and controller decisions |
| Galaxy Buds4 Pro shows only one address, pairs to the wrong one, or reports `BR/EDR not supported` | Pair and select the Classic address; see [Galaxy Buds4 Pro addresses](#galaxy-buds4-pro-addresses) |
| Phone keeps sending audio to the PC or treats the PC as a speaker/headset | Turn off Media audio and Calls for the PC on the phone; see [Phone treats the PC as a speaker or headset](#phone-treats-the-pc-as-a-speaker-or-headset) |

### Phone does not answer

If the log repeats `CONTINUITY_MSG_SPP NOT found on phone`, or the phone sends
nothing after the ready event, check these on the phone:

- Auto Switch / Continuity is enabled for the Buds.
- The phone and the Buds are signed into the same Samsung account.
- The Linux machine was enrolled with that same Samsung account.
- The phone has been unlocked at least once since boot.
- The Samsung Continuity service (`com.samsung.android.mcfds`) is running and
  allowed to run in the background.
- **Call audio** and **Media audio** are off for the Linux machine in the
  phone's Bluetooth settings (Settings > Connections > Bluetooth > the gear next
  to the machine; keep it paired). With them on, the phone counts the machine as
  another headset and declines to take the Buds, and `seuil` logs nothing about
  it. The phone's `mcfds` log shows `hasHeadset - Other bluetooth device is
  already connected`.
- The Buds are connected to the phone before testing the handoff.

The first daemon start can take a few minutes to settle while the phone
discovers and authenticates the new Linux peer.

Logs: `journalctl --user -u seuil.service -f`.

### Galaxy Buds4 Pro addresses

Galaxy Buds4 Pro expose separate LE and Classic (BR/EDR) Bluetooth addresses.
The Classic address carries the audio profiles (A2DP and HFP) and the SPP
control channel, and it is the address Seuil sends in Auto Switch requests,
so `buds_mac` must be the Classic address. The LE address is what a BLE scan
shows; an LE-only advertisement can display `BR/EDR not supported`.

A plain `bluetoothctl scan on` followed by `pair` can bond the LE address
instead of the Classic one, which can prevent A2DP and HFP from connecting.
In `seuil setup`, select the paired entry with the Classic address, or set it
in `~/.config/seuil/config.toml`:

```toml
buds_mac = "11:22:33:44:55:66"  # Classic (BR/EDR) address
```

If the wrong address is bonded, remove it with `bluetoothctl remove <MAC>`
and pair the Classic address again.

### Phone treats the PC as a speaker or headset

If the phone routes media or calls to the Linux PC instead of the phone or the
Buds, or declines to take the Buds because it counts the PC as another headset
(see [Phone does not answer](#phone-does-not-answer)), turn off audio for the
PC on the phone:

1. Open Bluetooth settings on the phone and select the Linux PC entry.
2. Turn off **Media audio** (audio playback) and **Calls** (call audio).
3. Reconnect the phone or start playback again and check the handoff.

Seuil needs only the BLE Continuity connection to the PC; disabling the
phone-side audio profiles stops the phone from treating the PC as a speaker or
headset.

## Development note

Parts of the protocol analysis, this documentation, and the Rust implementation
were built with an AI-assisted workflow using [OpenCode](https://opencode.ai).
Claims marked `[VERIFIED]` in
[`docs/PROTOCOL_SPEC.md`](docs/PROTOCOL_SPEC.md) meet that spec's evidence
standard: reproduced on Linux against physical Samsung hardware, or repeated
across at least two captures. Details marked `[INFERRED]` or
`[NEEDS VALIDATION]` remain inferred or need a dedicated capture.

## Legal

Seuil is an independent, clean-room-style interoperable implementation. It
contains no Samsung application code, APKs, or decompiled binaries. Protocol
details were derived from observed traffic and the published behavior of the
Continuity service. Samsung, Galaxy, and Galaxy Buds are trademarks of Samsung
Electronics; this project is not affiliated with or endorsed by Samsung.

## License

GNU General Public License v3.0 or later. See [LICENSE](LICENSE).
