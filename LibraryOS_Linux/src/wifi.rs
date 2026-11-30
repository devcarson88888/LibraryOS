use core::ffi::c_void;

use crate::console;
use crate::uefi::{
    BootServices, ConnectNetworkData, ConnectNetworkResultCode, ConnectNetworkToken,
    DisconnectNetworkToken, EfiStatus, GetNetworksData, GetNetworksResult, GetNetworksToken,
    IeeeBssType, IeeeNetwork, IeeeSsid, NetworkDescription, WirelessMacConnectionIIProtocol,
    EFI_DEVICE_ERROR, EFI_NOT_FOUND, EFI_NOT_READY, EFI_SUCCESS, EFI_TIMEOUT, EVT_NOTIFY_SIGNAL,
    TIMER_RELATIVE, TPL_CALLBACK, WIRELESS_MAC_CONNECTION_II_PROTOCOL_GUID,
};

const WAIT_100NS: u64 = 20_000_000;
const DEINIT_MAX_TIMEOUTS: usize = 3;
const EMPTY_SSID: IeeeSsid = IeeeSsid {
    length: 0,
    bytes: [0; 32],
};
const EMPTY_NETWORK: IeeeNetwork = IeeeNetwork {
    bss_type: IeeeBssType::Infrastructure,
    ssid: EMPTY_SSID,
    akm_suite: core::ptr::null(),
    cipher_suite: core::ptr::null(),
};

#[derive(Clone, Copy)]
struct Context {
    boot_services: *mut BootServices,
    protocol: *mut WirelessMacConnectionIIProtocol,
}

static mut CONTEXT: Option<Context> = None;
static mut CONNECTED: bool = false;

// Firmware owns these tokens until their event is signaled.
static mut SCAN_DATA: GetNetworksData = GetNetworksData {
    ssid_count: 0,
    ssid_list: [EMPTY_SSID; 1],
};
static mut SCAN_TOKEN: GetNetworksToken = GetNetworksToken {
    event: core::ptr::null_mut(),
    status: EFI_SUCCESS,
    data: core::ptr::null_mut(),
    result: core::ptr::null_mut(),
};
static mut SCAN_PENDING: bool = false;

static mut CONNECT_NETWORK: IeeeNetwork = EMPTY_NETWORK;
static mut CONNECT_DATA: ConnectNetworkData = ConnectNetworkData {
    network: core::ptr::null(),
    failure_timeout: 10,
};
static mut CONNECT_TOKEN: ConnectNetworkToken = ConnectNetworkToken {
    event: core::ptr::null_mut(),
    status: EFI_SUCCESS,
    data: core::ptr::null_mut(),
    result_code: ConnectNetworkResultCode::Unspecified,
};
static mut CONNECT_RESULT_POOL: *mut GetNetworksResult = core::ptr::null_mut();
static mut CONNECT_PENDING: bool = false;

static mut DISCONNECT_TOKEN: DisconnectNetworkToken = DisconnectNetworkToken {
    event: core::ptr::null_mut(),
    status: EFI_SUCCESS,
};
static mut DISCONNECT_PENDING: bool = false;

pub unsafe fn init(boot_services: *mut BootServices) {
    let mut protocol: *mut c_void = core::ptr::null_mut();
    let status = ((*boot_services).locate_protocol())(
        &WIRELESS_MAC_CONNECTION_II_PROTOCOL_GUID,
        core::ptr::null_mut(),
        &mut protocol,
    );
    CONTEXT = if status == EFI_SUCCESS && !protocol.is_null() {
        Some(Context {
            boot_services,
            protocol: protocol.cast(),
        })
    } else {
        None
    };
}

pub fn deinit() -> bool {
    let Some(context) = context() else {
        return true;
    };
    unsafe {
        let mut timeouts = 0usize;
        while SCAN_PENDING {
            let status = wait_for_event(&mut *context.boot_services, SCAN_TOKEN.event);
            if status == EFI_TIMEOUT {
                timeouts += 1;
                if timeouts >= DEINIT_MAX_TIMEOUTS {
                    return false;
                }
                console::write(b"wifi: waiting for the firmware scan to finish\r\n");
                continue;
            }
            if status != EFI_SUCCESS {
                return false;
            }
            let _ = ((*context.boot_services).close_event())(SCAN_TOKEN.event);
            SCAN_PENDING = false;
            if !SCAN_TOKEN.result.is_null() {
                free_pool(context, SCAN_TOKEN.result.cast());
                SCAN_TOKEN.result = core::ptr::null_mut();
            }
        }
        while CONNECT_PENDING {
            let status = wait_for_event(&mut *context.boot_services, CONNECT_TOKEN.event);
            if status == EFI_TIMEOUT {
                timeouts += 1;
                if timeouts >= DEINIT_MAX_TIMEOUTS {
                    return false;
                }
                console::write(b"wifi: waiting for the firmware connection to finish\r\n");
                continue;
            }
            if status != EFI_SUCCESS {
                return false;
            }
            let _ = ((*context.boot_services).close_event())(CONNECT_TOKEN.event);
            CONNECT_PENDING = false;
            if !CONNECT_RESULT_POOL.is_null() {
                free_pool(context, CONNECT_RESULT_POOL.cast());
                CONNECT_RESULT_POOL = core::ptr::null_mut();
            }
        }
        while DISCONNECT_PENDING {
            let status = wait_for_event(&mut *context.boot_services, DISCONNECT_TOKEN.event);
            if status == EFI_TIMEOUT {
                timeouts += 1;
                if timeouts >= DEINIT_MAX_TIMEOUTS {
                    return false;
                }
                console::write(b"wifi: waiting for the firmware disconnect to finish\r\n");
                continue;
            }
            if status != EFI_SUCCESS {
                return false;
            }
            let _ = ((*context.boot_services).close_event())(DISCONNECT_TOKEN.event);
            DISCONNECT_PENDING = false;
        }
    }
    unsafe { CONTEXT = None };
    true
}

pub fn status() -> i64 {
    if context().is_none() {
        console::write(b"wifi: UEFI WiFi2 protocol is not available on this machine\r\n");
        return 1;
    }
    console::write(b"wifi: UEFI WiFi2 adapter available\r\n");
    console::write(if unsafe { CONNECTED } {
        b"wifi: last reported state: connected\r\n"
    } else {
        b"wifi: last reported state: disconnected\r\n"
    });
    console::write(b"wifi: secured networks use credentials managed by UEFI firmware\r\n");
    0
}

pub fn scan() -> i64 {
    let Some(context) = context() else {
        return unavailable();
    };
    unsafe {
        if let Err(message) = ensure_idle(context) {
            console::write(b"wifi: ");
            console::write(message.as_bytes());
            console::write(b"\r\n");
            return 1;
        }
        let (result, count) = match get_networks(context) {
            Ok(result) => result,
            Err(message) => {
                console::write(b"wifi: scan failed: ");
                console::write(message.as_bytes());
                console::write(b"\r\n");
                return 1;
            }
        };
        if count == 0 {
            console::write(b"wifi: no wireless networks found\r\n");
        } else {
            console::write(b"WiFi networks:\r\n");
            let descriptions = core::slice::from_raw_parts((*result).descriptions.as_ptr(), count);
            for (index, description) in descriptions.iter().enumerate() {
                console::write_number(index as u64);
                console::write(b"  ");
                print_ssid(&description.network.ssid);
                console::write(b"  quality=");
                console::write_number(u64::from(description.quality));
                console::write(b"%  ");
                console::write(if is_secured(&description.network) {
                    b"secured"
                } else {
                    b"open"
                });
                console::write(b"\r\n");
            }
        }
        free_pool(context, result.cast());
    }
    0
}

pub fn connect(ssid: &[u8]) -> i64 {
    if ssid.is_empty() || ssid.len() > 32 {
        console::write(b"wifi: SSID must contain 1 to 32 bytes\r\n");
        return 2;
    }
    let Some(context) = context() else {
        return unavailable();
    };
    unsafe {
        if let Err(message) = ensure_idle(context) {
            console::write(b"wifi: ");
            console::write(message.as_bytes());
            console::write(b"\r\n");
            return 1;
        }
        let (result, count) = match get_networks(context) {
            Ok(result) => result,
            Err(message) => {
                console::write(b"wifi: scan before connect failed: ");
                console::write(message.as_bytes());
                console::write(b"\r\n");
                return 1;
            }
        };
        let descriptions = if count == 0 {
            &[]
        } else {
            core::slice::from_raw_parts((*result).descriptions.as_ptr(), count)
        };
        let selected = select_network(descriptions, ssid);
        let Some(selected) = selected else {
            free_pool(context, result.cast());
            console::write(b"wifi: network not found\r\n");
            return 1;
        };
        if is_secured(&selected.network) {
            console::write(
                b"wifi: secured network; using a connection profile already configured in UEFI\r\n",
            );
        }
        CONNECT_NETWORK = selected.network;
        CONNECT_DATA = ConnectNetworkData {
            network: core::ptr::addr_of!(CONNECT_NETWORK),
            failure_timeout: 10,
        };
        let status = connect_network(context);
        if CONNECT_PENDING {
            CONNECT_RESULT_POOL = result;
        } else {
            free_pool(context, result.cast());
        }
        let result_code = status.1;
        if status.0 != EFI_SUCCESS {
            print_status(b"connect", status.0);
            return 1;
        }
        if result_code != ConnectNetworkResultCode::Success {
            CONNECTED = false;
            console::write(b"wifi: firmware refused or failed the connection\r\n");
            return 1;
        }
        CONNECTED = true;
        console::write(b"wifi: wireless association succeeded\r\n");
        console::write(
            b"wifi: IP configuration and internet access are handled by UEFI network drivers\r\n",
        );
    }
    0
}

pub fn disconnect() -> i64 {
    let Some(context) = context() else {
        return unavailable();
    };
    unsafe {
        if let Err(message) = ensure_idle(context) {
            console::write(b"wifi: ");
            console::write(message.as_bytes());
            console::write(b"\r\n");
            return 1;
        }
        let status = disconnect_network(context);
        if status != EFI_SUCCESS {
            if status == EFI_NOT_FOUND {
                CONNECTED = false;
                console::write(b"wifi: already disconnected\r\n");
                return 0;
            }
            print_status(b"disconnect", status);
            return 1;
        }
        CONNECTED = false;
        console::write(b"wifi: disconnected\r\n");
    }
    0
}

fn context() -> Option<Context> {
    unsafe { (&raw const CONTEXT).read() }
}

fn unavailable() -> i64 {
    console::write(b"wifi: available only in live UEFI mode with a WiFi2 adapter\r\n");
    1
}

unsafe fn ensure_idle(context: Context) -> Result<(), &'static str> {
    reap_scan(context)?;
    reap_connect(context)?;
    reap_disconnect(context)?;
    Ok(())
}

unsafe fn reap_scan(context: Context) -> Result<(), &'static str> {
    if !SCAN_PENDING {
        return Ok(());
    }
    let boot_services = &mut *context.boot_services;
    match (boot_services.check_event())(SCAN_TOKEN.event) {
        EFI_SUCCESS => {
            let _ = (boot_services.close_event())(SCAN_TOKEN.event);
            SCAN_PENDING = false;
            if !SCAN_TOKEN.result.is_null() {
                free_pool(context, SCAN_TOKEN.result.cast());
                SCAN_TOKEN.result = core::ptr::null_mut();
            }
            Ok(())
        }
        EFI_NOT_READY => Err("a WiFi operation is still running"),
        _ => Err("cannot check WiFi operation status"),
    }
}

unsafe fn reap_connect(context: Context) -> Result<(), &'static str> {
    if !CONNECT_PENDING {
        return Ok(());
    }
    let boot_services = &mut *context.boot_services;
    match (boot_services.check_event())(CONNECT_TOKEN.event) {
        EFI_SUCCESS => {
            let _ = (boot_services.close_event())(CONNECT_TOKEN.event);
            CONNECT_PENDING = false;
            if CONNECT_TOKEN.status == EFI_SUCCESS
                && CONNECT_TOKEN.result_code == ConnectNetworkResultCode::Success
            {
                CONNECTED = true;
            }
            if !CONNECT_RESULT_POOL.is_null() {
                free_pool(context, CONNECT_RESULT_POOL.cast());
                CONNECT_RESULT_POOL = core::ptr::null_mut();
            }
            Ok(())
        }
        EFI_NOT_READY => Err("a WiFi operation is still running"),
        _ => Err("cannot check WiFi operation status"),
    }
}

unsafe fn reap_disconnect(context: Context) -> Result<(), &'static str> {
    if !DISCONNECT_PENDING {
        return Ok(());
    }
    let boot_services = &mut *context.boot_services;
    match (boot_services.check_event())(DISCONNECT_TOKEN.event) {
        EFI_SUCCESS => {
            let _ = (boot_services.close_event())(DISCONNECT_TOKEN.event);
            DISCONNECT_PENDING = false;
            if DISCONNECT_TOKEN.status == EFI_SUCCESS || DISCONNECT_TOKEN.status == EFI_NOT_FOUND {
                CONNECTED = false;
            }
            Ok(())
        }
        EFI_NOT_READY => Err("a WiFi operation is still running"),
        _ => Err("cannot check WiFi operation status"),
    }
}

unsafe fn get_networks(context: Context) -> Result<(*mut GetNetworksResult, usize), &'static str> {
    let boot_services = &mut *context.boot_services;
    let event = create_event(boot_services)?;
    SCAN_DATA = GetNetworksData {
        ssid_count: 0,
        ssid_list: [EMPTY_SSID; 1],
    };
    SCAN_TOKEN = GetNetworksToken {
        event,
        status: EFI_SUCCESS,
        data: &raw mut SCAN_DATA,
        result: core::ptr::null_mut(),
    };
    let status = ((*context.protocol).get_networks)(context.protocol, &raw mut SCAN_TOKEN);
    if status != EFI_SUCCESS {
        let _ = (boot_services.close_event())(event);
        return Err("firmware did not start the scan");
    }
    SCAN_PENDING = true;
    let wait_status = wait_for_event(boot_services, event);
    if wait_status != EFI_SUCCESS {
        return Err(if wait_status == EFI_TIMEOUT {
            "scan timed out"
        } else {
            "firmware event wait failed"
        });
    }
    let _ = (boot_services.close_event())(event);
    SCAN_PENDING = false;
    if SCAN_TOKEN.status == EFI_NOT_FOUND {
        return Ok((core::ptr::null_mut(), 0));
    }
    if SCAN_TOKEN.status != EFI_SUCCESS {
        if !SCAN_TOKEN.result.is_null() {
            free_pool(context, SCAN_TOKEN.result.cast());
            SCAN_TOKEN.result = core::ptr::null_mut();
        }
        return Err(if SCAN_TOKEN.status == EFI_DEVICE_ERROR {
            "firmware reported a device error"
        } else {
            "firmware reported a scan error"
        });
    }
    if SCAN_TOKEN.result.is_null() {
        return Err("firmware returned no scan result");
    }
    let result = SCAN_TOKEN.result;
    SCAN_TOKEN.result = core::ptr::null_mut();
    let count = (*result).count as usize;
    Ok((result, count))
}

unsafe fn connect_network(context: Context) -> (EfiStatus, ConnectNetworkResultCode) {
    let boot_services = &mut *context.boot_services;
    let event = match create_event(boot_services) {
        Ok(event) => event,
        Err(_) => return (EFI_DEVICE_ERROR, ConnectNetworkResultCode::Unspecified),
    };
    CONNECT_TOKEN = ConnectNetworkToken {
        event,
        status: EFI_SUCCESS,
        data: &raw mut CONNECT_DATA,
        result_code: ConnectNetworkResultCode::Unspecified,
    };
    let status = ((*context.protocol).connect_network)(context.protocol, &raw mut CONNECT_TOKEN);
    if status != EFI_SUCCESS {
        let _ = (boot_services.close_event())(event);
        return (status, ConnectNetworkResultCode::Unspecified);
    }
    CONNECT_PENDING = true;
    let wait_status = wait_for_event(boot_services, event);
    if wait_status != EFI_SUCCESS {
        return (wait_status, ConnectNetworkResultCode::Unspecified);
    }
    let _ = (boot_services.close_event())(event);
    CONNECT_PENDING = false;
    (CONNECT_TOKEN.status, CONNECT_TOKEN.result_code)
}

unsafe fn disconnect_network(context: Context) -> EfiStatus {
    let boot_services = &mut *context.boot_services;
    let event = match create_event(boot_services) {
        Ok(event) => event,
        Err(_) => return EFI_DEVICE_ERROR,
    };
    DISCONNECT_TOKEN = DisconnectNetworkToken {
        event,
        status: EFI_SUCCESS,
    };
    let status =
        ((*context.protocol).disconnect_network)(context.protocol, &raw mut DISCONNECT_TOKEN);
    if status != EFI_SUCCESS {
        let _ = (boot_services.close_event())(event);
        return status;
    }
    DISCONNECT_PENDING = true;
    let wait_status = wait_for_event(boot_services, event);
    if wait_status != EFI_SUCCESS {
        return wait_status;
    }
    let _ = (boot_services.close_event())(event);
    DISCONNECT_PENDING = false;
    DISCONNECT_TOKEN.status
}

unsafe fn create_event(boot_services: &mut BootServices) -> Result<*mut c_void, &'static str> {
    let mut event: *mut c_void = core::ptr::null_mut();
    let status = (boot_services.create_event())(
        EVT_NOTIFY_SIGNAL,
        TPL_CALLBACK,
        None,
        core::ptr::null_mut(),
        &mut event,
    );
    if status != EFI_SUCCESS || event.is_null() {
        Err("cannot create firmware event")
    } else {
        Ok(event)
    }
}

unsafe fn wait_for_event(boot_services: &mut BootServices, event: *mut c_void) -> EfiStatus {
    let timer = match create_event(boot_services) {
        Ok(timer) => timer,
        Err(_) => return EFI_DEVICE_ERROR,
    };
    let timer_status = (boot_services.set_timer())(timer, TIMER_RELATIVE, WAIT_100NS);
    if timer_status != EFI_SUCCESS {
        let _ = (boot_services.close_event())(timer);
        return timer_status;
    }
    let mut events = [event, timer];
    let mut index = 0usize;
    let wait_status = (boot_services.wait_for_event())(2, events.as_mut_ptr(), &mut index);
    let _ = (boot_services.close_event())(timer);
    if wait_status != EFI_SUCCESS {
        return wait_status;
    }
    if index == 1 {
        EFI_TIMEOUT
    } else {
        EFI_SUCCESS
    }
}

unsafe fn free_pool(context: Context, pointer: *mut c_void) {
    if !pointer.is_null() {
        let _ = ((*context.boot_services).free_pool())(pointer);
    }
}

fn is_secured(network: &IeeeNetwork) -> bool {
    !network.akm_suite.is_null() && unsafe { (*network.akm_suite).count != 0 }
}

fn select_network<'a>(
    descriptions: &'a [NetworkDescription],
    ssid: &[u8],
) -> Option<&'a NetworkDescription> {
    descriptions
        .iter()
        .filter(|description| {
            ssid_matches(&description.network.ssid, ssid) && is_secured(&description.network)
        })
        .max_by_key(|description| description.quality)
        .or_else(|| {
            descriptions
                .iter()
                .filter(|description| ssid_matches(&description.network.ssid, ssid))
                .max_by_key(|description| description.quality)
        })
}

fn ssid_matches(ssid: &IeeeSsid, expected: &[u8]) -> bool {
    let length = usize::from(ssid.length).min(ssid.bytes.len());
    &ssid.bytes[..length] == expected
}

fn print_ssid(ssid: &IeeeSsid) {
    let length = usize::from(ssid.length).min(ssid.bytes.len());
    if length == 0 {
        console::write(b"<hidden>");
        return;
    }
    for &byte in &ssid.bytes[..length] {
        console::write(if byte.is_ascii_graphic() || byte == b' ' {
            core::slice::from_ref(&byte)
        } else {
            b"?"
        });
    }
}

fn print_status(operation: &[u8], status: EfiStatus) {
    console::write(b"wifi: ");
    console::write(operation);
    console::write(b" failed, UEFI status=");
    console::write_number(status as u64);
    console::write(b"\r\n");
}

#[cfg(test)]
mod tests {
    use super::{is_secured, select_network, ssid_matches};
    use crate::uefi::{AkmSuiteSelector, IeeeNetwork, IeeeSsid, NetworkDescription};

    #[test]
    fn ssid_matching_is_length_aware() {
        let ssid = IeeeSsid {
            length: 4,
            bytes: [
                b'w', b'l', b'a', b'n', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
            ],
        };
        assert!(ssid_matches(&ssid, b"wlan"));
        assert!(!ssid_matches(&ssid, b"wlan2"));
    }

    #[test]
    fn secured_network_wins_over_stronger_open_network() {
        let akm = AkmSuiteSelector {
            count: 1,
            suites: [crate::uefi::SuiteSelector {
                oui: [0, 15, 172],
                suite_type: 1,
            }],
        };
        let ssid = IeeeSsid {
            length: 4,
            bytes: [
                b'w', b'l', b'a', b'n', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
            ],
        };
        let descriptions = [
            NetworkDescription {
                network: IeeeNetwork {
                    bss_type: crate::uefi::IeeeBssType::Infrastructure,
                    ssid,
                    akm_suite: core::ptr::null(),
                    cipher_suite: core::ptr::null(),
                },
                quality: 90,
            },
            NetworkDescription {
                network: IeeeNetwork {
                    bss_type: crate::uefi::IeeeBssType::Infrastructure,
                    ssid,
                    akm_suite: &akm,
                    cipher_suite: core::ptr::null(),
                },
                quality: 20,
            },
        ];
        let selected = select_network(&descriptions, b"wlan").unwrap();
        assert_eq!(selected.quality, 20);
        assert!(is_secured(&selected.network));
    }

    #[test]
    fn missing_akm_means_open_network() {
        let mut network = IeeeNetwork {
            bss_type: crate::uefi::IeeeBssType::Infrastructure,
            ssid: IeeeSsid {
                length: 0,
                bytes: [0; 32],
            },
            akm_suite: core::ptr::null(),
            cipher_suite: core::ptr::null(),
        };
        assert!(!is_secured(&network));
        let akm = AkmSuiteSelector {
            count: 1,
            suites: [crate::uefi::SuiteSelector {
                oui: [0, 15, 172],
                suite_type: 1,
            }],
        };
        network.akm_suite = &akm;
        assert!(is_secured(&network));
    }
}
