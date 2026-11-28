#![no_std]
#![no_main]
#![feature(alloc_error_handler)]
// Raw-address access avoids aliasing mutable static references.
#![allow(clippy::deref_addrof)]

use core::panic::PanicInfo;

mod arch;
mod console;
mod elf;
mod memory;
mod syscall;
mod uefi;

use arch::x86_64;
use console::FramebufferConsole;
use memory::PageTables;
use uefi::{
    AllocateType, EfiStatus, MemoryType, SystemTable, EFI_BUFFER_TOO_SMALL, EFI_ERROR, EFI_SUCCESS,
};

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

    uefi_console.print(b"LibraryOS: from-scratch x86_64 UEFI kernel\n");
    uefi_console.print(b"LibraryOS: not Linux; Linux x86_64 ABI compatibility layer\n");

    let framebuffer = console::locate_framebuffer(boot_services);
    let init = load_init_or_embedded(image_handle, boot_services, &uefi_console);
    let (memory_map, memory_map_size, memory_map_key, descriptor_size) =
        get_memory_map(boot_services);

    let status = (boot_services.exit_boot_services())(boot_services, image_handle, memory_map_key);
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

    if let Some(info) = framebuffer {
        if let Some(mut fb_console) = FramebufferConsole::new(info) {
            fb_console.clear();
            fb_console.write(b"LibraryOS 0.1\n");
            fb_console.write(b"From-scratch UEFI kernel | Linux x86_64 syscall ABI\n\n");
            console::install(fb_console);
        }
    }

    console::write(b"LibraryOS: boot services exited; kernel is now in control\n");
    console::write(b"LibraryOS: physical memory: ");
    console::write_number(memory::free_bytes() as u64);
    console::write(b" bytes available\n");
    console::write(b"LibraryOS: loading static Linux ELF...\n");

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

    syscall::init(init);
    x86_64::enter_user(loaded.entry, loaded.stack_pointer);
}

unsafe fn load_init_or_embedded(
    image_handle: *mut core::ffi::c_void,
    boot_services: &mut uefi::BootServices,
    console: &console::UefiConsole,
) -> &'static [u8] {
    match load_init(image_handle, boot_services) {
        Ok(data) => {
            console.print(b"LibraryOS: loaded \\LIBOS\\init from ESP\n");
            data
        }
        Err(()) => {
            console.print(b"LibraryOS: using embedded static init ELF\n");
            INIT_BYTES
        }
    }
}

unsafe fn load_init(
    image_handle: *mut core::ffi::c_void,
    boot_services: &mut uefi::BootServices,
) -> Result<&'static [u8], ()> {
    let mut loaded_image_pointer: *mut core::ffi::c_void = core::ptr::null_mut();
    let status = (boot_services.handle_protocol())(
        boot_services,
        image_handle,
        &uefi::LOADED_IMAGE_GUID,
        &mut loaded_image_pointer,
    );
    if status != EFI_SUCCESS || loaded_image_pointer.is_null() {
        return Err(());
    }
    let loaded_image = &*(loaded_image_pointer as *const uefi::LoadedImage);
    let mut filesystem: *mut core::ffi::c_void = core::ptr::null_mut();
    let status = (boot_services.handle_protocol())(
        boot_services,
        loaded_image.device_handle,
        &uefi::SIMPLE_FILE_SYSTEM_GUID,
        &mut filesystem,
    );
    if status != EFI_SUCCESS || filesystem.is_null() {
        return Err(());
    }

    let filesystem = &mut *(filesystem as *mut uefi::SimpleFileSystem);
    let mut root: *mut uefi::File = core::ptr::null_mut();
    if (filesystem.open_volume)(filesystem, &mut root) != EFI_SUCCESS || root.is_null() {
        return Err(());
    }
    let root = &mut *root;

    let path: [u16; 12] = [
        b'\\' as u16,
        b'L' as u16,
        b'I' as u16,
        b'B' as u16,
        b'O' as u16,
        b'S' as u16,
        b'\\' as u16,
        b'i' as u16,
        b'n' as u16,
        b'i' as u16,
        b't' as u16,
        0,
    ];
    let mut file: *mut uefi::File = core::ptr::null_mut();
    if (root.open)(root, path.as_ptr(), 1, 0, &mut file) != EFI_SUCCESS || file.is_null() {
        let _ = (root.close)(root);
        return Err(());
    }
    let file = &mut *file;

    let mut info_buffer = [0u8; 256];
    let mut info_size = info_buffer.len();
    if (file.get_info)(
        file,
        &uefi::FILE_INFO_GUID,
        &mut info_size,
        info_buffer.as_mut_ptr().cast(),
    ) != EFI_SUCCESS
    {
        let _ = (file.close)(file);
        let _ = (root.close)(root);
        return Err(());
    }
    let file_size = u64::from_le_bytes(info_buffer[8..16].try_into().unwrap()) as usize;
    if file_size == 0 || file_size > 64 * 1024 * 1024 {
        let _ = (file.close)(file);
        let _ = (root.close)(root);
        return Err(());
    }

    let pages = file_size.div_ceil(4096);
    let mut address = 0xffff_ffffu64;
    let status = (boot_services.allocate_pages())(
        boot_services,
        AllocateType::MaxAddress,
        MemoryType::LoaderData,
        pages,
        &mut address,
    );
    if status != EFI_SUCCESS {
        let _ = (file.close)(file);
        let _ = (root.close)(root);
        return Err(());
    }

    let mut read_size = file_size;
    let status = (file.read)(file, &mut read_size, address as *mut core::ffi::c_void);
    let _ = (file.close)(file);
    let _ = (root.close)(root);
    if status != EFI_SUCCESS || read_size != file_size {
        let _ = (boot_services.free_pages())(boot_services, address, pages);
        return Err(());
    }

    Ok(core::slice::from_raw_parts(address as *const u8, file_size))
}

unsafe fn get_memory_map(boot_services: &mut uefi::BootServices) -> (*const u8, usize, u64, usize) {
    let mut capacity = 32 * 1024usize;
    loop {
        let mut address = 0xffff_ffffu64;
        let status = (boot_services.allocate_pages())(
            boot_services,
            AllocateType::MaxAddress,
            MemoryType::LoaderData,
            capacity / 4096,
            &mut address,
        );
        assert_eq!(status, EFI_SUCCESS, "memory map allocation failed");

        let mut size = capacity;
        let mut key = 0u64;
        let mut descriptor_size = 0usize;
        let status = (boot_services.get_memory_map())(
            boot_services,
            &mut size,
            address as *mut uefi::MemoryDescriptor,
            &mut key,
            &mut descriptor_size,
        );
        if status == EFI_SUCCESS {
            return (address as *const u8, size, key, descriptor_size);
        }
        let _ = (boot_services.free_pages())(boot_services, address, capacity / 4096);
        if status != EFI_BUFFER_TOO_SMALL || size <= capacity {
            console::serial_write(b"LibraryOS: GetMemoryMap failed\n");
            x86_64::halt_forever();
        }
        capacity = (size + 4095) & !4095;
    }
}
