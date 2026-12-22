import { afterEach, describe, expect, it, vi } from 'vitest'
import type { Platform } from '@shared/platform'
import { readMemory, readMemoryDetailed } from '../idle-release'
import { nativeTask } from '../native-kernel'
import { SystemReader, type ContainerLimits, type SystemLoadTaskRunner } from './system'

const HOST_PLATFORM = process.platform as Platform

describe('idle-release native Rust memory path', () => {
  it('reads current host memory directly through Rust systemLoad.readMemory', async () => {
    const detailed = await readMemoryDetailed(HOST_PLATFORM)
    expect(['plenty', 'tight', 'critical', 'unknown']).toContain(detailed.state)
    expect(detailed.totalBytes).toBeTypeOf('number')
    expect(detailed.totalBytes!).toBeGreaterThan(0)

    const summary = await readMemory(HOST_PLATFORM)
    expect(['plenty', 'tight', 'critical', 'unknown']).toContain(summary.state)
    if (HOST_PLATFORM === 'darwin') {
      expect(typeof summary.pressure).toBe('number')
    }
  })

  it('propagates native kernel errors loudly without silently falling back to Node', async () => {
    const failingNative: SystemLoadTaskRunner = async () => {
      throw new Error('Host kernel operation failed: systemLoad.readMemory')
    }
    await expect(readMemory(HOST_PLATFORM, failingNative)).rejects.toThrow(
      'Host kernel operation failed: systemLoad.readMemory',
    )
  })
})

describe('SystemReader real Rust production paths', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('samples and reads real host CPU, memory, and disk volumes through native Rust kernel', async () => {
    const logs: string[] = []
    const reader = new SystemReader({
      platform: HOST_PLATFORM,
      folders: () => [process.cwd()],
      onBattery: () => null,
      log: (_level, message) => logs.push(message),
    })

    const s1 = await reader.sample()
    await new Promise((resolve) => setTimeout(resolve, 40))
    const s2 = await reader.sample()
    const load = await reader.read(s1, s2)

    expect(load.cpu.cores).toBeGreaterThanOrEqual(1)
    expect(load.cpu.percent).toBeGreaterThanOrEqual(0)
    expect(load.cpu.percent).toBeLessThanOrEqual(100)
    expect(load.memory.total).toBeGreaterThan(0)
    expect(load.memory.used).toBeGreaterThanOrEqual(0)
    expect(load.memory.used).toBeLessThanOrEqual(load.memory.total)
    expect(load.disk).toBeDefined()
    expect(load.disk!.total).toBeGreaterThan(0)
    expect(load.disk!.free).toBeGreaterThanOrEqual(0)
    expect(logs).toEqual([])

    reader.forgetMounts()
    reader.forget()
  })

  it('routes macOS ioreg/netstat/pmset/AppleSmartBattery/osascript outputs through real Rust parsers and caches purgeable space', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(100_000)

    let ioregBlockStep = 0
    let netstatStep = 0
    let osascriptCalls = 0
    let pmsetCalls = 0
    const logs: string[] = []

    const reader = new SystemReader({
      platform: 'darwin',
      folders: () => ['/Users/dev/project'],
      onBattery: () => null,
      readContainerLimits: async () => null,
      readMemory: async () => ({ state: 'plenty', available: 60, pressure: 1 }),
      readCommand: async (file: string, args: string[]) => {
        if (file === '/usr/sbin/ioreg' && args.includes('IOBlockStorageDriver')) {
          const step = ioregBlockStep++
          return [
            '+-o IOBlockStorageDriver  <class IOBlockStorageDriver, id 0x1000003a1, registered>',
            `    "Statistics" = {"Bytes (Read)"=${10_000 + step * 20_000},"Bytes (Write)"=${5_000 + step * 6_000}}`,
          ].join('\n')
        }
        if (file === '/usr/sbin/netstat' && args[0] === '-ibn') {
          const step = netstatStep++
          return [
            'Name  Mtu   Network       Address            Ipkts Ierrs     Ibytes    Opkts Oerrs     Obytes  Coll',
            `lo0   16384 <Link#1>                        100000     0   99999999   100000     0   99999999     0`,
            `en0*  1500  <Link#4>      aa:bb:cc:dd:ee:ff   1200     0    ${100_000 + step * 40_000}      800     0     ${50_000 + step * 10_000}     0`,
            `utun0 1380  <Link#8>                           999     0    ${900_000 + step * 900_000}      999     0     ${900_000 + step * 900_000}     0`,
          ].join('\n')
        }
        if (file === '/usr/bin/pmset') {
          pmsetCalls++
          return "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1234)\t45%; discharging; 3:12 remaining present: true\n"
        }
        if (file === '/usr/sbin/ioreg' && args.includes('AppleSmartBattery')) {
          return [
            '+-o AppleSmartBattery  <class AppleSmartBattery>',
            '    "BatteryInstalled" = Yes',
            '    "ExternalConnected" = No',
            '    "IsCharging" = No',
            '    "Voltage" = 12000',
            '    "InstantAmperage" = 18446744073709550116',
            '    "PowerTelemetryData" = {"SystemLoad"=22400,"SystemPowerIn"=0}',
          ].join('\n')
        }
        if (file === '/usr/bin/osascript') {
          osascriptCalls++
          return JSON.stringify([25_000_000_000])
        }
        throw new Error(`unexpected command: ${file}`)
      },
      // Forward all parse* calls to the real compiled Rust addon while stubbing only host-OS disk volumes.
      nativeTask: async <T>(method: string, input: unknown, stdout?: string) => {
        if (method === 'systemLoad.readDiskVolumes') {
          return {
            volumes: [
              { path: '/', name: 'Macintosh HD', free: 10_000_000_000, total: 500_000_000_000 },
            ],
            resolvedMounts: {
              '/Users/dev/project': { devKey: '1', path: '/', name: 'Macintosh HD' },
            },
          } as T
        }
        return nativeTask<T>(method, input, stdout)
      },
      log: (_level, message) => logs.push(message),
    })

    const s1 = await reader.sample()
    await vi.advanceTimersByTimeAsync(2_000)
    const s2 = await reader.sample()
    const load = await reader.read(s1, s2)

    expect(load.io).toEqual({ readPerSecond: 10_000, writePerSecond: 3_000 })
    expect(load.network).toEqual({ receivePerSecond: 20_000, sendPerSecond: 5_000 })
    expect(load.disk).toEqual({
      name: 'Macintosh HD',
      free: 25_000_000_000,
      total: 500_000_000_000,
    })
    expect(load.battery).toEqual({
      percent: 45,
      charging: false,
      onBattery: true,
      minutesLeft: 192,
    })
    expect(load.power).toEqual({
      systemWatts: 22.4,
      cpuWatts: null,
      batteryWatts: 18,
      batteryState: 'discharging',
    })
    expect(osascriptCalls).toBe(1)
    expect(pmsetCalls).toBe(1)
    expect(logs).toEqual([])

    // Second read within cache windows reuses purgeable and pmset readings.
    await vi.advanceTimersByTimeAsync(2_000)
    await reader.read(s1, s2)
    expect(osascriptCalls).toBe(1)
    expect(pmsetCalls).toBe(1)
  })

  it('never invokes legacy PowerShell when readCommand is injected on Windows and retries transient native power failures', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(10_000)

    let powerAttempt = 0
    const commandsCalled: string[] = []
    const logs: string[] = []

    const reader = new SystemReader({
      platform: 'win32',
      folders: () => [],
      onBattery: () => null,
      readContainerLimits: async () => null,
      readMemory: async () => ({ state: 'plenty', available: 50 }),
      readWindowsNetwork: async () => [
        {
          id: '{WIFI}',
          name: 'WLAN',
          description: 'Intel(R) Wi-Fi 6E AX211',
          receivedBytes: 1_000,
          sentBytes: 500,
          status: 'Up',
          interfaceType: 71,
          hardwareInterface: true,
        },
      ],
      readCommand: async (file: string) => {
        commandsCalled.push(file)
        throw new Error(`unexpected command: ${file}`)
      },
      nativeTask: async <T>(method: string, input: unknown, stdout?: string) => {
        if (method === 'systemLoad.readWindowsBattery') {
          return {
            supported: true,
            present: true,
            battery: { percent: 82, charging: false, onBattery: true, minutesLeft: 120 },
          } as T
        }
        if (method === 'systemLoad.readWindowsPower') {
          powerAttempt++
          if (powerAttempt === 1) {
            throw new Error('Host kernel operation failed: systemLoad.readWindowsPower')
          }
          if (powerAttempt === 2) {
            return {
              supported: true,
              present: true,
              power: {
                systemWatts: null,
                cpuWatts: null,
                batteryWatts: 13.5,
                batteryState: 'discharging',
              },
            } as T
          }
          return { supported: true, present: false, power: null } as T
        }
        return nativeTask<T>(method, input, stdout)
      },
      log: (_level, message) => logs.push(message),
    })

    const s1 = await reader.sample()
    await vi.advanceTimersByTimeAsync(2_000)
    const s2 = await reader.sample()

    // First read: transient native power error logs once and does NOT permanently disable probing.
    const load1 = await reader.read(s1, s2)
    expect(load1.power).toBeUndefined()
    expect(load1.battery).toEqual({
      percent: 82,
      charging: false,
      onBattery: true,
      minutesLeft: 120,
    })
    expect(commandsCalled).toEqual([])
    expect(logs).toHaveLength(1)
    expect(logs[0]).toContain('Could not read the power counters')

    // After 10s cache window, native power probe retries and recovers.
    await vi.advanceTimersByTimeAsync(10_000)
    const load2 = await reader.read(s1, s2)
    expect(load2.power).toEqual({
      systemWatts: null,
      cpuWatts: null,
      batteryWatts: 13.5,
      batteryState: 'discharging',
    })
    expect(powerAttempt).toBe(2)

    // Explicit `present: false` marks unavailable and stops probing until `forget()`.
    await vi.advanceTimersByTimeAsync(10_000)
    const load3 = await reader.read(s1, s2)
    expect(load3.power).toBeUndefined()
    expect(powerAttempt).toBe(3)

    await vi.advanceTimersByTimeAsync(20_000)
    await reader.read(s1, s2)
    expect(powerAttempt).toBe(3)

    reader.forget()
    await reader.read(s1, s2)
    expect(powerAttempt).toBe(4)
  })

  it('retries transient RAPL and containerLimits errors while honoring explicit RAPL unavailability and Linux container semantics', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(50_000)

    let raplCalls = 0
    const logs: string[] = []
    const raplReader = new SystemReader({
      platform: 'linux',
      folders: () => [],
      onBattery: () => null,
      readContainerLimits: async () => null,
      readMemory: async () => ({ state: 'plenty', available: 50 }),
      nativeTask: async <T>(method: string, input: unknown, stdout?: string) => {
        if (method === 'systemLoad.readIoCounters' || method === 'systemLoad.readNetworkCounters') {
          return { at: Date.now(), values: [] } as T
        }
        if (method === 'systemLoad.readRapl') {
          raplCalls++
          if (raplCalls === 1) {
            throw new Error('Host kernel operation failed: systemLoad.readRapl')
          }
          if (raplCalls === 2) {
            return {
              available: true,
              sample: {
                at: Date.now(),
                packages: [
                  ['intel-rapl:0', { energyUj: 90_000_000, maxEnergyRangeUj: 100_000_000 }],
                ],
              },
            } as T
          }
          if (raplCalls === 3) {
            return {
              available: true,
              sample: {
                at: Date.now(),
                packages: [
                  ['intel-rapl:0', { energyUj: 20_000_000, maxEnergyRangeUj: 100_000_000 }],
                ],
              },
            } as T
          }
          return { available: false, sample: null } as T
        }
        // Let real Rust `readLinuxPower` compute RAPL wraparound wattage.
        return nativeTask<T>(method, input, stdout)
      },
      log: (_level, message) => logs.push(message),
    })

    // Transient RAPL error logs once and does NOT permanently disable RAPL.
    const r0 = await raplReader.sample()
    expect(r0.rapl).toBeUndefined()
    expect(logs).toHaveLength(1)

    // Subsequent samples recover and compute 15 W across 2s wraparound in Rust.
    await vi.advanceTimersByTimeAsync(2_000)
    const r1 = await raplReader.sample()
    await vi.advanceTimersByTimeAsync(2_000)
    const r2 = await raplReader.sample()
    const raplLoad = await raplReader.read(r1, r2)
    expect(raplLoad.power?.systemWatts).toBeNull()
    expect(raplLoad.power?.cpuWatts).toBe(15)

    // Explicit `available: false` stops probing until `forget()`.
    await raplReader.sample()
    expect(raplCalls).toBe(4)
    await raplReader.sample()
    expect(raplCalls).toBe(4)

    // macOS transient ioreg error logs once without setting absent; explicit absence caches until forget().
    let macPowerAttempt = 0
    const macLogs: string[] = []
    const macReader = new SystemReader({
      platform: 'darwin',
      folders: () => [],
      onBattery: () => null,
      readContainerLimits: async () => null,
      readMemory: async () => ({ state: 'plenty', available: 50, pressure: 1 }),
      readCommand: async (file: string, args: string[]) => {
        if (file === '/usr/sbin/ioreg' && args.includes('AppleSmartBattery')) {
          macPowerAttempt++
          if (macPowerAttempt === 1) throw new Error('transient ioreg timeout')
          if (macPowerAttempt === 2) {
            return [
              '+-o AppleSmartBattery  <class AppleSmartBattery>',
              '    "BatteryInstalled" = Yes',
              '    "ExternalConnected" = Yes',
              '    "IsCharging" = No',
              '    "Voltage" = 12000',
              '    "InstantAmperage" = 0',
              '    "PowerTelemetryData" = {"SystemPowerIn"=15200}',
            ].join('\n')
          }
          return ''
        }
        return ''
      },
      log: (_level, message) => macLogs.push(message),
    })

    const m1 = await macReader.sample()
    await vi.advanceTimersByTimeAsync(2_000)
    const m2 = await macReader.sample()
    const macLoad1 = await macReader.read(m1, m2)
    expect(macLoad1.power).toBeUndefined()
    expect(macLogs).toHaveLength(1)

    const macLoad2 = await macReader.read(m1, m2)
    expect(macLoad2.power).toEqual({
      systemWatts: 15.2,
      cpuWatts: null,
      batteryWatts: 0,
      batteryState: 'idle',
    })

    const macLoad3 = await macReader.read(m1, m2)
    expect(macLoad3.power).toBeUndefined()
    expect(macPowerAttempt).toBe(3)
    await macReader.read(m1, m2)
    expect(macPowerAttempt).toBe(3)
    macReader.forget()
    await macReader.read(m1, m2)
    expect(macPowerAttempt).toBe(4)

    // Container mode: transient containerLimits error recovers, and container suppresses RAPL/power/battery.
    let containerAttempts = 0
    let sampleStep = 0
    const containerMethods: string[] = []
    const containerReader = new SystemReader({
      platform: 'linux',
      folders: () => [],
      onBattery: () => null,
      nativeTask: async <T>(method: string, input: unknown) => {
        containerMethods.push(method)
        if (method === 'systemLoad.containerLimits') {
          containerAttempts++
          if (containerAttempts === 1) {
            throw new Error('transient container probe failure')
          }
          return { cores: 2.5, memory: true } satisfies ContainerLimits as T
        }
        if (method === 'systemLoad.readCpu') {
          expect(input).toEqual({ cgroupCores: 2.5 })
          const idx = sampleStep++
          return {
            at: Date.now(),
            busy: idx === 0 ? 1_000_000 : 3_500_000,
            total: idx === 0 ? 10_000_000 : 15_000_000,
            cores: 16,
          } as T
        }
        if (method === 'systemLoad.readIoCounters') {
          expect(input).toEqual({ container: true })
          return {
            at: Date.now(),
            values: [['8:0', sampleStep <= 1 ? 10_000 : 30_000, sampleStep <= 1 ? 4_000 : 8_000]],
          } as T
        }
        if (method === 'systemLoad.readNetworkCounters') {
          expect(input).toEqual({ container: true })
          return {
            at: Date.now(),
            values: [
              ['eth0', sampleStep <= 1 ? 50_000 : 90_000, sampleStep <= 1 ? 20_000 : 30_000],
            ],
          } as T
        }
        if (method === 'systemLoad.readCgroupMemory') {
          return { used: 400_000_000, total: 1_000_000_000, state: 'plenty' } as T
        }
        throw new Error(`Unexpected method in container: ${method}`)
      },
      log: () => {},
    })

    await expect(containerReader.sample()).rejects.toThrow('transient container probe failure')
    const c1 = await containerReader.sample()
    await vi.advanceTimersByTimeAsync(2_000)
    const c2 = await containerReader.sample()
    const cLoad = await containerReader.read(c1, c2)

    expect(cLoad.container).toBe(true)
    expect(cLoad.cpu).toEqual({ percent: 50, cores: 2.5 })
    expect(cLoad.memory).toEqual({ used: 400_000_000, total: 1_000_000_000, state: 'plenty' })
    expect(cLoad.io).toEqual({ readPerSecond: 10_000, writePerSecond: 2_000 })
    expect(cLoad.network).toEqual({ receivePerSecond: 20_000, sendPerSecond: 5_000 })
    expect(cLoad.battery).toBeUndefined()
    expect(cLoad.power).toBeUndefined()
    expect(containerMethods).not.toContain('systemLoad.readRapl')
    expect(containerMethods).not.toContain('systemLoad.readLinuxPower')
  })
})
