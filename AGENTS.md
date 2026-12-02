# AGENTS.md — LibraryOS

Guide for AI coding agents working in this repository. The active project is
`LibraryOS_Linux/` (Rust, UEFI, x86_64). `LibraryOS_MacOS/` and
`LibraryOS_Windows/` contain only empty placeholder `main.rs` files.

## Build and validate (run inside `LibraryOS_Linux/`)

```bash
cargo fmt --all -- --check
cargo clippy --release --target x86_64-unknown-uefi -- -D warnings
cargo build --release   # default target is x86_64-unknown-uefi (see .cargo/config.toml)
```

Never pass `--target x86_64-unknown-none` to cargo commands — it produces a
bogus "cannot find entry symbol _start" linker warning and is not the target
this kernel uses.

Host tests (no QEMU needed, each prints `test result: ok` when green):

```bash
rustc --test tools/shell_tests.rs   --edition=2021 -o build/shell-tests     && build/shell-tests
rustc --test tools/mkimage.rs       --edition=2021 -o build/mkimage-tests   && build/mkimage-tests
rustc --test tools/installer_tests.rs --edition=2021 -o build/installer-tests && build/installer-tests
rustc --test tools/keyboard_tests.rs  --edition=2021 -o build/keyboard-tests && build/keyboard-tests
rustfmt --edition 2021 --check tools/install.rs
rustc --test tools/install.rs --edition=2021 -o build/install-tests && build/install-tests
bash -n build.sh && bash -n install.sh
```

Disk images (mkimage reads `build/version.txt` from the **output** directory):

```bash
rustc --edition 2021 -O tools/mkimage.rs -o build/mkimage
./build/mkimage target/x86_64-unknown-uefi/release/libraryos.efi build/init build
# writes build/LibraryOS.img, LibraryOS.iso, LibraryOS.update, build/staging/
```

QEMU (portable toolchain lives in `build/tools/qemu/` and `build/tools/ovmf/`):

```bash
bash build.sh run                        # build + graphical QEMU window (keyboard via UEFI ConIn)
bash build.sh test                       # build + automated serial smoke test (TCP port 45454)
LIBRARYOS_BOOT=iso bash build.sh run     # boot build/LibraryOS.iso instead of the disk
python tools/shell_smoke.py              # headless boot of build/LibraryOS.img driven over TCP serial
```

Manual boot needs a **fresh copy** of the OVMF vars file every run:

```bash
cp build/tools/ovmf/OVMF_VARS.fd build/OVMF_VARS.fd
build/tools/qemu/qemu-system-x86_64.exe -machine q35 -m 256M -cpu max -vga std \
  -no-reboot -no-shutdown \
  -drive if=pflash,format=raw,readonly=on,file=build/tools/ovmf/OVMF_CODE.fd \
  -drive if=pflash,format=raw,file=build/OVMF_VARS.fd \
  -drive format=raw,file=build/LibraryOS.img
```

First boot enters the live UEFI shell (prompt `LibraryOS / >`); `install` opens the
installer UI, `run-init` executes `/init` into the kernel shell. The shell also reads
COM1, so `-serial tcp:127.0.0.1:PORT,server=on,wait=off` with `-display none` works for
headless automation (see `tools/shell_smoke.py`).

## Architecture map (`LibraryOS_Linux/src/`)

- `main.rs` — `efi_main`: remembers boot services, installs console, enters the live UEFI shell.
- `uefi.rs` — raw UEFI table wrappers (`remember_boot_services`, `stall`, `exit_boot_services`).
- `console.rs` — framebuffer text rendering + COM1 serial output; `installer_begin` exposes the
  `InstallerLayout` used by fullscreen UIs (installer, nano).
- `shell.rs`, `shell/parse.rs`, `shell/arithmetic.rs`, `shell/nano.rs` — stateful Bash-style shell
  (cwd, vars, aliases, history, control flow, arithmetic, globs).
- `keyboard.rs` — `KeyEvent` decoded from UEFI ConIn, PS/2 scancodes and serial CSI sequences.
- `vfs.rs` — read-only, compiled-in VFS (e.g. `/etc/os-release`).
- Scheduler/syscall/ELF modules — user-mode multitasking, Linux-binary compatibility.
- `tools/` — host-side programs: `mkimage.rs` (image packager), `install.rs` (writes images to
  physical disks), `*_tests.rs`, `shell_smoke.py`.

## Shell builtin conventions

A new builtin needs **all** of:
1. an entry in `BUILTIN_NAMES` (and `is_builtin` coverage),
2. a `help_topic()` entry — the test `every_builtin_and_grammar_topic_has_help` enforces this,
3. a line in `print_help()`'s listing,
4. an arm in the single `match` inside `execute_command`,
5. a host regression test in `tools/shell_tests.rs`.

Arm pattern (the `!` is essential — `print_*` helpers return `true` on success):

```rust
b"cmd" => self.last_status = i64::from(!print_cmd(self, arguments)),
```

`execute_line` returns "shell still alive", never command status; `last_status` carries it.
The kernel shell is no_std / no-allocation: no `String`/`to_string()`; format numbers with
digit loops (see `write_padded_number`).

The host-test mock VFS is not the real image VFS: `/etc/versions` exists only in the mock,
and the real `/etc/os-release` is four quoted lines (`NAME="LibraryOS"`, …, 77 bytes).

## Physical-disk safety (`tools/install.rs`)

This tool erases whole disks. It refuses system/boot disks and disks with mounted volumes,
requires `LIBRARYOS_CONFIRM` to equal the target path (or interactive confirmation), dismounts
and locks target-disk volumes, and writes the boot sector last (Windows re-enumerates
partitions as soon as a new MBR lands, which otherwise denies later raw writes).

The USB drive number changes between sessions (was disk 2, currently disk 1 with the
`LIBRARYOS` FAT32 volume on `F:`). Always run `Get-Disk` first, then run
`build/write-usb.cmd` elevated (PowerShell `Start-Process -Verb RunAs`). Put complex
elevated commands in a `.ps1` file — inline quoting through Bash → PowerShell breaks on
`&`, `?` and braces. Verify a write by hashing the first N bytes of the drive against the
image (see `build/hash-usb.ps1` pattern).

## Repository workflow

1. Validate (fmt, clippy, host tests, image build, QEMU smoke when UI/kernel changed).
2. Update `README.md` (written in Traditional Chinese — keep the language consistent).
3. Source-only commit; `build/` is untracked. Subject style: short imperative
   ("Add missing coreutils-style commands and a nano editor").
4. Push to `origin/main` (the only branch). Do not force-push.
5. Rebuild images and refresh the USB when publishing to hardware.

Commit author identity is not in git config; prior commits use
`LibraryOS <devcarson88888@users.noreply.github.com>` — pass it per commit:
`git -c user.name=LibraryOS -c user.email=devcarson88888@users.noreply.github.com commit`.
