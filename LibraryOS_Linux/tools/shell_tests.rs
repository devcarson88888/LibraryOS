#![allow(dead_code)]

mod console {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    thread_local! {
        static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
        static INPUT: RefCell<VecDeque<u8>> = const { RefCell::new(VecDeque::new()) };
    }

    pub fn write(bytes: &[u8]) {
        OUTPUT.with(|output| output.borrow_mut().extend_from_slice(bytes));
    }

    pub fn write_number(value: u64) {
        write(value.to_string().as_bytes());
    }

    pub fn clear() {
        OUTPUT.with(|output| output.borrow_mut().clear());
    }

    pub fn take_output() -> Vec<u8> {
        OUTPUT.with(|output| std::mem::take(&mut *output.borrow_mut()))
    }

    pub fn push_input(bytes: &[u8]) {
        INPUT.with(|input| input.borrow_mut().extend(bytes));
    }

    pub fn clear_input() {
        INPUT.with(|input| input.borrow_mut().clear());
    }

    pub fn serial_read_byte() -> Option<u8> {
        INPUT.with(|input| input.borrow_mut().pop_front())
    }

    pub fn serial_pending() -> bool {
        INPUT.with(|input| !input.borrow().is_empty())
    }

    #[derive(Clone, Copy)]
    pub struct InstallerLayout {
        pub left: usize,
        pub top: usize,
        pub columns: usize,
        pub rows: usize,
        pub cell_width: usize,
        pub cell_height: usize,
        pub visible: bool,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum InstallerStyle {
        Normal,
        Dim,
        Selected,
        Warning,
        Error,
        Success,
    }

    pub fn installer_begin(_title: &[u8]) -> InstallerLayout {
        InstallerLayout {
            left: 0,
            top: 0,
            columns: 80,
            rows: 25,
            cell_width: 0,
            cell_height: 0,
            visible: false,
        }
    }

    pub fn installer_text(
        _layout: InstallerLayout,
        _row: usize,
        _column: usize,
        _bytes: &[u8],
        _style: InstallerStyle,
    ) {
    }

    pub fn installer_end() {}
}

mod memory {
    pub const KERNEL_STACK_SIZE: usize = 128 * 4096;

    pub fn total_bytes() -> usize {
        256 * 1024 * 1024
    }

    pub fn free_bytes() -> usize {
        128 * 1024 * 1024
    }
}

mod rtc {
    #[derive(Clone, Copy)]
    pub struct DateTime {
        pub year: u16,
        pub month: u8,
        pub day: u8,
        pub hour: u8,
        pub minute: u8,
        pub second: u8,
    }

    pub fn read() -> Option<DateTime> {
        Some(DateTime {
            year: 2026,
            month: 11,
            day: 29,
            hour: 13,
            minute: 45,
            second: 26,
        })
    }
}

mod version {
    pub const VERSION: &[u8] = b"0.1.0";
    pub const UNAME_ALL: &[u8] = b"LibraryOS 0.1.0 x86_64";
}

mod syscall {
    pub const OS_RELEASE: &[u8] =
        b"NAME=\"LibraryOS\"\nPRETTY_NAME=\"LibraryOS 0.1.0\"\nID=libraryos\nVERSION_ID=0.1.0\n";
}

mod vfs {
    pub const MAX_DIRECTORY_ENTRIES: usize = 16;

    #[derive(Clone, Copy)]
    pub struct DirectoryEntry {
        pub name: [u8; 64],
        pub name_length: usize,
        pub directory: bool,
    }

    pub fn canonicalize(path: &[u8]) -> Option<([u8; 256], usize)> {
        if !path.starts_with(b"/") || path.len() >= 256 {
            return None;
        }
        let mut output = [0u8; 256];
        output[..path.len()].copy_from_slice(path);
        if output[..path.len()].contains(&b'.') {
            let mut parts = [[0u8; 64]; 8];
            let mut lengths = [0usize; 8];
            let mut count = 0usize;
            for part in path.split(|&byte| byte == b'/') {
                if part.is_empty() || part == b"." {
                    continue;
                }
                if part == b".." {
                    count = count.saturating_sub(1);
                    continue;
                }
                parts[count][..part.len()].copy_from_slice(part);
                lengths[count] = part.len();
                count += 1;
            }
            let mut length = 1usize;
            output = [0u8; 256];
            output[0] = b'/';
            for index in 0..count {
                if length != 1 {
                    output[length] = b'/';
                    length += 1;
                }
                output[length..length + lengths[index]]
                    .copy_from_slice(&parts[index][..lengths[index]]);
                length += lengths[index];
            }
            return Some((output, length));
        }
        Some((output, path.len()))
    }

    pub fn lookup(path: &[u8]) -> Option<&'static [u8]> {
        match path {
            b"/etc/os-release" => Some(b"NAME=LibraryOS\n"),
            b"/etc/versions" => Some(b"3.2\n1.0\n2.0\n2.0\n1.0\n"),
            b"/tmp/libraryos-source-return.sh" => Some(b"echo \"$1\"; return 7"),
            b"/tmp/libraryos-source-exit.sh" => Some(b"exit 4"),
            b"/init" => Some(&[0x7f, b'E', b'L', b'F']),
            b"/LIBOS/UPDATE.BIN" => Some(b"test-package"),
            b"/bin/libraryos" => Some(b"executable"),
            _ => None,
        }
    }

    pub fn is_directory(path: &[u8]) -> bool {
        matches!(path, b"/" | b"/etc" | b"/bin" | b"/lib" | b"/lib64" | b"/tmp")
    }

    pub fn directory_entries(
        path: &[u8],
    ) -> Option<([DirectoryEntry; MAX_DIRECTORY_ENTRIES], usize)> {
        if !is_directory(path) {
            return None;
        }
        let mut entries = [DirectoryEntry {
            name: [0; 64],
            name_length: 0,
            directory: false,
        }; MAX_DIRECTORY_ENTRIES];
        let (name, directory) = match path {
            b"/" => (b"etc".as_slice(), true),
            b"/etc" => (b"os-release".as_slice(), false),
            _ => return Some((entries, 0)),
        };
        entries[0].name[..name.len()].copy_from_slice(name);
        entries[0].name_length = name.len();
        entries[0].directory = directory;
        Some((entries, 1))
    }
}

mod arch {
    pub mod x86_64 {
        pub unsafe fn pause() {}
        pub fn halt_forever() -> ! {
            loop {}
        }
    }
}

mod keyboard {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum KeyEvent {
        Byte(u8),
        Up,
        Down,
        Left,
        Right,
        Home,
        End,
        PageUp,
        PageDown,
        Delete,
        Escape,
    }

    pub struct Keyboard;

    impl Keyboard {
        pub fn new() -> Self {
            Self
        }

        pub fn init(&mut self) {}

        pub fn poll_uefi(
            &mut self,
            _protocol: *mut crate::uefi::SimpleTextInputProtocol,
        ) -> Option<u8> {
            None
        }

        pub fn poll(&mut self) -> Option<u8> {
            None
        }

        pub fn poll_event_uefi(
            &mut self,
            _protocol: *mut crate::uefi::SimpleTextInputProtocol,
        ) -> Option<KeyEvent> {
            None
        }

        pub fn poll_event(&mut self) -> Option<KeyEvent> {
            None
        }
    }
}

mod installer {
    pub fn run(_con_in: *mut crate::uefi::SimpleTextInputProtocol) -> i64 {
        0
    }
}

mod upgrade {
    pub const DEFAULT_PACKAGE: &[u8] = b"/LIBOS/UPDATE.BIN";

    pub fn check(path: &[u8]) -> i64 {
        if path == b"/LIBOS/UPDATE.BIN" {
            0
        } else {
            1
        }
    }

    pub fn upgrade(
        _package: &'static [u8],
        _con_in: *mut crate::uefi::SimpleTextInputProtocol,
    ) -> i64 {
        0
    }
}

mod wifi {
    pub fn status() -> i64 {
        0
    }

    pub fn scan() -> i64 {
        0
    }

    pub fn connect(_ssid: &[u8]) -> i64 {
        0
    }

    pub fn disconnect() -> i64 {
        0
    }
}

mod net {
    pub fn dhcp_command() -> i64 {
        crate::console::write(b"dhcp: lease acquired\r\n");
        crate::console::write(b"dhcp: client address: 10.0.2.15\r\n");
        crate::console::write(b"dhcp: subnet mask:     255.255.255.0\r\n");
        crate::console::write(b"dhcp: router:          10.0.2.2\r\n");
        crate::console::write(b"dhcp: dns server:      10.0.2.3\r\n");
        0
    }
}

mod ssh {
    pub fn ssh_command(
        arguments: &[u8],
        _uefi_input: Option<core::ptr::NonNull<crate::uefi::SimpleTextInputProtocol>>,
    ) -> i64 {
        if arguments.is_empty() {
            crate::console::write(b"ssh: usage: ssh [user@]host[:port]\r\n");
            return 2;
        }
        crate::console::write(b"ssh: resolving ");
        crate::console::write(arguments);
        crate::console::write(b"\r\n");
        1
    }
}

#[path = "../src/uefi.rs"]
mod uefi;

#[path = "../src/shell.rs"]
mod shell;
