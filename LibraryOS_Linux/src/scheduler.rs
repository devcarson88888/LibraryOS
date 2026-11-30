use crate::arch::x86_64::{self, TaskFrame};
use crate::console;
use crate::memory::{self, PageTables, KERNEL_STACK_PAGES, KERNEL_STACK_SIZE, PAGE_SIZE};
use crate::syscall::Process;

pub const MAX_TASKS: usize = 32;
const TIMER_HZ: u64 = 100;
const NS_PER_TICK: u64 = 1_000_000_000 / TIMER_HZ;
const ETIMEDOUT: u64 = (-110i64) as u64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Unused,
    Runnable,
    Sleeping,
    Zombie,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WaitKind {
    None,
    Process,
    Futex,
}

#[repr(align(16))]
#[derive(Clone, Copy)]
struct FpuState {
    bytes: [u8; 512],
}

impl FpuState {
    const fn empty() -> Self {
        Self { bytes: [0; 512] }
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.bytes.as_mut_ptr()
    }

    fn as_ptr(&self) -> *const u8 {
        self.bytes.as_ptr()
    }
}

#[derive(Clone, Copy)]
pub struct Task {
    pub pid: u64,
    pub ppid: u64,
    pub state: TaskState,
    pub page_tables: PageTables,
    pub kernel_stack_top: u64,
    pub saved_rsp: u64,
    pub process: Process,
    fpu_state: FpuState,
    pub exit_status: u64,
    pub wake_tick: u64,
    pub wait_kind: WaitKind,
    pub wait_pid: i64,
    pub wait_status_pointer: u64,
    pub futex_address: u64,
    pub wait_reported: bool,
}

impl Task {
    const fn empty() -> Self {
        Self {
            pid: 0,
            ppid: 0,
            state: TaskState::Unused,
            page_tables: PageTables::empty(),
            kernel_stack_top: 0,
            saved_rsp: 0,
            process: Process::empty(),
            fpu_state: FpuState::empty(),
            exit_status: 0,
            wake_tick: 0,
            wait_kind: WaitKind::None,
            wait_pid: 0,
            wait_status_pointer: 0,
            futex_address: 0,
            wait_reported: false,
        }
    }
}

static mut TASKS: [Task; MAX_TASKS] = [Task::empty(); MAX_TASKS];
static mut CURRENT: Option<usize> = None;
static mut NEXT_PID: u64 = 2;
static mut TICKS: u64 = 0;

pub fn init(page_tables: PageTables, kernel_stack_top: u64, process: Process) {
    unsafe {
        TASKS[0] = Task {
            pid: 1,
            ppid: 0,
            state: TaskState::Runnable,
            page_tables,
            kernel_stack_top,
            saved_rsp: 0,
            process,
            fpu_state: FpuState::empty(),
            exit_status: 0,
            wake_tick: 0,
            wait_kind: WaitKind::None,
            wait_pid: 0,
            wait_status_pointer: 0,
            futex_address: 0,
            wait_reported: false,
        };
        CURRENT = Some(0);
        x86_64::reset_fpu(TASKS[0].fpu_state.as_mut_ptr());
        memory::set_page_tables(page_tables);
    }
}

pub fn current_task() -> &'static mut Task {
    let index = unsafe { CURRENT.unwrap_or(0) };
    unsafe { &mut *&raw mut TASKS[index] }
}

pub fn current_process() -> &'static mut Process {
    &mut current_task().process
}

pub fn current_pid() -> u64 {
    current_task().pid
}

pub fn current_tid() -> u64 {
    current_task().pid
}

pub fn current_ppid() -> u64 {
    current_task().ppid
}

pub fn task_exists(pid: u64) -> bool {
    if pid == 0 {
        return true;
    }
    unsafe {
        let tasks = &mut *&raw mut TASKS;
        tasks
            .iter()
            .any(|task| task.pid == pid && task.state != TaskState::Unused)
    }
}

pub fn has_child(pid: i64) -> bool {
    let parent_pid = current_pid();
    unsafe {
        let tasks = &mut *&raw mut TASKS;
        tasks.iter().any(|task| {
            task.ppid == parent_pid
                && task.state != TaskState::Unused
                && !task.wait_reported
                && (pid == -1 || task.pid == pid as u64)
        })
    }
}

pub fn monotonic_ns() -> u64 {
    unsafe { TICKS.wrapping_mul(NS_PER_TICK) }
}

pub unsafe fn on_irq(frame: *mut TaskFrame, vector: u64) {
    x86_64::send_eoi(vector);
    if vector != 32 {
        return;
    }
    let current = CURRENT.unwrap_or(0);
    let current_running = TASKS[current].state == TaskState::Runnable;
    TICKS = TICKS.wrapping_add(1);
    wake_sleepers();
    if !current_running {
        let next = if TASKS[current].state == TaskState::Runnable {
            Some(current)
        } else {
            next_runnable(current)
        };
        if let Some(next) = next {
            activate_and_restore(next);
        }
        return;
    }
    if scheduling_target(current).is_some() {
        switch_from_frame(frame);
    }
}

pub(crate) unsafe fn reap_reported() {
    let current = CURRENT.unwrap_or(0);
    let tasks = &mut *&raw mut TASKS;
    for (index, task) in tasks.iter_mut().enumerate() {
        if index == current {
            continue;
        }
        if task.state != TaskState::Zombie || !task.wait_reported {
            continue;
        }
        let tables = task.page_tables;
        let stack = task.kernel_stack_top - KERNEL_STACK_SIZE as u64;
        *task = Task::empty();
        tables.destroy();
        free_kernel_stack(stack);
    }
}

unsafe fn wake_sleepers() {
    let tasks = &mut *&raw mut TASKS;
    for task in tasks.iter_mut() {
        if task.state != TaskState::Sleeping || task.wake_tick > TICKS {
            continue;
        }
        let result = match task.wait_kind {
            WaitKind::None => 0,
            WaitKind::Futex => ETIMEDOUT,
            WaitKind::Process => continue,
        };
        set_frame_return(task, result);
        task.state = TaskState::Runnable;
        task.wait_kind = WaitKind::None;
        task.wait_pid = 0;
        task.wait_status_pointer = 0;
        task.futex_address = 0;
        task.wake_tick = 0;
    }
}

pub unsafe fn yield_current(frame: *mut TaskFrame) -> ! {
    let current = CURRENT.unwrap_or(0);
    (*frame).rax = 0;
    TASKS[current].saved_rsp = frame as u64;
    x86_64::save_fpu(TASKS[current].fpu_state.as_mut_ptr());
    let next = scheduling_target(current).unwrap_or(current);
    activate_and_restore(next);
}

pub unsafe fn sleep_current(frame: *mut TaskFrame, ticks: u64) -> ! {
    let current = CURRENT.unwrap_or(0);
    TASKS[current].state = TaskState::Sleeping;
    TASKS[current].wake_tick = TICKS.wrapping_add(ticks.max(1));
    TASKS[current].wait_kind = WaitKind::None;
    TASKS[current].saved_rsp = frame as u64;
    switch_from_frame(frame);
}

pub unsafe fn wait_current(frame: *mut TaskFrame, pid: i64, status_pointer: u64) -> ! {
    let current = CURRENT.unwrap_or(0);
    TASKS[current].state = TaskState::Sleeping;
    TASKS[current].wait_kind = WaitKind::Process;
    TASKS[current].wait_pid = pid;
    TASKS[current].wait_status_pointer = status_pointer;
    TASKS[current].saved_rsp = frame as u64;
    switch_from_frame(frame);
}

pub unsafe fn futex_wait_current(frame: *mut TaskFrame, address: u64, timeout_ticks: u64) -> ! {
    let current = CURRENT.unwrap_or(0);
    TASKS[current].state = TaskState::Sleeping;
    TASKS[current].wait_kind = WaitKind::Futex;
    TASKS[current].futex_address = address;
    TASKS[current].wake_tick = if timeout_ticks == 0 {
        u64::MAX
    } else {
        TICKS.wrapping_add(timeout_ticks)
    };
    TASKS[current].saved_rsp = frame as u64;
    switch_from_frame(frame);
}

pub fn futex_wake(address: u64, max_wake: u64) -> u64 {
    let mut woken = 0u64;
    let current_root = current_task().page_tables.root();
    unsafe {
        let tasks = &mut *&raw mut TASKS;
        for task in tasks.iter_mut() {
            if woken >= max_wake {
                break;
            }
            if task.state == TaskState::Sleeping
                && task.wait_kind == WaitKind::Futex
                && task.page_tables.root() == current_root
                && task.futex_address == address
            {
                set_frame_return(task, 0);
                task.state = TaskState::Runnable;
                task.wait_kind = WaitKind::None;
                task.futex_address = 0;
                task.wake_tick = 0;
                woken += 1;
            }
        }
    }
    woken
}

pub fn fork_current(frame: *mut TaskFrame) -> Result<u64, &'static str> {
    let current = unsafe { CURRENT.ok_or("scheduler is not initialized")? };
    unsafe { x86_64::save_fpu(TASKS[current].fpu_state.as_mut_ptr()) };
    let child_tables = unsafe { TASKS[current].page_tables.clone_from()? };
    let child_stack = match memory::allocate_contiguous(KERNEL_STACK_PAGES) {
        Some(stack) => stack,
        None => {
            unsafe { child_tables.destroy() };
            return Err("out of memory for child kernel stack");
        }
    };
    let child_top = child_stack + KERNEL_STACK_SIZE as u64;
    let child_frame_address =
        memory::physical_to_virtual(child_top) as u64 - core::mem::size_of::<TaskFrame>() as u64;
    let mut child_frame = unsafe { *frame };
    child_frame.rax = 0;
    unsafe {
        (child_frame_address as *mut TaskFrame).write_volatile(child_frame);
    }

    let Some(slot) =
        (0..MAX_TASKS).find(|index| unsafe { TASKS[*index].state == TaskState::Unused })
    else {
        unsafe { child_tables.destroy() };
        free_kernel_stack(child_stack);
        return Err("process table is full");
    };
    let pid = unsafe {
        let pid = NEXT_PID;
        NEXT_PID = NEXT_PID.wrapping_add(1);
        pid
    };
    unsafe {
        TASKS[slot] = Task {
            pid,
            ppid: TASKS[current].pid,
            state: TaskState::Runnable,
            page_tables: child_tables,
            kernel_stack_top: child_top,
            saved_rsp: child_frame_address,
            process: TASKS[current].process,
            fpu_state: TASKS[current].fpu_state,
            exit_status: 0,
            wake_tick: 0,
            wait_kind: WaitKind::None,
            wait_pid: 0,
            wait_status_pointer: 0,
            futex_address: 0,
            wait_reported: false,
        };
    }
    Ok(pid)
}

pub fn try_reap(pid: i64) -> Option<(u64, u64)> {
    let current = unsafe { CURRENT.unwrap_or(0) };
    let parent_pid = unsafe { TASKS[current].pid };
    unsafe {
        let tasks = &mut *&raw mut TASKS;
        for task in tasks.iter_mut() {
            if task.state == TaskState::Zombie
                && !task.wait_reported
                && task.ppid == parent_pid
                && (pid == -1 || task.pid == pid as u64)
            {
                let reaped_pid = task.pid;
                let exit_status = task.exit_status;
                let tables = task.page_tables;
                let stack = task.kernel_stack_top - KERNEL_STACK_SIZE as u64;
                *task = Task::empty();
                tables.destroy();
                free_kernel_stack(stack);
                return Some((reaped_pid, exit_status));
            }
        }
    }
    None
}

pub unsafe fn install_exec(page_tables: PageTables, program_break: u64) {
    let current = CURRENT.unwrap_or(0);
    let old = core::mem::replace(&mut TASKS[current].page_tables, page_tables);
    TASKS[current].process.reset_address_space(program_break);
    x86_64::reset_fpu(TASKS[current].fpu_state.as_mut_ptr());
    memory::set_page_tables(page_tables);
    page_tables.activate();
    x86_64::set_user_bases(0, 0);
    old.destroy();
}

pub unsafe fn exit_current(status: u64, frame: *mut TaskFrame) -> ! {
    let current = CURRENT.unwrap_or(0);
    let pid = TASKS[current].pid;
    if pid == 1 {
        console::write(b"LibraryOS: process exited with status ");
        console::write_number(status);
        console::write(b"\n");
    }
    TASKS[current].state = TaskState::Zombie;
    TASKS[current].exit_status = status;
    TASKS[current].wait_kind = WaitKind::None;
    notify_parent(current);
    let tasks = &mut *&raw mut TASKS;
    for task in tasks.iter_mut() {
        if task.ppid == pid && task.state != TaskState::Unused {
            task.ppid = 1;
        }
    }
    switch_from_frame(frame);
}

unsafe fn switch_from_frame(frame: *mut TaskFrame) -> ! {
    let current = CURRENT.unwrap_or(0);
    TASKS[current].saved_rsp = frame as u64;
    x86_64::save_fpu(TASKS[current].fpu_state.as_mut_ptr());
    let next = scheduling_target(current);
    match next {
        Some(next) => activate_and_restore(next),
        None if has_sleeping_tasks() => idle_until_task(),
        None => {
            core::arch::asm!("sti", options(nomem, nostack));
            crate::shell::run()
        }
    }
}

fn has_sleeping_tasks() -> bool {
    unsafe {
        let tasks = &*&raw const TASKS;
        tasks.iter().any(|task| task.state == TaskState::Sleeping)
    }
}

unsafe fn idle_until_task() -> ! {
    loop {
        core::arch::asm!("sti", "hlt", options(nomem, nostack));
    }
}

unsafe fn activate_and_restore(index: usize) -> ! {
    let task = &mut *&raw mut TASKS[index];
    memory::set_page_tables(task.page_tables);
    task.page_tables.activate();
    x86_64::set_kernel_stack(memory::physical_to_virtual(task.kernel_stack_top) as u64);
    let (fs_base, gs_base) = task.process.user_bases();
    x86_64::set_user_bases(fs_base, gs_base);
    CURRENT = Some(index);
    x86_64::restore_fpu(task.fpu_state.as_ptr());
    x86_64::restore_task_frame(task.saved_rsp);
}

fn next_runnable(after: usize) -> Option<usize> {
    for offset in 1..=MAX_TASKS {
        let index = (after + offset) % MAX_TASKS;
        if unsafe { TASKS[index].state == TaskState::Runnable } {
            return Some(index);
        }
    }
    None
}

fn scheduling_target(after: usize) -> Option<usize> {
    next_runnable(after).or_else(|| {
        if unsafe { TASKS[after].state == TaskState::Runnable } {
            Some(after)
        } else {
            None
        }
    })
}

unsafe fn set_frame_return(task: &mut Task, value: u64) {
    if task.saved_rsp != 0 {
        (*(task.saved_rsp as *mut TaskFrame)).rax = value;
    }
}

unsafe fn notify_parent(child_index: usize) {
    let Some(parent_index) = (0..MAX_TASKS).find(|index| {
        let parent = &*&raw const TASKS[*index];
        let child = &*&raw const TASKS[child_index];
        parent.pid == child.ppid && parent.state != TaskState::Unused
    }) else {
        return;
    };
    let parent = &mut *&raw mut TASKS[parent_index];
    if parent.state != TaskState::Sleeping
        || parent.wait_kind != WaitKind::Process
        || (parent.wait_pid != -1 && parent.wait_pid != TASKS[child_index].pid as i64)
    {
        return;
    }
    let child_pid = TASKS[child_index].pid;
    let status = ((TASKS[child_index].exit_status & 0xff) << 8) as u32;
    write_status(parent, parent.wait_status_pointer, status);
    set_frame_return(parent, child_pid);
    parent.state = TaskState::Runnable;
    parent.wait_kind = WaitKind::None;
    parent.wait_pid = 0;
    parent.wait_status_pointer = 0;
    TASKS[child_index].wait_reported = true;
}

unsafe fn write_status(task: &Task, pointer: u64, status: u32) {
    if pointer == 0 {
        return;
    }
    let bytes = status.to_le_bytes();
    let mut written = 0usize;
    while written < bytes.len() {
        let address = pointer + written as u64;
        let Some((physical, _)) = task.page_tables.translate(address) else {
            return;
        };
        let offset = (address & 0xfff) as usize;
        let count = (bytes.len() - written).min(PAGE_SIZE - offset);
        memory::write_physical_bytes(physical, &bytes[written..written + count]);
        written += count;
    }
}

fn free_kernel_stack(stack: u64) {
    if stack == 0 {
        return;
    }
    for index in 0..KERNEL_STACK_PAGES {
        memory::free_frame(stack + (index * PAGE_SIZE) as u64);
    }
}
