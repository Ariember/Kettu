//! macOS `sysctlbyname`, Mach CPU counter, APFS root mount, and `statvfs` probes.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{CStr, CString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::{
    CpuSampleOutput, DiskMountInfo, DiskVolumeOutput, DiskVolumesOutput, MAX_DISK_FOLDERS,
    MAX_PARENT_WALK, MemoryReadingOutput, PLENTY_PERCENT, available_cores, epoch_ms,
};

const PRESSURE_WARNING: i32 = 2;
const PRESSURE_CRITICAL: i32 = 4;
const MAX_VOLUMES_ENTRIES: usize = 256;

fn sysctl_i32(name: &CStr) -> Result<i32, String> {
    let mut value: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: `name` is NUL-terminated and `value`/`size` point to valid stack storage.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&mut value as *mut libc::c_int).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || size != std::mem::size_of::<libc::c_int>() {
        return Err("macOS sysctlbyname i32 query failed".to_string());
    }
    Ok(value)
}

fn sysctl_u64(name: &CStr) -> Option<u64> {
    let mut value: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    // SAFETY: `name` is NUL-terminated and `value`/`size` point to valid stack storage.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&mut value as *mut u64).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && size == std::mem::size_of::<u64>()).then_some(value)
}

pub(super) fn read_memory() -> Result<MemoryReadingOutput, String> {
    let pressure = sysctl_i32(c"kern.memorystatus_vm_pressure_level")?;
    let available = sysctl_i32(c"kern.memorystatus_level")?;
    let total_bytes = sysctl_u64(c"hw.memsize");
    let available_pct = f64::from(available);
    let state = if pressure >= PRESSURE_CRITICAL {
        "critical"
    } else if pressure >= PRESSURE_WARNING || available_pct < PLENTY_PERCENT {
        "tight"
    } else {
        "plenty"
    };
    let used_bytes = total_bytes.map(|total| {
        let clamped_pct = available_pct.clamp(0.0, 100.0);
        ((total as f64) * (1.0 - clamped_pct / 100.0))
            .round()
            .max(0.0) as u64
    });
    Ok(MemoryReadingOutput {
        state,
        available: Some(available_pct),
        pressure: Some(pressure),
        total_bytes,
        used_bytes,
    })
}

#[allow(deprecated, clippy::unnecessary_cast)]
pub(super) fn read_cpu() -> Result<CpuSampleOutput, String> {
    struct MachVmGuard {
        addr: libc::vm_address_t,
        size: libc::vm_size_t,
    }

    impl Drop for MachVmGuard {
        fn drop(&mut self) {
            if self.addr != 0 && self.size != 0 {
                // SAFETY: `self.addr` was allocated by `host_processor_info` and is freed once.
                unsafe {
                    let _ = libc::vm_deallocate(libc::mach_task_self(), self.addr, self.size);
                }
            }
        }
    }

    let mut cpu_count: libc::natural_t = 0;
    let mut cpu_info: libc::processor_info_array_t = std::ptr::null_mut();
    let mut cpu_info_cnt: libc::mach_msg_type_number_t = 0;

    // SAFETY: All out-pointers are valid stack locations for `host_processor_info`.
    let kr = unsafe {
        libc::host_processor_info(
            libc::mach_host_self(),
            libc::PROCESSOR_CPU_LOAD_INFO,
            &mut cpu_count,
            &mut cpu_info,
            &mut cpu_info_cnt,
        )
    };
    if kr != libc::KERN_SUCCESS || cpu_info.is_null() {
        return Err("macOS host_processor_info failed".to_string());
    }

    let byte_size = (cpu_info_cnt as usize).saturating_mul(std::mem::size_of::<libc::integer_t>());
    let _guard = MachVmGuard {
        addr: cpu_info as libc::vm_address_t,
        size: byte_size as libc::vm_size_t,
    };

    let stride = libc::CPU_STATE_MAX as usize;
    let needed = (cpu_count as usize).saturating_mul(stride);
    if (cpu_info_cnt as usize) < needed {
        return Err("macOS host_processor_info returned truncated CPU ticks".to_string());
    }

    // SAFETY: `cpu_info` holds at least `needed` initialized `integer_t` ticks owned by `_guard`.
    let ticks = unsafe { std::slice::from_raw_parts(cpu_info, needed) };
    let mut busy: u64 = 0;
    let mut total: u64 = 0;
    for core in 0..(cpu_count as usize) {
        let base = core * stride;
        let user = ticks[base + libc::CPU_STATE_USER as usize] as u32 as u64;
        let system = ticks[base + libc::CPU_STATE_SYSTEM as usize] as u32 as u64;
        let idle = ticks[base + libc::CPU_STATE_IDLE as usize] as u32 as u64;
        let nice = ticks[base + libc::CPU_STATE_NICE as usize] as u32 as u64;
        let core_busy = user.saturating_add(system).saturating_add(nice);
        busy = busy.saturating_add(core_busy);
        total = total.saturating_add(core_busy).saturating_add(idle);
    }

    Ok(CpuSampleOutput {
        at: epoch_ms(),
        busy: busy as f64,
        total: total as f64,
        cores: available_cores(),
    })
}

struct MacRootVolume {
    root_dev: Option<u64>,
    data_dev: Option<u64>,
    name: String,
}

fn read_mac_root_volume() -> MacRootVolume {
    let root_dev = fs::metadata("/").ok().map(|m| m.dev());
    let data_dev = fs::metadata("/System/Volumes/Data").ok().map(|m| m.dev());
    let mut name = "/".to_string();
    if let Ok(entries) = fs::read_dir("/Volumes") {
        for entry in entries.take(MAX_VOLUMES_ENTRIES).flatten() {
            if fs::read_link(entry.path())
                .ok()
                .is_some_and(|target| target == Path::new("/"))
                && let Some(entry_name) = entry.file_name().to_str()
            {
                name = entry_name.to_string();
                break;
            }
        }
    }
    MacRootVolume {
        root_dev,
        data_dev,
        name,
    }
}

fn resolve_mount(folder: &str, mac_root: &mut Option<MacRootVolume>) -> Option<DiskMountInfo> {
    if folder.is_empty() || folder.contains('\0') {
        return None;
    }
    let meta = fs::metadata(folder).ok()?;
    let dev = meta.dev();
    let root = mac_root.get_or_insert_with(read_mac_root_volume);
    // The system volume and its data volume share one name and one free space.
    if root.root_dev == Some(dev) || root.data_dev == Some(dev) {
        return Some(DiskMountInfo {
            dev_key: dev.to_string(),
            path: "/".to_string(),
            name: root.name.clone(),
        });
    }

    let mut mount = fs::canonicalize(folder).unwrap_or_else(|_| PathBuf::from(folder));
    for _ in 0..MAX_PARENT_WALK {
        let Some(parent) = mount.parent() else {
            break;
        };
        if parent == mount {
            break;
        }
        let Ok(parent_meta) = fs::metadata(parent) else {
            break;
        };
        if parent_meta.dev() != dev {
            break;
        }
        mount = parent.to_path_buf();
    }
    let path = mount.to_string_lossy().into_owned();
    let name = mount
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| path.clone());
    Some(DiskMountInfo {
        dev_key: dev.to_string(),
        path,
        name,
    })
}

#[allow(clippy::unnecessary_cast)]
fn stat_volume(folder: &str) -> Option<(u64, u64)> {
    let c_path = CString::new(Path::new(folder).as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` is a valid NUL-terminated path and `stat` is writable.
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    let unit = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    let free = (stat.f_bavail as u64).saturating_mul(unit);
    let total = (stat.f_blocks as u64).saturating_mul(unit);
    Some((free, total))
}

pub(super) fn read_disk_volumes(
    folders: &[String],
    cached_mounts: &BTreeMap<String, Option<DiskMountInfo>>,
) -> DiskVolumesOutput {
    let mut seen_folders = HashSet::new();
    let mut seen_devs = HashSet::new();
    let mut resolved_mounts = BTreeMap::new();
    let mut volumes = Vec::new();
    let mut mac_root: Option<MacRootVolume> = None;

    for folder in folders.iter().take(MAX_DISK_FOLDERS) {
        if !seen_folders.insert(folder.as_str()) {
            continue;
        }
        let mount = if let Some(cached) = cached_mounts.get(folder) {
            cached.clone()
        } else {
            let resolved = resolve_mount(folder, &mut mac_root);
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
