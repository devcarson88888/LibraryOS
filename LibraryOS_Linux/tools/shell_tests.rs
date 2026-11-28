#![allow(dead_code)]

mod console {
    pub fn write(_bytes: &[u8]) {}
    pub fn write_number(_value: u64) {}
    pub fn clear() {}
    pub fn serial_read_byte() -> Option<u8> {
        None
    }
}

mod memory {
    pub fn total_bytes() -> usize {
        256 * 1024 * 1024
    }

    pub fn free_bytes() -> usize {
        128 * 1024 * 1024
    }
}

mod syscall {
    pub const OS_RELEASE: &[u8] =
        b"NAME=\"LibraryOS\"\nPRETTY_NAME=\"LibraryOS 0.1\"\nID=libraryos\nVERSION_ID=0.1\n";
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
    pub struct Keyboard;

    impl Keyboard {
        pub fn new() -> Self {
            Self
        }

        pub fn init(&mut self) {}

        pub fn poll(&mut self) -> Option<u8> {
            None
        }
    }
}

#[path = "../src/shell.rs"]
mod shell;
