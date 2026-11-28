#![no_std]
#![no_main]

use core::arch::{asm, global_asm};
use core::panic::PanicInfo;

const SYS_READ: usize = 0;
const SYS_WRITE: usize = 1;
const SYS_OPEN: usize = 2;
const SYS_MMAP: usize = 9;
const SYS_EXIT: usize = 60;

const O_RDONLY: usize = 0;
const PROT_READ: usize = 1;
const PROT_WRITE: usize = 2;
const MAP_PRIVATE: usize = 0x02;
const MAP_ANONYMOUS: usize = 0x20;
const PAGE_SIZE: usize = 4096;
const READ_CAPACITY: usize = 512;
const EBADF: isize = -9;
const EFAULT: isize = -14;

const OS_RELEASE_PATH: &[u8] = b"/etc/os-release\0";
const RUN_MARKER: &[u8] = b"LibraryOS: static Linux ELF running\n";
const OS_RELEASE_MARKER: &[u8] = b"os-release:\n";
const MMAP_OK_MARKER: &[u8] = b"mmap: ok\n";
const EXIT_OK_MARKER: &[u8] = b"exit: 0\n";
const MMAP_TEXT: &[u8] = b"mapped";

const WRITE_ERROR: &[u8] = b"write: failed\n";
const OPEN_ERROR: &[u8] = b"open: failed\n";
const READ_ERROR: &[u8] = b"read: failed\n";
const MMAP_ERROR: &[u8] = b"mmap: failed\n";
const MMAP_VERIFY_ERROR: &[u8] = b"mmap: verify failed\n";

static mut READ_BUFFER: [u8; READ_CAPACITY] = [0; READ_CAPACITY];
static mut MAP_BYTE: u8 = b'L';

global_asm!(
    ".pushsection .text._start,\"ax\",@progbits",
    ".global _start",
    ".type _start,@function",
    "_start:",
    "and rsp, -16",
    "call libraryos_main",
    "ud2",
    ".size _start, .-_start",
    ".popsection",
);

#[inline(always)]
unsafe fn raw_syscall(
    number: usize,
    arg1: usize,
    arg2: usize,
    arg3: usize,
    arg4: usize,
    arg5: usize,
    arg6: usize,
) -> isize {
    let result: usize;
    asm!(
        "syscall",
        inlateout("rax") number => result,
        in("rdi") arg1,
        in("rsi") arg2,
        in("rdx") arg3,
        in("r10") arg4,
        in("r8") arg5,
        in("r9") arg6,
        lateout("rcx") _,
        lateout("r11") _,
        options(nostack),
    );
    result as isize
}

#[inline(always)]
unsafe fn sys_write(fd: usize, buffer: *const u8, length: usize) -> isize {
    raw_syscall(SYS_WRITE, fd, buffer as usize, length, 0, 0, 0)
}

#[inline(always)]
unsafe fn sys_open(path: *const u8, flags: usize) -> isize {
    raw_syscall(SYS_OPEN, path as usize, flags, 0, 0, 0, 0)
}

#[inline(always)]
unsafe fn sys_read(fd: usize, buffer: *mut u8, length: usize) -> isize {
    raw_syscall(SYS_READ, fd, buffer as usize, length, 0, 0, 0)
}

#[inline(always)]
unsafe fn sys_mmap(
    address: usize,
    length: usize,
    protection: usize,
    flags: usize,
    fd: usize,
    offset: usize,
) -> isize {
    raw_syscall(
        SYS_MMAP,
        address,
        length,
        protection,
        flags,
        fd,
        offset,
    )
}

#[inline(always)]
unsafe fn sys_exit(code: usize) -> ! {
    loop {
        raw_syscall(SYS_EXIT, code, 0, 0, 0, 0, 0);
    }
}

unsafe fn write_all(fd: usize, buffer: *const u8, length: usize) -> bool {
    let mut written = 0;
    while written < length {
        let result = sys_write(fd, buffer.add(written), length - written);
        if result <= 0 {
            return false;
        }
        written += result as usize;
    }
    true
}

unsafe fn fail(marker: &[u8]) -> ! {
    let _ = write_all(1, marker.as_ptr(), marker.len());
    sys_exit(1)
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    unsafe { fail(b"LibraryOS: panic\n") }
}

#[no_mangle]
#[inline(never)]
extern "C" fn libraryos_main() -> ! {
    unsafe {
        if !write_all(1, RUN_MARKER.as_ptr(), RUN_MARKER.len()) {
            fail(WRITE_ERROR);
        }
        if sys_write(1, core::ptr::null(), 0) != 0 {
            fail(b"write: zero-length failed\n");
        }
        let invalid_buffer_result = sys_write(1, usize::MAX as *const u8, 1);
        if invalid_buffer_result != EFAULT {
            fail(b"write: invalid buffer check failed\n");
        }
        if sys_write(usize::MAX, RUN_MARKER.as_ptr(), RUN_MARKER.len()) != EBADF {
            fail(b"write: invalid fd check failed\n");
        }

        let fd = sys_open(OS_RELEASE_PATH.as_ptr(), O_RDONLY);
        if fd < 0 {
            fail(OPEN_ERROR);
        }
        let fd = fd as usize;

        let read_buffer = core::ptr::addr_of_mut!(READ_BUFFER) as *mut u8;
        let count = sys_read(fd, read_buffer, READ_CAPACITY);
        if count < 0 {
            fail(READ_ERROR);
        }
        if count == 0 {
            fail(b"read: empty\n");
        }

        if !write_all(1, OS_RELEASE_MARKER.as_ptr(), OS_RELEASE_MARKER.len())
            || !write_all(1, read_buffer, count as usize)
            || !write_all(1, b"\n".as_ptr(), 1)
        {
            fail(WRITE_ERROR);
        }

        let mapped = sys_mmap(
            0,
            PAGE_SIZE,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS,
            usize::MAX,
            0,
        );
        if mapped <= 0 {
            fail(MMAP_ERROR);
        }
        let mapped = mapped as *mut u8;
        let byte = core::ptr::read_volatile(core::ptr::addr_of!(MAP_BYTE));

        mapped.write_volatile(byte);
        let mut index = 0;
        while index < MMAP_TEXT.len() {
            mapped.add(1 + index).write_volatile(MMAP_TEXT[index]);
            index += 1;
        }

        let mut verified = mapped.read_volatile() == byte;
        index = 0;
        while index < MMAP_TEXT.len() {
            if mapped.add(1 + index).read_volatile() != MMAP_TEXT[index] {
                verified = false;
            }
            index += 1;
        }
        if !verified {
            fail(MMAP_VERIFY_ERROR);
        }

        if !write_all(1, MMAP_OK_MARKER.as_ptr(), MMAP_OK_MARKER.len()) {
            fail(WRITE_ERROR);
        }
        if !write_all(1, EXIT_OK_MARKER.as_ptr(), EXIT_OK_MARKER.len()) {
            fail(WRITE_ERROR);
        }
        sys_exit(0)
    }
}
