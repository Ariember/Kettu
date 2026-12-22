// Host load orchestration over the native Rust host kernel (`systemLoad.*` and
// `network.windowsAdapters`) and bounded system commands (`runSystemCommand` -> Rust `exec.rs`).
// Keeps only sampling coordination, mount/purgeable/battery/power caches, Windows fallback
// throttling and deduplicated failure logging in Node.js.

import os from 'node:os'
import type { HostBattery, HostLoad, HostPowerLoad } from '@shared/host-load'
import type { MemoryState } from '@shared/idle-release'
import type { Platform } from '@shared/platform'
import { readMemoryDetailed, type MemoryReading } from '../idle-release'
import { runSystemCommand } from '../native-exec'
import { nativeTask } from '../native-kernel'
import {
  readWindowsNetworkAdapters,
  resolveWindowsNetstatPath,
  selectWindowsNetworkCounters,
  WindowsNetworkSampler,
  windowsNetworkRates,
  type WindowsNetworkAdapter,
} from './windows-network'

/** Busy and total times of the cores, or a container's CPU use, at one moment. */
export interface CpuSample {
  at: number
  busy: number
  total: number
}

/** The share of the time between two samples the CPU was busy, 0 to 100. */
export function cpuPercent(from: CpuSample, to: CpuSample): number {
  const total = to.total - from.total
  if (!(total > 0)) return 0
  return Math.min(100, Math.max(0, ((to.busy - from.busy) / total) * 100))
}

/** Two byte counters, such as read and written, of each disk or interface, at one moment. */
export interface Counters {
  at: number
  values: Map<string, [number, number]>
}

/**
 * Bytes per second of the two counters between two readings, over the disks or interfaces both
 * have. Null when a counter went back, which a reset or a wrap does, so a reading is skipped
 * rather than shown negative or as a spike; and when the two share none.
 */
export function counterRates(from: Counters, to: Counters): [number, number] | null {
  const seconds = (to.at - from.at) / 1000
  if (!(seconds > 0)) return null
  let first = 0
  let second = 0
  let shared = 0
  for (const [key, [a, b]] of to.values) {
    const before = from.values.get(key)
    if (!before) continue
    const da = a - before[0]
    const db = b - before[1]
    if (!(da >= 0 && db >= 0)) return null
    first += da
    second += db
    shared++
  }
  if (shared === 0) return null
  return [Math.round(first / seconds), Math.round(second / seconds)]
}

/** One Linux RAPL package domain counter reading, in microjoules. */
export interface RaplPackage {
  energyUj: number
  maxEnergyRangeUj: number | null
}

/** Snapshot of all readable top-level Linux RAPL CPU package domains at one instant. */
export interface RaplSample {
  at: number
  packages: Array<[string, RaplPackage]>
}

/** Signature compatible with `nativeTask`, injectable for unit tests. */
export type SystemLoadTaskRunner = <T>(
  method: string,
  input: unknown,
  stdout?: string,
) => Promise<T>

interface NativeCpuSample {
  at: number
  busy: number
  total: number
  cores: number
}

interface NativeCgroupMemory {
  used: number
  total: number
  state: MemoryState
}

interface NativeMountInfo {
  devKey: string
  path: string
  name: string
}

interface Volume {
  path: string
  name: string
  free: number
  total: number
}

interface NativeDiskVolumesOutput {
  volumes: Volume[]
  resolvedMounts: Record<string, NativeMountInfo | null>
}

interface NativeCountersOutput {
  values: Array<[string, number, number]>
}

interface NativeRaplProbeOutput {
  available: boolean
  sample: RaplSample | null
}

interface NativeLinuxPowerOutput {
  battery: HostBattery | null
  power: HostPowerLoad | null
}

interface NativeAppleSmartBatteryOutput {
  absent: boolean
  power: HostPowerLoad | null
}

interface NativeWindowsBatteryOutput {
  supported: boolean
  present: boolean
  battery: HostBattery | null
}

interface NativeWindowsPowerOutput {
  supported: boolean
  present: boolean
  power: HostPowerLoad | null
}

type WindowsAdaptersProbe =
  | { status: 'ok'; adapters: WindowsNetworkAdapter[] }
  | { status: 'cancelled' }
  | { status: 'failed' }

// Foundation's figure for a volume's space available to important files, which Finder shows.
const MAC_AVAILABLE_SCRIPT = `function run(argv) {
  ObjC.import('Foundation')
  return JSON.stringify(argv.map((p) => {
    const out = Ref()
    const ok = $.NSURL.fileURLWithPath(p).getResourceValueForKeyError(out, $.NSURLVolumeAvailableCapacityForImportantUsageKey, null)
    return ok && out[0] ? Number(out[0].js) : null
  }))
}`

const POWER_TIMEOUT_MS = 3_000
// The purgeable space changes slowly and reading it starts a process, so once a minute is enough.
const PURGEABLE_MS = 60_000
// The battery and power readings change slowly, so caching for 10s avoids redundant probes.
const BATTERY_MS = 10_000
// Minimum interval (ms) between Windows `netstat.exe -e` fallback runs; reuses previous counters meanwhile.
const WIN_NETSTAT_MIN_MS = 5_000
// Cooldown (ms) after a Windows native network adapter read fails; falls back to netstat -e meanwhile.
const WIN_NET_SAMPLER_COOLDOWN_MS = 60_000

async function run(file: string, args: string[], timeoutMs = 5_000): Promise<string> {
  return (await runSystemCommand(file, args, { timeoutMs })).stdout
}

function toCounterMap(raw: NativeCountersOutput | null): Map<string, [number, number]> | null {
  if (!raw || !Array.isArray(raw.values)) return null
  const values = new Map<string, [number, number]>()
  for (const [key, first, second] of raw.values) {
    if (typeof key === 'string' && Number.isFinite(first) && Number.isFinite(second)) {
      values.set(key, [first, second])
    }
  }
  return values
}

export interface ContainerLimits {
  /** The CPU limit in cores; null without one. */
  cores: number | null
  /** Whether the group has a memory limit. */
  memory: boolean
}

/** What reading the computer needs from the host. */
export interface SystemReaderDeps {
  platform: Platform
  /** The folders whose volumes count: the projects' and Kettu's data folder. */
  folders(): string[]
  /** Whether the computer runs on battery, as main says on Windows; null when unknown. */
  onBattery(): boolean | null
  readMemory?: (platform: Platform) => Promise<MemoryReading>
  /** Optional container-limit probe override (defaults to native Linux container detection). */
  readContainerLimits?: (platform: Platform) => Promise<ContainerLimits | null>
  /** Injectable bounded command runner for macOS system tools and Windows netstat -e fallback. */
  readCommand?: (file: string, args: string[], timeoutMs?: number) => Promise<string>
  /** Injectable Windows network adapter probe (defaults to the native Rust host kernel). */
  readWindowsNetwork?: () => Promise<WindowsNetworkAdapter[] | null>
  /** Injectable native host-kernel task runner (defaults to `nativeTask`). */
  nativeTask?: SystemLoadTaskRunner
  log(level: 'warn', message: string): void
}

/** The counters a load is measured between: the CPU's, the disks', the network's and RAPL's. */
export interface LoadSample {
  cpu: CpuSample
  io: Counters | null
  network: Counters | null
  rapl?: RaplSample | null
}

/** Reads the whole computer; only the purgeable space and cached battery/power probes are kept, until `forget`. */
export class SystemReader {
  private readonly mountCache = new Map<string, NativeMountInfo | null>()
  private container: Promise<ContainerLimits | null> | null = null
  private failed = new Set<string>()
  private lastCores: number | null = null
  /** macOS: purgeable bytes per volume path on top of `statvfs`, as last read. */
  private purgeable = new Map<string, number>()
  private purgeableAt = 0
  private purgeableRead: Promise<void> | null = null
  private batteryRead: { at: number; battery: Promise<HostBattery | null> } | null = null
  private macBatteryPowerAbsent = false
  private raplUnavailable = false
  private winPowerUnavailable = false
  private winPowerRead: { at: number; power: Promise<HostPowerLoad | null> } | null = null
  /** Native Windows network adapter sampler, closed and released in `forget()` when idle. */
  private winNetSampler: WindowsNetworkSampler | null = null
  /** Bumped in `forget()` so cancelled in-flight reads do not trigger cooldown or fallback. */
  private winNetGeneration = 0
  /** Timestamp when Windows native adapter sampling last failed; 0 when not cooling down. */
  private winNetSamplerFailedAt = 0
  /** Cached `netstat.exe -e` snapshot with its real capture timestamp during fallback throttling. */
  private winNetstatRead: Counters | null = null
  /** Most recent valid Windows network rate, reused across throttled `netstat -e` frames. */
  private winLastNetworkRate: { at: number; rate: [number, number] } | null = null

  constructor(private readonly deps: SystemReaderDeps) {}

  forgetMounts(): void {
    this.mountCache.clear()
  }

  /** Drops what it kept, once nobody watches. */
  forget(): void {
    this.purgeable.clear()
    this.purgeableAt = 0
    this.batteryRead = null
    this.macBatteryPowerAbsent = false
    this.raplUnavailable = false
    this.winPowerUnavailable = false
    this.winPowerRead = null
    this.lastCores = null
    this.winNetGeneration++
    this.winNetSampler?.close()
    this.winNetSampler = null
    this.winNetSamplerFailedAt = 0
    this.winNetstatRead = null
    this.winLastNetworkRate = null
  }

  /** The counters now. */
  async sample(): Promise<LoadSample> {
    const [cpu, io, network, rapl] = await Promise.all([
      this.cpuSample(),
      this.counters('io', () => this.ioValues()),
      this.networkCounters(),
      this.raplSample(),
    ])
    return { cpu, io, network, ...(rapl ? { rapl } : {}) }
  }

  /** The load between two samples, and the rest as it is now. */
  async read(from: LoadSample, to: LoadSample): Promise<HostLoad> {
    const limits = await this.limits()
    const [memory, disk, batteryAndPower] = await Promise.all([
      this.memory(limits),
      this.disk(),
      limits
        ? Promise.resolve<{ battery: HostBattery | null; power: HostPowerLoad | null }>({
            battery: null,
            power: null,
          })
        : this.batteryAndPower(from, to),
    ])
    const { battery, power } = batteryAndPower
    const io = from.io && to.io ? counterRates(from.io, to.io) : null
    const network = this.networkRates(from.network, to.network)
    return {
      at: Date.now(),
      cpu: {
        percent: Math.round(cpuPercent(from.cpu, to.cpu) * 10) / 10,
        cores: limits?.cores ?? this.lastCores ?? Math.max(1, os.availableParallelism()),
      },
      memory: { used: memory.used, total: memory.total, state: memory.state },
      ...(disk ? { disk: { name: disk.name, free: disk.free, total: disk.total } } : {}),
      ...(io ? { io: { readPerSecond: io[0], writePerSecond: io[1] } } : {}),
      ...(network ? { network: { receivePerSecond: network[0], sendPerSecond: network[1] } } : {}),
      ...(battery ? { battery } : {}),
      ...(power ? { power } : {}),
      ...(limits ? { container: true as const } : {}),
    }
  }

  private runNative<T>(method: string, input: unknown, stdout?: string): Promise<T> {
    return (this.deps.nativeTask ?? nativeTask)<T>(method, input, stdout)
  }

  private limits(): Promise<ContainerLimits | null> {
    if (!this.container) {
      const tracked = Promise.resolve()
        .then(() =>
          this.deps.readContainerLimits
            ? this.deps.readContainerLimits(this.deps.platform)
            : this.runNative<ContainerLimits | null>('systemLoad.containerLimits', {
                platform: this.deps.platform,
              }),
        )
        .catch((error: unknown) => {
          if (this.container === tracked) this.container = null
          throw error
        })
      this.container = tracked
    }
    return this.container
  }

  /** A sample to measure the CPU from, the container's when it has a CPU limit. */
  private async cpuSample(): Promise<CpuSample> {
    const limits = await this.limits()
    const sample = await this.runNative<NativeCpuSample>('systemLoad.readCpu', {
      cgroupCores: limits?.cores ?? null,
    })
    if (typeof sample.cores === 'number' && Number.isFinite(sample.cores) && sample.cores >= 1) {
      this.lastCores = Math.trunc(sample.cores)
    }
    return { at: sample.at, busy: sample.busy, total: sample.total }
  }

  private async counters(
    what: 'io' | 'network',
    read: () => Promise<Map<string, [number, number]> | null>,
  ): Promise<Counters | null> {
    try {
      const values = await read()
      this.failed.delete(what)
      return values ? { at: Date.now(), values } : null
    } catch (error) {
      this.warnOnce(what, `Could not read the ${what} counters: ${(error as Error).message}`)
      return null
    }
  }

  /** The disks' counters; null where they are not read, on Windows. */
  private async ioValues(): Promise<Map<string, [number, number]> | null> {
    const { platform } = this.deps
    const limits = await this.limits()
    if (limits || platform === 'linux') {
      const raw = await this.runNative<NativeCountersOutput | null>('systemLoad.readIoCounters', {
        container: Boolean(limits),
      })
      return toCounterMap(raw)
    }
    if (platform === 'darwin') {
      const stdout = await this.exec('/usr/sbin/ioreg', [
        '-c',
        'IOBlockStorageDriver',
        '-r',
        '-k',
        'Statistics',
        '-d',
        '1',
      ])
      const raw = await this.runNative<NativeCountersOutput>('systemLoad.parseIoreg', {}, stdout)
      return toCounterMap(raw)
    }
    return null
  }

  /** Computes network rates between two snapshots with per-adapter clamping and fallback throttling on Windows. */
  private networkRates(from: Counters | null, to: Counters | null): [number, number] | null {
    if (!from || !to) return null
    if (this.deps.platform !== 'win32') return counterRates(from, to)
    // Preserve the recent rate while netstat -e fallback reuses a throttled snapshot.
    if (from === to || from.at === to.at) {
      if (
        this.winLastNetworkRate &&
        Date.now() - this.winLastNetworkRate.at <= WIN_NETSTAT_MIN_MS * 2
      ) {
        return this.winLastNetworkRate.rate
      }
      return null
    }
    const rate = windowsNetworkRates(from, to)
    if (rate) this.winLastNetworkRate = { at: to.at, rate }
    return rate
  }

  /** Samples network counters: Windows returns native per-adapter counters or throttled netstat fallback. */
  private async networkCounters(): Promise<Counters | null> {
    if (this.deps.platform === 'win32') {
      try {
        return await this.windowsNetworkCounters()
      } catch {
        this.warnOnce('network', 'Could not read the Windows network counters.')
        return null
      }
    }
    return this.counters('network', () => this.networkValues())
  }

  /** The network's counters, a container's its own since `/proc/net/dev` follows its namespace. */
  private async networkValues(): Promise<Map<string, [number, number]> | null> {
    const { platform } = this.deps
    if (platform === 'darwin') {
      const stdout = await this.exec('/usr/sbin/netstat', ['-ibn'])
      const raw = await this.runNative<NativeCountersOutput>('systemLoad.parseNetstat', {}, stdout)
      return toCounterMap(raw)
    }
    if (platform === 'linux') {
      const limits = await this.limits()
      const raw = await this.runNative<NativeCountersOutput | null>(
        'systemLoad.readNetworkCounters',
        { container: Boolean(limits) },
      )
      return toCounterMap(raw)
    }
    return null
  }

  /**
   * Windows network counter sampling:
   * 1. Reads per-adapter counters from the native Rust host kernel and filters virtual, TUN, VPN,
   *    container and loopback interfaces (with three-tier selection fallback inside);
   * 2. When native reading fails or yields no usable adapters, logs a sanitized warning, enters
   *    cooldown, and falls back to `netstat.exe -e`.
   */
  private async windowsNetworkCounters(): Promise<Counters | null> {
    const generation = this.winNetGeneration
    const probe = await this.readWindowsAdapters(generation)
    if (probe.status === 'cancelled' || generation !== this.winNetGeneration) return null
    if (probe.status === 'ok') {
      const values = selectWindowsNetworkCounters(probe.adapters)
      if (values.size > 0) {
        this.winNetSamplerFailedAt = 0
        this.winNetstatRead = null
        this.failed.delete('windows-network')
        this.failed.delete('network')
        return { at: Date.now(), values }
      }
      this.recordWindowsNetworkFailure()
    }

    // In non-Windows tests that inject only `readWindowsNetwork`, skip invoking real `netstat.exe`.
    if (this.deps.readWindowsNetwork && !this.deps.readCommand && process.platform !== 'win32') {
      return null
    }
    return this.windowsNetstatFallback(generation)
  }

  private recordWindowsNetworkFailure(): void {
    this.winNetSamplerFailedAt = Date.now()
    this.warnOnce(
      'windows-network',
      'Could not read Windows network adapters natively; falling back to netstat.',
    )
  }

  /** Reads a Windows adapter snapshot, skipping native calls during the failure cooldown window. */
  private async readWindowsAdapters(generation: number): Promise<WindowsAdaptersProbe> {
    const now = Date.now()
    if (
      this.winNetSamplerFailedAt > 0 &&
      now - this.winNetSamplerFailedAt < WIN_NET_SAMPLER_COOLDOWN_MS
    ) {
      return { status: 'failed' }
    }

    this.winNetSampler ??= new WindowsNetworkSampler(
      this.deps.readWindowsNetwork
        ? { readAdapters: this.deps.readWindowsNetwork }
        : this.deps.nativeTask
          ? {
              readAdapters: () =>
                readWindowsNetworkAdapters((method, input) => this.runNative(method, input)),
            }
          : undefined,
    )
    const adapters = await this.winNetSampler.sample()
    if (generation !== this.winNetGeneration) return { status: 'cancelled' }

    if (!adapters || adapters.length === 0) {
      this.recordWindowsNetworkFailure()
      return { status: 'failed' }
    }
    return { status: 'ok', adapters }
  }

  /** Windows fallback: reads aggregate bytes via `netstat.exe -e`, preserving the original timestamp. */
  private async windowsNetstatFallback(generation: number): Promise<Counters | null> {
    const now = Date.now()
    if (
      this.winNetstatRead &&
      this.winLastNetworkRate !== null &&
      now - this.winNetstatRead.at < WIN_NETSTAT_MIN_MS
    ) {
      return this.winNetstatRead
    }
    const stdout = await this.exec(resolveWindowsNetstatPath(), ['-e'])
    if (generation !== this.winNetGeneration) return null
    const parsed = await this.runNative<NativeCountersOutput>(
      'systemLoad.parseNetstatE',
      {},
      stdout,
    )
    if (generation !== this.winNetGeneration) return null
    const values = toCounterMap(parsed) ?? new Map<string, [number, number]>()
    const reading: Counters = { at: Date.now(), values }
    if (values.size > 0) this.winNetstatRead = reading
    return reading
  }

  private async memory(
    limits: ContainerLimits | null,
  ): Promise<{ state: MemoryState; used: number; total: number }> {
    if (limits?.memory) {
      const read = await this.runNative<NativeCgroupMemory | null>(
        'systemLoad.readCgroupMemory',
        {},
      )
      if (read) {
        return { state: read.state, used: read.used, total: read.total }
      }
    }
    if (this.deps.readMemory) {
      const total = os.totalmem()
      let reading: MemoryReading
      try {
        reading = await this.deps.readMemory(this.deps.platform)
        this.failed.delete('memory')
      } catch (error) {
        this.warnOnce('memory', `Could not read the system's memory: ${(error as Error).message}`)
        reading = { state: 'unknown', available: null }
      }
      const used =
        reading.available === null
          ? total - os.freemem()
          : Math.round(total * (1 - reading.available / 100))
      return { state: reading.state, used: Math.max(0, used), total }
    }

    try {
      const detailed = await readMemoryDetailed(this.deps.platform, (method, input) =>
        this.runNative(method, input),
      )
      this.failed.delete('memory')
      const total = detailed.totalBytes ?? os.totalmem()
      const used =
        detailed.usedBytes !== null
          ? detailed.usedBytes
          : detailed.available === null
            ? total - os.freemem()
            : Math.round(total * (1 - detailed.available / 100))
      return { state: detailed.state, used: Math.max(0, used), total }
    } catch (error) {
      this.warnOnce('memory', `Could not read the system's memory: ${(error as Error).message}`)
      const total = os.totalmem()
      return { state: 'unknown', used: Math.max(0, total - os.freemem()), total }
    }
  }

  /** Of the volumes with a project or Kettu's data, the one with the least free space. */
  private async disk(): Promise<Volume | null> {
    const folders = [...new Set(this.deps.folders())]
    if (folders.length === 0) return null
    const result = await this.runNative<NativeDiskVolumesOutput>('systemLoad.readDiskVolumes', {
      folders,
      cachedMounts: Object.fromEntries(this.mountCache),
    })
    if (result.resolvedMounts) {
      for (const [folder, mount] of Object.entries(result.resolvedMounts)) {
        this.mountCache.set(folder, mount)
      }
    }
    const volumes = result.volumes.map((volume) => ({ ...volume }))
    if (this.deps.platform === 'darwin' && volumes.length > 0) await this.addPurgeable(volumes)
    return volumes.sort((a, b) => a.free - b.free)[0] ?? null
  }

  private async addPurgeable(volumes: Volume[]): Promise<void> {
    const stale = Date.now() - this.purgeableAt >= PURGEABLE_MS
    const unread = volumes.some((volume) => !this.purgeable.has(volume.path))
    if ((stale || unread) && !this.purgeableRead) {
      const read = this.readPurgeable(volumes.map((volume) => ({ ...volume })))
      this.purgeableRead = read.finally(() => (this.purgeableRead = null))
    }
    // Only the first read waits, so the free space never jumps once shown.
    if (unread && this.purgeableRead) await this.purgeableRead
    for (const volume of volumes) volume.free += this.purgeable.get(volume.path) ?? 0
  }

  private async readPurgeable(volumes: Volume[]): Promise<void> {
    this.purgeableAt = Date.now()
    try {
      const paths = volumes.map((volume) => volume.path)
      const stdout = await this.exec('/usr/bin/osascript', [
        '-l',
        'JavaScript',
        '-e',
        MAC_AVAILABLE_SCRIPT,
        ...paths,
      ])
      const available = await this.runNative<(number | null)[]>(
        'systemLoad.parseMacAvailable',
        { count: paths.length },
        stdout,
      )
      this.purgeable.clear()
      volumes.forEach((volume, i) => {
        const value = available[i]
        this.purgeable.set(volume.path, value == null ? 0 : Math.max(0, value - volume.free))
      })
      this.failed.delete('purgeable')
    } catch (error) {
      for (const volume of volumes) {
        this.purgeable.set(volume.path, this.purgeable.get(volume.path) ?? 0)
      }
      this.warnOnce('purgeable', `Could not read the purgeable space: ${(error as Error).message}`)
    }
  }

  private exec(file: string, args: string[], timeoutMs?: number): Promise<string> {
    return (this.deps.readCommand ?? run)(file, args, timeoutMs)
  }

  private async raplSample(): Promise<RaplSample | null> {
    if (this.deps.platform !== 'linux' || this.raplUnavailable) return null
    if (await this.limits()) return null
    try {
      const probe = await this.runNative<NativeRaplProbeOutput>('systemLoad.readRapl', {})
      this.failed.delete('rapl')
      if (!probe.available) {
        this.raplUnavailable = true
        return null
      }
      if (!probe.sample || probe.sample.packages.length === 0) return null
      return { at: Date.now(), packages: probe.sample.packages }
    } catch (error) {
      this.warnOnce('rapl', `Could not read CPU power counters: ${(error as Error).message}`)
      return null
    }
  }

  private async batteryAndPower(
    from: LoadSample,
    to: LoadSample,
  ): Promise<{ battery: HostBattery | null; power: HostPowerLoad | null }> {
    if (this.deps.platform === 'linux') {
      try {
        const result = await this.runNative<NativeLinuxPowerOutput>('systemLoad.readLinuxPower', {
          raplFrom: from.rapl ?? null,
          raplTo: to.rapl ?? null,
        })
        this.failed.delete('battery')
        return { battery: result.battery, power: result.power }
      } catch (error) {
        this.warnOnce('battery', `Could not read the battery: ${(error as Error).message}`)
        return { battery: null, power: null }
      }
    }
    const [battery, power] = await Promise.all([
      this.recentBattery(),
      this.deps.platform === 'darwin'
        ? this.macPower()
        : this.deps.platform === 'win32'
          ? this.recentWindowsPower()
          : Promise.resolve(null),
    ])
    return { battery, power }
  }

  private async macPower(): Promise<HostPowerLoad | null> {
    if (this.macBatteryPowerAbsent) return null
    try {
      const stdout = await this.exec(
        '/usr/sbin/ioreg',
        ['-rc', 'AppleSmartBattery', '-d', '1'],
        POWER_TIMEOUT_MS,
      )
      const parsed = await this.runNative<NativeAppleSmartBatteryOutput>(
        'systemLoad.parseAppleSmartBattery',
        {},
        stdout,
      )
      this.failed.delete('power')
      if (parsed.absent) {
        this.macBatteryPowerAbsent = true
        return null
      }
      return parsed.power
    } catch (error) {
      this.warnOnce('power', `Could not read the power counters: ${(error as Error).message}`)
      return null
    }
  }

  private recentWindowsPower(): Promise<HostPowerLoad | null> {
    if (this.winPowerUnavailable) return Promise.resolve(null)
    const now = Date.now()
    if (!this.winPowerRead || now - this.winPowerRead.at >= BATTERY_MS) {
      this.winPowerRead = { at: now, power: this.windowsPower() }
    }
    return this.winPowerRead.power
  }

  private async windowsPower(): Promise<HostPowerLoad | null> {
    try {
      const result = await this.runNative<NativeWindowsPowerOutput>(
        'systemLoad.readWindowsPower',
        {},
      )
      this.failed.delete('power')
      if (!result.supported || !result.present) {
        this.winPowerUnavailable = true
        return null
      }
      return result.power
    } catch (error) {
      this.warnOnce('power', `Could not read the power counters: ${(error as Error).message}`)
      return null
    }
  }

  private recentBattery(): Promise<HostBattery | null> {
    const now = Date.now()
    if (!this.batteryRead || now - this.batteryRead.at >= BATTERY_MS) {
      this.batteryRead = { at: now, battery: this.battery() }
    }
    return this.batteryRead.battery
  }

  private async battery(): Promise<HostBattery | null> {
    try {
      if (this.deps.platform === 'darwin') {
        const stdout = await this.exec('/usr/bin/pmset', ['-g', 'batt'])
        const reading = await this.runNative<HostBattery | null>(
          'systemLoad.parsePmset',
          {},
          stdout,
        )
        this.failed.delete('battery')
        return reading
      }
      if (this.deps.platform === 'win32') {
        const result = await this.runNative<NativeWindowsBatteryOutput>(
          'systemLoad.readWindowsBattery',
          {},
        )
        this.failed.delete('battery')
        if (result.supported && result.present && result.battery) return result.battery
      }
    } catch (error) {
      this.warnOnce('battery', `Could not read the battery: ${(error as Error).message}`)
      return null
    }
    return this.deps.onBattery() ? { charging: false, onBattery: true } : null
  }

  private warnOnce(what: string, message: string): void {
    if (this.failed.has(what)) return
    this.failed.add(what)
    this.deps.log('warn', message)
  }
}
