# Copilot instructions — LibraryOS

## Project layout

- Active code: `LibraryOS_Linux/` — a Rust UEFI kernel (x86_64) with a stateful Bash-style
  shell, read-only VFS, Linux syscall/ELF compatibility and a user-mode scheduler.
  Run all cargo/rustc commands from that directory.
- `LibraryOS_MacOS/` and `LibraryOS_Windows/` are empty placeholders; the root `README.md`
  is a stub. The full documentation is `LibraryOS_Linux/README.md` (Traditional Chinese).

## Build and test

- Cargo default target is `x86_64-unknown-uefi` (`.cargo/config.toml`). Never pass
  `--target x86_64-unknown-none` — it emits a bogus "cannot find entry symbol _start".
- Kernel shell code is no_std / no-allocation: no `String`/`to_string()`; format numbers
  with digit loops (see `write_padded_number` in `src/shell.rs`).
- Validate with: `cargo fmt --all -- --check`, `cargo clippy --release --target x86_64-unknown-uefi -- -D warnings`,
  then the host tests: `rustc --test tools/shell_tests.rs --edition=2021 -o build/shell-tests && build/shell-tests`
  (same pattern for `mkimage.rs`, `installer_tests.rs`, `keyboard_tests.rs`, `install.rs`).
- Disk images: `rustc --edition 2021 -O tools/mkimage.rs -o build/mkimage` then
  `./build/mkimage target/x86_64-unknown-uefi/release/libraryos.efi build/init build`.
- Shell/QEMU smoke test: `python tools/shell_smoke.py`.

## Boot in QEMU

- Easiest: `bash build.sh run` — builds everything, then boots `build/LibraryOS.img` in a
  graphical QEMU window (keyboard input reaches the live shell through UEFI ConIn).
  `bash build.sh test` builds and runs the automated serial smoke test (TCP port 45454).
  Boot the ISO instead with `LIBRARYOS_BOOT=iso bash build.sh run`.
- The portable toolchain is used automatically: `build/tools/qemu/qemu-system-x86_64.exe`,
  `build/tools/ovmf/OVMF_CODE.fd` and `build/tools/ovmf/OVMF_VARS.fd` (override with the
  `OVMF_CODE` / `OVMF_VARS` environment variables).
- Manual boot — copy a fresh OVMF vars file every run, then:
  ```bash
  cp build/tools/ovmf/OVMF_VARS.fd build/OVMF_VARS.fd
  build/tools/qemu/qemu-system-x86_64.exe \
    -machine q35 -m 256M -cpu max -vga std -no-reboot -no-shutdown \
    -drive if=pflash,format=raw,readonly=on,file=build/tools/ovmf/OVMF_CODE.fd \
    -drive if=pflash,format=raw,file=build/OVMF_VARS.fd \
    -drive format=raw,file=build/LibraryOS.img
  ```
- First boot enters the **live UEFI shell** (orange title bar, prompt `LibraryOS / >`);
  `install` opens the full-screen installer, `run-init` executes `/init` and drops to the
  kernel shell. The shell also reads COM1, so automation can add
  `-serial tcp:127.0.0.1:PORT,server=on,wait=off` and `-display none` for headless runs —
  see `tools/shell_smoke.py` for the working pattern.

## Shell builtins (`LibraryOS_Linux/src/shell.rs`)

Adding a builtin requires all of: `BUILTIN_NAMES` entry, `help_topic()` entry (enforced by
the `every_builtin_and_grammar_topic_has_help` test), a `print_help()` listing line, an
`execute_command` match arm, and a regression test in `tools/shell_tests.rs`.
Arm pattern — the `!` is required because `print_*` helpers return `true` on success:

```rust
b"cmd" => self.last_status = i64::from(!print_cmd(self, arguments)),
```

`execute_line` returns "shell still alive", not command status; command status lives in
`last_status`. The test mock VFS differs from the real image VFS (`/etc/versions` exists
only in the mock; real `/etc/os-release` is four quoted lines).

## Destructive operations

`tools/install.rs` and `build/write-usb.cmd` overwrite whole physical disks. They refuse
system/boot disks and mounted volumes and require `LIBRARYOS_CONFIRM` to match the target.
The USB disk number changes between sessions (currently disk 1, `LIBRARYOS` volume on `F:`);
always verify with `Get-Disk` before writing, and run elevated writes via a `.ps1` file
(inline Bash→PowerShell quoting breaks on `&`, `?`, braces).

## Repo conventions

Source-only commits (`build/` is untracked), short imperative subjects, push to
`origin/main` only (never force-push). Commit identity:
`git -c user.name=LibraryOS -c user.email=devcarson88888@users.noreply.github.com commit`.
Keep `LibraryOS_Linux/README.md` in Traditional Chinese when updating docs.
