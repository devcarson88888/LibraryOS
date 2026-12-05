use core::ffi::c_void;
use core::mem;

pub type EfiStatus = usize;

pub const EFI_SUCCESS: EfiStatus = 0;
pub const EFI_ERROR: EfiStatus = 1usize << 63;
pub const EFI_UNSUPPORTED: EfiStatus = EFI_ERROR | 3;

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

pub const WIRELESS_MAC_CONNECTION_II_PROTOCOL_GUID: Guid = Guid {
    data1: 0x1b0fb9bf,
    data2: 0x699d,
    data3: 0x4fdd,
    data4: [0xa7, 0xc3, 0x25, 0x46, 0x68, 0x1b, 0xf6, 0x3b],
};

pub const EVT_NOTIFY_SIGNAL: u32 = 0x0000_0200;
pub const EVT_TIMER: u32 = 0x8000_0000;
pub const TPL_CALLBACK: usize = 8;
pub const TIMER_RELATIVE: u32 = 2;
pub const EFI_NOT_FOUND: EfiStatus = EFI_ERROR | 14;
pub const EFI_DEVICE_ERROR: EfiStatus = EFI_ERROR | 7;
pub const EFI_TIMEOUT: EfiStatus = EFI_ERROR | 18;
pub const EFI_NOT_READY: EfiStatus = EFI_ERROR | 6;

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

    pub unsafe fn create_event(
        &mut self,
    ) -> unsafe extern "win64" fn(
        u32,
        usize,
        Option<unsafe extern "win64" fn(*mut c_void, *mut c_void)>,
        *mut c_void,
        *mut *mut c_void,
    ) -> EfiStatus {
        mem::transmute(self.functions[7])
    }

    pub unsafe fn set_timer(
        &mut self,
    ) -> unsafe extern "win64" fn(*mut c_void, u32, u64) -> EfiStatus {
        mem::transmute(self.functions[8])
    }

    pub unsafe fn wait_for_event(
        &mut self,
    ) -> unsafe extern "win64" fn(usize, *mut *mut c_void, *mut usize) -> EfiStatus {
        mem::transmute(self.functions[9])
    }

    pub unsafe fn close_event(&mut self) -> unsafe extern "win64" fn(*mut c_void) -> EfiStatus {
        mem::transmute(self.functions[11])
    }

    pub unsafe fn check_event(&mut self) -> unsafe extern "win64" fn(*mut c_void) -> EfiStatus {
        mem::transmute(self.functions[12])
    }

    pub unsafe fn exit_boot_services(
        &mut self,
    ) -> unsafe extern "win64" fn(*mut c_void, u64) -> EfiStatus {
        mem::transmute(self.functions[26])
    }

    pub unsafe fn stall(&mut self) -> unsafe extern "win64" fn(usize) -> EfiStatus {
        mem::transmute(self.functions[28])
    }

    pub unsafe fn connect_controller(
        &mut self,
    ) -> unsafe extern "win64" fn(*mut c_void, *mut *mut c_void, *mut c_void, bool) -> EfiStatus
    {
        mem::transmute(self.functions[30])
    }
}

static mut BOOT_SERVICES_POINTER: *mut BootServices = core::ptr::null_mut();

/// # Safety
///
/// `boot_services` must be the firmware-provided table and stay valid until
/// `exit_boot_services` is called.
pub unsafe fn remember_boot_services(boot_services: *mut BootServices) {
    BOOT_SERVICES_POINTER = boot_services;
}

/// Busy-wait for `microseconds` using the firmware timer; false without boot services.
pub fn stall(microseconds: u64) -> bool {
    let Some(boot_services) = (unsafe { (&raw const BOOT_SERVICES_POINTER).read().as_mut() })
    else {
        return false;
    };
    let stall = unsafe { boot_services.stall() };
    let mut remaining = microseconds;
    while remaining > 0 {
        let chunk = remaining.min(1_000_000);
        if unsafe { stall(chunk as usize) } != EFI_SUCCESS {
            return false;
        }
        remaining -= chunk;
    }
    true
}

/// Shared access to the remembered boot-services table while in live mode.
///
/// # Safety
///
/// Only valid between `efi_main` and `exit_boot_services`.
pub unsafe fn boot_services() -> Option<&'static mut BootServices> {
    (&raw const BOOT_SERVICES_POINTER).read().as_mut()
}

/// True when the firmware reports queued keyboard or terminal input on ConIn.
///
/// # Safety
///
/// `con_in` must be the firmware-provided SimpleTextInputProtocol.
pub unsafe fn conin_event_ready(con_in: *mut SimpleTextInputProtocol) -> bool {
    if con_in.is_null() {
        return false;
    }
    let event = (*con_in).wait_for_key as *mut c_void;
    if event.is_null() {
        return false;
    }
    let Some(boot_services) = boot_services() else {
        return false;
    };
    (boot_services.check_event())(event) == EFI_SUCCESS
}

static mut RUNTIME_SERVICES_POINTER: *mut RuntimeServices = core::ptr::null_mut();

/// # Safety
///
/// `runtime_services` must be the firmware-provided table; it also stays valid
/// after `exit_boot_services`.
pub unsafe fn remember_runtime_services(runtime_services: *mut RuntimeServices) {
    RUNTIME_SERVICES_POINTER = runtime_services;
}

unsafe fn runtime_services() -> Option<&'static mut RuntimeServices> {
    (&raw const RUNTIME_SERVICES_POINTER).read().as_mut()
}

/// Vendor GUID for the LibraryOS one-shot boot flags.
pub const LIBRARYOS_VARIABLE_GUID: Guid = Guid {
    data1: 0x5b7f_a3c2,
    data2: 0x9d4e,
    data3: 0x4f6a,
    data4: [0xb2, 0x31, 0xaa, 0x70, 0xcd, 0x48, 0x77, 0x19],
};

const SAFE_MODE_VARIABLE: [u16; 19] = [
    0x004c, 0x0069, 0x0062, 0x0072, 0x0061, 0x0072, 0x0079, 0x004f, 0x0053, 0x002d, 0x0053, 0x0061,
    0x0066, 0x0065, 0x004d, 0x006f, 0x0064, 0x0065, 0x0000,
];

const VARIABLE_ATTRIBUTES_NON_VOLATILE: u32 = 0x1 | 0x2 | 0x4;
const RESET_COLD: u32 = 0;

/// Arm the one-shot Safe Mode flag in NVRAM, then reset the machine.
///
/// # Safety
///
/// Must be called while boot services are still active.
pub unsafe fn reboot_into_safe_mode() -> Result<(), ()> {
    let Some(runtime) = runtime_services() else {
        return Err(());
    };
    let value = 1u8;
    let status = (runtime.set_variable())(
        SAFE_MODE_VARIABLE.as_ptr(),
        &LIBRARYOS_VARIABLE_GUID,
        VARIABLE_ATTRIBUTES_NON_VOLATILE,
        1,
        &value as *const u8 as *const c_void,
    );
    if status != EFI_SUCCESS {
        return Err(());
    }
    (runtime.reset_system())(RESET_COLD, EFI_SUCCESS, 0, core::ptr::null_mut());
    Ok(())
}

/// Consume the one-shot Safe Mode flag; it is deleted when present.
///
/// # Safety
///
/// Must be called while boot services are still active.
pub unsafe fn take_safe_mode_flag() -> bool {
    let Some(runtime) = runtime_services() else {
        return false;
    };
    let mut attributes = 0u32;
    let mut size = 1usize;
    let mut value = 0u8;
    let status = (runtime.get_variable())(
        SAFE_MODE_VARIABLE.as_ptr(),
        &LIBRARYOS_VARIABLE_GUID,
        &mut attributes,
        &mut size,
        &mut value as *mut u8 as *mut c_void,
    );
    if status != EFI_SUCCESS || size != 1 || value == 0 {
        return false;
    }
    let _ = (runtime.set_variable())(
        SAFE_MODE_VARIABLE.as_ptr(),
        &LIBRARYOS_VARIABLE_GUID,
        0,
        0,
        core::ptr::null(),
    );
    true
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
pub struct RuntimeServices {
    header: TableHeader,
    functions: [usize; 14],
}

impl RuntimeServices {
    pub unsafe fn get_variable(
        &mut self,
    ) -> unsafe extern "win64" fn(
        *const u16,
        *const Guid,
        *mut u32,
        *mut usize,
        *mut c_void,
    ) -> EfiStatus {
        mem::transmute(self.functions[6])
    }

    pub unsafe fn set_variable(
        &mut self,
    ) -> unsafe extern "win64" fn(*const u16, *const Guid, u32, usize, *const c_void) -> EfiStatus
    {
        mem::transmute(self.functions[8])
    }

    pub unsafe fn reset_system(
        &mut self,
    ) -> unsafe extern "win64" fn(u32, EfiStatus, usize, *mut c_void) {
        mem::transmute(self.functions[10])
    }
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

#[repr(C)]
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IeeeBssType {
    Infrastructure = 0,
    Independent = 1,
    Mesh = 2,
    Any = 3,
}

#[repr(C)]
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ConnectNetworkResultCode {
    Success = 0,
    Refused = 1,
    Failed = 2,
    Timeout = 3,
    Unspecified = 4,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IeeeSsid {
    pub length: u8,
    pub bytes: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SuiteSelector {
    pub oui: [u8; 3],
    pub suite_type: u8,
}

#[repr(C)]
pub struct AkmSuiteSelector {
    pub count: u16,
    pub suites: [SuiteSelector; 1],
}

#[repr(C)]
pub struct CipherSuiteSelector {
    pub count: u16,
    pub suites: [SuiteSelector; 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IeeeNetwork {
    pub bss_type: IeeeBssType,
    pub ssid: IeeeSsid,
    pub akm_suite: *const AkmSuiteSelector,
    pub cipher_suite: *const CipherSuiteSelector,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetworkDescription {
    pub network: IeeeNetwork,
    pub quality: u8,
}

#[repr(C)]
pub struct GetNetworksData {
    pub ssid_count: u32,
    pub ssid_list: [IeeeSsid; 1],
}

#[repr(C)]
pub struct GetNetworksResult {
    pub count: u8,
    pub descriptions: [NetworkDescription; 1],
}

#[repr(C)]
pub struct GetNetworksToken {
    pub event: *mut c_void,
    pub status: EfiStatus,
    pub data: *mut GetNetworksData,
    pub result: *mut GetNetworksResult,
}

#[repr(C)]
pub struct ConnectNetworkData {
    pub network: *const IeeeNetwork,
    pub failure_timeout: u32,
}

#[repr(C)]
pub struct ConnectNetworkToken {
    pub event: *mut c_void,
    pub status: EfiStatus,
    pub data: *mut ConnectNetworkData,
    pub result_code: ConnectNetworkResultCode,
}

#[repr(C)]
pub struct DisconnectNetworkToken {
    pub event: *mut c_void,
    pub status: EfiStatus,
}

#[repr(C)]
pub struct WirelessMacConnectionIIProtocol {
    pub get_networks: unsafe extern "win64" fn(*mut Self, *mut GetNetworksToken) -> EfiStatus,
    pub connect_network: unsafe extern "win64" fn(*mut Self, *mut ConnectNetworkToken) -> EfiStatus,
    pub disconnect_network:
        unsafe extern "win64" fn(*mut Self, *mut DisconnectNetworkToken) -> EfiStatus,
}

const _: () = {
    assert!(mem::size_of::<TableHeader>() == 24);
    assert!(mem::size_of::<MemoryDescriptor>() == 40);
    assert!(mem::size_of::<GraphicsOutputProtocol>() == 32);
    assert!(mem::size_of::<GraphicsOutputMode>() == 40);
    assert!(mem::size_of::<GraphicsOutputModeInfo>() == 36);
    assert!(mem::size_of::<BlockIoMedia>() == 48);
    assert!(mem::size_of::<BlockIoProtocol>() == 48);
    assert!(mem::size_of::<IeeeSsid>() == 33);
    assert!(mem::size_of::<IeeeNetwork>() == 56);
    assert!(mem::size_of::<NetworkDescription>() == 64);
    assert!(mem::size_of::<GetNetworksResult>() == 72);
    assert!(mem::size_of::<GetNetworksToken>() == 32);
    assert!(mem::size_of::<ConnectNetworkToken>() == 32);
    assert!(mem::size_of::<DisconnectNetworkToken>() == 16);
    assert!(mem::size_of::<WirelessMacConnectionIIProtocol>() == 24);
};
