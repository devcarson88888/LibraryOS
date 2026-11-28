#![allow(dead_code)]

mod console {
    pub fn write(_bytes: &[u8]) {}
    pub fn serial_read_byte() -> Option<u8> {
        None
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

#[path = "../src/shell.rs"]
mod shell;
