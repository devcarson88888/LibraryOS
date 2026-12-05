#![no_std]
#![no_main]
#![feature(alloc_error_handler)]
// Raw-address access avoids aliasing mutable static references.
#![allow(clippy::deref_addrof)]

use core::panic::PanicInfo;

mod arch;
mod console;
mod crypto;
mod elf;
mod font;
mod installer;
mod keyboard;
mod memory;
mod net;
mod rtc;
mod scheduler;
mod sha256;
mod shell;
mod ssh;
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
    unsafe { uefi::remember_boot_services(system_table.boot_services) };
    unsafe { uefi::remember_runtime_services(system_table.runtime_services.cast()) };
    let uefi_console = console::UefiConsole::new(system_table.con_out);
    console::serial_init();
    console::install_uefi_output(system_table.con_out);

    if let Err(error) = unsafe { reserve_kernel_image(image_handle, boot_services) } {
        uefi_console.print(b"LibraryOS: cannot reserve kernel image: ");
        uefi_console.print(error.as_bytes());
        uefi_console.print(b"\n");
        return EFI_ERROR;
    }

    uefi_console.print(b"LibraryOS: from-scratch x86_64 UEFI kernel\n");
    uefi_console.print(b"LibraryOS: not Linux; Linux x86_64 ABI compatibility layer\n");

    if unsafe { uefi::take_safe_mode_flag() } {
        uefi_console.print(b"LibraryOS: safe boot flag found and cleared\n");
        uefi_console
            .print(b"LibraryOS: low-memory ASCII shell only; no framebuffer, VFS or drivers\n");
        uefi_console.print(b"\nLibraryOS Safe Mode, Welcome!\n");
        uefi_console
            .print(b"Type 'help' for built-in commands; reboot to return to normal boot.\n\n");
        let _ = shell::run_safe(system_table.con_in);
        console::clear_uefi_output();
        x86_64::halt_forever();
    }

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
            if memory::reserve_identity_range(info.base, info.size as u64).is_err() {
                x86_64::halt_forever();
            }
            fb_console.clear();
            fb_console.write(version::TITLE);
            fb_console.write(b"\n");
            fb_console.write(b"From-scratch UEFI kernel | Linux x86_64 syscall ABI\n\n");
            console::install(fb_console);
        }
    }
    installer::init(image_handle, boot_services);
    unsafe { wifi::init(boot_services) };
    boot_log(framebuffer.is_some());
    unsafe { net::connect_all(boot_services) };
    unsafe { net::probe_report(boot_services) };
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
    net::deinit();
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
    let mut page_tables = PageTables::new_bootstrap();
    page_tables.activate();
    memory::set_page_tables(page_tables);

    let heap_frames =
        memory::allocate_contiguous(memory::HEAP_PAGES).expect("kernel heap allocation failed");
    memory::init_heap(memory::physical_to_virtual(heap_frames), memory::HEAP_SIZE);
    let stack_frames = memory::allocate_contiguous(memory::KERNEL_STACK_PAGES)
        .expect("kernel stack allocation failed");
    let kernel_stack_top = stack_frames + memory::KERNEL_STACK_SIZE as u64;

    console::write(b"LibraryOS: boot services exited; kernel is now in control\n");
    console::write(b"LibraryOS: physical memory: ");
    console::write_number(memory::free_bytes() as u64);
    console::write(b" bytes available\n");
    console::write(b"LibraryOS: loading Linux ELF...\n");

    x86_64::init(memory::physical_to_virtual(kernel_stack_top) as u64);
    let loaded = match elf::load(&mut page_tables, init, &[b"/init".as_slice()], &[]) {
        Ok(loaded) => loaded,
        Err(error) => {
            console::write(b"LibraryOS: ELF load failed: ");
            console::write(error.as_bytes());
            console::write(b"\n");
            x86_64::halt_forever();
        }
    };

    syscall::set_init_image(init);
    scheduler::init(
        page_tables,
        kernel_stack_top,
        syscall::Process::new(loaded.program_break),
    );
    x86_64::enter_user(loaded.entry, loaded.stack_pointer);
}

fn boot_log(framebuffer: bool) {
    let stages: [&[u8]; 7] = [
        b"UEFI boot services",
        b"kernel image reserved",
        if framebuffer {
            b"framebuffer console"
        } else {
            b"serial console"
        },
        b"COM1 serial output",
        b"read-only VFS",
        b"disk installer",
        b"WiFi firmware interface",
    ];
    for stage in stages {
        console::write(b"[  OK  ] ");
        console::write(stage);
        console::write(b"\r\n");
        uefi::stall(40_000);
    }
    console::write(b"\r\nLibraryOS live UEFI mode\r\n");
    console::write(b"Type 'install' to install to a disk, or 'run-init' for kernel mode.\r\n");
    console::write(b"Starting live shell...\r\n");
    uefi::stall(150_000);
}

unsafe fn reserve_kernel_image(
    image_handle: *mut core::ffi::c_void,
    boot_services: &mut uefi::BootServices,
) -> Result<(), &'static str> {
    let mut loaded_image: *mut core::ffi::c_void = core::ptr::null_mut();
    if (boot_services.handle_protocol())(image_handle, &uefi::LOADED_IMAGE_GUID, &mut loaded_image)
        != EFI_SUCCESS
        || loaded_image.is_null()
    {
        return Err("LoadedImage protocol is unavailable");
    }
    let image = &*(loaded_image as *const uefi::LoadedImage);
    memory::reserve_identity_range(image.image_base as u64, image.image_size)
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
