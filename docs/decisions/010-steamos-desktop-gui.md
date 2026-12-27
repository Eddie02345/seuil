# Decision 010: SteamOS Desktop Mode GUI and One-Click Bootstrap

## Status
Accepted (2026-12-27)

## Context
Decision 003 established the `$HOME` install layout, the flag-gated BlueZ
drop-in, and the portable release artifact. On a stock Steam Deck the
remaining step still needed a terminal: signing in, picking paired devices,
writing the user unit, and running doctor all ran through `seuil setup` and
`seuil doctor` text commands. SteamOS is immutable, Gaming Mode has no desktop
session or browser handover, and a fresh Deck may have no Rust toolchain and no
terminal open.

The sprint adds a Desktop Mode GUI (`seuil gui`), a first-run bootstrap desktop
entry published beside the release, a repeat-launch entry written by `seuil
gui`, and a non-interactive JSON contract for setup and doctor. The same
settled policy still applies: writes stay under `$HOME` except the explicitly
consented BlueZ drop-in path, no elevation mechanism is added, and no new
shared-library dependency enters the release artifact.

## Decision

### Install layout under `$HOME`
All user-installed state and runtime scratch live under `$HOME`:

| Path | Owner | Contents |
|---|---|---|
| `$HOME/.local/bin/seuil` | `install.sh --from-release` | Prebuilt binary with `gui` and JSON modes |
| `$HOME/.local/share/applications/seuil-setup.desktop` | `seuil gui` self-install | Repeat-launch launcher, written atomically when absent |
| `$HOME/.local/share/applications/seuil-auth.desktop` | Existing sign-in registration | Temporary `ms-app://` handler, removed after enrollment |
| Browser download directory under `$HOME` (for example `$HOME/Downloads`) | Browser download and user rename | `seuil-setup-bootstrap.desktop`, distinct from the repeat launcher |
| `$HOME/.config/seuil/config.toml` | `seuil setup --apply --json` | Phone and Buds addresses, mode 0600 in a 0700 directory |
| `$HOME/.config/seuil/credentials.json`, `credentials.key` | Existing enrollment | Encrypted Samsung enrollment material |
| `$HOME/.config/seuil/bluetooth-override.conf` | Existing setup | Drop-in content copy for the exact privileged command |
| `$HOME/.config/systemd/user/seuil.service` | Existing setup via apply | User unit with the running executable path in `ExecStart` |
| `$HOME/.config/systemd/user` | Existing setup | User unit directory |
| `$XDG_RUNTIME_DIR/seuil-auth.sock` or `$HOME/.config/seuil/auth.sock` | Existing sign-in | Callback socket when `XDG_RUNTIME_DIR` is unset |
| `$HOME/.cache/seuil/` or resolved cache | Bootstrap and GUI | Scratch directories, temporary dialog files (0600), result records (0600), and bootstrap fallback log |

The cache resolves to `XDG_CACHE_HOME` only when it is set and resolves inside
`$HOME`; otherwise it is `$HOME/.cache`. Scratch directories use unpredictable
names under the resolved cache, temporary dialog text files are mode 0600 and
removed on exit and error, and GUI children and the bootstrap receive a
`TMPDIR` under `$HOME`.

No path outside `$HOME` is written except
`/etc/systemd/system/bluetooth.service.d/override.conf` after explicit consent
through the existing flag-gated path.

### BlueZ drop-in policy and allowlist caveat
The optional BlueZ experimental drop-in remains printed and copied under
`$HOME/.config/seuil/bluetooth-override.conf` by default. Nothing is written
under `/etc` and no `sudo` command runs unless the existing
`seuil setup --install-bluez-dropin` flag path is invoked.

In the GUI, the BlueZ guidance screen shows the override content, the exact
privileged commands, and the SteamOS 3.6 and newer `/etc` allowlist caveat.
An explicit consent dialog names
`/etc/systemd/system/bluetooth.service.d/override.conf` and explains that
`sudo` asks for the admin password and restarts Bluetooth. On confirmation the
GUI launches the existing `seuil setup --apply ... --install-bluez-dropin`
path in a terminal host (`konsole -e`, with `xterm` or `x-terminal-emulator`
fallbacks) so the existing `sudo` prompt has a pty. The GUI never captures or
stores the admin password and adds no `pkexec`, polkit rule, or new elevation
mechanism. On decline nothing is written under `/etc`. On failure the GUI
names the failed command and states that nothing was written under `/etc` when
the install command fails, and doctor remains available.

SteamOS 3.6 and newer migrates `/etc` by allowlist only. Add an entry such as
`systemd/system/bluetooth.service.d/override.conf` to
`/etc/atomic-update.conf.d/` (for example
`/etc/atomic-update.conf.d/seuil-bluez.conf`), or the override is dropped on
the next OS update.

### Portable build target
The release artifact remains `x86_64-unknown-linux-gnu`, built inside a
`debian:11` container (glibc 2.31) with the rustls TLS stack. The release
workflow keeps the `ldd` linkage allowlist gate that fails on any library
outside the basic glibc 2.31-era set and excludes `libssl` and `libcrypto`. No
GTK, Qt, Python, Tkinter, AppImage, or Flatpak runtime is added; the GUI is
Rust inside the existing `seuil` binary and renders dialogs through existing
system tools.

### Desktop Mode GUI, launcher, and JSON contracts
- **Desktop Mode only.** `seuil gui` and its GUI-driven setup, enrollment, and
  sign-in child phases refuse when neither `DISPLAY` nor `WAYLAND_DISPLAY` is
  set, name Desktop Mode, exit non-zero, and write no config, credential, or
  unit file. Direct terminal `seuil setup` and plain `seuil doctor` keep their
  existing behavior and output.
- **Dialog backend selection.** `kdialog` is preferred; `zenity` is used only
  when `kdialog` is absent; if neither exists the GUI prints an error naming
  the missing dialog backend and exits non-zero with no file writes. Backend
  selection writes no file. Dialog calls go through a trait seam with a
  scripted test backend so every state path runs without a display.
- **Subprocesses use argument vectors only.** Dialog tools, `systemctl`,
  `sudo`, the terminal host, and GUI-driven `seuil` children are spawned with
  `Command::new` argument vectors and no shell interpolation. Device names,
  guidance text, and redacted errors cross as argument values or mode 0600
  temporary files under the cache. The only fixed shell script is the static
  `sh -c` script in the release bootstrap desktop entry, with no untrusted
  interpolation.
- **JSON CLI contracts.** `seuil setup --devices --json` prints one object with
  `adapter` and role-labelled `devices`; `--enroll [--reauth] --json` emits
  NDJSON `browser_started`, `waiting_callback`, `enrolled`, with a terminal
  `failed` event carrying `timeout`, `cancel`, or `error`; `--apply --phone
  <MAC> --buds <MAC> [--adapter <name>] [--install-bluez-dropin] --json`
  validates before writing and prints `config_path`, `unit_path`,
  `service_status`, `dropin_copy_path`, `guidance_text`, and
  `privileged_command`. `seuil doctor --json` prints an array of `blocking`,
  `name`, `status`, and `detail` with exit codes 0, 1, and 2; exit 2 leaves
  stdout empty and writes one redacted internal-error line to stderr naming
  the failing subsystem.
- **Secrets stay out of outputs.** No account key, token, credential, secret,
  or callback URL appears in dialogs, JSON events, apply results, doctor
  details, stdout, stderr, logs, or the bootstrap fallback log. Pasted callback
  URLs are normalized and not logged or persisted.
- **Two distinct desktop entries.** The release pipeline publishes
  `seuil-setup-bootstrap.desktop` beside the tarball, `.sha256`, and
  `install.sh`; it pins the release tag in the `install.sh` URL and in
  `SEUIL_VERSION` and is validated with `desktop-file-validate` and `sh -n`.
  The repeat launcher `~/.local/share/applications/seuil-setup.desktop` is
  owned and written atomically by `seuil gui` with an absolute
  desktop-entry-quoted executable path and `Terminal=false`;
  `update-desktop-database` refreshes it when available.
- **Bootstrap failure handling.** The bootstrap selects `kdialog --error`,
  then `zenity --error`, then appends one redacted failing-stage line to
  `$HOME/.cache/seuil/bootstrap-error.log` mode 0600 when neither dialog tool
  exists, removes scratch and partial artifacts, and exits non-zero.
- **Decky Loader deferred.** Decky Loader is optional, deferred, and absent
  from build scope. Install, setup, and doctor never require it.

## Rationale

### Why keep the GUI in the existing Rust binary?
A GTK or Qt GUI would add shared libraries that can pull newer glibc or an
X11/Wayland stack version and break the Debian 11 glibc 2.31 linkage gate. The
existing binary already owns enrollment, device listing, atomic config and unit
writes, systemd calls, BlueZ guidance, and doctor. Opening native dialogs
through `kdialog` with a `zenity` fallback uses tools a KDE Desktop Mode image
ships and adds no build dependency. The dialog trait seam also makes every
state path hermetically testable without a display.

### Why two desktop entries?
The bootstrap entry must run before `seuil` exists and must carry the release
URL and pinned tag, so the release pipeline owns it. The repeat launcher must
point at the installed executable path and must be refreshed locally when the
user runs `seuil gui`, so the GUI owns it. Keeping `seuil-setup-bootstrap.desktop`
and `~/.local/share/applications/seuil-setup.desktop` separate prevents the
bootstrap from being overwritten or reused after install.

### Why Desktop Mode only?
The browser sign-in handoff and dialog tools need a graphical session. Gaming
Mode has gamescope without a desktop toolkit, so interactive setup and sign-in
stay in Desktop Mode. Refusing GUI-driven child phases outside a graphical
session prevents accidental writes from a headless or gamescope context while
leaving direct terminal `seuil setup` unchanged for headless use.

### Why cache and `TMPDIR` containment?
A Steam Deck has an immutable root filesystem and a small writable `$HOME` on
persistent storage. An `XDG_CACHE_HOME` that points outside `$HOME` (or an
unset variable) would place scratch outside the persistent area or fail. The
fallback to `$HOME/.cache` keeps bootstrap downloads, scratch, dialog text,
result records, and child temporary files under `$HOME`, and mode 0600/0700
permissions keep pasted callback text and result data owner-only.

### Why no new elevation mechanism?
The existing `--install-bluez-dropin` path already calls `sudo` only behind an
explicit flag and prints the SteamOS `/etc` allowlist caveat. Reusing it inside
a terminal host keeps one privileged path, avoids a password-capturing helper,
`pkexec`, or a polkit rule, and leaves the default install fully unprivileged.

### Why pin the release tag in the bootstrap?
A moving branch or `releases/latest` URL can change after download and cannot
be checked against the checksum published beside the tag. Rendering the tag
into both the `install.sh` URL and `SEUIL_VERSION` makes the bootstrap download
the installer and the artifact plus `.sha256` from the same release, while the
script remains static with no untrusted interpolation.

## Consequences
- A stock Deck installs and starts setup from the browser-downloaded
  `seuil-setup-bootstrap.desktop` after renaming the browser `.download`
  suffix, without opening a terminal or enabling the read-only root.
- The repeat launcher appears under `~/.local/share/applications` on first GUI
  start and opens the same flow later.
- A default setup still writes nothing under `/etc` and needs no root after the
  binary is installed; the consented drop-in remains the only out-of-`$HOME`
  write.
- The GUI depends on `kdialog` or `zenity` being present at runtime and prints
  a clear error when neither exists; `xdg-utils` and `desktop-file-utils`
  remain optional with non-fatal degradation.
- JSON modes become a stable scripted and GUI contract, and plain interactive
  setup and plain doctor output remain unchanged.
- Hermetic tests cover the contracts with fake tools, temporary homes, and the
  scripted dialog backend. Live checks on a current SteamOS image remain
  unverified: current-image `kdialog`/`zenity`/`xdg-utils`/`desktop-file-utils`
  presence, Flatpak browser `ms-app://` handoff, `/etc` allowlist coverage for
  `systemd/system/bluetooth.service.d/override.conf`, the physical Deck
  Desktop Mode walkthrough, and a live doctor pass with phone and Buds. No
  claim of physical Steam Deck hardware verification is made.

## Alternatives considered

### GTK, Qt, Python, or an AppImage
Rejected: each adds a runtime stack or shared-library dependency that can break
the glibc 2.31 and no-OpenSSL linkage gate and grows the install footprint.

### Decky Loader plugin as the setup path
Rejected: Decky is not present on stock images and would become a required
root plugin. It stays optional, deferred, and out of build scope.

### Writing `/etc` from the GUI without a flag
Rejected: it breaks the unprivileged default and the SteamOS `/etc` allowlist
policy. Consent reuses the existing flag-gated path.

### `pkexec` or a polkit rule for the drop-in
Rejected: it adds a second elevation mechanism. The existing `sudo` prompt in
a terminal host serves the consented path.
