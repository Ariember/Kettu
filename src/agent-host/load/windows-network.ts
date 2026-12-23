// Windows per-adapter network counter sampling and filtering for virtual, TUN, VPN, container
// and loopback adapters. The primary path reads MIB-II interface snapshots directly from the
// native Rust host kernel (`GetIfTable2Ex`), avoiding PowerShell child processes altogether.

import path from 'node:path'
import { nativeTask } from '../native-kernel'
import type { Counters } from './system'

/** Metadata and cumulative byte counters for a single Windows network adapter snapshot. */
export interface WindowsNetworkAdapter {
  /** Stable identifier (uppercase braced GUID such as `{846EE342-...}`, falling back to name or description). */
  id: string
  /** Interface alias (for example `Ethernet`, `WLAN`, `Clash`, `vEthernet (WSL)`). */
  name: string
  /** Driver or hardware description (for example `Intel(R) Wi-Fi 6E AX211 160MHz`, `Wintun Userspace Tunnel`). */
  description: string
  /** Cumulative received bytes (non-negative safe integer). */
  receivedBytes: number
  /** Cumulative sent bytes (non-negative safe integer). */
  sentBytes: number
  /** Interface operational status (canonical name such as `Up`/`Down`, or MIB numeric value such as `1`/`2`). */
  status?: string | number | null
  /** IANA ifType code (such as 6/24/53/71/131) or canonical type name. */
  interfaceType?: string | number | null
  /** Whether the interface is backed by hardware (`MIB_IF_ROW2.InterfaceAndOperStatusFlags.HardwareInterface`). */
  hardwareInterface?: boolean | null
  /** Optional explicit virtual adapter flag. */
  virtual?: boolean | null
  /** Optional PnP device identifier (such as `PCI\VEN_...`, `USB\VID_...`, `ROOT\...`, `SWD\...`). */
  pnpDeviceId?: string | null
  /** Optional flag marking hidden filter or system-internal adapters. */
  hidden?: boolean | null
}

/** Environment map compatible with `NodeJS.ProcessEnv` and test fixtures. */
export type WindowsEnv = Readonly<Record<string, string | undefined>>

/** Native host kernel response shape for `network.windowsAdapters`. */
export interface WindowsNetworkAdaptersResponse {
  items?: unknown
}

/** Signature compatible with `nativeTask`, injectable for unit tests. */
export type NativeTaskRunner = <T>(method: string, input: unknown) => Promise<T>

/** Async probe returning a Windows adapter snapshot, or null when unavailable. */
export type ReadWindowsNetworkAdapters = () => Promise<WindowsNetworkAdapter[] | null>

/** Default safety timeout for a single Windows network adapter snapshot read (ms). */
const DEFAULT_SAMPLE_TIMEOUT_MS = 3_000

/** Reads a Windows environment variable case-insensitively (for cross-platform unit tests). */
function readEnvCaseInsensitive(env: WindowsEnv, key: string): string | undefined {
  const direct = env[key]
  if (direct && direct.trim()) return direct.trim()
  const target = key.toLowerCase()
  for (const [k, v] of Object.entries(env)) {
    if (k.toLowerCase() === target && v && v.trim()) return v.trim()
  }
  return undefined
}

/** Resolves the Windows `SystemRoot` directory (falling back to `windir`, then `C:\Windows`). */
export function resolveWindowsSystemRoot(env: WindowsEnv = process.env): string {
  return (
    readEnvCaseInsensitive(env, 'SystemRoot') ??
    readEnvCaseInsensitive(env, 'windir') ??
    'C:\\Windows'
  )
}

/** Resolves the built-in `netstat.exe` path used by the aggregate fallback path. */
export function resolveWindowsNetstatPath(env: WindowsEnv = process.env): string {
  return path.win32.join(resolveWindowsSystemRoot(env), 'System32', 'netstat.exe')
}

// Common IANA ifType codes.
const IF_TYPE_OTHER = 1
const IF_TYPE_PPP = 23
const IF_TYPE_LOOPBACK = 24
const IF_TYPE_PROP_VIRTUAL = 53
const IF_TYPE_TUNNEL = 131

/** Parses a non-negative safe integer from a number or decimal string. */
function parseNonNegativeSafeInt(value: unknown): number | null {
  if (typeof value === 'number') {
    return Number.isSafeInteger(value) && value >= 0 ? value : null
  }
  if (typeof value === 'string') {
    const trimmed = value.trim()
    if (!/^\d+$/.test(trimmed)) return null
    const parsed = Number(trimmed)
    return Number.isSafeInteger(parsed) && parsed >= 0 ? parsed : null
  }
  return null
}

function parseOptionalBoolean(value: unknown): boolean | null {
  if (typeof value === 'boolean') return value
  return null
}

function parseOptionalString(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  return trimmed ? trimmed : null
}

function normalizeInterfaceType(raw: string | number | null | undefined): {
  code: number | null
  text: string
} {
  if (typeof raw === 'number' && Number.isFinite(raw)) {
    return { code: raw, text: '' }
  }
  if (typeof raw === 'string') {
    const trimmed = raw.trim()
    if (!trimmed) return { code: null, text: '' }
    if (/^\d+$/.test(trimmed)) return { code: Number(trimmed), text: '' }
    return { code: null, text: trimmed.toLowerCase() }
  }
  return { code: null, text: '' }
}

/**
 * Returns whether an adapter operational status represents an active (`Up`) link.
 * Missing or blank status values default to active to avoid dropping valid counters.
 */
export function isWindowsAdapterUp(status: string | number | null | undefined): boolean {
  if (status === undefined || status === null) return true
  if (typeof status === 'number') return status === 1
  const normalized = status.trim().toLowerCase()
  if (!normalized) return true
  return normalized === 'up' || normalized === '1'
}

const LOOPBACK_NAME_RE = /^lo\d*$|\bloopback\b|回环/i
const LOOPBACK_DESC_RE = /\bloopback\b|回环/i
const LOOPBACK_PNP_RE = /^root\\ms_loop|\\loopback/i

/** Returns true for loopback interfaces, which are excluded across all selection tiers. */
export function isWindowsLoopbackAdapter(adapter: WindowsNetworkAdapter): boolean {
  const { code, text } = normalizeInterfaceType(adapter.interfaceType)
  if (code === IF_TYPE_LOOPBACK || text === 'loopback') return true
  if (LOOPBACK_NAME_RE.test(adapter.name.trim())) return true
  if (LOOPBACK_DESC_RE.test(adapter.description)) return true
  if (adapter.pnpDeviceId && LOOPBACK_PNP_RE.test(adapter.pnpDeviceId.trim())) return true
  return false
}

// Software-only PnP bus prefixes; excludes PCI\, USB\, ACPI\, SD\, BTH\, VMBUS\, XENVIF\ etc.
const VIRTUAL_PNP_PREFIX_RE = /^(?:root\\|swd\\|wintun\\|wireguard\\|ovpn|tap)/i

// Explicit proxy TUN, VPN, tunnel, container and host virtual-switch driver descriptions.
// Intentionally excludes guest VM primary NICs such as `Microsoft Hyper-V Network Adapter`,
// `vmxnet3 Ethernet Adapter`, `Red Hat VirtIO Ethernet Adapter` and `Amazon Elastic Network Adapter`.
const EXPLICIT_VIRTUAL_DESC_RE =
  /\b(?:wintun|wireguard|tailscale|clash|mihomo|sing-?tun|sing-?box|v2ray|flclash|hiddify|nekoray|nekobox|shadowsocks|stash|surge|openvpn|tap-?windows|tap-?win32|tap-?adapter|zerotier|easytier|netbird|nebula|cloudflare\s*warp|mullvad|nordlynx|nordvpn|proton\s*vpn|expressvpn|softether|hamachi|radmin\s*vpn|anyconnect|fortinet|fortissl|sangfor|easyconnect|pulse\s*secure|globalprotect|pan-?gp|vpn|tunnel|tunneling|teredo|6to4|isatap|ip-?https|wan\s+miniport|ras\s+async|hyper-v\s+virtual\s+ethernet|vmware\s+virtual\s+ethernet|virtualbox\s+host-?only|parallels\s+(?:host-?only|shared)|docker|wsl|kube|calico|flannel|podman|container|wi-?fi\s+direct\s+virtual|kernel\s+debug\s+network|npcap|winpcap|bridge\s+miniport|multiplexor\s+driver|virtual\s+(?:switch|adapter|miniport|network\s+adapter|nic|port|interface|ethernet))\b|(?:\btap\b.*\badapter\b)|虚拟网卡|虚拟适配器|虚拟以太网|隧道/i

// Explicit proxy TUN, VPN, container and host virtual-switch interface aliases.
const EXPLICIT_VIRTUAL_NAME_RE =
  /^(?:vethernet\b|u?tun\d*$|tap\d*$|wg\d*$|sing-?tun\b|meta$|mihomo\b|clash\b|flclash\b|v2ray\b|hiddify\b|tailscale\b|wireguard\b|zerotier\b|easytier\b|netbird\b|nebula\b|cloudflare\s*warp\b|warp\b|nordlynx\b|mullvad\b|radmin\b|hamachi\b|docker\b|br-[0-9a-f]+$|veth|virbr\d*$)|\b(?:vmware\s+network\s+adapter|vmnet\d+|virtualbox\s+host-?only|wsl|vpn|tunnel|wintun|openvpn)\b/i

const GENERIC_VIRTUAL_DESC_RE = /\bvirtual\b|虚拟/i

/**
 * Returns true when an adapter is clearly a TUN, VPN, proxy, tunnel, container, host virtual
 * switch or hidden filter layer.
 */
export function isWindowsExplicitVirtualOrTunnelAdapter(adapter: WindowsNetworkAdapter): boolean {
  if (adapter.hidden === true) return true

  const { code, text } = normalizeInterfaceType(adapter.interfaceType)
  if (
    code === IF_TYPE_TUNNEL ||
    code === IF_TYPE_PROP_VIRTUAL ||
    code === IF_TYPE_PPP ||
    text === 'tunnel' ||
    text === 'propvirtual' ||
    text === 'ppp'
  ) {
    return true
  }

  const pnp = adapter.pnpDeviceId?.trim() ?? ''
  if (pnp && VIRTUAL_PNP_PREFIX_RE.test(pnp)) return true

  const desc = adapter.description.trim()
  if (desc && EXPLICIT_VIRTUAL_DESC_RE.test(desc)) return true

  const name = adapter.name.trim()
  if (name && EXPLICIT_VIRTUAL_NAME_RE.test(name)) return true

  return false
}

/**
 * Returns true when an adapter represents a physical NIC based on hardware flags, PnP bus,
 * interface type, alias and description rules.
 */
export function isWindowsPhysicalAdapter(adapter: WindowsNetworkAdapter): boolean {
  if (isWindowsLoopbackAdapter(adapter)) return false
  if (isWindowsExplicitVirtualOrTunnelAdapter(adapter)) return false

  if (adapter.virtual === true) return false
  if (adapter.hardwareInterface === false) return false

  // Wintun and similar TUN drivers may report ifType 1 (`Other`/`Unknown`); allow them only when
  // the kernel confirms hardware backing.
  const { code, text } = normalizeInterfaceType(adapter.interfaceType)
  if (code === IF_TYPE_OTHER || text === 'unknown' || text === 'other') {
    if (adapter.hardwareInterface !== true) return false
  }

  if (adapter.hardwareInterface !== true && GENERIC_VIRTUAL_DESC_RE.test(adapter.description)) {
    return false
  }

  return true
}

/**
 * Selects Windows adapters to include in aggregate throughput, with three-tier fallback:
 * 1. Physical NICs within the active (`Up`) non-loopback pool (or all non-loopback if all are down);
 * 2. Cloud/VM fallback excluding explicit TUN/VPN/host-switch adapters;
 * 3. Sandbox fallback preferring non-hidden non-loopback adapters so traffic does not stick at 0.
 */
export function selectWindowsNetworkAdapters(
  adapters: readonly WindowsNetworkAdapter[],
): WindowsNetworkAdapter[] {
  const nonLoopback = adapters.filter(
    (adapter) =>
      parseNonNegativeSafeInt(adapter.receivedBytes) !== null &&
      parseNonNegativeSafeInt(adapter.sentBytes) !== null &&
      !isWindowsLoopbackAdapter(adapter),
  )
  if (nonLoopback.length === 0) return []

  const active = nonLoopback.filter((adapter) => isWindowsAdapterUp(adapter.status))
  const pool = active.length > 0 ? active : nonLoopback

  // Tier 1: strict physical NICs.
  const physical = pool.filter(isWindowsPhysicalAdapter)
  if (physical.length > 0) return physical

  // Tier 2: cloud / VM guest NICs while still excluding explicit tunnels and virtual switches.
  const nonTunnel = pool.filter((adapter) => !isWindowsExplicitVirtualOrTunnelAdapter(adapter))
  if (nonTunnel.length > 0) return nonTunnel

  // Tier 3: extreme sandbox fallback, preferring non-hidden entries.
  const visible = pool.filter((adapter) => adapter.hidden !== true)
  return visible.length > 0 ? visible : pool
}

function adapterCounterKey(adapter: WindowsNetworkAdapter): string | null {
  const id = adapter.id.trim()
  if (id) return id.toUpperCase()
  const name = adapter.name.trim()
  if (name) return name
  const desc = adapter.description.trim()
  if (desc) return desc
  return null
}

/** Converts selected Windows adapters into a `Counters.values` map deduplicated by stable key. */
export function selectWindowsNetworkCounters(
  adapters: readonly WindowsNetworkAdapter[],
): Map<string, [number, number]> {
  const selected = selectWindowsNetworkAdapters(adapters)
  const values = new Map<string, [number, number]>()
  for (const adapter of selected) {
    const key = adapterCounterKey(adapter)
    if (!key) continue
    const received = parseNonNegativeSafeInt(adapter.receivedBytes)
    const sent = parseNonNegativeSafeInt(adapter.sentBytes)
    if (received === null || sent === null) continue
    // If the same GUID appears twice, keep the higher counter rather than double-counting.
    const existing = values.get(key)
    if (existing) {
      values.set(key, [Math.max(existing[0], received), Math.max(existing[1], sent)])
    } else {
      values.set(key, [received, sent])
    }
  }
  return values
}

/**
 * Normalizes a parsed snapshot value (`{ items: [...] }`, `{ items: {...} }`, array or single
 * object) into validated `WindowsNetworkAdapter` entries, dropping invalid or negative rows.
 */
export function parseWindowsNetworkSnapshotValue(parsed: unknown): WindowsNetworkAdapter[] | null {
  let rawRows: unknown[]
  if (Array.isArray(parsed)) {
    rawRows = parsed
  } else if (typeof parsed === 'object' && parsed !== null) {
    const record = parsed as Record<string, unknown>
    if ('items' in record) {
      const items = record.items
      if (Array.isArray(items)) rawRows = items
      else if (items && typeof items === 'object') rawRows = [items]
      else rawRows = []
    } else {
      rawRows = [record]
    }
  } else {
    return null
  }

  const adapters: WindowsNetworkAdapter[] = []
  for (const row of rawRows) {
    if (typeof row !== 'object' || row === null || Array.isArray(row)) continue
    const entry = row as Record<string, unknown>
    const receivedBytes = parseNonNegativeSafeInt(entry.receivedBytes ?? entry.ReceivedBytes)
    const sentBytes = parseNonNegativeSafeInt(entry.sentBytes ?? entry.SentBytes)
    if (receivedBytes === null || sentBytes === null) continue

    const id = String(entry.id ?? entry.Id ?? entry.DeviceID ?? entry.InstanceID ?? '').trim()
    const name = String(entry.name ?? entry.Name ?? '').trim()
    const description = String(
      entry.description ?? entry.Description ?? entry.InterfaceDescription ?? '',
    ).trim()
    if (!id && !name && !description) continue

    const rawStatus = entry.status ?? entry.Status ?? entry.InterfaceOperationalStatus
    const status = typeof rawStatus === 'string' || typeof rawStatus === 'number' ? rawStatus : null

    const rawType = entry.interfaceType ?? entry.InterfaceType ?? entry.NetworkInterfaceType
    const interfaceType =
      typeof rawType === 'string' || typeof rawType === 'number' ? rawType : null

    adapters.push({
      id,
      name,
      description,
      receivedBytes,
      sentBytes,
      status,
      interfaceType,
      hardwareInterface: parseOptionalBoolean(entry.hardwareInterface ?? entry.HardwareInterface),
      virtual: parseOptionalBoolean(entry.virtual ?? entry.Virtual),
      pnpDeviceId: parseOptionalString(entry.pnpDeviceId ?? entry.PnPDeviceID),
      hidden: parseOptionalBoolean(entry.hidden ?? entry.Hidden),
    })
  }
  return adapters
}

/**
 * Parses a JSON-encoded Windows network adapter snapshot string.
 * Supports `{ items: [...] }`, `{ items: {...} }`, bare arrays and single objects.
 */
export function parseWindowsNetworkSnapshot(text: string): WindowsNetworkAdapter[] | null {
  const trimmed = text.trim()
  if (!trimmed) return null
  let parsed: unknown
  try {
    parsed = JSON.parse(trimmed)
  } catch {
    return null
  }
  return parseWindowsNetworkSnapshotValue(parsed)
}

/** Reads Windows network interface counters from the native Rust host kernel. */
export async function readWindowsNetworkAdapters(
  runNativeTask: NativeTaskRunner = nativeTask,
): Promise<WindowsNetworkAdapter[] | null> {
  const raw = await runNativeTask<WindowsNetworkAdaptersResponse>('network.windowsAdapters', {})
  return parseWindowsNetworkSnapshotValue(raw)
}

/**
 * Computes received and sent bytes per second between two Windows counter snapshots.
 * - Aggregates only interfaces present in both snapshots to avoid spikes on newly attached NICs;
 * - Clamps per-adapter negative deltas (counter reset or wrap) to 0 without discarding other NICs;
 * - Returns null on non-positive elapsed time or when no interfaces are shared.
 */
export function windowsNetworkRates(from: Counters, to: Counters): [number, number] | null {
  const seconds = (to.at - from.at) / 1000
  if (!(seconds > 0)) return null
  let received = 0
  let sent = 0
  let shared = 0
  for (const [key, [nextRx, nextTx]] of to.values) {
    const before = from.values.get(key)
    if (!before) continue
    const deltaRx = nextRx - before[0]
    const deltaTx = nextTx - before[1]
    received += deltaRx >= 0 ? deltaRx : 0
    sent += deltaTx >= 0 ? deltaTx : 0
    shared++
  }
  if (shared === 0) return null
  return [Math.round(received / seconds), Math.round(sent / seconds)]
}

export interface WindowsNetworkSamplerOptions {
  /** Injectable adapter snapshot reader (defaults to the native Rust host kernel). */
  readAdapters?: ReadWindowsNetworkAdapters
  /** Maximum time to wait for a single snapshot before resolving to null (ms). */
  timeoutMs?: number
}

interface PendingSample {
  seq: number
  timer: ReturnType<typeof setTimeout>
  resolve: (adapters: WindowsNetworkAdapter[] | null) => void
}

/**
 * Deduplicating, cancellable Windows network adapter sampler backed by the native Rust kernel.
 * Concurrent `sample()` calls share one in-flight read, and `close()` (triggered by
 * `SystemReader.forget()` when no observers remain) cancels pending reads cleanly.
 */
export class WindowsNetworkSampler {
  private inflight: Promise<WindowsNetworkAdapter[] | null> | null = null
  private pending: PendingSample | null = null
  private nextSeq = 0
  private generation = 0

  private readonly readAdapters: ReadWindowsNetworkAdapters
  private readonly timeoutMs: number

  constructor(options: WindowsNetworkSamplerOptions = {}) {
    this.readAdapters = options.readAdapters ?? (() => readWindowsNetworkAdapters())
    this.timeoutMs = options.timeoutMs ?? DEFAULT_SAMPLE_TIMEOUT_MS
  }

  /** Reads one snapshot of all Windows interfaces; returns null on error, timeout or cancellation. */
  sample(): Promise<WindowsNetworkAdapter[] | null> {
    if (this.inflight) return this.inflight
    const generation = this.generation
    const run = this.sampleOnce(generation).finally(() => {
      if (this.inflight === run) this.inflight = null
    })
    this.inflight = run
    return run
  }

  /** Cancels any pending read and resets in-flight state when no observers remain. */
  close(): void {
    this.generation++
    this.inflight = null
    this.settlePending(null, null)
  }

  private sampleOnce(generation: number): Promise<WindowsNetworkAdapter[] | null> {
    const seq = ++this.nextSeq
    return new Promise<WindowsNetworkAdapter[] | null>((resolve) => {
      const timer = setTimeout(() => {
        if (this.pending?.seq !== seq) return
        this.inflight = null
        this.settlePending(seq, null)
      }, this.timeoutMs)
      timer.unref?.()

      this.pending = { seq, timer, resolve }

      let request: Promise<WindowsNetworkAdapter[] | null>
      try {
        request = Promise.resolve(this.readAdapters())
      } catch {
        this.settlePending(seq, null)
        return
      }

      void request.then(
        (adapters) => {
          if (this.generation !== generation || this.pending?.seq !== seq) return
          this.settlePending(seq, adapters ? parseWindowsNetworkSnapshotValue(adapters) : null)
        },
        () => {
          if (this.generation !== generation || this.pending?.seq !== seq) return
          this.settlePending(seq, null)
        },
      )
    })
  }

  private settlePending(seq: number | null, result: WindowsNetworkAdapter[] | null): void {
    const pending = this.pending
    if (!pending) return
    if (seq !== null && pending.seq !== seq) return
    this.pending = null
    clearTimeout(pending.timer)
    pending.resolve(result)
  }
}

export function resolveWindowsPowerShellPath(env: WindowsEnv = process.env): string {
  return path.win32.join(
    resolveWindowsSystemRoot(env),
    'System32',
    'WindowsPowerShell',
    'v1.0',
    'powershell.exe',
  )
}
