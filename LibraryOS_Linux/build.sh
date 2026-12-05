#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BUILD="$ROOT/build"
EFI="$ROOT/target/x86_64-unknown-uefi/release/libraryos.efi"
INIT="$BUILD/init"
DISK="$BUILD/LibraryOS.img"
ISO="$BUILD/LibraryOS.iso"
LOCAL_QEMU="$BUILD/tools/qemu/qemu-system-x86_64.exe"
LOCAL_QEMU_IMG="$BUILD/tools/qemu/qemu-img.exe"
LOCAL_OVMF_CODE="$BUILD/tools/ovmf/OVMF_CODE.fd"
LOCAL_OVMF_VARS="$BUILD/tools/ovmf/OVMF_VARS.fd"
MODE="${1:-build}"

usage() {
    printf 'Usage: bash build.sh [build|run|test|vmware]\n'
    printf '  build  Build EFI, init ELF, FAT32 ESP disk and El Torito ISO\n'
    printf '  run    Build, then boot the ESP disk in QEMU + OVMF\n'
    printf '  test   Build, then run a QEMU smoke test and check output markers\n'
    printf '  vmware Build, then convert the disk to VMDK and write a VMware VMX\n'
    printf '\nEnvironment: OVMF_CODE, OVMF_VARS, LIBRARYOS_BOOT=disk|iso\n'
    printf '  LIBRARYOS_QEMU_PORT    TCP serial port used by the smoke test (default: 45454)\n'
    printf '  LIBRARYOS_INIT       Override the Linux init ELF\n'
    printf '  LIBRARYOS_ROOTFS     Package shared libraries from a rootfs directory\n'
    printf '  LIBRARYOS_LD         Explicit dynamic loader ELF\n'
    printf '  LIBRARYOS_LIBC       Explicit C library ELF\n'
    printf '  LIBRARYOS_EXPECT     Additional fixed output marker required by test\n'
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

library_alias() {
    local lower="${1,,}"
    local stem
    case "$lower" in
        ld-*|ld.*) printf 'LD.SO' ;;
        libc*) printf 'LIBC.SO' ;;
        libm*) printf 'LIBM.SO' ;;
        libpthread*) printf 'LIBPTHR.SO' ;;
        libdl*) printf 'LIBDL.SO' ;;
        librt*) printf 'LIBRT.SO' ;;
        libgcc_s*) printf 'LIBGCC.SO' ;;
        lib*)
            stem="${lower%%.*}"
            [[ ${#stem} -ge 3 && ${#stem} -le 8 ]] || return 1
            printf '%s.SO' "${stem^^}"
            ;;
        *) return 1 ;;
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

    local init="${LIBRARYOS_INIT:-$INIT}"
    local -a extra_args=()
    local -A seen_aliases=()
    local rootfs="${LIBRARYOS_ROOTFS:-}"
    local library alias

    add_library() {
        local path="$1"
        local forced_alias="${2:-}"
        [[ -f "$path" ]] || { printf 'error: library not found: %s\n' "$path" >&2; exit 1; }
        if [[ -n "$forced_alias" ]]; then
            alias="$forced_alias"
        else
            alias="$(library_alias "${path##*/}")" || {
                printf 'error: cannot create a FAT alias for %s\n' "$path" >&2
                exit 1
            }
        fi
        if [[ -z "${seen_aliases[$alias]:-}" ]]; then
            seen_aliases[$alias]=1
            extra_args+=("$alias=$path")
        fi
    }

    if [[ -n "$rootfs" ]]; then
        [[ -d "$rootfs" ]] || { printf 'error: LIBRARYOS_ROOTFS is not a directory: %s\n' "$rootfs" >&2; exit 1; }
        local loader=""
        for library in \
            "$rootfs"/lib64/ld-linux-x86-64.so.2 \
            "$rootfs"/lib/ld-linux-x86-64.so.2 \
            "$rootfs"/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2 \
            "$rootfs"/lib/ld-musl-x86_64.so.1 \
            "$rootfs"/usr/lib/ld-musl-x86_64.so.1; do
            if [[ -f "$library" ]]; then
                loader="$library"
                break
            fi
        done
        [[ -n "$loader" ]] || { printf 'error: no supported dynamic loader found in %s\n' "$rootfs" >&2; exit 1; }
        add_library "$loader" LD.SO
        shopt -s nullglob
        for library in \
            "$rootfs"/lib/lib*.so* \
            "$rootfs"/lib64/lib*.so* \
            "$rootfs"/lib/*/lib*.so* \
            "$rootfs"/usr/lib/lib*.so*; do
            if alias="$(library_alias "${library##*/}")"; then
                add_library "$library" "$alias"
            fi
        done
        shopt -u nullglob
    fi
    [[ -z "${LIBRARYOS_LD:-}" ]] || add_library "$LIBRARYOS_LD" LD.SO
    [[ -z "${LIBRARYOS_LIBC:-}" ]] || add_library "$LIBRARYOS_LIBC" LIBC.SO
    extra_args+=("EXEC=$BUILD/exec-target")

    mkdir -p "$BUILD"
    (cd "$ROOT" && cargo build --release)
    test -s "$EFI" || { printf 'error: EFI image was not produced\n' >&2; exit 1; }
    test -s "$init" || { printf 'error: Linux init ELF was not produced\n' >&2; exit 1; }

    rustc --edition=2021 -O "$ROOT/tools/mkimage.rs" -o "$BUILD/mkimage"
    local version
    version="$(<"$BUILD/version.txt")"
    LIBRARYOS_VERSION="$version" "$BUILD/mkimage" "$EFI" "$init" "$BUILD" "${extra_args[@]}"

    mkdir -p "$ROOT/assets/boot/EFI/BOOT" "$ROOT/assets/boot/LIBOS"
    cp "$EFI" "$ROOT/assets/boot/EFI/BOOT/BOOTX64.EFI"
    cp "$init" "$ROOT/assets/boot/LIBOS/INIT"
    cp "$BUILD/version.txt" "$ROOT/assets/boot/LIBOS/VERSION"
    cp "$BUILD/LibraryOS.update" "$ROOT/assets/boot/LIBOS/UPDATE.BIN"
    for argument in "${extra_args[@]}"; do
        cp "${argument#*=}" "$ROOT/assets/boot/LIBOS/${argument%%=*}"
    done

    printf '\nBuilt artifacts:\n'
    ls -lh "$EFI" "$init" "$DISK" "$ISO" "$BUILD/LibraryOS.update"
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
    local serial_log="${2:-}"
    local code vars qemu
    qemu="$(find_qemu)" || { printf 'error: local build/tools QEMU or PATH qemu-system-x86_64 is required\n' >&2; exit 1; }
    code="$(find_ovmf)" || { printf 'error: OVMF_CODE.fd not found; set OVMF_CODE\n' >&2; exit 1; }
    QEMU=("$qemu"
        -machine q35
        -m 256M
        -cpu max
        -vga std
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
    if [[ -n "$serial_log" ]]; then
        local serial_port="${LIBRARYOS_QEMU_PORT:-45454}"
        QEMU+=(-chardev "socket,id=ser,host=127.0.0.1,port=$serial_port,server=on,wait=off,logfile=$(native_path "$serial_log")"
            -serial chardev:ser)
    else
        QEMU+=(-serial "$serial")
    fi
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
    local expected="${LIBRARYOS_EXPECT:-}"
    local serial_port="${LIBRARYOS_QEMU_PORT:-45454}"
    local serial_connected=0
    rm -f "$log" "$latest"
    qemu_command stdio "$log"
    QEMU+=(-display none)
    "${QEMU[@]}" &
    local pid=$!
    local attempt
    for attempt in {1..240}; do
        if [[ -f "$log" ]] && grep -Eq 'LibraryOS: (CPU exception|panic|ELF load failed|ExitBootServices failed|process exited with status [1-9][0-9]*)|using embedded init ELF|shell: command not found: run-init' "$log"; then
            [[ "$serial_connected" == 0 ]] || exec 3>&-
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
            cp "$log" "$latest"
            printf 'QEMU smoke test failed before the success marker.\n\n' >&2
            cat "$log"
            return 1
        fi
        if [[ "$serial_connected" == 0 ]] && [[ -f "$log" ]] && grep -Fq 'LibraryOS / > ' "$log"; then
            if ! exec 3<>"/dev/tcp/127.0.0.1/$serial_port"; then
                kill "$pid" 2>/dev/null || true
                wait "$pid" 2>/dev/null || true
                [[ ! -f "$log" ]] || cp "$log" "$latest"
                printf 'QEMU smoke test could not connect to serial port %s.\n\n' "$serial_port" >&2
                cat "$log" 2>/dev/null || true
                return 1
            fi
            serial_connected=1
            printf '\nrun-init\n' >&3
        fi
        if [[ "$serial_connected" == 1 ]] \
            && grep -Fq 'LibraryOS: process exited with status 0' "$log" \
            && { [[ -z "$expected" ]] || grep -Fq "$expected" "$log"; }; then
            exec 3>&-
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
            cp "$log" "$latest"
            printf 'QEMU smoke test passed.\n\n'
            cat "$log"
            return 0
        fi
        if ! kill -0 "$pid" 2>/dev/null; then
            [[ "$serial_connected" == 0 ]] || exec 3>&-
            wait "$pid" || true
            [[ ! -f "$log" ]] || cp "$log" "$latest"
            printf 'QEMU exited before the success marker.\n\n' >&2
            cat "$log" 2>/dev/null || true
            return 1
        fi
        sleep 0.25
    done
    [[ "$serial_connected" == 0 ]] || exec 3>&-
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    [[ ! -f "$log" ]] || cp "$log" "$latest"
    printf 'QEMU smoke test timed out.\n\n' >&2
    cat "$log" 2>/dev/null || true
    return 1
}

find_qemu_img() {
    if command -v qemu-img >/dev/null; then
        command -v qemu-img
        return
    fi
    if [[ -f "$LOCAL_QEMU_IMG" ]]; then
        printf '%s' "$LOCAL_QEMU_IMG"
        return
    fi
    return 1
}

build_vmware() {
    build_images
    local qemu_img
    qemu_img="$(find_qemu_img)" || { printf 'error: qemu-img is required; place it in build/tools/qemu or PATH\n' >&2; exit 1; }

    local vmware="$BUILD/vmware"
    mkdir -p "$vmware"
    rm -f "$vmware/LibraryOS.vmdk" "$vmware/LibraryOS.vmx" "$vmware/serial.log"
    "$qemu_img" convert -f raw -O vmdk "$DISK" "$vmware/LibraryOS.vmdk"

    cat > "$vmware/LibraryOS.vmx" <<'VMX'
.encoding = "UTF-8"
config.version = "8"
virtualHW.version = "19"
displayName = "LibraryOS"
guestOS = "other-64"
firmware = "efi"
memsize = "512"
numvcpus = "1"
hpet0.present = "TRUE"
vmci0.present = "TRUE"
pciBridge0.present = "TRUE"
pciBridge4.present = "TRUE"
pciBridge4.virtualDev = "pcieRootPort"
pciBridge4.functions = "8"
pciBridge5.present = "TRUE"
pciBridge5.virtualDev = "pcieRootPort"
pciBridge5.functions = "8"
pciBridge6.present = "TRUE"
pciBridge6.virtualDev = "pcieRootPort"
pciBridge6.functions = "8"
pciBridge7.present = "TRUE"
pciBridge7.virtualDev = "pcieRootPort"
pciBridge7.functions = "8"
sata0.present = "TRUE"
sata0:0.present = "TRUE"
sata0:0.fileName = "LibraryOS.vmdk"
sata0:0.deviceType = "disk"
sata0:0.startConnected = "TRUE"
serial0.present = "TRUE"
serial0.fileType = "file"
serial0.fileName = "serial.log"
serial0.tryNoRxLoss = "FALSE"
ethernet0.present = "TRUE"
ethernet0.virtualDev = "e1000e"
ethernet0.connectionType = "nat"
ethernet0.addressType = "generated"
tools.syncTime = "FALSE"
powerType.powerOff = "soft"
powerType.suspend = "soft"
powerType.reset = "soft"
VMX

    printf '\nVMware VM written:\n'
    ls -lh "$vmware/LibraryOS.vmdk" "$vmware/LibraryOS.vmx"
    printf '\nOpen %s in VMware Workstation and power on (EFI firmware).\n' "$vmware/LibraryOS.vmx"
    printf 'Console output is also captured in %s/serial.log after shutdown.\n' "$vmware"
}

case "$MODE" in
    build|--build) build_images ;;
    run|--run) build_images; run_qemu ;;
    test|--test) build_images; test_qemu ;;
    vmware|--vmware) build_vmware ;;
    -h|--help|help) usage ;;
    *) usage >&2; exit 2 ;;
esac
