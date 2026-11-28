#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BUILD="$ROOT/build"
EFI="$ROOT/target/x86_64-unknown-uefi/release/libraryos.efi"
INIT="$BUILD/init"
DISK="$BUILD/LibraryOS.img"
ISO="$BUILD/LibraryOS.iso"
LOCAL_QEMU="$BUILD/tools/qemu/qemu-system-x86_64.exe"
LOCAL_OVMF_CODE="$BUILD/tools/ovmf/OVMF_CODE.fd"
LOCAL_OVMF_VARS="$BUILD/tools/ovmf/OVMF_VARS.fd"
MODE="${1:-build}"

usage() {
    printf 'Usage: bash build.sh [build|run|test]\n'
    printf '  build  Build EFI, init ELF, FAT16 ESP disk and El Torito ISO\n'
    printf '  run    Build, then boot the ESP disk in QEMU + OVMF\n'
    printf '  test   Build, then run a QEMU smoke test and check output markers\n'
    printf '\nEnvironment: OVMF_CODE, OVMF_VARS, LIBRARYOS_BOOT=disk|iso\n'
    printf 'Local QEMU/OVMF under build/tools are used automatically when present.\n'
}

native_path() {
    case "$1" in
        /c/*) printf 'C:%s' "${1:2}" ;;
        /d/*) printf 'D:%s' "${1:2}" ;;
        /e/*) printf 'E:%s' "${1:2}" ;;
        *) printf '%s' "$1" ;;
    esac
}

build_images() {
    command -v cargo >/dev/null || { printf 'error: cargo is required\n' >&2; exit 1; }
    command -v rustc >/dev/null || { printf 'error: rustc is required\n' >&2; exit 1; }

    local installed
    installed="$(rustup target list --installed 2>/dev/null || true)"
    if ! grep -qx 'x86_64-unknown-uefi' <<<"$installed"; then
        printf 'error: missing Rust target x86_64-unknown-uefi; run rustup target add x86_64-unknown-uefi\n' >&2
        exit 1
    fi
    if ! grep -qx 'x86_64-unknown-none' <<<"$installed"; then
        printf 'error: missing Rust target x86_64-unknown-none; run rustup target add x86_64-unknown-none\n' >&2
        exit 1
    fi

    mkdir -p "$BUILD"
    (cd "$ROOT" && cargo build --release)
    test -s "$EFI" || { printf 'error: EFI image was not produced\n' >&2; exit 1; }
    test -s "$INIT" || { printf 'error: static init ELF was not produced\n' >&2; exit 1; }

    rustc --edition=2021 -O "$ROOT/tools/mkimage.rs" -o "$BUILD/mkimage"
    "$BUILD/mkimage" "$EFI" "$INIT" "$BUILD"

    mkdir -p "$ROOT/assets/boot/EFI/BOOT" "$ROOT/assets/boot/LIBOS"
    cp "$EFI" "$ROOT/assets/boot/EFI/BOOT/BOOTX64.EFI"
    cp "$INIT" "$ROOT/assets/boot/LIBOS/INIT"

    printf '\nBuilt artifacts:\n'
    ls -lh "$EFI" "$INIT" "$DISK" "$ISO"
}

find_ovmf() {
    if [[ -n "${OVMF_CODE:-}" && -f "$OVMF_CODE" ]]; then
        printf '%s' "$OVMF_CODE"
        return
    fi
    if [[ -f "$LOCAL_OVMF_CODE" ]]; then
        printf '%s' "$LOCAL_OVMF_CODE"
        return
    fi
    local candidate
    for candidate in \
        /usr/share/OVMF/OVMF_CODE.fd \
        /usr/share/ovmf/OVMF_CODE.fd \
        /usr/share/edk2/ovmf/OVMF_CODE.fd \
        /c/Program\ Files/OVMF/OVMF_CODE.fd \
        /c/OVMF/OVMF_CODE.fd; do
        if [[ -f "$candidate" ]]; then
            printf '%s' "$candidate"
            return
        fi
    done
    return 1
}

find_ovmf_vars() {
    if [[ -n "${OVMF_VARS:-}" && -f "$OVMF_VARS" ]]; then
        printf '%s' "$OVMF_VARS"
        return
    fi
    if [[ -f "$LOCAL_OVMF_VARS" ]]; then
        printf '%s' "$LOCAL_OVMF_VARS"
        return
    fi
    local code="$1"
    local candidate
    for candidate in \
        "${code%CODE.fd}VARS.fd" \
        /usr/share/OVMF/OVMF_VARS.fd \
        /usr/share/ovmf/OVMF_VARS.fd \
        /usr/share/edk2/ovmf/OVMF_VARS.fd \
        /c/Program\ Files/OVMF/OVMF_VARS.fd \
        /c/OVMF/OVMF_VARS.fd; do
        if [[ -f "$candidate" ]]; then
            printf '%s' "$candidate"
            return
        fi
    done
    return 1
}

find_qemu() {
    if command -v qemu-system-x86_64 >/dev/null; then
        command -v qemu-system-x86_64
        return
    fi
    if [[ -f "$LOCAL_QEMU" ]]; then
        printf '%s' "$LOCAL_QEMU"
        return
    fi
    return 1
}

qemu_command() {
    local serial="$1"
    local code vars boot qemu
    qemu="$(find_qemu)" || { printf 'error: local build/tools QEMU or PATH qemu-system-x86_64 is required\n' >&2; exit 1; }
    code="$(find_ovmf)" || { printf 'error: OVMF_CODE.fd not found; set OVMF_CODE\n' >&2; exit 1; }
    QEMU=("$qemu"
        -machine q35
        -m 256M
        -cpu max
        -vga std
        -display none
        -no-reboot
        -no-shutdown
        -drive "if=pflash,format=raw,readonly=on,file=$(native_path "$code")")

    if vars="$(find_ovmf_vars "$code")"; then
        cp "$vars" "$BUILD/OVMF_VARS.fd"
        QEMU+=(-drive "if=pflash,format=raw,file=$(native_path "$BUILD/OVMF_VARS.fd")")
    fi

    case "${LIBRARYOS_BOOT:-disk}" in
        disk) QEMU+=(-drive "format=raw,file=$(native_path "$DISK")") ;;
        iso) QEMU+=(-cdrom "$(native_path "$ISO")" -boot d) ;;
        *) printf 'error: LIBRARYOS_BOOT must be disk or iso\n' >&2; exit 1 ;;
    esac
    QEMU+=(-serial "$serial")
}

run_qemu() {
    qemu_command stdio
    printf 'Booting LibraryOS; close QEMU or press Ctrl-C to stop.\n'
    exec "${QEMU[@]}"
}

test_qemu() {
    local boot="${LIBRARYOS_BOOT:-disk}"
    local log="$BUILD/qemu-serial-$boot.log"
    local latest="$BUILD/qemu-serial.log"
    rm -f "$log" "$latest"
    qemu_command "file:$(native_path "$log")"
    "${QEMU[@]}" &
    local pid=$!
    local attempt
    for attempt in {1..240}; do
        if [[ -f "$log" ]] && grep -q 'LibraryOS: process exited with status 0' "$log"; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
            cp "$log" "$latest"
            printf 'QEMU smoke test passed.\n\n'
            cat "$log"
            return 0
        fi
        if ! kill -0 "$pid" 2>/dev/null; then
            wait "$pid" || true
            [[ ! -f "$log" ]] || cp "$log" "$latest"
            printf 'QEMU exited before the success marker.\n\n' >&2
            cat "$log" 2>/dev/null || true
            return 1
        fi
        sleep 0.25
    done
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    [[ ! -f "$log" ]] || cp "$log" "$latest"
    printf 'QEMU smoke test timed out.\n\n' >&2
    cat "$log" 2>/dev/null || true
    return 1
}

case "$MODE" in
    build|--build) build_images ;;
    run|--run) build_images; run_qemu ;;
    test|--test) build_images; test_qemu ;;
    -h|--help|help) usage ;;
    *) usage >&2; exit 2 ;;
esac
