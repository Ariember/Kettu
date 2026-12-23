// Topology link metadata and Fleet remote.status polling/projection for GPUI.
// Only non-secret fields cross: public IP addresses, URLs with credentials, and
// relay access keys are never included.
import { isDeepStrictEqual } from 'node:util'
import { pollInTurn } from '@shared/remote/poll'
import { relayOrigin } from '@shared/remote/relay'
import { localizedRegionName } from '@shared/remote/relay-regions'
import { isHostDisconnected, type ClientRelayNodes, type HostStatus } from '@shared/remote/hosts'
import {
  isRelayVia,
  MAX_SESSION_REPORTS,
  privateAddress,
  withSessions,
  type SessionVia,
} from '@shared/remote/sessions'
import type { RemoteStatus } from '@shared/remote/status'
import { pathKindOf, type PathKind, type RelayPool, type RelayState } from '@shared/remote/topology'

/** How often the Fleet view polls each online host's `remote.status` while open. */
export const FLEET_STATUS_POLL_MS = 3_000

export interface WireHostLink {
  via: SessionVia
  path: PathKind
  rtt: number | null
  rttScope: 'end' | 'relay'
  relayName?: string
  relayPool?: RelayPool
  address?: string
  standbyVia?: SessionVia
  standbyPath?: PathKind
  standbyRelayName?: string
  signalRelayName?: string
}

export interface WireFleetDevice {
  id: string
  name: string
  kind: string
  platform?: string
  online: boolean
  lastConnectedAt: number | null
}

export interface WireFleetRelay {
  pool: RelayPool
  name: string
  rtt: number | null
  state: RelayState
}

export interface WireFleetSession {
  device: string
  via: SessionVia
  relay?: string
  address?: string
  rtt: number | null
  since: number
  bytesIn: number
  bytesOut: number
  standby?: {
    via: SessionVia
    relay?: string
  }
}

export interface WireFleetStatus {
  report: 'ok' | 'old'
  devices: WireFleetDevice[]
  sessions: WireFleetSession[]
  relays: WireFleetRelay[]
}

type Clean = (value: unknown, maxChars: number) => string | null

function poolOf(via: SessionVia): RelayPool {
  switch (via) {
    case 'own-relay':
      return 'own'
    case 'official-relay':
      return 'official'
    case 'main-relay':
      return 'main'
    default:
      return 'community'
  }
}

function relayViaOf(origin: string, nodes: ClientRelayNodes | undefined): SessionVia {
  if (nodes?.own.some((node) => relayOrigin(node.origin) === origin)) return 'own-relay'
  const node = nodes?.official.find((entry) => relayOrigin(entry.url) === origin)
  if (node?.id === 'main') return 'main-relay'
  return node?.group === 'official' ? 'official-relay' : 'community-relay'
}

function relayHostLabel(origin: string, clean: Clean): string | undefined {
  const host = URL.parse(origin)?.host
  return clean(host ?? origin, 100) ?? undefined
}

function resolveRelayLabel(
  origin: string,
  nodes: ClientRelayNodes | undefined,
  locale: string,
  clean: Clean,
  region?: string,
  regionNames?: Record<string, string>,
): { name?: string; rtt: number | null } {
  const own = nodes?.own.find((node) => relayOrigin(node.origin) === origin)
  if (own) {
    return {
      name: clean(own.name, 80) ?? relayHostLabel(origin, clean),
      rtt: clampRtt(own.rtt),
    }
  }
  const official = nodes?.official.find((node) => relayOrigin(node.url) === origin)
  if (official) {
    const localized = localizedRegionName(official.name, official.names, locale)
    return {
      name: clean(localized, 80) ?? relayHostLabel(origin, clean),
      rtt: clampRtt(official.rtt),
    }
  }
  const localized = localizedRegionName(region, regionNames, locale)
  return {
    name: clean(localized, 80) ?? relayHostLabel(origin, clean),
    rtt: null,
  }
}

function clampRtt(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 && value <= 600_000
    ? Math.round(value)
    : null
}

export function isHostExplicitlyDisconnected(detail: HostStatus | null): boolean {
  return isHostDisconnected(detail?.connection)
}

export function projectHostLink(
  detail: HostStatus | null,
  nodes: ClientRelayNodes | undefined,
  locale: string,
  clean: Clean,
): WireHostLink | undefined {
  const connection = detail?.connection
  if (!detail || !connection || connection.state !== 'online') return undefined

  let via: SessionVia
  let relayOriginValue: string | undefined
  if (detail.ssh) {
    via = 'ssh'
  } else if ('peer' in connection) {
    via = 'p2p'
  } else if ('relay' in connection) {
    relayOriginValue = relayOrigin(connection.relay) ?? connection.relay
    via = connection.own ? 'own-relay' : relayViaOf(relayOriginValue, nodes)
  } else {
    via = privateAddress(connection.address.host) ? 'lan-direct' : 'direct'
  }

  const path = pathKindOf(via)
  let relayName: string | undefined
  let relayPool: RelayPool | undefined
  let relayRtt: number | null = null
  if (relayOriginValue && isRelayVia(via)) {
    relayPool = poolOf(via)
    const region = 'region' in connection ? connection.region : undefined
    const regionNames = 'regionNames' in connection ? connection.regionNames : undefined
    const resolved = resolveRelayLabel(relayOriginValue, nodes, locale, clean, region, regionNames)
    relayName = resolved.name
    relayRtt = resolved.rtt
  }

  const directRtt = clampRtt(connection.rtt)
  const rtt = directRtt ?? (relayPool ? relayRtt : null)
  const rttScope: 'end' | 'relay' = directRtt !== null || !relayPool ? 'end' : 'relay'

  const rawAddress =
    'address' in connection && (via === 'lan-direct' || via === 'direct')
      ? privateAddress(connection.address.host)
      : null
  const address = rawAddress ? (clean(rawAddress, 128) ?? undefined) : undefined

  const standbyOrigin = connection.standbyRelay ? relayOrigin(connection.standbyRelay) : null
  const standbyVia = standbyOrigin ? relayViaOf(standbyOrigin, nodes) : undefined
  const standbyPath = standbyVia ? pathKindOf(standbyVia) : undefined
  const standbyRelayName = standbyOrigin
    ? resolveRelayLabel(standbyOrigin, nodes, locale, clean).name
    : undefined
  const signalRelayName = via === 'p2p' ? standbyRelayName : undefined

  return {
    via,
    path,
    rtt,
    rttScope,
    ...(relayName ? { relayName } : {}),
    ...(relayPool ? { relayPool } : {}),
    ...(address ? { address } : {}),
    ...(standbyVia ? { standbyVia, standbyPath } : {}),
    ...(standbyRelayName ? { standbyRelayName } : {}),
    ...(signalRelayName ? { signalRelayName } : {}),
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function relayStateOf(raw: unknown): RelayState {
  if (raw === 'connected') return 'connected'
  if (raw === 'connecting') return 'connecting'
  if (raw === 'standby') return 'standby'
  return 'down'
}

/**
 * Validates a `remote.status` reply received from another computer (matching upstream
 * `useFleetStatuses`): requires a plain object with a `devices` array and replaces `sessions`
 * with the sanitized result of `withSessions(...)`.
 */
export function validateFleetRemoteStatus(raw: unknown): RemoteStatus | null {
  if (!isRecord(raw) || !Array.isArray(raw.devices)) return null
  const checked = { ...raw } as Record<string, unknown>
  delete checked.sessions
  return { ...(checked as unknown as RemoteStatus), ...withSessions(raw.sessions) }
}

/**
 * Projects a validated remote host's `RemoteStatus` into a bounded, secret-free wire payload
 * for GPUI Fleet topology rendering.
 */
export function projectFleetStatus(
  status: RemoteStatus,
  nodes: ClientRelayNodes | undefined,
  locale: string,
  clean: Clean,
): WireFleetStatus {
  const report: 'ok' | 'old' = Array.isArray(status.sessions) ? 'ok' : 'old'

  const onlineSet = new Set<string>()
  if (Array.isArray(status.online)) {
    for (const id of status.online) {
      if (typeof id === 'string' && id.length > 0 && id.length <= 128) onlineSet.add(id)
    }
  }

  const devices: WireFleetDevice[] = []
  const seenDevices = new Set<string>()
  for (const raw of status.devices.slice(0, MAX_SESSION_REPORTS)) {
    if (!isRecord(raw) || typeof raw.id !== 'string') continue
    const id = clean(raw.id, 128)
    if (!id || id !== raw.id || seenDevices.has(id)) continue
    seenDevices.add(id)
    const name = clean(raw.name, 128) ?? id
    const kind = clean(raw.kind, 32) ?? 'desktop'
    const platform = clean(raw.platform, 64) ?? undefined
    const lastConnectedAt =
      typeof raw.lastConnectedAt === 'number' &&
      Number.isSafeInteger(raw.lastConnectedAt) &&
      raw.lastConnectedAt >= 0
        ? raw.lastConnectedAt
        : null
    devices.push({
      id,
      name,
      kind,
      ...(platform ? { platform } : {}),
      online: onlineSet.has(id),
      lastConnectedAt,
    })
  }

  const relaysByKey = new Map<string, WireFleetRelay>()
  const originLabels = new Map<string, string>()
  const addRelay = (
    url: unknown,
    pool: RelayPool,
    rtt: unknown,
    state: RelayState,
    name?: unknown,
    names?: unknown,
  ): void => {
    if (typeof url !== 'string' || url.length > 300) return
    const origin = relayOrigin(url)
    if (!origin) return
    const safeNames = isRecord(names)
      ? (Object.fromEntries(
          Object.entries(names).filter(([k, v]) => typeof k === 'string' && typeof v === 'string'),
        ) as Record<string, string>)
      : undefined
    const rawName = typeof name === 'string' ? name : undefined
    const localized = localizedRegionName(rawName, safeNames, locale)
    const resolved = resolveRelayLabel(origin, nodes, locale, clean, rawName, safeNames)
    const label = clean(localized, 80) ?? resolved.name ?? relayHostLabel(origin, clean)
    if (!label) return
    originLabels.set(origin, label)
    const clampedRtt = clampRtt(rtt) ?? resolved.rtt
    const key = `${pool}:${label.toLowerCase()}`
    const existing = relaysByKey.get(key)
    if (existing) {
      if (state === 'down' || (existing.state !== 'down' && state === 'connected')) {
        existing.state = state
      }
      if (existing.rtt === null && clampedRtt !== null) existing.rtt = clampedRtt
      return
    }
    relaysByKey.set(key, {
      pool,
      name: label,
      rtt: clampedRtt,
      state,
    })
  }

  const relay = status.relay
  if (isRecord(relay)) {
    if (relay.state === 'on') {
      if (Array.isArray(relay.relays)) {
        for (const entry of relay.relays.slice(0, MAX_SESSION_REPORTS)) {
          if (!isRecord(entry) || !isRecord(entry.connection)) continue
          const pool: RelayPool =
            entry.group === 'official'
              ? 'official'
              : entry.group === 'community'
                ? 'community'
                : 'main'
          addRelay(
            entry.url,
            pool,
            entry.rtt,
            relayStateOf(entry.connection.state),
            entry.name,
            entry.names,
          )
        }
      }
      if (Array.isArray(relay.available)) {
        for (const entry of relay.available.slice(0, MAX_SESSION_REPORTS)) {
          if (!isRecord(entry) || !isRecord(entry.connection)) continue
          if (entry.connection.state !== 'standby') continue
          const pool: RelayPool = entry.group === 'community' ? 'community' : 'official'
          addRelay(entry.url, pool, entry.rtt, 'standby', entry.name, entry.names)
        }
      }
    }
    const ownEntries = Array.isArray(relay.ownRelays)
      ? relay.ownRelays
      : isRecord(relay.own)
        ? [relay.own]
        : []
    for (const entry of ownEntries.slice(0, MAX_SESSION_REPORTS)) {
      if (!isRecord(entry) || entry.enabled === false) continue
      const state: RelayState = isRecord(entry.connection)
        ? relayStateOf(entry.connection.state)
        : clampRtt(entry.rtt) !== null
          ? 'connected'
          : 'connecting'
      addRelay(entry.url, 'own', entry.rtt, state, entry.name)
    }
  }

  const resolveSessionRelay = (origin: string | undefined): string | undefined => {
    if (!origin) return undefined
    const normalized = relayOrigin(origin) ?? origin
    return originLabels.get(normalized) ?? resolveRelayLabel(normalized, nodes, locale, clean).name
  }

  const sessions: WireFleetSession[] = []
  for (const sess of status.sessions ?? []) {
    const relayName = isRelayVia(sess.via) ? resolveSessionRelay(sess.relay) : undefined
    const standbyRelay =
      sess.standby && isRelayVia(sess.standby.via)
        ? resolveSessionRelay(sess.standby.relay)
        : undefined
    const rawAddr =
      sess.via === 'lan-direct' || sess.via === 'direct' ? privateAddress(sess.address) : null
    const address = rawAddr ? (clean(rawAddr, 128) ?? undefined) : undefined
    sessions.push({
      device: sess.device,
      via: sess.via,
      ...(relayName ? { relay: relayName } : {}),
      ...(address ? { address } : {}),
      rtt: sess.rtt,
      since: sess.since,
      bytesIn: sess.bytesIn,
      bytesOut: sess.bytesOut,
      ...(sess.standby
        ? {
            standby: {
              via: sess.standby.via,
              ...(standbyRelay ? { relay: standbyRelay } : {}),
            },
          }
        : {}),
    })
  }

  return {
    report,
    devices,
    sessions,
    relays: [...relaysByKey.values()],
  }
}

export interface FleetTopologyStatusesOptions {
  readStatus: (hostId: string) => Promise<{ generation: number; status: RemoteStatus }>
  currentGeneration: (hostId: string) => number | null
  onChanged: () => void
  pollMs?: number
}

/**
 * Per-host independent `remote.status` poller for the Fleet topology view, matching upstream
 * `useFleetStatuses`:
 * - Only polls while `active` is true and only for already-online hosts (never dials).
 * - Each online host runs its own `pollInTurn` loop so a slow host never blocks others.
 * - Transient RPC failures keep the last valid status while the host remains online on the same
 *   generation and retry after `pollMs`.
 * - Offline transitions, port closes, resyncs, generation changes, removals, or closing Fleet
 *   immediately stop pollers and invalidate stale cached statuses.
 */
export class FleetTopologyStatuses {
  private active = false
  private closed = false
  private readonly pollMs: number
  private readonly pollers = new Map<string, { generation: number; stop: () => void }>()
  private readonly statuses = new Map<string, { generation: number; status: RemoteStatus }>()

  constructor(private readonly options: FleetTopologyStatusesOptions) {
    this.pollMs = Math.max(10, options.pollMs ?? FLEET_STATUS_POLL_MS)
  }

  isActive(): boolean {
    return this.active && !this.closed
  }

  setActive(active: boolean, onlineHosts: ReadonlyMap<string, number>): boolean {
    if (this.closed) return false
    if (this.active === active) {
      return active ? this.syncOnline(onlineHosts) : false
    }
    this.active = active
    if (!active) {
      this.stopAllPollers()
      const had = this.statuses.size > 0
      this.statuses.clear()
      return had
    }
    return this.syncOnline(onlineHosts)
  }

  syncOnline(onlineHosts: ReadonlyMap<string, number>): boolean {
    let changed = false
    for (const [hostId, entry] of [...this.statuses]) {
      if (!this.active || this.closed || onlineHosts.get(hostId) !== entry.generation) {
        this.statuses.delete(hostId)
        changed = true
      }
    }
    for (const [hostId, poller] of [...this.pollers]) {
      if (!this.active || this.closed || onlineHosts.get(hostId) !== poller.generation) {
        poller.stop()
        this.pollers.delete(hostId)
      }
    }
    if (this.active && !this.closed) {
      for (const [hostId, generation] of onlineHosts) {
        if (this.pollers.has(hostId)) continue
        const stop = pollInTurn(() => this.pollHost(hostId, generation), this.pollMs)
        this.pollers.set(hostId, { generation, stop })
      }
    }
    return changed
  }

  invalidateHost(hostId: string): boolean {
    const poller = this.pollers.get(hostId)
    if (poller) {
      poller.stop()
      this.pollers.delete(hostId)
    }
    return this.statuses.delete(hostId)
  }

  statusFor(hostId: string, generation: number | null): RemoteStatus | null {
    if (!this.active || this.closed || generation === null) return null
    const entry = this.statuses.get(hostId)
    return entry && entry.generation === generation ? entry.status : null
  }

  close(): void {
    if (this.closed) return
    this.closed = true
    this.active = false
    this.stopAllPollers()
    this.statuses.clear()
  }

  private stopAllPollers(): void {
    for (const poller of this.pollers.values()) {
      poller.stop()
    }
    this.pollers.clear()
  }

  private async pollHost(hostId: string, generation: number): Promise<void> {
    if (this.closed || !this.active) return
    const activePoller = this.pollers.get(hostId)
    if (!activePoller || activePoller.generation !== generation) return
    if (this.options.currentGeneration(hostId) !== generation) {
      this.invalidateIfStale(hostId, generation)
      return
    }
    let reply: { generation: number; status: RemoteStatus }
    try {
      reply = await this.options.readStatus(hostId)
    } catch (error) {
      if (this.options.currentGeneration(hostId) !== generation) {
        this.invalidateIfStale(hostId, generation)
        return
      }
      throw error
    }
    if (this.closed || !this.active) return
    if (
      reply.generation !== generation ||
      this.pollers.get(hostId)?.generation !== generation ||
      this.options.currentGeneration(hostId) !== generation
    ) {
      return
    }
    const validated = validateFleetRemoteStatus(reply.status)
    if (!validated) return
    const previous = this.statuses.get(hostId)
    if (
      previous &&
      previous.generation === generation &&
      isDeepStrictEqual(previous.status, validated)
    ) {
      return
    }
    this.statuses.set(hostId, { generation, status: validated })
    this.options.onChanged()
  }

  private invalidateIfStale(hostId: string, generation: number): void {
    const poller = this.pollers.get(hostId)
    if (poller && poller.generation === generation) {
      poller.stop()
      this.pollers.delete(hostId)
    }
    const cached = this.statuses.get(hostId)
    if (cached && cached.generation === generation) {
      this.statuses.delete(hostId)
      if (!this.closed) this.options.onChanged()
    }
  }
}
