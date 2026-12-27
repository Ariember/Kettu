//! Linux procfs, sysfs, cgroup v2, and `statvfs` probes.

use std::collections::{BTreeMap, HashSet};
use std::ffi::CString;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::parse::{
    PowerSupplyRaw, parse_cgroup_memory, parse_cpu_max, parse_cpu_usage, parse_diskstats,
    parse_io_stat, parse_meminfo, parse_net_dev, parse_proc_stat_cpu, parse_supplies,
    parse_supplies_power,
};
use super::{
    BatteryPowerOutput, CgroupMemoryOutput, ContainerLimitsOutput, CountersOutput, CpuSampleOutput,
    DiskMountInfo, DiskVolumeOutput, DiskVolumesOutput, HostBatteryOutput, MAX_DISK_FOLDERS,
    MAX_PARENT_WALK, MemoryReadingOutput, RaplPackageData, RaplProbeOutput, RaplSampleData,
    available_cores, epoch_ms, state_by_share,
};

const CGROUP_ROOT: &str = "/sys/fs/cgroup";
const MAX_SYSFS_READ_BYTES: u64 = 1024 * 1024;
const MAX_BLOCK_ENTRIES: usize = 1_024;
const MAX_NET_ENTRIES: usize = 1_024;
const MAX_POWER_SUPPLY_ENTRIES: usize = 64;
const MAX_RAPL_ENTRIES: usize = 128;

fn read_bounded(path: impl AsRef<Path>) -> Result<String, std::io::Error> {
    let file = File::open(path)?;
    let mut out = String::new();
    file.take(MAX_SYSFS_READ_BYTES).read_to_string(&mut out)?;
    Ok(out)
}

pub(super) fn read_memory() -> Result<MemoryReadingOutput, String> {
    let text = read_bounded("/proc/meminfo")
        .map_err(|_| "Could not read Linux /proc/meminfo".to_string())?;
    let Some((total, available)) = parse_meminfo(&text) else {
        return Ok(MemoryReadingOutput::unknown(None));
    };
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

pub(super) fn container_limits() -> Option<ContainerLimitsOutput> {
    let marked = Path::new("/.dockerenv").exists() || Path::new("/run/.containerenv").exists();
    if !marked {
        return None;
    }
    let cpu_max = read_bounded(format!("{CGROUP_ROOT}/cpu.max")).ok();
    let memory_max = read_bounded(format!("{CGROUP_ROOT}/memory.max")).ok();
    Some(ContainerLimitsOutput {
        cores: cpu_max.as_deref().and_then(parse_cpu_max),
        memory: memory_max.as_deref().is_some_and(|raw| raw.trim() != "max"),
    })
}

pub(super) fn read_cgroup_memory() -> Option<CgroupMemoryOutput> {
    let max = read_bounded(format!("{CGROUP_ROOT}/memory.max")).unwrap_or_default();
    let current = read_bounded(format!("{CGROUP_ROOT}/memory.current")).unwrap_or_default();
    let stat_text = read_bounded(format!("{CGROUP_ROOT}/memory.stat")).unwrap_or_default();
    parse_cgroup_memory(&max, &current, &stat_text)
}

pub(super) fn read_cpu(cgroup_cores: Option<f64>) -> Result<CpuSampleOutput, String> {
    let cores = available_cores();
    if let Some(limit_cores) = cgroup_cores {
        let text = read_bounded(format!("{CGROUP_ROOT}/cpu.stat"))
            .map_err(|_| "Could not read Linux cgroup cpu.stat".to_string())?;
        if let Some(usage_usec) = parse_cpu_usage(&text) {
            let at = epoch_ms();
            return Ok(CpuSampleOutput {
                at,
                busy: usage_usec as f64,
                total: (at as f64) * 1_000.0 * limit_cores,
                cores,
            });
        }
    }
    let text =
        read_bounded("/proc/stat").map_err(|_| "Could not read Linux /proc/stat".to_string())?;
    let (busy, total) =
        parse_proc_stat_cpu(&text).ok_or_else(|| "Could not parse Linux /proc/stat".to_string())?;
    Ok(CpuSampleOutput {
        at: epoch_ms(),
        busy: busy as f64,
        total: total as f64,
        cores,
    })
}

fn resolve_mount(folder: &str) -> Option<DiskMountInfo> {
    if folder.is_empty() || folder.contains('\0') {
        return None;
    }
    let meta = fs::metadata(folder).ok()?;
    let dev = meta.dev();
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
    Some(DiskMountInfo {
        dev_key: dev.to_string(),
        name: path.clone(),
        path,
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

fn device_backed_entries(root: &str, limit: usize) -> HashSet<String> {
    let Ok(entries) = fs::read_dir(root) else {
        return HashSet::new();
    };
    let mut found = HashSet::new();
    for entry in entries.take(limit).flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if entry.path().join("device").exists() {
            found.insert(name_str.to_string());
        }
    }
    found
}

pub(super) fn read_io_counters(container: bool) -> Result<Option<CountersOutput>, String> {
    if container {
        let Ok(text) = read_bounded(format!("{CGROUP_ROOT}/io.stat")) else {
            return Ok(None);
        };
        return Ok(Some(CountersOutput {
            at: epoch_ms(),
            values: parse_io_stat(&text),
        }));
    }
    let text = read_bounded("/proc/diskstats")
        .map_err(|_| "Could not read Linux /proc/diskstats".to_string())?;
    let disks = device_backed_entries("/sys/block", MAX_BLOCK_ENTRIES);
    Ok(Some(CountersOutput {
        at: epoch_ms(),
        values: parse_diskstats(&text, &disks),
    }))
}

pub(super) fn read_network_counters(container: bool) -> Result<Option<CountersOutput>, String> {
    let text = read_bounded("/proc/net/dev")
        .map_err(|_| "Could not read Linux /proc/net/dev".to_string())?;
    let values = if container {
        parse_net_dev(&text, None)
    } else {
        let physical = device_backed_entries("/sys/class/net", MAX_NET_ENTRIES);
        parse_net_dev(&text, (!physical.is_empty()).then_some(&physical))
    };
    Ok(Some(CountersOutput {
        at: epoch_ms(),
        values,
    }))
}

fn is_indexed_prefix(name: &str, prefix: &str) -> bool {
    let Some(suffix) = name.strip_prefix(prefix) else {
        return false;
    };
    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
}

fn read_rapl_domains(root: &Path, names: &[String]) -> Vec<(String, RaplPackageData)> {
    let mut packages = Vec::new();
    for entry in names {
        let dir = root.join(entry);
        let domain_name = read_bounded(dir.join("name")).ok();
        if let Some(raw_name) = domain_name.as_deref().map(str::trim)
            && !raw_name.is_empty()
            && !is_indexed_prefix(raw_name, "package-")
        {
            continue;
        }
        let Ok(energy_text) = read_bounded(dir.join("energy_uj")) else {
            continue;
        };
        let trimmed = energy_text.trim();
        if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(energy_uj) = trimmed.parse::<u64>() else {
            continue;
        };
        let max_energy_range_uj =
            read_bounded(dir.join("max_energy_range_uj"))
                .ok()
                .and_then(|raw| {
                    let t = raw.trim();
                    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
                        return None;
                    }
                    t.parse::<u64>().ok().filter(|&v| v > 0)
                });
        packages.push((
            entry.clone(),
            RaplPackageData {
                energy_uj,
                max_energy_range_uj,
            },
        ));
    }
    packages
}

pub(super) fn read_rapl(root: &str) -> RaplProbeOutput {
    let root_path = Path::new(root);
    let Ok(entries) = fs::read_dir(root_path) else {
        return RaplProbeOutput {
            available: false,
            sample: None,
        };
    };
    let mut msr = Vec::new();
    let mut mmio = Vec::new();
    for entry in entries.take(MAX_RAPL_ENTRIES).flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if is_indexed_prefix(name_str, "intel-rapl:") {
            msr.push(name_str.to_string());
        } else if is_indexed_prefix(name_str, "intel-rapl-mmio:") {
            mmio.push(name_str.to_string());
        }
    }
    let mut packages = if !msr.is_empty() {
        read_rapl_domains(root_path, &msr)
    } else {
        Vec::new()
    };
    if packages.is_empty() && !mmio.is_empty() {
        packages = read_rapl_domains(root_path, &mmio);
    }
    if packages.is_empty() {
        return RaplProbeOutput {
            available: false,
            sample: None,
        };
    }
    RaplProbeOutput {
        available: true,
        sample: Some(RaplSampleData {
            at: epoch_ms(),
            packages,
        }),
    }
}

pub(super) fn read_power_supplies(
    root: &str,
) -> (Option<HostBatteryOutput>, Option<BatteryPowerOutput>) {
    let root_path = Path::new(root);
    let Ok(entries) = fs::read_dir(root_path) else {
        return (None, None);
    };

    let mut supplies = Vec::new();
    for entry in entries.take(MAX_POWER_SUPPLY_ENTRIES).flatten() {
        let dir = entry.path();
        let supply_type = read_bounded(dir.join("type")).unwrap_or_default();
        supplies.push(PowerSupplyRaw {
            supply_type,
            online: read_bounded(dir.join("online")).ok(),
            status: read_bounded(dir.join("status")).ok(),
            capacity: read_bounded(dir.join("capacity")).ok(),
            energy_now: read_bounded(dir.join("energy_now")).ok(),
            energy_full: read_bounded(dir.join("energy_full")).ok(),
            power_now: read_bounded(dir.join("power_now")).ok(),
            charge_now: read_bounded(dir.join("charge_now")).ok(),
            charge_full: read_bounded(dir.join("charge_full")).ok(),
            current_now: read_bounded(dir.join("current_now")).ok(),
            voltage_now: read_bounded(dir.join("voltage_now")).ok(),
        });
    }

    (parse_supplies(&supplies), parse_supplies_power(&supplies))
}
