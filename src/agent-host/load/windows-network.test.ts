import { afterEach, describe, expect, it, vi } from 'vitest'
import { SystemReader } from './system'
import {
  isWindowsAdapterUp,
  isWindowsExplicitVirtualOrTunnelAdapter,
  isWindowsLoopbackAdapter,
  isWindowsPhysicalAdapter,
  parseWindowsNetworkSnapshot,
  readWindowsNetworkAdapters,
  resolveWindowsNetstatPath,
  resolveWindowsSystemRoot,
  selectWindowsNetworkAdapters,
  selectWindowsNetworkCounters,
  WindowsNetworkSampler,
  windowsNetworkRates,
  type NativeTaskRunner,
  type WindowsNetworkAdapter,
} from './windows-network'

function adapter(overrides: Partial<WindowsNetworkAdapter> = {}): WindowsNetworkAdapter {
  return {
    id: '{11111111-1111-1111-1111-111111111111}',
    name: 'WLAN',
    description: 'Intel(R) Wi-Fi 6E AX211 160MHz',
    receivedBytes: 1_000_000,
    sentBytes: 500_000,
    status: 'Up',
    interfaceType: 'Wireless80211',
    hardwareInterface: true,
    virtual: false,
    pnpDeviceId: 'PCI\\VEN_8086&DEV_51F0&SUBSYS_00948086&REV_01\\3&11583659&0&A3',
    hidden: false,
    ...overrides,
  }
}

function netstatOutput(received: number, sent: number): string {
  return [
    'Interface Statistics',
    '',
    '                           Received            Sent',
    '',
    `Bytes                 ${received}     ${sent}`,
    'Unicast packets               1000            500',
  ].join('\r\n')
}

function deferred<T>(): {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (reason?: unknown) => void
} {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

describe('Windows 路径解析', () => {
  it('大小写不敏感地解析 SystemRoot / windir 环境变量并生成 netstat 可执行路径', () => {
    expect(resolveWindowsSystemRoot({ SystemRoot: 'D:\\Windows' })).toBe('D:\\Windows')
    expect(resolveWindowsSystemRoot({ SYSTEMROOT: 'E:\\Win11' })).toBe('E:\\Win11')
    expect(resolveWindowsSystemRoot({ windir: 'F:\\WINNT' })).toBe('F:\\WINNT')
    expect(resolveWindowsSystemRoot({})).toBe('C:\\Windows')

    expect(resolveWindowsNetstatPath({ windir: 'D:\\Windows' })).toBe(
      'D:\\Windows\\System32\\netstat.exe',
    )
    expect(resolveWindowsNetstatPath({ SYSTEMROOT: 'E:\\Win11' })).toBe(
      'E:\\Win11\\System32\\netstat.exe',
    )
  })
})

describe('Windows 物理与虚拟 / TUN / VPN 适配器精准过滤', () => {
  it('识别并永久排除各类 Loopback 适配器', () => {
    expect(
      isWindowsLoopbackAdapter(
        adapter({
          name: 'Loopback Pseudo-Interface 1',
          description: 'Software Loopback Interface 1',
          interfaceType: 'Loopback',
        }),
      ),
    ).toBe(true)
    expect(
      isWindowsLoopbackAdapter(
        adapter({
          name: '本地回环',
          description: 'Microsoft KM-TEST Loopback Adapter',
          interfaceType: 24,
        }),
      ),
    ).toBe(true)
    expect(
      isWindowsLoopbackAdapter(
        adapter({
          name: 'Npcap',
          description: 'Npcap Loopback Adapter',
          interfaceType: 'Ethernet',
        }),
      ),
    ).toBe(true)
    expect(isWindowsLoopbackAdapter(adapter())).toBe(false)
  })

  it('精准过滤常见代理 TUN / VPN / Hyper-V / WSL / VMware / VirtualBox / Docker 虚拟适配器（即使缺失元数据）', () => {
    const virtualCases: Partial<WindowsNetworkAdapter>[] = [
      // Clash / Mihomo / sing-box / v2rayN / Wintun
      {
        name: 'Mihomo',
        description: 'Wintun Userspace Tunnel',
        interfaceType: '53',
      },
      {
        name: 'Meta',
        description: 'Wintun Userspace Tunnel',
        interfaceType: 'Unknown',
      },
      {
        name: 'Clash',
        description: 'Clash Tunnel',
        interfaceType: 'Ethernet',
      },
      {
        name: 'sing-tun',
        description: 'sing-tun',
        interfaceType: '53',
      },
      {
        name: 'FlClash',
        description: 'Wintun Userspace Tunnel',
        interfaceType: 53,
      },
      // Tailscale / WireGuard / OpenVPN / WARP / ZeroTier / EasyTier / enterprise VPN
      {
        name: 'Tailscale',
        description: 'Tailscale Tunnel',
        interfaceType: '53',
      },
      {
        name: 'wg0',
        description: 'WireGuard Tunnel',
        interfaceType: '53',
      },
      {
        name: '本地连接',
        description: 'TAP-Windows Adapter V9',
        interfaceType: 'Ethernet',
      },
      {
        name: 'OpenVPN Data Channel Offload',
        description: 'OpenVPN Data Channel Offload',
        interfaceType: 'Ethernet',
      },
      {
        name: 'CloudflareWARP',
        description: 'Cloudflare WARP',
        interfaceType: '53',
      },
      {
        name: 'ZeroTier One [a1b2c3d4]',
        description: 'ZeroTier Virtual Port',
        interfaceType: 'Ethernet',
      },
      {
        name: 'EasyTier',
        description: 'Wintun Userspace Tunnel',
        interfaceType: '53',
      },
      {
        name: '公司 VPN',
        description: 'Cisco AnyConnect Virtual Miniport Adapter for Windows x64',
        interfaceType: 'Ethernet',
      },
      // Hyper-V / WSL / VMware / VirtualBox / Docker / Wi-Fi Direct / Teredo
      {
        name: 'vEthernet (WSL (Hyper-V firewall))',
        description: 'Hyper-V Virtual Ethernet Adapter #2',
        interfaceType: 'Ethernet',
      },
      {
        name: 'vEthernet (Default Switch)',
        description: 'Hyper-V Virtual Ethernet Adapter',
        interfaceType: 'Ethernet',
      },
      {
        name: 'VMware Network Adapter VMnet8',
        description: 'VMware Virtual Ethernet Adapter for VMnet8',
        interfaceType: 'Ethernet',
      },
      {
        name: 'VirtualBox Host-Only Network',
        description: 'VirtualBox Host-Only Ethernet Adapter',
        interfaceType: 'Ethernet',
      },
      {
        name: '本地连接* 11',
        description: 'Microsoft Wi-Fi Direct Virtual Adapter #2',
        interfaceType: 'Wireless80211',
      },
      {
        name: 'Teredo Tunneling Pseudo-Interface',
        description: 'Microsoft Teredo Tunneling Adapter',
        interfaceType: 'Tunnel',
      },
      {
        name: '以太网 9',
        description: 'Microsoft Kernel Debug Network Adapter',
        interfaceType: 'Ethernet',
      },
      {
        name: '网桥',
        description: 'Microsoft Network Adapter Multiplexor Driver',
        interfaceType: 'Ethernet',
      },
    ]

    for (const item of virtualCases) {
      const candidate = adapter({
        hardwareInterface: null,
        virtual: null,
        pnpDeviceId: null,
        hidden: null,
        ...item,
      })
      expect(
        isWindowsPhysicalAdapter(candidate),
        `应排除虚拟适配器: ${candidate.name} (${candidate.description})`,
      ).toBe(false)
    }
  })

  it('保留真实物理网卡（Wi-Fi / 有线 / USB 扩展坞 / 手机共享）及标准 PCI 虚拟化云主机主网卡', () => {
    const physicalCases: Partial<WindowsNetworkAdapter>[] = [
      {
        name: 'WLAN',
        description: 'Intel(R) Wi-Fi 6E AX211 160MHz',
        interfaceType: 71,
        pnpDeviceId: 'PCI\\VEN_8086&DEV_51F0\\3&11583659&0&A3',
      },
      {
        name: '以太网',
        description: 'Realtek PCIe 2.5GbE Family Controller',
        interfaceType: 6,
        pnpDeviceId: 'PCI\\VEN_10EC&DEV_8125\\4&21A8',
      },
      {
        name: '以太网 2',
        description: 'ASIX AX88179 USB 3.0 to Gigabit Ethernet Adapter',
        interfaceType: 6,
        pnpDeviceId: 'USB\\VID_0B95&PID_1790\\000001',
      },
      {
        name: '以太网 3',
        description: 'Apple Mobile Device Ethernet',
        interfaceType: 6,
        pnpDeviceId: 'USB\\VID_05AC&PID_12A8\\000001',
      },
      {
        name: 'Ethernet',
        description: 'Red Hat VirtIO Ethernet Adapter',
        interfaceType: 6,
        pnpDeviceId: 'PCI\\VEN_1AF4&DEV_1000\\3&13C0B0C5&0&18',
      },
      {
        name: 'Ethernet0',
        description: 'vmxnet3 Ethernet Adapter',
        interfaceType: 6,
        pnpDeviceId: 'PCI\\VEN_15AD&DEV_07B0\\4&1A2B3C',
      },
      {
        name: 'Ethernet',
        description: 'Amazon Elastic Network Adapter',
        interfaceType: 6,
        pnpDeviceId: 'PCI\\VEN_1D0F&DEV_EC20\\3&214365',
      },
      {
        name: '以太网',
        description: 'Intel(R) 82599 Virtual Function',
        interfaceType: 6,
        hardwareInterface: true,
        virtual: false,
        pnpDeviceId: 'PCI\\VEN_8086&DEV_10ED\\3&214365',
      },
    ]

    for (const item of physicalCases) {
      const candidate = adapter(item)
      expect(
        isWindowsPhysicalAdapter(candidate),
        `应保留物理/主网卡: ${candidate.name} (${candidate.description})`,
      ).toBe(true)
    }
  })

  it('依靠 HardwareInterface=false 与 SWD/ROOT PnP 总线排除未知名称的冷门代理 TUN', () => {
    const unknownTun = adapter({
      id: '{22222222-2222-2222-2222-222222222222}',
      name: '公司内网加速',
      description: 'Acme SoftNIC Driver',
      interfaceType: 6,
      hardwareInterface: false,
      virtual: false,
      pnpDeviceId: 'SWD\\ACME_TUN\\0001',
    })
    expect(isWindowsExplicitVirtualOrTunnelAdapter(unknownTun)).toBe(true)
    expect(isWindowsPhysicalAdapter(unknownTun)).toBe(false)

    // Without PnP metadata (as returned by MIB_IF_ROW2), hardwareInterface=false still excludes it.
    const nativeUnknownTun = adapter({
      id: '{33333333-3333-3333-3333-333333333333}',
      name: '公司内网加速',
      description: 'Acme SoftNIC Driver',
      interfaceType: 6,
      hardwareInterface: false,
      virtual: null,
      pnpDeviceId: null,
      hidden: null,
    })
    expect(isWindowsPhysicalAdapter(nativeUnknownTun)).toBe(false)
  })

  it('代理开启场景（物理网卡 + Wintun + WSL 同传同份流量）仅保留物理网卡，速率不翻倍', () => {
    const wifiId = '{AAAAAAAA-0000-0000-0000-000000000001}'
    const tunId = '{BBBBBBBB-0000-0000-0000-000000000002}'
    const wslId = '{CCCCCCCC-0000-0000-0000-000000000003}'
    const loId = '{DDDDDDDD-0000-0000-0000-000000000004}'

    const frame1 = selectWindowsNetworkCounters([
      adapter({ id: wifiId, name: 'WLAN', receivedBytes: 100_000_000, sentBytes: 10_000_000 }),
      adapter({
        id: tunId,
        name: 'Mihomo',
        description: 'Wintun Userspace Tunnel',
        interfaceType: 53,
        hardwareInterface: false,
        virtual: false,
        pnpDeviceId: 'SWD\\Wintun\\1',
        receivedBytes: 100_000_000,
        sentBytes: 10_000_000,
      }),
      adapter({
        id: wslId,
        name: 'vEthernet (WSL)',
        description: 'Hyper-V Virtual Ethernet Adapter',
        interfaceType: 6,
        hardwareInterface: false,
        virtual: true,
        pnpDeviceId: 'ROOT\\VMS_MP\\0001',
        receivedBytes: 50_000_000,
        sentBytes: 5_000_000,
      }),
      adapter({
        id: loId,
        name: 'Loopback Pseudo-Interface 1',
        description: 'Software Loopback Interface 1',
        interfaceType: 24,
        hardwareInterface: false,
        virtual: true,
        receivedBytes: 999_999_999,
        sentBytes: 999_999_999,
      }),
    ])

    const frame2 = selectWindowsNetworkCounters([
      adapter({ id: wifiId, name: 'WLAN', receivedBytes: 120_000_000, sentBytes: 14_000_000 }),
      adapter({
        id: tunId,
        name: 'Mihomo',
        description: 'Wintun Userspace Tunnel',
        interfaceType: 53,
        hardwareInterface: false,
        virtual: false,
        pnpDeviceId: 'SWD\\Wintun\\1',
        receivedBytes: 120_000_000,
        sentBytes: 14_000_000,
      }),
      adapter({
        id: wslId,
        name: 'vEthernet (WSL)',
        description: 'Hyper-V Virtual Ethernet Adapter',
        interfaceType: 6,
        hardwareInterface: false,
        virtual: true,
        pnpDeviceId: 'ROOT\\VMS_MP\\0001',
        receivedBytes: 60_000_000,
        sentBytes: 7_000_000,
      }),
      adapter({
        id: loId,
        name: 'Loopback Pseudo-Interface 1',
        description: 'Software Loopback Interface 1',
        interfaceType: 24,
        hardwareInterface: false,
        virtual: true,
        receivedBytes: 1_100_000_000,
        sentBytes: 1_100_000_000,
      }),
    ])

    expect([...frame1.keys()]).toEqual([wifiId])
    expect(
      windowsNetworkRates({ at: 1_000, values: frame1 }, { at: 3_000, values: frame2 }),
    ).toEqual([10_000_000, 2_000_000])
  })

  it('按大写稳定标识去重重复适配器记录并取较大计数', () => {
    const counters = selectWindowsNetworkCounters([
      adapter({ id: '{abcd}', receivedBytes: 1_000, sentBytes: 900 }),
      adapter({ id: '{ABCD}', receivedBytes: 2_500, sentBytes: 400 }),
    ])
    expect([...counters.entries()]).toEqual([['{ABCD}', [2_500, 900]]])
  })

  it('纯云主机 / VM 环境下执行二级与三级安全兜底，绝不恒显示 0 B/s 且仍排除 Loopback', () => {
    // Tier 2 fallback: Azure / Hyper-V Guest main NIC marked non-hardware alongside Tailscale TUN.
    const vmMain = adapter({
      id: '{VM-MAIN}',
      name: '以太网',
      description: 'Microsoft Hyper-V Network Adapter',
      interfaceType: 6,
      hardwareInterface: false,
      virtual: true,
      pnpDeviceId: 'VMBUS\\{F8615163-DF3E-46C5-913F-F2D2F965ED0E}',
      receivedBytes: 5_000_000,
      sentBytes: 1_000_000,
    })
    const vmTun = adapter({
      id: '{VM-TUN}',
      name: 'Tailscale',
      description: 'Tailscale Tunnel',
      interfaceType: 53,
      hardwareInterface: false,
      virtual: true,
      pnpDeviceId: 'SWD\\Wintun\\0',
      receivedBytes: 5_000_000,
      sentBytes: 1_000_000,
    })
    const vmLoopback = adapter({
      id: '{VM-LO}',
      name: 'Loopback Pseudo-Interface 1',
      description: 'Software Loopback Interface 1',
      interfaceType: 24,
      receivedBytes: 9_000_000,
      sentBytes: 9_000_000,
    })

    const tier2 = selectWindowsNetworkAdapters([vmMain, vmTun, vmLoopback])
    expect(tier2.map((item) => item.id)).toEqual(['{VM-MAIN}'])

    // Tier 3 fallback: sandbox where all active non-loopback NICs match explicit virtual rules.
    const sandboxOnly = adapter({
      id: '{SANDBOX-NIC}',
      name: 'vEthernet (Cloud)',
      description: 'Hyper-V Virtual Ethernet Adapter',
      interfaceType: 6,
      hardwareInterface: false,
      virtual: true,
      pnpDeviceId: 'ROOT\\VMS_MP\\0000',
      hidden: false,
      receivedBytes: 8_000_000,
      sentBytes: 2_000_000,
    })
    const hiddenFilter = adapter({
      id: '{HIDDEN-FILTER}',
      name: 'WFP Filter',
      description: 'WFP Native MAC Layer LightWeight Filter',
      interfaceType: 53,
      hardwareInterface: false,
      virtual: true,
      hidden: true,
      receivedBytes: 8_000_000,
      sentBytes: 2_000_000,
    })
    const tier3 = selectWindowsNetworkAdapters([sandboxOnly, hiddenFilter, vmLoopback])
    expect(tier3.map((item) => item.id)).toEqual(['{SANDBOX-NIC}'])
  })

  it('存在未插线 Down 物理网卡与 Up 云主机虚拟网卡时，以活跃池触发兜底；全断网时保留物理网卡平滑归零', () => {
    const downPhysical = adapter({
      id: '{DOWN-ETH}',
      name: '以太网',
      description: 'Realtek PCIe GbE Family Controller',
      status: 'Down',
      receivedBytes: 0,
      sentBytes: 0,
    })
    const upCloudNic = adapter({
      id: '{UP-CLOUD}',
      name: 'CloudNet',
      description: 'Microsoft Hyper-V Network Adapter',
      status: 'Up',
      hardwareInterface: false,
      virtual: true,
      pnpDeviceId: 'VMBUS\\{1}',
      receivedBytes: 20_000_000,
      sentBytes: 4_000_000,
    })
    expect(selectWindowsNetworkAdapters([downPhysical, upCloudNic]).map((a) => a.id)).toEqual([
      '{UP-CLOUD}',
    ])

    // When all adapters are down, fall back to physical NICs so throughput stays smoothly at 0 B/s.
    const downTun = adapter({
      id: '{DOWN-TUN}',
      name: 'Clash',
      description: 'Wintun Userspace Tunnel',
      status: 'Down',
      hardwareInterface: false,
      virtual: true,
    })
    expect(selectWindowsNetworkAdapters([downPhysical, downTun]).map((a) => a.id)).toEqual([
      '{DOWN-ETH}',
    ])
  })

  it('兼容识别各类状态字符串与数值状态', () => {
    expect(isWindowsAdapterUp('Up')).toBe(true)
    expect(isWindowsAdapterUp('up')).toBe(true)
    expect(isWindowsAdapterUp(1)).toBe(true)
    expect(isWindowsAdapterUp('1')).toBe(true)
    expect(isWindowsAdapterUp(undefined)).toBe(true)
    expect(isWindowsAdapterUp('')).toBe(true)
    expect(isWindowsAdapterUp('Down')).toBe(false)
    expect(isWindowsAdapterUp(2)).toBe(false)
    expect(isWindowsAdapterUp('Disconnected')).toBe(false)
  })
})

describe('parseWindowsNetworkSnapshot 解析健壮性', () => {
  it('解析转义中文、多空格接口名、大整数字段及单对象/数组格式', () => {
    const snapshotJson =
      '{"items":[{"id":"{a1}","name":"\\u4ee5\\u592a\\u7f51  2","description":"Realtek PCIe 2.5GbE Family Controller","status":"Up","interfaceType":6,"receivedBytes":"9007199254740000","sentBytes":123456789,"hardwareInterface":true,"virtual":false,"pnpDeviceId":"PCI\\\\VEN_10EC&DEV_8125","hidden":false},{"id":"{bad-neg}","name":"Bad","description":"Broken","receivedBytes":-10,"sentBytes":20}]}'
    const parsed = parseWindowsNetworkSnapshot(snapshotJson)
    expect(parsed).toEqual([
      {
        id: '{a1}',
        name: '以太网  2',
        description: 'Realtek PCIe 2.5GbE Family Controller',
        status: 'Up',
        interfaceType: 6,
        receivedBytes: 9_007_199_254_740_000,
        sentBytes: 123_456_789,
        hardwareInterface: true,
        virtual: false,
        pnpDeviceId: 'PCI\\VEN_10EC&DEV_8125',
        hidden: false,
      },
    ])

    const singleObj = JSON.stringify({
      items: {
        id: '{single}',
        name: 'WLAN',
        description: 'Intel Wi-Fi',
        receivedBytes: 100,
        sentBytes: 50,
      },
    })
    expect(parseWindowsNetworkSnapshot(singleObj)).toHaveLength(1)

    expect(parseWindowsNetworkSnapshot('[]')).toEqual([])
    expect(parseWindowsNetworkSnapshot('')).toBeNull()
    expect(parseWindowsNetworkSnapshot('Get-CimInstance : Access denied')).toBeNull()
  })
})

describe('windowsNetworkRates 差分与异常处理', () => {
  it('正常汇总共享接口速率，忽略新上线接口避免首帧尖峰', () => {
    const from = {
      at: 1_000,
      values: new Map<string, [number, number]>([
        ['{ETH}', [1_000, 500]],
        ['{WIFI}', [2_000, 1_000]],
      ]),
    }
    const to = {
      at: 3_000,
      values: new Map<string, [number, number]>([
        ['{ETH}', [9_000, 2_500]],
        ['{WIFI}', [4_000, 3_000]],
        // Newly attached USB NIC must not spike on its first frame.
        ['{USB}', [50_000_000, 10_000_000]],
      ]),
    }
    expect(windowsNetworkRates(from, to)).toEqual([5_000, 2_000])
  })

  it('单张网卡计数器重置或溢出时将负差值钳制为 0，且不连累其他正常物理网卡', () => {
    const from = {
      at: 0,
      values: new Map<string, [number, number]>([
        ['{ETH}', [10_000, 4_000]],
        ['{WIFI}', [4_294_967_000, 500_000]],
      ]),
    }
    const to = {
      at: 2_000,
      values: new Map<string, [number, number]>([
        ['{ETH}', [30_000, 8_000]], // +20_000 rx, +4_000 tx -> 10_000 / 2_000 B/s
        ['{WIFI}', [200, 100]], // Reset/wrap clamped to 0 / 0
      ]),
    }
    expect(windowsNetworkRates(from, to)).toEqual([10_000, 2_000])

    expect(
      windowsNetworkRates(
        { at: 0, values: new Map([['{WIFI}', [5_000_000, 1_000_000]]]) },
        { at: 2_000, values: new Map([['{WIFI}', [100, 50]]]) },
      ),
    ).toEqual([0, 0])
  })

  it('时间间隔非正或无共享接口时返回 null', () => {
    const a = { at: 1_000, values: new Map<string, [number, number]>([['{A}', [100, 100]]]) }
    const b = { at: 1_000, values: new Map<string, [number, number]>([['{A}', [200, 200]]]) }
    const c = { at: 3_000, values: new Map<string, [number, number]>([['{B}', [200, 200]]]) }
    expect(windowsNetworkRates(a, b)).toBeNull()
    expect(windowsNetworkRates(a, c)).toBeNull()
  })
})

describe('原生接口读取与 WindowsNetworkSampler 生命周期', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('readWindowsNetworkAdapters 通过 nativeTask 读取并规范化结果', async () => {
    const calls: [string, unknown][] = []
    const runNativeTask: NativeTaskRunner = async <T>(method: string, input: unknown) => {
      calls.push([method, input])
      return {
        items: [
          {
            id: '{A1B2C3D4-0000-0000-0000-000000000001}',
            name: '以太网',
            description: 'Realtek PCIe 2.5GbE Family Controller',
            receivedBytes: 12_345,
            sentBytes: 6_789,
            status: 'Up',
            interfaceType: 6,
            hardwareInterface: true,
          },
          {
            id: '{BAD}',
            name: 'Corrupt',
            description: 'Negative counters',
            receivedBytes: -1,
            sentBytes: 10,
          },
        ],
      } as T
    }

    const result = await readWindowsNetworkAdapters(runNativeTask)
    expect(calls).toEqual([['network.windowsAdapters', {}]])
    expect(result).toEqual([
      {
        id: '{A1B2C3D4-0000-0000-0000-000000000001}',
        name: '以太网',
        description: 'Realtek PCIe 2.5GbE Family Controller',
        receivedBytes: 12_345,
        sentBytes: 6_789,
        status: 'Up',
        interfaceType: 6,
        hardwareInterface: true,
        virtual: null,
        pnpDeviceId: null,
        hidden: null,
      },
    ])
  })

  it('并发采样去重并在完成后允许后续独立采样', async () => {
    const first = deferred<WindowsNetworkAdapter[] | null>()
    const readAdapters = vi
      .fn<() => Promise<WindowsNetworkAdapter[] | null>>()
      .mockReturnValueOnce(first.promise)
      .mockResolvedValueOnce([adapter({ id: '{A}', receivedBytes: 5_000, sentBytes: 1_500 })])

    const sampler = new WindowsNetworkSampler({ readAdapters })

    const p1 = sampler.sample()
    const p2 = sampler.sample()
    expect(readAdapters).toHaveBeenCalledTimes(1)

    first.resolve([adapter({ id: '{A}', name: '以太网', receivedBytes: 1_000, sentBytes: 500 })])
    const [r1, r2] = await Promise.all([p1, p2])
    expect(r1?.[0]?.name).toBe('以太网')
    expect(r1?.[0]?.receivedBytes).toBe(1_000)
    expect(r2).toEqual(r1)

    const r3 = await sampler.sample()
    expect(readAdapters).toHaveBeenCalledTimes(2)
    expect(r3?.[0]?.receivedBytes).toBe(5_000)

    sampler.close()
  })

  it('超时、异常与 close() 取消均安全返回 null 且迟到响应不污染后续采样', async () => {
    vi.useFakeTimers()
    const hung = deferred<WindowsNetworkAdapter[] | null>()
    const cancelled = deferred<WindowsNetworkAdapter[] | null>()
    const readAdapters = vi
      .fn<() => Promise<WindowsNetworkAdapter[] | null>>()
      .mockReturnValueOnce(hung.promise)
      .mockResolvedValueOnce([adapter({ id: '{FRESH}', receivedBytes: 2_000, sentBytes: 800 })])
      .mockRejectedValueOnce(new Error('GetIfTable2Ex failed'))
      .mockImplementationOnce(() => {
        throw new Error('sync failure')
      })
      .mockReturnValueOnce(cancelled.promise)
      .mockResolvedValueOnce([
        adapter({ id: '{AFTER-CLOSE}', receivedBytes: 9_000, sentBytes: 3_000 }),
      ])

    const sampler = new WindowsNetworkSampler({ readAdapters, timeoutMs: 300 })

    // Timeout returns null; late resolution from timed-out call must not taint the next read.
    const timedOut = sampler.sample()
    await vi.advanceTimersByTimeAsync(350)
    expect(await timedOut).toBeNull()

    const freshPromise = sampler.sample()
    hung.resolve([adapter({ id: '{STALE}', receivedBytes: 999, sentBytes: 999 })])
    const fresh = await freshPromise
    expect(fresh?.[0]?.id).toBe('{FRESH}')

    // Rejected promise and synchronous throw both resolve cleanly to null.
    expect(await sampler.sample()).toBeNull()
    expect(await sampler.sample()).toBeNull()

    // close() cancels an in-flight read immediately and ignores its eventual resolution.
    const inFlight = sampler.sample()
    sampler.close()
    expect(await inFlight).toBeNull()
    cancelled.resolve([adapter({ id: '{IGNORED}' })])

    // Sampling again after close() works cleanly.
    const resumed = await sampler.sample()
    expect(resumed?.[0]?.id).toBe('{AFTER-CLOSE}')
  })
})

describe('SystemReader Windows 网络采样、冷却、netstat 回退与无观察者生命周期', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('正常路径优先使用原生适配器快照并过滤虚拟/TUN/回环，不触发 netstat 或 PowerShell', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(10_000)

    const wifiId = '{11111111-1111-1111-1111-111111111111}'
    const frames: WindowsNetworkAdapter[][] = [
      [
        adapter({ id: wifiId, name: 'WLAN', receivedBytes: 10_000, sentBytes: 2_000 }),
        adapter({
          id: '{TUN}',
          name: 'Mihomo',
          description: 'Wintun Userspace Tunnel',
          interfaceType: 53,
          hardwareInterface: false,
          receivedBytes: 10_000,
          sentBytes: 2_000,
        }),
      ],
      [
        adapter({ id: wifiId, name: 'WLAN', receivedBytes: 30_000, sentBytes: 6_000 }),
        adapter({
          id: '{TUN}',
          name: 'Mihomo',
          description: 'Wintun Userspace Tunnel',
          interfaceType: 53,
          hardwareInterface: false,
          receivedBytes: 30_000,
          sentBytes: 6_000,
        }),
      ],
    ]
    let index = 0
    const readWindowsNetwork = vi.fn(async () => frames[index++] ?? null)
    const readCommand = vi.fn(async (file: string) => {
      if (file.toLowerCase().endsWith('powershell.exe')) return ''
      throw new Error(`unexpected command: ${file}`)
    })
    const logs: string[] = []

    const reader = new SystemReader({
      platform: 'win32',
      folders: () => [],
      onBattery: () => null,
      readMemory: async () => ({ state: 'plenty', available: 50 }),
      readContainerLimits: async () => null,
      readWindowsNetwork,
      readCommand,
      log: (_level, message) => logs.push(message),
    })

    const s1 = await reader.sample()
    await vi.advanceTimersByTimeAsync(2_000)
    const s2 = await reader.sample()
    const load = await reader.read(s1, s2)

    expect(load.network).toEqual({ receivePerSecond: 10_000, sendPerSecond: 2_000 })
    expect(readWindowsNetwork).toHaveBeenCalledTimes(2)
    expect(
      readCommand.mock.calls.filter(([file]) => file.toLowerCase().endsWith('netstat.exe')),
    ).toHaveLength(0)
    expect(logs).toEqual([])
  })

  it('原生读取失败时记录不泄露信息的告警，回退 netstat -e 并遵守冷却、节流与恢复', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(100_000)

    let nativeAvailable = false
    let nativeRx = 500_000
    let nativeTx = 100_000
    const readWindowsNetwork = vi.fn(async () => {
      if (!nativeAvailable) throw new Error('secret-token-should-not-leak C:\\Users\\alice')
      const current = [
        adapter({
          id: '{ETH-RECOVERY}',
          name: 'Ethernet',
          receivedBytes: nativeRx,
          sentBytes: nativeTx,
        }),
      ]
      nativeRx += 40_000
      nativeTx += 10_000
      return current
    })

    let netstatCalls = 0
    const netstatFrames = [netstatOutput(1_000, 500), netstatOutput(11_000, 2_500)]
    const readCommand = vi.fn(async (file: string, args: string[]) => {
      if (file.toLowerCase().endsWith('powershell.exe')) return ''
      if (file.toLowerCase().endsWith('netstat.exe') && args[0] === '-e') {
        return netstatFrames[Math.min(netstatCalls++, netstatFrames.length - 1)]!
      }
      throw new Error(`unexpected command: ${file}`)
    })
    const logs: string[] = []

    const reader = new SystemReader({
      platform: 'win32',
      folders: () => [],
      onBattery: () => null,
      readMemory: async () => ({ state: 'plenty', available: 50 }),
      readContainerLimits: async () => null,
      readWindowsNetwork,
      readCommand,
      log: (_level, message) => logs.push(message),
    })

    // First two samples establish the netstat -e rate while native is in cooldown.
    const s1 = await reader.sample()
    expect(readWindowsNetwork).toHaveBeenCalledTimes(1)
    expect(logs).toHaveLength(1)
    expect(logs[0]).not.toContain('secret-token')
    expect(logs[0]).not.toContain('alice')

    await vi.advanceTimersByTimeAsync(2_000)
    const s2 = await reader.sample()
    // Cooldown prevents re-invoking native during the 60s window.
    expect(readWindowsNetwork).toHaveBeenCalledTimes(1)
    expect(netstatCalls).toBe(2)

    const load1 = await reader.read(s1, s2)
    expect(load1.network).toEqual({ receivePerSecond: 5_000, sendPerSecond: 1_000 })

    // Within 5s netstat throttle window, netstat.exe is not re-spawned and last rate is preserved.
    await vi.advanceTimersByTimeAsync(2_000)
    const s3 = await reader.sample()
    expect(netstatCalls).toBe(2)
    const load2 = await reader.read(s2, s3)
    expect(load2.network).toEqual({ receivePerSecond: 5_000, sendPerSecond: 1_000 })

    // After the 60s cooldown expires, native reading is retried and takes over again.
    nativeAvailable = true
    await vi.advanceTimersByTimeAsync(60_000)
    const s4 = await reader.sample()
    await vi.advanceTimersByTimeAsync(2_000)
    const s5 = await reader.sample()
    const load3 = await reader.read(s4, s5)

    expect(readWindowsNetwork).toHaveBeenCalledTimes(3)
    expect(load3.network).toEqual({ receivePerSecond: 20_000, sendPerSecond: 5_000 })
  })

  it('forget() 取消进行中采样且不触发回退，双路径失败仅输出脱敏告警', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(200_000)

    const inFlight = deferred<WindowsNetworkAdapter[] | null>()
    const readWindowsNetwork = vi
      .fn<() => Promise<WindowsNetworkAdapter[] | null>>()
      .mockReturnValueOnce(inFlight.promise)
      .mockResolvedValueOnce([adapter({ id: '{LOOP-ONLY}', interfaceType: 24 })])
    const readCommand = vi.fn(async (file: string) => {
      if (file.toLowerCase().endsWith('powershell.exe')) return ''
      throw new Error('sensitive-netstat-path C:\\secret\\netstat.exe')
    })
    const logs: string[] = []

    const reader = new SystemReader({
      platform: 'win32',
      folders: () => [],
      onBattery: () => null,
      readMemory: async () => ({ state: 'plenty', available: 50 }),
      readContainerLimits: async () => null,
      readWindowsNetwork,
      readCommand,
      log: (_level, message) => logs.push(message),
    })

    // forget() mid-sample cancels cleanly without warning or invoking netstat.exe.
    const pendingSample = reader.sample()
    reader.forget()
    const cancelledSample = await pendingSample
    expect(cancelledSample.network).toBeNull()
    expect(logs).toEqual([])
    expect(readCommand).not.toHaveBeenCalled()
    inFlight.resolve([adapter()])

    // Next watch starts fresh (no cooldown); loopback-only native + failing netstat both stay sanitized.
    const failedSample = await reader.sample()
    expect(failedSample.network).toBeNull()
    expect(readWindowsNetwork).toHaveBeenCalledTimes(2)
    expect(logs.length).toBeGreaterThanOrEqual(1)
    for (const entry of logs) {
      expect(entry).not.toContain('sensitive-netstat-path')
      expect(entry).not.toContain('secret')
    }
  })
})
