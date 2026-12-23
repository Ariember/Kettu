// Internal AgentHost <-> RemoteHub bridge call boundary for GPUI.
// Reuses handleHostBridgeCall and handleBotRemoteCall over user-started
// RemoteHub ports only: never auto-starts RemoteHub, never falls back to local
// host state, fences each call to a single host port generation, enforces RPC
// allowlists, redacts errors, and settles every callId exactly once on close.
import { hostname } from 'node:os'
import type { HostEvent, HostMethod } from '@shared/agent-host'
import type {
  BotAccountContextData,
  BotRemoteAnswer,
  BotRemoteCall,
  BotRemoteEvent,
} from '@shared/bots'
import type { HostToMain } from '@shared/host-control'
import type { HostBridgeAnswer, HostBridgeCall, HostBridgeEvent } from '@shared/host-dispatch'
import { createRedactor } from '@shared/log/redact'
import { isPortError, PortRequestError, type PortErrorCode } from '@shared/port-rpc'
import { normalizeDeviceName } from '@shared/remote/device'
import { diffHostDisplayNames, hostDisplayName, type HostStatus } from '@shared/remote/hosts'
import type { SettingsFile } from '@shared/settings'
import type { AgentHost } from '../../../src/agent-host/host'
import {
  botRemoteSessionUpdateEvent,
  handleBotRemoteCall,
} from '../../../src/host-services/bot-remote-dispatch'
import { handleHostBridgeCall } from '../../../src/host-services/host-bridge'
import { OwnRelayCapabilities } from '../../../src/host-services/webhook-route'
import type { HostClient } from '../../../src/remote-host/client'
import {
  resolveLiveBotAccountContext,
  type BotAccountContextBindings,
  type BotAccountTokenSource,
  type BotOwnRelaySecretsReader,
  type OwnRelayCapabilitiesLike,
} from './live-bot-account-context'
import type { RemoteEvent, RemoteHub } from './live-remote-hub'
import {
  answerUnboundPluginRemoteCall,
  type LivePluginRemote,
  type PluginRemoteHost,
} from './live-plugin-remote'
import { PreviewError } from './protocol'
import type { HostRequester } from './replica'

export type { BotAccountContextBindings, BotAccountTokenSource, BotOwnRelaySecretsReader }

export type RemoteCallHost = Pick<
  AgentHost,
  'hostBridgeResult' | 'hostBridgeEvent' | 'botRemoteResult' | 'botRemoteEvent'
> &
  Partial<PluginRemoteHost>

export interface LiveRemoteCallsOptions {
  perHostTimeoutMs?: number
  hostName?: () => string
  pluginRemote?: LivePluginRemote
  settings?: { snapshot(): SettingsFile }
  ownRelayCapabilities?: OwnRelayCapabilitiesLike
  ownRelayProbeWaitMs?: number
  officialConnectorsUrl?: () => string
  accountContext?: BotAccountContextBindings
}

const MAX_HOST_ID_CHARS = 128
const MAX_ERROR_MESSAGE_CHARS = 256
const MAX_IN_FLIGHT_CALLS = 128

const UNBOUND_BRIDGE_ANSWER: HostBridgeAnswer = {
  ok: false,
  code: 'offline',
  message: 'Remote host bridge is not available.',
}

const UNBOUND_BOT_ANSWER: BotRemoteAnswer = {
  ok: false,
  code: 'offline',
  message: 'Remote host bridge is not available.',
}

const CLOSED_BRIDGE_ANSWER: HostBridgeAnswer = {
  ok: false,
  code: 'offline',
  message: 'Remote host bridge is closed.',
}

const CLOSED_BOT_ANSWER: BotRemoteAnswer = {
  ok: false,
  code: 'offline',
  message: 'Remote host bridge is closed.',
}

const BRIDGE_CALL_KINDS: ReadonlySet<string> = new Set<HostBridgeCall['kind']>([
  'list_targets',
  'list_agents',
  'list_sessions',
  'inspect_session',
  'read_history',
  'create_session',
  'send_session',
  'stop_session',
  'archive_session',
  'unarchive_session',
  'rename_session',
  'set_session_visibility',
  'mark_session_read',
  'computer_call',
  'computer_control',
  'remote_desktop_agent_call',
  'remote_desktop_agent_control',
])

const BOT_CALL_KINDS: ReadonlySet<string> = new Set<BotRemoteCall['kind']>([
  'list_targets',
  'account_context',
  'dispatch_session',
  'check_folder',
  'send_session',
  'archive_session',
  'delete_session',
  'detach_session',
  'stop_session',
  'read_session_reply',
  'read_work_requests',
  'respond_permission',
  'copy_work_session',
  'session_state',
  'move_bot',
  'work_delivery',
])

const ALLOWED_BRIDGE_RPC_METHODS: ReadonlySet<HostMethod> = new Set<HostMethod>([
  'projects.list',
  'agents.list',
  'sessions.list',
  'sessions.toolCatalog',
  'sessions.toolInspect',
  'sessions.snapshot',
  'sessions.toolHistory',
  'sessions.create',
  'sessions.botSend',
  'sessions.toolSend',
  'sessions.queue',
  'sessions.toolStop',
  'sessions.cancel',
  'sessions.toolArchive',
  'sessions.archive',
  'sessions.unarchive',
  'sessions.toolRename',
  'sessions.rename',
  'sessions.setBotWorkVisibility',
  'sessions.toolMarkRead',
  'sessions.markUnread',
  'computer.remoteCall',
  'computer.remoteControl',
])

const ALLOWED_BOT_RPC_METHODS: ReadonlySet<HostMethod> = new Set<HostMethod>([
  'projects.list',
  'agents.list',
  'sessions.list',
  'sessions.create',
  'bots.checkFolder',
  'paths.complete',
  'sessions.botWorkDelivery',
  'sessions.toolSend',
  'sessions.queue',
  'sessions.toolArchive',
  'sessions.archive',
  'sessions.deleteBotWork',
  'bots.detachSession',
  'sessions.requests',
  'sessions.toolRespondPermission',
  'permissions.respond',
  'sessions.copyBotWork',
  'sessions.toolStop',
  'sessions.cancel',
  'bots.moveIn',
  'sessions.snapshot',
])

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

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isValidHostId(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= MAX_HOST_ID_CHARS
}

function sanitizeMessage(message: string, fallback: string): string {
  const cleaned = redact(message).trim().slice(0, MAX_ERROR_MESSAGE_CHARS)
  return cleaned.length > 0 ? cleaned : fallback
}

function readPreviewErrorCode(error: unknown): string | null {
  if (error instanceof PreviewError) return error.code
  if (
    error instanceof Error &&
    error.name === 'PreviewError' &&
    'code' in error &&
    typeof (error as { code: unknown }).code === 'string'
  ) {
    return (error as { code: string }).code
  }
  return null
}

function readPortRequestError(
  error: unknown,
): { code: PortErrorCode; message: string; data?: unknown } | null {
  if (error instanceof PortRequestError) {
    return {
      code: error.code,
      message: error.message,
      ...(error.data !== undefined ? { data: error.data } : {}),
    }
  }
  if (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    isPortError(error) &&
    PORT_ERROR_CODES.has(error.code)
  ) {
    return {
      code: error.code,
      message: error.message,
      ...(error.data !== undefined ? { data: error.data } : {}),
    }
  }
  return null
}

function sanitizeRemoteRpcError(error: unknown): PortRequestError {
  const portError = readPortRequestError(error)
  if (portError) {
    const message = sanitizeMessage(portError.message, 'Remote host request failed.')
    return new PortRequestError(
      portError.data !== undefined
        ? { code: portError.code, message, data: portError.data }
        : { code: portError.code, message },
    )
  }
  const previewCode = readPreviewErrorCode(error)
  if (previewCode !== null) {
    switch (previewCode) {
      case 'session_closed':
        return new PortRequestError({
          code: 'host_offline',
          message: 'Remote host connection closed.',
        })
      case 'agent_unavailable':
      case 'session_not_started':
        return new PortRequestError({
          code: 'host_offline',
          message: 'Remote host is offline.',
        })
      case 'session_busy':
        return new PortRequestError({
          code: 'busy',
          message: 'Remote host is busy.',
        })
      case 'invalid_request':
        return new PortRequestError({
          code: 'invalid_params',
          message: 'Invalid remote host request.',
        })
      case 'operation_restricted':
        return new PortRequestError({
          code: 'restricted',
          message: 'Remote host operation is restricted.',
        })
      default:
        return new PortRequestError({
          code: 'internal',
          message: 'Remote host request failed.',
        })
    }
  }
  return new PortRequestError({
    code: 'internal',
    message: 'Remote host request failed.',
  })
}

function sanitizeBridgeAnswer(answer: HostBridgeAnswer): HostBridgeAnswer {
  if (answer.ok) return answer
  return {
    ...answer,
    message: sanitizeMessage(answer.message, 'Remote host request failed.'),
  }
}

function sanitizeBotAnswer(answer: BotRemoteAnswer): BotRemoteAnswer {
  if (answer.ok) return answer
  return {
    ...answer,
    message: sanitizeMessage(answer.message, 'Remote host request failed.'),
  }
}

function hasEventReceivers(
  host: Partial<RemoteCallHost> | null | undefined,
): host is RemoteCallHost {
  return typeof host?.hostBridgeEvent === 'function' && typeof host?.botRemoteEvent === 'function'
}

interface RemoteSnapshot {
  hosts: readonly HostStatus[]
  openHostIds: ReadonlySet<string>
  ports: ReadonlyMap<string, HostRequester>
}

// Standalone / unbound fallback: always explicitly refuse every remote bridge
// callId so no host call hangs without a live RemoteHub binding.
export function answerUnboundRemoteCall(
  host: Partial<RemoteCallHost>,
  message: HostToMain,
): boolean {
  if (answerUnboundPluginRemoteCall(host, message)) return true
  switch (message.type) {
    case 'host:bridge-call':
      if (!Number.isSafeInteger(message.callId)) return true
      try {
        host.hostBridgeResult?.(message.callId, UNBOUND_BRIDGE_ANSWER)
      } catch {
        // Ignore disconnected host errors.
      }
      return true
    case 'host:bridge-events':
      return true
    case 'host:bot-remote-call':
      if (!Number.isSafeInteger(message.callId)) return true
      try {
        host.botRemoteResult?.(message.callId, UNBOUND_BOT_ANSWER)
      } catch {
        // Ignore disconnected host errors.
      }
      return true
    case 'host:bot-remote-events':
      return true
    default:
      return false
  }
}

// Live-only internal bridge between local AgentHost and the shared RemoteHub.
// Uses only hosts and ports already opened after explicit user RemoteHub.start().
export class LiveRemoteCalls {
  private closed = false
  private host: RemoteCallHost | null = null
  private wantsHostBridgeEvents = false
  private wantsBotRemoteEvents = false
  private hasHostSnapshot = false
  private readonly openHosts = new Set<string>()
  private readonly knownHostNames = new Map<string, string>()
  private readonly pending = new Map<string, () => void>()
  private readonly inFlight = new Set<Promise<void>>()
  private seq = 0
  private unsubscribe: (() => void) | null
  private resolveClose!: () => void
  private readonly closeSignal: Promise<void>
  private readonly hostName: () => string
  private readonly perHostTimeoutMs: number | undefined
  private readonly pluginRemote: LivePluginRemote | undefined
  private readonly settings: { snapshot(): SettingsFile } | undefined
  private readonly ownRelayCapabilities: OwnRelayCapabilitiesLike
  private readonly ownRelayProbeWaitMs: number | undefined
  private readonly officialConnectorsUrl: (() => string) | undefined
  private accountContext: BotAccountContextBindings | null = null
  private accountContextEpoch = 0
  private routeEpoch = 0

  constructor(
    private readonly hub: RemoteHub,
    options: LiveRemoteCallsOptions = {},
  ) {
    this.hostName = options.hostName ?? hostname
    this.perHostTimeoutMs = options.perHostTimeoutMs
    this.pluginRemote = options.pluginRemote
    this.settings = options.settings
    this.ownRelayCapabilities = options.ownRelayCapabilities ?? new OwnRelayCapabilities()
    this.ownRelayProbeWaitMs = options.ownRelayProbeWaitMs
    this.officialConnectorsUrl = options.officialConnectorsUrl
    this.accountContext = options.accountContext ?? null
    this.closeSignal = new Promise<void>((resolve) => {
      this.resolveClose = resolve
    })
    // Subscribing registers an in-memory callback only; never triggers hub.start() or I/O.
    this.unsubscribe = this.hub.subscribe((event) => this.onRemoteEvent(event))
  }

  /**
   * Binds lazy local AccountService and HostingService own-relay key readers for Bot
   * `account_context` resolution. Performs zero I/O on bind; returns an idempotent unbind callback.
   */
  bindAccountContext(bindings: BotAccountContextBindings): () => void {
    if (this.closed) return () => {}
    const epoch = ++this.accountContextEpoch
    this.accountContext = bindings
    return () => {
      if (this.accountContextEpoch !== epoch) return
      this.accountContextEpoch += 1
      this.accountContext = null
    }
  }

  /** Clears cached self-hosted relay capability probes after own-relay configuration changes. */
  invalidateOwnRelayCapabilities(): void {
    if (this.closed) return
    this.ownRelayCapabilities.clear?.()
  }

  /** Seeds freshly probed self-hosted relay features so Bot webhook routing updates immediately. */
  seedOwnRelayCapabilities(url: string, pin: string | null, features: readonly string[]): void {
    if (this.closed) return
    const caps = this.ownRelayCapabilities as OwnRelayCapabilitiesLike & {
      seed?(url: string, pin: string | null, features: readonly string[]): void
    }
    if (typeof caps.seed === 'function') caps.seed(url, pin, features)
    else this.ownRelayCapabilities.clear?.()
  }

  bind(host: RemoteCallHost): void {
    if (this.closed) return
    this.attachHost(host)
    if (
      this.pluginRemote &&
      typeof host.pluginRemoteResult === 'function' &&
      typeof host.deliverPluginRemoteMessage === 'function'
    ) {
      this.pluginRemote.bind(host as PluginRemoteHost)
    }
  }

  handle(host: RemoteCallHost, message: HostToMain): boolean {
    if (!this.closed && !this.host && hasEventReceivers(host)) {
      this.attachHost(host)
    }
    if (this.pluginRemote?.handle(host, message)) {
      return true
    }
    switch (message.type) {
      case 'host:bridge-events':
        if (!this.closed && typeof message.needed === 'boolean') {
          this.wantsHostBridgeEvents = message.needed
        }
        return true
      case 'host:bot-remote-events':
        if (!this.closed && typeof message.needed === 'boolean') {
          this.wantsBotRemoteEvents = message.needed
        }
        return true
      case 'host:bridge-call':
        if (!Number.isSafeInteger(message.callId)) return true
        this.dispatchBridgeCall(host, message.callId, message.call)
        return true
      case 'host:bot-remote-call':
        if (!Number.isSafeInteger(message.callId)) return true
        this.dispatchBotRemoteCall(host, message.callId, message.call)
        return true
      default:
        return false
    }
  }

  async close(): Promise<void> {
    if (this.closed) {
      await Promise.allSettled([...this.inFlight])
      return
    }
    this.closed = true
    const unsubscribe = this.unsubscribe
    this.unsubscribe = null
    try {
      unsubscribe?.()
    } catch {
      // Ignore hub unsubscribe errors during shutdown.
    }
    this.host = null
    this.accountContextEpoch += 1
    this.accountContext = null
    this.ownRelayCapabilities.clear?.()
    this.wantsHostBridgeEvents = false
    this.wantsBotRemoteEvents = false
    this.hasHostSnapshot = false
    this.openHosts.clear()
    this.knownHostNames.clear()
    for (const abort of [...this.pending.values()]) abort()
    this.pending.clear()
    this.resolveClose()
    await Promise.allSettled([
      ...(this.pluginRemote ? [this.pluginRemote.close()] : []),
      ...this.inFlight,
    ])
  }

  private attachHost(host: RemoteCallHost): void {
    const changed = this.host !== host
    this.host = host
    if (changed) {
      this.syncHostStates()
    }
  }

  private activeClient(): HostClient | null {
    if (this.closed) return null
    try {
      return this.hub.client()
    } catch {
      return null
    }
  }

  private tryPort(hostId: string): HostRequester | null {
    if (this.closed || !isValidHostId(hostId)) return null
    try {
      return this.hub.port(hostId)
    } catch {
      return null
    }
  }

  private snapshotRemotePorts(targetHostId?: string): RemoteSnapshot {
    const client = this.activeClient()
    if (!client) {
      return { hosts: [], openHostIds: new Set(), ports: new Map() }
    }
    const rawHosts = client.list()
    const hosts = Array.isArray(rawHosts) ? rawHosts : []
    const openHostIds = new Set<string>()
    const ports = new Map<string, HostRequester>()
    if (targetHostId !== undefined) {
      const known = hosts.find((entry) => entry.id === targetHostId)
      if (known && !known.removed && known.connection.state === 'online') {
        const port = this.tryPort(targetHostId)
        if (port) {
          openHostIds.add(targetHostId)
          ports.set(targetHostId, port)
        }
      }
      return { hosts, openHostIds, ports }
    }
    for (const entry of hosts) {
      if (entry.removed || entry.connection.state !== 'online') continue
      const port = this.tryPort(entry.id)
      if (port) {
        openHostIds.add(entry.id)
        ports.set(entry.id, port)
      }
    }
    return { hosts, openHostIds, ports }
  }

  private makeCallHost(
    snapshot: RemoteSnapshot,
    allowedMethods: ReadonlySet<HostMethod>,
  ): (hostId: string, method: string, payload: unknown) => Promise<unknown> {
    return async (hostId, method, payload) => {
      if (this.closed) {
        throw new PortRequestError({
          code: 'host_offline',
          message: 'Remote host bridge is closed.',
        })
      }
      if (!allowedMethods.has(method as HostMethod)) {
        throw new PortRequestError({
          code: 'restricted',
          message: 'Remote host method is not allowed.',
        })
      }
      const requester = snapshot.ports.get(hostId)
      if (!requester) {
        throw new PortRequestError({
          code: 'host_offline',
          message: 'Remote host is offline.',
        })
      }
      try {
        return await requester.request(method as HostMethod, payload as never)
      } catch (error) {
        throw sanitizeRemoteRpcError(error)
      }
    }
  }

  async refreshWebhookRoute(
    signedIn: boolean,
    update: (info: import('@shared/settings').HostWebhookRouteInfo) => void,
  ): Promise<void> {
    const epoch = ++this.routeEpoch
    const bound = this.accountContextEpoch
    if (this.closed || !this.accountContext || !this.settings) return
    await resolveLiveBotAccountContext({
      settings: this.settings,
      bindings: this.accountContext,
      hostName: this.hostName,
      ownRelayCapabilities: this.ownRelayCapabilities,
      ownRelayProbeWaitMs: this.ownRelayProbeWaitMs,
      officialUrl: this.officialConnectorsUrl,
      summary: { signedIn, update },
      isAlive: () =>
        !this.closed && this.accountContextEpoch === bound && this.routeEpoch === epoch,
    })
  }

  private resolveAccountContext(): Promise<BotAccountContextData> {
    const epoch = this.accountContextEpoch
    const bindings = this.accountContext
    if (this.closed || !this.settings || !bindings) {
      let raw: string
      try {
        const configured = this.settings?.snapshot().remote.name?.trim()
        raw = configured || this.hostName()
      } catch {
        raw = ''
      }
      const hostId = normalizeDeviceName(raw) ?? (raw.trim() || 'Kettu')
      return Promise.resolve({
        hostId,
        accessToken: null,
        webhookRoute: null,
        webhookUnavailable: null,
      })
    }
    return resolveLiveBotAccountContext({
      settings: this.settings,
      bindings,
      hostName: this.hostName,
      ownRelayCapabilities: this.ownRelayCapabilities,
      ...(this.ownRelayProbeWaitMs !== undefined
        ? { ownRelayProbeWaitMs: this.ownRelayProbeWaitMs }
        : {}),
      ...(this.officialConnectorsUrl ? { officialUrl: this.officialConnectorsUrl } : {}),
      isAlive: () => !this.closed && this.accountContextEpoch === epoch,
    })
  }

  private createSettler<T>(
    kind: 'bridge' | 'bot',
    callId: number,
    closedAnswer: T,
    reply: (answer: T) => void,
  ): (answer: T) => void {
    const key = `${kind}:${callId}:${++this.seq}`
    let settled = false
    const settle = (answer: T): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      try {
        reply(answer)
      } catch {
        // Ignore disconnected host errors.
      }
    }
    this.pending.set(key, () => settle(closedAnswer))
    return settle
  }

  private trackCall<T>(
    work: Promise<T>,
    settle: (answer: T) => void,
    fallbackAnswer: T,
    closedAnswer: T,
  ): void {
    const guarded = work.then(
      (answer) => {
        settle(this.closed ? closedAnswer : answer)
      },
      () => {
        settle(this.closed ? closedAnswer : fallbackAnswer)
      },
    )
    // Race against closeSignal so close() settles and returns even before hub.close() runs.
    const tracked = Promise.race([guarded, this.closeSignal]).finally(() => {
      this.inFlight.delete(tracked)
    })
    this.inFlight.add(tracked)
  }

  private dispatchBridgeCall(host: RemoteCallHost, callId: number, rawCall: unknown): void {
    const settle = this.createSettler('bridge', callId, CLOSED_BRIDGE_ANSWER, (answer) =>
      host.hostBridgeResult(callId, answer),
    )
    if (this.closed) {
      settle(CLOSED_BRIDGE_ANSWER)
      return
    }
    if (this.pending.size > MAX_IN_FLIGHT_CALLS) {
      settle({
        ok: false,
        code: 'conflict',
        message: 'Too many remote host requests in progress.',
      })
      return
    }
    if (!isRecord(rawCall) || typeof rawCall.kind !== 'string') {
      settle({ ok: false, code: 'invalid', message: 'Invalid remote host bridge call.' })
      return
    }
    if (!BRIDGE_CALL_KINDS.has(rawCall.kind)) {
      settle({ ok: false, code: 'invalid', message: 'Unsupported remote host bridge call.' })
      return
    }
    const call = rawCall as HostBridgeCall
    const needsHostId =
      call.kind !== 'list_targets' &&
      call.kind !== 'remote_desktop_agent_call' &&
      call.kind !== 'remote_desktop_agent_control'
    if (needsHostId && !isValidHostId(call.hostId)) {
      settle({ ok: false, code: 'invalid', message: 'Invalid remote host identifier.' })
      return
    }

    const targetHostId = needsHostId ? call.hostId : undefined
    const snapshot =
      call.kind === 'remote_desktop_agent_call' || call.kind === 'remote_desktop_agent_control'
        ? { hosts: [], openHostIds: new Set<string>(), ports: new Map<string, HostRequester>() }
        : this.snapshotRemotePorts(targetHostId)

    const work = handleHostBridgeCall({
      call,
      hosts: snapshot.hosts,
      openHostIds: snapshot.openHostIds,
      callHost: this.makeCallHost(snapshot, ALLOWED_BRIDGE_RPC_METHODS),
      ...(this.perHostTimeoutMs !== undefined ? { perHostTimeoutMs: this.perHostTimeoutMs } : {}),
    }).then(sanitizeBridgeAnswer)

    this.trackCall(
      work,
      settle,
      { ok: false, code: 'failed', message: 'Remote host request failed.' },
      CLOSED_BRIDGE_ANSWER,
    )
  }

  private dispatchBotRemoteCall(host: RemoteCallHost, callId: number, rawCall: unknown): void {
    const settle = this.createSettler('bot', callId, CLOSED_BOT_ANSWER, (answer) =>
      host.botRemoteResult(callId, answer),
    )
    if (this.closed) {
      settle(CLOSED_BOT_ANSWER)
      return
    }
    if (this.pending.size > MAX_IN_FLIGHT_CALLS) {
      settle({
        ok: false,
        code: 'failed',
        message: 'Too many remote host requests in progress.',
      })
      return
    }
    if (!isRecord(rawCall) || typeof rawCall.kind !== 'string') {
      settle({ ok: false, code: 'failed', message: 'Invalid remote Bot call.' })
      return
    }
    if (!BOT_CALL_KINDS.has(rawCall.kind)) {
      settle({ ok: false, code: 'failed', message: 'Unsupported remote Bot call.' })
      return
    }
    const call = rawCall as BotRemoteCall
    const needsHostId = call.kind !== 'list_targets' && call.kind !== 'account_context'
    if (needsHostId && !isValidHostId(call.hostId)) {
      settle({ ok: false, code: 'failed', message: 'Invalid remote host identifier.' })
      return
    }

    const targetHostId = needsHostId ? call.hostId : undefined
    const snapshot =
      call.kind === 'account_context'
        ? { hosts: [], openHostIds: new Set<string>(), ports: new Map<string, HostRequester>() }
        : this.snapshotRemotePorts(targetHostId)

    const work = handleBotRemoteCall({
      call,
      hosts: snapshot.hosts,
      openHostIds: snapshot.openHostIds,
      getAccountContext: () => this.resolveAccountContext(),
      callHost: this.makeCallHost(snapshot, ALLOWED_BOT_RPC_METHODS),
      ...(this.perHostTimeoutMs !== undefined ? { perHostTimeoutMs: this.perHostTimeoutMs } : {}),
    }).then(sanitizeBotAnswer)

    this.trackCall(
      work,
      settle,
      { ok: false, code: 'failed', message: 'Remote host request failed.' },
      CLOSED_BOT_ANSWER,
    )
  }

  private onRemoteEvent(event: RemoteEvent): void {
    if (this.closed) return
    switch (event.type) {
      case 'changed':
        this.syncHostStates()
        break
      case 'closed':
        this.handleHostClosed(event.hostId)
        break
      case 'event':
        this.forwardHostEvent(event.hostId, event.event)
        break
      case 'pairing':
      case 'resync':
        break
    }
  }

  private syncHostStates(): void {
    if (this.closed || !this.host) return
    const client = this.activeClient()
    if (!client) return
    const rawHosts = client.list()
    const hosts = Array.isArray(rawHosts) ? rawHosts : []

    if (this.hasHostSnapshot) {
      for (const renamed of diffHostDisplayNames(this.knownHostNames, hosts)) {
        this.pushBotRemoteEvent({
          kind: 'host_renamed',
          hostId: renamed.hostId,
          hostName: renamed.hostName,
        })
      }
    }
    this.knownHostNames.clear()
    for (const host of hosts) {
      this.knownHostNames.set(host.id, hostDisplayName(host))
    }
    this.hasHostSnapshot = true

    const currentOpen = new Map<string, HostStatus>()
    for (const host of hosts) {
      if (host.removed || host.connection.state !== 'online') continue
      if (this.tryPort(host.id)) {
        currentOpen.set(host.id, host)
      }
    }

    for (const hostId of [...this.openHosts]) {
      if (!currentOpen.has(hostId)) {
        this.openHosts.delete(hostId)
        this.pushBotRemoteEvent({ kind: 'host_offline', hostId })
        this.pushHostBridgeEvent({ kind: 'host_offline', hostId })
      }
    }

    for (const [hostId, host] of currentOpen) {
      if (!this.openHosts.has(hostId)) {
        this.openHosts.add(hostId)
        const hostName = hostDisplayName(host)
        this.pushBotRemoteEvent({ kind: 'host_online', hostId, hostName })
        this.pushHostBridgeEvent({ kind: 'host_online', hostId, hostName })
      }
    }
  }

  private handleHostClosed(hostId: string): void {
    if (this.closed || !this.host) return
    if (!this.openHosts.delete(hostId)) return
    this.pushBotRemoteEvent({ kind: 'host_offline', hostId })
    this.pushHostBridgeEvent({ kind: 'host_offline', hostId })
  }

  private forwardHostEvent(hostId: string, event: HostEvent): void {
    if (this.closed || !this.host) return
    if (!this.wantsBotRemoteEvents && !this.wantsHostBridgeEvents) return
    if (!isValidHostId(hostId)) return
    if (!this.openHosts.has(hostId) && !this.tryPort(hostId)) return

    if (event.type === 'session.summary' && isRecord(event.summary)) {
      if (typeof event.summary.id !== 'string') return
      if (this.wantsBotRemoteEvents) {
        this.pushBotRemoteEvent(botRemoteSessionUpdateEvent(hostId, event.summary))
      }
      if (this.wantsHostBridgeEvents) {
        this.pushHostBridgeEvent({
          kind: 'session_update',
          hostId,
          summary: event.summary,
        })
      }
      return
    }
    if (event.type === 'session.removed' && typeof event.sessionId === 'string') {
      if (this.wantsBotRemoteEvents) {
        this.pushBotRemoteEvent({
          kind: 'session_removed',
          hostId,
          sessionId: event.sessionId,
        })
      }
      if (this.wantsHostBridgeEvents) {
        this.pushHostBridgeEvent({
          kind: 'session_removed',
          hostId,
          sessionId: event.sessionId,
        })
      }
    }
  }

  private pushHostBridgeEvent(event: HostBridgeEvent): void {
    const host = this.host
    if (this.closed || !host) return
    try {
      host.hostBridgeEvent(event)
    } catch {
      // Ignore disconnected host errors.
    }
  }

  private pushBotRemoteEvent(event: BotRemoteEvent): void {
    const host = this.host
    if (this.closed || !host) return
    try {
      host.botRemoteEvent(event)
    } catch {
      // Ignore disconnected host errors.
    }
  }
}
