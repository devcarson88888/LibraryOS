#![allow(dead_code)]

mod arch {
    pub mod x86_64 {
        pub unsafe fn pause() {}
    }
}

mod console {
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

    pub struct InstallerWriter;

    impl InstallerWriter {
        pub fn new(
            _layout: InstallerLayout,
            _row: usize,
            _column: usize,
            _style: InstallerStyle,
        ) -> Self {
            Self
        }

        pub fn style(&mut self, _style: InstallerStyle) {}

        pub fn text(&mut self, _bytes: &[u8]) {}

        pub fn number(&mut self, _value: u64) {}
    }

    pub fn write(_bytes: &[u8]) {}

    pub fn write_number(_value: u64) {}

    pub fn serial_read_byte() -> Option<u8> {
        None
    }

    pub fn installer_begin(_title: &[u8]) -> InstallerLayout {
        InstallerLayout {
            left: 0,
            top: 0,
            columns: 80,
            rows: 25,
            cell_width: 14,
            cell_height: 20,
            visible: false,
        }
    }

    pub fn installer_end() {}

    pub fn installer_clear(_layout: InstallerLayout) {}

    pub fn installer_highlight(_layout: InstallerLayout, _row: usize, _columns: usize) {}

    pub fn installer_text(
        _layout: InstallerLayout,
        _row: usize,
        _column: usize,
        _bytes: &[u8],
        _style: InstallerStyle,
    ) {
    }

    pub fn installer_input(
        _layout: InstallerLayout,
        _row: usize,
        _column: usize,
        _bytes: &[u8],
        _columns: usize,
    ) {
    }

    pub fn installer_footer(_layout: InstallerLayout, _left: &[u8], _right: &[u8]) {}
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
        Escape,
    }

    pub struct Keyboard;

    impl Keyboard {
        pub fn new() -> Self {
            Self
        }

        pub fn init(&mut self) {}

        pub fn poll_uefi(&mut self, _protocol: *mut crate::uefi::SimpleTextInputProtocol) -> Option<u8> {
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

mod vfs {
    pub const MAX_DIRECTORY_ENTRIES: usize = 8;

    #[derive(Clone, Copy)]
    pub struct DirectoryEntry {
        pub name: [u8; 64],
        pub name_length: usize,
        pub directory: bool,
    }

    pub fn lookup(path: &[u8]) -> Option<&'static [u8]> {
        match path {
            b"/EFI/BOOT/BOOTX64.EFI" | b"/efi/boot/bootx64.efi" => Some(b"EFI"),
            b"/LIBOS/INIT" | b"/libos/init" => Some(b"INIT"),
            b"/LIBOS/LD.SO" | b"/libos/ld.so" => Some(b"LD"),
            _ => None,
        }
    }

    pub fn directory_entries(
        _path: &[u8],
    ) -> Option<([DirectoryEntry; MAX_DIRECTORY_ENTRIES], usize)> {
        let mut entries = [DirectoryEntry {
            name: [0; 64],
            name_length: 0,
            directory: false,
        }; MAX_DIRECTORY_ENTRIES];
        entries[0].name[..4].copy_from_slice(b"INIT");
        entries[0].name_length = 4;
        entries[1].name[..5].copy_from_slice(b"LD.SO");
        entries[1].name_length = 5;
        Some((entries, 2))
    }
}

mod upgrade {
    #[derive(Clone, Copy)]
    pub struct PackageFile<'a> {
        pub name: &'a [u8],
        pub data: &'a [u8],
    }

    #[derive(Clone, Copy)]
    pub struct Package<'a> {
        files: &'a [PackageFile<'a>],
        bytes: &'a [u8],
    }

    impl<'a> Package<'a> {
        pub fn new(files: &'a [PackageFile<'a>], bytes: &'a [u8]) -> Self {
            Self { files, bytes }
        }

        pub fn files(&self) -> impl Iterator<Item = PackageFile<'a>> {
            self.files.iter().copied()
        }

        pub fn file(&self, name: &[u8]) -> Option<PackageFile<'a>> {
            self.files()
                .find(|file| file.name.eq_ignore_ascii_case(name))
        }

        pub fn bytes(&self) -> &'a [u8] {
            self.bytes
        }
    }
}

#[path = "../src/uefi.rs"]
mod uefi;

#[path = "../src/installer.rs"]
mod installer;
