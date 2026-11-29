#![allow(dead_code)]

mod arch {
    pub mod x86_64 {
        pub unsafe fn inb(_port: u16) -> u8 {
            0
        }

        pub unsafe fn outb(_port: u16, _value: u8) {}

        pub unsafe fn pause() {}
    }
}

#[path = "../src/uefi.rs"]
mod uefi;

#[path = "../src/keyboard.rs"]
mod keyboard;
