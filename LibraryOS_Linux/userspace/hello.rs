#![no_std]
#![no_main]

use core::arch::{asm, global_asm};
use core::panic::PanicInfo;

const SYS_READ: usize = 0;
const SYS_WRITE: usize = 1;
const SYS_OPEN: usize = 2;
const SYS_MMAP: usize = 9;
const SYS_MUNMAP: usize = 11;
const SYS_SCHED_YIELD: usize = 24;
const SYS_NANOSLEEP: usize = 35;
const SYS_GETPID: usize = 39;
const SYS_FORK: usize = 57;
const SYS_EXECVE: usize = 59;
const SYS_EXIT: usize = 60;
const SYS_WAIT4: usize = 61;
const SYS_GETPPID: usize = 110;
const SYS_GETTID: usize = 186;
const SYS_FUTEX: usize = 202;
const SYS_CLOCK_GETTIME: usize = 228;

const O_RDONLY: usize = 0;
const PROT_READ: usize = 1;
const PROT_WRITE: usize = 2;
const MAP_SHARED: usize = 0x01;
const MAP_PRIVATE: usize = 0x02;
const MAP_ANONYMOUS: usize = 0x20;
const MAP_FIXED_NOREPLACE: usize = 0x100000;
const PAGE_SIZE: usize = 4096;
const READ_CAPACITY: usize = 512;
const EBADF: isize = -9;
const ECHILD: isize = -10;
const EFAULT: isize = -14;
const ENOSYS: isize = -38;
const EOVERFLOW: isize = -72;
const ETIMEDOUT: isize = -110;
const FUTEX_WAIT: usize = 0;
const WNOHANG: usize = 1;
const CLOCK_MONOTONIC: usize = 1;

const OS_RELEASE_PATH: &[u8] = b"/etc/os-release\0";
const RUN_MARKER: &[u8] = b"LibraryOS: static Linux ELF running\n";
const OS_RELEASE_MARKER: &[u8] = b"os-release:\n";
const MMAP_OK_MARKER: &[u8] = b"mmap: ok\n";
const MMAP_SHARED_OK_MARKER: &[u8] = b"mmap: shared rejected\n";
const MUNMAP_OK_MARKER: &[u8] = b"munmap: supervisor pages preserved\n";
const MUNMAP_REMAP_OK_MARKER: &[u8] = b"munmap: remap ok\n";
const MMAP_ISOLATED_MARKER: &[u8] = b"mmap: isolated\n";
const CHILD_MARKER: &[u8] = b"fork: child\n";
const PARENT_MARKER: &[u8] = b"fork: parent\n";
const WAIT_OK_MARKER: &[u8] = b"wait: ok\n";
const WAIT_CHILD_OK_MARKER: &[u8] = b"wait: no-child ok\n";
const SLEEP_OK_MARKER: &[u8] = b"sleep: ok\n";
const YIELD_OK_MARKER: &[u8] = b"yield: ok\n";
const FUTEX_OK_MARKER: &[u8] = b"futex: timeout ok\n";
const FPU_OK_MARKER: &[u8] = b"fpu: ok\n";
const EXEC_OK_MARKER: &[u8] = b"exec: parent ok\n";
const EXIT_OK_MARKER: &[u8] = b"exit: 0\n";
const MMAP_TEXT: &[u8] = b"mapped";

const WRITE_ERROR: &[u8] = b"write: failed\n";
const OPEN_ERROR: &[u8] = b"open: failed\n";
const READ_ERROR: &[u8] = b"read: failed\n";
const MMAP_ERROR: &[u8] = b"mmap: failed\n";
const MMAP_SHARED_ERROR: &[u8] = b"mmap: shared was not rejected\n";
const MUNMAP_ERROR: &[u8] = b"munmap: supervisor ownership check failed\n";
const MMAP_VERIFY_ERROR: &[u8] = b"mmap: verify failed\n";
const PROCESS_ERROR: &[u8] = b"process: identity failed\n";
const FORK_ERROR: &[u8] = b"fork: failed\n";
const WAIT_ERROR: &[u8] = b"wait: failed\n";
const WAIT_CHILD_ERROR: &[u8] = b"wait: no-child check failed\n";
const ISOLATION_ERROR: &[u8] = b"mmap: isolation failed\n";
const SLEEP_ERROR: &[u8] = b"sleep: failed\n";
const CLOCK_ERROR: &[u8] = b"clock: failed\n";
const YIELD_ERROR: &[u8] = b"yield: failed\n";
const FUTEX_ERROR: &[u8] = b"futex: failed\n";
const FPU_ERROR: &[u8] = b"fpu: state was not preserved\n";
const EXEC_ERROR: &[u8] = b"exec: failed\n";

static mut READ_BUFFER: [u8; READ_CAPACITY] = [0; READ_CAPACITY];
static mut MAP_BYTE: u8 = b'L';
static mut FUTEX_WORD: u32 = 1;
static FPU_PARENT_BYTES: [u8; 16] = [
    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
];
static FPU_CHILD_BYTES: [u8; 16] = [
    0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x00,
];

#[repr(C)]
#[derive(Clone, Copy)]
struct Timespec {
    seconds: i64,
    nanoseconds: i64,
}

global_asm!(
    ".pushsection .text._start,\"ax\",@progbits",
    ".global _start",
    ".type _start,@function",
    "_start:",
    "test rsp, 15",
    "jne 1f",
    "call libraryos_main",
    "ud2",
    "1:",
    "mov eax, 60",
    "mov edi, 99",
    "syscall",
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

#[inline(never)]
unsafe fn set_xmm0(bytes: &[u8; 16]) {
    asm!(
        "movdqu xmm0, [{0}]",
        in(reg) bytes.as_ptr(),
        out("xmm0") _,
        options(nostack),
    );
}

#[inline(never)]
unsafe fn get_xmm0(output: &mut [u8; 16]) {
    asm!(
        "movdqu [{0}], xmm0",
        in(reg) output.as_mut_ptr(),
        out("xmm0") _,
        options(nostack),
    );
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
unsafe fn sys_munmap(address: usize, length: usize) -> isize {
    raw_syscall(SYS_MUNMAP, address, length, 0, 0, 0, 0)
}

#[inline(always)]
unsafe fn sys_fork() -> isize {
    raw_syscall(SYS_FORK, 0, 0, 0, 0, 0, 0)
}

#[inline(always)]
unsafe fn sys_wait4(pid: isize, status: *mut i32, options: usize) -> isize {
    raw_syscall(SYS_WAIT4, pid as usize, status as usize, options, 0, 0, 0)
}

#[inline(always)]
unsafe fn sys_getpid() -> isize {
    raw_syscall(SYS_GETPID, 0, 0, 0, 0, 0, 0)
}

#[inline(always)]
unsafe fn sys_getppid() -> isize {
    raw_syscall(SYS_GETPPID, 0, 0, 0, 0, 0, 0)
}

#[inline(always)]
unsafe fn sys_gettid() -> isize {
    raw_syscall(SYS_GETTID, 0, 0, 0, 0, 0, 0)
}

#[inline(always)]
unsafe fn sys_sched_yield() -> isize {
    raw_syscall(SYS_SCHED_YIELD, 0, 0, 0, 0, 0, 0)
}

#[inline(always)]
unsafe fn sys_nanosleep(request: *const Timespec, remaining: *mut Timespec) -> isize {
    raw_syscall(
        SYS_NANOSLEEP,
        request as usize,
        remaining as usize,
        0,
        0,
        0,
        0,
    )
}

#[inline(always)]
unsafe fn sys_clock_gettime(clock_id: usize, value: *mut Timespec) -> isize {
    raw_syscall(
        SYS_CLOCK_GETTIME,
        clock_id,
        value as usize,
        0,
        0,
        0,
        0,
    )
}

#[inline(always)]
unsafe fn sys_futex(
    address: *mut u32,
    operation: usize,
    value: u32,
    timeout: *const Timespec,
) -> isize {
    raw_syscall(
        SYS_FUTEX,
        address as usize,
        operation,
        value as usize,
        timeout as usize,
        0,
        0,
    )
}

#[inline(always)]
unsafe fn sys_execve(
    path: *const u8,
    argv: *const *const u8,
    envp: *const *const u8,
) -> isize {
    raw_syscall(
        SYS_EXECVE,
        path as usize,
        argv as usize,
        envp as usize,
        0,
        0,
        0,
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

unsafe fn write_marker(marker: &[u8]) {
    if !write_all(1, marker.as_ptr(), marker.len()) {
        fail(WRITE_ERROR);
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    unsafe { fail(b"LibraryOS: panic\n") }
}

unsafe fn run_child(parent_pid: isize, mapped: *mut u8) -> ! {
    if sys_getpid() <= 1 || sys_getppid() != parent_pid || sys_gettid() != sys_getpid() {
        fail(PROCESS_ERROR);
    }
    write_marker(CHILD_MARKER);
    set_xmm0(&FPU_CHILD_BYTES);
    mapped.write_volatile(b'C');
    let request = Timespec {
        seconds: 0,
        nanoseconds: 30_000_000,
    };
    if sys_nanosleep(&request, core::ptr::null_mut()) != 0 {
        fail(SLEEP_ERROR);
    }
    write_marker(SLEEP_OK_MARKER);
    sys_exit(7)
}

unsafe fn run_exec_child() -> ! {
    let path = b"/LIBOS/EXEC\0";
    let argument = b"exec-target\0";
    let environment = b"LIBOS_TEST=1\0";
    let argv = [argument.as_ptr(), core::ptr::null::<u8>()];
    let envp = [environment.as_ptr(), core::ptr::null::<u8>()];
    if sys_execve(path.as_ptr(), argv.as_ptr(), envp.as_ptr()) < 0 {
        fail(EXEC_ERROR);
    }
    fail(b"exec: returned\n")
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

        if sys_mmap(
            0,
            PAGE_SIZE,
            PROT_READ,
            MAP_PRIVATE,
            fd,
            usize::MAX - (PAGE_SIZE - 1),
        ) != EOVERFLOW
        {
            fail(b"mmap: offset overflow check failed\n");
        }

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
        write_marker(MMAP_OK_MARKER);

        if sys_mmap(
            0,
            PAGE_SIZE,
            PROT_READ | PROT_WRITE,
            MAP_SHARED | MAP_ANONYMOUS,
            usize::MAX,
            0,
        ) != ENOSYS
        {
            fail(MMAP_SHARED_ERROR);
        }
        write_marker(MMAP_SHARED_OK_MARKER);

        let remap = sys_mmap(
            0,
            PAGE_SIZE,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS,
            usize::MAX,
            0,
        );
        if remap <= 0 || sys_munmap(remap as usize, PAGE_SIZE) != 0 {
            fail(MUNMAP_ERROR);
        }
        let remapped = sys_mmap(
            remap as usize,
            PAGE_SIZE,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE,
            usize::MAX,
            0,
        );
        if remapped != remap || sys_munmap(remapped as usize, PAGE_SIZE) != 0 {
            fail(MUNMAP_ERROR);
        }
        write_marker(MUNMAP_REMAP_OK_MARKER);

        if sys_munmap(0x404000, 0x1fc000) != 0 {
            fail(MUNMAP_ERROR);
        }
        write_marker(MUNMAP_OK_MARKER);

        let parent_pid = sys_getpid();
        if parent_pid != 1 || sys_getppid() != 0 || sys_gettid() != parent_pid {
            fail(PROCESS_ERROR);
        }
        let mut started = Timespec {
            seconds: 0,
            nanoseconds: 0,
        };
        if sys_clock_gettime(CLOCK_MONOTONIC, &mut started) != 0 {
            fail(CLOCK_ERROR);
        }

        set_xmm0(&FPU_PARENT_BYTES);
        let child_pid = sys_fork();
        if child_pid < 0 {
            fail(FORK_ERROR);
        }
        if child_pid == 0 {
            run_child(parent_pid, mapped);
        }
        if child_pid <= 1 {
            fail(FORK_ERROR);
        }
        write_marker(PARENT_MARKER);

        let mut status = 0i32;
        if sys_wait4(child_pid, &mut status, 0) != child_pid || status != 7 << 8 {
            fail(WAIT_ERROR);
        }
        if mapped.read_volatile() != byte {
            fail(ISOLATION_ERROR);
        }
        let mut observed_fpu = [0u8; 16];
        get_xmm0(&mut observed_fpu);
        if observed_fpu != FPU_PARENT_BYTES {
            fail(FPU_ERROR);
        }
        write_marker(FPU_OK_MARKER);
        write_marker(MMAP_ISOLATED_MARKER);
        write_marker(WAIT_OK_MARKER);

        let mut finished = Timespec {
            seconds: 0,
            nanoseconds: 0,
        };
        if sys_clock_gettime(CLOCK_MONOTONIC, &mut finished) != 0 {
            fail(CLOCK_ERROR);
        }
        let elapsed = (finished.seconds as i128 - started.seconds as i128) * 1_000_000_000
            + (finished.nanoseconds as i128 - started.nanoseconds as i128);
        if !(20_000_000..5_000_000_000).contains(&elapsed) {
            fail(CLOCK_ERROR);
        }

        let exec_pid = sys_fork();
        if exec_pid < 0 {
            fail(FORK_ERROR);
        }
        if exec_pid == 0 {
            run_exec_child();
        }
        if exec_pid <= 1 || sys_wait4(0, &mut status, 0) != exec_pid || status != 0 {
            fail(WAIT_ERROR);
        }
        write_marker(EXEC_OK_MARKER);

        if sys_wait4(-1, &mut status, WNOHANG) != ECHILD {
            fail(WAIT_CHILD_ERROR);
        }
        write_marker(WAIT_CHILD_OK_MARKER);

        if sys_sched_yield() != 0 {
            fail(YIELD_ERROR);
        }
        write_marker(YIELD_OK_MARKER);

        let timeout = Timespec {
            seconds: 0,
            nanoseconds: 20_000_000,
        };
        if sys_futex(
            core::ptr::addr_of_mut!(FUTEX_WORD),
            FUTEX_WAIT,
            1,
            &timeout,
        ) != ETIMEDOUT
        {
            fail(FUTEX_ERROR);
        }
        write_marker(FUTEX_OK_MARKER);
        write_marker(EXIT_OK_MARKER);
        sys_exit(0)
    }
}
