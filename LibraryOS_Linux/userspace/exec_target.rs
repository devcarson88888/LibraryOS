#![no_std]
#![no_main]

use core::arch::{asm, global_asm};
use core::panic::PanicInfo;

const SYS_WRITE: usize = 1;
const SYS_EXIT: usize = 60;
const MARKER: &[u8] = b"exec: ok\n";

global_asm!(
    ".pushsection .text._start,\"ax\",@progbits",
    ".global _start",
    ".type _start,@function",
    "_start:",
    "test rsp, 15",
    "jne 1f",
    "call exec_main",
    "ud2",
    "1:",
    "mov eax, 60",
    "mov edi, 98",
    "syscall",
    "ud2",
    ".size _start, .-_start",
    ".popsection",
);

#[inline(always)]
unsafe fn raw_syscall(number: usize, arg1: usize, arg2: usize, arg3: usize) -> isize {
    let result: usize;
    asm!(
        "syscall",
        inlateout("rax") number => result,
        in("rdi") arg1,
        in("rsi") arg2,
        in("rdx") arg3,
        in("r10") 0usize,
        in("r8") 0usize,
        in("r9") 0usize,
        lateout("rcx") _,
        lateout("r11") _,
        options(nostack),
    );
    result as isize
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    unsafe { raw_syscall(SYS_EXIT, 1, 0, 0) };
    loop {}
}

#[no_mangle]
extern "C" fn exec_main() -> ! {
    unsafe {
        if raw_syscall(SYS_WRITE, 1, MARKER.as_ptr() as usize, MARKER.len()) != MARKER.len() as isize {
            raw_syscall(SYS_EXIT, 1, 0, 0);
        }
        raw_syscall(SYS_EXIT, 0, 0, 0);
    }
    loop {}
}
