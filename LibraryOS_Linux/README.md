# LibraryOS

LibraryOS 是一個從零開始的 Rust、x86_64、UEFI 原生輕量內核。**它不是 Linux，也沒有修改或嫁接 Linux 原始碼。** 它實作一層 Linux x86_64 syscall ABI 相容介面，讓代表性 Linux ELF 程式直接在 Ring 3 執行。

目前支援經過實測的靜態程式、靜態 PIE，以及使用 musl / glibc dynamic linker 的簡單程式；這不等於支援所有 Linux 發行版或所有 Linux 程式。核心已有 timer interrupt、Ring 3 使用者模式、round-robin scheduler，以及 `fork`、基本 `clone`、`execve`、`wait4` 與每程序分頁表；尚不是完整 POSIX 作業系統。

## 目前能力

- 只走 UEFI，不提供 Legacy BIOS / CSM 開機路徑。
- UEFI 載入器以 64 位元長模式執行，呼叫 `ExitBootServices` 後切換到自建分頁表。
- 自建 4 GiB 高階 direct map、實體頁 bitmap 配置器、4 KiB 使用者頁、NX 權限與 SMEP。
- GOP 軟體繪圖抗鋸齒 ASCII 文字控制台、橘色標題列與黑底 shell、UEFI text output fallback，加上 COM1 serial 輸出。
- i8042 / PS/2 輪詢鍵盤輸入，QEMU 圖形視窗中的按鍵可直接送入 live 或核心 shell。
- 首次開機進入 live UEFI shell；`install` 在 `ExitBootServices` 前以磁碟優先的精靈流程，安全安裝到既有 EFI 分割區或整顆 MBR／GPT 磁碟。
- 版本字串統一由 `Cargo.toml` 的 package version 產生，`uname`、banner、installer 與 `/etc/os-release` 使用同一版本。
- `update` 可離線比對版本並驗證更新套件；`upgrade` 可把較新的套件安裝到另一個 EFI 分割區。
- live UEFI 模式可透過 firmware 的 WiFi2 protocol 掃描、連線與中斷 WiFi；核心模式沒有網路堆疊或 WiFi 驅動程式。
- ELF64 `ET_EXEC` / `ET_DYN` 載入器，支援多個 `PT_LOAD`、BSS 清零、`PT_INTERP`、`PT_PHDR`、Linux 初始堆疊與 auxv。
- Ring 3 使用者程式、`syscall` / `sysret`、最小 GDT / TSS / IDT、8259 PIC 與 100 Hz PIT timer interrupt。
- 最多 32 個 task 的單 CPU round-robin preemptive scheduler、每 task 獨立 kernel stack、XMM／MXCSR 狀態保存、深拷貝 fork 分頁表與延遲 zombie 回收。
- 使用者映射不可覆寫 kernel image 或 framebuffer 的 identity mapping；分頁表配置失敗會向 `fork` / `execve` 回傳錯誤而不是 panic。
- `fork`、基本 fork 語意 `clone`、`execve`、`wait4`、程序睡眠 / yield、monotonic clock 與 futex wait / wake / timeout；初始程序結束後回到核心互動 shell。
- 開機前把 ESP 內容預載到 `LoaderData`，形成唯讀、大小寫不敏感的記憶體 VFS。
- FAT32 ESP 磁碟與 ISO9660 映像；ISO 的 El Torito boot image 使用 16 MiB FAT16 live ESP，根目錄另含完整的 64 MiB FAT32 可寫入磁碟映像。

## Linux ELF 相容範圍

已實際通過 QEMU + OVMF smoke test 的類別：

- 無 libc 的靜態 x86_64 `ET_EXEC`。
- 真實 Zig / musl 靜態連結程式。
- 自備 runtime 自我重定位的 `ET_DYN` static PIE，包含 `R_X86_64_RELATIVE`。
- 以 musl dynamic linker 啟動的簡單動態程式。
- 以 Debian multiarch glibc dynamic linker 啟動的簡單動態程式。
- 使用 `openat`、`newfstatat`、`getdents64` 列舉唯讀 VFS 的程式。

動態 linker 由程式自己的 `/lib64/ld-*.so*` 或 musl loader 執行；LibraryOS 只負責載入主程式與 interpreter、建立初始堆疊和提供 syscall。`DT_NEEDED`、符號解析、一般動態重定位、TLS 與 constructor 由 linker/runtime 處理，不是核心內的 Linux linker 複製品。

打包器把 shared libraries 以 FAT 安全的 8.3 別名放在 `/LIBOS`，例如 `LD.SO`、`LIBC.SO`、`LIBM.SO`；VFS 另在 `/lib`、`/lib64` 列出這些別名，ELF loader 可經由 VFS 找到 interpreter。

## 系統呼叫子集

| 類別 | syscall | 目前行為 |
| --- | --- | --- |
| 輸出 / 輸入 | `read`、`write`、`readv`、`writev`、`pread64` | fd 1 / 2 輸出到 console 與 serial；stdin 回傳 EOF；可讀取唯讀檔案 |
| 檔案描述子 | `open`、`openat`、`close`、`getdtablesize` | 最多 64 個 fd；支援 `AT_FDCWD`、目錄 fd 與相對路徑；不接受寫入 / 建立 / 截斷 |
| 檔案狀態 | `stat`、`lstat`、`fstat`、`newfstatat` | 回報 regular file、character device 與 directory 的基本 `struct stat` |
| 目錄 | `getdents64`、`lseek` | 回傳 `linux_dirent64`；目錄支援 `SEEK_SET` / `SEEK_CUR`；目錄不可用 `read` |
| 目錄 / 路徑 | `getcwd`、`chdir`、`fchdir`、`access`、`faccessat`、`faccessat2` | 支援程序工作目錄、`.` / `..` 正規化與唯讀存在性檢查 |
| 連結 | `readlink`、`readlinkat` | `/proc/self/exe` 回傳 `/init`；VFS 沒有一般 symlink |
| 記憶體 | `mmap`、`mprotect`、`munmap`、`brk`、`madvise` | 每程序獨立匿名與檔案映射、`MAP_FIXED`、`MAP_FIXED_NOREPLACE`、頁權限修改與 heap 擴縮；`MAP_SHARED` 回傳 `-ENOSYS`；fork 深拷貝使用者分頁表 |
| 執行緒 / runtime | `arch_prctl`、`set_tid_address`、`set_robust_list`、`rseq`、`futex` | 支援 x86_64 FS/GS 與 musl/glibc 啟動所需的基本行為；`rseq` 回傳 `-ENOSYS`；futex 提供 wait、wake 與 timeout |
| 程序 | `fork`、`clone`、`execve`、`wait4` | 建立私有地址空間子程序、基本 fork 語義 clone、載入新 ELF、等待特定或任一子程序並取得 exit status |
| 身分 / 程序 | `getpid`、`gettid`、`getppid`、`getuid`、`geteuid`、`getgid`、`getegid` | 回傳真實 pid / tid / ppid；目前 uid / gid / euid / egid = 0 |
| CPU / 隨機 | `sched_getaffinity`、`sched_yield`、`getrandom` | 回報 CPU 0 的 mask；`sched_yield` 觸發 round-robin 排程；`getrandom` 為核心內的偽隨機來源 |
| 限制 | `prlimit64` | 回報 fd 上限與基本 stack / address-space 限制 |
| 系統資訊 | `uname` | 回報 LibraryOS 名稱、版本與 `x86_64` |
| Shell 時鐘 | `date` | 直接讀取 CMOS RTC，輸出 `YYYY-MM-DD HH:MM:SS` |
| 時間 | `time`、`gettimeofday`、`clock_gettime`、`nanosleep` | 提供 100 Hz monotonic clock、可遞增時間與會阻塞目前 task 的 sleep |
| 訊號 | `rt_sigaction`、`rt_sigprocmask`、`sigaltstack` | 最小相容回傳；不提供真實訊號投遞 |
| 結束 | `exit`、`exit_group` | 將 task 轉為 zombie 並通知 parent；PID 1 結束時印出狀態並回到核心 shell |

不支援的 syscall 會印出診斷並回傳 `-ENOSYS`。`ioctl` 與 `tgkill` 目前也回傳 `-ENOSYS`。fd、errno、clock、futex 與訊號語意只實作到上述相容子集，不是完整 Linux 核心。

## VFS 與映像內容

開機時递归掃描 ESP，深度最多 8 層，最多預載 64 個非空檔案；單檔上限 32 MiB，全部預載內容上限 96 MiB。路徑上限 255 bytes，檔名只接受 ASCII。VFS 在 `ExitBootServices` 後仍可使用，但不可寫入。

內建目錄包含 `/bin`、`/dev`、`/etc`、`/lib`、`/lib64`、`/libos`、`/proc`、`/proc/self`、`/sbin`、`/tmp`、`/usr`、`/usr/bin`、`/usr/lib`；其他目錄由預載檔案路徑推導。`/etc/os-release` 與 `/init` 另作為內建項目加入。

## 目錄結構

```text
LibraryOS/
└── LibraryOS_Linux/
    ├── Cargo.toml
    ├── Makefile             # make install / install-image / install-disk
    ├── README.md
    ├── build.rs              # 編譯並嵌入預設 init ELF
    ├── build.sh
    ├── install.sh            # 不需 GNU Make 的安裝入口
    ├── rust-toolchain.toml
    ├── src/
    │   ├── main.rs           # UEFI 入口、ExitBootServices、內核啟動
    │   ├── memory.rs         # 分頁、實體頁配置器、kernel bump heap
    │   ├── elf.rs            # ELF64 static / PIE / dynamic 載入
    │   ├── scheduler.rs      # task、round-robin 排程、context switch、fork/wait
    │   ├── syscall.rs        # Linux x86_64 syscall 表與每程序狀態
    │   ├── vfs.rs            # ESP 預載、唯讀 VFS、目錄列舉
    │   ├── version.rs        # Cargo package version 的統一版本字串
    │   ├── sha256.rs         # 無配置 SHA-256 更新套件檢查
    │   ├── upgrade.rs        # 離線更新套件解析與版本比較
    │   ├── wifi.rs           # live UEFI WiFi2 掃描／連線／中斷
    │   ├── net.rs            # live UEFI DHCP4／DNS4／TCP4 網路連線
    │   ├── ssh.rs            # OpenSSH 風格 SSH-2.0 用戶端（live UEFI）
    │   ├── crypto.rs         # 無配置 Curve25519／Ed25519／ChaCha20-Poly1305／SHA-512
    │   ├── installer.rs      # live UEFI Block I/O 磁碟區／磁碟安裝器
    │   ├── shell.rs          # live / 核心互動 shell、AST 執行與內建命令
    │   ├── shell/parse.rs    # Bash 風格 tokenizer、多行 parser 與 AST
    │   ├── shell/arithmetic.rs # 無配置的整數算術求值器
    │   ├── keyboard.rs       # i8042 / PS/2 scancode set 1 解碼
    │   ├── console.rs        # UEFI console、GOP 文字輸出、COM1
    │   ├── font.rs           # 抗鋸齒 ASCII font atlas
    │   ├── uefi.rs           # 最小 UEFI ABI 與 protocol 定義
    │   └── arch/x86_64.rs    # GDT/TSS/IDT、MSR、syscall/sysret、I/O
    ├── userspace/
    │   ├── hello.rs          # 無 libc 的靜態 Linux ABI 與多程序整合測試
    │   ├── exec_target.rs    # 用於驗證 execve 的最小靜態 ELF
    │   └── linker.ld
    ├── tools/mkimage.rs      # 無外部依賴的 FAT32 / FAT16 + ISO9660 打包器
    ├── tools/install.rs      # 主機端安裝映像與實體磁碟寫入工具
    ├── tools/shell_tests.rs  # shell、parser、算術與編輯 host 測試入口
    ├── tools/installer_tests.rs # UEFI 磁碟安裝器 host 測試入口
    ├── tools/keyboard_tests.rs # PS/2 scancode 解碼 host 測試入口
    └── assets/boot/          # 建置後產生，已由 .gitignore 排除
```

## 環境需求

- Rust nightly（`alloc_error_handler` 目前需要 nightly feature）。
- Rust targets：`x86_64-unknown-uefi`、`x86_64-unknown-none`。
- QEMU：`qemu-system-x86_64`；`vmware` 模式另需 `qemu-img`（放在 `build/tools/qemu/` 會自動使用）。
- OVMF：`OVMF_CODE.fd`，建議搭配 `OVMF_VARS.fd`。
- Git Bash / WSL / Linux shell 來執行 `build.sh`。
- GNU Make 可選，僅用於 `make install`；Windows 也可直接用 `bash install.sh`。

不需要 Linux kernel source、GNU `mtools`、`xorriso`、C compiler 或外部 Rust crate。`tools/mkimage.rs` 會直接產生 64 MiB FAT32 ESP 磁碟與 ISO9660；ISO 的 El Torito UEFI boot image 是 16 MiB FAT16 live ESP，並同時把完整 64 MiB FAT32 ESP + MBR 磁碟映像放在根目錄 `LIBRARYOS.IMG;1`。El Torito 的單一 boot image sector count 只有 16 bit（最多 65,535 個 512-byte sector），小於標準 FAT32 最少 65,525 個 cluster 加上 metadata 所需的空間，因此 ISO live ESP 保留 FAT16 stub；可安裝磁碟與安裝器皆使用 FAT32。

## 建置

```bash
cd LibraryOS/LibraryOS_Linux
rustup target add x86_64-unknown-uefi x86_64-unknown-none
bash build.sh
```

產物：

- `target/x86_64-unknown-uefi/release/libraryos.efi`：UEFI PE32+ 應用程式。
- `build/init`：預設靜態 Linux x86_64 ELF 範例。
- `build/LibraryOS.img`：MBR + 64 MiB FAT32 EFI System Partition，保留給舊式 x86_64 UEFI。
- `build/LibraryOS.iso`：ISO9660，內嵌 16 MiB FAT16 ESP 作為 OVMF El Torito boot image，並在根目錄提供完整的 `LIBRARYOS.IMG;1`（內容等同 FAT32 的 `LibraryOS.img`）。ISO／IMG 的 live installer 可另外安裝到既有 GPT 或 MBR ESP。
- `build/LibraryOS.update`：離線更新套件；映像內的 `/LIBOS/UPDATE.BIN` 是同一份套件，`/LIBOS/VERSION` 是版本檔。
- `build/staging/`：與 ESP 內容相同的檔案樹。
- `build/vmware/`：`bash build.sh vmware` 產生的 VMware 磁碟與 VM 設定。

只執行 `cargo build --release` 也會編譯 EFI 和內嵌的 init ELF，但不會打包磁碟 / ISO。

## 從 live 系統安裝到磁碟區或磁碟

`build/LibraryOS.img` 與 `build/LibraryOS.iso` 首次開機都會進入 **live UEFI shell**，不會自動執行 `/init`。開機過程會先在畫面與 serial 印出 Linux 風格的分階段 boot log（`[  OK  ] UEFI boot services`、`kernel image reserved`、`framebuffer console`、`COM1 serial output`、`read-only VFS`、`disk installer`、`WiFi firmware interface`），每階段間以 firmware Stall 服務短暫停頓，最後進入 `LibraryOS live UEFI mode` 提示與 live shell。Shell 使用橘色標題列、黑色背景與抗鋸齒 ASCII 文字，標題列在內容捲動時保持不變。提示字元會顯示目前目錄，例如 `LibraryOS / >` 與 `LibraryOS /test/ >`；在提示字元輸入 `install`，會開啟 Ubuntu Server 風格的全螢幕安裝介面：橘色標題列、黑色背景、狀態色彩、選項列、input box 與底部快捷鍵提示。介面依 GOP 解析度調整欄位，不使用 cell buffer；離開 installer 後會恢復相同風格的 shell。

安裝流程分成獨立的磁碟、儲存方式、EFI 分割區、review、進度與完成頁面。確認前不會寫入目標：

```text
LibraryOS / > install

LibraryOS installer
[1/3] Select target disk
  1: 160 MiB, GPT - EFI partition mode only
Select disk number, or type cancel: 1
[2/3] Choose installation type
[1] EFI partition    Keep other partitions (recommended)
[2] Entire disk      Erase all partitions (advanced)
Select installation type [1]: 1
```

鍵盤操作：

- `Up` / `Down`：移動選項；不可用的項目會跳過。
- `Enter`：確認目前選項；輸入方塊則用來提交確認文字。
- `Space`：在 EFI partition 與 Entire disk 之間切換。
- `Esc`：在儲存方式或分割區頁返回上一頁；在磁碟選擇或 review 頁取消。
- `Ctrl-C` 或輸入 `cancel`：取消整個 `install`。
- serial 自動化仍可用數字、`partition` / `p`、`disk` / `d`、`cancel`，以及 ANSI `ESC [ A/B/C/D/H/F` 方向鍵序列；UEFI 鍵盤優先，serial 作為 fallback。

### 安裝到既有 EFI 分割區

EFI partition 模式類似 Windows 的「安裝到分割區」：支援 GPT EFI System Partition，也支援 MBR 型別 `0xEF`。選完磁碟後，精靈列出分割區狀態並要求選擇編號，最後同時確認磁碟與分割區編號：

```text
Partition mode keeps the partition table and other partitions unchanged.
[3/3] Select EFI partition
EFI partitions on disk 1
  partition 1, GPT, 1 MiB, start LBA 2048 - not an EFI System partition
  partition 2, GPT, 64 MiB, start LBA 8192 - Windows EFI volume; protected
  partition 3, GPT, 64 MiB, start LBA 139264 - empty - selectable
Select EFI partition number, or type cancel: 3
Review and confirm
  partition 3, GPT, 64 MiB, start LBA 139264 - only this partition will be formatted
Type ERASE DISK 1 PARTITION 3 exactly to confirm: ERASE DISK 1 PARTITION 3
Installing LibraryOS...
LibraryOS: installation complete
```

可格式化的目標包含空白 FAT32 ESP、未格式化 ESP、含非 Windows 資料的 ESP，以及既有 LibraryOS ESP；後三者會在選單明確標示 `contains data - will be formatted` 或 `LibraryOS - will be formatted`。Windows ESP（包含 `\EFI\Microsoft`、短別名與 LFN）、無效或無法讀取的磁碟區一律保護，不會要求確認或寫入。分割區至少 64 MiB，安裝器會依實際容量重新計算 FAT32 大小，不強制使用 64 MiB；超過目前 FAT32 配置上限的磁碟區會標記為不支援。

若磁碟沒有安全目標，安裝器會直接停止：

```text
No installable EFI partition is available on this disk.
Windows ESPs and unreadable or invalid volumes are protected.
Use entire-disk mode only for a dedicated non-system disk.
install: no installation target
```

GPT 安裝前會驗證 protective MBR、primary／backup GPT headers、header CRC32、partition-entry array CRC32、兩份 array 完全一致、可用 LBA 範圍、partition GUID 與邊界，以及分割區不重疊。目前支援最多 128 個 GPT partition entries；invalid GPT 會整顆磁碟拒絕，不嘗試修復或改寫 metadata。分割區模式不會建立 hybrid MBR，也不會把 GPT 轉成 MBR。

### 安裝到整顆磁碟

Entire disk 模式接受空白磁碟、既有 MBR 磁碟或有效 GPT 磁碟，並建立 64 MiB FAT32 EFI System Partition：

```text
Select installation type [1]: 2
Existing GPT metadata will be removed.
Review and confirm
  disk 1, 160 MiB - the entire disk will be erased
Type ERASE DISK 1 exactly to confirm: ERASE DISK 1
Installing LibraryOS...
LibraryOS: installation complete
```

整碟模式只適用於專用非系統磁碟。目前開機媒體、裝有受保護 ESP 資料的磁碟，以及無法安全解析分割表的磁碟會在顯示 review 或寫入前拒絕。GPT 轉 MBR 時會清除 primary header、primary partition array、backup partition array 與 backup header，再寫入新 MBR，並讀回確認；若 GPT metadata 與新安裝區域重疊，會在確認前拒絕。

安全限制：

- EFI partition 模式不會寫入 LBA 0 或 GPT metadata，所有檔案系統寫入都限制在選取分割區的 LBA 範圍內；protective MBR、兩份 GPT 與其他分割區都保留不變。
- Disk mode 仍建立 MBR + 64 MiB FAT32 ESP，`LibraryOS.img` 也維持 MBR 格式，讓不支援 GPT 的舊式 x86_64 UEFI 電腦仍可開機。
- Disk mode 需要至少 65 MiB；EFI partition mode 要求選取的分割區至少 64 MiB。兩者都只接受可寫入、512-byte block、I/O alignment 不超過 4096 bytes 的媒體。
- `install` 會列出偵測結果與拒絕原因；LibraryOS 開機媒體及裝有 LibraryOS 的來源磁碟會受到保護。**永遠不要選擇 Windows 系統碟或開機碟。**
- EFI partition 模式必須輸入完全相符的 `ERASE DISK <磁碟編號> PARTITION <分割區編號>`；Disk mode 必須輸入 `ERASE DISK <磁碟編號>`。輸入 `cancel` 或不符的確認文字會取消，尚未寫入任何資料。
- 安裝後會讀回檢查 ESP boot sector；Disk mode 另外讀回檢查新建的 MBR，並在清除 GPT metadata 後逐 sector 驗證。firmware 回報 `EFI_UNSUPPORTED` 的 flush 仍視為完成，其他寫入錯誤會停止安裝。

進度頁只顯示實際執行中的階段，包含 FAT32 boot sector／metadata、FAT tables、EFI directories、boot files 複製、flush、GPT metadata 清除、MBR 寫入與讀回驗證。完成後會顯示 Installation complete，並等待 `Enter`、`Esc` 或 `Ctrl-C` 才返回 shell；serial 仍保留 `LibraryOS: installation complete` 標記供自動化使用。

完成後移除安裝媒體，從 UEFI 開機選單選擇目標 EFI 磁碟區；目標同樣會先進入 live shell，輸入 `run-init` 才離開 UEFI、執行 `/init` 並進入核心 shell。安裝器寫入標準 fallback path `\EFI\BOOT\BOOTX64.EFI`，但不建立 UEFI `Boot####` variable；若主機韌體沒有自動列出 target，請在 firmware setup 中手動選擇該 EFI 檔案。兩種模式都會複製 `/EFI/BOOT/BOOTX64.EFI`、`/LIBOS/INIT` 及 `/LIBOS` 中的 shared libraries。

live shell 的 `install` 在 `ExitBootServices` 前直接使用 UEFI Block I/O；核心內的 VFS 仍然是唯讀，沒有可寫檔案系統。

## 離線版本檢查與升級

每次建置會把同一版本的 `BOOTX64.EFI`、`INIT`、`VERSION` 與 `/LIBOS` 額外檔案打包成 `build/LibraryOS.update`，並放進映像的 `/LIBOS/UPDATE.BIN`。套件格式以 `LIBOSUP1` 開頭，包含版本、檔案數量、body 長度、版本與 body 的 SHA-256，以及每個檔案的名稱與內容；解析器會檢查邊界、重複名稱、路徑字元、必要的 boot 檔案、`VERSION` 與套件版本一致性及尾端資料。套件也受限於 VFS 單檔 32 MiB 上限。

```text
LibraryOS / > update
Current version: 0.1.0
Available version: 0.2.0
A newer version is available.
Package checksum: verified (SHA-256; not digitally signed)

LibraryOS / > upgrade /LIBOS/UPDATE.BIN
```

- `update [PACKAGE]` 只讀取套件、驗證 SHA-256 並比較版本，不會寫入磁碟；預設路徑是 `/LIBOS/UPDATE.BIN`。
- `upgrade [PACKAGE]` 只接受數字元件比執行中版本更新的套件，並開啟 installer 的 volume-only 流程。
- SHA-256 只能偵測損毀，**不是數位簽章**；請只使用自己建立或已另行確認來源的套件。
- `upgrade` 不會覆寫目前開機的磁碟，也不會提供 A/B 或 rollback。它會格式化所選的另一個 EFI 分割區，分割區表與其他分割區保留不變，但該 ESP 內原有內容會銷毀。
- 升級完成後，目標 ESP 會保留同一份 `/LIBOS/UPDATE.BIN`，之後可再次執行 `update` 檢查版本。

## WiFi（live UEFI）

`wifi` 使用 UEFI `EFI_WIRELESS_MAC_CONNECTION_II_PROTOCOL`（WiFi2），只在 `ExitBootServices` 前的 live shell 可用：

```text
LibraryOS / > wifi status
wifi: UEFI WiFi2 adapter available
wifi: last reported state: disconnected
wifi: secured networks use credentials managed by UEFI firmware

LibraryOS / > wifi scan
LibraryOS / > wifi connect "MyNetwork"
LibraryOS / > wifi disconnect
```

若主機或 QEMU 沒有提供 WiFi2 adapter，命令會明確回報不可用，不會假裝連線成功。WiFi2 沒有直接傳入 WPA／WPA2 passphrase 的參數，因此加密網路必須已有 firmware 管理的連線設定檔；LibraryOS 不儲存密碼。IP 配置與網際網路連線同樣交由 UEFI 網路驅動處理。

核心模式沒有 PCIe WiFi 驅動、802.11、WPA 或 TCP/IP 堆疊；Realtek 8822CE／rtw88 等硬體不能在核心模式直接使用。

## SSH（live UEFI）

`ssh` 是內建的 OpenSSH 風格用戶端，只在 `ExitBootServices` 前的 live shell 可用；它直接使用 UEFI `EFI_DHCP4_PROTOCOL`、`EFI_DNS4_PROTOCOL` 與 `EFI_TCP4_PROTOCOL`，不依賴核心網路堆疊：

```text
LibraryOS / > ssh ssh.github.com
ssh: resolving ssh.github.com
ssh: connecting to 20.205.243.160:22
ssh: exchanging keys
ssh: host key fingerprint: SHA256:+DiY3wvvV6TuJJhbpZisF/zLDA0zPMSvHdkr4UvCOqU
ssh: accept host key for ssh.github.com:22? (y/n) y
ssh: login: git
ssh: password for git:
```

語法為 `ssh [USER@]HOST[:PORT]`，預設連線埠 22。必要時會先取得 DHCP 租約，並以 firmware 的 IP4 設定寫入手動位址、預設閘道與 DNS 伺服器，因此可連到同網段以外的伺服器。

- 金鑰交換使用 `curve25519-sha256`，主機金鑰使用 `ssh-ed25519`；加密為 `chacha20-poly1305@openssh.com`。
- 第一次連線會顯示 OpenSSH 格式的 SHA-256 指紋並要求 `y/n` 確認（TOFU），確認後才送出 NEWKEYS。
- 認證方式只有 `password`，最多嘗試 3 次；不支援公鑰、agent 或 keyboard-interactive。
- 認證成功後要求 `xterm` pty（80×24）與 shell，直接轉送鍵盤輸入與畫面輸出；輸入 `~.` 可強制結束連線。
- 伺服器若只允許公鑰認證（例如 GitHub 的 `git` 使用者），密碼認證會如預期顯示 `ssh: authentication failed`。
- 目前不會儲存主機金鑰（沒有 known_hosts），每次連線都會重新詢問；核心模式沒有 TCP/IP 或 SSH 堆疊。

## 主機端寫入安裝映像

如果要在主機端產生安裝媒體或直接寫入實體磁碟，仍可使用：

```bash
make install
# Windows 沒有 GNU Make 時：
bash install.sh

# 只產生安裝映像
make install-image
bash install.sh image

# 先列出實體磁碟，核對型號、大小與編號
make list-disks
bash install.sh list-disks
```

確認目標後，把完整磁碟映像寫入實體磁碟。以下命令會覆寫目標磁碟的開機磁區與分割表，**目標原有資料可能遺失**：

```bash
# Linux；/dev/sdX 必須是整顆磁碟，不能是分割區
make install DISK=/dev/sdX
DISK=/dev/sdX bash install.sh

# Windows Git Bash；2 必須是 list-disks 顯示的 Number
make install DISK=2
DISK=2 bash install.sh
```

Windows 實體磁碟寫入需要系統管理員權限。主機端工具會拒絕系統碟、開機碟與已掛載分割區，顯示來源與目標容量，並要求輸入完整目標路徑才開始寫入；輸入不符或目標太小會取消。非互動自動化還必須同時設定 `YES=1` 與完全相符的 `LIBRARYOS_CONFIRM`，不建議一般使用。

LibraryOS 只支援 x86_64 UEFI，不支援 Legacy BIOS。實體磁碟安裝已加入安全檢查，但實際開機仍取決於主機 UEFI 實作。

## 測試其他 Linux 程式

用 `LIBRARYOS_INIT` 指定真正要執行的 ELF；動態程式可用 `LIBRARYOS_ROOTFS` 自動打包 loader 與 libraries：

```bash
LIBRARYOS_INIT=/path/to/static-program \
LIBRARYOS_EXPECT='program success marker' \
LIBRARYOS_BOOT=disk bash build.sh --test

LIBRARYOS_INIT=/path/to/dynamic-program \
LIBRARYOS_ROOTFS=/path/to/rootfs \
LIBRARYOS_EXPECT='program success marker' \
LIBRARYOS_BOOT=iso bash build.sh --test
```

也可用 `LIBRARYOS_LD`、`LIBRARYOS_LIBC` 明確指定單一 loader / C library。smoke test 會先等待 live shell，再透過 TCP serial 輸入 `run-init`；成功條件是程序輸出 `LibraryOS: process exited with status 0`，並且存在設定的 `LIBRARYOS_EXPECT` marker。CPU exception、panic、ELF 載入失敗、`ExitBootServices` 失敗、非零結束狀態或 embedded init fallback 都會讓 smoke test 失敗。

預設 init 還是多程序整合測試，會驗證 timer interrupt、初始 stack 對齊、`fork`、XMM 狀態隔離、私有 `mmap`、`MAP_SHARED` 拒絕、`munmap` 不釋放 supervisor 頁與空頁表回收後重映射、`nanosleep`、monotonic clock、阻塞 `wait4`（包含 pid 0 與無子程序 `WNOHANG`）、`execve`、`sched_yield`、futex timeout 與 `mmap` offset overflow；磁碟與 ISO smoke test 都必須完整通過。

## 開發驗證

不需要 QEMU 即可檢查 Rust 程式與映像打包邏輯：

```bash
cargo fmt --all -- --check
cargo clippy --release --target x86_64-unknown-uefi -- -D warnings
rustc --test tools/mkimage.rs --edition=2021 -o build/mkimage-tests
build/mkimage-tests
rustc --test tools/shell_tests.rs --edition=2021 -o build/shell-tests
build/shell-tests
rustc --test tools/installer_tests.rs --edition=2021 -o build/installer-tests
build/installer-tests
rustc --test tools/keyboard_tests.rs --edition=2021 -o build/keyboard-tests
build/keyboard-tests
rustfmt --edition 2021 --check tools/install.rs
rustc --test tools/install.rs --edition=2021 -o build/install-tests
build/install-tests
bash -n build.sh
bash -n install.sh
```

packager 測試檢查 FAT32 BPB、FSInfo、備份 sectors、32-bit FAT 鏈結、8.3 名稱、ISO9660 描述項、路徑表、目錄、El Torito catalog 與完整 ESP 內容，並單獨驗證 ISO 的 FAT16 live stub；shell 測試檢查輸入與游標編輯、quoted token、目錄／變數／alias 狀態、函數與區域變數、位置參數、控制流、算術、陣列、glob、參數擴張、多行續輸、`seq`／`basename`／`dirname`／`sort`／`uniq`／`cut`／`find`／`sleep`／`nano` 等內建命令、nano 編輯與游標事件、錯誤狀態與單程序限制診斷；UEFI installer 測試檢查 FAT 名稱、動態 FAT 配置、MBR primary partition 邊界、空白 FAT32 磁碟區、volume 確認、cluster 配置、FAT／directory 鏈結、數字輸入與 VFS 安裝計畫；keyboard 測試檢查 scancode 解碼；主機端 installer 測試檢查映像複製、實體磁碟路徑與確認比對。

`tools/shell_smoke.py` 會用可攜版 QEMU 開機 `build/LibraryOS.img`，透過 TCP serial 驅動 live shell，依序驗證 `seq`、`basename`、`dirname`、`hostname`、`id`、`which`、`sleep 0`、`cat -n`、`head`、`tail`、`ls -l`、`find`、nano 開啟與 Ctrl+X 離開，最後檢查 `help` 列出新命令。

## 專案內可攜 QEMU 與 OVMF

不需要全域安裝 QEMU 或 OVMF。把可攜版工具放在以下目錄後，`build.sh` 會自動使用：

```text
build/tools/qemu/qemu-system-x86_64.exe
build/tools/ovmf/OVMF_CODE.fd
build/tools/ovmf/OVMF_VARS.fd
```

`build/tools/` 屬於本機建置產物，已由 `.gitignore` 排除；也可用 `OVMF_CODE`、`OVMF_VARS` 與 `PATH` 指定系統工具。

## QEMU + OVMF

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

`build.sh` 會把 OVMF vars 複製到 `build/OVMF_VARS.fd`，避免修改系統共用的 firmware vars。序列輸出位於 `build/qemu-serial.log`；磁碟與 ISO 測試另保留 `build/qemu-serial-disk.log` 和 `build/qemu-serial-iso.log`。smoke test 預設使用 TCP port 45454；若被占用，可用 `LIBRARYOS_QEMU_PORT` 指定其他 port。

## VMware Workstation

```bash
bash build.sh vmware
```

這個模式會先重建磁碟與 ISO，把 `build/LibraryOS.img` 轉成 VMDK，並在 `build/vmware/` 寫出可直接開啟的 VM：

- `build/vmware/LibraryOS.vmdk`：由 MBR + FAT32 ESP 磁碟映像轉換的 VMware 磁碟。
- `build/vmware/LibraryOS.vmx`：`firmware = "efi"`、512 MiB 記憶體、SATA 磁碟、e1000e NAT 網路，序號埠輸出到 `serial.log`。

在 VMware Workstation 直接開啟 `LibraryOS.vmx` 並開機，就會進入與 QEMU 相同的 live shell 與開機 log。VMware 的 UEFI 會提供 SNP、DHCP4、TCP4 與 DNS4，`dhcp`／`ssh` 的行為和 QEMU 一致；關機後 `build/vmware/serial.log` 保留完整 console 輸出。也可以在 VM 設定中把 `build/LibraryOS.iso` 掛成 CD/DVD 改從 ISO 開機，同樣會進入 live shell。

`vmware` 模式需要 `qemu-img`；不在 PATH 時會自動使用 `build/tools/qemu/qemu-img.exe`。VMX 是純文字檔，可直接調整記憶體、CPU 數量或改接其他虛擬網路。

## 互動 shell

`bash build.sh run` 會開啟 QEMU 圖形視窗並使用 `-serial stdio`；滑鼠點擊視窗取得焦點後，鍵盤會經由 UEFI `ConIn` 進入 live shell，firmware 可處理 PS/2 或 USB legacy 鍵盤，不需要把指令打進 terminal。輸入 `install` 開啟磁碟區／磁碟安裝介面；輸入 `run-init` 才會執行內建 init，init 的 `exit` 狀態會保留在輸出中，接著進入核心 shell。

shell 是有狀態的內核元件，不是使用者程序。它維護自己的工作目錄、目錄堆疊、變數、alias、history、最後狀態與 umask；這些 shell 變數不會傳入先前執行的 Linux init。

目前實作的命令與語法：

- 基礎：`help [-dms] [pattern ...]`、`:`、`true`、`false`、`echo`、`printf`、`clear`、`exit`、`logout`；`help variables` 說明內建 shell 變數。
- 目錄：`pwd`、`cd`、`pushd`、`popd`、`dirs`；支援相對路徑、絕對路徑、`cd -` 與 `OLDPWD` / `PWD`。
- 唯讀 VFS 文字工具：`ls`、`cat -n`、`head`、`tail`、`wc`、`grep`、`sort [-r] [-u] [-n]`、`uniq [-c|-d|-u]`、`cut -d DELIM -f LIST`、`find PATH [-name PATTERN] [-type f|d]`。`grep` 是固定字串比對，支援 `-i`、`-n`、`-v`，沒有 regex。
- 測試：`test`、`[ ... ]` 與 `[[ ... ]]`，支援字串、整數比較、`-z`、`-n`、`-e`、`-f`、`-d`、`-s`、`!`；`[[ ... ]]` 另支援 `&&` 與 `||`。
- 系統資訊：`uname`、`date`、`whoami`、`hostname`、`id`、`groups`、`free`、`ulimit`、`umask`、`times`、`hash`。
- 小工具：`which [-a]`、`seq [FIRST [INCREMENT]] LAST`、`basename [SUFFIX]`、`dirname`、`sleep SECONDS ...`；`nano [FILE]` 會在圖形 console 開啟全螢幕編輯器（操作緩衝區，離開時不會存回唯讀 VFS），非圖形 console 會明確回報不可用。
- 變數與陣列：`export`、`readonly`、`declare`、`typeset`、`unset`、`set`、`env`、`printenv`、`printf -v`、`let`、`local`、`shift`；支援索引陣列、陣列指定與 `read -a`／`mapfile`／`readarray`。
- Alias／歷史／補全：`alias`、`unalias`、`history`、`fc`、`type`、`command`、`builtin`、`enable`、`complete`、`compgen`、`compopt`、`bind`。
- 執行／輸入：`eval`、`.`、`source`、`read`、`getopts`、`caller`、`time`；`source` 可執行唯讀 VFS 檔案中的完整多行 script，並提供位置參數、sourced `return` 與 `exit` 傳播。
- 控制流：`if`／`elif`／`else`／`fi`、`while`、`until`、`for`、C-style `for`、`select`、`case`／`esac`、`{ ...; }` 群組、`function`／`name()` 函數、`break`、`continue`、`return`，以及 `&&`、`||`、`!`。
- 算術：`let`、`(( ... ))`、`$(( ... ))` 與 `for ((...;...;...))`；支援整數常值、指定、遞增遞減、比較、邏輯、位元、移位、三元與逗號運算。
- 擴張：`$NAME`、`$?`、`$$`、位置參數、`${#NAME}`、`${NAME:-...}`、`${NAME:+...}`、`${array[index]}`、`${array[@]}` 與檔案名稱 glob；單引號與反斜線轉義的字元不會再次擴張，未加引號的展開會依 `IFS` 分欄。
- Shell 選項：`set -e`、`set -u`、allexport、xtrace、noclobber 與 nullglob 有可觀察行為；`set -o` 可查詢或切換支援的選項。
- Live UEFI：`install` 開啟磁碟區／磁碟安裝介面；`update [PACKAGE]` 驗證並比較離線更新套件；`upgrade [PACKAGE]` 將較新套件安裝到另一個 EFI 分割區；`wifi [status|scan|connect SSID|disconnect]` 管理 firmware WiFi2；`ssh [USER@]HOST[:PORT]` 以內建 SSH-2.0 用戶端透過 UEFI TCP4 連線；`run-init` 離開 live mode 並在核心模式執行 `/init`；`safe_mode` 寫入一次性 NVRAM 旗標並重新開機，下次開機進入低記憶體 ASCII 安全模式。

例如：

```text
LibraryOS / > cd /etc
LibraryOS /etc/ > pwd
/etc
LibraryOS /etc/ > export COLOR=blue
LibraryOS /etc/ > printf -v NUMBER 42
LibraryOS /etc/ > echo "$COLOR $NUMBER"
blue 42
LibraryOS /etc/ > alias ll='ls /etc'
LibraryOS /etc/ > ll
os-release
LibraryOS /etc/ > grep -n 'NAME="LibraryOS"' /etc/os-release
1:NAME="LibraryOS"
LibraryOS /etc/ > [ 2 -gt 1 ]
LibraryOS /etc/ > echo $?
0
LibraryOS /etc/ > [[ $NUMBER -eq 42 && $NUMBER -gt 1 ]]
LibraryOS /etc/ > echo $((NUMBER + 1))
43
LibraryOS /etc/ > help -d 'ec*'
echo  echo [-ne] [text]: print text with optional newline and escapes
LibraryOS /etc/ > greet() { local n=$1; echo "value=$n"; }
LibraryOS /etc/ > greet 42
value=42
LibraryOS /etc/ > for ((i=0; i<3; i++)); do echo $i; done
0
1
2
```

輸入支援 ASCII、Enter、Backspace / Delete、Ctrl-C，以及 `Up` / `Down` / `Left` / `Right` / `Home` / `End`。`Up` 與 `Down` 依時間順序瀏覽最近 8 筆歷史指令，回到最新一筆後會恢復原本未完成的草稿；`Left` / `Right` 移動游標，輸入與 Backspace 會在游標位置編輯。單行上限 256 bytes；每條簡單命令最多 16 個字、每字 128 bytes，完整 script 可包含更多簡單命令。支援單引號、雙引號、空引號字與反斜線轉義。未完成的引號或複合命令會顯示 `...> ` 並等待續行；Ctrl-C 可取消整段待輸入 script。live shell 透過 UEFI `ConIn` 讀取 firmware 鍵盤輸入，並保留 COM1 fallback；核心 shell 則直接輪詢 PS/2 與 COM1，不是 `read` syscall 的 tty 實作。

Bash 風格的程序與語言功能仍有限制：

- 核心互動 shell 仍沒有 jobs、外部程序執行、pipeline 或重定向：`jobs`、`fg`、`bg`、`wait`、`disown`、`suspend`、`coproc`、`kill` 與外部命令會明確回報不可用。使用者程式的 `fork` / `execve` 由 syscall 提供，但 shell 尚未接上程序管理。
- Parser 會辨認 pipeline 與重定向，但執行時明確拒絕；VFS 唯讀，沒有可寫檔案、pipe 或一般 tty。
- `time` 可執行內建命令但不提供時間量測，`times` 目前回報固定零值；`ulimit` 只能查詢，不能修改限制；`hash` 沒有外部命令快取，`env` 只列印環境而無法啟動程序，`fc -e` 與 `bind` 沒有外部編輯器／readline keymap。
- `set -e`、基本 `set -u`、allexport、xtrace、noclobber 與 nullglob 已有可觀察行為，但不是完整 Bash 語意；`trap` 可記錄與查詢 action，尚未在訊號或 shell 事件實際執行；補全的互動 Tab 觸發仍未實作，`compgen` 可列出目前可用的補全候選。
- `[[ ... ]]` 目前支援基本比較與 `&&`／`||`，尚不包含完整 regex、括號與所有 Bash operator；參數擴張、陣列與 `nounset` 也只覆蓋常用子集。
- Shell script 上限為 4096 bytes、256 個 AST 節點與 64 層 parser 深度；單次執行最多 10,000 個節點，避免無窮迴圈。
- `mkdir`、`rmdir`、`rm`、`touch`、`cp`、`mv`、`ln`、`chmod`、`chown`、`dd`、`tee` 等會回報檔案系統唯讀，不會假裝成功；`nano` 只編輯記憶體緩衝區，離開時不會存回檔案，也沒有搜尋與多重緩衝區。
- `exit` 停止 CPU；需手動關閉 QEMU 視窗。

## Safe Mode（記憶體安全模式）

懷疑記憶體內容受損時，在 live UEFI shell 輸入 `safe_mode`，LibraryOS 會在 UEFI NVRAM 寫入一次性開機旗標並立即重新開機（`ResetSystem` 冷重置）。下一次開機偵測到旗標後改走最低記憶體、純 ASCII 的救援路徑：

```text
LibraryOS / > safe_mode
LibraryOS: rebooting into Safe Mode (low memory, ASCII shell only)

（機器重新開機後）
LibraryOS: safe boot flag found and cleared
LibraryOS: low-memory ASCII shell only; no framebuffer, VFS or drivers

LibraryOS Safe Mode, Welcome!
Type 'help' for built-in commands; reboot to return to normal boot.

LibraryOS > 
```

- 開機旗標存放在 UEFI NVRAM 變數（`LibraryOS-SafeMode`），讀取後立即刪除，只生效一次；正常開機完全不受影響。
- 安全模式不定位 framebuffer、不載入開機檔案系統（VFS）、不初始化 installer／WiFi／網路，輸出只走 UEFI console 與 COM1，把記憶體用量降到最低。
- 不執行 init、不呼叫 `ExitBootServices`；`run-init`、`install`、`update`、`upgrade`、`wifi`、`dhcp`、`ssh` 在此模式停用，避免以可能受損的記憶體狀態切換核心、寫入磁碟或驅動網路。
- 提示字元為 `LibraryOS >`；`exit` 停止 CPU。離開安全模式只需再次重新開機（旗標已清除，會回到一般 live 開機）。

## 目前限制

- `run-init` 啟動的初始程式固定使用 `argc=1`、`argv[0]="/init"`，沒有命令列參數或環境變數介面；`execve` 本身可接收新程式的 argv / envp。
- 單 CPU、最多 32 個 task；`clone` 目前只提供基本 fork 語義，不是完整 pthread / clone flag 支援。尚無真實訊號、pipe、socket 或核心網路堆疊；WiFi 僅限 live UEFI 的 firmware WiFi2。
- stdin 回傳 EOF；互動輸入只走核心 shell，不提供一般 tty。
- VFS 唯讀，沒有可寫檔案系統、持久化、一般 symlink 或完整 inode 語意；live installer 是在 `ExitBootServices` 前直接寫入目標磁碟，不改變 VFS 的唯讀性質。
- `MAP_SHARED` 目前回傳 `-ENOSYS`；尚未提供跨程序共享頁或檔案回寫，`munmap` 只會釋放標記為 user 的實體頁。
- 動態相容只驗證到簡單 musl / glibc 程式，不保證所有發行版、所有 libc 功能或所有 linker 版本；本次多程序整合測試使用無 libc 的靜態 ELF。
- BusyBox 等 multicall 工具可作為單一 applet 程式的基礎，但 BusyBox `init` 仍需要更完整的程序、訊號、pipe、tty 與其他 syscall，目前不會成功。
- live shell 使用 UEFI `ConIn`，可透過 firmware 使用 PS/2 或 USB legacy 鍵盤；核心 shell 在 `ExitBootServices` 後初始化 8042、設定 scancode set 2 與 controller 翻譯，並啟用掃描，USB 鍵盤仍需主機板提供 USB legacy emulation；兩者皆支援方向鍵歷史與游標編輯，COM1 亦支援 ANSI `ESC [ A/B/C/D/H/F`。
- 高階 direct map 與實體頁 bitmap 上限為 4 GiB；kernel heap 是 1 MiB bump allocator，`dealloc` 不回收。
- 真實主機移植前仍需處理 ACPI、APIC、多核心、更完整中斷管理、較高實體位址、不同 GOP pixel format、安全開機與驅動程式。

GUI 桌面與視窗系統會在文字主控台、記憶體管理與 syscall 基礎穩定後再加入。
