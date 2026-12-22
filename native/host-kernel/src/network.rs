//! Windows network interface counter snapshots via Win32 IP Helper (`GetIfTable2Ex`).
//!
//! Non-Windows targets compile without depending on `windows-sys` and return a clear
//! unsupported-platform error if `network.windowsAdapters` is invoked.

use serde::Serialize;
use serde_json::Value;

#[cfg(any(windows, test))]
const IF_TYPE_LOOPBACK: u32 = 24;
#[cfg(any(windows, test))]
const IF_TYPE_TUNNEL: u32 = 131;

// Bit positions in `MIB_IF_ROW2.InterfaceAndOperStatusFlags` from `netioapi.h`.
#[cfg(any(windows, test))]
const FLAG_HARDWARE_INTERFACE: u8 = 1 << 0;
#[cfg(any(windows, test))]
const FLAG_FILTER_INTERFACE: u8 = 1 << 1;

// `IF_OPER_STATUS` values from `Win32::NetworkManagement::Ndis`.
#[cfg(any(windows, test))]
const OPER_STATUS_UP: i32 = 1;
#[cfg(any(windows, test))]
const OPER_STATUS_DOWN: i32 = 2;
#[cfg(any(windows, test))]
const OPER_STATUS_TESTING: i32 = 3;
#[cfg(any(windows, test))]
const OPER_STATUS_UNKNOWN: i32 = 4;
#[cfg(any(windows, test))]
const OPER_STATUS_DORMANT: i32 = 5;
#[cfg(any(windows, test))]
const OPER_STATUS_NOT_PRESENT: i32 = 6;
#[cfg(any(windows, test))]
const OPER_STATUS_LOWER_LAYER_DOWN: i32 = 7;

// `NET_IF_ACCESS_LOOPBACK` and `TUNNEL_TYPE_NONE` from `Win32::NetworkManagement::Ndis`.
#[cfg(any(windows, test))]
const ACCESS_TYPE_LOOPBACK: i32 = 1;
#[cfg(any(windows, test))]
const TUNNEL_TYPE_NONE: i32 = 0;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WindowsNetworkAdapter {
    id: String,
    name: String,
    description: String,
    received_bytes: u64,
    sent_bytes: u64,
    status: &'static str,
    interface_type: u32,
    hardware_interface: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WindowsAdaptersOutput {
    items: Vec<WindowsNetworkAdapter>,
}

#[cfg(any(windows, test))]
struct RawInterfaceRow<'a> {
    guid_data1: u32,
    guid_data2: u16,
    guid_data3: u16,
    guid_data4: [u8; 8],
    alias: &'a [u16],
    description: &'a [u16],
    in_octets: u64,
    out_octets: u64,
    oper_status: i32,
    if_type: u32,
    access_type: i32,
    tunnel_type: i32,
    flags: u8,
}

pub fn run(method: &str, input: Value) -> Result<Value, String> {
    match method {
        "network.windowsAdapters" => {
            if !input.is_object() && !input.is_null() {
                return Err("Invalid network.windowsAdapters input".to_string());
            }
            let items = read_windows_adapters()?;
            serde_json::to_value(WindowsAdaptersOutput { items })
                .map_err(|_| "Failed to encode Windows network adapters".to_string())
        }
        _ => Err(format!("Unsupported network operation: {method}")),
    }
}

#[cfg(any(windows, test))]
fn format_guid(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> String {
    if data1 == 0 && data2 == 0 && data3 == 0 && data4 == [0; 8] {
        return String::new();
    }
    format!(
        "{{{data1:08X}-{data2:04X}-{data3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        data4[0], data4[1], data4[2], data4[3], data4[4], data4[5], data4[6], data4[7]
    )
}

#[cfg(any(windows, test))]
fn decode_utf16_z(buf: &[u16]) -> String {
    let end = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

#[cfg(any(windows, test))]
fn oper_status_label(status: i32) -> &'static str {
    match status {
        OPER_STATUS_UP => "Up",
        OPER_STATUS_DOWN => "Down",
        OPER_STATUS_TESTING => "Testing",
        OPER_STATUS_UNKNOWN => "Unknown",
        OPER_STATUS_DORMANT => "Dormant",
        OPER_STATUS_NOT_PRESENT => "NotPresent",
        OPER_STATUS_LOWER_LAYER_DOWN => "LowerLayerDown",
        _ => "Unknown",
    }
}

#[cfg(any(windows, test))]
fn normalize_interface_type(if_type: u32, access_type: i32, tunnel_type: i32) -> u32 {
    if access_type == ACCESS_TYPE_LOOPBACK {
        IF_TYPE_LOOPBACK
    } else if tunnel_type != TUNNEL_TYPE_NONE {
        IF_TYPE_TUNNEL
    } else {
        if_type
    }
}

#[cfg(any(windows, test))]
fn map_interface_row(row: RawInterfaceRow<'_>) -> Option<WindowsNetworkAdapter> {
    // Skip NDIS lightweight filter modules stacked above miniport adapters so their counters
    // cannot duplicate or pollute physical adapter readings.
    if (row.flags & FLAG_FILTER_INTERFACE) != 0 {
        return None;
    }

    let id = format_guid(
        row.guid_data1,
        row.guid_data2,
        row.guid_data3,
        row.guid_data4,
    );
    let name = decode_utf16_z(row.alias);
    let description = decode_utf16_z(row.description);
    if id.is_empty() && name.is_empty() && description.is_empty() {
        return None;
    }

    Some(WindowsNetworkAdapter {
        id,
        name,
        description,
        received_bytes: row.in_octets,
        sent_bytes: row.out_octets,
        status: oper_status_label(row.oper_status),
        interface_type: normalize_interface_type(row.if_type, row.access_type, row.tunnel_type),
        hardware_interface: (row.flags & FLAG_HARDWARE_INTERFACE) != 0,
    })
}

#[cfg(windows)]
fn collect_mib_rows(
    rows: &[windows_sys::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2],
) -> Vec<WindowsNetworkAdapter> {
    rows.iter()
        .filter_map(|row| {
            map_interface_row(RawInterfaceRow {
                guid_data1: row.InterfaceGuid.data1,
                guid_data2: row.InterfaceGuid.data2,
                guid_data3: row.InterfaceGuid.data3,
                guid_data4: row.InterfaceGuid.data4,
                alias: &row.Alias,
                description: &row.Description,
                in_octets: row.InOctets,
                out_octets: row.OutOctets,
                oper_status: row.OperStatus,
                if_type: row.Type,
                access_type: row.AccessType,
                tunnel_type: row.TunnelType,
                flags: row.InterfaceAndOperStatusFlags._bitfield,
            })
        })
        .collect()
}

#[cfg(windows)]
fn read_windows_adapters() -> Result<Vec<WindowsNetworkAdapter>, String> {
    use windows_sys::Win32::Foundation::NO_ERROR;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetIfTable2Ex, MIB_IF_ROW2, MIB_IF_TABLE2, MibIfTableNormal,
    };

    struct IfTableGuard {
        ptr: *mut MIB_IF_TABLE2,
    }

    impl Drop for IfTableGuard {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: `self.ptr` was allocated by `GetIfTable2Ex` and is freed once here.
                unsafe {
                    FreeMibTable(self.ptr.cast_const().cast());
                }
            }
        }
    }

    let mut raw_table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: `raw_table` is a valid out-pointer for `GetIfTable2Ex`.
    let status = unsafe { GetIfTable2Ex(MibIfTableNormal, &mut raw_table) };
    let guard = IfTableGuard { ptr: raw_table };
    if status != NO_ERROR {
        return Err(format!("GetIfTable2Ex failed with Win32 error {status}"));
    }
    if guard.ptr.is_null() {
        return Ok(Vec::new());
    }

    // SAFETY: `guard.ptr` is non-null and initialized by `GetIfTable2Ex`. Reading `NumEntries`
    // through a raw pointer avoids forming a `&MIB_IF_TABLE2` reference over the trailing array.
    let count = unsafe { std::ptr::addr_of!((*guard.ptr).NumEntries).read() } as usize;
    if count == 0 {
        return Ok(Vec::new());
    }

    // SAFETY: `Table` holds `count` contiguous `MIB_IF_ROW2` entries owned by `guard` for the
    // lifetime of this borrow.
    let rows = unsafe {
        let first = std::ptr::addr_of!((*guard.ptr).Table).cast::<MIB_IF_ROW2>();
        std::slice::from_raw_parts(first, count)
    };

    Ok(collect_mib_rows(rows))
}

#[cfg(not(windows))]
fn read_windows_adapters() -> Result<Vec<WindowsNetworkAdapter>, String> {
    Err("network.windowsAdapters is only supported on Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn utf16_z(text: &str) -> Vec<u16> {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.push(0);
        units
    }

    #[test]
    fn rejects_unknown_method_and_invalid_input() {
        assert!(run("network.unknown", json!({})).is_err());
        assert!(run("network.windowsAdapters", json!([])).is_err());
        assert!(run("network.windowsAdapters", json!("bad")).is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn returns_error_on_non_windows() {
        assert!(run("network.windowsAdapters", json!({})).is_err());
    }

    #[test]
    fn formats_guids_and_decodes_utf16_strings() {
        assert_eq!(
            format_guid(
                0x846e_e342,
                0x7039,
                0x11de,
                [0x9d, 0x20, 0x80, 0x6e, 0x6f, 0x6e, 0x69, 0x63],
            ),
            "{846EE342-7039-11DE-9D20-806E6F6E6963}"
        );
        assert_eq!(format_guid(0, 0, 0, [0; 8]), "");

        // Chinese alias with trailing NUL and garbage bytes after NUL.
        let mut with_tail: Vec<u16> = "  以太网  2 ".encode_utf16().collect();
        with_tail.push(0);
        with_tail.extend("ignored".encode_utf16());
        assert_eq!(decode_utf16_z(&with_tail), "以太网  2");

        // Non-NUL-terminated buffer is still bounded safely.
        let full: Vec<u16> = "WLAN".encode_utf16().collect();
        assert_eq!(decode_utf16_z(&full), "WLAN");
    }

    #[test]
    fn maps_rows_filters_lwf_and_normalizes_status_and_types() {
        let alias = utf16_z("WLAN");
        let desc = utf16_z("Intel(R) Wi-Fi 6E AX211 160MHz");
        let physical = map_interface_row(RawInterfaceRow {
            guid_data1: 0x1111_1111,
            guid_data2: 0x2222,
            guid_data3: 0x3333,
            guid_data4: [0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb],
            alias: &alias,
            description: &desc,
            in_octets: 12_345_678,
            out_octets: 6_543_210,
            oper_status: OPER_STATUS_UP,
            if_type: 71,
            access_type: 2,
            tunnel_type: TUNNEL_TYPE_NONE,
            flags: FLAG_HARDWARE_INTERFACE,
        })
        .expect("physical adapter should be kept");

        assert_eq!(
            physical,
            WindowsNetworkAdapter {
                id: "{11111111-2222-3333-4455-66778899AABB}".to_string(),
                name: "WLAN".to_string(),
                description: "Intel(R) Wi-Fi 6E AX211 160MHz".to_string(),
                received_bytes: 12_345_678,
                sent_bytes: 6_543_210,
                status: "Up",
                interface_type: 71,
                hardware_interface: true,
            }
        );

        // NDIS lightweight filter modules must be skipped.
        let filter = map_interface_row(RawInterfaceRow {
            guid_data1: 0x1111_1111,
            guid_data2: 0x2222,
            guid_data3: 0x3333,
            guid_data4: [0; 8],
            alias: &alias,
            description: &desc,
            in_octets: 99,
            out_octets: 99,
            oper_status: OPER_STATUS_UP,
            if_type: 6,
            access_type: 2,
            tunnel_type: TUNNEL_TYPE_NONE,
            flags: FLAG_FILTER_INTERFACE,
        });
        assert!(filter.is_none());

        // Rows without any identifier are skipped.
        let empty = map_interface_row(RawInterfaceRow {
            guid_data1: 0,
            guid_data2: 0,
            guid_data3: 0,
            guid_data4: [0; 8],
            alias: &[0],
            description: &[0],
            in_octets: 0,
            out_octets: 0,
            oper_status: OPER_STATUS_DOWN,
            if_type: 6,
            access_type: 2,
            tunnel_type: TUNNEL_TYPE_NONE,
            flags: 0,
        });
        assert!(empty.is_none());

        // Loopback access type and non-zero tunnel type normalize to canonical IANA types.
        assert_eq!(
            normalize_interface_type(6, ACCESS_TYPE_LOOPBACK, 0),
            IF_TYPE_LOOPBACK
        );
        assert_eq!(normalize_interface_type(6, 2, 14), IF_TYPE_TUNNEL);
        assert_eq!(normalize_interface_type(6, 2, TUNNEL_TYPE_NONE), 6);

        assert_eq!(oper_status_label(OPER_STATUS_UP), "Up");
        assert_eq!(oper_status_label(OPER_STATUS_DOWN), "Down");
        assert_eq!(oper_status_label(OPER_STATUS_TESTING), "Testing");
        assert_eq!(oper_status_label(OPER_STATUS_UNKNOWN), "Unknown");
        assert_eq!(oper_status_label(OPER_STATUS_DORMANT), "Dormant");
        assert_eq!(oper_status_label(OPER_STATUS_NOT_PRESENT), "NotPresent");
        assert_eq!(
            oper_status_label(OPER_STATUS_LOWER_LAYER_DOWN),
            "LowerLayerDown"
        );
        assert_eq!(oper_status_label(999), "Unknown");
    }

    #[cfg(windows)]
    #[test]
    fn windows_mib_row_conversion_matches_ndis_constants() {
        use windows_sys::Win32::NetworkManagement::IpHelper::{MIB_IF_ROW2, MIB_IF_ROW2_0};
        use windows_sys::Win32::NetworkManagement::Ndis::{
            IfOperStatusDormant, IfOperStatusDown, IfOperStatusLowerLayerDown,
            IfOperStatusNotPresent, IfOperStatusTesting, IfOperStatusUnknown, IfOperStatusUp,
            NET_IF_ACCESS_BROADCAST, NET_IF_ACCESS_LOOPBACK,
            TUNNEL_TYPE_NONE as NDIS_TUNNEL_TYPE_NONE, TUNNEL_TYPE_TEREDO,
        };
        use windows_sys::core::GUID;

        fn utf16_fixed(text: &str) -> [u16; 257] {
            let mut buf = [0u16; 257];
            for (dst, src) in buf.iter_mut().zip(text.encode_utf16()) {
                *dst = src;
            }
            buf
        }

        assert_eq!(IfOperStatusUp, OPER_STATUS_UP);
        assert_eq!(IfOperStatusDown, OPER_STATUS_DOWN);
        assert_eq!(IfOperStatusTesting, OPER_STATUS_TESTING);
        assert_eq!(IfOperStatusUnknown, OPER_STATUS_UNKNOWN);
        assert_eq!(IfOperStatusDormant, OPER_STATUS_DORMANT);
        assert_eq!(IfOperStatusNotPresent, OPER_STATUS_NOT_PRESENT);
        assert_eq!(IfOperStatusLowerLayerDown, OPER_STATUS_LOWER_LAYER_DOWN);
        assert_eq!(NET_IF_ACCESS_LOOPBACK, ACCESS_TYPE_LOOPBACK);
        assert_eq!(NDIS_TUNNEL_TYPE_NONE, TUNNEL_TYPE_NONE);

        let nic_guid = GUID {
            data1: 0xabcd_0001,
            data2: 0x1234,
            data3: 0x5678,
            data4: [1, 2, 3, 4, 5, 6, 7, 8],
        };
        let nic = MIB_IF_ROW2 {
            InterfaceGuid: nic_guid,
            Alias: utf16_fixed("Ethernet"),
            Description: utf16_fixed("Realtek PCIe 2.5GbE"),
            InOctets: 500_000,
            OutOctets: 250_000,
            OperStatus: IfOperStatusUp,
            Type: 6,
            AccessType: NET_IF_ACCESS_BROADCAST,
            TunnelType: NDIS_TUNNEL_TYPE_NONE,
            InterfaceAndOperStatusFlags: MIB_IF_ROW2_0 {
                _bitfield: FLAG_HARDWARE_INTERFACE,
            },
            ..MIB_IF_ROW2::default()
        };

        let filter = MIB_IF_ROW2 {
            InterfaceGuid: nic_guid,
            OperStatus: IfOperStatusUp,
            InterfaceAndOperStatusFlags: MIB_IF_ROW2_0 {
                _bitfield: FLAG_FILTER_INTERFACE,
            },
            ..MIB_IF_ROW2::default()
        };

        let tunnel = MIB_IF_ROW2 {
            Alias: utf16_fixed("Teredo"),
            OperStatus: IfOperStatusDown,
            Type: 6,
            AccessType: NET_IF_ACCESS_BROADCAST,
            TunnelType: TUNNEL_TYPE_TEREDO,
            ..MIB_IF_ROW2::default()
        };

        let mapped = collect_mib_rows(&[nic, filter, tunnel]);
        assert_eq!(mapped.len(), 2);
        assert_eq!(mapped[0].id, "{ABCD0001-1234-5678-0102-030405060708}");
        assert_eq!(mapped[0].name, "Ethernet");
        assert_eq!(mapped[0].description, "Realtek PCIe 2.5GbE");
        assert_eq!(mapped[0].received_bytes, 500_000);
        assert_eq!(mapped[0].sent_bytes, 250_000);
        assert_eq!(mapped[0].status, "Up");
        assert_eq!(mapped[0].interface_type, 6);
        assert!(mapped[0].hardware_interface);

        assert_eq!(mapped[1].id, "");
        assert_eq!(mapped[1].name, "Teredo");
        assert_eq!(mapped[1].status, "Down");
        assert_eq!(mapped[1].interface_type, IF_TYPE_TUNNEL);
        assert!(!mapped[1].hardware_interface);
    }
}
