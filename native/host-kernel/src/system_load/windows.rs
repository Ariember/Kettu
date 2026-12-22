//! Windows Win32 memory, CPU, disk volume, battery, and unprivileged ACPI battery power probes.
//!
//! Uses direct Win32 calls (`GlobalMemoryStatusEx`, `GetSystemTimes`, `GetVolumePathNameW`,
//! `GetVolumeNameForVolumeMountPointW`, `GetDiskFreeSpaceExW`, `GetSystemPowerStatus`, and
//! SetupAPI + `IOCTL_BATTERY_QUERY_*`) to avoid PowerShell and other slow child processes.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, FILETIME, GENERIC_READ,
    GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW,
    GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Power::{
    BATTERY_CAPACITY_RELATIVE, BATTERY_CHARGING, BATTERY_DISCHARGING, BATTERY_INFORMATION,
    BATTERY_QUERY_INFORMATION, BATTERY_STATUS, BATTERY_SYSTEM_BATTERY, BATTERY_TAG_INVALID,
    BATTERY_WAIT_STATUS, BatteryInformation, GUID_DEVICE_BATTERY, GetSystemPowerStatus,
    IOCTL_BATTERY_QUERY_INFORMATION, IOCTL_BATTERY_QUERY_STATUS, IOCTL_BATTERY_QUERY_TAG,
    SYSTEM_POWER_STATUS,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

use crate::host_paths::strip_windows_prefix;

use super::parse::{
    WindowsBatteryRateReading, aggregate_windows_battery_rates, parse_windows_power_status,
};
use super::{
    CpuSampleOutput, DiskMountInfo, DiskVolumeOutput, DiskVolumesOutput, MAX_DISK_FOLDERS,
    MemoryReadingOutput, WindowsBatteryOutput, WindowsPowerOutput, available_cores, epoch_ms,
    state_by_share,
};

const MAX_WINDOWS_BATTERIES: u32 = 64;
const MAX_DEVICE_DETAIL_BYTES: u32 = 64 * 1024;
const MAX_VOLUME_PATH_CHARS: usize = 4_096;
const INVALID_DEVINFO: HDEVINFO = -1;

struct DevInfoGuard(HDEVINFO);

impl Drop for DevInfoGuard {
    fn drop(&mut self) {
        if self.0 != 0 && self.0 != INVALID_DEVINFO {
            // SAFETY: `self.0` is a valid device info set returned by `SetupDiGetClassDevsW`.
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is a valid handle returned by `CreateFileW`.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn to_utf16_z(text: &str) -> Vec<u16> {
    let mut out: Vec<u16> = text.encode_utf16().collect();
    out.push(0);
    out
}

fn decode_utf16_z(buf: &[u16]) -> String {
    let end = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

pub(super) fn read_memory() -> Result<MemoryReadingOutput, String> {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..MEMORYSTATUSEX::default()
    };
    // SAFETY: `status.dwLength` is initialized to the exact struct size.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok == 0 {
        return Err("Windows GlobalMemoryStatusEx failed".to_string());
    }
    if status.ullTotalPhys == 0 {
        return Ok(MemoryReadingOutput::unknown(Some(0)));
    }
    let total = status.ullTotalPhys;
    let available = status.ullAvailPhys.min(total);
    let share = (available as f64 / total as f64) * 100.0;
    let used = total.saturating_sub(available);
    Ok(MemoryReadingOutput {
        state: state_by_share(share),
        available: Some(share),
        pressure: None,
        total_bytes: Some(total),
        used_bytes: Some(used),
    })
}

pub(super) fn read_cpu() -> Result<CpuSampleOutput, String> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: All three pointers refer to valid stack `FILETIME` structs.
    let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
    if ok == 0 {
        return Err("Windows GetSystemTimes failed".to_string());
    }
    // `GetSystemTimes` reports 100 ns intervals where `kernel` includes `idle`.
    // Convert to milliseconds so totals stay well within JS safe integer precision.
    let idle_ms = filetime_to_u64(idle) / 10_000;
    let kernel_ms = filetime_to_u64(kernel) / 10_000;
    let user_ms = filetime_to_u64(user) / 10_000;
    let total_ms = kernel_ms.saturating_add(user_ms);
    let busy_ms = total_ms.saturating_sub(idle_ms);
    Ok(CpuSampleOutput {
        at: epoch_ms(),
        busy: busy_ms as f64,
        total: total_ms as f64,
        cores: available_cores(),
    })
}

fn volume_mount_point(folder_w: &[u16]) -> Option<String> {
    let mut len = folder_w.len().max(260);
    while len <= MAX_VOLUME_PATH_CHARS {
        let mut buf = vec![0u16; len];
        // SAFETY: `folder_w` is NUL-terminated and `buf` has capacity `len`.
        let ok = unsafe { GetVolumePathNameW(folder_w.as_ptr(), buf.as_mut_ptr(), len as u32) };
        if ok != 0 {
            let decoded = strip_windows_prefix(&decode_utf16_z(&buf));
            if !decoded.is_empty() {
                return Some(decoded);
            }
            return None;
        }
        len = len.saturating_mul(2);
    }
    None
}

fn volume_guid_key(mount_path: &str) -> String {
    let mut mount_with_sep = mount_path.to_string();
    if !mount_with_sep.ends_with('\\') {
        mount_with_sep.push('\\');
    }
    let mount_w = to_utf16_z(&mount_with_sep);
    let mut guid_buf = [0u16; 128];
    // SAFETY: `mount_w` is NUL-terminated and `guid_buf` holds 128 UTF-16 code units.
    let ok = unsafe {
        GetVolumeNameForVolumeMountPointW(
            mount_w.as_ptr(),
            guid_buf.as_mut_ptr(),
            guid_buf.len() as u32,
        )
    };
    if ok != 0 {
        let guid = decode_utf16_z(&guid_buf);
        if !guid.is_empty() {
            return guid.to_ascii_uppercase();
        }
    }
    mount_with_sep.to_ascii_uppercase()
}

fn fallback_win32_root(folder: &str) -> Option<String> {
    let abs = fs::canonicalize(folder)
        .map(|p| strip_windows_prefix(&p.to_string_lossy()))
        .unwrap_or_else(|_| folder.to_string());
    let bytes = abs.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Some(format!("{}:\\", (bytes[0] as char).to_ascii_uppercase()));
    }
    if let Some(rest) = abs.strip_prefix("\\\\") {
        let mut parts = rest.split('\\').filter(|part| !part.is_empty());
        let server = parts.next()?;
        let share = parts.next()?;
        return Some(format!("\\\\{server}\\{share}\\"));
    }
    None
}

fn resolve_mount(folder: &str) -> Option<DiskMountInfo> {
    if folder.is_empty() || folder.contains('\0') {
        return None;
    }
    if fs::metadata(Path::new(folder)).is_err() {
        return None;
    }
    let folder_w = to_utf16_z(folder);
    let mount_path = volume_mount_point(&folder_w).or_else(|| fallback_win32_root(folder))?;
    let dev_key = volume_guid_key(&mount_path);
    let name = mount_path.trim_end_matches('\\').to_string();
    Some(DiskMountInfo {
        dev_key,
        path: mount_path,
        name,
    })
}

fn stat_volume(folder: &str) -> Option<(u64, u64)> {
    let folder_w = to_utf16_z(folder);
    let mut free_available: u64 = 0;
    let mut total_bytes: u64 = 0;
    // SAFETY: `folder_w` is NUL-terminated and output pointers are valid stack storage.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            folder_w.as_ptr(),
            &mut free_available,
            &mut total_bytes,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some((free_available, total_bytes))
}

pub(super) fn read_disk_volumes(
    folders: &[String],
    cached_mounts: &BTreeMap<String, Option<DiskMountInfo>>,
) -> DiskVolumesOutput {
    let mut seen_folders = HashSet::new();
    let mut seen_devs = HashSet::new();
    let mut resolved_mounts = BTreeMap::new();
    let mut volumes = Vec::new();

    for folder in folders.iter().take(MAX_DISK_FOLDERS) {
        if !seen_folders.insert(folder.as_str()) {
            continue;
        }
        let mount = if let Some(cached) = cached_mounts.get(folder) {
            cached.clone()
        } else {
            let resolved = resolve_mount(folder);
            resolved_mounts.insert(folder.clone(), resolved.clone());
            resolved
        };
        let Some(mount) = mount else {
            continue;
        };
        if !seen_devs.insert(mount.dev_key.clone()) {
            continue;
        }
        if let Some((free, total)) = stat_volume(folder) {
            volumes.push(DiskVolumeOutput {
                path: mount.path,
                name: mount.name,
                free,
                total,
            });
        }
    }

    DiskVolumesOutput {
        volumes,
        resolved_mounts,
    }
}

pub(super) fn read_windows_battery() -> Result<WindowsBatteryOutput, String> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is a valid mutable `SYSTEM_POWER_STATUS`.
    let ok = unsafe { GetSystemPowerStatus(&mut status) };
    if ok == 0 {
        return Err("Windows GetSystemPowerStatus failed".to_string());
    }
    Ok(parse_windows_power_status(
        status.ACLineStatus,
        status.BatteryFlag,
        status.BatteryLifePercent,
        status.BatteryLifeTime,
    ))
}

fn query_battery_device_rate(device_path_w: &[u16]) -> Option<WindowsBatteryRateReading> {
    // All battery query IOCTLs require `FILE_READ_ACCESS` only, so `GENERIC_READ` works unprivileged.
    // SAFETY: `device_path_w` is NUL-terminated UTF-16.
    let handle = unsafe {
        CreateFileW(
            device_path_w.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let _guard = HandleGuard(handle);

    let wait_timeout: u32 = 0;
    let mut battery_tag: u32 = 0;
    let mut bytes_returned: u32 = 0;
    // SAFETY: Input and output buffers match `IOCTL_BATTERY_QUERY_TAG` (`u32` -> `u32`).
    let tag_ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_BATTERY_QUERY_TAG,
            (&wait_timeout as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
            (&mut battery_tag as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };
    if tag_ok == 0 || battery_tag == BATTERY_TAG_INVALID {
        return None;
    }

    let query_info = BATTERY_QUERY_INFORMATION {
        BatteryTag: battery_tag,
        InformationLevel: BatteryInformation,
        AtRate: 0,
    };
    let mut battery_info = BATTERY_INFORMATION::default();
    // SAFETY: Input and output buffers match `IOCTL_BATTERY_QUERY_INFORMATION` (`BatteryInformation`).
    let info_ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_BATTERY_QUERY_INFORMATION,
            (&query_info as *const BATTERY_QUERY_INFORMATION).cast(),
            std::mem::size_of::<BATTERY_QUERY_INFORMATION>() as u32,
            (&mut battery_info as *mut BATTERY_INFORMATION).cast(),
            std::mem::size_of::<BATTERY_INFORMATION>() as u32,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };
    if info_ok == 0 {
        return None;
    }
    // Only count system batteries whose rate is reported in milliwatts (not relative units).
    if (battery_info.Capabilities & BATTERY_SYSTEM_BATTERY) == 0
        || (battery_info.Capabilities & BATTERY_CAPACITY_RELATIVE) != 0
    {
        return None;
    }

    let wait_status = BATTERY_WAIT_STATUS {
        BatteryTag: battery_tag,
        Timeout: 0,
        PowerState: 0,
        LowCapacity: 0,
        HighCapacity: 0,
    };
    let mut status = BATTERY_STATUS::default();
    // SAFETY: Input and output buffers match `IOCTL_BATTERY_QUERY_STATUS`.
    let status_ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_BATTERY_QUERY_STATUS,
            (&wait_status as *const BATTERY_WAIT_STATUS).cast(),
            std::mem::size_of::<BATTERY_WAIT_STATUS>() as u32,
            (&mut status as *mut BATTERY_STATUS).cast(),
            std::mem::size_of::<BATTERY_STATUS>() as u32,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };
    if status_ok == 0 {
        return None;
    }

    Some(WindowsBatteryRateReading {
        charging: (status.PowerState & BATTERY_CHARGING) != 0,
        discharging: (status.PowerState & BATTERY_DISCHARGING) != 0,
        rate_mw: Some(status.Rate),
    })
}

fn read_device_interface_path(
    dev_info: HDEVINFO,
    interface_data: &SP_DEVICE_INTERFACE_DATA,
) -> Option<Vec<u16>> {
    let mut required_bytes: u32 = 0;
    // SAFETY: Querying required buffer size with null detail pointer is documented Win32 usage.
    let first_ok = unsafe {
        SetupDiGetDeviceInterfaceDetailW(
            dev_info,
            interface_data,
            std::ptr::null_mut(),
            0,
            &mut required_bytes,
            std::ptr::null_mut(),
        )
    };
    if first_ok == 0 {
        // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
        let err = unsafe { GetLastError() };
        if err != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
    }

    let header_size = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    let path_offset = std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
    if (required_bytes as usize) < header_size || required_bytes > MAX_DEVICE_DETAIL_BYTES {
        return None;
    }

    // Allocate 4-byte-aligned backing storage for the variable-length detail struct.
    let word_count = (required_bytes as usize).div_ceil(std::mem::size_of::<u32>());
    let mut buf = vec![0u32; word_count];
    let detail_ptr = buf.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    // SAFETY: `buf` is at least `header_size` bytes and properly aligned for `cbSize`.
    unsafe {
        std::ptr::addr_of_mut!((*detail_ptr).cbSize).write(header_size as u32);
    }

    // SAFETY: `detail_ptr` points to `required_bytes` bytes of writable storage with `cbSize` set.
    let ok = unsafe {
        SetupDiGetDeviceInterfaceDetailW(
            dev_info,
            interface_data,
            detail_ptr,
            required_bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }

    let path_bytes = (required_bytes as usize).saturating_sub(path_offset);
    let u16_len = path_bytes / std::mem::size_of::<u16>();
    if u16_len == 0 {
        return None;
    }
    // SAFETY: `path_offset` is 4-byte aligned (multiple of 2) and within `buf`'s initialized bytes.
    let raw_units = unsafe {
        let ptr = buf.as_ptr().cast::<u8>().add(path_offset).cast::<u16>();
        std::slice::from_raw_parts(ptr, u16_len)
    };
    let end = raw_units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(raw_units.len());
    if end == 0 {
        return None;
    }
    let mut path_w = Vec::with_capacity(end + 1);
    path_w.extend_from_slice(&raw_units[..end]);
    path_w.push(0);
    Some(path_w)
}

pub(super) fn read_windows_power() -> Result<WindowsPowerOutput, String> {
    // SAFETY: `GUID_DEVICE_BATTERY` is a valid constant GUID; null enumerator/hwnd are permitted.
    let dev_info = unsafe {
        SetupDiGetClassDevsW(
            &GUID_DEVICE_BATTERY,
            std::ptr::null(),
            std::ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    if dev_info == 0 || dev_info == INVALID_DEVINFO {
        return Err("Windows SetupDiGetClassDevsW failed for battery devices".to_string());
    }
    let _dev_guard = DevInfoGuard(dev_info);

    let mut present = false;
    let mut readings = Vec::new();
    for index in 0..MAX_WINDOWS_BATTERIES {
        let mut interface_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..SP_DEVICE_INTERFACE_DATA::default()
        };
        // SAFETY: `interface_data.cbSize` is initialized and `dev_info` is valid.
        let ok = unsafe {
            SetupDiEnumDeviceInterfaces(
                dev_info,
                std::ptr::null(),
                &GUID_DEVICE_BATTERY,
                index,
                &mut interface_data,
            )
        };
        if ok == 0 {
            // SAFETY: Reads the thread's last Win32 error code.
            let err = unsafe { GetLastError() };
            if err == ERROR_NO_MORE_ITEMS {
                break;
            }
            continue;
        }
        present = true;
        if let Some(device_path_w) = read_device_interface_path(dev_info, &interface_data)
            && let Some(reading) = query_battery_device_rate(&device_path_w)
        {
            readings.push(reading);
        }
    }

    Ok(WindowsPowerOutput {
        supported: true,
        present,
        power: aggregate_windows_battery_rates(&readings),
    })
}
