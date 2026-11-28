# LibraryOS

LibraryOS 是一個從零開始的 Rust、x86_64、UEFI 原生輕量內核。**它不是 Linux，也沒有修改或嫁接 Linux 原始碼。** 目前實作目標是讓靜態連結的 Linux x86_64 程式透過標準 Linux syscall ABI 在 LibraryOS 上執行。

本階段只提供文字主控台與基礎系統呼叫；圖形桌面、視窗系統、程序排程與完整 POSIX 環境都不在本次範圍。

## 目前能力

- 只走 UEFI，不提供 Legacy BIOS / CSM 開機路徑。
- UEFI 載入器直接以 64 位元長模式執行，呼叫 `ExitBootServices` 後切換到自建分頁表。
- 自建 4 GiB identity map、實體頁 bitmap 配置器、4 KiB 使用者頁、NX 權限與 SMEP。
- GOP 軟體繪圖文字控制台，加上 COM1 serial 輸出；沒有 GOP 時仍可使用 serial。
- i8042 / PS/2 輪詢鍵盤輸入，QEMU 圖形視窗中的按鍵可直接送入核心 shell。
- ELF64 `ET_EXEC` 靜態程式載入器，支援多個 `PT_LOAD`、BSS 清零與 Linux 初始堆疊。
- Ring 3 使用者程式、`syscall` / `sysret`、最小 GDT / TSS / IDT 與 CPU exception 診斷。
- 單一使用者程序；程式結束後進入內建於核心的互動 shell。
- 內建一個靜態 Linux ABI 範例，實際測試 `write`、`open`、`read`、`mmap`、`exit`。

## 系統呼叫清單

| syscall | 編號 | 目前行為 |
| --- | ---: | --- |
| `read` | 0 | 讀取 `/init` 或 `/etc/os-release`；stdin 目前回傳 EOF |
| `write` | 1 | fd 1 / 2 輸出到 GOP 文字主控台與 COM1 serial；驗證使用者緩衝區、零長度寫入與 errno |
| `open` | 2 | 開啟 `/init`、`init`、`/etc/os-release`；目前為唯讀迷你 VFS |
| `mmap` | 9 | 僅支援 `MAP_PRIVATE\|MAP_ANONYMOUS`、`fd=-1`、offset 0；配置清零的使用者頁 |
| `exit` | 60 | 顯示結束狀態並進入核心 shell |
| `exit_group` | 231 | 與 `exit` 相同，供靜態 runtime 使用 |

不支援的 syscall 回傳 `-ENOSYS`。其他 Linux 常數、fd 語意與 errno 僅實作到上述功能所需範圍。

## 目錄結構

```text
LibraryOS/
└── LibraryOS_Linux/
    ├── Cargo.toml
    ├── README.md
    ├── build.sh
    ├── rust-toolchain.toml
    ├── src/
    │   ├── main.rs          # UEFI 入口、ExitBootServices、內核啟動
    │   ├── memory.rs        # 分頁、實體頁配置器、內核 bump heap
    │   ├── elf.rs           # ELF64 靜態程式載入器
    │   ├── syscall.rs       # Linux x86_64 syscall 表與迷你 VFS
    │   ├── shell.rs         # 核心互動 shell 與命令列解析
    │   ├── keyboard.rs      # i8042 / PS/2 輪詢與 scancode set 1 解碼
    │   ├── console.rs       # UEFI console、GOP 文字輸出、COM1
    │   ├── uefi.rs          # 最小 UEFI ABI 與 protocol 定義
    │   └── arch/x86_64.rs   # GDT/TSS/IDT、MSR、syscall/sysret、I/O
    ├── userspace/
    │   ├── hello.rs         # 無 libc 的靜態 Linux ABI 測試程式
    │   └── linker.ld
    ├── tools/mkimage.rs     # 無外部依賴的 FAT16 + ISO9660 打包器
    ├── tools/shell_tests.rs # shell 命令列解析 host 測試入口
    ├── tools/keyboard_tests.rs # PS/2 scancode 解碼 host 測試入口
    └── assets/boot/
        ├── EFI/BOOT/BOOTX64.EFI
        └── LIBOS/INIT
```

## 環境需求

- Rust nightly（`alloc_error_handler` 目前需要 nightly feature）。
- Rust targets：`x86_64-unknown-uefi`、`x86_64-unknown-none`。
- QEMU：`qemu-system-x86_64`。
- OVMF：`OVMF_CODE.fd`，建議搭配 `OVMF_VARS.fd`。
- Git Bash / WSL / Linux shell 來執行 `build.sh`。

不需要 Linux kernel source、GNU `mtools`、`xorriso`、C compiler 或外部 Rust crate。`tools/mkimage.rs` 會直接產生 FAT16 ESP 磁碟與 ISO9660；ISO 的 El Torito UEFI boot image 是內嵌的 4 MiB FAT16 ESP 映像，可被 OVMF 當作虛擬磁碟開機。

## 建置

```bash
cd LibraryOS/LibraryOS_Linux
rustup target add x86_64-unknown-uefi x86_64-unknown-none
bash build.sh
```

產物：

- `target/x86_64-unknown-uefi/release/libraryos.efi`：UEFI PE32+ 應用程式。
- `build/init`：靜態 Linux x86_64 ELF 範例。
- `build/LibraryOS.img`：MBR + 64 MiB FAT16 EFI System Partition。
- `build/LibraryOS.iso`：ISO9660，內嵌 4 MiB FAT16 ESP 作為 OVMF El Torito boot image。
- `build/staging/`：與上述映像內容相同的檔案樹。

只執行 `cargo build --release` 也會編譯 EFI 和內嵌的 init ELF，但不會打包磁碟 / ISO。

## 開發驗證

不需要 QEMU 即可檢查 Rust 程式與映像打包邏輯：

```bash
cargo fmt -- --check
cargo clippy --release --target x86_64-unknown-uefi -- -D warnings
rustc --test tools/mkimage.rs --edition=2021 -o build/mkimage-tests
build/mkimage-tests
rustc --test tools/shell_tests.rs --edition=2021 -o build/shell-tests
build/shell-tests
rustc --test tools/keyboard_tests.rs --edition=2021 -o build/keyboard-tests
build/keyboard-tests
bash -n build.sh
```

packager 測試會檢查 FAT16 BPB、FAT 鏈結、目錄中的 `BOOTX64.EFI` 8.3 名稱、ISO9660 描述項、路徑表、目錄與 El Torito UEFI catalog。shell 測試會檢查 Enter、CRLF、Backspace、Ctrl-C、輸入溢位、命令列解析、`uname` 選項、虛擬路徑與 `free` 單位；keyboard 測試會檢查字母、Shift、Caps Lock、Ctrl-C、標點與 extended scancode。

## 專案內可攜 QEMU 與 OVMF

不需要全域安裝 QEMU 或 OVMF。把可攜版工具放在以下目錄後，`build.sh` 會自動優先使用：

```text
build/tools/qemu/qemu-system-x86_64.exe
build/tools/ovmf/OVMF_CODE.fd
build/tools/ovmf/OVMF_VARS.fd
```

目前準備的是 QEMU 9.0.93 可攜版，以及 2 MiB 的 OVMF split code/vars flash。`build/tools/` 屬於本機建置產物，已由 `.gitignore` 排除；如需在其他機器重現，可自行準備相同目錄結構，或繼續用 `OVMF_CODE`、`OVMF_VARS` 與 `PATH` 指定系統工具。

## QEMU + OVMF 測試

先確認 OVMF 路徑。Linux 常見位置是 `/usr/share/OVMF/OVMF_CODE.fd`；也可以明確指定：

```bash
export OVMF_CODE=/path/to/OVMF_CODE.fd
export OVMF_VARS=/path/to/OVMF_VARS.fd
```

啟動 ESP 磁碟：

```bash
bash build.sh run
```

啟動 ISO：

```bash
LIBRARYOS_BOOT=iso bash build.sh run
```

自動 smoke test：

```bash
bash build.sh test
# 或 LIBRARYOS_BOOT=iso bash build.sh test
```

`build.sh` 會把 OVMF vars 複製到 `build/OVMF_VARS.fd`，避免修改系統共用的 firmware vars。測試成功 marker 是：

```text
LibraryOS: static Linux ELF running
os-release:
NAME="LibraryOS"
...
mmap: ok
exit: 0
LibraryOS: process exited with status 0
```

序列輸出位於 `build/qemu-serial.log`；磁碟與 ISO 測試另分別保留 `build/qemu-serial-disk.log` 和 `build/qemu-serial-iso.log`。GOP 文字主控台需要 QEMU 顯示裝置；`-display none` 時仍可完整檢查 serial log。

## 核心互動 shell

`bash build.sh run` 會開啟 QEMU 圖形視窗並使用 `-serial stdio`；滑鼠點擊視窗取得焦點後，鍵盤會經由 PS/2 進入 shell，不需要把指令打進 terminal。內建 init 執行 `exit` 後，會先保留既有的結束狀態 marker，接著進入核心 shell；自動 smoke test 在成功 marker 出現後就關閉 QEMU，因此不會等待互動。

目前命令：

- `help`：顯示命令清單。
- `echo [text]`：印出後續文字。
- `uname [-a|-s|-r|-m]`：顯示系統名稱、版本、架構或完整資訊。
- `pwd`：顯示虛擬根目錄 `/`。
- `whoami`：顯示目前核心 shell 身分 `root`。
- `ls [path]`：列出內建虛擬檔案；預設列出 `/`，也支援 `/etc`。
- `cat <path>`：讀取 `/etc/os-release`；`/init` 會辨識為二進位檔。
- `free [-b|-k|-m]`：以 bytes、KiB 或 MiB 顯示實體記憶體總量、已用量與可用量。
- `clear`：清除 GOP 文字主控台，並向 serial terminal 送出 ANSI clear sequence。
- `exit`：停止 CPU；需手動關閉 QEMU 視窗。

這些是核心內建命令，不是額外啟動的使用者程式；`ls` 與 `cat` 操作的是現有迷你 VFS 的虛擬項目，不表示已有完整磁碟檔案系統。

輸入支援 ASCII 字元、Enter（CR / LF）、Backspace 或 Delete，以及 Ctrl-C 取消目前輸入列。shell 會回顯輸入並在 Enter 後解析命令；它直接輪詢 PS/2 與 COM1，不依賴中斷，也不是使用者程序或 `read` syscall 的 tty 實作。

## 手動 QEMU 指令

```bash
qemu-system-x86_64 \
  -machine q35 -m 256M -cpu max -vga std \
  -drive if=pflash,format=raw,readonly=on,file=/path/to/OVMF_CODE.fd \
  -drive if=pflash,format=raw,file=build/OVMF_VARS.fd \
  -drive format=raw,file=build/LibraryOS.img \
  -serial file:build/qemu-serial-manual.log \
  -no-reboot -no-shutdown
```

此手動指令會保留 QEMU 的預設圖形顯示；點擊視窗後即可直接輸入 shell 指令。

## 目前限制與後續方向

- 只支援靜態 `ET_EXEC`；不支援動態 linker、靜態 PIE / `ET_DYN`、glibc 完整啟動。
- ELF 載入器會拒絕頁階重疊的 `PT_LOAD`，以及與固定初始堆疊重疊的載入段。
- 迷你 VFS 只有 `/init` 與 `/etc/os-release`，沒有真正的磁碟檔案系統、pipe 或程序建立；shell 的 `ls` / `cat` 只存取這些內建項目，`read` stdin 仍回傳 EOF，PS/2 / COM1 輸入是獨立路徑。
- `mmap` 只有匿名私有映射；沒有 `munmap`、檔案映射、`MAP_FIXED` 或共享記憶體。
- 單 CPU、單程序、無排程、無訊號、無網路、無中斷驅動；離開 UEFI 後保持中斷關閉，shell 以輪詢方式讀取 PS/2 與 COM1。
- 鍵盤支援 i8042 / PS/2 scancode set 1 與 USB legacy emulation 的基本按鍵；尚無完整 USB 驅動、IRQ 鍵盤處理或方向鍵編輯。
- 身份映射與實體頁 bitmap 初始上限為 4 GiB；GOP framebuffer 也需位於此範圍。
- 內核 heap 是 1 MiB bump allocator，`dealloc` 目前不回收；實體頁配置器可釋放單頁。
- 真實主機移植前仍需處理 ACPI、APIC、中斷、較高實體位址、不同 GOP pixel format、安全開機與驅動程式。

GUI 桌面與視窗系統會在文字主控台、記憶體管理與 syscall 基礎穩定後再加入。
