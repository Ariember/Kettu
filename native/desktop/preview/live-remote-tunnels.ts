// Cross-host client port tunnels & loopback port discovery over official Oinas remote contracts:
// - Data Lane `core:forward` (via ClientForwardsManager, scoped per remote host) for local 127.0.0.1 tunnels
// - Host-admin `forwards.listPorts` with Data Lane `core:ports` fallback for loopback port discovery
// - Host-admin `host.info` (`features.remoteDataControl`), `forwards.status`, `forwards.disconnectAll`,
//   and `settings.update` (`allowUserForwards` / `allowLanForwards`) with generation fencing.
import type { LaneTarget } from '@shared/remote/data-lane'
import { portErrorCode } from '@shared/port-rpc'
import {
  assertRemoteSettingsPatchAllowed,
  splitSettingsPatch,
  withHostSettings,
  type HostInfo,
  type HostSettingsPart,
} from '@shared/remote/host-admin'
import { parseCustomForwardTarget } from '@shared/remote-settings-inputs'
import type { MuxStream } from '@shared/remote/stream-mux'
import type { ClientForwardTunnel } from '@shared/remote/transfers'
import {
  isLoopbackForwardHost,
  isValidForwardPort,
  MAX_DISCOVERED_PORTS,
  sanitizeProcessName,
  type ActiveUserForwardTunnel,
  type DiscoveredLoopbackPort,
  type RemoteForwardTunnel,
  type UserForwardsStatus,
} from '@shared/remote/user-forwards'
import { DEFAULT_SETTINGS, type SettingsPatch } from '@shared/settings'
import { validateSettingsPatch } from '../../../src/host-services/settings-schema'
import {
  ClientForwardsManager,
  type ClientForwardListenLoopbackFn,
} from '../../../src/remote-host/client-tunnels'
import type { OpenDataStreamOptions } from '../../../src/remote-host/data-lane'
import { discoverRemoteLoopbackPorts } from '../../../src/remote-host/user-forwards'
import type { RemoteDataControlPort, RemoteEvent, RemoteHostRow } from './live-remote-hub'
import type { Service } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

const MAX_HOST_ID_CHARS = 128
const MAX_TUNNEL_ID_CHARS = 128
const MAX_TARGET_CHARS = 256
const MAX_LABEL_CHARS = 80
const MAX_ACTIVE_FORWARDS = 64

export interface WireRemoteActiveForward {
  id: string
  deviceId: string
  deviceName: string
  host: string
  port: number
  via: 'direct' | 'relay'
  openedAt: number
}

export interface WireRemoteDiscoveredPort {
  host: '127.0.0.1' | '::1'
  port: number
  process?: string
}

export interface WireHostTunnelsSnapshot {
  hostId: string
  generation: number
  remoteDataControl: boolean
  allowUserForwards: boolean
  allowLanForwards: boolean
  activeForwards: WireRemoteActiveForward[]
  ports: WireRemoteDiscoveredPort[]
  clientTunnels: ClientForwardTunnel[]
}

export interface RemoteTunnelsHub {
  settingsGeneration(hostId: string): number | null
  dataControlPort(hostId: string): RemoteDataControlPort
  viaOfHost(hostId: string): 'direct' | 'relay'
  openDataStream(
    hostId: string,
    target: LaneTarget,
    meta?: Record<string, unknown>,
    options?: OpenDataStreamOptions,
  ): Promise<MuxStream>
  openDataStreamForGeneration?(
    hostId: string,
    generation: number,
    target: LaneTarget,
    meta?: Record<string, unknown>,
    options?: OpenDataStreamOptions,
  ): Promise<MuxStream>
  subscribe(listener: (event: RemoteEvent) => void): () => void
}

export interface LiveRemoteTunnelsOptions {
  /** Optional loopback TCP listener factory for deterministic isolated tests. */
  listenLoopback?: ClientForwardListenLoopbackFn
  /** Optional local reserved-port guard (prevents binding Oinas's own internal ports). */
  isBlockedLocalPort?: (port: number) => boolean
  /** Optional override for Data Lane `core:ports` discovery (for deterministic tests). */
  discoverPorts?: (hostId: string, generation: number) => Promise<DiscoveredLoopbackPort[]>
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: readonly string[]): void {
  for (const key of Object.keys(data)) {
    if (!allowed.includes(key)) throw new PreviewError('unexpected_field')
  }
}

function parseId(value: unknown, maxLen: number): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > maxLen ||
    value.trim() !== value ||
    /[\s\p{Cc}\ud800-\udfff]/u.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseGeneration(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function sanitizeLabel(value: unknown, fallback = ''): string {
  if (typeof value !== 'string') return fallback
  const clean = value
    .replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069\ud800-\udfff]+/gu, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  if (!clean) return fallback
  return clean.length > MAX_LABEL_CHARS ? clean.slice(0, MAX_LABEL_CHARS).trimEnd() : clean
}

function sanitizePorts(raw: readonly DiscoveredLoopbackPort[]): WireRemoteDiscoveredPort[] {
  const seen = new Set<string>()
  const out: WireRemoteDiscoveredPort[] = []
  for (const entry of raw) {
    if (!entry || typeof entry !== 'object') continue
    if (entry.host !== '127.0.0.1' && entry.host !== '::1') continue
    if (!isValidForwardPort(entry.port)) continue
    const key = `${entry.host}:${entry.port}`
    if (seen.has(key)) continue
    seen.add(key)
    const proc = entry.process !== undefined ? sanitizeProcessName(entry.process) : undefined
    out.push({
      host: entry.host,
      port: entry.port,
      ...(proc ? { process: proc } : {}),
    })
    if (out.length >= MAX_DISCOVERED_PORTS) break
  }
  out.sort((a, b) => a.port - b.port || a.host.localeCompare(b.host))
  return out
}

function sanitizeActiveForwards(
  raw: readonly ActiveUserForwardTunnel[],
): WireRemoteActiveForward[] {
  const out: WireRemoteActiveForward[] = []
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue
    if (!isValidForwardPort(item.port)) continue
    const id = sanitizeLabel(item.id)
    const deviceId = sanitizeLabel(item.deviceId)
    const host = sanitizeLabel(item.host)
    if (!id || !deviceId || !host) continue
    out.push({
      id,
      deviceId,
      deviceName: sanitizeLabel(item.deviceName, deviceId),
      host,
      port: item.port,
      via: item.via === 'direct' ? 'direct' : 'relay',
      openedAt:
        typeof item.openedAt === 'number' && Number.isFinite(item.openedAt) ? item.openedAt : 0,
    })
    if (out.length >= MAX_ACTIVE_FORWARDS) break
  }
  return out
}

function mapTunnelError(error: unknown): PreviewError {
  if (error instanceof PreviewError) return error
  const code = portErrorCode(error)
  switch (code) {
    case 'forbidden':
    case 'restricted':
      return new PreviewError('operation_restricted')
    case 'busy':
      return new PreviewError('session_busy')
    case 'invalid_params':
      return new PreviewError('invalid_request')
    case 'not_found':
      return new PreviewError('not_found')
    case 'unavailable':
    case 'agent_unavailable':
      return new PreviewError('agent_unavailable')
    case 'unknown_method':
    case 'unsupported':
      return new PreviewError('unsupported_op')
    default:
      return new PreviewError(toSafeErrorCode(error, 'request_failed'))
  }
}

function isUnsupportedRpc(error: unknown): boolean {
  const code = portErrorCode(error)
  return code === 'unknown_method' || code === 'unsupported'
}

export class LiveRemoteTunnelsService {
  private readonly manager: ClientForwardsManager
  private readonly hubUnsub: () => void
  private readonly tunnelGeneration = new Map<string, number>()
  private closed = false

  constructor(
    private readonly hub: RemoteTunnelsHub,
    private readonly options: LiveRemoteTunnelsOptions = {},
  ) {
    this.manager = new ClientForwardsManager({
      openDataStream: (hostId, target, meta, opts) => {
        const expectedGen = this.tunnelGeneration.get(hostId)
        if (expectedGen === undefined) {
          return Promise.reject(new PreviewError('session_closed'))
        }
        if (typeof this.hub.openDataStreamForGeneration === 'function') {
          return this.hub.openDataStreamForGeneration(hostId, expectedGen, target, meta, opts)
        }
        return this.hub.openDataStream(hostId, target, meta, opts)
      },
      viaOfHost: (hostId) => this.hub.viaOfHost(hostId),
      isBlockedLocalPort: options.isBlockedLocalPort,
      listenLoopback: options.listenLoopback,
    })
    this.hubUnsub = this.hub.subscribe((event) => {
      if (event.type === 'closed' || event.type === 'resync') {
        this.closeHost(event.hostId)
      }
    })
  }

  private pruneHostGenerationIfIdle(hostId: string): void {
    if (
      !this.manager.hasActiveForHost(hostId) &&
      !this.manager.listPendingOwnerIds().includes(hostId)
    ) {
      this.tunnelGeneration.delete(hostId)
    }
  }

  /** Lists active built-in client tunnels currently open for `hostId` (or all hosts when omitted). */
  listClientTunnels(hostId?: string): ClientForwardTunnel[] {
    if (this.closed) return []
    if (hostId !== undefined) {
      return this.manager.listClientTunnels(hostId, hostId)
    }
    const out: ClientForwardTunnel[] = []
    for (const trackedHostId of this.tunnelGeneration.keys()) {
      out.push(...this.manager.listClientTunnels(trackedHostId, trackedHostId))
    }
    out.sort((a, b) => a.createdAt - b.createdAt || a.localPort - b.localPort)
    return out
  }

  /** Cancels in-flight opens and closes every local built-in client tunnel targeting `hostId`. */
  closeHost(hostId: string): void {
    this.tunnelGeneration.delete(hostId)
    this.manager.closeByOwner(hostId, 'Remote host connection reset')
  }

  /** Closes non-loopback client tunnels targeting `hostId` (e.g. when LAN forwarding is turned off). */
  private closeNonLoopbackForHost(hostId: string): void {
    const existing = this.manager.listClientTunnels(hostId, hostId)
    for (const tunnel of existing) {
      if (!isLoopbackForwardHost(tunnel.remoteHost)) {
        this.manager.close(hostId, tunnel.id)
      }
    }
    this.pruneHostGenerationIfIdle(hostId)
  }

  /** Disposes all local client tunnels and hub subscriptions. */
  close(): void {
    if (this.closed) return
    this.closed = true
    this.hubUnsub()
    this.tunnelGeneration.clear()
    this.manager.dispose('Desktop remote tunnels closed')
  }

  private assertGeneration(hostId: string, generation: number): RemoteDataControlPort {
    if (this.closed) throw new PreviewError('session_closed')
    const current = this.hub.settingsGeneration(hostId)
    if (current === null) throw new PreviewError('agent_unavailable')
    if (current !== generation) throw new PreviewError('session_closed')
    const port = this.hub.dataControlPort(hostId)
    if (port.generation !== generation) throw new PreviewError('session_closed')
    return port
  }

  private async readPorts(
    port: RemoteDataControlPort,
    hostId: string,
    generation: number,
  ): Promise<WireRemoteDiscoveredPort[]> {
    try {
      const listed = await port.listHostPorts()
      return sanitizePorts(listed)
    } catch (error) {
      if (!isUnsupportedRpc(error)) {
        // Fallback to Data Lane `core:ports` only if admin RPC is unavailable/unsupported;
        // otherwise return empty list rather than failing the whole status snapshot.
        return []
      }
    }
    try {
      const discovered = this.options.discoverPorts
        ? await this.options.discoverPorts(hostId, generation)
        : await discoverRemoteLoopbackPorts(
            (targetHostId, target, meta, opts) =>
              typeof this.hub.openDataStreamForGeneration === 'function'
                ? this.hub.openDataStreamForGeneration(targetHostId, generation, target, meta, opts)
                : this.hub.openDataStream(targetHostId, target, meta, opts),
            hostId,
          )
      return sanitizePorts(discovered)
    } catch {
      return []
    }
  }

  private async buildSnapshot(
    port: RemoteDataControlPort,
    hostId: string,
    generation: number,
    preloaded?: { info?: HostInfo; part?: HostSettingsPart; forwards?: UserForwardsStatus },
  ): Promise<WireHostTunnelsSnapshot> {
    const [info, part] = await Promise.all([
      preloaded?.info !== undefined ? Promise.resolve(preloaded.info) : port.info(),
      preloaded?.part !== undefined ? Promise.resolve(preloaded.part) : port.settingsGet(),
    ])
    this.assertGeneration(hostId, generation)
    const remoteDataControl = info.remoteDataControl === true
    const allowUserForwards = part.remote.allowUserForwards === true
    const allowLanForwards = allowUserForwards && part.remote.allowLanForwards === true

    let activeForwards: WireRemoteActiveForward[] = []
    let ports: WireRemoteDiscoveredPort[] = []
    if (remoteDataControl && allowUserForwards) {
      const [forwardsStatus, discovered] = await Promise.all([
        preloaded?.forwards !== undefined
          ? Promise.resolve(preloaded.forwards)
          : port.forwardsStatus().catch(() => null),
        this.readPorts(port, hostId, generation),
      ])
      this.assertGeneration(hostId, generation)
      if (forwardsStatus) {
        activeForwards = sanitizeActiveForwards(forwardsStatus.activeTunnels)
      }
      ports = discovered
    } else if (remoteDataControl && preloaded?.forwards) {
      activeForwards = sanitizeActiveForwards(preloaded.forwards.activeTunnels)
    }

    return {
      hostId,
      generation,
      remoteDataControl,
      allowUserForwards,
      allowLanForwards,
      activeForwards,
      ports,
      clientTunnels: this.listClientTunnels(hostId),
    }
  }

  /**
   * Handles a `hostTunnels` request from either `HostsService` (Settings > Remote / Host scope)
   * or `RemoteWorkspaceService` (isolated remote window).
   */
  async handle(
    data: unknown,
    shownHostIds?: ReadonlySet<string>,
  ): Promise<
    | WireHostTunnelsSnapshot
    | { snapshot: WireHostTunnelsSnapshot; opened: ClientForwardTunnel }
    | { snapshot: WireHostTunnelsSnapshot; closedId: string }
  > {
    if (!isRecord(data)) throw new PreviewError('invalid_request')
    if (data.action !== undefined && data.action !== 'hostTunnels' && data.action !== 'tunnels') {
      throw new PreviewError('invalid_request')
    }
    const hostId = parseId(data.hostId, MAX_HOST_ID_CHARS)
    const generation = parseGeneration(data.generation)
    if (shownHostIds && !shownHostIds.has(hostId)) {
      throw new PreviewError('operation_restricted')
    }
    const op = data.op
    if (
      op !== 'status' &&
      op !== 'refreshPorts' &&
      op !== 'openTunnel' &&
      op !== 'closeTunnel' &&
      op !== 'setToggle' &&
      op !== 'disconnectAll'
    ) {
      throw new PreviewError('invalid_request')
    }

    const port = this.assertGeneration(hostId, generation)
    try {
      switch (op) {
        case 'status':
        case 'refreshPorts': {
          checkAllowedKeys(data, ['action', 'hostId', 'generation', 'op'])
          return await this.buildSnapshot(port, hostId, generation)
        }
        case 'openTunnel': {
          checkAllowedKeys(data, [
            'action',
            'hostId',
            'generation',
            'op',
            'target',
            'remotePort',
            'remoteHost',
            'localPort',
          ])
          const [info, part] = await Promise.all([port.info(), port.settingsGet()])
          this.assertGeneration(hostId, generation)
          const allowUserForwards = part.remote.allowUserForwards === true
          const allowLanForwards = allowUserForwards && part.remote.allowLanForwards === true
          if (!allowUserForwards) {
            throw new PreviewError('operation_restricted')
          }

          let remotePort: number
          let remoteHost: string | undefined
          if (data.target !== undefined) {
            if (
              data.remotePort !== undefined ||
              data.remoteHost !== undefined ||
              typeof data.target !== 'string' ||
              data.target.length > MAX_TARGET_CHARS ||
              /[\p{Cc}\ud800-\udfff]/u.test(data.target)
            ) {
              throw new PreviewError('invalid_request')
            }
            const parsed = parseCustomForwardTarget(data.target, allowLanForwards)
            if (!parsed) {
              // Distinguish LAN target rejected by policy from malformed syntax.
              const parsedWithLan = parseCustomForwardTarget(data.target, true)
              throw new PreviewError(parsedWithLan ? 'operation_restricted' : 'invalid_request')
            }
            remotePort = parsed.remotePort
            remoteHost = parsed.remoteHost
          } else {
            if (typeof data.remotePort !== 'number' || !isValidForwardPort(data.remotePort)) {
              throw new PreviewError('invalid_request')
            }
            remotePort = data.remotePort
            if (data.remoteHost !== undefined) {
              if (
                typeof data.remoteHost !== 'string' ||
                data.remoteHost.length === 0 ||
                data.remoteHost.length > MAX_TARGET_CHARS ||
                /[\p{Cc}\ud800-\udfff]/u.test(data.remoteHost)
              ) {
                throw new PreviewError('invalid_request')
              }
              const parsed = parseCustomForwardTarget(
                `${data.remoteHost}:${remotePort}`,
                allowLanForwards,
              )
              if (!parsed) {
                const parsedWithLan = parseCustomForwardTarget(
                  `${data.remoteHost}:${remotePort}`,
                  true,
                )
                throw new PreviewError(parsedWithLan ? 'operation_restricted' : 'invalid_request')
              }
              remoteHost = parsed.remoteHost
            }
          }

          let localPort: number | undefined
          if (data.localPort !== undefined) {
            if (
              typeof data.localPort !== 'number' ||
              (data.localPort !== 0 && !isValidForwardPort(data.localPort))
            ) {
              throw new PreviewError('invalid_request')
            }
            localPort = data.localPort
          }

          const prevGen = this.tunnelGeneration.get(hostId)
          if (prevGen !== undefined && prevGen !== generation) {
            this.closeHost(hostId)
          }
          this.tunnelGeneration.set(hostId, generation)
          let openedRaw: RemoteForwardTunnel
          try {
            openedRaw = await this.manager.open(hostId, {
              hostId,
              ...(remoteHost ? { remoteHost } : {}),
              remotePort,
              ...(localPort !== undefined ? { localPort } : {}),
            })
          } catch (openErr) {
            this.pruneHostGenerationIfIdle(hostId)
            this.assertGeneration(hostId, generation)
            throw openErr
          }
          // If generation changed or the host reset while awaiting preflight/bind, immediately tear down the new tunnel.
          try {
            this.assertGeneration(hostId, generation)
            if (this.tunnelGeneration.get(hostId) !== generation) {
              throw new PreviewError('session_closed')
            }
          } catch (genErr) {
            try {
              this.manager.close(hostId, openedRaw.id)
            } catch {
              // Tunnel may already have been closed by a concurrent host reset.
            }
            this.pruneHostGenerationIfIdle(hostId)
            throw genErr
          }
          const opened: ClientForwardTunnel = this.listClientTunnels(hostId).find(
            (item) => item.id === openedRaw.id,
          ) ?? {
            id: openedRaw.id,
            hostId: openedRaw.hostId,
            localHost: openedRaw.localHost,
            localPort: openedRaw.localPort,
            remoteHost: remoteHost ?? '127.0.0.1',
            remotePort: openedRaw.remotePort,
            via: this.hub.viaOfHost(hostId),
            createdAt: openedRaw.createdAt,
          }
          const snapshot = await this.buildSnapshot(port, hostId, generation, { info, part })
          return { snapshot, opened }
        }
        case 'closeTunnel': {
          checkAllowedKeys(data, ['action', 'hostId', 'generation', 'op', 'tunnelId'])
          const tunnelId = parseId(data.tunnelId, MAX_TUNNEL_ID_CHARS)
          const owned = this.listClientTunnels(hostId).some((item) => item.id === tunnelId)
          if (!owned) throw new PreviewError('not_found')
          this.manager.close(hostId, tunnelId)
          this.pruneHostGenerationIfIdle(hostId)
          const snapshot = await this.buildSnapshot(port, hostId, generation)
          return { snapshot, closedId: tunnelId }
        }
        case 'setToggle': {
          checkAllowedKeys(data, ['action', 'hostId', 'generation', 'op', 'field', 'value'])
          const field = data.field
          if (field !== 'allowUserForwards' && field !== 'allowLanForwards') {
            throw new PreviewError('invalid_request')
          }
          if (typeof data.value !== 'boolean') {
            throw new PreviewError('invalid_request')
          }
          const [info, part] = await Promise.all([port.info(), port.settingsGet()])
          this.assertGeneration(hostId, generation)
          if (info.remoteDataControl !== true) {
            throw new PreviewError('operation_restricted')
          }
          if (
            field === 'allowLanForwards' &&
            data.value &&
            part.remote.allowUserForwards !== true
          ) {
            throw new PreviewError('operation_restricted')
          }
          const file = withHostSettings(DEFAULT_SETTINGS, part)
          const validated = validateSettingsPatch({ remote: { [field]: data.value } })
          const { host, client } = splitSettingsPatch(validated)
          if (!host || client) throw new PreviewError('operation_restricted')
          assertRemoteSettingsPatchAllowed(file, { ...host })
          const updatedPart = await port.settingsUpdate(host as SettingsPatch)
          this.assertGeneration(hostId, generation)
          if (field === 'allowUserForwards' && !data.value) {
            this.closeHost(hostId)
          } else if (field === 'allowLanForwards' && !data.value) {
            this.closeNonLoopbackForHost(hostId)
          }
          return await this.buildSnapshot(port, hostId, generation, { info, part: updatedPart })
        }
        case 'disconnectAll': {
          checkAllowedKeys(data, ['action', 'hostId', 'generation', 'op', 'confirmed'])
          if (data.confirmed !== true) throw new PreviewError('invalid_request')
          const info = await port.info()
          this.assertGeneration(hostId, generation)
          if (info.remoteDataControl !== true) {
            throw new PreviewError('operation_restricted')
          }
          const forwards = await port.disconnectAllForwards()
          this.assertGeneration(hostId, generation)
          this.closeHost(hostId)
          return await this.buildSnapshot(port, hostId, generation, { info, forwards })
        }
      }
    } catch (error) {
      throw mapTunnelError(error)
    }
  }
}

export interface DesktopTunnelsHub extends RemoteTunnelsHub {
  list(): RemoteHostRow[]
}

/**
 * Desktop-local `tunnels` service wired into `LiveServices`.
 * Enforces `id === 0` and validates target `hostId` against known hosts on the local `RemoteHub`.
 */
export class TunnelsService implements Service {
  private readonly inner: LiveRemoteTunnelsService

  constructor(
    private readonly hub: DesktopTunnelsHub,
    options?: LiveRemoteTunnelsOptions,
  ) {
    this.inner = new LiveRemoteTunnelsService(hub, options)
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (id !== 0) throw new PreviewError('invalid_session_id')
    const knownHostIds = new Set(this.hub.list().map((row) => row.id))
    return await this.inner.handle(data, knownHostIds)
  }

  async close(): Promise<void> {
    this.inner.close()
  }
}
