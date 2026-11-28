# LibraryOS contribution workflow

- Treat each completed feature or bug fix as a separate publishable change.
- Preserve the existing UEFI boot flow, paging, ELF loading, and QEMU test logic unless the task explicitly requires changing them.
- Never commit or push a version with failing validation.
- Do not commit generated binaries or local tool bundles. Keep `build/`, `target/`, `assets/`, `*.img`, `*.iso`, `*.fd`, `*.efi`, `*.elf`, and `*.pdb` ignored.

## Validation before publishing

For source changes, run all of the following from the repository root and require success:

```bash
cargo fmt -- --check
cargo clippy --release --target x86_64-unknown-uefi -- -D warnings
rustc --edition=2021 --test tools/mkimage.rs -o build/mkimage-tests
build/mkimage-tests
bash -n build.sh
bash build.sh test
LIBRARYOS_BOOT=iso bash build.sh test
```

For documentation-only changes, run the relevant formatting or syntax checks; boot smoke tests are not required when no build input changed.

## Commit and push

1. Run `git status --short` and confirm there are source changes. If there are none, do not create a commit.
2. Review `git diff` and the ignored-file rules. Stage only intended source/configuration files by explicit path.
3. Review `git diff --cached` before committing. Never stage secrets, generated images, firmware, binaries, or local portable tools.
4. Create a concise commit message describing the completed change and its purpose.
5. Push the new commit to the current branch's configured GitHub remote. Do not force-push, bypass hooks, or change Git configuration.
6. If validation, commit, or push fails, stop and report the failure; do not claim the change was published.

The project owner authorizes this commit-and-push workflow for validated changes. Pushing remains limited to the configured LibraryOS GitHub repository and the current branch.
