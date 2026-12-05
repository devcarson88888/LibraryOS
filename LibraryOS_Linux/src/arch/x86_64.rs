use crate::console;
use core::arch::asm;
use core::arch::x86_64::__cpuid_count;

pub const KERNEL_CODE_SELECTOR: u16 = 0x08;
pub const USER_CODE_SELECTOR: u16 = 0x20;
const TSS_SELECTOR: u16 = 0x28;

const IA32_EFER: u32 = 0xc000_0080;
const EFER_SCE: u64 = 1;
const EFER_NXE: u64 = 1 << 11;

const IA32_FS_BASE: u32 = 0xc000_0100;
const IA32_GS_BASE: u32 = 0xc000_0101;
const IA32_KERNEL_GS_BASE: u32 = 0xc000_0102;
const IA32_STAR: u32 = 0xc000_0081;
const IA32_LSTAR: u32 = 0xc000_0082;
const IA32_FMASK: u32 = 0xc000_0084;

const PIC1_COMMAND: u16 = 0x20;
const PIC1_DATA: u16 = 0x21;
const PIC2_COMMAND: u16 = 0xa0;
const PIC2_DATA: u16 = 0xa1;
const PIT_COMMAND: u16 = 0x43;
const PIT_CHANNEL0: u16 = 0x40;
const PIT_FREQUENCY: u64 = 100;
const PIT_DIVISOR: u16 = (1_193_182 / PIT_FREQUENCY) as u16;

static DEFAULT_MXCSR: u32 = 0x1f80;

pub unsafe fn save_fpu(state: *mut u8) {
    asm!("fxsave64 [{}]", in(reg) state, options(nostack));
}

pub unsafe fn restore_fpu(state: *const u8) {
    asm!("fxrstor64 [{}]", in(reg) state, options(nostack));
}

pub unsafe fn reset_fpu(state: *mut u8) {
    asm!(
        "fninit",
        "ldmxcsr [{}]",
        "fxsave64 [{}]",
        in(reg) &DEFAULT_MXCSR,
        in(reg) state,
        options(nostack),
    );
}

core::arch::global_asm!(
    r#"
.section .text
.global syscall_entry
syscall_entry:
    swapgs
    mov qword ptr gs:[0], rsp
    mov rsp, qword ptr gs:[8]

    push 0x1b
    push qword ptr gs:[0]
    push r11
    push 0x23
    push rcx

    push r15
    push r14
    push r13
    push r12
    push rbp
    push rbx
    push r11
    push r10
    push r9
    push r8
    push rax
    push rcx
    push rdx
    push rsi
    push rdi

    mov rbx, rsp
    sub rsp, 32
    mov rcx, rbx
    call rust_syscall_dispatch
    add rsp, 32
    mov qword ptr [rbx + 32], rax
    mov rsp, rbx

    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rax
    pop r8
    pop r9
    pop r10
    pop r11
    pop rbx
    pop rbp
    pop r12
    pop r13
    pop r14
    pop r15
    swapgs
    iretq

.macro ISR_NOERR number
.global isr\number
isr\number:
    push 0
    push \number
    jmp isr_common
.endm

.macro ISR_ERR number
.global isr\number
isr\number:
    push \number
    jmp isr_common
.endm

ISR_NOERR 0
ISR_NOERR 1
ISR_NOERR 2
ISR_NOERR 3
ISR_NOERR 4
ISR_NOERR 5
ISR_NOERR 6
ISR_NOERR 7
ISR_ERR 8
ISR_NOERR 9
ISR_ERR 10
ISR_ERR 11
ISR_ERR 12
ISR_ERR 13
ISR_ERR 14
ISR_NOERR 15
ISR_NOERR 16
ISR_ERR 17
ISR_NOERR 18
ISR_NOERR 19
ISR_NOERR 20
ISR_ERR 21
ISR_NOERR 22
ISR_NOERR 23
ISR_NOERR 24
ISR_NOERR 25
ISR_NOERR 26
ISR_NOERR 27
ISR_NOERR 28
ISR_NOERR 29
ISR_ERR 30
ISR_NOERR 31

.macro IRQ number, vector
.global irq\number
irq\number:
    cli
    cmp qword ptr [rsp + 8], 0x23
    jne 1f
    swapgs
1:
    push r15
    push r14
    push r13
    push r12
    push rbp
    push rbx
    push r11
    push r10
    push r9
    push r8
    push rax
    push rcx
    push rdx
    push rsi
    push rdi
    mov rbx, rsp
    sub rsp, 32
    mov rcx, rbx
    mov edx, \vector
    call rust_irq_dispatch
    add rsp, 32
    mov rsp, rbx
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rax
    pop r8
    pop r9
    pop r10
    pop r11
    pop rbx
    pop rbp
    pop r12
    pop r13
    pop r14
    pop r15
    cmp qword ptr [rsp + 8], 0x23
    jne 2f
    swapgs
2:
    iretq
.endm

IRQ 0, 32
IRQ 1, 33
IRQ 2, 34
IRQ 3, 35
IRQ 4, 36
IRQ 5, 37
IRQ 6, 38
IRQ 7, 39
IRQ 8, 40
IRQ 9, 41
IRQ 10, 42
IRQ 11, 43
IRQ 12, 44
IRQ 13, 45
IRQ 14, 46
IRQ 15, 47

.global isr_default
isr_default:
    push 0
    push 255
    jmp isr_common

isr_common:
    cli
    sub rsp, 40
    lea rcx, [rsp + 40]
    sub rsp, 32
    call exception_handler
1:
    hlt
    jmp 1b

.global restore_task
restore_task:
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rax
    pop r8
    pop r9
    pop r10
    pop r11
    pop rbx
    pop rbp
    pop r12
    pop r13
    pop r14
    pop r15
    swapgs
    iretq

.global reload_segments
reload_segments:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov fs, ax
    mov gs, ax
    push 0x08
    lea rax, [rip + .reload_done]
    push rax
    retfq
.reload_done:
    ret
"#
);

extern "C" {
    static syscall_entry: u8;
    fn reload_segments();
    fn restore_task();
    static isr0: u8;
    static isr1: u8;
    static isr2: u8;
    static isr3: u8;
    static isr4: u8;
    static isr5: u8;
    static isr6: u8;
    static isr7: u8;
    static isr8: u8;
    static isr9: u8;
    static isr10: u8;
    static isr11: u8;
    static isr12: u8;
    static isr13: u8;
    static isr14: u8;
    static isr15: u8;
    static isr16: u8;
    static isr17: u8;
    static isr18: u8;
    static isr19: u8;
    static isr20: u8;
    static isr21: u8;
    static isr22: u8;
    static isr23: u8;
    static isr24: u8;
    static isr25: u8;
    static isr26: u8;
    static isr27: u8;
    static isr28: u8;
    static isr29: u8;
    static isr30: u8;
    static isr31: u8;
    static irq0: u8;
    static irq1: u8;
    static irq2: u8;
    static irq3: u8;
    static irq4: u8;
    static irq5: u8;
    static irq6: u8;
    static irq7: u8;
    static irq8: u8;
    static irq9: u8;
    static irq10: u8;
    static irq11: u8;
    static irq12: u8;
    static irq13: u8;
    static irq14: u8;
    static irq15: u8;
    static isr_default: u8;
}

#[repr(C, align(16))]
pub struct PerCpu {
    pub user_rsp: u64,
    pub kernel_rsp: u64,
}

static mut PER_CPU: PerCpu = PerCpu {
    user_rsp: 0,
    kernel_rsp: 0,
};

#[repr(C)]
struct TaskStateSegment {
    words: [u32; 26],
}

impl TaskStateSegment {
    const fn new() -> Self {
        Self { words: [0; 26] }
    }

    fn set_rsp0(&mut self, value: u64) {
        self.words[1] = value as u32;
        self.words[2] = (value >> 32) as u32;
    }
}

const _: () = assert!(core::mem::size_of::<TaskStateSegment>() == 104);

#[repr(C, align(16))]
struct GlobalDescriptorTable {
    entries: [u64; 7],
}

#[repr(C, packed)]
struct DescriptorTablePointer {
    limit: u16,
    base: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InterruptDescriptor {
    offset_low: u16,
    selector: u16,
    ist_and_reserved: u8,
    type_and_attributes: u8,
    offset_middle: u16,
    offset_high: u32,
    reserved: u32,
}

#[repr(C, align(16))]
struct InterruptDescriptorTable {
    entries: [InterruptDescriptor; 256],
}

static mut GDT: GlobalDescriptorTable = GlobalDescriptorTable {
    entries: [
        0,
        0x00af_9a00_0000_ffff,
        0x00cf_9200_0000_ffff,
        0x00cf_f300_0000_ffff,
        0x00af_fb00_0000_ffff,
        0,
        0,
    ],
};

static mut TSS: TaskStateSegment = TaskStateSegment::new();

static mut IDT: InterruptDescriptorTable = InterruptDescriptorTable {
    entries: [InterruptDescriptor {
        offset_low: 0,
        selector: 0,
        ist_and_reserved: 0,
        type_and_attributes: 0,
        offset_middle: 0,
        offset_high: 0,
        reserved: 0,
    }; 256],
};

#[repr(C)]
pub struct ExceptionFrame {
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TaskFrame {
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
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

const _: () = assert!(core::mem::size_of::<TaskFrame>() == 160);

pub unsafe fn init(kernel_stack_top: u64) {
    set_kernel_stack(kernel_stack_top);

    let (tss_low, tss_high) = encode_tss(unsafe { &*&raw const TSS });
    GDT.entries[5] = tss_low;
    GDT.entries[6] = tss_high;
    let gdt_pointer = DescriptorTablePointer {
        limit: (core::mem::size_of::<GlobalDescriptorTable>() - 1) as u16,
        base: core::ptr::addr_of!(GDT) as u64,
    };
    asm!("lgdt [{}]", in(reg) &gdt_pointer, options(nostack));
    reload_segments();
    asm!("ltr {:x}", in(reg) TSS_SELECTOR, options(nostack));

    let handlers = [
        &isr0, &isr1, &isr2, &isr3, &isr4, &isr5, &isr6, &isr7, &isr8, &isr9, &isr10, &isr11,
        &isr12, &isr13, &isr14, &isr15, &isr16, &isr17, &isr18, &isr19, &isr20, &isr21, &isr22,
        &isr23, &isr24, &isr25, &isr26, &isr27, &isr28, &isr29, &isr30, &isr31,
    ];
    for (index, handler) in handlers.iter().enumerate() {
        set_idt_entry(index, handler);
    }
    let irq_handlers = [
        &irq0, &irq1, &irq2, &irq3, &irq4, &irq5, &irq6, &irq7, &irq8, &irq9, &irq10, &irq11,
        &irq12, &irq13, &irq14, &irq15,
    ];
    for (index, handler) in irq_handlers.iter().enumerate() {
        set_idt_entry(32 + index, handler);
    }
    for index in 48..256 {
        set_idt_entry(index, &isr_default);
    }
    let idt_pointer = DescriptorTablePointer {
        limit: (core::mem::size_of::<InterruptDescriptorTable>() - 1) as u16,
        base: core::ptr::addr_of!(IDT) as u64,
    };
    asm!("lidt [{}]", in(reg) &idt_pointer, options(nostack));

    init_pic();
    init_pit();

    let features = __cpuid_count(7, 0);
    if features.ebx & (1 << 7) != 0 {
        write_cr4(read_cr4() | (1 << 20));
    }

    write_msr(IA32_EFER, read_msr(IA32_EFER) | EFER_SCE | EFER_NXE);

    let user_star_cs = (USER_CODE_SELECTOR | 3) - 0x10;
    let star = (user_star_cs as u64) << 48 | (KERNEL_CODE_SELECTOR as u64) << 32;
    write_msr(IA32_STAR, star);
    write_msr(IA32_LSTAR, &syscall_entry as *const u8 as u64);
    write_msr(IA32_FMASK, 0x0004_0700);
    write_msr(IA32_FS_BASE, 0);
    write_msr(IA32_GS_BASE, core::ptr::addr_of!(PER_CPU) as u64);
    write_msr(IA32_KERNEL_GS_BASE, 0);
}

fn set_idt_entry(index: usize, handler: &u8) {
    let address = handler as *const u8 as u64;
    unsafe {
        IDT.entries[index] = InterruptDescriptor {
            offset_low: address as u16,
            selector: KERNEL_CODE_SELECTOR,
            ist_and_reserved: 0,
            type_and_attributes: 0x8e,
            offset_middle: (address >> 16) as u16,
            offset_high: (address >> 32) as u32,
            reserved: 0,
        };
    }
}

unsafe fn init_pic() {
    outb(PIC1_COMMAND, 0x11);
    outb(PIC2_COMMAND, 0x11);
    outb(PIC1_DATA, 0x20);
    outb(PIC2_DATA, 0x28);
    outb(PIC1_DATA, 0x04);
    outb(PIC2_DATA, 0x02);
    outb(PIC1_DATA, 0x01);
    outb(PIC2_DATA, 0x01);
    outb(PIC1_DATA, 0xff);
    outb(PIC2_DATA, 0xff);
    outb(PIC1_DATA, 0xfe);
}

unsafe fn init_pit() {
    outb(PIT_COMMAND, 0x36);
    outb(PIT_CHANNEL0, (PIT_DIVISOR & 0xff) as u8);
    outb(PIT_CHANNEL0, (PIT_DIVISOR >> 8) as u8);
}

pub unsafe fn send_eoi(vector: u64) {
    if vector >= 40 {
        outb(PIC2_COMMAND, 0x20);
    }
    if vector >= 32 {
        outb(PIC1_COMMAND, 0x20);
    }
}

pub unsafe fn set_kernel_stack(kernel_stack_top: u64) {
    PER_CPU.kernel_rsp = kernel_stack_top;
    let tss = &mut *&raw mut TSS;
    tss.set_rsp0(kernel_stack_top);
}

pub unsafe fn set_user_bases(fs_base: u64, gs_base: u64) {
    write_msr(IA32_FS_BASE, fs_base);
    write_msr(IA32_KERNEL_GS_BASE, gs_base);
}

pub unsafe fn enter_user(entry: u64, stack_pointer: u64) -> ! {
    PER_CPU.user_rsp = stack_pointer;
    asm!(
        "cli",
        "mov rcx, rdi",
        "mov r11, 0x202",
        "mov rsp, rsi",
        "swapgs",
        "sysretq",
        in("rdi") entry,
        in("rsi") stack_pointer,
        options(noreturn)
    );
}

pub unsafe fn restore_task_frame(frame_address: u64) -> ! {
    asm!(
        "mov rsp, {frame}",
        "jmp {restore}",
        frame = in(reg) frame_address,
        restore = sym restore_task,
        options(noreturn)
    );
}

fn encode_tss(tss: &TaskStateSegment) -> (u64, u64) {
    let base = tss as *const _ as u64;
    let limit = (core::mem::size_of::<TaskStateSegment>() - 1) as u64;
    let low = (limit & 0xffff)
        | ((base & 0x00ff_ffff) << 16)
        | (0x89u64 << 40)
        | (((limit >> 16) & 0x0f) << 48)
        | ((base >> 24) << 56);
    let high = (base >> 32) & 0xffff_ffff;
    (low, high)
}

pub unsafe fn write_fs_base(value: u64) {
    write_msr(IA32_FS_BASE, value);
}

pub unsafe fn write_gs_base(value: u64) {
    write_msr(IA32_KERNEL_GS_BASE, value);
}

unsafe fn read_msr(msr: u32) -> u64 {
    let (low, high): (u32, u32);
    asm!(
        "rdmsr",
        in("ecx") msr,
        out("eax") low,
        out("edx") high,
        options(nostack)
    );
    ((high as u64) << 32) | low as u64
}

unsafe fn write_msr(msr: u32, value: u64) {
    asm!(
        "wrmsr",
        in("ecx") msr,
        in("eax") value as u32,
        in("edx") (value >> 32) as u32,
        options(nostack)
    );
}

unsafe fn read_cr4() -> u64 {
    let value: u64;
    asm!("mov {}, cr4", out(reg) value, options(nostack));
    value
}

unsafe fn write_cr4(value: u64) {
    asm!("mov cr4, {}", in(reg) value, options(nostack));
}

pub unsafe fn read_cr2() -> u64 {
    let value: u64;
    asm!("mov {}, cr2", out(reg) value, options(nostack));
    value
}

#[no_mangle]
extern "C" fn exception_handler(frame: *const ExceptionFrame) {
    let frame = unsafe { &*frame };
    console::write(b"\nLibraryOS: CPU exception ");
    console::write_number(frame.vector);
    console::write(b" error=");
    console::write_number(frame.error);
    console::write(b" rip=");
    console::write_number(frame.rip);
    console::write(b" cr2=");
    console::write_number(unsafe { read_cr2() });
    console::write(b" rsp=");
    console::write_number(frame.rsp);
    console::write(b"\n");
    halt_forever();
}

#[no_mangle]
extern "C" fn rust_irq_dispatch(frame: *mut TaskFrame, vector: u64) {
    unsafe { crate::scheduler::on_irq(frame, vector) };
}

pub unsafe fn cli() {
    asm!("cli", options(nostack));
}

pub fn halt_forever() -> ! {
    loop {
        unsafe {
            asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}

pub unsafe fn outb(port: u16, value: u8) {
    asm!("out dx, al", in("dx") port, in("al") value, options(nostack));
}

pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    asm!("in al, dx", out("al") value, in("dx") port, options(nostack));
    value
}

pub unsafe fn pause() {
    asm!("pause", options(nomem, nostack));
}

/// Processor timestamp counter; used as a timing entropy source.
pub fn cycle_counter() -> u64 {
    let low: u32;
    let high: u32;
    unsafe {
        asm!("rdtsc", out("eax") low, out("edx") high, options(nomem, nostack));
    }
    ((high as u64) << 32) | low as u64
}
