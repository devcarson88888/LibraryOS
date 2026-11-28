#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BUILD="$ROOT/build"
SOURCE="${LIBRARYOS_SOURCE:-$BUILD/LibraryOS.img}"
INSTALL_IMAGE="${LIBRARYOS_INSTALL_IMAGE:-$BUILD/LibraryOS-install.img}"
DISK="${DISK:-${LIBRARYOS_DISK:-}}"
YES="${YES:-0}"
MODE="${1:-install}"

usage() {
    printf 'Usage: bash install.sh [install|image|disk|list-disks]\n'
    printf 'Environment: DISK, LIBRARYOS_DISK, LIBRARYOS_SOURCE, LIBRARYOS_INSTALL_IMAGE\n'
}

case "$MODE" in
    install|image|disk|list-disks|-h|--help|help) ;;
    *) usage >&2; exit 2 ;;
esac

if [[ "$MODE" == disk && -z "$DISK" ]]; then
    printf 'error: set DISK to a physical disk; run bash install.sh list-disks first\n' >&2
    exit 2
fi

compile_installer() {
    command -v rustc >/dev/null || { printf 'error: rustc is required\n' >&2; exit 1; }
    mkdir -p "$BUILD"
    rustc --edition=2021 -O "$ROOT/tools/install.rs" -o "$BUILD/install"
}

case "$MODE" in
    install|image|disk)
        bash "$ROOT/build.sh" build
        compile_installer
        arguments=(--source "$SOURCE")
        if [[ "$MODE" != disk ]]; then
            arguments+=(--image "$INSTALL_IMAGE")
        fi
        if [[ "$MODE" != image && -n "$DISK" ]]; then
            arguments+=(--disk "$DISK")
        fi
        if [[ "$YES" == 1 ]]; then
            arguments+=(--yes)
        fi
        "$BUILD/install" "${arguments[@]}"
        ;;
    list-disks)
        compile_installer
        "$BUILD/install" --list-disks
        ;;
    -h|--help|help)
        usage
        ;;
    *)
        usage >&2
        exit 2
        ;;
esac
