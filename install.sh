#!/bin/sh
# Aware one-line installer for Linux (x86_64)
# Usage: curl -fsSL https://raw.githubusercontent.com/ColonelCamSG1/aware-lang/main/install.sh | sh
set -eu

REPO="ColonelCamSG1/aware-lang"
ARCHIVE="aware-linux-x86_64.tar.gz"
INSTALL_DIR="${AWARE_INSTALL_DIR:-$HOME/.aware}"
VERSION="${AWARE_VERSION:-latest}"

OS="$(uname -s)"
ARCH="$(uname -m)"

if [ "$OS" != "Linux" ]; then
    echo "error: install.sh supports Linux x86_64 (detected OS: $OS)." >&2
    echo "  For Windows, use: irm https://raw.githubusercontent.com/${REPO}/main/install.ps1 | iex" >&2
    exit 1
fi

case "$ARCH" in
    x86_64|amd64) ;;
    *)
        echo "error: prebuilt Aware binaries currently target x86_64 (detected: $ARCH)." >&2
        exit 1
        ;;
esac

if [ "$VERSION" = "latest" ]; then
    URL="https://github.com/${REPO}/releases/latest/download/${ARCHIVE}"
else
    URL="https://github.com/${REPO}/releases/download/${VERSION}/${ARCHIVE}"
fi

TMP_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

echo "Downloading Aware (${VERSION}) from ${URL}..."
if command -v curl >/dev/null 2>&1; then
    curl -fsSL "$URL" -o "${TMP_DIR}/${ARCHIVE}"
elif command -v wget >/dev/null 2>&1; then
    wget -qO "${TMP_DIR}/${ARCHIVE}" "$URL"
else
    echo "error: curl or wget is required to download Aware." >&2
    exit 1
fi

extract_semver() {
    "$1" --version 2>/dev/null | awk '{print $2}' | sed 's/^v//' | grep -E '^[0-9]+\.[0-9]+\.[0-9]+$' || true
}

# Returns 0 if semver $1 < semver $2, 1 otherwise.
version_lt() {
    v1_maj="$(printf '%s' "$1" | cut -d. -f1)"
    v1_min="$(printf '%s' "$1" | cut -d. -f2)"
    v1_pat="$(printf '%s' "$1" | cut -d. -f3)"
    v2_maj="$(printf '%s' "$2" | cut -d. -f1)"
    v2_min="$(printf '%s' "$2" | cut -d. -f2)"
    v2_pat="$(printf '%s' "$2" | cut -d. -f3)"
    [ "$v1_maj" -lt "$v2_maj" ] && return 0
    [ "$v1_maj" -gt "$v2_maj" ] && return 1
    [ "$v1_min" -lt "$v2_min" ] && return 0
    [ "$v1_min" -gt "$v2_min" ] && return 1
    [ "$v1_pat" -lt "$v2_pat" ] && return 0
    return 1
}

STAGE_DIR="${TMP_DIR}/stage"
mkdir -p "$STAGE_DIR"
tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$STAGE_DIR"
chmod +x "${STAGE_DIR}/awarec"

NEW_VER="$(extract_semver "${STAGE_DIR}/awarec")"
LOCAL_BIN="$HOME/.local/bin"

# Guard against silently downgrading / shadowing a newer local build (e.g. ~/.cargo/bin/awarec)
# anywhere on PATH when a newer release tag has not yet been published to GitHub Releases.
OLD_IFS="$IFS"
IFS=":"
for pdir in $PATH; do
    [ -z "$pdir" ] && continue
    cand="${pdir%/}/awarec"
    [ "$cand" = "${INSTALL_DIR}/awarec" ] && continue
    [ "$cand" = "${LOCAL_BIN}/awarec" ] && continue
    if [ -x "$cand" ] && [ ! -d "$cand" ]; then
        EXISTING_VER="$(extract_semver "$cand")"
        if [ -n "$NEW_VER" ] && [ -n "$EXISTING_VER" ] \
            && version_lt "$NEW_VER" "$EXISTING_VER" \
            && [ "${AWARE_FORCE_DOWNGRADE:-0}" != "1" ]; then
            IFS="$OLD_IFS"
            echo "error: GitHub Release (${VERSION}) provides awarec v${NEW_VER}, which is older than your existing awarec v${EXISTING_VER} at ${cand}." >&2
            echo "  Refusing to install an older binary into ${INSTALL_DIR} / ${LOCAL_BIN}/awarec that would shadow ${cand}." >&2
            echo "  Wait for the v${EXISTING_VER} GitHub Release to be tagged/published, or set AWARE_FORCE_DOWNGRADE=1 to override." >&2
            exit 1
        fi
    fi
done
IFS="$OLD_IFS"

mkdir -p "$INSTALL_DIR"
rm -f "${INSTALL_DIR}/awarec"
cp -R "${STAGE_DIR}/." "$INSTALL_DIR/"
chmod +x "${INSTALL_DIR}/awarec"

LINKED_LOCAL_BIN=0
case ":${PATH}:" in
    *":${LOCAL_BIN}:"*)
        mkdir -p "$LOCAL_BIN"
        ln -sf "${INSTALL_DIR}/awarec" "${LOCAL_BIN}/awarec"
        LINKED_LOCAL_BIN=1
        ;;
esac

echo "Installed Aware to ${INSTALL_DIR}"
if [ "$LINKED_LOCAL_BIN" -eq 1 ]; then
    echo "Linked ${LOCAL_BIN}/awarec -> ${INSTALL_DIR}/awarec"
fi

echo "Verifying installation:"
"${INSTALL_DIR}/awarec" --version

ACTIVE_BIN="$(command -v awarec 2>/dev/null || true)"
if [ -n "$ACTIVE_BIN" ] \
    && [ "$ACTIVE_BIN" != "${INSTALL_DIR}/awarec" ] \
    && [ "$ACTIVE_BIN" != "${LOCAL_BIN}/awarec" ]; then
    ACTIVE_VER="$(extract_semver "$ACTIVE_BIN")"
    echo ""
    echo "Warning: '${ACTIVE_BIN}' (v${ACTIVE_VER:-unknown}) appears earlier on PATH than ${INSTALL_DIR}/awarec." >&2
    echo "  Remove '${ACTIVE_BIN}' or adjust PATH if you want the GitHub Release binary to take precedence." >&2
fi

case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
        if [ "$LINKED_LOCAL_BIN" -eq 0 ]; then
            echo ""
            echo "Add Aware to your PATH by adding this line to ~/.bashrc or ~/.zshrc:"
            echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
        fi
        ;;
esac

if ! command -v gcc >/dev/null 2>&1 && ! command -v clang >/dev/null 2>&1; then
    echo ""
    echo "Note: No C compiler (gcc/clang) was found on PATH."
    echo "  awarec compiles Aware to C11 and invokes gcc (or clang) to build native binaries."
    echo "  Install gcc with your package manager:"
    echo "    Fedora:        sudo dnf install gcc"
    echo "    Debian/Ubuntu: sudo apt install gcc"
    echo "    Arch Linux:    sudo pacman -S gcc"
fi

echo ""
echo "Ready! Start a new project with:"
echo "  awarec init my_app && cd my_app && awarec run"
