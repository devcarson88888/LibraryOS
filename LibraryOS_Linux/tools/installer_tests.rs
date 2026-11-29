#![allow(dead_code)]

mod console {
    pub fn write(_bytes: &[u8]) {}

    pub fn write_number(_value: u64) {}

    pub fn serial_read_byte() -> Option<u8> {
        None
    }
}

mod keyboard {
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

#[path = "../src/uefi.rs"]
mod uefi;

#[path = "../src/installer.rs"]
mod installer;
