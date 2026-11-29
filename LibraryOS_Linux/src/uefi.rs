use core::ffi::c_void;
use core::mem;

pub type EfiStatus = usize;

pub const EFI_SUCCESS: EfiStatus = 0;
pub const EFI_ERROR: EfiStatus = 1usize << 63;
pub const EFI_UNSUPPORTED: EfiStatus = EFI_ERROR | 3;
pub const EFI_NOT_READY: EfiStatus = EFI_ERROR | 6;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

pub const SIMPLE_FILE_SYSTEM_GUID: Guid = Guid {
    data1: 0x964e5b22,
    data2: 0x6459,
    data3: 0x11d2,
    data4: [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

pub const FILE_INFO_GUID: Guid = Guid {
    data1: 0x09576e92,
    data2: 0x6d3f,
    data3: 0x11d2,
    data4: [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

pub const LOADED_IMAGE_GUID: Guid = Guid {
    data1: 0x5b1b31a1,
    data2: 0x9562,
    data3: 0x11d2,
    data4: [0x8e, 0x3f, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

pub const GRAPHICS_OUTPUT_PROTOCOL_GUID: Guid = Guid {
    data1: 0x9042a9de,
    data2: 0x23dc,
    data3: 0x4a38,
    data4: [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a],
};

pub const BLOCK_IO_PROTOCOL_GUID: Guid = Guid {
    data1: 0x964e5b21,
    data2: 0x6459,
    data3: 0x11d2,
    data4: [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

pub const DEVICE_PATH_PROTOCOL_GUID: Guid = Guid {
    data1: 0x09576e91,
    data2: 0x6d3f,
    data3: 0x11d2,
    data4: [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DevicePath {
    pub device_type: u8,
    pub device_subtype: u8,
    pub length: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct InputKey {
    pub scan_code: u16,
    pub unicode_char: u16,
}

#[repr(C)]
pub struct SimpleTextInputProtocol {
    pub reset: unsafe extern "win64" fn(*mut Self, bool) -> EfiStatus,
    pub read_key_stroke: unsafe extern "win64" fn(*mut Self, *mut InputKey) -> EfiStatus,
    pub wait_for_key: usize,
}

#[repr(C)]
pub struct SimpleTextOutputProtocol {
    pub reset: unsafe extern "win64" fn(*mut Self, bool) -> EfiStatus,
    pub output_string: unsafe extern "win64" fn(*mut Self, *const u16) -> EfiStatus,
    pub test_string: usize,
    pub query_mode: usize,
    pub set_mode: usize,
    pub set_attribute: usize,
    pub clear_screen: unsafe extern "win64" fn(*mut Self) -> EfiStatus,
    pub set_cursor_position: usize,
    pub enable_cursor: usize,
    pub mode: usize,
}

#[repr(C)]
pub struct BootServices {
    header: TableHeader,
    functions: [usize; 40],
}

impl BootServices {
    pub unsafe fn allocate_pages(
        &mut self,
    ) -> unsafe extern "win64" fn(AllocateType, MemoryType, usize, *mut u64) -> EfiStatus {
        mem::transmute(self.functions[2])
    }

    pub unsafe fn allocate_pool(
        &mut self,
    ) -> unsafe extern "win64" fn(MemoryType, usize, *mut *mut c_void) -> EfiStatus {
        mem::transmute(self.functions[5])
    }

    pub unsafe fn free_pool(&mut self) -> unsafe extern "win64" fn(*mut c_void) -> EfiStatus {
        mem::transmute(self.functions[6])
    }

    pub unsafe fn get_memory_map(
        &mut self,
    ) -> unsafe extern "win64" fn(
        *mut usize,
        *mut MemoryDescriptor,
        *mut u64,
        *mut usize,
        *mut u32,
    ) -> EfiStatus {
        mem::transmute(self.functions[4])
    }

    pub unsafe fn handle_protocol(
        &mut self,
    ) -> unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> EfiStatus {
        mem::transmute(self.functions[16])
    }

    pub unsafe fn locate_protocol(
        &mut self,
    ) -> unsafe extern "win64" fn(*const Guid, *mut c_void, *mut *mut c_void) -> EfiStatus {
        mem::transmute(self.functions[37])
    }

    pub unsafe fn locate_handle_buffer(
        &mut self,
    ) -> unsafe extern "win64" fn(
        usize,
        *const Guid,
        *mut c_void,
        *mut usize,
        *mut *mut c_void,
    ) -> EfiStatus {
        mem::transmute(self.functions[36])
    }

    pub unsafe fn exit_boot_services(
        &mut self,
    ) -> unsafe extern "win64" fn(*mut c_void, u64) -> EfiStatus {
        mem::transmute(self.functions[26])
    }
}

#[repr(C)]
pub struct SystemTable {
    pub header: TableHeader,
    pub firmware_vendor: *const u16,
    pub firmware_revision: u32,
    padding: u32,
    pub console_in_handle: *mut c_void,
    pub con_in: *mut SimpleTextInputProtocol,
    pub console_out_handle: *mut c_void,
    pub con_out: *mut SimpleTextOutputProtocol,
    pub standard_error_handle: *mut c_void,
    pub standard_error: *mut SimpleTextOutputProtocol,
    pub runtime_services: *mut c_void,
    pub boot_services: *mut BootServices,
    pub number_of_table_entries: usize,
    pub configuration_table: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemoryDescriptor {
    pub memory_type: u32,
    padding: u32,
    pub physical_start: u64,
    pub virtual_start: u64,
    pub number_of_pages: u64,
    pub attributes: u64,
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MemoryType {
    Reserved = 0,
    LoaderCode = 1,
    LoaderData = 2,
    BootServicesCode = 3,
    BootServicesData = 4,
    RuntimeServicesCode = 5,
    RuntimeServicesData = 6,
    Conventional = 7,
}

#[repr(u32)]
#[derive(Clone, Copy)]
pub enum AllocateType {
    AnyPages = 0,
    MaxAddress = 1,
}

#[repr(C)]
pub struct LoadedImage {
    pub revision: u32,
    padding: u32,
    pub parent_handle: *mut c_void,
    pub system_table: *mut SystemTable,
    pub device_handle: *mut c_void,
    pub file_path: *mut c_void,
    pub reserved: *mut c_void,
    pub load_options_size: u32,
    padding2: u32,
    pub load_options: *mut c_void,
    pub image_base: *mut c_void,
    pub image_size: u64,
    pub image_code_type: MemoryType,
    pub image_data_type: MemoryType,
}

#[repr(C)]
pub struct SimpleFileSystem {
    pub revision: u64,
    pub open_volume: unsafe extern "win64" fn(*mut Self, *mut *mut File) -> EfiStatus,
}

#[repr(C)]
pub struct File {
    pub revision: u64,
    pub open:
        unsafe extern "win64" fn(*mut Self, *mut *mut File, *const u16, u64, u64) -> EfiStatus,
    pub close: unsafe extern "win64" fn(*mut Self) -> EfiStatus,
    pub delete: usize,
    pub read: unsafe extern "win64" fn(*mut Self, *mut usize, *mut c_void) -> EfiStatus,
    pub write: usize,
    pub get_position: usize,
    pub set_position: unsafe extern "win64" fn(*mut Self, u64) -> EfiStatus,
    pub get_info:
        unsafe extern "win64" fn(*mut Self, *const Guid, *mut usize, *mut c_void) -> EfiStatus,
    pub set_info: usize,
    pub flush: usize,
}

#[repr(C)]
pub struct GraphicsOutputProtocol {
    pub query_mode: usize,
    pub set_mode: usize,
    pub blt: usize,
    pub mode: *mut GraphicsOutputMode,
}

#[repr(C)]
pub struct GraphicsOutputMode {
    pub max_mode: u32,
    pub mode: u32,
    pub info: *mut GraphicsOutputModeInfo,
    pub size_of_info: usize,
    pub frame_buffer_base: *mut c_void,
    pub frame_buffer_size: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GraphicsOutputModeInfo {
    pub version: u32,
    pub horizontal_resolution: u32,
    pub vertical_resolution: u32,
    pub pixel_format: u32,
    pub pixel_information: [u32; 4],
    pub pixels_per_scan_line: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BlockIoMedia {
    pub media_id: u32,
    pub removable_media: bool,
    pub media_present: bool,
    pub logical_partition: bool,
    pub read_only: bool,
    pub write_caching: bool,
    pub block_size: u32,
    pub io_align: u32,
    pub last_block: u64,
    pub lowest_aligned_lba: u64,
    pub logical_blocks_per_physical_block: u32,
    pub optimal_transfer_length_granularity: u32,
}

#[repr(C)]
pub struct BlockIoProtocol {
    pub revision: u64,
    pub media: *mut BlockIoMedia,
    pub reset: unsafe extern "win64" fn(*mut Self, bool) -> EfiStatus,
    pub read_blocks:
        unsafe extern "win64" fn(*mut Self, u32, u64, usize, *mut core::ffi::c_void) -> EfiStatus,
    pub write_blocks:
        unsafe extern "win64" fn(*mut Self, u32, u64, usize, *mut core::ffi::c_void) -> EfiStatus,
    pub flush_blocks: unsafe extern "win64" fn(*mut Self) -> EfiStatus,
}

const _: () = {
    assert!(mem::size_of::<TableHeader>() == 24);
    assert!(mem::size_of::<MemoryDescriptor>() == 40);
    assert!(mem::size_of::<GraphicsOutputProtocol>() == 32);
    assert!(mem::size_of::<GraphicsOutputMode>() == 40);
    assert!(mem::size_of::<GraphicsOutputModeInfo>() == 36);
    assert!(mem::size_of::<BlockIoMedia>() == 48);
    assert!(mem::size_of::<BlockIoProtocol>() == 48);
};
