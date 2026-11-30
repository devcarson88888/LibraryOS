#![no_std]
#![no_main]
#![feature(alloc_error_handler)]
// Raw-address access avoids aliasing mutable static references.
#![allow(clippy::deref_addrof)]

use core::panic::PanicInfo;

mod arch;
mod console;
mod elf;
mod font;
mod installer;
mod keyboard;
mod memory;
mod rtc;
mod sha256;
mod shell;
mod syscall;
mod uefi;
mod upgrade;
mod version;
mod vfs;
mod wifi;

use arch::x86_64;
use console::FramebufferConsole;
use memory::PageTables;
use uefi::{EfiStatus, SystemTable, EFI_ERROR, EFI_SUCCESS};

const INIT_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/init"));

#[global_allocator]
static ALLOCATOR: memory::BumpAllocator = memory::BumpAllocator::new();

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    console::panic_write(b"LibraryOS panic: ");
    if let Some(location) = info.location() {
        console::panic_write(location.file().as_bytes());
        console::panic_write(b":");
        console::write_number(location.line() as u64);
    }
    console::panic_write(b"\n");
    x86_64::halt_forever()
}

/// # Safety
///
/// The firmware must provide valid image and system-table pointers.
#[no_mangle]
pub unsafe extern "win64" fn efi_main(
    image_handle: *mut core::ffi::c_void,
    system_table: *mut SystemTable,
) -> EfiStatus {
    let system_table = &mut *system_table;
    let boot_services = &mut *system_table.boot_services;
    let uefi_console = console::UefiConsole::new(system_table.con_out);
    console::serial_init();
    console::install_uefi_output(system_table.con_out);

    uefi_console.print(b"LibraryOS: from-scratch x86_64 UEFI kernel\n");
    uefi_console.print(b"LibraryOS: not Linux; Linux x86_64 ABI compatibility layer\n");

    let framebuffer = console::locate_framebuffer(boot_services);
    let init = match unsafe { vfs::preload(image_handle, boot_services, &uefi_console) } {
        Ok(init) => init,
        Err(()) => {
            uefi_console.print(b"LibraryOS: using embedded init ELF and minimal VFS\n");
            INIT_BYTES
        }
    };
    vfs::add_embedded(b"/init", init);
    vfs::add_embedded(b"/etc/os-release", version::OS_RELEASE);

    if let Some(info) = framebuffer {
        if let Some(mut fb_console) = FramebufferConsole::new(info) {
            fb_console.clear();
            fb_console.write(version::TITLE);
            fb_console.write(b"\n");
            fb_console.write(b"From-scratch UEFI kernel | Linux x86_64 syscall ABI\n\n");
            console::install(fb_console);
        }
    }
    installer::init(image_handle, boot_services);
    unsafe { wifi::init(boot_services) };
    console::write(b"LibraryOS: live UEFI mode\r\n");
    console::write(b"Type 'install' to install to a disk, or 'run-init' for kernel mode.\r\n");
    loop {
        if shell::run_live(system_table.con_in) == shell::ShellExit::Halt {
            x86_64::halt_forever();
        }
        if wifi::deinit() {
            break;
        }
        console::write(b"LibraryOS: WiFi firmware is still busy; returning to the live shell\r\n");
    }
    installer::deinit();
    console::clear_uefi_output();

    let (memory_map, memory_map_size, memory_map_key, descriptor_size) =
        get_memory_map(boot_services);
    let status = (boot_services.exit_boot_services())(image_handle, memory_map_key);
    if status != EFI_SUCCESS {
        console::serial_write(b"LibraryOS: ExitBootServices failed\n");
        return EFI_ERROR | status & 0xffff_ffff;
    }

    x86_64::cli();
    memory::init_physical(memory_map, memory_map_size, descriptor_size);
    let page_tables = PageTables::new();
    page_tables.activate();
    memory::set_page_tables(page_tables);

    let heap_frames =
        memory::allocate_contiguous(memory::HEAP_PAGES).expect("kernel heap allocation failed");
    memory::init_heap(heap_frames as *mut u8, memory::HEAP_SIZE);
    let stack_frames = memory::allocate_contiguous(memory::KERNEL_STACK_PAGES)
        .expect("kernel stack allocation failed");
    let kernel_stack_top = (stack_frames as usize + memory::KERNEL_STACK_SIZE) as u64;

    console::write(b"LibraryOS: boot services exited; kernel is now in control\n");
    console::write(b"LibraryOS: physical memory: ");
    console::write_number(memory::free_bytes() as u64);
    console::write(b" bytes available\n");
    console::write(b"LibraryOS: loading Linux ELF...\n");

    x86_64::init(kernel_stack_top);
    let loaded = match elf::load(init) {
        Ok(loaded) => loaded,
        Err(error) => {
            console::write(b"LibraryOS: ELF load failed: ");
            console::write(error.as_bytes());
            console::write(b"\n");
            x86_64::halt_forever();
        }
    };

    syscall::init(init, loaded.program_break);
    x86_64::enter_user(loaded.entry, loaded.stack_pointer);
}

static mut MEMORY_MAP_BUFFER: [u8; 32 * 1024] = [0; 32 * 1024];

unsafe fn get_memory_map(boot_services: &mut uefi::BootServices) -> (*const u8, usize, u64, usize) {
    let address = core::ptr::addr_of_mut!(MEMORY_MAP_BUFFER).cast::<uefi::MemoryDescriptor>();
    let mut size = 32 * 1024;
    let mut key = 0u64;
    let mut descriptor_size = 0usize;
    let mut descriptor_version = 0u32;
    let status = (boot_services.get_memory_map())(
        &mut size,
        address,
        &mut key,
        &mut descriptor_size,
        &mut descriptor_version,
    );
    if status != EFI_SUCCESS {
        console::serial_write(b"LibraryOS: GetMemoryMap failed, status=");
        console::write_number(status as u64);
        console::serial_write(b" required=");
        console::write_number(size as u64);
        console::serial_write(b" version=");
        console::write_number(descriptor_version as u64);
        console::serial_write(b"\n");
        x86_64::halt_forever();
    }
    (address.cast::<u8>(), size, key, descriptor_size)
}
