use crate::console;
use crate::memory::{self, NO_EXECUTE, PAGE_SIZE, PRESENT, USER, WRITABLE};

const SYS_READ: u64 = 0;
const SYS_WRITE: u64 = 1;
const SYS_OPEN: u64 = 2;
const SYS_MMAP: u64 = 9;
const SYS_EXIT: u64 = 60;
const SYS_EXIT_GROUP: u64 = 231;

const EBADF: i64 = 9;
const EFAULT: i64 = 14;
const EINVAL: i64 = 22;
const EMFILE: i64 = 24;
const ENAMETOOLONG: i64 = 36;
const ENOSYS: i64 = 38;
const ENOMEM: i64 = 12;
const ENOENT: i64 = 2;
const EROFS: i64 = 30;

const PROT_WRITE: u64 = 2;
const PROT_EXEC: u64 = 4;
const MAP_PRIVATE: u64 = 2;
const MAP_ANONYMOUS: u64 = 0x20;
const MMAP_BASE: u64 = 0x0000_7000_0000_0000;
const MAX_MMAP_LENGTH: u64 = 1024 * 1024 * 1024;

const OS_RELEASE: &[u8] =
    b"NAME=\"LibraryOS\"\nPRETTY_NAME=\"LibraryOS 0.1\"\nID=libraryos\nVERSION_ID=0.1\n";

#[repr(C)]
pub struct SyscallFrame {
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rax: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub rbx: u64,
    pub rbp: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
}

#[derive(Clone, Copy)]
enum FileKind {
    Stdin,
    Stdout,
    Stderr,
    Init,
    OsRelease,
}

#[derive(Clone, Copy)]
struct OpenFile {
    kind: FileKind,
    offset: usize,
}

struct Process {
    files: [Option<OpenFile>; 16],
}

static mut PROCESS: Option<Process> = None;
static mut INIT_IMAGE: &[u8] = b"";
static mut MMAP_NEXT: u64 = MMAP_BASE;

pub fn init(init_image: &'static [u8]) {
    let mut files = [None; 16];
    files[0] = Some(OpenFile {
        kind: FileKind::Stdin,
        offset: 0,
    });
    files[1] = Some(OpenFile {
        kind: FileKind::Stdout,
        offset: 0,
    });
    files[2] = Some(OpenFile {
        kind: FileKind::Stderr,
        offset: 0,
    });
    unsafe {
        PROCESS = Some(Process { files });
        INIT_IMAGE = init_image;
    }
}

#[no_mangle]
extern "C" fn rust_syscall_dispatch(frame: *mut SyscallFrame) -> u64 {
    let frame = unsafe { &mut *frame };
    let result = match frame.rax {
        SYS_WRITE => sys_write(frame.rdi, frame.rsi, frame.rdx),
        SYS_READ => sys_read(frame.rdi, frame.rsi, frame.rdx),
        SYS_OPEN => sys_open(frame.rdi, frame.rsi),
        SYS_MMAP => sys_mmap(
            frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
        ),
        SYS_EXIT | SYS_EXIT_GROUP => sys_exit(frame.rdi),
        number => {
            console::write(b"LibraryOS: unsupported syscall ");
            console::write_number(number);
            console::write(b"\n");
            -ENOSYS
        }
    };
    result as u64
}

fn sys_write(fd: u64, buffer: u64, length: u64) -> i64 {
    if length > isize::MAX as u64 {
        return -EFAULT;
    }
    let length = length as usize;
    let Ok(file) = open_file(fd as usize) else {
        return -EBADF;
    };
    match file.kind {
        FileKind::Stdout | FileKind::Stderr => {
            let Some(bytes) = (unsafe { memory::user_slice(buffer, length) }) else {
                return -EFAULT;
            };
            console::write(bytes);
            length as i64
        }
        _ => -EBADF,
    }
}

fn sys_read(fd: u64, buffer: u64, length: u64) -> i64 {
    if length > isize::MAX as u64 {
        return -EFAULT;
    }
    let length = length as usize;
    let Some(destination) = (unsafe { memory::user_slice_mut(buffer, length) }) else {
        return -EFAULT;
    };
    let fd = fd as usize;
    if fd == 0 {
        return 0;
    }
    let Ok(file) = open_file(fd) else {
        return -EBADF;
    };
    let source = match file.kind {
        FileKind::Init => unsafe { INIT_IMAGE },
        FileKind::OsRelease => OS_RELEASE,
        _ => return -EBADF,
    };
    let count = length.min(source.len().saturating_sub(file.offset));
    destination[..count].copy_from_slice(&source[file.offset..file.offset + count]);
    if let Some(open) = unsafe {
        (&mut *&raw mut PROCESS)
            .as_mut()
            .and_then(|process| process.files[fd].as_mut())
    } {
        open.offset += count;
    }
    count as i64
}

fn sys_open(path_pointer: u64, flags: u64) -> i64 {
    if flags & 3 != 0 {
        return -EROFS;
    }
    let mut path = [0u8; 256];
    let mut length = 0usize;
    loop {
        if length == path.len() {
            return -ENAMETOOLONG;
        }
        let Some(byte) = (unsafe { memory::read_user_byte(path_pointer + length as u64) }) else {
            return -EFAULT;
        };
        if byte == 0 {
            break;
        }
        path[length] = byte;
        length += 1;
    }

    let kind = if path_matches(&path[..length], b"/init") || path_matches(&path[..length], b"init")
    {
        FileKind::Init
    } else if path_matches(&path[..length], b"/etc/os-release") {
        FileKind::OsRelease
    } else {
        return -ENOENT;
    };

    let process = unsafe {
        (&mut *&raw mut PROCESS)
            .as_mut()
            .expect("syscall table is not initialized")
    };
    for fd in 3..process.files.len() {
        if process.files[fd].is_none() {
            process.files[fd] = Some(OpenFile { kind, offset: 0 });
            return fd as i64;
        }
    }
    -EMFILE
}

fn sys_mmap(address: u64, length: u64, protection: u64, flags: u64, fd: u64, offset: u64) -> i64 {
    if length == 0
        || length > MAX_MMAP_LENGTH
        || protection == 0
        || protection & !7 != 0
        || offset != 0
        || fd != u64::MAX
    {
        return -EINVAL;
    }
    if flags & MAP_ANONYMOUS == 0
        || flags & !(MAP_ANONYMOUS | MAP_PRIVATE) != 0
        || flags & MAP_PRIVATE == 0
    {
        return -EINVAL;
    }
    if address != 0 {
        return -EINVAL;
    }

    let pages = (length as usize).div_ceil(PAGE_SIZE);
    let mapping_length = (pages * PAGE_SIZE) as u64;
    let start = unsafe { MMAP_NEXT };
    if start < MMAP_BASE
        || start
            .checked_add(mapping_length)
            .is_none_or(|end| end >= 0x0000_8000_0000_0000)
    {
        return -ENOMEM;
    }

    let flags = PRESENT
        | USER
        | if protection & PROT_WRITE != 0 {
            WRITABLE
        } else {
            0
        }
        | if protection & PROT_EXEC == 0 {
            NO_EXECUTE
        } else {
            0
        };
    for index in 0..pages {
        let Some(frame) = memory::allocate_frame() else {
            return -ENOMEM;
        };
        unsafe { memory::zero_physical(frame) };
        if memory::map_page(start + (index * PAGE_SIZE) as u64, frame, flags).is_err() {
            memory::free_frame(frame);
            return -ENOMEM;
        }
    }
    unsafe { MMAP_NEXT = start + mapping_length };
    start as i64
}

fn sys_exit(status: u64) -> ! {
    console::write(b"LibraryOS: process exited with status ");
    console::write_number(status);
    console::write(b"\n");
    crate::arch::x86_64::halt_forever()
}

fn open_file(fd: usize) -> Result<OpenFile, i64> {
    unsafe {
        (&*&raw const PROCESS)
            .as_ref()
            .and_then(|process| process.files.get(fd).copied().flatten())
            .ok_or(-EBADF)
    }
}

fn path_matches(path: &[u8], expected: &[u8]) -> bool {
    path == expected
}
