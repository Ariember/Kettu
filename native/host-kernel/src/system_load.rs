//! Native system resource probes and command-output parsers for host load monitoring
//! and idle memory release.
//!
//! Runs on N-API's worker pool through `run_task` (`systemLoad.*`) so `/proc`, `/sys`,
//! cgroup v2, `statvfs`, `sysctlbyname`, Mach CPU counters, Win32 memory/CPU/disk/battery
//! queries, and macOS/Windows system command output parsing never block the Node.js event loop.

mod parse;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use std::collections::BTreeMap;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
const PLENTY_PERCENT: f64 = 20.0;
#[cfg(any(target_os = "linux", windows, test))]
const CRITICAL_PERCENT: f64 = 10.0;
const MAX_SANE_WATTS: f64 = 2_000.0;
const MAX_SANE_MILLIWATTS: u32 = 2_000_000;
const MAX_SAFE_INTEGER_U64: u64 = 9_007_199_254_740_991;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const MAX_DISK_FOLDERS: usize = 1_024;
#[cfg(any(target_os = "linux", target_os = "macos"))]
const MAX_PARENT_WALK: usize = 128;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MemoryReadingOutput {
    pub state: &'static str,
    pub available: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pressure: Option<i32>,
    pub total_bytes: Option<u64>,
    pub used_bytes: Option<u64>,
}

impl MemoryReadingOutput {
    const fn unknown(total_bytes: Option<u64>) -> Self {
        Self {
            state: "unknown",
            available: None,
            pressure: None,
            total_bytes,
            used_bytes: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CpuSampleOutput {
    pub at: u64,
    pub busy: f64,
    pub total: f64,
    pub cores: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ContainerLimitsOutput {
    pub cores: Option<f64>,
    pub memory: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CgroupMemoryOutput {
    pub used: u64,
    pub total: u64,
    pub state: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DiskMountInfo {
    pub dev_key: String,
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DiskVolumeOutput {
    pub path: String,
    pub name: String,
    pub free: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DiskVolumesOutput {
    pub volumes: Vec<DiskVolumeOutput>,
    pub resolved_mounts: BTreeMap<String, Option<DiskMountInfo>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CountersOutput {
    pub at: u64,
    pub values: Vec<(String, u64, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ParsedCountersOutput {
    pub values: Vec<(String, u64, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RaplPackageData {
    pub energy_uj: u64,
    pub max_energy_range_uj: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RaplSampleData {
    pub at: u64,
    pub packages: Vec<(String, RaplPackageData)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RaplProbeOutput {
    pub available: bool,
    pub sample: Option<RaplSampleData>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HostBatteryOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<u32>,
    pub charging: bool,
    pub on_battery: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minutes_left: Option<u32>,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BatteryPowerOutput {
    pub battery_watts: f64,
    pub battery_state: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HostPowerLoadOutput {
    pub system_watts: Option<f64>,
    pub cpu_watts: Option<f64>,
    pub battery_watts: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery_state: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AppleSmartBatteryOutput {
    pub absent: bool,
    pub power: Option<HostPowerLoadOutput>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LinuxPowerOutput {
    pub battery: Option<HostBatteryOutput>,
    pub power: Option<HostPowerLoadOutput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WindowsBatteryOutput {
    pub supported: bool,
    pub present: bool,
    pub battery: Option<HostBatteryOutput>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WindowsPowerOutput {
    pub supported: bool,
    pub present: bool,
    pub power: Option<HostPowerLoadOutput>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlatformInput {
    platform: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CpuInput {
    #[serde(default)]
    cgroup_cores: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskVolumesInput {
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    cached_mounts: BTreeMap<String, Option<DiskMountInfo>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContainerFlagInput {
    #[serde(default)]
    container: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OptionalRootInput {
    #[serde(default)]
    root: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinuxPowerInput {
    #[serde(default)]
    root: Option<String>,
    #[serde(default)]
    rapl_from: Option<RaplSampleData>,
    #[serde(default)]
    rapl_to: Option<RaplSampleData>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommandOutputInput {
    output: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MacAvailableInput {
    output: String,
    count: usize,
}

pub fn run(method: &str, input: Value) -> Result<Value, String> {
    match method {
        "systemLoad.readMemory" => {
            let parsed: PlatformInput = serde_json::from_value(input)
                .map_err(|_| "Invalid systemLoad.readMemory input".to_string())?;
            let out = read_memory_for_platform(&parsed.platform)?;
            encode(out, method)
        }
        "systemLoad.containerLimits" => {
            let parsed: PlatformInput = serde_json::from_value(input)
                .map_err(|_| "Invalid systemLoad.containerLimits input".to_string())?;
            let out = read_container_limits(&parsed.platform);
            encode(out, method)
        }
        "systemLoad.readCgroupMemory" => {
            expect_object_or_null(&input, method)?;
            let out = read_cgroup_memory();
            encode(out, method)
        }
        "systemLoad.readCpu" => {
            let parsed: CpuInput = if input.is_null() {
                CpuInput::default()
            } else {
                serde_json::from_value(input)
                    .map_err(|_| "Invalid systemLoad.readCpu input".to_string())?
            };
            let out = read_cpu(parsed.cgroup_cores)?;
            encode(out, method)
        }
        "systemLoad.readDiskVolumes" => {
            let parsed: DiskVolumesInput = serde_json::from_value(input)
                .map_err(|_| "Invalid systemLoad.readDiskVolumes input".to_string())?;
            let out = read_disk_volumes(&parsed.folders, &parsed.cached_mounts);
            encode(out, method)
        }
        "systemLoad.readIoCounters" => {
            let parsed: ContainerFlagInput = if input.is_null() {
                ContainerFlagInput::default()
            } else {
                serde_json::from_value(input)
                    .map_err(|_| "Invalid systemLoad.readIoCounters input".to_string())?
            };
            let out = read_io_counters(parsed.container)?;
            encode(out, method)
        }
        "systemLoad.readNetworkCounters" => {
            let parsed: ContainerFlagInput = if input.is_null() {
                ContainerFlagInput::default()
            } else {
                serde_json::from_value(input)
                    .map_err(|_| "Invalid systemLoad.readNetworkCounters input".to_string())?
            };
            let out = read_network_counters(parsed.container)?;
            encode(out, method)
        }
        "systemLoad.readRapl" => {
            let parsed: OptionalRootInput = if input.is_null() {
                OptionalRootInput::default()
            } else {
                serde_json::from_value(input)
                    .map_err(|_| "Invalid systemLoad.readRapl input".to_string())?
            };
            let out = read_rapl(parsed.root.as_deref())?;
            encode(out, method)
        }
        "systemLoad.readLinuxPower" => {
            let parsed: LinuxPowerInput = if input.is_null() {
                LinuxPowerInput::default()
            } else {
                serde_json::from_value(input)
                    .map_err(|_| "Invalid systemLoad.readLinuxPower input".to_string())?
            };
            let out = read_linux_power(
                parsed.root.as_deref(),
                parsed.rapl_from.as_ref(),
                parsed.rapl_to.as_ref(),
            )?;
            encode(out, method)
        }
        "systemLoad.readWindowsBattery" => {
            expect_object_or_null(&input, method)?;
            let out = read_windows_battery()?;
            encode(out, method)
        }
        "systemLoad.readWindowsPower" => {
            expect_object_or_null(&input, method)?;
            let out = read_windows_power()?;
            encode(out, method)
        }
        "systemLoad.parseIoreg" => {
            let parsed: CommandOutputInput = serde_json::from_value(input)
                .map_err(|_| "Invalid systemLoad.parseIoreg input".to_string())?;
            encode(
                ParsedCountersOutput {
                    values: parse::parse_ioreg(&parsed.output),
                },
                method,
            )
        }
        "systemLoad.parseNetstat" => {
            let parsed: CommandOutputInput = serde_json::from_value(input)
                .map_err(|_| "Invalid systemLoad.parseNetstat input".to_string())?;
            encode(
                ParsedCountersOutput {
                    values: parse::parse_netstat(&parsed.output),
                },
                method,
            )
        }
        "systemLoad.parseNetstatE" => {
            let parsed: CommandOutputInput = serde_json::from_value(input)
                .map_err(|_| "Invalid systemLoad.parseNetstatE input".to_string())?;
            encode(
                ParsedCountersOutput {
                    values: parse::parse_netstat_e(&parsed.output),
                },
                method,
            )
        }
        "systemLoad.parsePmset" => {
            let parsed: CommandOutputInput = serde_json::from_value(input)
                .map_err(|_| "Invalid systemLoad.parsePmset input".to_string())?;
            encode(parse::parse_pmset(&parsed.output), method)
        }
        "systemLoad.parseAppleSmartBattery" => {
            let parsed: CommandOutputInput = serde_json::from_value(input)
                .map_err(|_| "Invalid systemLoad.parseAppleSmartBattery input".to_string())?;
            encode(parse::parse_apple_smart_battery(&parsed.output), method)
        }
        "systemLoad.parseMacAvailable" => {
            let parsed: MacAvailableInput = serde_json::from_value(input)
                .map_err(|_| "Invalid systemLoad.parseMacAvailable input".to_string())?;
            let out = parse::parse_mac_available(&parsed.output, parsed.count)?;
            encode(out, method)
        }
        _ => Err(format!("Unsupported systemLoad operation: {method}")),
    }
}

fn expect_object_or_null(input: &Value, method: &str) -> Result<(), String> {
    if input.is_object() || input.is_null() {
        Ok(())
    } else {
        Err(format!("Invalid {method} input"))
    }
}

fn encode<T: Serialize>(value: T, method: &str) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|_| format!("Failed to encode {method} output"))
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(super) fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(super) fn available_cores() -> u32 {
    std::thread::available_parallelism()
        .map(|count| u32::try_from(count.get()).unwrap_or(u32::MAX))
        .unwrap_or(1)
        .max(1)
}

#[cfg(any(target_os = "linux", windows, test))]
pub(super) fn state_by_share(available_percent: f64) -> &'static str {
    if available_percent >= PLENTY_PERCENT {
        "plenty"
    } else if available_percent >= CRITICAL_PERCENT {
        "tight"
    } else {
        "critical"
    }
}

pub(super) fn round_watts(watts: f64) -> f64 {
    let rounded = (watts * 10.0).round() / 10.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

pub(super) fn sane_watts(value: Option<f64>, allow_zero: bool) -> Option<f64> {
    let watts = value?;
    if !watts.is_finite() {
        return None;
    }
    if if allow_zero {
        watts < 0.0
    } else {
        watts <= 0.0
    } {
        return None;
    }
    if watts > MAX_SANE_WATTS {
        return None;
    }
    Some(round_watts(watts))
}

pub(super) fn build_host_power_load(
    system_watts: Option<f64>,
    cpu_watts: Option<f64>,
    battery_watts: Option<f64>,
    battery_state: Option<&'static str>,
) -> Option<HostPowerLoadOutput> {
    let system_watts = sane_watts(system_watts, false);
    let cpu_watts = sane_watts(cpu_watts, false);
    let battery_watts = sane_watts(battery_watts, true);
    if system_watts.is_none() && cpu_watts.is_none() && battery_watts.is_none() {
        return None;
    }
    Some(HostPowerLoadOutput {
        system_watts,
        cpu_watts,
        battery_watts,
        battery_state: battery_watts.and(battery_state),
    })
}

fn host_platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "other"
    }
}

fn read_memory_for_platform(platform: &str) -> Result<MemoryReadingOutput, String> {
    if !matches!(platform, "darwin" | "linux" | "win32") {
        return Ok(MemoryReadingOutput::unknown(None));
    }
    if platform != host_platform() {
        return Err("Requested platform does not match native host".to_string());
    }
    #[cfg(target_os = "linux")]
    {
        linux::read_memory()
    }
    #[cfg(target_os = "macos")]
    {
        macos::read_memory()
    }
    #[cfg(windows)]
    {
        windows::read_memory()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Ok(MemoryReadingOutput::unknown(None))
    }
}

fn read_container_limits(platform: &str) -> Option<ContainerLimitsOutput> {
    if platform != "linux" {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        linux::container_limits()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn read_cgroup_memory() -> Option<CgroupMemoryOutput> {
    #[cfg(target_os = "linux")]
    {
        linux::read_cgroup_memory()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn read_cpu(cgroup_cores: Option<f64>) -> Result<CpuSampleOutput, String> {
    let valid_cgroup_cores = cgroup_cores.filter(|cores| cores.is_finite() && *cores > 0.0);
    #[cfg(target_os = "linux")]
    {
        linux::read_cpu(valid_cgroup_cores)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = valid_cgroup_cores;
        macos::read_cpu()
    }
    #[cfg(windows)]
    {
        let _ = valid_cgroup_cores;
        windows::read_cpu()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = valid_cgroup_cores;
        Err("Native CPU sampling is unsupported on this platform".to_string())
    }
}

fn read_disk_volumes(
    folders: &[String],
    cached_mounts: &BTreeMap<String, Option<DiskMountInfo>>,
) -> DiskVolumesOutput {
    if folders.is_empty() {
        return DiskVolumesOutput {
            volumes: Vec::new(),
            resolved_mounts: BTreeMap::new(),
        };
    }
    #[cfg(target_os = "linux")]
    {
        linux::read_disk_volumes(folders, cached_mounts)
    }
    #[cfg(target_os = "macos")]
    {
        macos::read_disk_volumes(folders, cached_mounts)
    }
    #[cfg(windows)]
    {
        windows::read_disk_volumes(folders, cached_mounts)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = cached_mounts;
        DiskVolumesOutput {
            volumes: Vec::new(),
            resolved_mounts: BTreeMap::new(),
        }
    }
}

fn read_io_counters(container: bool) -> Result<Option<CountersOutput>, String> {
    #[cfg(target_os = "linux")]
    {
        linux::read_io_counters(container)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = container;
        Ok(None)
    }
}

fn read_network_counters(container: bool) -> Result<Option<CountersOutput>, String> {
    #[cfg(target_os = "linux")]
    {
        linux::read_network_counters(container)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = container;
        Ok(None)
    }
}

fn validate_linux_root(root: Option<&str>, default: &'static str) -> Result<String, String> {
    match root {
        None => Ok(default.to_string()),
        Some(path) => {
            if path.is_empty() || path.contains('\0') || !path.starts_with('/') {
                return Err("Invalid Linux sysfs root path".to_string());
            }
            Ok(path.to_string())
        }
    }
}

fn read_rapl(root: Option<&str>) -> Result<RaplProbeOutput, String> {
    let resolved = validate_linux_root(root, "/sys/class/powercap")?;
    #[cfg(target_os = "linux")]
    {
        Ok(linux::read_rapl(&resolved))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = resolved;
        Ok(RaplProbeOutput {
            available: false,
            sample: None,
        })
    }
}

fn read_linux_power(
    root: Option<&str>,
    rapl_from: Option<&RaplSampleData>,
    rapl_to: Option<&RaplSampleData>,
) -> Result<LinuxPowerOutput, String> {
    let resolved = validate_linux_root(root, "/sys/class/power_supply")?;
    let cpu_watts = parse::rapl_watts(rapl_from, rapl_to);
    #[cfg(target_os = "linux")]
    {
        let (battery, battery_power) = linux::read_power_supplies(&resolved);
        let power = build_host_power_load(
            None,
            cpu_watts,
            battery_power.as_ref().map(|p| p.battery_watts),
            battery_power.as_ref().map(|p| p.battery_state),
        );
        Ok(LinuxPowerOutput { battery, power })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = resolved;
        let power = build_host_power_load(None, cpu_watts, None, None);
        Ok(LinuxPowerOutput {
            battery: None,
            power,
        })
    }
}

fn read_windows_battery() -> Result<WindowsBatteryOutput, String> {
    #[cfg(windows)]
    {
        windows::read_windows_battery()
    }
    #[cfg(not(windows))]
    {
        Ok(WindowsBatteryOutput {
            supported: false,
            present: false,
            battery: None,
        })
    }
}

fn read_windows_power() -> Result<WindowsPowerOutput, String> {
    #[cfg(windows)]
    {
        windows::read_windows_power()
    }
    #[cfg(not(windows))]
    {
        Ok(WindowsPowerOutput {
            supported: false,
            present: false,
            power: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_unknown_methods_and_invalid_inputs() {
        assert!(run("systemLoad.unknown", json!({})).is_err());
        assert!(run("systemLoad.readMemory", json!({})).is_err());
        assert!(run("systemLoad.readCgroupMemory", json!("bad")).is_err());
        assert!(run("systemLoad.readWindowsBattery", json!([])).is_err());
        assert!(run("systemLoad.readWindowsPower", json!(42)).is_err());
        assert!(run("systemLoad.readRapl", json!({ "root": "relative/path" })).is_err());
        assert!(run("systemLoad.readLinuxPower", json!({ "root": "/bad\0path" })).is_err());
        assert!(run("systemLoad.parseIoreg", json!({})).is_err());
        assert!(run("systemLoad.parseNetstat", json!({})).is_err());
        assert!(run("systemLoad.parseNetstatE", json!({})).is_err());
        assert!(run("systemLoad.parsePmset", json!({})).is_err());
        assert!(run("systemLoad.parseAppleSmartBattery", json!({})).is_err());
        assert!(
            run(
                "systemLoad.parseMacAvailable",
                json!({ "output": "not json", "count": 1 })
            )
            .is_err()
        );
    }

    #[test]
    fn handles_unknown_and_mismatched_platforms_cleanly() {
        let unknown = run("systemLoad.readMemory", json!({ "platform": "freebsd" }))
            .expect("unknown platform should return unknown reading");
        assert_eq!(unknown["state"], "unknown");
        assert!(unknown["available"].is_null());

        let mismatched_platform = if cfg!(windows) { "linux" } else { "win32" };
        assert!(
            run(
                "systemLoad.readMemory",
                json!({ "platform": mismatched_platform })
            )
            .is_err()
        );
    }

    #[test]
    fn dispatches_cross_platform_command_parsers_and_linux_rapl() {
        let netstat_e = run(
            "systemLoad.parseNetstatE",
            json!({ "output": "Interface Statistics\r\n\r\nBytes                 1000     500\r\n" }),
        )
        .expect("parseNetstatE should succeed");
        assert_eq!(netstat_e["values"], json!([["all", 1000, 500]]));

        let pmset = run(
            "systemLoad.parsePmset",
            json!({
                "output": "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t45%; discharging; 3:12 remaining present: true\n"
            }),
        )
        .expect("parsePmset should succeed");
        assert_eq!(
            pmset,
            json!({ "percent": 45, "charging": false, "onBattery": true, "minutesLeft": 192 })
        );

        let mac_avail = run(
            "systemLoad.parseMacAvailable",
            json!({ "output": "[25000000000, null, -5]", "count": 3 }),
        )
        .expect("parseMacAvailable should succeed");
        assert_eq!(mac_avail, json!([25_000_000_000u64, null, null]));

        let rapl_power = run(
            "systemLoad.readLinuxPower",
            json!({
                "raplFrom": {
                    "at": 1_000,
                    "packages": [["intel-rapl:0", { "energyUj": 90_000_000, "maxEnergyRangeUj": 100_000_000 }]]
                },
                "raplTo": {
                    "at": 3_000,
                    "packages": [["intel-rapl:0", { "energyUj": 20_000_000, "maxEnergyRangeUj": 100_000_000 }]]
                }
            }),
        )
        .expect("readLinuxPower with RAPL wraparound should succeed");
        assert_eq!(rapl_power["power"]["cpuWatts"], json!(15.0));
    }

    #[test]
    fn reads_current_host_cpu_and_memory() {
        let cpu = run("systemLoad.readCpu", json!({})).expect("native CPU sample should succeed");
        assert!(cpu["at"].as_u64().unwrap_or(0) > 0);
        assert!(cpu["cores"].as_u64().unwrap_or(0) >= 1);
        assert!(cpu["total"].as_f64().unwrap_or(0.0) >= cpu["busy"].as_f64().unwrap_or(0.0));

        let mem = run(
            "systemLoad.readMemory",
            json!({ "platform": host_platform() }),
        )
        .expect("native memory read should succeed");
        assert!(matches!(
            mem["state"].as_str(),
            Some("plenty" | "tight" | "critical" | "unknown")
        ));
        assert!(mem["totalBytes"].as_u64().unwrap_or(0) > 0);
    }

    #[test]
    fn reads_disk_volumes_for_current_dir_and_handles_empty_input() {
        let empty = run("systemLoad.readDiskVolumes", json!({ "folders": [] }))
            .expect("empty folder list should succeed");
        assert_eq!(empty["volumes"].as_array().map(Vec::len), Some(0));

        let cwd = std::env::current_dir().expect("cwd should exist");
        let cwd_str = cwd.to_string_lossy().to_string();
        let out = run(
            "systemLoad.readDiskVolumes",
            json!({ "folders": [cwd_str, "/nonexistent-kettu-probe-path-xyz"] }),
        )
        .expect("disk volume probe should succeed");
        let volumes = out["volumes"].as_array().expect("volumes array");
        assert_eq!(volumes.len(), 1);
        assert!(volumes[0]["total"].as_u64().unwrap_or(0) > 0);
    }
}
