#!/usr/bin/env bash
# Seuil installer: install the prebuilt release or build from source (which then
# runs setup).
set -euo pipefail

NAME="seuil"
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"

# Resolves an existing path, or the deepest existing ancestor plus the missing
# suffix, through symlinks. Rejects dangling symlinks and unresolved `..`.
resolve_physical_path() {
    local path="$1"
    [[ "$path" == /* ]] || return 1
    local suffix=""
    local probe="$path"
    while [[ ! -e "$probe" && ! -L "$probe" ]]; do
        local base
        base="$(basename -- "$probe")"
        if [[ "$probe" == "/" || "$probe" == "." ]]; then
            break
        fi
        suffix="/${base}${suffix}"
        probe="$(dirname -- "$probe")"
    done
    local resolved_probe=""
    if [[ -d "$probe" ]]; then
        resolved_probe="$(cd -P -- "$probe" 2>/dev/null && pwd -P)" || return 1
    elif [[ -e "$probe" && ! -L "$probe" ]]; then
        local parent base resolved_parent
        parent="$(dirname -- "$probe")"
        base="$(basename -- "$probe")"
        resolved_parent="$(cd -P -- "$parent" 2>/dev/null && pwd -P)" || return 1
        if [[ "$resolved_parent" == "/" ]]; then
            resolved_probe="/${base}"
        else
            resolved_probe="${resolved_parent}/${base}"
        fi
    else
        return 1
    fi
    local result="$resolved_probe"
    local rest="$suffix"
    while [[ -n "$rest" ]]; do
        rest="${rest#/}"
        local part="${rest%%/*}"
        case "$part" in
            ''|.) ;;
            '..') return 1 ;;
            *)
                if [[ "$result" == "/" ]]; then
                    result="/${part}"
                else
                    result="${result}/${part}"
                fi
                ;;
        esac
        case "$rest" in
            */*) rest="${rest#*/}" ;;
            *) rest="" ;;
        esac
    done
    printf '%s\n' "$result"
}

is_within_home() {
    local path="$1" home="$2"
    [[ "$path" == "$home" || "$path" == "$home/"* ]]
}

resolve_home_physical() {
    local raw="${HOME:-}"
    if [[ -z "$raw" || ! -d "$raw" ]]; then
        echo "error: HOME is not set or is not a directory" >&2
        return 1
    fi
    local resolved
    resolved="$(cd -P -- "$raw" 2>/dev/null && pwd -P)" || {
        echo "error: could not resolve HOME" >&2
        return 1
    }
    printf '%s\n' "$resolved"
}

prepare_contained_dir() {
    local label="$1" candidate="$2" home="$3"
    local resolved=""
    if ! resolved="$(resolve_physical_path "$candidate")"; then
        echo "error: refusing ${label} path ${candidate} because it cannot be resolved inside \$HOME" >&2
        return 1
    fi
    if ! is_within_home "$resolved" "$home"; then
        echo "error: refusing ${label} path ${candidate} because it resolves outside \$HOME" >&2
        return 1
    fi
    if [[ -L "$resolved" ]]; then
        echo "error: refusing ${label} path ${resolved} because it is a symlink" >&2
        return 1
    fi
    mkdir -p -- "$resolved" || {
        echo "error: could not create ${label} path ${resolved}" >&2
        return 1
    }
    local verified=""
    if ! verified="$(resolve_physical_path "$resolved")" \
        || ! is_within_home "$verified" "$home" \
        || [[ "$verified" != "$resolved" || -L "$resolved" ]]; then
        echo "error: refusing ${label} path ${candidate} because it changed or resolves outside \$HOME" >&2
        return 1
    fi
    printf '%s\n' "$resolved"
}

prepare_bin_dir() {
    local home="$1"
    local bin_dir=""
    bin_dir="$(prepare_contained_dir "binary directory" "$BIN_DIR" "$home")" || return 1
    BIN_DIR="$bin_dir"
    BIN="${BIN_DIR}/${NAME}"
    if [[ -L "$BIN" || -L "${BIN}.new" ]]; then
        echo "error: refusing symlinked binary path ${BIN}" >&2
        return 1
    fi
    local resolved=""
    if ! resolved="$(resolve_physical_path "$BIN")" || ! is_within_home "$resolved" "$home"; then
        echo "error: refusing binary path ${BIN} because it resolves outside \$HOME" >&2
        return 1
    fi
    BIN="$resolved"
}

HOME_PHYSICAL="$(resolve_home_physical)" || exit 1
BIN_DIR="${HOME_PHYSICAL}/.local/bin"
BIN="${BIN_DIR}/${NAME}"
REPO="${SEUIL_REPO:-Eddie02345/seuil}"
ASSET="${NAME}-x86_64-unknown-linux-gnu.tar.gz"

FROM_RELEASE=0
setup_args=()
# Scratch paths live at script scope so the EXIT trap can remove them after
# install_from_release returns.
tmp=""
stage=""
for arg in "$@"; do
    case "$arg" in
        --from-release) FROM_RELEASE=1 ;;
        *) setup_args+=("$arg") ;;
    esac
done

# Installs the portable release artifact into ~/.local/bin. Uses no compiler,
# no package manager, and no Rust toolchain. [FR-002]
install_from_release() {
    local version="${SEUIL_VERSION:-latest}"
    local base
    if [[ "$version" == "latest" ]]; then
        base="https://github.com/${REPO}/releases/latest/download"
    else
        [[ "$version" == v* ]] || version="v${version}"
        base="https://github.com/${REPO}/releases/download/${version}"
    fi

    local url="${base}/${ASSET}"
    # [FR-048] Keep scratch, downloads, and TMPDIR under $HOME. The resolved
    # cache or TMPDIR is used only when it resolves inside resolved $HOME.
    local home="$HOME_PHYSICAL"
    local cache_root=""
    local configured_cache="${XDG_CACHE_HOME:-}"
    if [[ -n "$configured_cache" && "$configured_cache" == /* ]]; then
        local resolved_cache=""
        if resolved_cache="$(resolve_physical_path "$configured_cache")" \
            && is_within_home "$resolved_cache" "$home"; then
            cache_root="$resolved_cache"
        fi
    fi
    if [[ -z "$cache_root" ]]; then
        if ! cache_root="$(resolve_physical_path "${home}/.cache")" \
            || ! is_within_home "$cache_root" "$home"; then
            echo "error: refusing cache path ${home}/.cache because it resolves outside \$HOME" >&2
            exit 1
        fi
    fi
    local scratch_root=""
    local configured_tmp="${TMPDIR:-}"
    if [[ -n "$configured_tmp" && "$configured_tmp" == /* ]]; then
        local resolved_tmp=""
        if resolved_tmp="$(resolve_physical_path "$configured_tmp")" \
            && is_within_home "$resolved_tmp" "$home"; then
            scratch_root="$resolved_tmp"
        fi
    fi
    if [[ -z "$scratch_root" ]]; then
        scratch_root="$cache_root"
    fi
    scratch_root="$(prepare_contained_dir "scratch directory" "$scratch_root" "$home")" || exit 1
    export TMPDIR="$scratch_root"
    tmp="$(mktemp -d "${scratch_root}/seuil-install.XXXXXX")"
    local tmp_resolved=""
    if ! tmp_resolved="$(resolve_physical_path "$tmp")" \
        || ! is_within_home "$tmp_resolved" "$home" \
        || [[ -L "$tmp" ]]; then
        echo "error: refusing scratch path ${tmp} because it resolves outside \$HOME" >&2
        rm -rf -- "$tmp"
        exit 1
    fi
    tmp="$tmp_resolved"
    cleanup() {
        if [[ -n "$tmp" ]]; then
            rm -rf -- "$tmp"
        fi
        if [[ -n "$stage" ]]; then
            rm -rf -- "$stage"
        fi
        rm -f -- "${BIN}.new"
    }
    trap cleanup EXIT

    echo "Downloading ${url}"
    if ! curl -fL --proto '=https' --tlsv1.2 --retry 3 -o "${tmp}/${ASSET}" "$url"; then
        echo "error: could not download ${url}" >&2
        echo "Set SEUIL_VERSION to a published tag, for example SEUIL_VERSION=v1.0.1." >&2
        exit 1
    fi
    if ! curl -fsSL --proto '=https' --tlsv1.2 -o "${tmp}/${ASSET}.sha256" "${url}.sha256"; then
        echo "error: could not download the checksum ${url}.sha256" >&2
        echo "Nothing was installed." >&2
        exit 1
    fi

    if ! (cd "$tmp" && sha256sum -c "${ASSET}.sha256" >/dev/null); then
        echo "error: checksum verification failed for ${ASSET}" >&2
        echo "The download is incomplete or the release is corrupt; nothing was installed." >&2
        exit 1
    fi

    prepare_bin_dir "$home" || exit 1
    stage="$(mktemp -d "${BIN_DIR}/.seuil-install.XXXXXX")"
    local stage_resolved=""
    if ! stage_resolved="$(resolve_physical_path "$stage")" \
        || ! is_within_home "$stage_resolved" "$home" \
        || [[ -L "$stage" ]]; then
        echo "error: refusing staging path ${stage} because it resolves outside \$HOME" >&2
        rm -rf -- "$stage"
        exit 1
    fi
    stage="$stage_resolved"
    if ! tar -xzf "${tmp}/${ASSET}" -C "$stage" "$NAME"; then
        echo "error: could not extract ${ASSET}" >&2
        exit 1
    fi
    if [[ ! -f "${stage}/${NAME}" ]]; then
        echo "error: ${ASSET} does not contain ${NAME}" >&2
        exit 1
    fi

    # Install through a sibling temporary name so a failed copy never leaves a
    # partial executable at ${BIN}.
    install -m755 "${stage}/${NAME}" "${BIN}.new"
    mv -f -- "${BIN}.new" "$BIN"

    echo "Installed ${BIN}"
    echo
    echo "Next steps, on a Steam Deck in Desktop Mode:"
    echo "  ${BIN} setup"
    echo "  ${BIN} doctor"
}

if [[ $FROM_RELEASE -eq 1 ]]; then
    missing_tools=()
    for tool in curl tar sha256sum install mktemp; do
        command -v "$tool" >/dev/null 2>&1 || missing_tools+=("$tool")
    done
    if [[ ${#missing_tools[@]} -ne 0 ]]; then
        echo "Missing tools for the prebuilt install: ${missing_tools[*]:-}" >&2
        echo "Install them with the system package manager; no Rust toolchain is needed." >&2
        exit 1
    fi
    install_from_release
    exit 0
fi

required=()
optional=()
check_required() {
    command -v "$1" >/dev/null 2>&1 || required+=("$1")
}
check_optional() {
    command -v "$1" >/dev/null 2>&1 || optional+=("$1")
}

echo "Checking build and runtime requirements"
check_required cargo
check_required bluetoothctl
check_required systemctl
check_required pkg-config
# Optional: absence degrades one feature and never stops the install. Doctor
# reports the same degradation after install.
check_optional sdptool
check_optional pactl
check_optional playerctl
if command -v pkg-config >/dev/null 2>&1; then
    pkg-config --exists dbus-1 || required+=("dbus-1 development headers")
fi

if [[ ${#required[@]} -ne 0 ]]; then
    echo
    echo "Missing requirements: ${required[*]:-}"
    cat <<'HINTS'

Install them with:

  Arch:
    sudo pacman -S --needed base-devel pkg-config dbus bluez bluez-utils \
        bluez-deprecated-tools pipewire pipewire-pulse libpulse playerctl rust

  Debian / Ubuntu:
    sudo apt update && sudo apt install -y build-essential pkg-config \
        libdbus-1-dev libssl-dev bluez pipewire pipewire-bin \
        pipewire-pulse playerctl curl

  Fedora:
    sudo dnf install -y gcc pkg-config dbus-devel openssl-devel rust cargo \
        bluez bluez-deprecated pipewire pipewire-utils pipewire-pulseaudio playerctl

Then re-run ./install.sh.
HINTS
    exit 1
fi

if [[ ${#optional[@]} -ne 0 ]]; then
    echo "Optional tools missing: ${optional[*]}"
    echo "The matching feature degrades; run \`seuil doctor\` after install for details."
fi

echo "Building ${NAME} (release)"
cargo build --release --locked --manifest-path "${ROOT}/daemon/Cargo.toml"

prepare_bin_dir "$HOME_PHYSICAL" || exit 1
echo "Installing to ${BIN}"
install -Dm755 "${ROOT}/daemon/target/release/${NAME}" "${BIN}"

echo
echo "Launching ${NAME} setup"
exec "${BIN}" setup "${setup_args[@]}"
