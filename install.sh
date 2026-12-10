#!/bin/sh
# rzip remote installer for Linux (Debian/Kali/Ubuntu, Alpine, Fedora, Arch...)
#
# One-line install (downloads the static binary from GitHub Releases):
#
#   curl -fsSL https://raw.githubusercontent.com/shiraininc/rzip/main/install.sh | bash
#
# Options:
#   PREFIX=/opt       sh install.sh       (or: sh install.sh /opt)
#   RZIP_REPO=you/rzip sh install.sh      (forks welcome)
#
# The binary is fully static (musl, no libc), so it works on any distro.
# SHA256SUMS.txt from the release is verified when sha256sum is available.
set -eu

REPO="${RZIP_REPO:-shiraininc/rzip}"
PREFIX="${1:-${PREFIX:-/usr/local}}"
BINDIR="${PREFIX}/bin"
BASE="https://github.com/${REPO}/releases/latest/download"

ARCH=$(uname -m)
case "${ARCH}" in
    x86_64|amd64)  ASSET="rzip-linux-x86_64"  ;;
    aarch64|arm64) ASSET="rzip-linux-aarch64" ;;
    *)
        echo "rzip installer: unsupported architecture '${ARCH}'." >&2
        echo "Supported: x86_64, aarch64. Build from source instead:" >&2
        echo "  cargo install --git https://github.com/${REPO} rzip" >&2
        exit 1
        ;;
esac

fetch() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$1" -o "$2"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$2" "$1"
    else
        echo "rzip installer: need curl or wget to download." >&2
        exit 1
    fi
}

TMP=$(mktemp -d)
trap 'rm -rf "${TMP}"' EXIT INT TERM

echo "rzip installer: fetching ${ASSET} from github.com/${REPO} ..."
fetch "${BASE}/${ASSET}" "${TMP}/${ASSET}"
chmod 0755 "${TMP}/${ASSET}"

# Verify against the release checksum list. SHA256SUMS.txt covers both
# architectures, so match the line for the asset we actually downloaded.
if fetch "${BASE}/SHA256SUMS.txt" "${TMP}/SHA256SUMS.txt" 2>/dev/null \
   && command -v sha256sum >/dev/null 2>&1; then
    expected=$(grep " ${ASSET}\$" "${TMP}/SHA256SUMS.txt" | cut -d' ' -f1)
    actual=$(sha256sum "${TMP}/${ASSET}" | cut -d' ' -f1)
    if [ -n "${expected}" ] && [ "${expected}" = "${actual}" ]; then
        echo "rzip installer: SHA-256 checksum OK (${actual})."
    else
        echo "rzip installer: checksum verification FAILED, aborting." >&2
        exit 1
    fi
fi

if [ -e "${BINDIR}/rzip" ] && [ ! -f "${BINDIR}/rzip" ]; then
    echo "rzip installer: ${BINDIR}/rzip exists and is not a regular file." >&2
    exit 1
fi

if [ -w "${BINDIR}" ] || [ -w "${PREFIX}" ] || [ -w "$(dirname "${BINDIR}")" ] 2>/dev/null; then
    mkdir -p "${BINDIR}"
    install -m 0755 "${TMP}/${ASSET}" "${BINDIR}/rzip"
else
    SUDO=""
    if [ "$(id -u)" -ne 0 ]; then
        if command -v sudo >/dev/null 2>&1; then SUDO="sudo"
        elif command -v doas >/dev/null 2>&1; then SUDO="doas"
        fi
    fi
    if [ -n "${SUDO}" ]; then
        echo "rzip installer: need privileges to write ${BINDIR}, using ${SUDO} ..."
        ${SUDO} mkdir -p "${BINDIR}"
        ${SUDO} install -m 0755 "${TMP}/${ASSET}" "${BINDIR}/rzip"
    else
        echo "rzip installer: cannot write ${BINDIR} and no sudo/doas available." >&2
        echo "Install to a directory you own instead:" >&2
        echo "  curl -fsSL https://raw.githubusercontent.com/${REPO}/main/install.sh | PREFIX=\"\$HOME/.local/bin\" bash" >&2
        exit 1
    fi
fi

echo "rzip installer: installed ${BINDIR}/rzip"
"${BINDIR}/rzip" --version 2>/dev/null || true

case ":${PATH}:" in
    *":${BINDIR}:"*) ;;
    *) echo "note: '${BINDIR}' is not on your PATH; add it:  export PATH=\"${BINDIR}:\$PATH\"" ;;
esac
echo "Try it:  rzip compress <file>   |   rzip extract <file>.rz   |   rzip --help"
