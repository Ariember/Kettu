// Live remote hosts management service for GPUI --live mode.
// Lazily starts the shared RemoteHub on explicit user requests and uses
// HostClient's existing APIs with strict schema validation, pairing link
// secrecy, SSH deploy confirmation, snapshot-bound known-ID checks, and safe errors.
import { isDeepStrictEqual } from 'node:util'
import { DEVICE_ID, isDeviceName } from '@shared/remote/device'
import { addressText, isPort, parseDirectAddress } from '@shared/remote/address'
import {
  hostDisplayName,
  hostOriginalName,
  nextRemoteHostName,
  parseHostPairingState,
  parseSshAddress,
  type ClientRelayNodes,
  type HostPairingFailure,
  type HostPairingState,
  type HostStatus,
  type HostStop,
  type RelayProblem,
  type SshAddress,
  type SshStep,
} from '@shared/remote/hosts'
import { PAIRING_URL, normalizeShortPairingCode, parsePairingLink } from '@shared/remote/pairing'
import type { RedeemShortPairingResult } from '@shared/remote/short-pairing'
import type { RemoteEvent, RemoteHostRow, RemoteHub, RemoteIdentityStatus } from './live-remote-hub'
import type {
  LiveRemoteRelay,
  WireRelayCandidate,
  WireRelayDiscovery,
  WireRelayDiscoveryReason,
  WireRelayDiscoveryState,
} from './live-remote-relay'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'
import { readHostSettings, type HostSettingsView } from './live-host-settings'
import { HostFiles, type HostFilesView } from './live-host-files'
import {
  hostAddresses,
  hostMode,
  hostRoutes,
  clientRelayNodes,
  type HostRoutes,
  type RelayNodes,
} from './live-host-routes'
import { buildHostRelayChain } from '@shared/remote/relay-ui-model'
import { isRegionId } from '@shared/remote/relay-regions'
import type { LiveSettings } from './live-settings'
import { FleetUpdates, type FleetView } from './live-fleet-updates'

export type {
  WireRelayCandidate,
  WireRelayDiscovery,
  WireRelayDiscoveryReason,
  WireRelayDiscoveryState,
}

const DEVICE_MODEL = 'Kettu Desktop'

const LIST_KEYS = new Set(['action'])
const PAIR_KEYS = new Set(['action', 'link'])
const ADD_SSH_KEYS = new Set(['action', 'target', 'sshPort', 'identityFile', 'confirmedDeploy'])
const CANCEL_PAIRING_KEYS = new Set(['action', 'pairId'])
const DISMISS_PAIRING_KEYS = new Set(['action'])
const RECONNECT_KEYS = new Set(['action', 'hostId'])
const RENAME_KEYS = new Set(['action', 'hostId', 'generation', 'expectedRevision', 'name'])
const REMOVE_KEYS = new Set(['action', 'hostId', 'confirmed', 'expectedRevision'])
const ENABLE_RELAY_KEYS = new Set(['action', 'confirmed', 'revision'])
const REFRESH_RELAY_KEYS = new Set(['action'])
const DISABLE_RELAY_KEYS = new Set(['action'])
const PAIR_RELAY_KEYS = new Set(['action', 'candidateId', 'confirmed', 'revision'])

const MAX_LINK_CHARS = 4096
const MAX_HOST_ID_CHARS = 128
const MAX_CANDIDATE_ID_CHARS = 128
const MAX_LABEL_CHARS = 128
const MAX_VERSION_CHARS = 64
const MAX_VIA_CHARS = 64
const MAX_HOSTS = 200

const KNOWN_STATES: ReadonlySet<WireHostState> = new Set([
  'online',
  'connecting',
  'offline',
  'stopped',
])

const KNOWN_RELAY_STATES: ReadonlySet<WireRelayDiscoveryState> = new Set([
  'off',
  'loading',
  'ready',
  'failed',
])

const KNOWN_RELAY_REASONS: ReadonlySet<WireRelayDiscoveryReason> = new Set([
  'signed_out',
  'cloud_disabled',
  'unavailable',
  'expired',
  'unauthorized',
  'unsupported',
])

export type WireHostState = 'online' | 'connecting' | 'offline' | 'stopped'

export interface WireHost {
  id: string
  name: string
  systemName?: string
  platform: string
  online: boolean
  state: WireHostState
  stopReason?: HostStop
  relayProblem?: RelayProblem
  version: string
  via?: string
  isSsh: boolean
  sshTarget?: string
  lastOnlineAt: number | null
  addedAt?: number
  sshPort?: number
  directAddresses?: string[]
  routes?: HostRoutes
  deviceName?: string
  generation?: number
}

export type WirePairingPhase = 'connecting' | 'confirm' | 'ssh' | 'added' | 'failed' | 'cancelled'

export type WireSshStep = SshStep['step']

export interface WirePairing {
  pairId: number
  mode: 'link' | 'ssh' | 'relay'
  phase: WirePairingPhase
  confirmCode?: string
  sshStep?: WireSshStep
  sshVersion?: string
  sshFromVersion?: string
  sshTarget?: string
  addedHostId?: string
  addedHostName?: string
  updated?: boolean
  reason?:
    | HostPairingFailure
    | 'code_not_found'
    | 'code_rate_limited'
    | 'code_unavailable'
    | 'cloud_disabled'
}

export type WireIdentityStatus = RemoteIdentityStatus

export interface WireHostsSnapshot {
  revision: number
  autoUpdateSshDaemons?: boolean
  relayNodes?: RelayNodes
  relayPreferenceUnavailable?: boolean
  hosts: WireHost[]
  pairing: WirePairing | null
  identity: WireIdentityStatus
  relay?: WireRelayDiscovery
}

type RelayDiscoveryController = Pick<
  LiveRemoteRelay,
  'snapshot' | 'enable' | 'refresh' | 'disable' | 'pair'
>

type SnapshotBody = Omit<WireHostsSnapshot, 'revision'>
interface HostProjection {
  body: SnapshotBody
  displayedRoutes: Map<string, string[]>
}

type ParsedRequest =
  | { action: 'list' | 'refresh' }
  | {
      action: 'hostAddresses' | 'hostRoute'
      hostId: string
      selection: unknown
      expectedRevision: number
    }
  | { action: 'relayPreference'; selection: string | null; expectedRevision: number }
  | { action: 'measureNodes'; expectedRevision: number }
  | { action: 'sshAutoUpdate'; enabled: boolean; expectedRevision: number }
  | { action: 'pair'; link: string }
  | { action: 'updateRelay'; link: string; hostId: string; expectedRevision: number }
  | { action: 'addSsh'; address: SshAddress }
  | { action: 'cancelPairing'; pairId: number }
  | { action: 'dismissPairing' }
  | { action: 'reconnect'; hostId: string }
  | { action: 'remove'; hostId: string; expectedRevision: number }
  | {
      action: 'rename' | 'renameDevice'
      hostId: string
      generation: number
      expectedRevision: number
      name: string
    }
  | { action: 'enableRelay'; revision: number }
  | { action: 'refreshRelay' }
  | { action: 'disableRelay' }
  | { action: 'pairRelay'; candidateId: string; revision: number }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isRelayController(value: unknown): value is RelayDiscoveryController {
  return (
    isRecord(value) &&
    typeof value.snapshot === 'function' &&
    typeof value.enable === 'function' &&
    typeof value.refresh === 'function' &&
    typeof value.disable === 'function' &&
    typeof value.pair === 'function'
  )
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

const PAIRING_LINK_PREFIX = `${PAIRING_URL}#`.toLowerCase()

function hasSensitiveMarker(value: string): boolean {
  return (
    value.toLowerCase().includes(PAIRING_LINK_PREFIX) ||
    /-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-/i.test(value)
  )
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function requirePositiveInt(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseHostIdParam(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_HOST_ID_CHARS ||
    value.trim() !== value ||
    /\s/.test(value) ||
    hasControlOrSurrogate(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  const lowered = value.toLowerCase()
  if (value === '*' || value.includes('*') || lowered === 'all') {
    throw new PreviewError('invalid_request')
  }
  if (!DEVICE_ID.test(value) && !/^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function isOpaqueCandidateId(value: unknown): value is string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_CANDIDATE_ID_CHARS ||
    value.trim() !== value ||
    /\s/.test(value) ||
    hasControlOrSurrogate(value) ||
    hasSensitiveMarker(value)
  ) {
    return false
  }
  const lowered = value.toLowerCase()
  if (
    value === '.' ||
    value === '..' ||
    value === '*' ||
    value.includes('*') ||
    lowered === 'all'
  ) {
    return false
  }
  // Allow only opaque token characters; reject URLs, slashes, colons, and queries.
  return /^[A-Za-z0-9_-][A-Za-z0-9._-]{0,127}$/.test(value)
}

function parseCandidateIdParam(value: unknown): string {
  if (!isOpaqueCandidateId(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseLinkParam(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_LINK_CHARS ||
    hasControlOrSurrogate(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  const trimmed = value.trim()
  const short = normalizeShortPairingCode(trimmed)
  if (short) return short
  if (!trimmed || parsePairingLink(trimmed) === null) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseSshAddParams(data: Record<string, unknown>): SshAddress {
  if (!Object.hasOwn(data, 'confirmedDeploy') || data.confirmedDeploy !== true) {
    throw new PreviewError('invalid_request')
  }
  if (typeof data.target !== 'string' || hasControlOrSurrogate(data.target)) {
    throw new PreviewError('invalid_request')
  }
  if (data.identityFile !== undefined) {
    if (typeof data.identityFile !== 'string' || hasControlOrSurrogate(data.identityFile)) {
      throw new PreviewError('invalid_request')
    }
  }
  const parsed = parseSshAddress({
    target: data.target,
    ...(data.sshPort !== undefined ? { sshPort: data.sshPort } : {}),
    ...(data.identityFile !== undefined ? { identityFile: data.identityFile } : {}),
  })
  if (!parsed) throw new PreviewError('invalid_request')
  return parsed
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data) || !Object.hasOwn(data, 'action') || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'list':
    case 'refresh':
      checkAllowedKeys(data, LIST_KEYS)
      return { action: data.action }
    case 'sshAutoUpdate':
      checkAllowedKeys(data, new Set(['action', 'enabled', 'expectedRevision']))
      if (typeof data.enabled !== 'boolean') throw new PreviewError('invalid_request')
      return {
        action: data.action,
        enabled: data.enabled,
        expectedRevision: requirePositiveInt(data.expectedRevision),
      }
    case 'hostAddresses':
    case 'hostRoute':
      checkAllowedKeys(data, new Set(['action', 'hostId', 'selection', 'expectedRevision']))
      return {
        action: data.action,
        hostId: parseHostIdParam(data.hostId),
        selection: data.selection,
        expectedRevision: requirePositiveInt(data.expectedRevision),
      }
    case 'relayPreference':
      checkAllowedKeys(data, new Set(['action', 'selection', 'expectedRevision']))
      if (data.selection !== null && !isRegionId(data.selection))
        throw new PreviewError('invalid_request')
      return {
        action: data.action,
        selection: data.selection,
        expectedRevision: requirePositiveInt(data.expectedRevision),
      }
    case 'measureNodes':
      checkAllowedKeys(data, new Set(['action', 'expectedRevision']))
      return { action: data.action, expectedRevision: requirePositiveInt(data.expectedRevision) }
    case 'pair':
      checkAllowedKeys(data, PAIR_KEYS)
      return { action: 'pair', link: parseLinkParam(data.link) }
    case 'updateRelay':
      checkAllowedKeys(data, new Set(['action', 'link', 'hostId', 'expectedRevision']))
      return {
        action: data.action,
        link: parseLinkParam(data.link),
        hostId: parseHostIdParam(data.hostId),
        expectedRevision: requirePositiveInt(data.expectedRevision),
      }
    case 'addSsh':
      checkAllowedKeys(data, ADD_SSH_KEYS)
      return { action: 'addSsh', address: parseSshAddParams(data) }
    case 'cancelPairing':
      checkAllowedKeys(data, CANCEL_PAIRING_KEYS)
      return { action: 'cancelPairing', pairId: requirePositiveInt(data.pairId) }
    case 'dismissPairing':
      checkAllowedKeys(data, DISMISS_PAIRING_KEYS)
      return { action: 'dismissPairing' }
    case 'reconnect':
      checkAllowedKeys(data, RECONNECT_KEYS)
      return { action: 'reconnect', hostId: parseHostIdParam(data.hostId) }
    case 'rename':
    case 'renameDevice': {
      checkAllowedKeys(data, RENAME_KEYS)
      if (
        typeof data.name !== 'string' ||
        (data.name !== '' &&
          (!isDeviceName(data.name) || sanitizeText(data.name, MAX_LABEL_CHARS) === null))
      ) {
        throw new PreviewError('invalid_request')
      }
      if (data.action === 'renameDevice' && data.name === '')
        throw new PreviewError('invalid_request')
      return {
        action: data.action,
        hostId: parseHostIdParam(data.hostId),
        expectedRevision: requirePositiveInt(data.expectedRevision),
        generation: requirePositiveInt(data.generation),
        name: data.name,
      }
    }
    case 'remove':
      checkAllowedKeys(data, REMOVE_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      if (!Object.hasOwn(data, 'expectedRevision')) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'remove',
        hostId: parseHostIdParam(data.hostId),
        expectedRevision: requirePositiveInt(data.expectedRevision),
      }
    case 'enableRelay':
      checkAllowedKeys(data, ENABLE_RELAY_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      if (!Object.hasOwn(data, 'revision')) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'enableRelay',
        revision: requirePositiveInt(data.revision),
      }
    case 'refreshRelay':
      checkAllowedKeys(data, REFRESH_RELAY_KEYS)
      return { action: 'refreshRelay' }
    case 'disableRelay':
      checkAllowedKeys(data, DISABLE_RELAY_KEYS)
      return { action: 'disableRelay' }
    case 'pairRelay':
      checkAllowedKeys(data, PAIR_RELAY_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      if (!Object.hasOwn(data, 'revision')) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'pairRelay',
        candidateId: parseCandidateIdParam(data.candidateId),
        revision: requirePositiveInt(data.revision),
      }
    default:
      throw new PreviewError('invalid_request')
  }
}

function sanitizeText(raw: unknown, maxChars: number): string | null {
  if (typeof raw !== 'string') return null
  const cleaned = raw
    .replace(/[\p{Cc}\ud800-\udfff]/gu, ' ')
    .trim()
    .replace(/\s+/g, ' ')
  if (!cleaned || hasSensitiveMarker(cleaned)) return null
  return cleaned.length > maxChars ? cleaned.slice(0, maxChars) : cleaned
}

function sanitizeRelayText(raw: unknown, maxChars: number): string | null {
  const cleaned = sanitizeText(raw, maxChars)
  if (!cleaned) return null
  if (/\b(?:https?|wss?):\/\//i.test(cleaned) || /\bbearer\s+/i.test(cleaned)) {
    return null
  }
  return cleaned
}

function sanitizeRelaySnapshot(raw: unknown): WireRelayDiscovery {
  if (!isRecord(raw)) {
    return { state: 'off', enabled: false, candidates: [] }
  }
  const state: WireRelayDiscoveryState =
    typeof raw.state === 'string' && KNOWN_RELAY_STATES.has(raw.state as WireRelayDiscoveryState)
      ? (raw.state as WireRelayDiscoveryState)
      : 'off'
  const enabled = raw.enabled === true
  const reason: WireRelayDiscoveryReason | undefined =
    typeof raw.reason === 'string' &&
    KNOWN_RELAY_REASONS.has(raw.reason as WireRelayDiscoveryReason)
      ? (raw.reason as WireRelayDiscoveryReason)
      : undefined
  const candidates: WireRelayCandidate[] = []
  if (enabled && state !== 'off' && Array.isArray(raw.candidates)) {
    const seen = new Set<string>()
    for (const item of raw.candidates) {
      if (!isRecord(item) || !isOpaqueCandidateId(item.id) || seen.has(item.id)) continue
      seen.add(item.id)
      const name = sanitizeRelayText(item.name, MAX_LABEL_CHARS) ?? item.id
      const platform = sanitizeRelayText(item.platform, 32) ?? 'unknown'
      candidates.push({ id: item.id, name, platform })
      if (candidates.length >= MAX_HOSTS) break
    }
  }
  return {
    state,
    enabled,
    ...(reason !== undefined ? { reason } : {}),
    candidates,
  }
}

function sanitizeTimestamp(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function isPairingInFlight(pairing: WirePairing | null): boolean {
  return (
    pairing !== null &&
    (pairing.phase === 'connecting' || pairing.phase === 'confirm' || pairing.phase === 'ssh')
  )
}

function projectHostRow(row: RemoteHostRow, detail: HostStatus | null): WireHost | null {
  const id = sanitizeText(row.id, MAX_HOST_ID_CHARS)
  if (!id) return null

  const detailName = detail ? sanitizeText(hostDisplayName(detail), MAX_LABEL_CHARS) : null
  const name = detailName ?? sanitizeText(row.name, MAX_LABEL_CHARS) ?? id
  const rawSystem = detail ? sanitizeText(hostOriginalName(detail), MAX_LABEL_CHARS) : null
  const systemName = rawSystem && rawSystem !== name ? rawSystem : undefined

  const platform = sanitizeText(detail?.platform ?? row.platform, 32) ?? 'unknown'
  const version = sanitizeText(detail?.version ?? row.version, MAX_VERSION_CHARS) ?? ''

  const rawState = detail?.connection.state ?? row.state
  const state: WireHostState = KNOWN_STATES.has(rawState as WireHostState)
    ? (rawState as WireHostState)
    : row.online
      ? 'online'
      : 'offline'
  const online = detail
    ? detail.connection.state === 'online'
    : row.online === true && state === 'online'

  const stopReason = detail?.connection.state === 'stopped' ? detail.connection.reason : undefined
  const relayProblem = detail?.connection.state === 'offline' ? detail.connection.relay : undefined

  const isSsh = Boolean(detail?.ssh)
  const sshTarget = detail?.ssh?.target
    ? (sanitizeText(detail.ssh.target, MAX_LABEL_CHARS) ?? undefined)
    : undefined
  const via = sanitizeText(row.via, MAX_VIA_CHARS) ?? (isSsh ? 'ssh' : undefined)
  const lastOnlineAt = detail ? sanitizeTimestamp(detail.lastOnlineAt) : null
  const deviceName = sanitizeText(detail?.deviceName, MAX_LABEL_CHARS)
  const addedAt = sanitizeTimestamp(detail?.addedAt)
  const directAddresses =
    !isSsh && Array.isArray(detail?.addresses)
      ? detail.addresses.flatMap((raw) => {
          const addr = parseDirectAddress(raw)
          return addr ? [addressText(addr)] : []
        })
      : []

  return {
    id,
    name,
    ...(systemName !== undefined ? { systemName } : {}),
    platform,
    online,
    state,
    ...(stopReason !== undefined ? { stopReason } : {}),
    ...(relayProblem !== undefined ? { relayProblem } : {}),
    version,
    ...(via !== undefined ? { via } : {}),
    isSsh,
    ...(sshTarget !== undefined ? { sshTarget } : {}),
    lastOnlineAt,
    ...(addedAt !== null ? { addedAt } : {}),
    ...(deviceName ? { deviceName } : {}),
    ...(isPort(detail?.ssh?.sshPort) ? { sshPort: detail.ssh.sshPort } : {}),
    ...(directAddresses.length ? { directAddresses } : {}),
  }
}

export class HostsService {
  private closed = false
  private started = false
  private starting: Promise<void> | null = null
  private unsubscribe: (() => void) | null = null
  private revision = 0
  private nextPairId = 0
  private activePairing: WirePairing | null = null
  private redeeming: AbortController | null = null
  private suppressEmit = false
  private lastBody: SnapshotBody | null = null
  private displayedRoutes = new Map<string, string[]>()
  private shownHostIds = new Set<string>()
  private readonly fleet: FleetUpdates
  private readonly files: HostFiles
  private shownRelayCandidateIds = new Set<string>()
  private relayOpSeq = 0

  constructor(
    private readonly ctx: ServiceContext,
    private readonly hub: RemoteHub,
    private readonly redeem?: (
      code: string,
      signal: AbortSignal,
    ) => Promise<RedeemShortPairingResult>,
    private readonly settings?: LiveSettings,
  ) {
    this.fleet = new FleetUpdates(
      hub,
      (host) => this.shownHostIds.has(host),
      this.settings ? { profile: ctx.profile, settings: this.settings } : undefined,
    )
    this.files = new HostFiles(hub)
  }

  private getRelay(): RelayDiscoveryController | null {
    const relay: unknown = this.hub.relay
    return isRelayController(relay) ? relay : null
  }

  private requireRelay(): RelayDiscoveryController {
    const relay = this.getRelay()
    if (!relay) throw new PreviewError('operation_restricted')
    return relay
  }

  private readOptionalRelaySnapshot(): WireRelayDiscovery | undefined {
    const relay = this.getRelay()
    if (!relay) return undefined
    try {
      return sanitizeRelaySnapshot(relay.snapshot())
    } catch {
      return { state: 'failed', enabled: false, reason: 'unavailable', candidates: [] }
    }
  }

  private async ensureStarted(): Promise<void> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.started) return
    if (!this.starting) {
      this.starting = this.hub
        .start()
        .then(() => {
          if (this.closed) return
          this.started = true
          if (!this.unsubscribe) {
            this.unsubscribe = this.hub.subscribe((event) => this.onRemoteEvent(event))
          }
        })
        .catch((error: unknown) => {
          throw new PreviewError(toSafeErrorCode(error, 'host_start_failed'))
        })
        .finally(() => {
          this.starting = null
        })
    }
    await this.starting
    if (this.closed) throw new PreviewError('operation_restricted')
  }

  private relayProjection(): { relay?: WireRelayDiscovery; nodes?: ClientRelayNodes } {
    const relay = this.readOptionalRelaySnapshot()
    if (!this.started || !this.ctx.cloud() || !relay?.enabled) return { relay }
    try {
      return { relay, nodes: this.hub.client().relayNodes?.() }
    } catch {
      return { relay: { state: 'failed', enabled: false, reason: 'unavailable', candidates: [] } }
    }
  }

  private collectHosts(
    nodes?: ClientRelayNodes,
    displayedRoutes?: Map<string, string[]>,
  ): WireHost[] {
    const rows = this.hub.list()
    const client = this.hub.client()
    const seen = new Set<string>()
    const hosts: WireHost[] = []
    for (const row of rows) {
      if (!row || typeof row.id !== 'string' || seen.has(row.id)) continue
      seen.add(row.id)
      const detail = typeof client.statusOf === 'function' ? client.statusOf(row.id) : null
      const projected = projectHostRow(row, detail)
      if (!projected) continue
      if (detail && !detail.ssh && !detail.removed)
        projected.routes = hostRoutes(detail, nodes, sanitizeRelayText, displayedRoutes)
      if (projected.online) {
        const generation = this.hub.settingsGeneration(projected.id)
        if (generation !== null) projected.generation = generation
      }
      hosts.push(projected)
      if (hosts.length >= MAX_HOSTS) break
    }
    return hosts
  }

  private isLiveHostId(hostId: string): boolean {
    if (this.hub.list().some((row) => row.id === hostId)) return true
    const client = this.hub.client()
    return typeof client.statusOf === 'function' && client.statusOf(hostId) !== null
  }

  private readIdentityStatus(): WireIdentityStatus {
    const raw =
      typeof this.hub.identityStatus === 'function' ? this.hub.identityStatus() : undefined
    const plainTextKey = raw?.plainTextKey === true
    const keyFailed = raw?.keyFailed === true
    const degraded = raw?.degraded === true || plainTextKey || keyFailed
    return { plainTextKey, keyFailed, degraded }
  }

  private buildBody(): HostProjection {
    // Use exactly one relay snapshot for the wire labels and the private
    // slot list. Re-reading the live routes here can bind a label to a new slot.
    const { relay, nodes } = this.relayProjection()
    const displayedRoutes = new Map<string, string[]>()
    const hosts = this.started ? this.collectHosts(nodes, displayedRoutes) : []
    const choices =
      nodes && this.settings
        ? clientRelayNodes(
            nodes,
            this.settings.snapshot().remote.relayPreference,
            this.ctx.locale(),
            sanitizeRelayText,
          )
        : undefined
    const body: SnapshotBody = {
      hosts,
      ...(choices?.relayNodes.length ? choices : {}),
      ...(this.settings && hosts.some((h) => h.isSsh)
        ? { autoUpdateSshDaemons: this.settings.snapshot().remote.autoUpdateSshDaemons }
        : {}),
      pairing: this.activePairing ? { ...this.activePairing } : null,
      identity: this.readIdentityStatus(),
      ...(relay !== undefined ? { relay } : {}),
    }
    return { body, displayedRoutes }
  }

  private async setSshAutoUpdate(
    expectedRevision: number,
    enabled: boolean,
  ): Promise<WireHostsSnapshot> {
    if (!this.settings || this.lastBody?.autoUpdateSshDaemons === undefined)
      throw new PreviewError('operation_restricted')
    await this.settings.mutate((current) => {
      if (
        this.closed ||
        this.revision !== expectedRevision ||
        current.remote.autoUpdateSshDaemons !== this.lastBody?.autoUpdateSshDaemons ||
        !this.collectHosts().some((h) => h.isSsh && this.shownHostIds.has(h.id))
      )
        throw new PreviewError('conflict')
      return { ...current, remote: { ...current.remote, autoUpdateSshDaemons: enabled } }
    })
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private commitSnapshot(
    { body, displayedRoutes }: HostProjection,
    alwaysIncrement: boolean,
  ): WireHostsSnapshot | null {
    if (
      !alwaysIncrement &&
      this.lastBody &&
      isDeepStrictEqual(this.lastBody, body) &&
      isDeepStrictEqual(this.displayedRoutes, displayedRoutes)
    ) {
      return null
    }
    this.displayedRoutes = displayedRoutes
    this.lastBody = body
    this.shownHostIds = new Set(body.hosts.map((host) => host.id))
    this.fleet.syncHosts(this.shownHostIds)
    this.shownRelayCandidateIds = new Set(
      body.relay?.enabled ? body.relay.candidates.map((candidate) => candidate.id) : [],
    )
    return {
      revision: ++this.revision,
      ...body,
    }
  }

  private emitIfChanged(): void {
    if (this.closed || !this.started || this.suppressEmit) return
    const snapshot = this.commitSnapshot(this.buildBody(), false)
    if (snapshot) {
      this.ctx.emit(0, snapshot)
    }
  }

  private onRemoteEvent(event: RemoteEvent): void {
    if (this.closed || !this.started) return
    switch (event.type) {
      case 'changed':
      case 'closed':
      case 'resync':
        this.emitIfChanged()
        return
      case 'pairing':
        this.applyPairingEvent(event.pairId, event.state)
        return
      case 'event':
        return
    }
  }

  private applyPairingEvent(pairId: number, rawState: HostPairingState): void {
    const current = this.activePairing
    if (!current || current.pairId !== pairId || !isPairingInFlight(current)) return

    const state = parseHostPairingState(rawState)
    if (!state) return

    let next: WirePairing | null = null
    switch (state.state) {
      case 'connecting':
        next = {
          pairId,
          mode: current.mode,
          phase: 'connecting',
          ...(current.sshTarget ? { sshTarget: current.sshTarget } : {}),
        }
        break
      case 'confirm':
        next = {
          pairId,
          mode: current.mode,
          phase: 'confirm',
          ...(state.code ? { confirmCode: state.code } : {}),
        }
        break
      case 'ssh': {
        const sshVersion =
          state.step === 'installing'
            ? (sanitizeText(state.version, MAX_VERSION_CHARS) ?? undefined)
            : state.step === 'updating'
              ? (sanitizeText(state.to, MAX_VERSION_CHARS) ?? undefined)
              : undefined
        const sshFromVersion =
          state.step === 'updating'
            ? (sanitizeText(state.from, MAX_VERSION_CHARS) ?? undefined)
            : undefined
        next = {
          pairId,
          mode: 'ssh',
          phase: 'ssh',
          sshStep: state.step,
          ...(sshVersion ? { sshVersion } : {}),
          ...(sshFromVersion ? { sshFromVersion } : {}),
          ...(current.sshTarget ? { sshTarget: current.sshTarget } : {}),
        }
        break
      }
      case 'added': {
        const addedHostId = sanitizeText(state.host.id, MAX_HOST_ID_CHARS) ?? undefined
        const addedHostName =
          sanitizeText(hostDisplayName(state.host), MAX_LABEL_CHARS) ?? addedHostId
        next = {
          pairId,
          mode: current.mode,
          phase: 'added',
          ...(current.sshTarget ? { sshTarget: current.sshTarget } : {}),
          ...(addedHostId ? { addedHostId } : {}),
          ...(addedHostName ? { addedHostName } : {}),
          ...(state.updated === true ? { updated: true } : {}),
        }
        break
      }
      case 'failed':
        // Never forward raw `state.detail` (SSH stderr or raw exception strings) over the wire.
        next = {
          pairId,
          mode: current.mode,
          phase: 'failed',
          ...(current.sshTarget ? { sshTarget: current.sshTarget } : {}),
          reason: state.reason,
        }
        break
      case 'compare':
        // Reuse the existing confirm phase for discovery pairing; never forward raw transcript.
        next = {
          pairId,
          mode: current.mode,
          phase: 'confirm',
          confirmCode: state.code,
        }
        break
    }

    if (next) {
      this.activePairing = next
      this.emitIfChanged()
    }
  }

  // The client also checks that the payload belongs to this host before dialing.
  private canUpdateRelay(hostId: string): boolean {
    const row = this.lastBody?.hosts.find((item) => item.id === hostId)
    if (!row || row.isSsh || row.stopReason === 'removed' || row.stopReason === 'other_account')
      return false
    const host = this.hub.client().statusOf(hostId)
    return (
      !!host &&
      host.id === hostId &&
      !host.ssh &&
      !host.removed &&
      (host.connection.state !== 'stopped' ||
        (host.connection.reason !== 'removed' && host.connection.reason !== 'other_account'))
    )
  }

  private async resolvePairingCode(
    code: string,
    pairId: number,
    request: AbortController,
    expectedHostId?: string,
  ): Promise<void> {
    const current = () =>
      !this.closed &&
      this.activePairing?.pairId === pairId &&
      this.activePairing.phase === 'connecting' &&
      !request.signal.aborted
    const fail = (reason: NonNullable<WirePairing['reason']>) => {
      if (!current()) return
      this.activePairing = { pairId, mode: 'link', phase: 'failed', reason }
      this.emitIfChanged()
    }
    try {
      if (!this.redeem || !this.ctx.cloud()) return fail('cloud_disabled')
      const result = await this.redeem(code, request.signal)
      if (!current()) return
      if (!this.ctx.cloud()) return fail('cloud_disabled')
      if (!result.ok) {
        if (result.reason === 'rate_limited') return fail('code_rate_limited')
        if (result.reason === 'not_found' || result.reason === 'invalid')
          return fail('code_not_found')
        return fail('code_unavailable')
      }
      const payload = parsePairingLink(result.link)
      if (!payload || (result.expiresAt > 0 && result.expiresAt <= Date.now()))
        return fail('code_not_found')
      if (this.readIdentityStatus().keyFailed) return fail('code_unavailable')
      if (expectedHostId && !this.canUpdateRelay(expectedHostId)) return fail('other_host')
      this.redeeming = null
      this.hub.client().pair(pairId, payload, DEVICE_MODEL, expectedHostId)
    } catch {
      fail(this.ctx.cloud() ? 'code_unavailable' : 'cloud_disabled')
    } finally {
      if (this.redeeming === request) this.redeeming = null
    }
  }

  private async startLinkPairing(
    link: string,
    update?: Extract<ParsedRequest, { action: 'updateRelay' }>,
  ): Promise<WireHostsSnapshot> {
    if (isPairingInFlight(this.activePairing)) {
      throw new PreviewError('session_busy')
    }
    const short = normalizeShortPairingCode(link)
    const payload = short ? null : parsePairingLink(link)
    if (!payload && !short) {
      throw new PreviewError('invalid_request')
    }
    if (short && (!this.ctx.cloud() || !this.redeem)) throw new PreviewError('operation_restricted')
    await this.ensureStarted()
    if (update) {
      if (this.revision !== update.expectedRevision) throw new PreviewError('conflict')
      if (!this.canUpdateRelay(update.hostId)) throw new PreviewError('operation_restricted')
    }
    if (this.readIdentityStatus().keyFailed) {
      throw new PreviewError('host_start_failed')
    }
    const pairId = ++this.nextPairId
    const previous = this.activePairing
    // Set activePairing before invoking pair() so synchronous state callbacks are captured.
    this.activePairing = {
      pairId,
      mode: 'link',
      phase: 'connecting',
    }
    if (short) {
      const request = new AbortController()
      this.redeeming = request
      const snapshot = this.commitSnapshot(this.buildBody(), true)!
      void this.resolvePairingCode(short, pairId, request, update?.hostId)
      return snapshot
    }
    this.suppressEmit = true
    try {
      this.hub.client().pair(pairId, payload!, DEVICE_MODEL, update?.hostId)
    } catch (error) {
      this.activePairing = previous
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async startSshAdd(address: SshAddress): Promise<WireHostsSnapshot> {
    if (isPairingInFlight(this.activePairing)) {
      throw new PreviewError('session_busy')
    }
    await this.ensureStarted()
    if (this.readIdentityStatus().keyFailed) {
      throw new PreviewError('host_start_failed')
    }
    const pairId = ++this.nextPairId
    const previous = this.activePairing
    const safeTarget = sanitizeText(address.target, MAX_LABEL_CHARS) ?? undefined
    // Never include `identityFile` in wire state.
    this.activePairing = {
      pairId,
      mode: 'ssh',
      phase: 'ssh',
      sshStep: 'connecting',
      ...(safeTarget ? { sshTarget: safeTarget } : {}),
    }
    this.suppressEmit = true
    try {
      this.hub.client().addSsh(pairId, address, DEVICE_MODEL)
    } catch (error) {
      this.activePairing = previous
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async cancelPairing(pairId: number): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    const current = this.activePairing
    if (!current || current.pairId !== pairId || !isPairingInFlight(current)) {
      throw new PreviewError('not_found')
    }
    this.activePairing = {
      pairId,
      mode: current.mode,
      phase: 'cancelled',
      ...(current.sshTarget ? { sshTarget: current.sshTarget } : {}),
    }
    if (this.redeeming) {
      this.redeeming.abort()
      this.redeeming = null
      return this.commitSnapshot(this.buildBody(), true)!
    }
    try {
      this.hub.client().closePairing(pairId)
    } catch (error) {
      this.activePairing = current
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async dismissPairing(): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    if (isPairingInFlight(this.activePairing)) {
      throw new PreviewError('session_busy')
    }
    this.activePairing = null
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async reconnectHost(hostId: string): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    if (this.revision === 0 || !this.shownHostIds.has(hostId)) {
      throw new PreviewError('not_found')
    }
    if (!this.isLiveHostId(hostId)) {
      throw new PreviewError('conflict')
    }
    const client = this.hub.client()
    const detail = typeof client.statusOf === 'function' ? client.statusOf(hostId) : null
    if (
      detail?.removed ||
      (detail?.connection.state === 'stopped' && detail.connection.reason === 'removed')
    ) {
      throw new PreviewError('operation_restricted')
    }
    if (detail?.ssh && typeof client.manageSsh === 'function') {
      const result = await client.manageSsh(hostId, { kind: 'reconnect' })
      if (!result.ok) {
        if (result.reason === 'busy') throw new PreviewError('session_busy')
        if (result.reason === 'unknown_host') throw new PreviewError('conflict')
        throw new PreviewError('request_failed')
      }
    } else {
      await client.reconnect(hostId)
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  // Canonical names live on the computer itself. HostClient.rename changes the
  // connecting device name instead, so the Settings action uses settings.update.
  private async renameHost({
    action,
    hostId,
    name,
    generation,
    expectedRevision,
  }: Extract<ParsedRequest, { action: 'rename' | 'renameDevice' }>): Promise<WireHostsSnapshot> {
    if (!this.started || !this.shownHostIds.has(hostId))
      throw new PreviewError('operation_restricted')
    const displayed = this.lastBody?.hosts.find((h) => h.id === hostId)
    if (
      this.revision !== expectedRevision ||
      !displayed?.online ||
      displayed.generation !== generation
    )
      throw new PreviewError('conflict')
    const client = this.hub.client()
    const host = client.statusOf(hostId)
    const admin = this.hub.settingsPort(hostId)
    if (
      !host ||
      host.connection.state !== 'online' ||
      admin.generation !== generation ||
      sanitizeText(hostDisplayName(host), MAX_LABEL_CHARS) !== displayed.name
    )
      throw new PreviewError('conflict')
    if (action === 'renameDevice') {
      if (sanitizeText(host.deviceName, MAX_LABEL_CHARS) !== displayed.deviceName)
        throw new PreviewError('conflict')
      if (host.deviceName !== name && !client.rename(hostId, name))
        throw new PreviewError('agent_unavailable')
      // Do not synthesize an acknowledgement. The peer publishes the new
      // device name in a subsequent 'renamed' event if it accepts it.
      return this.commitSnapshot(this.buildBody(), true)!
    }
    const next = nextRemoteHostName(host, name)
    if (next.changed) {
      const saved = await admin.update({ remote: { name: next.value } })
      if (
        this.closed ||
        this.hub.settingsGeneration(hostId) !== generation ||
        !this.shownHostIds.has(hostId)
      )
        throw new PreviewError('session_closed')
      if (saved?.remote?.name !== next.value) throw new PreviewError('request_failed')
      if (host.displayName !== undefined) {
        if (client.statusOf(hostId)?.displayName !== host.displayName)
          throw new PreviewError('conflict')
        if (!client.setDisplayName(hostId, null)) throw new PreviewError('request_failed')
      }
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async saveRoute({
    hostId,
    action,
    selection,
    expectedRevision,
  }: Extract<
    ParsedRequest,
    { action: 'hostAddresses' | 'hostRoute' }
  >): Promise<WireHostsSnapshot> {
    if (!this.started || !this.shownHostIds.has(hostId))
      throw new PreviewError('operation_restricted')
    if (this.revision !== expectedRevision) throw new PreviewError('conflict')
    const client = this.hub.client()
    const host = client.statusOf(hostId)
    const displayed = this.lastBody?.hosts.find((row) => row.id === hostId)
    if (
      !host ||
      !displayed ||
      host.ssh ||
      host.removed ||
      host.id !== hostId ||
      displayed.isSsh ||
      displayed.stopReason === 'other_account'
    )
      throw new PreviewError('operation_restricted')
    const { nodes } = this.relayProjection()
    if (
      !isDeepStrictEqual(
        this.collectHosts(nodes).find((row) => row.id === hostId),
        displayed,
      )
    )
      throw new PreviewError('conflict')
    if (action === 'hostAddresses') {
      const next = hostAddresses(selection)
      if (!client.setAddresses(hostId, next)) throw new PreviewError('request_failed')
    } else {
      const slots = buildHostRelayChain(host, nodes).map((item) => item.slot)
      if (!isDeepStrictEqual(slots, this.displayedRoutes.get(hostId) ?? []))
        throw new PreviewError('conflict')
      const next = hostMode(host, nodes, selection)
      if (!client.setHostRelayRoute(hostId, next)) throw new PreviewError('request_failed')
    }
    if (!(await client.options.hosts.flushWritten())) throw new PreviewError('request_failed')
    if (this.closed || !this.isLiveHostId(hostId)) throw new PreviewError('session_closed')
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async chooseNode(
    request: Extract<ParsedRequest, { action: 'relayPreference' | 'measureNodes' }>,
  ): Promise<WireHostsSnapshot> {
    if (!this.started || !this.settings || !this.lastBody?.relayNodes?.length || !this.ctx.cloud())
      throw new PreviewError('operation_restricted')
    if (
      this.revision !== request.expectedRevision ||
      !this.relayProjection().nodes?.official.length
    )
      throw new PreviewError('conflict')
    const client = this.hub.client()
    if (request.action === 'measureNodes') {
      if (!(client.options.relay?.regions ?? client.options.relay?.discovered)?.measureClientRelays)
        throw new PreviewError('operation_restricted')
      await client.measureRelays()
    } else {
      const id = request.selection
      if (id !== null && !this.lastBody.relayNodes.some((node) => node.id === id))
        throw new PreviewError('invalid_request')
      const next = id === null ? 'auto' : 'official:' + id
      await this.settings.mutate((current) => {
        const { nodes } = this.relayProjection()
        if (
          this.closed ||
          !nodes ||
          this.revision !== request.expectedRevision ||
          (id !== null && !nodes.official.some((node) => node.id === id))
        )
          throw new PreviewError('conflict')
        return { ...current, remote: { ...current.remote, relayPreference: next } }
      })
      client.setRelayPreference(next)
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async removeHost(hostId: string, expectedRevision: number): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    if (this.revision === 0 || expectedRevision !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (!this.shownHostIds.has(hostId)) {
      throw new PreviewError('not_found')
    }
    if (!this.isLiveHostId(hostId)) {
      throw new PreviewError('conflict')
    }
    const removed = await this.hub.client().remove(hostId)
    if (!removed) {
      throw new PreviewError('conflict')
    }
    if (this.activePairing?.addedHostId === hostId) {
      this.activePairing = null
    }
    const snapshot = this.commitSnapshot(this.buildBody(), true)!
    if (snapshot.hosts.some((host) => host.id === hostId)) {
      throw new PreviewError('request_failed')
    }
    return snapshot
  }

  private async enableRelay(expectedRevision: number): Promise<WireHostsSnapshot> {
    const relay = this.requireRelay()
    const op = ++this.relayOpSeq
    await this.ensureStarted()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (op !== this.relayOpSeq) throw new PreviewError('conflict')
    if (this.revision === 0 || expectedRevision !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (this.readIdentityStatus().keyFailed) {
      throw new PreviewError('host_start_failed')
    }
    await relay.enable()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (op !== this.relayOpSeq) throw new PreviewError('conflict')
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async refreshRelay(): Promise<WireHostsSnapshot> {
    const relay = this.requireRelay()
    const op = ++this.relayOpSeq
    await this.ensureStarted()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (op !== this.relayOpSeq) throw new PreviewError('conflict')
    const current = this.readOptionalRelaySnapshot()
    if (!current?.enabled) {
      throw new PreviewError('operation_restricted')
    }
    await relay.refresh()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (op !== this.relayOpSeq) throw new PreviewError('conflict')
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private disableRelay(): WireHostsSnapshot {
    const relay = this.requireRelay()
    ++this.relayOpSeq
    this.shownRelayCandidateIds.clear()
    this.suppressEmit = true
    try {
      relay.disable()
      const current = this.activePairing
      if (current && current.mode === 'relay' && isPairingInFlight(current)) {
        this.activePairing = {
          pairId: current.pairId,
          mode: 'relay',
          phase: 'cancelled',
        }
        if (this.started) {
          try {
            this.hub.client().closePairing(current.pairId)
          } catch {
            // Best-effort cancellation of in-flight relay pairing on explicit stop.
          }
        }
      }
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async pairRelay(
    candidateId: string,
    expectedRevision: number,
  ): Promise<WireHostsSnapshot> {
    const relay = this.requireRelay()
    if (isPairingInFlight(this.activePairing)) {
      throw new PreviewError('session_busy')
    }
    await this.ensureStarted()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.revision === 0 || expectedRevision !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (this.readIdentityStatus().keyFailed) {
      throw new PreviewError('host_start_failed')
    }
    const currentRelay = this.readOptionalRelaySnapshot()
    if (!currentRelay?.enabled) {
      throw new PreviewError('operation_restricted')
    }
    if (!this.shownRelayCandidateIds.has(candidateId)) {
      throw new PreviewError('not_found')
    }
    if (!currentRelay.candidates.some((candidate) => candidate.id === candidateId)) {
      throw new PreviewError('conflict')
    }
    const pairId = ++this.nextPairId
    const previous = this.activePairing
    // Set activePairing before invoking relay.pair() so synchronous pairing callbacks are captured.
    this.activePairing = {
      pairId,
      mode: 'relay',
      phase: 'connecting',
    }
    this.suppressEmit = true
    try {
      relay.pair(pairId, candidateId, DEVICE_MODEL)
    } catch (error) {
      this.activePairing = previous
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  async handle(
    id: number,
    _token: number,
    data: unknown,
  ): Promise<WireHostsSnapshot | HostSettingsView | FleetView | HostFilesView> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!Number.isSafeInteger(id) || id < 0) throw new PreviewError('invalid_session_id')
    if (isRecord(data) && data.action === 'fleetUpdates') {
      if (id !== 0) throw new PreviewError('invalid_session_id')
      try {
        return await this.fleet.handle(parseHostIdParam(data.hostId), data)
      } catch (error) {
        throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
    }
    if (isRecord(data) && data.action === 'hostFiles') {
      if (id !== 0) throw new PreviewError('invalid_session_id')
      try {
        const view = await this.files.handle(data, this.shownHostIds)
        if (this.closed || !this.shownHostIds.has(view.hostId))
          throw new PreviewError('session_closed')
        return view
      } catch (error) {
        throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
    }
    if (isRecord(data) && data.action === 'hostSettings') {
      if (id !== 0) throw new PreviewError('invalid_session_id')
      checkAllowedKeys(data, new Set(['action', 'hostId', 'section', 'edit']))
      const hostId = parseHostIdParam(data.hostId)
      if (!this.shownHostIds.has(hostId)) throw new PreviewError('operation_restricted')
      try {
        const view = await readHostSettings(this.hub, hostId, data.section, data.edit, sanitizeText)
        if (this.closed || !this.shownHostIds.has(hostId)) throw new PreviewError('session_closed')
        return view
      } catch (error) {
        throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
    }
    const request = parseRequest(data)
    if (
      (request.action === 'rename' ||
        request.action === 'renameDevice' ||
        request.action === 'sshAutoUpdate' ||
        request.action === 'hostAddresses' ||
        request.action === 'hostRoute' ||
        request.action === 'relayPreference' ||
        request.action === 'measureNodes' ||
        request.action === 'enableRelay' ||
        request.action === 'refreshRelay' ||
        request.action === 'disableRelay' ||
        request.action === 'pairRelay') &&
      id !== 0
    ) {
      throw new PreviewError('invalid_session_id')
    }
    try {
      switch (request.action) {
        case 'list':
        case 'refresh':
          await this.ensureStarted()
          return this.commitSnapshot(this.buildBody(), true)!
        case 'sshAutoUpdate':
          return await this.setSshAutoUpdate(request.expectedRevision, request.enabled)
        case 'hostAddresses':
        case 'hostRoute':
          return await this.saveRoute(request)
        case 'relayPreference':
        case 'measureNodes':
          return await this.chooseNode(request)
        case 'pair':
          return await this.startLinkPairing(request.link)
        case 'updateRelay':
          return await this.startLinkPairing(request.link, request)
        case 'addSsh':
          return await this.startSshAdd(request.address)
        case 'cancelPairing':
          return await this.cancelPairing(request.pairId)
        case 'dismissPairing':
          return await this.dismissPairing()
        case 'reconnect':
          return await this.reconnectHost(request.hostId)
        case 'rename':
        case 'renameDevice':
          return await this.renameHost(request)
        case 'remove':
          return await this.removeHost(request.hostId, request.expectedRevision)
        case 'enableRelay':
          return await this.enableRelay(request.revision)
        case 'refreshRelay':
          return await this.refreshRelay()
        case 'disableRelay':
          return this.disableRelay()
        case 'pairRelay':
          return await this.pairRelay(request.candidateId, request.revision)
      }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  async close(): Promise<void> {
    if (this.closed) return
    this.closed = true
    this.fleet.close()
    ++this.relayOpSeq
    this.shownRelayCandidateIds.clear()
    const inFlightPairId =
      !this.redeeming && isPairingInFlight(this.activePairing) ? this.activePairing!.pairId : null
    this.redeeming?.abort()
    this.redeeming = null
    this.activePairing = null
    this.unsubscribe?.()
    this.unsubscribe = null
    const relay = this.getRelay()
    if (relay) {
      try {
        relay.disable()
      } catch {
        // Best-effort relay cleanup during shutdown.
      }
    }
    if (inFlightPairId !== null && this.started) {
      try {
        this.hub.client().closePairing(inFlightPairId)
      } catch {
        // Best-effort cleanup during shutdown.
      }
    }
    await this.files.close()
  }
}
