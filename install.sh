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

mkdir -p "$INSTALL_DIR"
tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$INSTALL_DIR"
chmod +x "${INSTALL_DIR}/awarec"

LOCAL_BIN="$HOME/.local/bin"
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
