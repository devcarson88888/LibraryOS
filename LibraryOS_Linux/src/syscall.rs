use crate::arch::x86_64::{self, TaskFrame};
use crate::console;
use crate::elf;
use crate::memory::{self, PageTables, NO_EXECUTE, PAGE_SIZE, PRESENT, USER, WRITABLE};
use crate::scheduler;
use crate::version;
use crate::vfs;

const SYS_GETDENTS64: u64 = 217;
const SYS_GETCWD: u64 = 79;
const SYS_CHDIR: u64 = 80;
const SYS_FCHDIR: u64 = 81;
const SYS_GETDTABLESIZE: u64 = 169;
const SYS_SCHED_GETAFFINITY: u64 = 204;
const SYS_READ: u64 = 0;
const SYS_WRITE: u64 = 1;
const SYS_OPEN: u64 = 2;
const SYS_CLOSE: u64 = 3;
const SYS_STAT: u64 = 4;
const SYS_FSTAT: u64 = 5;
const SYS_LSTAT: u64 = 6;
const SYS_LSEEK: u64 = 8;
const SYS_MMAP: u64 = 9;
const SYS_MPROTECT: u64 = 10;
const SYS_MUNMAP: u64 = 11;
const SYS_BRK: u64 = 12;
const SYS_RT_SIGACTION: u64 = 13;
const SYS_RT_SIGPROCMASK: u64 = 14;
const SYS_IOCTL: u64 = 16;
const SYS_PREAD64: u64 = 17;
const SYS_READV: u64 = 19;
const SYS_WRITEV: u64 = 20;
const SYS_ACCESS: u64 = 21;
const SYS_SCHED_YIELD: u64 = 24;
const SYS_MADVISE: u64 = 28;
const SYS_NANOSLEEP: u64 = 35;
const SYS_GETPID: u64 = 39;
const SYS_CLONE: u64 = 56;
const SYS_FORK: u64 = 57;
const SYS_EXECVE: u64 = 59;
const SYS_EXIT: u64 = 60;
const SYS_WAIT4: u64 = 61;
const SYS_SIGALTSTACK: u64 = 131;
const SYS_ARCH_PRCTL: u64 = 158;
const SYS_GETUID: u64 = 102;
const SYS_GETGID: u64 = 104;
const SYS_GETEUID: u64 = 107;
const SYS_GETEGID: u64 = 108;
const SYS_GETPPID: u64 = 110;
const SYS_GETTID: u64 = 186;
const SYS_TIME: u64 = 201;
const SYS_FUTEX: u64 = 202;
const SYS_SET_TID_ADDRESS: u64 = 218;
const SYS_EXIT_GROUP: u64 = 231;
const SYS_TGKILL: u64 = 234;
const SYS_OPENAT: u64 = 257;
const SYS_NEWFSTATAT: u64 = 262;
const SYS_READLINKAT: u64 = 267;
const SYS_FACCESSAT: u64 = 269;
const SYS_SET_ROBUST_LIST: u64 = 273;
const SYS_GETRANDOM: u64 = 318;
const SYS_CLOCK_GETTIME: u64 = 228;
const SYS_GETTIMEOFDAY: u64 = 96;
const SYS_UNAME: u64 = 63;
const SYS_READLINK: u64 = 89;
const SYS_PRLIMIT64: u64 = 302;
const SYS_RSEQ: u64 = 334;
const SYS_FACCESSAT2: u64 = 439;

const EBADF: i64 = 9;
const ECHILD: i64 = 10;
const EAGAIN: i64 = 11;
const EFAULT: i64 = 14;
const EINVAL: i64 = 22;
const EMFILE: i64 = 24;
const ENAMETOOLONG: i64 = 36;
const ENOTDIR: i64 = 20;
const EISDIR: i64 = 21;
const ENOSYS: i64 = 38;
const ENOMEM: i64 = 12;
const ENOENT: i64 = 2;
const EPERM: i64 = 1;
const ESRCH: i64 = 3;
const EROFS: i64 = 30;
const ERANGE: i64 = 34;
const ESPIPE: i64 = 29;
const E2BIG: i64 = 7;
const ENOEXEC: i64 = 8;
const EOVERFLOW: i64 = 72;
const ETIMEDOUT: i64 = 110;

const PROT_READ: u64 = 1;
const PROT_WRITE: u64 = 2;
const PROT_EXEC: u64 = 4;
const MAP_SHARED: u64 = 1;
const MAP_PRIVATE: u64 = 2;
const MAP_FIXED: u64 = 0x10;
const MAP_ANONYMOUS: u64 = 0x20;
const MAP_DENYWRITE: u64 = 0x800;
const MAP_NORESERVE: u64 = 0x4000;
const MAP_FIXED_NOREPLACE: u64 = 0x100000;
const MMAP_FLAGS: u64 = MAP_SHARED
    | MAP_PRIVATE
    | MAP_FIXED
    | MAP_ANONYMOUS
    | MAP_DENYWRITE
    | MAP_NORESERVE
    | MAP_FIXED_NOREPLACE;
pub(crate) const MMAP_BASE: u64 = 0x0000_7800_0000_0000;
const MMAP_LIMIT: u64 = 0x0000_7f00_0000_0000;
const MAX_MMAP_LENGTH: u64 = 1024 * 1024 * 1024;
const MAX_FDS: usize = 64;
const AT_FDCWD: u64 = (-100i64) as u64;
const AT_EMPTY_PATH: u64 = 0x1000;

const ARCH_SET_GS: u64 = 0x1001;
const ARCH_SET_FS: u64 = 0x1002;
const ARCH_GET_FS: u64 = 0x1003;
const ARCH_GET_GS: u64 = 0x1004;
const ARCH_SET_CPUID: u64 = 0x1011;
const ARCH_GET_CPUID: u64 = 0x1012;

const S_IFREG: u32 = 0o100000;
const S_IFCHR: u32 = 0o020000;
const S_IFDIR: u32 = 0o040000;

pub(crate) const OS_RELEASE: &[u8] = version::OS_RELEASE;

type SyscallFrame = TaskFrame;

#[derive(Clone, Copy)]
enum FileKind {
    Stdin,
    Stdout,
    Stderr,
    Init,
    OsRelease,
    Vfs(&'static [u8]),
    Directory(usize),
}

#[derive(Clone, Copy)]
struct OpenFile {
    kind: FileKind,
    offset: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Process {
    files: [Option<OpenFile>; MAX_FDS],
    directories: [[u8; 256]; MAX_FDS],
    fs_base: u64,
    gs_base: u64,
    program_break: u64,
    mmap_next: u64,
    tid_address: u64,
    robust_list: u64,
    random_state: u64,
    current_directory: [u8; 256],
    current_directory_length: usize,
}

impl Process {
    pub(crate) const fn empty() -> Self {
        Self {
            files: [None; MAX_FDS],
            directories: [[0; 256]; MAX_FDS],
            fs_base: 0,
            gs_base: 0,
            program_break: 0,
            mmap_next: MMAP_BASE,
            tid_address: 0,
            robust_list: 0,
            random_state: 0x4c49_4252_4152_4f53,
            current_directory: [0; 256],
            current_directory_length: 0,
        }
    }

    pub(crate) fn new(program_break: u64) -> Self {
        let mut process = Self::empty();
        process.files[0] = Some(OpenFile {
            kind: FileKind::Stdin,
            offset: 0,
        });
        process.files[1] = Some(OpenFile {
            kind: FileKind::Stdout,
            offset: 0,
        });
        process.files[2] = Some(OpenFile {
            kind: FileKind::Stderr,
            offset: 0,
        });
        process.current_directory[0] = b'/';
        process.current_directory_length = 1;
        process.program_break = program_break;
        process
    }

    pub(crate) fn reset_address_space(&mut self, program_break: u64) {
        self.program_break = program_break;
        self.mmap_next = MMAP_BASE;
        self.fs_base = 0;
        self.gs_base = 0;
        self.tid_address = 0;
        self.robust_list = 0;
    }

    pub(crate) const fn user_bases(&self) -> (u64, u64) {
        (self.fs_base, self.gs_base)
    }
}

static mut INIT_IMAGE: &[u8] = b"";

pub(crate) fn set_init_image(init_image: &'static [u8]) {
    unsafe { INIT_IMAGE = init_image };
}

#[no_mangle]
extern "C" fn rust_syscall_dispatch(frame: *mut SyscallFrame) -> u64 {
    unsafe { scheduler::reap_reported() };
    let frame = unsafe { &mut *frame };
    let result = match frame.rax {
        SYS_WRITE => sys_write(frame.rdi, frame.rsi, frame.rdx),
        SYS_READ => sys_read(frame.rdi, frame.rsi, frame.rdx),
        SYS_PREAD64 => sys_pread64(frame.rdi, frame.rsi, frame.rdx, frame.r10),
        SYS_WRITEV => sys_writev(frame.rdi, frame.rsi, frame.rdx),
        SYS_READV => sys_readv(frame.rdi, frame.rsi, frame.rdx),
        SYS_GETDENTS64 => sys_getdents64(frame.rdi, frame.rsi, frame.rdx),
        SYS_OPEN => sys_open(frame.rdi, frame.rsi),
        SYS_OPENAT => sys_openat(frame.rdi, frame.rsi, frame.rdx, frame.r10),
        SYS_CLOSE => sys_close(frame.rdi),
        SYS_LSEEK => sys_lseek(frame.rdi, frame.rsi, frame.rdx),
        SYS_STAT | SYS_LSTAT => sys_stat(frame.rdi, frame.rsi),
        SYS_FSTAT => sys_fstat(frame.rdi, frame.rsi),
        SYS_NEWFSTATAT => sys_newfstatat(frame.rdi, frame.rsi, frame.rdx, frame.r10),
        SYS_ACCESS => sys_access(AT_FDCWD, frame.rdi, frame.rsi, 0),
        SYS_GETCWD => sys_getcwd(frame.rdi, frame.rsi),
        SYS_CHDIR => sys_chdir(frame.rdi),
        SYS_FCHDIR => sys_fchdir(frame.rdi),
        SYS_GETDTABLESIZE => MAX_FDS as i64,
        SYS_SCHED_GETAFFINITY => sys_sched_getaffinity(frame.rdi, frame.rsi, frame.rdx),
        SYS_FACCESSAT | SYS_FACCESSAT2 => sys_access(frame.rdi, frame.rsi, frame.rdx, frame.r10),
        SYS_READLINK => sys_readlink(frame.rdi, frame.rsi, frame.rdx),
        SYS_READLINKAT => sys_readlinkat(frame.rdi, frame.rsi, frame.rdx, frame.r10),
        SYS_MMAP => sys_mmap(
            frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
        ),
        SYS_MPROTECT => sys_mprotect(frame.rdi, frame.rsi, frame.rdx),
        SYS_MUNMAP => sys_munmap(frame.rdi, frame.rsi),
        SYS_BRK => sys_brk(frame.rdi),
        SYS_MADVISE => 0,
        SYS_ARCH_PRCTL => sys_arch_prctl(frame.rdi, frame.rsi),
        SYS_SET_TID_ADDRESS => sys_set_tid_address(frame.rdi),
        SYS_SET_ROBUST_LIST => sys_set_robust_list(frame.rdi, frame.rsi),
        SYS_RSEQ => -ENOSYS,
        SYS_PRLIMIT64 => sys_prlimit64(frame.rdi, frame.rsi, frame.rdx, frame.r10),
        SYS_GETRANDOM => sys_getrandom(frame.rdi, frame.rsi, frame.rdx),
        SYS_UNAME => sys_uname(frame.rdi),
        SYS_GETPID => scheduler::current_pid() as i64,
        SYS_GETTID => scheduler::current_tid() as i64,
        SYS_GETPPID => scheduler::current_ppid() as i64,
        SYS_GETUID | SYS_GETEUID | SYS_GETGID | SYS_GETEGID => 0,
        SYS_SCHED_YIELD => sys_sched_yield(frame),
        SYS_NANOSLEEP => sys_nanosleep(frame),
        SYS_TIME => sys_time(frame.rdi),
        SYS_GETTIMEOFDAY => sys_gettimeofday(frame.rdi),
        SYS_CLOCK_GETTIME => sys_clock_gettime(frame.rdi, frame.rsi),
        SYS_FORK => sys_fork(frame),
        SYS_CLONE => sys_clone(frame),
        SYS_EXECVE => sys_execve(frame),
        SYS_WAIT4 => sys_wait4(frame),
        SYS_RT_SIGACTION | SYS_RT_SIGPROCMASK | SYS_SIGALTSTACK => 0,
        SYS_FUTEX => sys_futex(
            frame, frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
        ),
        SYS_IOCTL => -ENOSYS,
        SYS_TGKILL => -ENOSYS,
        SYS_EXIT | SYS_EXIT_GROUP => unsafe { scheduler::exit_current(frame.rdi, frame) },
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
    let file = match open_file(fd as usize) {
        Ok(file) => file,
        Err(error) => return error,
    };
    if !matches!(file.kind, FileKind::Stdout | FileKind::Stderr) {
        return -EBADF;
    }
    let Some(bytes) = (unsafe { memory::user_slice(buffer, length) }) else {
        return -EFAULT;
    };
    console::write(bytes);
    length as i64
}

fn sys_writev(fd: u64, iov: u64, count: u64) -> i64 {
    if count > 1024 {
        return -EINVAL;
    }
    let count = count as usize;
    let Some(vectors) = (unsafe { memory::user_slice(iov, count * 16) }) else {
        return -EFAULT;
    };
    let mut total = 0usize;
    for vector in vectors.as_chunks::<16>().0 {
        let base = u64::from_le_bytes(vector[..8].try_into().unwrap());
        let length = u64::from_le_bytes(vector[8..].try_into().unwrap());
        if length > isize::MAX as u64 || total as u64 + length > isize::MAX as u64 {
            return -EINVAL;
        }
        let written = sys_write(fd, base, length);
        if written < 0 {
            return written;
        }
        total += written as usize;
    }
    total as i64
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
    let mut file = match open_file(fd) {
        Ok(file) => file,
        Err(error) => return error,
    };
    if matches!(file.kind, FileKind::Stdin) {
        return 0;
    }
    if matches!(file.kind, FileKind::Directory(..)) {
        return -EISDIR;
    }
    let source = file_data(file.kind);
    let count = length.min(source.len().saturating_sub(file.offset));
    destination[..count].copy_from_slice(&source[file.offset..file.offset + count]);
    file.offset += count;
    if let Some(open) = open_file_mut(fd) {
        *open = Some(file);
    }
    count as i64
}

fn sys_pread64(fd: u64, buffer: u64, length: u64, offset: u64) -> i64 {
    if length > isize::MAX as u64 || offset > isize::MAX as u64 {
        return -EINVAL;
    }
    let length = length as usize;
    let offset = offset as usize;
    let Some(destination) = (unsafe { memory::user_slice_mut(buffer, length) }) else {
        return -EFAULT;
    };
    let file = match open_file(fd as usize) {
        Ok(file) => file,
        Err(error) => return error,
    };
    if matches!(file.kind, FileKind::Stdin) {
        return 0;
    }
    if matches!(file.kind, FileKind::Directory(..)) {
        return -EISDIR;
    }
    let source = file_data(file.kind);
    if offset >= source.len() {
        return 0;
    }
    let count = length.min(source.len() - offset);
    destination[..count].copy_from_slice(&source[offset..offset + count]);
    count as i64
}

fn sys_readv(fd: u64, iov: u64, count: u64) -> i64 {
    if count > 1024 {
        return -EINVAL;
    }
    let count = count as usize;
    let Some(vectors) = (unsafe { memory::user_slice(iov, count * 16) }) else {
        return -EFAULT;
    };
    let mut total = 0usize;
    for vector in vectors.as_chunks::<16>().0 {
        let base = u64::from_le_bytes(vector[..8].try_into().unwrap());
        let length = u64::from_le_bytes(vector[8..].try_into().unwrap());
        let read = sys_read(fd, base, length);
        if read < 0 {
            return read;
        }
        total += read as usize;
        if read as usize != length as usize {
            break;
        }
    }
    total as i64
}

fn sys_getdents64(fd: u64, buffer: u64, count: u64) -> i64 {
    if count == 0 || count > isize::MAX as u64 {
        return -EINVAL;
    }
    let count = count as usize;
    let Some(destination) = (unsafe { memory::user_slice_mut(buffer, count) }) else {
        return -EFAULT;
    };
    let mut file = match open_file(fd as usize) {
        Ok(file) => file,
        Err(error) => return error,
    };
    let FileKind::Directory(index) = file.kind else {
        return -ENOTDIR;
    };
    let Some(path) = directory_path(index) else {
        return -EBADF;
    };
    let Some((entries, entry_count)) = vfs::directory_entries(path) else {
        return -ENOENT;
    };
    let mut cursor = 0usize;
    let mut written = 0usize;
    let position = file.offset;
    let mut next_offset = position;
    for entry in &entries[..entry_count] {
        let name_length = entry.name_length + 1;
        let record_length = (19 + name_length + 7) & !7;
        if position >= cursor + record_length {
            cursor += record_length;
            continue;
        }
        if position > cursor || written + record_length > count {
            break;
        }
        let record = &mut destination[written..written + record_length];
        record.fill(0);
        write_u64(record, 0, cursor as u64 + 3);
        write_u64(record, 8, (cursor + record_length) as u64);
        write_u16(record, 16, record_length as u16);
        record[18] = if entry.directory { 4 } else { 8 };
        record[19..19 + entry.name_length].copy_from_slice(&entry.name[..entry.name_length]);
        written += record_length;
        next_offset = cursor + record_length;
        cursor += record_length;
    }
    if written == 0 && position < cursor {
        return -EINVAL;
    }
    file.offset = next_offset;
    if let Some(open) = open_file_mut(fd as usize) {
        *open = Some(file);
    }
    written as i64
}

fn sys_open(path_pointer: u64, flags: u64) -> i64 {
    sys_openat(AT_FDCWD, path_pointer, flags, 0)
}

fn sys_openat(dirfd: u64, path_pointer: u64, flags: u64, _mode: u64) -> i64 {
    if flags & 3 != 0 {
        return -EROFS;
    }
    let (path, path_length) = match resolve_user_path(dirfd, path_pointer) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let path = &path[..path_length];
    let kind = if path_matches(path, b"/init") {
        FileKind::Init
    } else if path_matches(path, b"/etc/os-release") {
        FileKind::OsRelease
    } else if let Some(data) = vfs::lookup(path) {
        FileKind::Vfs(data)
    } else if vfs::is_directory(path) {
        return match allocate_directory_fd(path) {
            Some(fd) => fd as i64,
            None => -EMFILE,
        };
    } else {
        return -ENOENT;
    };
    if flags & 0x10000 != 0 && !matches!(kind, FileKind::Directory(..)) {
        return -ENOTDIR;
    }
    match allocate_fd(kind) {
        Some(fd) => fd as i64,
        None => -EMFILE,
    }
}

fn sys_close(fd: u64) -> i64 {
    let fd = fd as usize;
    if fd < 3 {
        return 0;
    }
    match open_file_mut(fd) {
        Some(file) => {
            *file = None;
            0
        }
        None => -EBADF,
    }
}

fn sys_lseek(fd: u64, offset: u64, whence: u64) -> i64 {
    let fd = fd as usize;
    let mut file = match open_file(fd) {
        Ok(file) => file,
        Err(error) => return error,
    };
    if matches!(
        file.kind,
        FileKind::Stdin | FileKind::Stdout | FileKind::Stderr
    ) {
        return -ESPIPE;
    }
    if matches!(file.kind, FileKind::Directory(..)) {
        let requested = offset as i64;
        let new_offset = match whence {
            0 => requested,
            1 => file.offset as i64 + requested,
            _ => return -EINVAL,
        };
        if new_offset < 0 {
            return -EINVAL;
        }
        file.offset = new_offset as usize;
        if let Some(open) = open_file_mut(fd) {
            *open = Some(file);
        }
        return new_offset;
    }
    let length = file_data(file.kind).len() as i64;
    let requested = offset as i64;
    let new_offset = match whence {
        0 => requested,
        1 => file.offset as i64 + requested,
        2 => length + requested,
        _ => return -EINVAL,
    };
    if new_offset < 0 {
        return -EINVAL;
    }
    file.offset = new_offset as usize;
    if let Some(open) = open_file_mut(fd) {
        *open = Some(file);
    }
    new_offset
}

fn sys_stat(path_pointer: u64, stat_pointer: u64) -> i64 {
    let (path, path_length) = match resolve_user_path(AT_FDCWD, path_pointer) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let path = &path[..path_length];
    write_path_stat(path, stat_pointer)
}

fn sys_fstat(fd: u64, stat_pointer: u64) -> i64 {
    let file = match open_file(fd as usize) {
        Ok(file) => file,
        Err(error) => return error,
    };
    let (mode, length) = match file.kind {
        FileKind::Stdin | FileKind::Stdout | FileKind::Stderr => (S_IFCHR | 0o666, 0),
        FileKind::Init | FileKind::OsRelease => (S_IFREG | 0o444, file_data(file.kind).len()),
        FileKind::Vfs(data) => (S_IFREG | 0o555, data.len()),
        FileKind::Directory(..) => (S_IFDIR | 0o555, 0),
    };
    write_stat(stat_pointer, mode, length, fd + 1)
}

fn sys_newfstatat(dirfd: u64, path_pointer: u64, stat_pointer: u64, flags: u64) -> i64 {
    if flags & AT_EMPTY_PATH != 0 {
        if path_pointer == 0 {
            return sys_fstat(dirfd, stat_pointer);
        }
        let Some(first) = (unsafe { memory::read_user_byte(path_pointer) }) else {
            return -EFAULT;
        };
        if first == 0 {
            return sys_fstat(dirfd, stat_pointer);
        }
    }
    let (path, path_length) = match resolve_user_path(dirfd, path_pointer) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let path = &path[..path_length];
    write_path_stat(path, stat_pointer)
}

fn sys_getcwd(buffer: u64, size: u64) -> i64 {
    if size < 2 {
        return -ERANGE;
    }
    if size > isize::MAX as u64 {
        return -EINVAL;
    }
    let process = scheduler::current_process();
    let length = process.current_directory_length;
    if length + 1 > size as usize {
        return -ERANGE;
    }
    let Some(destination) = (unsafe { memory::user_slice_mut(buffer, length + 1) }) else {
        return -EFAULT;
    };
    destination[..length].copy_from_slice(&process.current_directory[..length]);
    destination[length] = 0;
    (length + 1) as i64
}

fn sys_chdir(path_pointer: u64) -> i64 {
    let (path, path_length) = match resolve_user_path(AT_FDCWD, path_pointer) {
        Ok(path) => path,
        Err(error) => return error,
    };
    if !vfs::is_directory(&path[..path_length]) {
        return -ENOTDIR;
    }
    set_current_directory(&path[..path_length])
}

fn sys_fchdir(fd: u64) -> i64 {
    let file = match open_file(fd as usize) {
        Ok(file) => file,
        Err(error) => return error,
    };
    let FileKind::Directory(index) = file.kind else {
        return -ENOTDIR;
    };
    let Some(path) = directory_path(index) else {
        return -EBADF;
    };
    set_current_directory(path)
}

fn set_current_directory(path: &[u8]) -> i64 {
    let Some((canonical, canonical_length)) = vfs::canonicalize(path) else {
        return -ENAMETOOLONG;
    };
    let process = scheduler::current_process();
    process.current_directory = canonical;
    process.current_directory_length = canonical_length;
    0
}

fn sys_sched_getaffinity(pid: u64, size: u64, mask: u64) -> i64 {
    if !scheduler::task_exists(pid) {
        return -ESRCH;
    }
    if size < 8 || size > isize::MAX as u64 {
        return -EINVAL;
    }
    let Some(destination) = (unsafe { memory::user_slice_mut(mask, size as usize) }) else {
        return -EFAULT;
    };
    destination.fill(0);
    destination[..8].copy_from_slice(&1u64.to_le_bytes());
    size as i64
}

fn sys_access(dirfd: u64, path_pointer: u64, _mode: u64, _flags: u64) -> i64 {
    let (path, path_length) = match resolve_user_path(dirfd, path_pointer) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let path = &path[..path_length];
    if path_exists(path) {
        0
    } else {
        -ENOENT
    }
}

fn sys_readlink(path_pointer: u64, buffer: u64, length: u64) -> i64 {
    sys_readlinkat(AT_FDCWD, path_pointer, buffer, length)
}

fn sys_readlinkat(dirfd: u64, path_pointer: u64, buffer: u64, length: u64) -> i64 {
    let (path, path_length) = match resolve_user_path(dirfd, path_pointer) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let path = &path[..path_length];
    if !path_matches(path, b"/proc/self/exe") {
        return -EINVAL;
    }
    let target = b"/init";
    let count = (length as usize).min(target.len());
    let Some(destination) = (unsafe { memory::user_slice_mut(buffer, length as usize) }) else {
        return -EFAULT;
    };
    destination[..count].copy_from_slice(&target[..count]);
    count as i64
}

fn sys_mmap(address: u64, length: u64, protection: u64, flags: u64, fd: u64, offset: u64) -> i64 {
    if length == 0
        || length > MAX_MMAP_LENGTH
        || protection & !7 != 0
        || !offset.is_multiple_of(PAGE_SIZE as u64)
        || flags & !MMAP_FLAGS != 0
        || flags & (MAP_SHARED | MAP_PRIVATE) == 0
        || flags & MAP_SHARED != 0 && flags & MAP_PRIVATE != 0
        || flags & MAP_FIXED != 0 && flags & MAP_FIXED_NOREPLACE != 0
    {
        return -EINVAL;
    }
    if flags & MAP_SHARED != 0 {
        return -ENOSYS;
    }
    let anonymous = flags & MAP_ANONYMOUS != 0;
    if !anonymous && offset.checked_add(length).is_none() {
        return -EOVERFLOW;
    }
    let source = if anonymous {
        None
    } else {
        match open_file(fd as usize) {
            Ok(file) if matches!(file.kind, FileKind::Directory(..)) => return -ENOTDIR,
            Ok(file)
                if !matches!(
                    file.kind,
                    FileKind::Stdin | FileKind::Stdout | FileKind::Stderr
                ) =>
            {
                Some(file_data(file.kind))
            }
            Ok(_) => return -EBADF,
            Err(error) => return error,
        }
    };
    let pages = (length as usize).div_ceil(PAGE_SIZE);
    let Some(mapping_length) = pages.checked_mul(PAGE_SIZE) else {
        return -ENOMEM;
    };
    let mapping_length = mapping_length as u64;
    let fixed = flags & MAP_FIXED != 0;
    let fixed_noreplace = flags & MAP_FIXED_NOREPLACE != 0;
    if (fixed || fixed_noreplace) && (address == 0 || !address.is_multiple_of(PAGE_SIZE as u64)) {
        return -EINVAL;
    }

    let start = if fixed || fixed_noreplace {
        address
    } else {
        match find_mmap_address(mapping_length) {
            Some(start) => start,
            None => return -ENOMEM,
        }
    };
    if !valid_mapping_range(start, mapping_length) {
        return -EINVAL;
    }
    if fixed_noreplace && !memory::user_range_free(start, mapping_length as usize) {
        return -ENOMEM;
    }
    if fixed {
        memory::unmap_user_range(start, mapping_length as usize);
    }

    let page_flags = PRESENT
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
    let mut mapped = 0usize;
    while mapped < pages {
        let page_address = start + (mapped * PAGE_SIZE) as u64;
        let Some(frame) = memory::allocate_frame() else {
            memory::unmap_user_range(start, mapped * PAGE_SIZE);
            return -ENOMEM;
        };
        unsafe { memory::zero_physical(frame) };
        if let Some(data) = source {
            let Some(file_offset) = offset
                .checked_add((mapped * PAGE_SIZE) as u64)
                .and_then(|value| usize::try_from(value).ok())
            else {
                memory::free_frame(frame);
                memory::unmap_user_range(start, mapped * PAGE_SIZE);
                return -EOVERFLOW;
            };
            if file_offset < data.len() {
                let count = (data.len() - file_offset).min(PAGE_SIZE);
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        data.as_ptr().add(file_offset),
                        memory::physical_to_virtual(frame),
                        count,
                    );
                }
            }
        }
        if memory::map_page(page_address, frame, page_flags).is_err() {
            memory::free_frame(frame);
            memory::unmap_user_range(start, mapped * PAGE_SIZE);
            return -ENOMEM;
        }
        mapped += 1;
    }
    if !fixed && !fixed_noreplace {
        scheduler::current_process().mmap_next = start + mapping_length;
    }
    start as i64
}

fn sys_mprotect(address: u64, length: u64, protection: u64) -> i64 {
    if length == 0 || !address.is_multiple_of(PAGE_SIZE as u64) || protection & !7 != 0 {
        return -EINVAL;
    }
    if !valid_mapping_range(address, length) {
        return -EINVAL;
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
    match memory::protect_user_range(address, length as usize, flags) {
        Ok(()) => 0,
        Err(_) => -ENOMEM,
    }
}

fn sys_munmap(address: u64, length: u64) -> i64 {
    if length == 0 {
        return -EINVAL;
    }
    let start = address & !(PAGE_SIZE as u64 - 1);
    let Some(requested_end) = address.checked_add(length) else {
        return -EINVAL;
    };
    if start >= 0x0000_8000_0000_0000 {
        return -EINVAL;
    }
    let end = requested_end.min(0x0000_8000_0000_0000);
    memory::unmap_user_range(start, (end - start) as usize);
    0
}

fn sys_brk(address: u64) -> i64 {
    let current = scheduler::current_process().program_break;
    if address == 0 {
        return current as i64;
    }
    if !valid_mapping_range(address, 1) {
        return current as i64;
    }
    let old_page = align_up_address(current);
    let new_page = align_up_address(address);
    if new_page > old_page {
        if !memory::user_range_free(old_page, (new_page - old_page) as usize) {
            return current as i64;
        }
        if map_anonymous_range(
            old_page,
            (new_page - old_page) as usize,
            PROT_READ | PROT_WRITE,
        )
        .is_err()
        {
            return current as i64;
        }
    } else if new_page < old_page {
        memory::unmap_user_range(new_page, (old_page - new_page) as usize);
    }
    scheduler::current_process().program_break = address;
    address as i64
}

fn sys_arch_prctl(code: u64, address: u64) -> i64 {
    let process = scheduler::current_process();
    match code {
        ARCH_SET_FS => {
            if !is_user_address(address) {
                return -EINVAL;
            }
            process.fs_base = address;
            unsafe { x86_64::write_fs_base(address) };
            0
        }
        ARCH_SET_GS => {
            if !is_user_address(address) {
                return -EINVAL;
            }
            process.gs_base = address;
            unsafe { x86_64::write_gs_base(address) };
            0
        }
        ARCH_GET_FS | ARCH_GET_GS => {
            let value = if code == ARCH_GET_FS {
                process.fs_base
            } else {
                process.gs_base
            };
            let Some(destination) = (unsafe { memory::user_slice_mut(address, 8) }) else {
                return -EFAULT;
            };
            destination.copy_from_slice(&value.to_le_bytes());
            0
        }
        ARCH_SET_CPUID => 0,
        ARCH_GET_CPUID => {
            let Some(destination) = (unsafe { memory::user_slice_mut(address, 8) }) else {
                return -EFAULT;
            };
            destination.copy_from_slice(&1u64.to_le_bytes());
            0
        }
        _ => -EINVAL,
    }
}

fn sys_set_tid_address(address: u64) -> i64 {
    if unsafe { memory::user_slice_mut(address, 4) }.is_none() {
        return -EFAULT;
    }
    scheduler::current_process().tid_address = address;
    scheduler::current_pid() as i64
}

fn sys_set_robust_list(address: u64, length: u64) -> i64 {
    if address != 0 && !unsafe { memory::user_buffer_ok(address, length as usize, USER) } {
        return -EFAULT;
    }
    scheduler::current_process().robust_list = address;
    0
}

fn sys_prlimit64(pid: u64, resource: u64, new_limit: u64, old_limit: u64) -> i64 {
    if pid != 0 {
        return -EINVAL;
    }
    let (current, maximum) = match resource {
        1 => (1024 * 1024 * 1024, u64::MAX),
        3 => (8 * 1024 * 1024, u64::MAX),
        7 => (MAX_FDS as u64, MAX_FDS as u64),
        _ => (u64::MAX, u64::MAX),
    };
    if new_limit != 0 {
        return -EPERM;
    }
    if old_limit != 0 {
        let Some(destination) = (unsafe { memory::user_slice_mut(old_limit, 16) }) else {
            return -EFAULT;
        };
        destination[..8].copy_from_slice(&current.to_le_bytes());
        destination[8..].copy_from_slice(&maximum.to_le_bytes());
    }
    0
}

fn sys_getrandom(buffer: u64, length: u64, _flags: u64) -> i64 {
    if length > isize::MAX as u64 {
        return -EFAULT;
    }
    let length = length as usize;
    let Some(destination) = (unsafe { memory::user_slice_mut(buffer, length) }) else {
        return -EFAULT;
    };
    let process = scheduler::current_process();
    for chunk in destination.chunks_mut(8) {
        process.random_state ^= process.random_state << 13;
        process.random_state ^= process.random_state >> 7;
        process.random_state ^= process.random_state << 17;
        let bytes = process.random_state.to_le_bytes();
        chunk.copy_from_slice(&bytes[..chunk.len()]);
    }
    length as i64
}

fn sys_uname(address: u64) -> i64 {
    let Some(destination) = (unsafe { memory::user_slice_mut(address, 6 * 65) }) else {
        return -EFAULT;
    };
    destination.fill(0);
    for (index, value) in [
        b"LibraryOS".as_slice(),
        b"libraryos".as_slice(),
        version::VERSION,
        version::VERSION,
        b"x86_64".as_slice(),
        b"LibraryOS".as_slice(),
    ]
    .iter()
    .enumerate()
    {
        let start = index * 65;
        destination[start..start + value.len()].copy_from_slice(value);
    }
    0
}

fn wall_clock_ns() -> u64 {
    if let Some(date) = crate::rtc::read() {
        let days = days_from_civil(date.year as i64, date.month as u32, date.day as u32);
        let seconds =
            days * 86_400 + date.hour as i64 * 3_600 + date.minute as i64 * 60 + date.second as i64;
        return seconds.max(0) as u64 * 1_000_000_000;
    }
    scheduler::monotonic_ns()
}

fn days_from_civil(mut year: i64, month: u32, day: u32) -> i64 {
    year -= i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let adjusted_month = month as i64 + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day as i64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn sys_time(time_pointer: u64) -> i64 {
    let seconds = (wall_clock_ns() / 1_000_000_000) as i64;
    if time_pointer != 0 {
        let Some(destination) = (unsafe { memory::user_slice_mut(time_pointer, 8) }) else {
            return -EFAULT;
        };
        destination.copy_from_slice(&seconds.to_le_bytes());
    }
    seconds
}

fn sys_gettimeofday(time_pointer: u64) -> i64 {
    if time_pointer == 0 {
        return 0;
    }
    let nanoseconds = wall_clock_ns();
    let Some(destination) = (unsafe { memory::user_slice_mut(time_pointer, 16) }) else {
        return -EFAULT;
    };
    destination[..8].copy_from_slice(&(nanoseconds / 1_000_000_000).to_le_bytes());
    destination[8..].copy_from_slice(&(nanoseconds % 1_000_000_000 / 1_000).to_le_bytes());
    0
}

fn sys_clock_gettime(clock_id: u64, timespec_pointer: u64) -> i64 {
    if clock_id > 1 {
        return -EINVAL;
    }
    let nanoseconds = if clock_id == 0 {
        wall_clock_ns()
    } else {
        scheduler::monotonic_ns()
    };
    let Some(destination) = (unsafe { memory::user_slice_mut(timespec_pointer, 16) }) else {
        return -EFAULT;
    };
    destination[..8].copy_from_slice(&(nanoseconds / 1_000_000_000).to_le_bytes());
    destination[8..].copy_from_slice(&(nanoseconds % 1_000_000_000).to_le_bytes());
    0
}

fn read_timeout_ticks(pointer: u64) -> Result<u64, i64> {
    let Some(bytes) = (unsafe { memory::user_slice(pointer, 16) }) else {
        return Err(-EFAULT);
    };
    let seconds = u64::from_le_bytes(bytes[..8].try_into().unwrap());
    let nanoseconds = u64::from_le_bytes(bytes[8..].try_into().unwrap());
    if seconds > i64::MAX as u64 || nanoseconds >= 1_000_000_000 {
        return Err(-EINVAL);
    }
    let total = seconds
        .checked_mul(1_000_000_000)
        .and_then(|value| value.checked_add(nanoseconds))
        .ok_or(-EINVAL)?;
    let ticks = total
        .checked_add(9_999_999)
        .map(|value| value / 10_000_000)
        .ok_or(-EINVAL)?;
    Ok(ticks)
}

fn sys_nanosleep(frame: &mut SyscallFrame) -> i64 {
    if frame.rdi == 0 {
        return -EFAULT;
    }
    let ticks = match read_timeout_ticks(frame.rdi) {
        Ok(ticks) => ticks,
        Err(error) => return error,
    };
    if frame.rsi != 0 && unsafe { memory::user_slice_mut(frame.rsi, 16) }.is_none() {
        return -EFAULT;
    }
    if ticks == 0 {
        return 0;
    }
    unsafe { scheduler::sleep_current(frame, ticks) }
}

fn sys_sched_yield(frame: &mut SyscallFrame) -> i64 {
    unsafe { scheduler::yield_current(frame) }
}

fn sys_fork(frame: &mut SyscallFrame) -> i64 {
    match scheduler::fork_current(frame) {
        Ok(pid) => pid as i64,
        Err(_) => -ENOMEM,
    }
}

fn sys_clone(frame: &mut SyscallFrame) -> i64 {
    const CSIGNAL: u64 = 0xff;
    const SIGCHLD: u64 = 17;
    if frame.rdi == SIGCHLD {
        return sys_fork(frame);
    }
    if frame.rdi & !CSIGNAL == 0 {
        return -ENOSYS;
    }
    -ENOSYS
}

fn sys_execve(frame: &mut SyscallFrame) -> i64 {
    const MAX_ARGS: usize = 64;
    const ARG_BYTES: usize = 256;
    let (path, path_length) = match resolve_user_path(AT_FDCWD, frame.rdi) {
        Ok(path) => path,
        Err(error) => return error,
    };
    let path = &path[..path_length];
    let image = if path_matches(path, b"/init") {
        unsafe { INIT_IMAGE }
    } else if path_matches(path, b"/etc/os-release") {
        OS_RELEASE
    } else if let Some(image) = vfs::lookup(path) {
        image
    } else {
        return -ENOENT;
    };

    let mut argv_storage = [[0u8; ARG_BYTES]; MAX_ARGS];
    let mut argv_lengths = [0usize; MAX_ARGS];
    let argv_count = match read_string_vector(frame.rsi, &mut argv_storage, &mut argv_lengths) {
        Ok(count) => count,
        Err(error) => return error,
    };
    let mut envp_storage = [[0u8; ARG_BYTES]; MAX_ARGS];
    let mut envp_lengths = [0usize; MAX_ARGS];
    let envp_count = match read_string_vector(frame.rdx, &mut envp_storage, &mut envp_lengths) {
        Ok(count) => count,
        Err(error) => return error,
    };
    let mut argv = [&[][..]; MAX_ARGS];
    for (index, reference) in argv.iter_mut().enumerate().take(argv_count) {
        *reference = &argv_storage[index][..argv_lengths[index]];
    }
    let mut envp = [&[][..]; MAX_ARGS];
    for (index, reference) in envp.iter_mut().enumerate().take(envp_count) {
        *reference = &envp_storage[index][..envp_lengths[index]];
    }

    let mut page_tables = match PageTables::try_new() {
        Ok(page_tables) => page_tables,
        Err(_) => return -ENOMEM,
    };
    let loaded = match elf::load(
        &mut page_tables,
        image,
        &argv[..argv_count],
        &envp[..envp_count],
    ) {
        Ok(loaded) => loaded,
        Err(_) => {
            unsafe { page_tables.destroy() };
            return -ENOEXEC;
        }
    };
    unsafe { scheduler::install_exec(page_tables, loaded.program_break) };
    frame.rip = loaded.entry;
    frame.cs = 0x23;
    frame.rflags = 0x202;
    frame.rsp = loaded.stack_pointer;
    frame.ss = 0x1b;
    frame.rax = 0;
    0
}

fn read_string_vector(
    pointer: u64,
    storage: &mut [[u8; 256]; 64],
    lengths: &mut [usize; 64],
) -> Result<usize, i64> {
    if pointer == 0 {
        return Ok(0);
    }
    let mut count = 0usize;
    loop {
        if count == storage.len() {
            return Err(-E2BIG);
        }
        let Some(entry) = (unsafe { memory::user_slice(pointer + (count as u64) * 8, 8) }) else {
            return Err(-EFAULT);
        };
        let string_pointer = u64::from_le_bytes(entry.try_into().unwrap());
        if string_pointer == 0 {
            return Ok(count);
        }
        lengths[count] = read_user_cstring(string_pointer, &mut storage[count])?;
        count += 1;
    }
}

fn read_user_cstring(pointer: u64, output: &mut [u8; 256]) -> Result<usize, i64> {
    let mut length = 0usize;
    loop {
        if length == output.len() {
            return Err(-ENAMETOOLONG);
        }
        let Some(byte) = (unsafe { memory::read_user_byte(pointer + length as u64) }) else {
            return Err(-EFAULT);
        };
        if byte == 0 {
            return Ok(length);
        }
        output[length] = byte;
        length += 1;
    }
}

fn sys_wait4(frame: &mut SyscallFrame) -> i64 {
    const WNOHANG: u64 = 1;
    let pid = frame.rdi as u32 as i32 as i64;
    let status_pointer = frame.rsi;
    let options = frame.rdx;
    if pid < -1 || options & !WNOHANG != 0 {
        return -EINVAL;
    }
    let pid = if pid == 0 { -1 } else { pid };
    if status_pointer != 0 && unsafe { memory::user_slice_mut(status_pointer, 4) }.is_none() {
        return -EFAULT;
    }
    if frame.r10 != 0 {
        let Some(usage) = (unsafe { memory::user_slice_mut(frame.r10, 144) }) else {
            return -EFAULT;
        };
        usage.fill(0);
    }
    if let Some((child, exit_status)) = scheduler::try_reap(pid) {
        if status_pointer != 0 {
            let Some(destination) = (unsafe { memory::user_slice_mut(status_pointer, 4) }) else {
                return -EFAULT;
            };
            let status = ((exit_status & 0xff) << 8) as u32;
            destination.copy_from_slice(&status.to_le_bytes());
        }
        return child as i64;
    }
    if !scheduler::has_child(pid) {
        return -ECHILD;
    }
    if options & WNOHANG != 0 {
        return 0;
    }
    unsafe { scheduler::wait_current(frame, pid, status_pointer) }
}

fn sys_futex(
    frame: &mut SyscallFrame,
    address: u64,
    operation: u64,
    value: u64,
    _timeout: u64,
    _value2: u64,
    _value3: u64,
) -> i64 {
    const FUTEX_WAIT: u64 = 0;
    const FUTEX_WAKE: u64 = 1;
    const FUTEX_PRIVATE_FLAG: u64 = 0x80;
    let command = operation & 0x7f;
    if operation & !(0x7f | FUTEX_PRIVATE_FLAG) != 0 {
        return -EINVAL;
    }
    if !unsafe { memory::user_buffer_ok(address, 4, USER) } {
        return -EFAULT;
    }
    match command {
        FUTEX_WAIT => {
            let Some(current) = (unsafe { memory::user_slice(address, 4) }) else {
                return -EFAULT;
            };
            if u32::from_le_bytes(current.try_into().unwrap()) != value as u32 {
                return -EAGAIN;
            }
            let ticks = if _timeout == 0 {
                0
            } else {
                match read_timeout_ticks(_timeout) {
                    Ok(ticks) => ticks,
                    Err(error) => return error,
                }
            };
            if ticks == 0 && _timeout != 0 {
                return -ETIMEDOUT;
            }
            unsafe { scheduler::futex_wait_current(frame, address, ticks) }
        }
        FUTEX_WAKE => scheduler::futex_wake(address, value) as i64,
        _ => -ENOSYS,
    }
}

fn file_data(kind: FileKind) -> &'static [u8] {
    match kind {
        FileKind::Init => unsafe { INIT_IMAGE },
        FileKind::OsRelease => OS_RELEASE,
        FileKind::Vfs(data) => data,
        FileKind::Directory(..) => &[],
        FileKind::Stdin | FileKind::Stdout | FileKind::Stderr => &[],
    }
}

fn open_file(fd: usize) -> Result<OpenFile, i64> {
    scheduler::current_process()
        .files
        .get(fd)
        .copied()
        .flatten()
        .ok_or(-EBADF)
}

fn open_file_mut(fd: usize) -> Option<&'static mut Option<OpenFile>> {
    scheduler::current_process().files.get_mut(fd)
}

fn allocate_fd(kind: FileKind) -> Option<usize> {
    let process = scheduler::current_process();
    for fd in 3..process.files.len() {
        if process.files[fd].is_none() {
            process.files[fd] = Some(OpenFile { kind, offset: 0 });
            return Some(fd);
        }
    }
    None
}

fn resolve_user_path(dirfd: u64, pointer: u64) -> Result<([u8; 256], usize), i64> {
    let (path, path_length) = read_user_path(pointer)?;
    if path_length == 0 {
        return Err(-ENOENT);
    }
    if path[0] == b'/' {
        return vfs::canonicalize(&path[..path_length]).ok_or(-ENAMETOOLONG);
    }
    let (base, base_length) = if dirfd == AT_FDCWD {
        let process = scheduler::current_process();
        (process.current_directory, process.current_directory_length)
    } else {
        let file = open_file(dirfd as usize)?;
        match file.kind {
            FileKind::Directory(index) => {
                let Some(path) = directory_path(index) else {
                    return Err(-EBADF);
                };
                let mut base = [0u8; 256];
                base[..path.len()].copy_from_slice(path);
                (base, path.len())
            }
            _ => return Err(-ENOTDIR),
        }
    };
    if base_length + 1 + path_length >= 256 {
        return Err(-ENAMETOOLONG);
    }
    let mut joined = [0u8; 256];
    joined[..base_length].copy_from_slice(&base[..base_length]);
    if base_length == 0 || base[base_length - 1] != b'/' {
        joined[base_length] = b'/';
        joined[base_length + 1..base_length + 1 + path_length]
            .copy_from_slice(&path[..path_length]);
        vfs::canonicalize(&joined[..base_length + 1 + path_length]).ok_or(-ENAMETOOLONG)
    } else {
        joined[base_length..base_length + path_length].copy_from_slice(&path[..path_length]);
        vfs::canonicalize(&joined[..base_length + path_length]).ok_or(-ENAMETOOLONG)
    }
}

fn allocate_directory_fd(path: &[u8]) -> Option<usize> {
    let process = scheduler::current_process();
    for fd in 3..MAX_FDS {
        if process.files[fd].is_none() {
            process.directories[fd][..path.len()].copy_from_slice(path);
            process.files[fd] = Some(OpenFile {
                kind: FileKind::Directory(fd),
                offset: 0,
            });
            return Some(fd);
        }
    }
    None
}

fn directory_path(index: usize) -> Option<&'static [u8]> {
    let process = scheduler::current_process();
    let bytes = process.directories.get(index)?;
    let length = bytes.iter().position(|&byte| byte == 0)?;
    Some(&bytes[..length])
}

fn read_user_path(pointer: u64) -> Result<([u8; 256], usize), i64> {
    let mut path = [0u8; 256];
    let mut length = 0usize;
    loop {
        if length == path.len() {
            return Err(-ENAMETOOLONG);
        }
        let Some(address) = pointer.checked_add(length as u64) else {
            return Err(-EFAULT);
        };
        let Some(byte) = (unsafe { memory::read_user_byte(address) }) else {
            return Err(-EFAULT);
        };
        if byte == 0 {
            return Ok((path, length));
        }
        path[length] = byte;
        length += 1;
    }
}

fn path_matches(path: &[u8], expected: &[u8]) -> bool {
    path.iter()
        .zip(expected)
        .all(|(a, b)| a.eq_ignore_ascii_case(b))
        && path.len() == expected.len()
}

fn path_exists(path: &[u8]) -> bool {
    path_matches(path, b"/init")
        || path_matches(path, b"/etc/os-release")
        || vfs::lookup(path).is_some()
        || path_is_directory(path)
}

fn path_is_directory(path: &[u8]) -> bool {
    vfs::is_directory(path)
}

fn write_path_stat(path: &[u8], stat_pointer: u64) -> i64 {
    if path_matches(path, b"/init") || path_matches(path, b"/etc/os-release") {
        let data = if path_matches(path, b"/init") {
            unsafe { INIT_IMAGE }
        } else {
            OS_RELEASE
        };
        return write_stat(stat_pointer, S_IFREG | 0o444, data.len(), 1);
    }
    if let Some(data) = vfs::lookup(path) {
        return write_stat(stat_pointer, S_IFREG | 0o555, data.len(), 2);
    }
    if path_is_directory(path) {
        return write_stat(stat_pointer, S_IFDIR | 0o555, 0, 3);
    }
    -ENOENT
}

fn write_stat(pointer: u64, mode: u32, length: usize, inode: u64) -> i64 {
    let Some(buffer) = (unsafe { memory::user_slice_mut(pointer, 144) }) else {
        return -EFAULT;
    };
    buffer.fill(0);
    write_u64(buffer, 8, inode);
    write_u64(buffer, 16, 1);
    write_u32(buffer, 24, mode);
    write_u64(buffer, 48, length as u64);
    write_u64(buffer, 56, PAGE_SIZE as u64);
    write_u64(buffer, 64, (length as u64).div_ceil(PAGE_SIZE as u64));
    0
}

fn write_u16(buffer: &mut [u8], offset: usize, value: u16) {
    buffer[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn write_u32(buffer: &mut [u8], offset: usize, value: u32) {
    buffer[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u64(buffer: &mut [u8], offset: usize, value: u64) {
    buffer[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn find_mmap_address(length: u64) -> Option<u64> {
    let mut address = scheduler::current_process().mmap_next;
    while address < MMAP_LIMIT {
        let end = address.checked_add(length)?;
        if end > MMAP_LIMIT {
            return None;
        }
        if memory::user_range_free(address, length as usize) {
            return Some(address);
        }
        address = address.checked_add(2 * 1024 * 1024)?;
    }
    None
}

fn valid_mapping_range(address: u64, length: u64) -> bool {
    (0x1_0000..0x0000_8000_0000_0000).contains(&address)
        && address
            .checked_add(length)
            .is_some_and(|end| end <= 0x0000_8000_0000_0000)
}

fn map_anonymous_range(address: u64, length: usize, protection: u64) -> Result<(), i64> {
    let result = sys_mmap(
        address,
        length as u64,
        protection,
        MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE,
        u64::MAX,
        0,
    );
    if result < 0 {
        Err(result)
    } else {
        Ok(())
    }
}

fn align_up_address(address: u64) -> u64 {
    (address + PAGE_SIZE as u64 - 1) & !(PAGE_SIZE as u64 - 1)
}

fn is_user_address(address: u64) -> bool {
    address < 0x0000_8000_0000_0000
}
