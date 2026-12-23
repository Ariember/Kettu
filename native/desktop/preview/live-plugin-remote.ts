// Internal AgentHost <-> RemoteHub / HostingService bridge for Tier 2 plugin remote primitives.
// Handles `host:plugin-state`, `host:plugin-tunnels-close`, `host:plugin-remote-call`, and
// inbound `remote.message` delivery (`deliverPluginRemoteMessage`) over existing RemoteHub
// outbound connections and optional attached HostingService DataLaneRouters.
// Never auto-starts RemoteHub, enforces strict per-plugin permission/namespace isolation,
// redacts errors, settles every callId exact-once, and tears down all tunnels/transfers on close().

import os from 'node:os'
import path from 'node:path'
import type { HostToMain } from '@shared/host-control'
import { writeLog } from '@shared/log/process-log'
import { createRedactor } from '@shared/log/redact'
import { REMOTE_DESKTOP_PLUGIN_ID } from '@shared/native-plugins'
import type { Platform } from '@shared/platform'
import {
  PLUGIN_REMOTE_INBOX_MAX_BYTES,
  type PluginRemoteAnswer,
  type PluginRemoteCall,
} from '@shared/plugin-remote'
import {
  parsePluginSyncBackendId,
  PLUGIN_SYNC_LIMITS,
  type PluginSyncBackendInfo,
} from '@shared/plugin-sync'
import { isPortError, PortRequestError, type PortErrorCode } from '@shared/port-rpc'
import { isValidPluginId, type LaneTarget } from '@shared/remote/data-lane'
import { INBOX_SEND_TIMEOUT_MS, type InboxRecentItem } from '@shared/remote/inbox'
import type { MuxStream } from '@shared/remote/stream-mux'
import type { ActiveUserForwardTunnel } from '@shared/remote/user-forwards'
import {
  DEFAULT_INBOX_DIR_NAME,
  DEFAULT_REMOTE_INBOX_SETTINGS,
  type RemoteInboxSettings,
  type SettingsFile,
} from '@shared/settings'
import type { AgentHost } from '../../../src/agent-host/host'
import type { LogFn } from '../../../src/agent-host/storage'
import { DataLaneRouter, type OpenDataStreamOptions } from '../../../src/remote-host/data-lane'
import {
  PluginRemoteBridge,
  type PluginRemoteKnownHostRecord,
  type PluginRemoteOwnHostIdentity,
} from '../../../src/remote-host/plugin-remote'
import {
  attachPluginStreamBus,
  type PairedHostRecord,
  type PluginStreamBus,
} from '../../../src/remote-host/plugin-stream-bus'
import type { RemoteHub } from './live-remote-hub'
import { PreviewError } from './protocol'

export type PluginRemoteHost = Pick<AgentHost, 'pluginRemoteResult' | 'deliverPluginRemoteMessage'>

export interface PluginStateSnapshot {
  syncBackends: PluginSyncBackendInfo[]
  permissions: Record<string, string[]>
  titles: Record<string, string>
}

export interface PluginRemoteInboxSnapshot {
  resolvedDir: string
  config: RemoteInboxSettings
  recent: InboxRecentItem[]
}

export interface PluginRemoteHostingContext {
  /** Active local hosting server X25519 identity for cryptographic `senderHostProof`. */
  ownHostIdentity?: () => PluginRemoteOwnHostIdentity | null
  /** Live inbox configuration & recent transfers from `HostingData` / `HostInboxService`. */
  inboxSnapshot?: () => PluginRemoteInboxSnapshot | null
  /** Verifies that an inbound device is still paired and active on the hosting server. */
  isDeviceActive?: (deviceId: string) => boolean
}

export interface LivePluginRemoteOptions {
  /** Local settings reader used for fallback `inbox.status` when hosting is off. */
  settings?: { snapshot(): SettingsFile; locale?(): string }
  /** Optional initial local plugin state before the first `host:plugin-state` push. */
  initialState?: Partial<PluginStateSnapshot>
  /** Optional default hosting server identity provider when not supplied via `attach()`. */
  ownHostIdentity?: () => PluginRemoteOwnHostIdentity | null
  /** Optional default inbox snapshot provider when not supplied via `attach()`. */
  inboxSnapshot?: () => PluginRemoteInboxSnapshot | null
  /** Optional predicate rejecting Kettu-reserved local loopback ports for `forward.open`. */
  isBlockedLocalPort?: (port: number) => boolean
  /** Notified whenever `host:plugin-state` changes `syncBackends`, `permissions`, or `titles`. */
  onStateChanged?: (state: PluginStateSnapshot) => void
  /** Notified whenever active plugin port-forward tunnels change. */
  onForwardsChanged?: (tunnels: ActiveUserForwardTunnel[]) => void
  /** Timeout for ordinary plugin remote calls (defaults to 30 s). */
  callTimeoutMs?: number
  /** Timeout for `inbox.send` transfers (defaults to 120 s). */
  inboxSendTimeoutMs?: number
  /** Wait timeout after half-close on `stream.send` (defaults to 10 s). */
  streamSendCloseWaitMs?: number
  /** Maximum concurrent in-flight `host:plugin-remote-call` requests (defaults to 64). */
  maxInFlightCalls?: number
  /** Optional override for opening outbound data streams (for isolated tests). */
  openDataStream?: (
    hostId: string,
    target: LaneTarget,
    meta?: Record<string, unknown>,
    options?: OpenDataStreamOptions,
  ) => Promise<MuxStream>
  /** Optional override for paired host list lookup (for isolated tests). */
  listKnownHosts?: () => readonly PluginRemoteKnownHostRecord[]
  /** Optional override for local outbound device ID lookup (for isolated tests). */
  getOwnDeviceId?: () => string | null
  /** Optional override for host transport route lookup (for isolated tests). */
  viaOfHost?: (hostId: string) => 'direct' | 'relay'
}

const LOG_SOURCE = 'plugin-remote'
const DEFAULT_CALL_TIMEOUT_MS = 30_000
const DEFAULT_MAX_IN_FLIGHT_CALLS = 64
const MAX_HOST_ID_CHARS = 128
const MAX_TUNNEL_ID_CHARS = 128
const MAX_CHANNEL_CHARS = 128
const MAX_FILENAME_CHARS = 255
const MAX_ERROR_MESSAGE_CHARS = 256
const MAX_BASE64_CHARS = Math.ceil(PLUGIN_REMOTE_INBOX_MAX_BYTES / 3) * 4

const UNBOUND_ANSWER: PluginRemoteAnswer = {
  ok: false,
  code: 'unavailable',
  message: 'Plugin remote bridge is not available.',
}

const CLOSED_ANSWER: PluginRemoteAnswer = {
  ok: false,
  code: 'unavailable',
  message: 'Plugin remote bridge is closed.',
}

const PORT_ERROR_CODES: ReadonlySet<PortErrorCode> = new Set<PortErrorCode>([
  'invalid_params',
  'unknown_method',
  'unsupported',
  'not_found',
  'busy',
  'restricted',
  'forbidden',
  'terminal_not_allowed',
  'agent_unavailable',
  'auth_required',
  'agent_error',
  'git_error',
  'conflict',
  'host_restarted',
  'window_revoked',
  'unavailable',
  'host_offline',
  'timeout',
  'internal',
])

const redact = createRedactor()

// Never forward raw plugin-remote or stream-bus messages (which may contain host IDs or paths).
const safeLog: LogFn = (level) => {
  if (level === 'warn') writeLog('warn', LOG_SOURCE, 'plugin_remote_warning')
  else if (level === 'error') writeLog('error', LOG_SOURCE, 'plugin_remote_error')
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code <= 0x1f || code === 0x7f) return true
  }
  return false
}

function isSafeString(value: unknown, maxChars: number): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= maxChars &&
    !hasControlChar(value)
  )
}

function sanitizeMessage(message: string, fallback: string): string {
  const cleaned = redact(message).trim().slice(0, MAX_ERROR_MESSAGE_CHARS)
  return cleaned.length > 0 ? cleaned : fallback
}

function sanitizeAnswer(answer: PluginRemoteAnswer): PluginRemoteAnswer {
  if (answer.ok) return answer
  const code = isSafeString(answer.code, 64) ? answer.code : 'failed'
  return {
    ok: false,
    code,
    message: sanitizeMessage(answer.message, 'Plugin remote request failed.'),
  }
}

function mapOpenDataStreamError(error: unknown): PortRequestError {
  if (error instanceof PortRequestError) {
    return new PortRequestError({
      code: error.code,
      message: sanitizeMessage(error.message, 'Remote host stream failed.'),
      ...(error.data !== undefined ? { data: error.data } : {}),
    })
  }
  if (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    isPortError(error) &&
    PORT_ERROR_CODES.has(error.code)
  ) {
    return new PortRequestError({
      code: error.code,
      message: sanitizeMessage(error.message, 'Remote host stream failed.'),
    })
  }
  const code =
    error instanceof PreviewError
      ? error.code
      : error instanceof Error &&
          error.name === 'PreviewError' &&
          'code' in error &&
          typeof (error as { code: unknown }).code === 'string'
        ? (error as { code: string }).code
        : null
  switch (code) {
    case 'session_closed':
      return new PortRequestError({
        code: 'host_offline',
        message: 'Remote host connection closed.',
      })
    case 'agent_unavailable':
    case 'session_not_started':
      return new PortRequestError({ code: 'host_offline', message: 'Remote host is offline.' })
    case 'invalid_request':
      return new PortRequestError({ code: 'invalid_params', message: 'Invalid host identifier.' })
    case 'operation_restricted':
      return new PortRequestError({
        code: 'unsupported',
        message: 'Remote data lane is unavailable.',
      })
    default:
      return new PortRequestError({ code: 'unavailable', message: 'Remote host stream failed.' })
  }
}

function isValidPort(value: unknown): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value >= 1 && value <= 65535
}

function isValidPluginRemoteCall(raw: unknown): raw is PluginRemoteCall {
  if (!isRecord(raw) || typeof raw.kind !== 'string') return false
  switch (raw.kind) {
    case 'hosts.list':
    case 'forward.list':
    case 'inbox.status':
      return true
    case 'forward.listPorts':
      return isSafeString(raw.hostId, MAX_HOST_ID_CHARS)
    case 'forward.open':
      return (
        isSafeString(raw.hostId, MAX_HOST_ID_CHARS) &&
        isValidPort(raw.remotePort) &&
        (raw.localPort === undefined || raw.localPort === 0 || isValidPort(raw.localPort))
      )
    case 'forward.close':
      return isSafeString(raw.tunnelId, MAX_TUNNEL_ID_CHARS)
    case 'inbox.send':
      return (
        isSafeString(raw.hostId, MAX_HOST_ID_CHARS) &&
        isSafeString(raw.fileName, MAX_FILENAME_CHARS) &&
        typeof raw.dataBase64 === 'string' &&
        raw.dataBase64.length > 0 &&
        raw.dataBase64.length <= MAX_BASE64_CHARS &&
        !('filePath' in raw && raw.filePath !== undefined)
      )
    case 'stream.send':
      return (
        isSafeString(raw.hostId, MAX_HOST_ID_CHARS) &&
        isSafeString(raw.channel, MAX_CHANNEL_CHARS) &&
        'payload' in raw
      )
    default:
      return false
  }
}

function sanitizeSyncBackends(raw: unknown): PluginSyncBackendInfo[] {
  if (!Array.isArray(raw)) return []
  const cleaned: PluginSyncBackendInfo[] = []
  for (const item of raw) {
    if (!isRecord(item)) continue
    if (
      typeof item.id !== 'string' ||
      typeof item.pluginId !== 'string' ||
      typeof item.name !== 'string'
    ) {
      continue
    }
    const parsed = parsePluginSyncBackendId(item.id)
    if (!parsed || parsed.pluginId !== item.pluginId) continue
    const backendId =
      typeof item.backendId === 'string' && item.backendId === parsed.backendId
        ? item.backendId
        : parsed.backendId
    const name = item.name.trim().slice(0, PLUGIN_SYNC_LIMITS.title)
    if (!name) continue
    const description =
      typeof item.description === 'string' && item.description.trim().length > 0
        ? item.description.trim().slice(0, PLUGIN_SYNC_LIMITS.description)
        : undefined
    cleaned.push({
      id: item.id,
      pluginId: item.pluginId,
      backendId,
      name,
      ...(description !== undefined ? { description } : {}),
    })
  }
  return cleaned
}

function sanitizePermissions(raw: unknown): Record<string, string[]> {
  const out: Record<string, string[]> = {}
  if (!isRecord(raw)) return out
  for (const [pluginId, perms] of Object.entries(raw)) {
    if (!isValidPluginId(pluginId) || !Array.isArray(perms)) continue
    const cleanPerms: string[] = []
    for (const perm of perms) {
      if (isSafeString(perm, 64)) cleanPerms.push(perm)
    }
    out[pluginId] = cleanPerms
  }
  return out
}

function sanitizeTitles(raw: unknown): Record<string, string> {
  const out: Record<string, string> = {}
  if (!isRecord(raw)) return out
  for (const [pluginId, title] of Object.entries(raw)) {
    if (!isValidPluginId(pluginId) || typeof title !== 'string') continue
    const trimmed = title.trim().slice(0, 200)
    if (trimmed.length > 0) out[pluginId] = trimmed
  }
  return out
}

function normalizePlatform(value: string): Platform {
  if (value === 'darwin' || value === 'win32' || value === 'linux') return value
  const lower = value.trim().toLowerCase()
  if (lower.startsWith('mac') || lower.startsWith('darwin')) return 'darwin'
  if (lower.startsWith('win')) return 'win32'
  return 'linux'
}

function toPairedHostRecord(host: PluginRemoteKnownHostRecord): PairedHostRecord {
  return {
    id: host.id,
    name: host.name,
    ...(host.displayName !== undefined ? { displayName: host.displayName } : {}),
    platform: normalizePlatform(host.platform),
    ...(host.removed !== undefined ? { removed: host.removed } : {}),
    ...(host.connection !== undefined ? { connection: host.connection } : {}),
  }
}

function defaultInboxDir(): string {
  return path.join(os.homedir(), 'Downloads', DEFAULT_INBOX_DIR_NAME)
}

function cloneState(state: PluginStateSnapshot): PluginStateSnapshot {
  return {
    syncBackends: state.syncBackends.map((item) => ({ ...item })),
    permissions: Object.fromEntries(
      Object.entries(state.permissions).map(([id, perms]) => [id, [...perms]]),
    ),
    titles: { ...state.titles },
  }
}

/**
 * Standalone / unbound fallback: explicitly refuses `host:plugin-remote-call` and absorbs
 * `host:plugin-state` / `host:plugin-tunnels-close` so no host callId ever hangs.
 */
export function answerUnboundPluginRemoteCall(
  host: Partial<PluginRemoteHost>,
  message: HostToMain,
): boolean {
  switch (message.type) {
    case 'host:plugin-remote-call':
      if (!Number.isSafeInteger(message.callId)) return true
      try {
        host.pluginRemoteResult?.(message.callId, UNBOUND_ANSWER)
      } catch {
        // Ignore disconnected host errors.
      }
      return true
    case 'host:plugin-state':
    case 'host:plugin-tunnels-close':
      return true
    default:
      return false
  }
}

export class LivePluginRemote {
  readonly bridge: PluginRemoteBridge
  readonly streamBus: PluginStreamBus

  private readonly localRouter = new DataLaneRouter()
  private readonly pending = new Map<string, () => void>()
  private readonly inFlight = new Set<Promise<void>>()
  private readonly stateListeners = new Set<(state: PluginStateSnapshot) => void>()
  private readonly syncBackendListeners = new Set<(backends: PluginSyncBackendInfo[]) => void>()
  private readonly callTimeoutMs: number
  private readonly inboxSendTimeoutMs: number
  private readonly maxInFlightCalls: number

  private host: PluginRemoteHost | null = null
  private state: PluginStateSnapshot = { syncBackends: [], permissions: {}, titles: {} }
  private lastStateJson = JSON.stringify(this.state)
  private lastSyncBackendsJson = JSON.stringify(this.state.syncBackends)
  private attachedHosting: {
    token: number
    detachRouter: () => void
    context?: PluginRemoteHostingContext
  } | null = null
  private attachSeq = 0
  private closed = false
  private closePromise: Promise<void> | null = null
  private seq = 0

  constructor(
    private readonly hub: RemoteHub,
    private readonly options: LivePluginRemoteOptions = {},
  ) {
    this.callTimeoutMs = Math.max(1, options.callTimeoutMs ?? DEFAULT_CALL_TIMEOUT_MS)
    this.inboxSendTimeoutMs = Math.max(1, options.inboxSendTimeoutMs ?? INBOX_SEND_TIMEOUT_MS)
    this.maxInFlightCalls = Math.max(1, options.maxInFlightCalls ?? DEFAULT_MAX_IN_FLIGHT_CALLS)

    const openDataStream = async (
      hostId: string,
      target: LaneTarget,
      meta?: Record<string, unknown>,
      streamOptions?: OpenDataStreamOptions,
    ): Promise<MuxStream> => {
      if (this.closed) {
        throw new PortRequestError({
          code: 'unavailable',
          message: 'Plugin remote bridge is closed.',
        })
      }
      try {
        if (options.openDataStream) {
          return await options.openDataStream(hostId, target, meta, streamOptions)
        }
        return await this.hub.openDataStream(hostId, target, meta, streamOptions)
      } catch (error) {
        throw mapOpenDataStreamError(error)
      }
    }

    const listKnownHosts = (): readonly PluginRemoteKnownHostRecord[] => {
      if (this.closed) return []
      return options.listKnownHosts ? options.listKnownHosts() : this.hub.knownHosts()
    }

    const getOwnDeviceId = (): string | null => {
      if (this.closed) return null
      return options.getOwnDeviceId ? options.getOwnDeviceId() : this.hub.deviceId()
    }

    const viaOfHost = (hostId: string): 'direct' | 'relay' => {
      if (this.closed) return 'relay'
      return options.viaOfHost ? options.viaOfHost(hostId) : this.hub.viaOfHost(hostId)
    }

    this.bridge = new PluginRemoteBridge({
      openDataStream,
      getOwnHostIdentity: () =>
        this.closed
          ? null
          : (this.attachedHosting?.context?.ownHostIdentity?.() ??
            this.options.ownHostIdentity?.() ??
            null),
      getOwnDeviceId,
      listKnownHosts,
      getInboxSnapshot: () => this.resolveInboxSnapshot(),
      isBlockedLocalPort: options.isBlockedLocalPort,
      viaOfHost,
      onForwardsChanged: () => {
        if (this.closed) return
        try {
          this.options.onForwardsChanged?.(this.bridge.listActiveTunnels())
        } catch {
          // Isolate subscriber errors.
        }
      },
      onRemoteMessage: (message) => {
        if (this.closed || !this.host) return
        if (
          !isValidPluginId(message.pluginId) ||
          !isSafeString(message.fromHostId, MAX_HOST_ID_CHARS) ||
          !isSafeString(message.channel, MAX_CHANNEL_CHARS)
        ) {
          return
        }
        try {
          this.host.deliverPluginRemoteMessage(
            message.pluginId,
            message.fromHostId,
            message.channel,
            message.payload,
          )
        } catch {
          // Ignore disconnected host errors.
        }
      },
      inboxSendTimeoutMs: this.inboxSendTimeoutMs,
      ...(options.streamSendCloseWaitMs !== undefined
        ? { streamSendCloseWaitMs: options.streamSendCloseWaitMs }
        : {}),
      log: safeLog,
    })

    this.streamBus = attachPluginStreamBus(this.localRouter, {
      openDataStream,
      permissions: this.bridge.permissions,
      listPairedHosts: () =>
        listKnownHosts()
          .filter(
            (host) =>
              host.removed !== true &&
              !(host.connection?.state === 'stopped' && host.connection.reason === 'other_account'),
          )
          .map(toPairedHostRecord),
      log: safeLog,
    })
    this.bridge.attachBus(this.streamBus)
    if (options.initialState) {
      this.applyPluginState(options.initialState)
    }
  }

  /** Binds the local AgentHost for inbound `remote.message` delivery. */
  bind(host: PluginRemoteHost): void {
    if (this.closed) return
    this.host = host
  }

  /**
   * Attaches inbound Tier 2 plugin message routing to an active `RemoteServer['dataLaneRouter']`
   * (such as `HostingService`). Never interferes with `LiveNative`'s `REMOTE_DESKTOP_PLUGIN_ID`
   * lane. Returns a synchronous, idempotent detach callback.
   */
  attach(router: DataLaneRouter, context?: PluginRemoteHostingContext): () => void {
    if (this.closed) return () => {}
    if (this.attachedHosting) {
      this.detachHostingSync()
    }
    const token = ++this.attachSeq
    const detachRouter = router.registerPluginWildcard(async (request) => {
      if (this.closed || this.attachedHosting?.token !== token) {
        request.reject({ code: 'unavailable', message: 'Plugin remote bridge is detached.' })
        return
      }
      if (
        request.target.kind === 'plugin' &&
        request.target.pluginId === REMOTE_DESKTOP_PLUGIN_ID
      ) {
        request.reject({ code: 'unavailable', message: 'Remote desktop sharing is unavailable.' })
        return
      }
      if (context?.isDeviceActive && !context.isDeviceActive(request.device.id)) {
        request.reject({ code: 'forbidden', message: 'Device is not active.' })
        return
      }
      await this.localRouter.dispatch(request)
    })
    this.attachedHosting = { token, detachRouter, context }

    let detached = false
    return () => {
      if (detached) return
      detached = true
      if (this.attachedHosting?.token !== token) return
      this.detachHostingSync()
    }
  }

  /** Handles `host:plugin-state`, `host:plugin-tunnels-close`, and `host:plugin-remote-call`. */
  handle(host: Partial<PluginRemoteHost>, message: HostToMain): boolean {
    if (
      !this.closed &&
      !this.host &&
      typeof host.pluginRemoteResult === 'function' &&
      typeof host.deliverPluginRemoteMessage === 'function'
    ) {
      this.host = host as PluginRemoteHost
    }
    switch (message.type) {
      case 'host:plugin-state':
        if (!this.closed) {
          this.applyPluginState(message)
        }
        return true
      case 'host:plugin-tunnels-close':
        if (
          !this.closed &&
          typeof message.pluginId === 'string' &&
          isValidPluginId(message.pluginId)
        ) {
          this.bridge.closePluginTunnels(message.pluginId, 'Plugin disabled or uninstalled')
          this.bridge.abortPluginInboxTransfers(message.pluginId, 'Plugin disabled or uninstalled')
        }
        return true
      case 'host:plugin-remote-call':
        if (!Number.isSafeInteger(message.callId)) return true
        this.dispatchRemoteCall(host, message.callId, message.pluginId, message.call)
        return true
      default:
        return false
    }
  }

  /** Returns a defensive snapshot of the latest local plugin state pushed by AgentHost. */
  pluginState(): PluginStateSnapshot {
    return cloneState(this.state)
  }

  /** Returns the latest enabled plugin sync backends pushed via `host:plugin-state`. */
  pluginSyncBackends(): PluginSyncBackendInfo[] {
    return this.state.syncBackends.map((item) => ({ ...item }))
  }

  /** Subscribes to local `host:plugin-state` changes; returns an unsubscribe callback. */
  subscribeState(listener: (state: PluginStateSnapshot) => void): () => void {
    if (this.closed) return () => {}
    this.stateListeners.add(listener)
    return () => {
      this.stateListeners.delete(listener)
    }
  }

  /** Subscribes specifically to `syncBackends` list changes pushed via `host:plugin-state`. */
  subscribeSyncBackends(listener: (backends: PluginSyncBackendInfo[]) => void): () => void {
    if (this.closed) return () => {}
    this.syncBackendListeners.add(listener)
    return () => {
      this.syncBackendListeners.delete(listener)
    }
  }

  /** Returns active plugin port-forward tunnels for inspection or UI projection. */
  listActiveTunnels(): ActiveUserForwardTunnel[] {
    return this.closed ? [] : this.bridge.listActiveTunnels()
  }

  /** Closes all active plugin port-forward tunnels (e.g. when user disconnects all forwards). */
  closeAllTunnels(reason = 'Disconnected all forwards'): number {
    return this.bridge.closeAllTunnels(reason)
  }

  /** Idempotently settles in-flight calls, clears state, detaches hosting, and closes all tunnels. */
  close(): Promise<void> {
    if (this.closePromise) return this.closePromise
    this.closed = true
    this.host = null
    this.detachHostingSync()

    for (const settle of [...this.pending.values()]) settle()
    this.pending.clear()

    const hadSyncBackends = this.state.syncBackends.length > 0
    const hadState =
      hadSyncBackends ||
      Object.keys(this.state.permissions).length > 0 ||
      Object.keys(this.state.titles).length > 0
    this.state = { syncBackends: [], permissions: {}, titles: {} }
    this.lastStateJson = JSON.stringify(this.state)
    this.lastSyncBackendsJson = JSON.stringify(this.state.syncBackends)
    if (hadState) {
      this.emitStateChanged()
    }
    if (hadSyncBackends) {
      this.emitSyncBackendsChanged()
    }
    this.stateListeners.clear()
    this.syncBackendListeners.clear()

    try {
      this.bridge.dispose()
    } catch {
      // Ignore bridge teardown errors.
    }
    try {
      this.streamBus.dispose()
    } catch {
      // Ignore bus teardown errors.
    }

    this.closePromise = Promise.allSettled([...this.inFlight]).then(() => undefined)
    return this.closePromise
  }

  private detachHostingSync(): void {
    const current = this.attachedHosting
    this.attachedHosting = null
    if (!current) return
    try {
      current.detachRouter()
    } catch {
      // Ignore detach errors during hosting teardown.
    }
  }

  private applyPluginState(raw: {
    syncBackends?: unknown
    permissions?: unknown
    titles?: unknown
  }): void {
    const next: PluginStateSnapshot = {
      syncBackends: sanitizeSyncBackends(raw.syncBackends),
      permissions: sanitizePermissions(raw.permissions),
      titles: sanitizeTitles(raw.titles),
    }
    this.bridge.updatePermissions(next.permissions, next.titles)
    const serialized = JSON.stringify(next)
    if (serialized === this.lastStateJson) return
    const nextBackendsJson = JSON.stringify(next.syncBackends)
    const backendsChanged = nextBackendsJson !== this.lastSyncBackendsJson
    this.state = next
    this.lastStateJson = serialized
    this.lastSyncBackendsJson = nextBackendsJson
    this.emitStateChanged()
    if (backendsChanged) {
      this.emitSyncBackendsChanged()
    }
  }

  private emitSyncBackendsChanged(): void {
    const backends = this.pluginSyncBackends()
    for (const listener of [...this.syncBackendListeners]) {
      try {
        listener(backends.map((item) => ({ ...item })))
      } catch {
        // Isolate subscriber errors.
      }
    }
  }

  private emitStateChanged(): void {
    const snapshot = cloneState(this.state)
    try {
      this.options.onStateChanged?.(snapshot)
    } catch {
      // Isolate observer errors.
    }
    for (const listener of [...this.stateListeners]) {
      try {
        listener(cloneState(snapshot))
      } catch {
        // Isolate subscriber errors.
      }
    }
  }

  private resolveInboxSnapshot(): PluginRemoteInboxSnapshot {
    const live = this.attachedHosting?.context?.inboxSnapshot?.() ?? this.options.inboxSnapshot?.()
    if (live) return live
    const config = this.options.settings?.snapshot().remote.inbox ?? DEFAULT_REMOTE_INBOX_SETTINGS
    return {
      resolvedDir: config.dir ?? defaultInboxDir(),
      config,
      recent: [],
    }
  }

  private createSettler(
    host: Partial<PluginRemoteHost>,
    callId: number,
  ): (answer: PluginRemoteAnswer) => void {
    const key = `plugin-remote:${callId}:${++this.seq}`
    let settled = false
    const settle = (answer: PluginRemoteAnswer): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      try {
        host.pluginRemoteResult?.(callId, sanitizeAnswer(answer))
      } catch {
        // Ignore disconnected host errors.
      }
    }
    this.pending.set(key, () => settle(CLOSED_ANSWER))
    return settle
  }

  private dispatchRemoteCall(
    host: Partial<PluginRemoteHost>,
    callId: number,
    rawPluginId: unknown,
    rawCall: unknown,
  ): void {
    const settle = this.createSettler(host, callId)
    if (this.closed) {
      settle(CLOSED_ANSWER)
      return
    }
    if (this.pending.size > this.maxInFlightCalls) {
      settle({
        ok: false,
        code: 'busy',
        message: 'Too many plugin remote requests in progress.',
      })
      return
    }
    if (typeof rawPluginId !== 'string' || !isValidPluginId(rawPluginId)) {
      settle({ ok: false, code: 'invalid_params', message: 'Invalid plugin identifier.' })
      return
    }
    if (!isValidPluginRemoteCall(rawCall)) {
      settle({ ok: false, code: 'invalid_params', message: 'Invalid plugin remote call.' })
      return
    }

    const timeoutMs = rawCall.kind === 'inbox.send' ? this.inboxSendTimeoutMs : this.callTimeoutMs
    const timer = setTimeout(() => {
      settle({
        ok: false,
        code: 'timeout',
        message: `Plugin remote call timed out after ${timeoutMs} ms.`,
      })
    }, timeoutMs)
    timer.unref?.()

    const task = this.bridge
      .handleCall(rawPluginId, rawCall)
      .then(
        (answer) => {
          settle(this.closed ? CLOSED_ANSWER : answer)
        },
        () => {
          settle(
            this.closed
              ? CLOSED_ANSWER
              : { ok: false, code: 'failed', message: 'Plugin remote request failed.' },
          )
        },
      )
      .finally(() => {
        clearTimeout(timer)
        this.inFlight.delete(task)
      })
    this.inFlight.add(task)
  }
}
