use core::ffi::c_void;

use crate::console;
use crate::uefi::{
    BootServices, EfiStatus, Guid, MemoryType, EFI_ERROR, EFI_NOT_FOUND, EFI_NOT_READY,
    EFI_SUCCESS, EFI_TIMEOUT, EVT_TIMER, TIMER_RELATIVE, TPL_CALLBACK,
};

pub const SIMPLE_NETWORK_PROTOCOL_GUID: Guid = Guid {
    data1: 0xa19832b9,
    data2: 0xac25,
    data3: 0x11d3,
    data4: [0x9a, 0x2d, 0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d],
};

pub const DHCP4_SERVICE_BINDING_GUID: Guid = Guid {
    data1: 0x9d9a39d8,
    data2: 0xbd42,
    data3: 0x4a73,
    data4: [0xa4, 0xd5, 0x8e, 0xe9, 0x4b, 0xe1, 0x13, 0x80],
};

pub const DHCP4_PROTOCOL_GUID: Guid = Guid {
    data1: 0x8a219718,
    data2: 0x4ef5,
    data3: 0x4761,
    data4: [0x91, 0xc8, 0xc0, 0xf0, 0x4b, 0xda, 0x9e, 0x56],
};

pub const TCP4_SERVICE_BINDING_GUID: Guid = Guid {
    data1: 0x00720665,
    data2: 0x67eb,
    data3: 0x4a99,
    data4: [0xba, 0xf7, 0xd3, 0xc3, 0x3a, 0x1c, 0x7c, 0xc9],
};

pub const TCP4_PROTOCOL_GUID: Guid = Guid {
    data1: 0x65530bc7,
    data2: 0xa359,
    data3: 0x410f,
    data4: [0xb0, 0x10, 0x5a, 0xad, 0xc7, 0xec, 0x2b, 0x62],
};

pub const DNS4_SERVICE_BINDING_GUID: Guid = Guid {
    data1: 0xb625b186,
    data2: 0xe063,
    data3: 0x44f7,
    data4: [0x89, 0x05, 0x6a, 0x74, 0xdc, 0x6f, 0x52, 0xb4],
};

pub const DNS4_PROTOCOL_GUID: Guid = Guid {
    data1: 0xae3d28cc,
    data2: 0xe05b,
    data3: 0x4fa1,
    data4: [0xa0, 0x11, 0x7e, 0xb5, 0x5a, 0x3f, 0x14, 0x01],
};

pub const RNG_PROTOCOL_GUID: Guid = Guid {
    data1: 0x3152bca5,
    data2: 0xeade,
    data3: 0x433d,
    data4: [0x86, 0x2e, 0xc0, 0x1c, 0xdc, 0x29, 0x1f, 0x44],
};

pub const IP4_CONFIG2_PROTOCOL_GUID: Guid = Guid {
    data1: 0x5b446ed1,
    data2: 0xe30b,
    data3: 0x4faa,
    data4: [0x87, 0x1a, 0x36, 0x54, 0xec, 0xa3, 0x60, 0x80],
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Ipv4Address {
    pub bytes: [u8; 4],
}

impl Ipv4Address {
    pub const ZERO: Ipv4Address = Ipv4Address { bytes: [0; 4] };

    pub fn write(&self, buffer: &mut [u8]) -> usize {
        let octets = self.bytes;
        let mut length = 0usize;
        for (index, octet) in octets.iter().enumerate() {
            if index > 0 {
                buffer[length] = b'.';
                length += 1;
            }
            let value = u64::from(*octet);
            if value >= 100 {
                buffer[length] = b'0' + (value / 100) as u8;
                length += 1;
                buffer[length] = b'0' + ((value / 10) % 10) as u8;
                length += 1;
            } else if value >= 10 {
                buffer[length] = b'0' + (value / 10) as u8;
                length += 1;
            }
            buffer[length] = b'0' + (value % 10) as u8;
            length += 1;
        }
        length
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MacAddress {
    pub bytes: [u8; 32],
}

#[repr(C)]
pub struct SimpleNetworkMode {
    pub state: u32,
    pub hw_address_size: u32,
    pub media_header_size: u32,
    pub max_packet_size: u32,
    rest: [u8; 400],
}

#[repr(C)]
pub struct SimpleNetworkProtocol {
    pub revision: u64,
    pub start: usize,
    pub stop: usize,
    pub initialize: usize,
    pub reset: usize,
    pub shutdown: usize,
    pub receive_filters: usize,
    pub station_address: usize,
    pub statistics: usize,
    pub mcast_ip_to_mac: usize,
    pub nv_data: usize,
    pub get_status: usize,
    pub transmit: usize,
    pub receive: usize,
    pub wait_for_packet: usize,
    pub mode: *mut SimpleNetworkMode,
}

/// Locate a protocol instance by GUID; returns null when unavailable.
pub unsafe fn locate_protocol(boot_services: &mut BootServices, guid: &Guid) -> *mut c_void {
    let mut protocol: *mut c_void = core::ptr::null_mut();
    let status = (boot_services.locate_protocol())(guid, core::ptr::null_mut(), &mut protocol);
    if status == EFI_SUCCESS {
        protocol
    } else {
        core::ptr::null_mut()
    }
}

/// Count handles supporting a protocol; zero when unavailable.
pub unsafe fn count_handles(boot_services: &mut BootServices, guid: &Guid) -> usize {
    let mut handle_count = 0usize;
    let mut handles: *mut c_void = core::ptr::null_mut();
    let status = (boot_services.locate_handle_buffer())(
        2,
        guid,
        core::ptr::null_mut(),
        &mut handle_count,
        &mut handles,
    );
    if status == EFI_SUCCESS && !handles.is_null() {
        ((*boot_services).free_pool())(handles);
    }
    handle_count
}

/// Ask the firmware to connect every controller so network drivers bind,
/// mirroring `connect -r` in the UEFI Shell.
pub unsafe fn connect_all(boot_services: &mut BootServices) {
    if let Some(flag) = unsafe { (&raw mut LIVE_MODE).as_mut() } {
        *flag = true;
    }
    let connect_controller: unsafe extern "win64" fn(
        *mut c_void,
        *mut *mut c_void,
        *mut c_void,
        bool,
    ) -> EfiStatus = core::mem::transmute(boot_services.connect_controller());
    let mut handle_count = 0usize;
    let mut handles: *mut c_void = core::ptr::null_mut();
    let status = (boot_services.locate_handle_buffer())(
        0,
        core::ptr::null(),
        core::ptr::null_mut(),
        &mut handle_count,
        &mut handles,
    );
    if status != EFI_SUCCESS || handles.is_null() {
        return;
    }
    let all_handles = core::slice::from_raw_parts(handles as *const *mut c_void, handle_count);
    for handle in all_handles.iter().copied() {
        let _ = connect_controller(handle, core::ptr::null_mut(), core::ptr::null_mut(), true);
    }
    ((*boot_services).free_pool())(handles);
}

/// Temporary firmware capability report used to gate the SSH feature.
pub unsafe fn probe_report(boot_services: &mut BootServices) {
    console::write(b"net: probing firmware network protocols\r\n");
    let snp_handles = unsafe { count_handles(boot_services, &SIMPLE_NETWORK_PROTOCOL_GUID) };
    console::write(b"net: SNP handles: ");
    console::write_number(snp_handles as u64);
    console::write(b"\r\n");
    let labels: [(&Guid, &[u8]); 4] = [
        (&DHCP4_SERVICE_BINDING_GUID, b"DHCP4 service binding"),
        (&TCP4_SERVICE_BINDING_GUID, b"TCP4 service binding"),
        (&DNS4_SERVICE_BINDING_GUID, b"DNS4 service binding"),
        (&RNG_PROTOCOL_GUID, b"RNG"),
    ];
    for (guid, label) in labels {
        let protocol = unsafe { locate_protocol(boot_services, guid) };
        console::write(b"net: ");
        console::write(label);
        console::write(if protocol.is_null() {
            b" missing\r\n"
        } else {
            b" available\r\n"
        });
    }
}

// --- EFI status codes used by the network client ---

pub const EFI_NO_MAPPING: EfiStatus = EFI_ERROR | 17;
pub const EFI_NOT_STARTED: EfiStatus = EFI_ERROR | 19;
pub const EFI_ABORTED: EfiStatus = EFI_ERROR | 21;
pub const EFI_CONNECTION_FIN: EfiStatus = EFI_ERROR | 104;
pub const EFI_CONNECTION_RESET: EfiStatus = EFI_ERROR | 105;
pub const EFI_CONNECTION_REFUSED: EfiStatus = EFI_ERROR | 106;
pub const EFI_BUFFER_TOO_SMALL: EfiStatus = EFI_ERROR | 5;

fn status_message(status: EfiStatus) -> &'static str {
    match status {
        EFI_CONNECTION_REFUSED => "connection refused",
        EFI_CONNECTION_RESET => "connection reset",
        EFI_CONNECTION_FIN => "connection closed",
        EFI_TIMEOUT => "operation timed out",
        EFI_NOT_READY => "operation not ready",
        EFI_NO_MAPPING => "IP address not ready",
        EFI_NOT_STARTED => "not started",
        EFI_ABORTED => "operation aborted",
        _ => "network error",
    }
}

// --- EFI_SERVICE_BINDING_PROTOCOL (shared by DHCP4/DNS4/TCP4) ---

#[repr(C)]
pub struct ServiceBinding {
    pub create_child: unsafe extern "win64" fn(*mut Self, *mut *mut c_void) -> EfiStatus,
    pub destroy_child: unsafe extern "win64" fn(*mut Self, *mut c_void) -> EfiStatus,
}

// --- DHCP4 (UEFI 24.2): protocol struct has no revision field ---

const DHCP4_STATE_BOUND: u32 = 4;

#[repr(C)]
pub struct Dhcp4ConfigData {
    pub discover_try_count: u32,
    pub discover_timeout: *mut u32,
    pub request_try_count: u32,
    pub request_timeout: *mut u32,
    pub client_address: Ipv4Address,
    pub dhcp4_callback: usize,
    pub callback_context: *mut c_void,
    pub option_count: u32,
    pub option_list: *mut *mut c_void,
}

#[repr(C)]
pub struct Dhcp4ModeData {
    pub state: u32,
    pub config_data: Dhcp4ConfigData,
    pub client_address: Ipv4Address,
    pub client_mac: MacAddress,
    pub server_address: Ipv4Address,
    pub router_address: Ipv4Address,
    pub subnet_mask: Ipv4Address,
    pub lease_time: u32,
    pub reply_packet: *mut Dhcp4Packet,
}

#[repr(C)]
pub struct Dhcp4Protocol {
    pub get_mode_data: unsafe extern "win64" fn(*mut Self, *mut Dhcp4ModeData) -> EfiStatus,
    pub configure: unsafe extern "win64" fn(*mut Self, *mut Dhcp4ConfigData) -> EfiStatus,
    pub start: unsafe extern "win64" fn(*mut Self, *mut c_void) -> EfiStatus,
    rest: [usize; 6],
}

/// EFI_DHCP4_PACKET is #pragma pack(1); option bytes start after the
/// 236-byte BOOTP header and the 4-byte magic cookie.
#[repr(C, packed)]
pub struct Dhcp4Packet {
    pub size: u32,
    pub length: u32,
}

const DHCP_OPTION_OFFSET: usize = 8 + 236 + 4;
const DHCP_OPTION_TAG_PAD: u8 = 0;
const DHCP_OPTION_TAG_END: u8 = 255;
const DHCP_OPTION_TAG_DNS: u8 = 6;
const DHCP_OPTION_SCAN_LIMIT: usize = 2048;

// --- DNS4 (UEFI 26.4): protocol struct has no revision field ---

#[repr(C)]
pub struct Dns4ConfigData {
    pub dns_server_list_count: usize,
    pub dns_server_list: *mut Ipv4Address,
    pub use_default_setting: bool,
    pub enable_dns_cache: bool,
    pub protocol: u8,
    pub station_ip: Ipv4Address,
    pub subnet_mask: Ipv4Address,
    pub local_port: u16,
    pub retry_count: u32,
    pub retry_interval: u32,
}

#[repr(C)]
pub struct DnsHostToAddrData {
    pub ip_count: u32,
    pub ip_list: *mut Ipv4Address,
}

#[repr(C)]
pub struct Dns4CompletionToken {
    pub event: *mut c_void,
    pub status: EfiStatus,
    pub retry_count: u32,
    pub retry_interval: u32,
    pub rsp_data: *mut DnsHostToAddrData,
}

#[repr(C)]
pub struct Dns4Protocol {
    pub get_mode_data: usize,
    pub configure: unsafe extern "win64" fn(*mut Self, *mut Dns4ConfigData) -> EfiStatus,
    pub host_name_to_ip:
        unsafe extern "win64" fn(*mut Self, *const u16, *mut Dns4CompletionToken) -> EfiStatus,
    rest: [usize; 5],
}

// --- TCP4 (UEFI 21.1): protocol struct has no revision field ---

#[repr(C)]
pub struct Tcp4AccessPoint {
    pub use_default_address: bool,
    pub station_address: Ipv4Address,
    pub subnet_mask: Ipv4Address,
    pub station_port: u16,
    pub remote_address: Ipv4Address,
    pub remote_port: u16,
    pub active_flag: bool,
}

#[repr(C)]
pub struct Tcp4ConfigData {
    pub type_of_service: u8,
    pub time_to_live: u8,
    pub access_point: Tcp4AccessPoint,
    pub control_option: *mut c_void,
}

#[repr(C)]
pub struct Tcp4FragmentData {
    pub fragment_length: u32,
    pub fragment_buffer: *mut c_void,
}

#[repr(C)]
pub struct Tcp4ReceiveData {
    pub urgent_flag: bool,
    pub data_length: u32,
    pub fragment_count: u32,
    pub fragment_table: [Tcp4FragmentData; 1],
}

#[repr(C)]
pub struct Tcp4TransmitData {
    pub push: bool,
    pub urgent: bool,
    pub data_length: u32,
    pub fragment_count: u32,
    pub fragment_table: [Tcp4FragmentData; 1],
}

#[repr(C)]
pub struct Tcp4CompletionToken {
    pub event: *mut c_void,
    pub status: EfiStatus,
}

#[repr(C)]
pub struct Tcp4ConnectionToken {
    pub completion_token: Tcp4CompletionToken,
}

#[repr(C)]
pub union Tcp4IoPacket {
    pub rx_data: *mut Tcp4ReceiveData,
    pub tx_data: *mut Tcp4TransmitData,
}

#[repr(C)]
pub struct Tcp4IoToken {
    pub completion_token: Tcp4CompletionToken,
    pub packet: Tcp4IoPacket,
}

#[repr(C)]
pub struct Tcp4CloseToken {
    pub completion_token: Tcp4CompletionToken,
    pub abort_on_close: bool,
}

#[repr(C)]
pub struct Tcp4Protocol {
    pub get_mode_data: usize,
    pub configure: unsafe extern "win64" fn(*mut Self, *mut Tcp4ConfigData) -> EfiStatus,
    pub routes: usize,
    pub connect: unsafe extern "win64" fn(*mut Self, *mut Tcp4ConnectionToken) -> EfiStatus,
    pub accept: usize,
    pub transmit: unsafe extern "win64" fn(*mut Self, *mut Tcp4IoToken) -> EfiStatus,
    pub receive: unsafe extern "win64" fn(*mut Self, *mut Tcp4IoToken) -> EfiStatus,
    pub close: unsafe extern "win64" fn(*mut Self, *mut Tcp4CloseToken) -> EfiStatus,
    pub cancel: unsafe extern "win64" fn(*mut Self, *mut Tcp4CompletionToken) -> EfiStatus,
    pub poll: unsafe extern "win64" fn(*mut Self) -> EfiStatus,
}

const _: () = {
    use core::mem::size_of;
    assert!(size_of::<ServiceBinding>() == 16);
    assert!(size_of::<Dhcp4ConfigData>() == 72);
    assert!(size_of::<Dhcp4ModeData>() == 144);
    assert!(size_of::<Dhcp4Protocol>() == 72);
    assert!(size_of::<Dhcp4Packet>() == 8);
    assert!(size_of::<Dns4ConfigData>() == 40);
    assert!(size_of::<DnsHostToAddrData>() == 16);
    assert!(size_of::<Dns4CompletionToken>() == 32);
    assert!(size_of::<Dns4Protocol>() == 64);
    assert!(size_of::<Tcp4AccessPoint>() == 20);
    assert!(size_of::<Tcp4ConfigData>() == 32);
    assert!(size_of::<Tcp4FragmentData>() == 16);
    assert!(size_of::<Tcp4ReceiveData>() == 32);
    assert!(size_of::<Tcp4TransmitData>() == 32);
    assert!(size_of::<Tcp4CompletionToken>() == 16);
    assert!(size_of::<Tcp4ConnectionToken>() == 16);
    assert!(size_of::<Tcp4IoToken>() == 24);
    assert!(size_of::<Tcp4CloseToken>() == 24);
    assert!(size_of::<Tcp4Protocol>() == 80);
    assert!(size_of::<Ip4Config2InterfaceInfo>() == 128);
    assert!(size_of::<Ip4Config2Protocol>() == 32);
};

// --- Live-mode gate ---

static mut LIVE_MODE: bool = false;

/// True while firmware boot services are usable, i.e. inside the live shell.
fn live() -> bool {
    unsafe { (&raw const LIVE_MODE).as_ref() }
        .copied()
        .unwrap_or(false)
}

/// Called when leaving live mode; firmware protocol pointers become invalid.
pub fn deinit() {
    if let Some(flag) = unsafe { (&raw mut LIVE_MODE).as_mut() } {
        *flag = false;
    }
}

// --- IP4 Config2 (firmware-managed lease) ---

const IP4_CONFIG2_INTERFACE_INFO: u32 = 0;
const IP4_CONFIG2_POLICY: u32 = 1;
const IP4_CONFIG2_MANUAL_ADDRESS: u32 = 2;
const IP4_CONFIG2_GATEWAY: u32 = 3;
const IP4_CONFIG2_DNS_SERVER: u32 = 4;
const IP4_CONFIG2_POLICY_STATIC: u32 = 0;

const IP4_CONFIG2_INTERFACE_INFO_NAME_SIZE: usize = 32;

/// EFI_IP4_CONFIG2_INTERFACE_INFO; 128 bytes on x64.
#[repr(C)]
pub struct Ip4Config2InterfaceInfo {
    pub name: [u16; IP4_CONFIG2_INTERFACE_INFO_NAME_SIZE],
    pub if_type: u8,
    padding: [u8; 3],
    pub hw_address_size: u32,
    pub hw_address: MacAddress,
    pub station_address: Ipv4Address,
    pub subnet_mask: Ipv4Address,
    pub route_table_size: u32,
    padding2: u32,
    pub route_table: *mut c_void,
}

#[repr(C)]
pub struct Ip4Config2Protocol {
    pub set_data: unsafe extern "win64" fn(*mut Self, u32, usize, *mut c_void) -> EfiStatus,
    pub get_data: unsafe extern "win64" fn(*mut Self, u32, *mut usize, *mut c_void) -> EfiStatus,
    pub register_data_notify: usize,
    pub unregister_data_notify: usize,
}

/// EFI_IP4_CONFIG2_MANUAL_ADDRESS; 8 bytes on x64.
#[repr(C)]
pub struct Ip4Config2ManualAddress {
    pub address: Ipv4Address,
    pub subnet_mask: Ipv4Address,
}

// --- DHCP lease ---

pub const MAX_DNS_SERVERS: usize = 3;

#[derive(Clone, Copy)]
pub struct Lease {
    pub client: Ipv4Address,
    pub subnet: Ipv4Address,
    pub router: Ipv4Address,
    pub dns_servers: [Ipv4Address; MAX_DNS_SERVERS],
    pub dns_server_count: usize,
    pub active: bool,
}

static mut DHCP_LEASE: Lease = Lease {
    client: Ipv4Address::ZERO,
    subnet: Ipv4Address::ZERO,
    router: Ipv4Address::ZERO,
    dns_servers: [Ipv4Address::ZERO; MAX_DNS_SERVERS],
    dns_server_count: 0,
    active: false,
};

/// The current DHCP lease, when acquired.
pub fn lease() -> Option<&'static Lease> {
    unsafe { (&raw const DHCP_LEASE).as_ref() }.filter(|lease| lease.active)
}

/// Plain (type 0) event: signalable by the firmware and legal to wait on.
/// EVT_NOTIFY_SIGNAL events cannot be passed to wait_for_event.
unsafe fn create_signal_event(boot_services: &mut BootServices) -> *mut c_void {
    let mut event: *mut c_void = core::ptr::null_mut();
    let status =
        (boot_services.create_event())(0, TPL_CALLBACK, None, core::ptr::null_mut(), &mut event);
    if status == EFI_SUCCESS {
        event
    } else {
        core::ptr::null_mut()
    }
}

/// Create an EVT_TIMER event usable with set_timer for wait timeouts.
unsafe fn create_timer_event(boot_services: &mut BootServices) -> *mut c_void {
    let mut event: *mut c_void = core::ptr::null_mut();
    let status = (boot_services.create_event())(
        EVT_TIMER,
        TPL_CALLBACK,
        None,
        core::ptr::null_mut(),
        &mut event,
    );
    if status == EFI_SUCCESS {
        event
    } else {
        core::ptr::null_mut()
    }
}

/// Wait for `event` to fire; true when it fired, false on `timeout_ms` expiry.
unsafe fn wait_for_single_event(
    boot_services: &mut BootServices,
    event: *mut c_void,
    timeout_ms: u64,
) -> bool {
    let tick = create_timer_event(boot_services);
    if tick.is_null() {
        return false;
    }
    let trigger = timeout_ms.saturating_mul(10_000);
    let timer_status = (boot_services.set_timer())(tick, TIMER_RELATIVE, trigger);
    if timer_status != EFI_SUCCESS {
        (boot_services.close_event())(tick);
        return false;
    }
    let mut events = [event, tick];
    let mut index = 0usize;
    let status = (boot_services.wait_for_event())(2, events.as_mut_ptr(), &mut index);
    (boot_services.close_event())(tick);
    status == EFI_SUCCESS && index == 0
}

/// Parse DNS server addresses (option 6) out of a DHCP ACK packet.
///
/// # Safety
///
/// `packet` must point at a firmware-provided DHCP packet, or be null.
unsafe fn dhcp_dns_servers(packet: *mut Dhcp4Packet, output: &mut [Ipv4Address]) -> usize {
    if packet.is_null() || output.is_empty() {
        return 0;
    }
    let base = packet.cast::<u8>();
    let length = unsafe { (base.add(4) as *const u32).read_unaligned() } as usize;
    if length < 240 {
        return 0;
    }
    let end = (8 + length).min(DHCP_OPTION_OFFSET + DHCP_OPTION_SCAN_LIMIT);
    let mut position = DHCP_OPTION_OFFSET;
    let mut count = 0usize;
    while position + 2 <= end {
        let tag = unsafe { base.add(position).read() };
        if tag == DHCP_OPTION_TAG_PAD {
            position += 1;
            continue;
        }
        if tag == DHCP_OPTION_TAG_END {
            break;
        }
        let option_length = unsafe { base.add(position + 1).read() } as usize;
        if position + 2 + option_length > end {
            break;
        }
        if tag == DHCP_OPTION_TAG_DNS {
            for index in 0..option_length / 4 {
                if count == output.len() {
                    return count;
                }
                let start = position + 2 + index * 4;
                let mut bytes = [0u8; 4];
                bytes.copy_from_slice(unsafe { core::slice::from_raw_parts(base.add(start), 4) });
                output[count] = Ipv4Address { bytes };
                count += 1;
            }
        }
        position += 2 + option_length;
    }
    count
}

/// Read the lease the firmware itself negotiated (IP4 Config2); OVMF configures
/// every NIC at boot, so this usually avoids a second DHCP round trip.
unsafe fn firmware_lease(boot_services: &mut BootServices) -> Result<&'static Lease, &'static str> {
    let mut handle_count = 0usize;
    let mut handles: *mut c_void = core::ptr::null_mut();
    let status = (boot_services.locate_handle_buffer())(
        2,
        &IP4_CONFIG2_PROTOCOL_GUID,
        core::ptr::null_mut(),
        &mut handle_count,
        &mut handles,
    );
    if status != EFI_SUCCESS || handles.is_null() || handle_count == 0 {
        return Err("IP4 Config2 unavailable");
    }
    let mut raw_info: *mut c_void = core::ptr::null_mut();
    let mut gateway = Ipv4Address::ZERO;
    let mut dns_servers = [Ipv4Address::ZERO; MAX_DNS_SERVERS];
    let mut dns_count = 0usize;
    for index in 0..handle_count {
        let handle: *mut c_void = core::ptr::read((handles as *mut *mut c_void).add(index));
        let mut config2_ptr: *mut c_void = core::ptr::null_mut();
        if (boot_services.handle_protocol())(handle, &IP4_CONFIG2_PROTOCOL_GUID, &mut config2_ptr)
            != EFI_SUCCESS
            || config2_ptr.is_null()
        {
            continue;
        }
        let config2 = &mut *(config2_ptr as *mut Ip4Config2Protocol);
        let mut size = 0usize;
        if (config2.get_data)(
            config2,
            IP4_CONFIG2_INTERFACE_INFO,
            &mut size,
            core::ptr::null_mut(),
        ) != EFI_BUFFER_TOO_SMALL
            || size == 0
        {
            continue;
        }
        let mut raw: *mut c_void = core::ptr::null_mut();
        if (boot_services.allocate_pool())(MemoryType::BootServicesData, size, &mut raw)
            != EFI_SUCCESS
            || raw.is_null()
        {
            continue;
        }
        let info = raw as *mut Ip4Config2InterfaceInfo;
        if (config2.get_data)(config2, IP4_CONFIG2_INTERFACE_INFO, &mut size, raw) != EFI_SUCCESS {
            (boot_services.free_pool())(raw);
            continue;
        }
        if (*info).station_address.bytes == [0, 0, 0, 0] {
            (boot_services.free_pool())(raw);
            continue;
        }

        let mut gateway_size = 4usize;
        if (config2.get_data)(
            config2,
            IP4_CONFIG2_GATEWAY,
            &mut gateway_size,
            (&raw mut gateway) as *mut c_void,
        ) != EFI_SUCCESS
        {
            gateway = Ipv4Address::ZERO;
        }

        let mut dns_size = 0usize;
        if (config2.get_data)(
            config2,
            IP4_CONFIG2_DNS_SERVER,
            &mut dns_size,
            core::ptr::null_mut(),
        ) == EFI_BUFFER_TOO_SMALL
            && dns_size >= 4
        {
            let mut raw_dns: *mut c_void = core::ptr::null_mut();
            if (boot_services.allocate_pool())(MemoryType::BootServicesData, dns_size, &mut raw_dns)
                == EFI_SUCCESS
                && !raw_dns.is_null()
            {
                if (config2.get_data)(config2, IP4_CONFIG2_DNS_SERVER, &mut dns_size, raw_dns)
                    == EFI_SUCCESS
                {
                    let entries = raw_dns as *const Ipv4Address;
                    let total = dns_size / 4;
                    for entry in 0..total.min(MAX_DNS_SERVERS) {
                        dns_servers[dns_count] = *entries.add(entry);
                        dns_count += 1;
                    }
                }
                (boot_services.free_pool())(raw_dns);
            }
        }

        raw_info = raw;
        break;
    }
    (boot_services.free_pool())(handles);
    if raw_info.is_null() {
        return Err("firmware has no IPv4 address; DHCP4 is the only option");
    }
    let info = &*(raw_info as *const Ip4Config2InterfaceInfo);

    let snapshot = Lease {
        client: info.station_address,
        subnet: info.subnet_mask,
        router: gateway,
        dns_servers,
        dns_server_count: dns_count,
        active: true,
    };
    (boot_services.free_pool())(raw_info);
    (&raw mut DHCP_LEASE).write(snapshot);
    Ok(lease().expect("lease just written"))
}

/// Push the DHCP4-issued address and default route into the firmware IPv4
/// configuration; off-link TCP traffic has no route without them.
unsafe fn install_ip4_config(
    boot_services: &mut BootServices,
    client: Ipv4Address,
    subnet: Ipv4Address,
    router: Ipv4Address,
    dns_servers: &[Ipv4Address],
) {
    let mut handle_count = 0usize;
    let mut handles: *mut c_void = core::ptr::null_mut();
    let status = (boot_services.locate_handle_buffer())(
        2,
        &IP4_CONFIG2_PROTOCOL_GUID,
        core::ptr::null_mut(),
        &mut handle_count,
        &mut handles,
    );
    if status != EFI_SUCCESS || handles.is_null() || handle_count == 0 {
        return;
    }
    for index in 0..handle_count {
        let handle: *mut c_void = core::ptr::read((handles as *mut *mut c_void).add(index));
        let mut config_ptr: *mut c_void = core::ptr::null_mut();
        if (boot_services.handle_protocol())(handle, &IP4_CONFIG2_PROTOCOL_GUID, &mut config_ptr)
            != EFI_SUCCESS
            || config_ptr.is_null()
        {
            continue;
        }
        let config = &mut *(config_ptr as *mut Ip4Config2Protocol);
        let mut policy = IP4_CONFIG2_POLICY_STATIC;
        (config.set_data)(
            config,
            IP4_CONFIG2_POLICY,
            size_of::<u32>(),
            (&raw mut policy).cast(),
        );
        let mut manual = Ip4Config2ManualAddress {
            address: client,
            subnet_mask: subnet,
        };
        (config.set_data)(
            config,
            IP4_CONFIG2_MANUAL_ADDRESS,
            size_of::<Ip4Config2ManualAddress>(),
            (&raw mut manual).cast(),
        );
        if router.bytes != [0, 0, 0, 0] {
            let mut gateway = router;
            (config.set_data)(
                config,
                IP4_CONFIG2_GATEWAY,
                size_of::<Ipv4Address>(),
                (&raw mut gateway).cast(),
            );
        }
        if !dns_servers.is_empty() {
            (config.set_data)(
                config,
                IP4_CONFIG2_DNS_SERVER,
                size_of_val(dns_servers),
                dns_servers.as_ptr().cast_mut().cast(),
            );
        }
        break;
    }
    (boot_services.free_pool())(handles);
}

/// Obtain (or reuse) a DHCPv4 lease; waits up to 20 seconds.
pub fn dhcp_acquire() -> Result<&'static Lease, &'static str> {
    if !live() {
        return Err("live UEFI mode is required");
    }
    if let Some(existing) = lease() {
        return Ok(existing);
    }
    unsafe {
        let Some(boot_services) = crate::uefi::boot_services() else {
            return Err("boot services unavailable");
        };
        let mut handle_count = 0usize;
        let mut sb_handles: *mut c_void = core::ptr::null_mut();
        let located = (boot_services.locate_handle_buffer())(
            2,
            &DHCP4_SERVICE_BINDING_GUID,
            core::ptr::null_mut(),
            &mut handle_count,
            &mut sb_handles,
        );
        let mut message: &'static str = "DHCP4 service binding unavailable";
        if located == EFI_SUCCESS && !sb_handles.is_null() && handle_count > 0 {
            message = "DHCP lease timed out";
            for index in 0..handle_count {
                let binding: *mut c_void =
                    core::ptr::read((sb_handles as *mut *mut c_void).add(index));
                match dhcp_via_service(boot_services, binding) {
                    Ok(()) => {
                        message = "";
                        break;
                    }
                    Err(error) => message = error,
                }
            }
            (boot_services.free_pool())(sb_handles);
        }
        if message.is_empty() {
            return Ok(lease().expect("lease just written"));
        }
        match firmware_lease(boot_services) {
            Ok(firmware) => Ok(firmware),
            Err(firmware_message) => {
                console::write(b"dhcp: firmware lease: ");
                console::write(firmware_message.as_bytes());
                console::write(b"\r\n");
                Err(message)
            }
        }
    }
}

/// Run the DHCP4 acquisition flow on one service binding; writes the
/// lease on success.
unsafe fn dhcp_via_service(
    boot_services: &mut BootServices,
    binding: *mut c_void,
) -> Result<(), &'static str> {
    let mut binding_ptr: *mut c_void = core::ptr::null_mut();
    if (boot_services.handle_protocol())(binding, &DHCP4_SERVICE_BINDING_GUID, &mut binding_ptr)
        != EFI_SUCCESS
        || binding_ptr.is_null()
    {
        return Err("DHCP4 service binding unavailable");
    }
    let binding_ptr = binding_ptr as *mut ServiceBinding;
    let mut child: *mut c_void = core::ptr::null_mut();
    if ((*binding_ptr).create_child)(binding_ptr, &mut child) != EFI_SUCCESS || child.is_null() {
        return Err("DHCP4 child creation failed");
    }
    let release_child = |binding_ptr: *mut ServiceBinding, child: *mut c_void| {
        ((*binding_ptr).destroy_child)(binding_ptr, child);
    };
    let mut protocol: *mut c_void = core::ptr::null_mut();
    if (boot_services.handle_protocol())(child, &DHCP4_PROTOCOL_GUID, &mut protocol) != EFI_SUCCESS
        || protocol.is_null()
    {
        release_child(binding_ptr, child);
        return Err("DHCP4 protocol unavailable");
    }
    let dhcp = &mut *(protocol as *mut Dhcp4Protocol);
    let mut config: Dhcp4ConfigData = core::mem::zeroed();
    if (dhcp.configure)(dhcp, &mut config) != EFI_SUCCESS {
        release_child(binding_ptr, child);
        return Err("DHCP4 configure failed");
    }
    let completion = create_signal_event(boot_services);
    if completion.is_null() {
        release_child(binding_ptr, child);
        return Err("event creation failed");
    }
    if (dhcp.start)(dhcp, completion) != EFI_SUCCESS {
        (boot_services.close_event())(completion);
        release_child(binding_ptr, child);
        return Err("DHCP4 start failed");
    }
    let bound = wait_for_single_event(boot_services, completion, 20_000);
    let mut mode: Dhcp4ModeData = core::mem::zeroed();
    (dhcp.get_mode_data)(dhcp, &mut mode);
    (boot_services.close_event())(completion);
    if !bound || mode.state != DHCP4_STATE_BOUND || mode.client_address.bytes == [0, 0, 0, 0] {
        release_child(binding_ptr, child);
        return Err("DHCP lease timed out");
    }
    let mut dns_servers = [Ipv4Address::ZERO; MAX_DNS_SERVERS];
    let dns_server_count = dhcp_dns_servers(mode.reply_packet, &mut dns_servers);
    (&raw mut DHCP_LEASE).write(Lease {
        client: mode.client_address,
        subnet: mode.subnet_mask,
        router: mode.router_address,
        dns_servers,
        dns_server_count,
        active: true,
    });
    install_ip4_config(
        boot_services,
        mode.client_address,
        mode.subnet_mask,
        mode.router_address,
        &dns_servers[..dns_server_count],
    );
    release_child(binding_ptr, child);
    Ok(())
}

fn print_ipv4(prefix: &[u8], address: &Ipv4Address) {
    let mut buffer = [0u8; 16];
    let length = address.write(&mut buffer);
    console::write(prefix);
    console::write(&buffer[..length]);
    console::write(b"\r\n");
}

/// Shell entry for `dhcp`: acquire a lease and print it.
pub fn dhcp_command() -> i64 {
    match dhcp_acquire() {
        Ok(lease) => {
            console::write(b"dhcp: lease acquired\r\n");
            print_ipv4(b"dhcp: client address: ", &lease.client);
            print_ipv4(b"dhcp: subnet mask:     ", &lease.subnet);
            print_ipv4(b"dhcp: router:          ", &lease.router);
            for server in lease.dns_servers.iter().take(lease.dns_server_count) {
                print_ipv4(b"dhcp: dns server:      ", server);
            }
            0
        }
        Err(message) => {
            console::write(b"dhcp: ");
            console::write(message.as_bytes());
            console::write(b"\r\n");
            1
        }
    }
}

/// Parse a dotted-quad IPv4 literal; none when `name` is not one.
pub fn parse_ipv4(name: &[u8]) -> Option<Ipv4Address> {
    let mut bytes = [0u8; 4];
    let mut octet = 0u16;
    let mut digits = 0usize;
    let mut count = 0usize;
    for &byte in name {
        if byte == b'.' {
            if digits == 0 || octet > 255 || count == 3 {
                return None;
            }
            bytes[count] = octet as u8;
            count += 1;
            octet = 0;
            digits = 0;
        } else if byte.is_ascii_digit() {
            if digits == 3 {
                return None;
            }
            octet = octet * 10 + u16::from(byte - b'0');
            digits += 1;
        } else {
            return None;
        }
    }
    if digits == 0 || octet > 255 || count != 3 {
        return None;
    }
    bytes[3] = octet as u8;
    Some(Ipv4Address { bytes })
}

/// Resolve a host name through DNS4; dotted-quad literals bypass DNS.
pub fn resolve_host(name: &[u8]) -> Result<Ipv4Address, &'static str> {
    if !live() {
        return Err("live UEFI mode is required");
    }
    if let Some(address) = parse_ipv4(name) {
        return Ok(address);
    }
    if name.is_empty() || name.len() > 253 {
        return Err("invalid hostname");
    }
    let Some(lease_snapshot) = lease() else {
        return Err("no IP lease; DHCP must run first");
    };
    let lease_snapshot = *lease_snapshot;
    unsafe {
        let Some(boot_services) = crate::uefi::boot_services() else {
            return Err("boot services unavailable");
        };
        let binding_ptr =
            locate_protocol(boot_services, &DNS4_SERVICE_BINDING_GUID) as *mut ServiceBinding;
        if binding_ptr.is_null() {
            return Err("DNS4 service binding unavailable");
        }
        let mut child: *mut c_void = core::ptr::null_mut();
        if ((*binding_ptr).create_child)(binding_ptr, &mut child) != EFI_SUCCESS || child.is_null()
        {
            return Err("DNS4 child creation failed");
        }
        let mut protocol: *mut c_void = core::ptr::null_mut();
        if (boot_services.handle_protocol())(child, &DNS4_PROTOCOL_GUID, &mut protocol)
            != EFI_SUCCESS
            || protocol.is_null()
        {
            ((*binding_ptr).destroy_child)(binding_ptr, child);
            return Err("DNS4 protocol unavailable");
        }
        let dns = &mut *(protocol as *mut Dns4Protocol);
        let mut server_list = lease_snapshot.dns_servers;
        let mut config: Dns4ConfigData = core::mem::zeroed();
        if lease_snapshot.dns_server_count == 0 {
            config.use_default_setting = true;
        } else {
            config.dns_server_list_count = lease_snapshot.dns_server_count;
            config.dns_server_list = server_list.as_mut_ptr();
            config.use_default_setting = false;
        }
        config.enable_dns_cache = false;
        config.protocol = 17; // UDP
        config.station_ip = lease_snapshot.client;
        config.subnet_mask = lease_snapshot.subnet;
        config.retry_count = 4;
        config.retry_interval = 4;
        if (dns.configure)(dns, &mut config) != EFI_SUCCESS {
            ((*binding_ptr).destroy_child)(binding_ptr, child);
            return Err("DNS4 configure failed");
        }
        let mut wide = [0u16; 256];
        for (index, byte) in name.iter().enumerate() {
            wide[index] = u16::from(*byte);
        }
        let completion = create_signal_event(boot_services);
        if completion.is_null() {
            ((*binding_ptr).destroy_child)(binding_ptr, child);
            return Err("event creation failed");
        }
        let mut token = Dns4CompletionToken {
            event: completion,
            status: 0,
            retry_count: 0,
            retry_interval: 0,
            rsp_data: core::ptr::null_mut(),
        };
        let queued = (dns.host_name_to_ip)(dns, wide.as_ptr(), &mut token);
        let mut result = Err("DNS lookup failed");
        if queued != EFI_SUCCESS {
            result = Err(status_message(queued));
        } else if wait_for_single_event(boot_services, completion, 30_000) {
            if token.status == EFI_SUCCESS && !token.rsp_data.is_null() {
                let data = &*token.rsp_data;
                if data.ip_count > 0 && !data.ip_list.is_null() {
                    result = Ok(Ipv4Address {
                        bytes: (*data.ip_list).bytes,
                    });
                } else {
                    result = Err("DNS returned no addresses");
                }
            } else if token.status == EFI_TIMEOUT {
                result = Err("DNS query timed out");
            } else if token.status == EFI_NOT_FOUND {
                result = Err("host not found");
            }
        } else {
            result = Err("DNS lookup timed out");
        }
        if !token.rsp_data.is_null() {
            let data = &*token.rsp_data;
            if !data.ip_list.is_null() {
                (boot_services.free_pool())(data.ip_list.cast());
            }
            (boot_services.free_pool())(token.rsp_data.cast());
        }
        (boot_services.close_event())(completion);
        ((*binding_ptr).destroy_child)(binding_ptr, child);
        result
    }
}

// --- TCP4 client stream ---

/// A connected TCP4 socket in live UEFI mode.
pub struct TcpStream {
    binding: *mut ServiceBinding,
    child: *mut c_void,
    protocol: *mut Tcp4Protocol,
    io_event: *mut c_void,
    closed: bool,
}

impl TcpStream {
    /// Actively connect to `remote:port`; waits up to 15 seconds.
    pub fn connect(remote: Ipv4Address, remote_port: u16) -> Result<TcpStream, &'static str> {
        if !live() {
            return Err("live UEFI mode is required");
        }
        let Some(lease_snapshot) = lease() else {
            return Err("no IP lease; DHCP must run first");
        };
        let lease_snapshot = *lease_snapshot;
        unsafe {
            let Some(boot_services) = crate::uefi::boot_services() else {
                return Err("boot services unavailable");
            };
            let binding_ptr =
                locate_protocol(boot_services, &TCP4_SERVICE_BINDING_GUID) as *mut ServiceBinding;
            if binding_ptr.is_null() {
                return Err("TCP4 service binding unavailable");
            }
            let mut child: *mut c_void = core::ptr::null_mut();
            if ((*binding_ptr).create_child)(binding_ptr, &mut child) != EFI_SUCCESS
                || child.is_null()
            {
                return Err("TCP4 child creation failed");
            }
            let mut protocol: *mut c_void = core::ptr::null_mut();
            if (boot_services.handle_protocol())(child, &TCP4_PROTOCOL_GUID, &mut protocol)
                != EFI_SUCCESS
                || protocol.is_null()
            {
                ((*binding_ptr).destroy_child)(binding_ptr, child);
                return Err("TCP4 protocol unavailable");
            }
            let tcp = &mut *(protocol as *mut Tcp4Protocol);
            let failure = |binding_ptr: *mut ServiceBinding,
                           child: *mut c_void,
                           protocol: *mut c_void,
                           message: &'static str|
             -> &'static str {
                if !protocol.is_null() {
                    let tcp = &mut *(protocol as *mut Tcp4Protocol);
                    (tcp.configure)(tcp, core::ptr::null_mut());
                }
                ((*binding_ptr).destroy_child)(binding_ptr, child);
                message
            };
            let mut config: Tcp4ConfigData = core::mem::zeroed();
            config.time_to_live = 64;
            config.access_point.use_default_address = false;
            config.access_point.station_address = lease_snapshot.client;
            config.access_point.subnet_mask = lease_snapshot.subnet;
            config.access_point.station_port = 0;
            config.access_point.remote_address = remote;
            config.access_point.remote_port = remote_port;
            config.access_point.active_flag = true;
            if (tcp.configure)(tcp, &mut config) != EFI_SUCCESS {
                return Err(failure(
                    binding_ptr,
                    child,
                    protocol,
                    "TCP4 configure failed",
                ));
            }
            let completion = create_signal_event(boot_services);
            if completion.is_null() {
                return Err(failure(
                    binding_ptr,
                    child,
                    protocol,
                    "event creation failed",
                ));
            }
            let mut connect_token = Tcp4ConnectionToken {
                completion_token: Tcp4CompletionToken {
                    event: completion,
                    status: 0,
                },
            };
            let queued = (tcp.connect)(tcp, &mut connect_token);
            if queued != EFI_SUCCESS {
                (boot_services.close_event())(completion);
                return Err(match queued {
                    EFI_CONNECTION_REFUSED => "connection refused",
                    _ => "TCP4 connect failed",
                });
            }
            let established = wait_for_single_event(boot_services, completion, 15_000);
            let outcome = connect_token.completion_token.status;
            (boot_services.close_event())(completion);
            if !established {
                return Err(failure(
                    binding_ptr,
                    child,
                    protocol,
                    "connection timed out",
                ));
            }
            if outcome != EFI_SUCCESS {
                let message = match outcome {
                    EFI_CONNECTION_REFUSED => "connection refused",
                    EFI_CONNECTION_RESET => "connection reset",
                    _ => status_message(outcome),
                };
                return Err(failure(binding_ptr, child, protocol, message));
            }
            let io_event = create_signal_event(boot_services);
            if io_event.is_null() {
                return Err(failure(
                    binding_ptr,
                    child,
                    protocol,
                    "event creation failed",
                ));
            }
            Ok(TcpStream {
                binding: binding_ptr,
                child,
                protocol: protocol.cast(),
                io_event,
                closed: false,
            })
        }
    }

    /// True once the peer has closed (or reset) the connection.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Queue `data` for transmission; waits up to 30 seconds for completion.
    pub fn send(&mut self, data: &[u8]) -> Result<(), &'static str> {
        if self.closed {
            return Err("connection closed");
        }
        if data.is_empty() {
            return Ok(());
        }
        unsafe {
            let Some(boot_services) = crate::uefi::boot_services() else {
                return Err("boot services unavailable");
            };
            let tcp = &mut *self.protocol;
            let mut transmit = Tcp4TransmitData {
                push: true,
                urgent: false,
                data_length: data.len() as u32,
                fragment_count: 1,
                fragment_table: [Tcp4FragmentData {
                    fragment_length: data.len() as u32,
                    fragment_buffer: data.as_ptr() as *mut c_void,
                }],
            };
            let mut token = Tcp4IoToken {
                completion_token: Tcp4CompletionToken {
                    event: self.io_event,
                    status: 0,
                },
                packet: Tcp4IoPacket {
                    tx_data: &mut transmit,
                },
            };
            if (tcp.transmit)(tcp, &mut token) != EFI_SUCCESS {
                return Err("TCP4 transmit failed");
            }
            let sent = wait_for_single_event(boot_services, self.io_event, 30_000);
            let outcome = token.completion_token.status;
            if sent && outcome == EFI_SUCCESS {
                return Ok(());
            }
            if outcome == EFI_CONNECTION_RESET {
                self.closed = true;
            }
            Err(if sent {
                status_message(outcome)
            } else {
                "transmit timed out"
            })
        }
    }

    /// Wait up to `timeout_ms` for data; Ok(0) on timeout or orderly EOF.
    pub fn receive(&mut self, buffer: &mut [u8], timeout_ms: u64) -> Result<usize, &'static str> {
        if self.closed || buffer.is_empty() {
            return Ok(0);
        }
        unsafe {
            let Some(boot_services) = crate::uefi::boot_services() else {
                return Err("boot services unavailable");
            };
            let tcp = &mut *self.protocol;
            let mut received = Tcp4ReceiveData {
                urgent_flag: false,
                data_length: buffer.len() as u32,
                fragment_count: 1,
                fragment_table: [Tcp4FragmentData {
                    fragment_length: buffer.len() as u32,
                    fragment_buffer: buffer.as_mut_ptr().cast(),
                }],
            };
            let mut token = Tcp4IoToken {
                completion_token: Tcp4CompletionToken {
                    event: self.io_event,
                    status: 0,
                },
                packet: Tcp4IoPacket {
                    rx_data: &mut received,
                },
            };
            let queued = (tcp.receive)(tcp, &mut token);
            if queued == EFI_CONNECTION_FIN {
                self.closed = true;
                return Ok(0);
            }
            if queued != EFI_SUCCESS {
                return Err(status_message(queued));
            }
            let signaled = wait_for_single_event(boot_services, self.io_event, timeout_ms);
            if !signaled {
                // Nothing arrived in time; cancel the queued request. If it
                // had actually completed, drain that completion instead.
                (tcp.cancel)(tcp, &mut token.completion_token);
                let aborted = wait_for_single_event(boot_services, self.io_event, 2_000);
                if aborted && token.completion_token.status == EFI_ABORTED {
                    return Ok(0);
                }
                if !aborted {
                    return Ok(0);
                }
            }
            match token.completion_token.status {
                EFI_SUCCESS => {
                    // Our descriptor offers a single fragment; ignore any
                    // larger fragment count the driver might report.
                    let total = if received.fragment_count > 0 {
                        received.fragment_table[0].fragment_length as usize
                    } else {
                        0
                    };
                    Ok(total)
                }
                EFI_CONNECTION_FIN => {
                    self.closed = true;
                    Ok(0)
                }
                EFI_CONNECTION_RESET | EFI_ABORTED => {
                    self.closed = true;
                    Err(status_message(token.completion_token.status))
                }
                _ => Err(status_message(token.completion_token.status)),
            }
        }
    }

    /// Gracefully close (up to 5 seconds) and release the TCP4 child.
    pub fn close(mut self) {
        self.closed = true;
        unsafe {
            let Some(boot_services) = crate::uefi::boot_services() else {
                return;
            };
            let tcp = &mut *self.protocol;
            let mut close_token = Tcp4CloseToken {
                completion_token: Tcp4CompletionToken {
                    event: self.io_event,
                    status: 0,
                },
                abort_on_close: false,
            };
            if (tcp.close)(tcp, &mut close_token) == EFI_SUCCESS {
                let _ = wait_for_single_event(boot_services, self.io_event, 5_000);
            }
            (tcp.configure)(tcp, core::ptr::null_mut());
            ((*self.binding).destroy_child)(self.binding, self.child);
            (boot_services.close_event())(self.io_event);
        }
    }
}
